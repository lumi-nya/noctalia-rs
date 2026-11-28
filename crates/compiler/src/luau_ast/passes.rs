use std::collections::BTreeSet;

use super::ast::{
    Block, Branch, Expr, ExprKind, Function, Script, Span, Stmt, StmtKind,
    TableField, TableFieldKind, stmt_names,
};

const EXACT_LOWER: i128 = -9007199254740992i128;
const EXACT_UPPER: i128 = 9007199254740992i128;

fn in_exact_range(value: i128) -> bool {
    value >= EXACT_LOWER && value <= EXACT_UPPER
}

fn make_expr(span: &Span, kind: ExprKind) -> Expr {
    Expr {
        span: span.clone(),
        kind,
        original: None,
    }
}

fn make_stmt(
    span: &Span,
    kind: StmtKind,
    leading: String,
    trailing: String,
) -> Stmt {
    Stmt {
        span: span.clone(),
        kind,
        leading,
        trailing,
        original: None,
    }
}

pub(crate) fn fold_constants(script: &Script) -> Script {
    if script.opaque {
        return script.clone();
    }
    let mut result = script.clone();
    let mut statements = Vec::new();
    for statement in &script.statements {
        append_folded(statement, &mut statements);
    }
    result.statements = statements;
    result
}

fn append_folded(statement: &Stmt, output: &mut Vec<Stmt>) {
    for folded in fold_stmt(statement) {
        output.push(folded);
    }
}

fn fold_stmt(statement: &Stmt) -> Vec<Stmt> {
    let mut changed = false;
    let kind = match &statement.kind {
        StmtKind::Local { names, values } => {
            let (folded, yes) = fold_expr_list(values);
            changed |= yes;
            StmtKind::Local {
                names: names.clone(),
                values: folded,
            }
        }
        StmtKind::LocalFunction { function } => {
            let folded = fold_function(function);
            changed |= folded.is_some();
            StmtKind::LocalFunction {
                function: folded.unwrap_or_else(|| function.clone()),
            }
        }
        StmtKind::Function { target, function } => {
            let folded = fold_function(function);
            changed |= folded.is_some();
            StmtKind::Function {
                target: target.clone(),
                function: folded.unwrap_or_else(|| function.clone()),
            }
        }
        StmtKind::Assign { targets, values } => {
            let (folded_targets, targets_changed) = fold_expr_list(targets);
            let (folded_values, values_changed) = fold_expr_list(values);
            changed |= targets_changed || values_changed;
            StmtKind::Assign {
                targets: folded_targets,
                values: folded_values,
            }
        }
        StmtKind::Call(expr) => {
            let folded = fold_expr(expr);
            changed |= folded.is_some();
            StmtKind::Call(folded.unwrap_or_else(|| expr.clone()))
        }
        StmtKind::Return(values) => {
            let (folded, yes) = fold_expr_list(values);
            changed |= yes;
            StmtKind::Return(folded)
        }
        StmtKind::Break => StmtKind::Break,
        StmtKind::If {
            branches,
            else_body,
        } => {
            let mut folded_branches = Vec::new();
            for branch in branches {
                let folded_condition = fold_expr(&branch.condition);
                changed |= folded_condition.is_some();
                let folded_body = fold_block(&branch.body);
                changed |= folded_body.statements.len()
                    != branch.body.statements.len()
                    || folded_body.close_leading != branch.body.close_leading;
                folded_branches.push(Branch {
                    span: branch.span.clone(),
                    keyword: branch.keyword.clone(),
                    lead: branch.lead.clone(),
                    condition: folded_condition
                        .unwrap_or_else(|| branch.condition.clone()),
                    tail: branch.tail.clone(),
                    body: folded_body,
                });
            }
            let folded_else = else_body.as_ref().map(fold_block);
            changed |= folded_else.as_ref().is_some_and(|body| {
                body.statements.len()
                    != else_body.as_ref().map_or(0, |old| old.statements.len())
            });
            let mut selected = None;
            let mut all_false = true;
            for branch in &folded_branches {
                match &branch.condition.kind {
                    ExprKind::Bool(true) => {
                        selected = Some(branch.body.clone());
                        break;
                    }
                    ExprKind::Bool(false) => {}
                    _ => {
                        all_false = false;
                        break;
                    }
                }
            }
            if selected.is_none() && all_false {
                if let Some(body) = &folded_else {
                    selected = Some(body.clone());
                } else {
                    return Vec::new();
                }
            }
            if let Some(body) = selected {
                return vec![make_stmt(
                    &statement.span,
                    StmtKind::Do(body),
                    statement.leading.clone(),
                    statement.trailing.clone(),
                )];
            }
            StmtKind::If {
                branches: folded_branches,
                else_body: folded_else,
            }
        }
        StmtKind::Do(body) => {
            let folded = fold_block(body);
            changed |= folded.statements.len() != body.statements.len();
            StmtKind::Do(folded)
        }
        StmtKind::While {
            lead,
            condition,
            tail,
            body,
        } => {
            let folded_condition = fold_expr(condition);
            changed |= folded_condition.is_some();
            let folded_body = fold_block(body);
            changed |= folded_body.statements.len() != body.statements.len();
            StmtKind::While {
                lead: lead.clone(),
                condition: folded_condition
                    .unwrap_or_else(|| condition.clone()),
                tail: tail.clone(),
                body: folded_body,
            }
        }
        StmtKind::Repeat { body, condition } => {
            let folded_body = fold_block(body);
            changed |= folded_body.statements.len() != body.statements.len();
            let folded_condition = fold_expr(condition);
            changed |= folded_condition.is_some();
            StmtKind::Repeat {
                body: folded_body,
                condition: folded_condition
                    .unwrap_or_else(|| condition.clone()),
            }
        }
        StmtKind::NumericFor {
            lead,
            name,
            start,
            limit,
            step,
            tail,
            body,
        } => {
            let folded_start = fold_expr(start);
            let folded_limit = fold_expr(limit);
            let folded_step = step.as_ref().and_then(fold_expr);
            changed |= folded_start.is_some()
                || folded_limit.is_some()
                || folded_step.is_some()
                || step.is_some() != folded_step.is_some();
            let folded_body = fold_block(body);
            changed |= folded_body.statements.len() != body.statements.len();
            StmtKind::NumericFor {
                lead: lead.clone(),
                name: name.clone(),
                start: folded_start.unwrap_or_else(|| start.clone()),
                limit: folded_limit.unwrap_or_else(|| limit.clone()),
                step: folded_step.or_else(|| step.clone()),
                tail: tail.clone(),
                body: folded_body,
            }
        }
        StmtKind::GenericFor {
            lead,
            names,
            iterator,
            tail,
            body,
        } => {
            let folded_iterator = fold_expr(iterator);
            changed |= folded_iterator.is_some();
            let folded_body = fold_block(body);
            changed |= folded_body.statements.len() != body.statements.len();
            StmtKind::GenericFor {
                lead: lead.clone(),
                names: names.clone(),
                iterator: folded_iterator.unwrap_or_else(|| iterator.clone()),
                tail: tail.clone(),
                body: folded_body,
            }
        }
        StmtKind::Raw(text) => StmtKind::Raw(text.clone()),
    };
    if changed {
        vec![make_stmt(
            &statement.span,
            kind,
            statement.leading.clone(),
            statement.trailing.clone(),
        )]
    } else {
        vec![statement.clone()]
    }
}

fn fold_block(block: &Block) -> Block {
    let mut statements = Vec::new();
    for statement in &block.statements {
        append_folded(statement, &mut statements);
    }
    Block {
        span: block.span.clone(),
        statements,
        close_leading: block.close_leading.clone(),
    }
}

fn fold_function(function: &Function) -> Option<Function> {
    let folded = fold_block(&function.body);
    if folded == function.body {
        return None;
    }
    Some(Function {
        name: function.name.clone(),
        span: function.span.clone(),
        params: function.params.clone(),
        varargs: function.varargs,
        body: folded,
        original: None,
    })
}

fn fold_expr_list(expressions: &[Expr]) -> (Vec<Expr>, bool) {
    let mut folded = Vec::new();
    let mut changed = false;
    for expression in expressions {
        let result = fold_expr(expression);
        changed |= result.is_some();
        folded.push(result.unwrap_or_else(|| expression.clone()));
    }
    (folded, changed)
}

fn fold_expr(expression: &Expr) -> Option<Expr> {
    match &expression.kind {
        ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::Varargs
        | ExprKind::Var(_)
        | ExprKind::Raw(_) => None,
        ExprKind::Unary { op, operand } => {
            let folded_operand = fold_expr(operand);
            let changed = folded_operand.is_some();
            let operand =
                folded_operand.unwrap_or_else(|| operand.as_ref().clone());
            if op == "-" {
                if let ExprKind::Integer(value) = &operand.kind {
                    if *value == 0 {
                        return None;
                    }
                    if in_exact_range(*value) {
                        if let Some(negated) = value.checked_neg() {
                            return Some(make_expr(
                                &expression.span,
                                ExprKind::Integer(negated),
                            ));
                        }
                    }
                }
            }
            if op == "not" {
                if let ExprKind::Bool(value) = &operand.kind {
                    return Some(make_expr(
                        &expression.span,
                        ExprKind::Bool(!value),
                    ));
                }
            }
            if changed {
                return Some(make_expr(
                    &expression.span,
                    ExprKind::Unary {
                        op: op.clone(),
                        operand: Box::new(operand),
                    },
                ));
            }
            None
        }
        ExprKind::Binary { lhs, op, rhs } => {
            let folded_lhs = fold_expr(lhs);
            let folded_rhs = fold_expr(rhs);
            if folded_lhs.is_none()
                && folded_rhs.is_none()
                && fold_binary(lhs, op, rhs).is_none()
            {
                return None;
            }
            let changed = folded_lhs.is_some() || folded_rhs.is_some();
            let lhs = folded_lhs.unwrap_or_else(|| lhs.as_ref().clone());
            let rhs = folded_rhs.unwrap_or_else(|| rhs.as_ref().clone());
            if let Some(kind) = fold_binary(&lhs, op, &rhs) {
                return Some(make_expr(&expression.span, kind));
            }
            if changed {
                return Some(make_expr(
                    &expression.span,
                    ExprKind::Binary {
                        lhs: Box::new(lhs),
                        op: op.clone(),
                        rhs: Box::new(rhs),
                    },
                ));
            }
            None
        }
        ExprKind::Paren(inner) => {
            let folded = fold_expr(inner)?;
            if matches!(
                &folded.kind,
                ExprKind::Nil
                    | ExprKind::Bool(_)
                    | ExprKind::Integer(_)
                    | ExprKind::Float(_)
                    | ExprKind::String(_)
            ) {
                return Some(folded);
            }
            Some(make_expr(
                &expression.span,
                ExprKind::Paren(Box::new(folded)),
            ))
        }
        ExprKind::Field {
            object,
            field,
            separator,
        } => {
            let folded = fold_expr(object)?;
            Some(make_expr(
                &expression.span,
                ExprKind::Field {
                    object: Box::new(folded),
                    field: field.clone(),
                    separator: separator.clone(),
                },
            ))
        }
        ExprKind::Index { object, index } => {
            let folded_object = fold_expr(object);
            let folded_index = fold_expr(index);
            if folded_object.is_none() && folded_index.is_none() {
                return None;
            }
            Some(make_expr(
                &expression.span,
                ExprKind::Index {
                    object: Box::new(
                        folded_object
                            .unwrap_or_else(|| object.as_ref().clone()),
                    ),
                    index: Box::new(
                        folded_index.unwrap_or_else(|| index.as_ref().clone()),
                    ),
                },
            ))
        }
        ExprKind::Call { callee, args } => {
            let folded_callee = fold_expr(callee);
            let (folded_args, args_changed) = fold_expr_list(args);
            if folded_callee.is_none() && !args_changed {
                return None;
            }
            Some(make_expr(
                &expression.span,
                ExprKind::Call {
                    callee: Box::new(
                        folded_callee
                            .unwrap_or_else(|| callee.as_ref().clone()),
                    ),
                    args: folded_args,
                },
            ))
        }
        ExprKind::MethodCall {
            object,
            method,
            args,
        } => {
            let folded_object = fold_expr(object);
            let (folded_args, args_changed) = fold_expr_list(args);
            if folded_object.is_none() && !args_changed {
                return None;
            }
            Some(make_expr(
                &expression.span,
                ExprKind::MethodCall {
                    object: Box::new(
                        folded_object
                            .unwrap_or_else(|| object.as_ref().clone()),
                    ),
                    method: method.clone(),
                    args: folded_args,
                },
            ))
        }
        ExprKind::Table(fields) => {
            let mut changed = false;
            let mut result = Vec::new();
            for field in fields {
                let folded = fold_table_field(field);
                changed |= folded.is_some();
                result.push(folded.unwrap_or_else(|| field.clone()));
            }
            if changed {
                return Some(make_expr(
                    &expression.span,
                    ExprKind::Table(result),
                ));
            }
            None
        }
        ExprKind::Function(function) => fold_function(function).map(|folded| {
            make_expr(&expression.span, ExprKind::Function(folded))
        }),
    }
}

fn fold_table_field(field: &TableField) -> Option<TableField> {
    let (key, key_changed) = match &field.kind {
        TableFieldKind::Keyed(key, _) => {
            let folded = fold_expr(key);
            let changed = folded.is_some();
            (folded, changed)
        }
        _ => (None, false),
    };
    let value_expr = match &field.kind {
        TableFieldKind::Named(_, value)
        | TableFieldKind::Keyed(_, value)
        | TableFieldKind::Positional(value) => value,
    };
    let folded_value = fold_expr(value_expr);
    if !key_changed && folded_value.is_none() {
        return None;
    }
    let kind = match &field.kind {
        TableFieldKind::Named(name, _) => TableFieldKind::Named(
            name.clone(),
            folded_value.unwrap_or_else(|| value_expr.clone()),
        ),
        TableFieldKind::Keyed(original_key, _) => TableFieldKind::Keyed(
            key.unwrap_or_else(|| original_key.clone()),
            folded_value.unwrap_or_else(|| value_expr.clone()),
        ),
        TableFieldKind::Positional(_) => TableFieldKind::Positional(
            folded_value.unwrap_or_else(|| value_expr.clone()),
        ),
    };
    Some(TableField {
        span: field.span.clone(),
        kind,
        leading: field.leading.clone(),
        separator: field.separator.clone(),
        original: None,
    })
}

fn fold_binary(lhs: &Expr, operator: &str, rhs: &Expr) -> Option<ExprKind> {
    if let (ExprKind::Integer(left), ExprKind::Integer(right)) =
        (&lhs.kind, &rhs.kind)
    {
        if !in_exact_range(*left) || !in_exact_range(*right) {
            return None;
        }
        let integer = match operator {
            "+" => left.checked_add(*right),
            "-" => left.checked_sub(*right),
            "*" => left.checked_mul(*right),
            _ => None,
        };
        if let Some(value) = integer {
            if in_exact_range(value) {
                return Some(ExprKind::Integer(value));
            }
            return None;
        }
        let boolean = match operator {
            "==" => Some(left == right),
            "~=" => Some(left != right),
            "<" => Some(left < right),
            "<=" => Some(left <= right),
            ">" => Some(left > right),
            ">=" => Some(left >= right),
            _ => None,
        };
        return boolean.map(ExprKind::Bool);
    }
    if let (ExprKind::String(left), ExprKind::String(right)) =
        (&lhs.kind, &rhs.kind)
    {
        if operator == ".." {
            let mut joined =
                String::with_capacity(left.len().saturating_add(right.len()));
            joined.push_str(left);
            joined.push_str(right);
            return Some(ExprKind::String(joined));
        }
    }
    if let (ExprKind::Bool(left), ExprKind::Bool(right)) =
        (&lhs.kind, &rhs.kind)
    {
        return match operator {
            "and" => Some(ExprKind::Bool(*left && *right)),
            "or" => Some(ExprKind::Bool(*left || *right)),
            _ => None,
        };
    }
    None
}

pub(crate) fn remove_dead_code(script: &Script) -> Script {
    if script.opaque {
        return script.clone();
    }
    let mut used = BTreeSet::new();
    for statement in &script.statements {
        stmt_names(statement, &mut used);
    }
    let mut result = script.clone();
    let mut statements = Vec::new();
    let mut stopped = false;
    for statement in &script.statements {
        if stopped {
            break;
        }
        if matches!(statement.kind, StmtKind::Return(_)) {
            statements.push(statement.clone());
            stopped = true;
            continue;
        }
        if removable(statement, &used) {
            continue;
        }
        statements.push(clean_stmt(statement, &used));
    }
    result.statements = statements;
    result
}

fn removable(statement: &Stmt, used: &BTreeSet<String>) -> bool {
    match &statement.kind {
        StmtKind::Do(body) => body.statements.is_empty(),
        StmtKind::Local { names, values } => {
            names.iter().all(|name| !used.contains(name))
                && values.iter().all(Expr::is_effect_free)
        }
        StmtKind::LocalFunction { function } => {
            let name = function_local_name(function);
            !name.is_empty() && !used.contains(name)
        }
        _ => false,
    }
}

fn function_local_name(function: &Function) -> &str {
    &function.name
}

fn clean_stmt(statement: &Stmt, used: &BTreeSet<String>) -> Stmt {
    let kind = match &statement.kind {
        StmtKind::If {
            branches,
            else_body,
        } => {
            let mut new_branches = Vec::new();
            for branch in branches {
                new_branches.push(Branch {
                    span: branch.span.clone(),
                    keyword: branch.keyword.clone(),
                    lead: branch.lead.clone(),
                    condition: branch.condition.clone(),
                    tail: branch.tail.clone(),
                    body: clean_block(&branch.body, used),
                });
            }
            StmtKind::If {
                branches: new_branches,
                else_body: else_body
                    .as_ref()
                    .map(|body| clean_block(body, used)),
            }
        }
        StmtKind::Do(body) => StmtKind::Do(clean_block(body, used)),
        StmtKind::While {
            lead,
            condition,
            tail,
            body,
        } => StmtKind::While {
            lead: lead.clone(),
            condition: condition.clone(),
            tail: tail.clone(),
            body: clean_block(body, used),
        },
        StmtKind::Repeat { body, condition } => StmtKind::Repeat {
            body: clean_block(body, used),
            condition: condition.clone(),
        },
        StmtKind::NumericFor {
            lead,
            name,
            start,
            limit,
            step,
            tail,
            body,
        } => StmtKind::NumericFor {
            lead: lead.clone(),
            name: name.clone(),
            start: start.clone(),
            limit: limit.clone(),
            step: step.clone(),
            tail: tail.clone(),
            body: clean_block(body, used),
        },
        StmtKind::GenericFor {
            lead,
            names,
            iterator,
            tail,
            body,
        } => StmtKind::GenericFor {
            lead: lead.clone(),
            names: names.clone(),
            iterator: iterator.clone(),
            tail: tail.clone(),
            body: clean_block(body, used),
        },
        StmtKind::LocalFunction { function } => StmtKind::LocalFunction {
            function: clean_function(function, used),
        },
        StmtKind::Function { target, function } => StmtKind::Function {
            target: target.clone(),
            function: clean_function(function, used),
        },
        StmtKind::Local { names, values } => StmtKind::Local {
            names: names.clone(),
            values: values.clone(),
        },
        StmtKind::Assign { targets, values } => StmtKind::Assign {
            targets: targets.clone(),
            values: values.clone(),
        },
        StmtKind::Call(expr) => StmtKind::Call(expr.clone()),
        StmtKind::Return(values) => StmtKind::Return(values.clone()),
        StmtKind::Break => StmtKind::Break,
        StmtKind::Raw(text) => StmtKind::Raw(text.clone()),
    };
    let changed = !same_stmt_kind(&statement.kind, &kind);
    if changed {
        make_stmt(
            &statement.span,
            kind,
            statement.leading.clone(),
            statement.trailing.clone(),
        )
    } else {
        statement.clone()
    }
}

fn same_stmt_kind(left: &StmtKind, right: &StmtKind) -> bool {
    std::mem::discriminant(left) == std::mem::discriminant(right)
        && blocks_equal(left, right)
}

fn blocks_equal(left: &StmtKind, right: &StmtKind) -> bool {
    let left_blocks = collect_blocks(left);
    let right_blocks = collect_blocks(right);
    left_blocks.len() == right_blocks.len()
        && left_blocks.iter().zip(right_blocks.iter()).all(|(a, b)| {
            a.statements.len() == b.statements.len()
                && a.close_leading == b.close_leading
        })
}

fn collect_blocks(kind: &StmtKind) -> Vec<&Block> {
    match kind {
        StmtKind::If {
            branches,
            else_body,
        } => {
            let mut blocks = Vec::new();
            for branch in branches {
                blocks.push(&branch.body);
            }
            if let Some(body) = else_body {
                blocks.push(body);
            }
            blocks
        }
        StmtKind::Do(body)
        | StmtKind::While { body, .. }
        | StmtKind::Repeat { body, .. }
        | StmtKind::NumericFor { body, .. }
        | StmtKind::GenericFor { body, .. } => vec![body],
        StmtKind::LocalFunction { function }
        | StmtKind::Function { function, .. } => {
            vec![&function.body]
        }
        _ => Vec::new(),
    }
}

fn clean_block(block: &Block, used: &BTreeSet<String>) -> Block {
    let mut statements = Vec::new();
    let mut stopped = false;
    for statement in &block.statements {
        if stopped {
            break;
        }
        if matches!(statement.kind, StmtKind::Return(_)) {
            statements.push(statement.clone());
            stopped = true;
            continue;
        }
        if removable(statement, used) {
            continue;
        }
        statements.push(clean_stmt(statement, used));
    }
    Block {
        span: block.span.clone(),
        statements,
        close_leading: block.close_leading.clone(),
    }
}

fn clean_function(function: &Function, used: &BTreeSet<String>) -> Function {
    let body = clean_block(&function.body, used);
    if body == function.body {
        return function.clone();
    }
    Function {
        name: function.name.clone(),
        span: function.span.clone(),
        params: function.params.clone(),
        varargs: function.varargs,
        body,
        original: None,
    }
}

pub(crate) fn prune_callbacks(script: &Script) -> Script {
    if script.opaque {
        return script.clone();
    }
    let mut used = BTreeSet::new();
    for statement in &script.statements {
        let mut names = BTreeSet::new();
        stmt_names(statement, &mut names);
        if let StmtKind::Function { target, .. } = &statement.kind
            && let Some(name) = target.global_name()
        {
            let _ = names.remove(name);
        }
        used.extend(names);
    }
    let mut result = script.clone();
    result.statements = script
        .statements
        .iter()
        .filter(|statement| !prunable_callback(statement, &used))
        .cloned()
        .collect();
    result
}

fn prunable_callback(statement: &Stmt, used: &BTreeSet<String>) -> bool {
    match &statement.kind {
        StmtKind::Function { target, .. } => {
            let Some(name) = target.global_name() else {
                return false;
            };
            if name != "__strict_callback" || used.contains(name) {
                return false;
            }
            return true;
        }
        StmtKind::LocalFunction { function } => {
            let name = function_local_name(function);
            function.body.statements.is_empty()
                && !name.is_empty()
                && !used.contains(name)
        }
        StmtKind::Local { names, values } => {
            if names.len() != 1 || values.len() != 1 {
                return false;
            }
            let Some(name) = names.first() else {
                return false;
            };
            let Some(value) = values.first() else {
                return false;
            };
            !used.contains(name) && matches!(value.kind, ExprKind::Function(_))
        }
        _ => false,
    }
}

pub(crate) fn specialize_tables(script: &Script) -> Script {
    if script.opaque {
        return script.clone();
    }
    let mut result = script.clone();
    if !references_name(&result.statements, "is_array") {
        result.statements.retain(|statement| {
            !matches!(&statement.kind, StmtKind::LocalFunction { function }
                if function_local_name(function) == "is_array")
        });
    }
    result
}

fn references_name(statements: &[Stmt], target: &str) -> bool {
    let mut names = BTreeSet::new();
    for statement in statements {
        let mut own = BTreeSet::new();
        stmt_names(statement, &mut own);
        if let StmtKind::LocalFunction { function } = &statement.kind
            && function_local_name(function) == target
        {
            continue;
        }
        names.extend(own);
    }
    names.contains(target)
}
