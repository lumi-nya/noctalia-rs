use std::fmt::Write as _;

use crate::{is_identifier, is_luau_keyword};

use super::ast::{
    Block, Expr, ExprKind, Function, Script, Span, Stmt, StmtKind, TableField,
};

pub(crate) fn print_script(script: &Script) -> String {
    let mut output = String::new();
    for statement in &script.statements {
        if !output.is_empty()
            && !output.ends_with('\n')
            && statement.leading.is_empty()
        {
            output.push('\n');
        }
        output.push_str(&statement.leading);
        print_stmt(statement, &mut output, 0);
        output.push_str(&statement.trailing);
    }
    output.push_str(&script.trailing);
    output
}

fn print_stmt(statement: &Stmt, output: &mut String, depth: usize) {
    if let StmtKind::Raw(text) = &statement.kind {
        output.push_str(text);
        return;
    }
    if let Some(text) = &statement.original {
        output.push_str(text);
        return;
    }
    match &statement.kind {
        StmtKind::Local { names, values } => {
            output.push_str("local ");
            output.push_str(&names.join(", "));
            if !values.is_empty() {
                output.push_str(" = ");
                for (index, expression) in values.iter().enumerate() {
                    if index > 0 {
                        output.push_str(", ");
                    }
                    print_expr(expression, output);
                }
            }
        }
        StmtKind::LocalFunction { function } => {
            output.push_str("local function ");
            output.push_str(&function.name);
            print_function(function, output, depth);
        }
        StmtKind::Function { target, function } => {
            output.push_str("function ");
            print_expr(target, output);
            print_function(function, output, depth);
        }
        StmtKind::Assign { targets, values } => {
            for (index, target) in targets.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                print_expr(target, output);
            }
            output.push_str(" = ");
            for (index, value) in values.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                print_expr(value, output);
            }
        }
        StmtKind::Call(expr) => print_expr(expr, output),
        StmtKind::Return(values) => {
            output.push_str("return");
            if !values.is_empty() {
                output.push(' ');
                for (index, value) in values.iter().enumerate() {
                    if index > 0 {
                        output.push_str(", ");
                    }
                    print_expr(value, output);
                }
            }
        }
        StmtKind::Break => output.push_str("break"),
        StmtKind::If {
            branches,
            else_body,
        } => {
            print_if(branches, else_body.as_ref(), output, depth);
        }
        StmtKind::Do(body) => {
            output.push_str("do\n");
            print_block(body, "end", output, depth.saturating_add(1));
        }
        StmtKind::While {
            lead,
            condition,
            tail,
            body,
        } => {
            output.push_str("while");
            output.push_str(lead);
            print_expr(condition, output);
            output.push_str(tail);
            separate(output);
            output.push_str("do\n");
            print_block(body, "end", output, depth.saturating_add(1));
        }
        StmtKind::Repeat { body, condition } => {
            output.push_str("repeat\n");
            print_block(body, "", output, depth.saturating_add(1));
            output.push_str(" until ");
            print_expr(condition, output);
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
            output.push_str("for");
            output.push_str(lead);
            output.push_str(name);
            output.push_str(" = ");
            print_expr(start, output);
            output.push_str(", ");
            print_expr(limit, output);
            if let Some(step) = step {
                output.push_str(", ");
                print_expr(step, output);
            }
            output.push_str(tail);
            separate(output);
            output.push_str("do\n");
            print_block(body, "end", output, depth.saturating_add(1));
        }
        StmtKind::GenericFor {
            lead,
            names,
            iterator,
            tail,
            body,
        } => {
            output.push_str("for");
            output.push_str(lead);
            output.push_str(&names.join(", "));
            output.push_str(" in ");
            print_expr(iterator, output);
            output.push_str(tail);
            separate(output);
            output.push_str("do\n");
            print_block(body, "end", output, depth.saturating_add(1));
        }
        StmtKind::Raw(_) => {}
    }
}

fn separate(output: &mut String) {
    if !output.ends_with(' ')
        && !output.ends_with('(')
        && !output.ends_with('\n')
        && !output.is_empty()
    {
        output.push(' ');
    }
}

#[expect(
    clippy::type_complexity,
    reason = "the branch tuple keeps the AST below eight mutually recursive types"
)]
fn print_if(
    branches: &[(Span, String, String, Expr, String, Block)],
    else_body: Option<&Block>,
    output: &mut String,
    depth: usize,
) {
    for (_, keyword, lead, condition, tail, body) in branches {
        output.push_str(keyword);
        output.push_str(lead);
        if !output.ends_with(' ') {
            output.push(' ');
        }
        print_expr(condition, output);
        output.push_str(tail);
        separate(output);
        output.push_str("then\n");
        print_block(body, "", output, depth.saturating_add(1));
    }
    if let Some(body) = else_body {
        output.push_str("else\n");
        print_block(body, "", output, depth.saturating_add(1));
    }
    if output.ends_with('\n') {
        output.push_str(&"  ".repeat(depth));
    }
    output.push_str("end");
}

fn print_block(
    block: &Block,
    terminator: &str,
    output: &mut String,
    depth: usize,
) {
    for statement in &block.statements {
        if output.ends_with('\n') {
            output.push_str(&"  ".repeat(depth));
        }
        output.push_str(
            statement
                .leading
                .trim_start_matches([' ', '\t', '\r', '\n']),
        );
        print_stmt(statement, output, depth);
        output.push_str(&statement.trailing);
        if !output.ends_with('\n') {
            output.push('\n');
        }
    }
    if output.ends_with('\n') {
        output.push_str(&"  ".repeat(depth.saturating_sub(1)));
    }
    output.push_str(
        block
            .close_leading
            .trim_start_matches([' ', '\t', '\r', '\n']),
    );
    if !output.ends_with('\n') {
        output.push('\n');
    }
    if !terminator.is_empty() {
        output.push_str(terminator);
    }
}

fn print_function(function: &Function, output: &mut String, depth: usize) {
    if let Some(text) = &function.original {
        output.push_str(text);
        return;
    }
    output.push('(');
    for (index, param) in function.params.iter().enumerate() {
        if index > 0 {
            output.push_str(", ");
        }
        output.push_str(param);
    }
    if function.varargs {
        if !function.params.is_empty() {
            output.push_str(", ");
        }
        output.push_str("...");
    }
    output.push(')');
    let inline = !function.body.statements.is_empty()
        && function
            .body
            .statements
            .iter()
            .all(|statement| matches!(statement.kind, StmtKind::Call(_)));
    if inline {
        output.push(' ');
        let last = function.body.statements.len().saturating_sub(1);
        for (index, statement) in function.body.statements.iter().enumerate() {
            print_stmt(statement, output, depth.saturating_add(1));
            if index != last {
                if !output.ends_with(';') {
                    output.push(';');
                }
                output.push(' ');
            }
        }
        output.push_str(" end");
    } else {
        output.push('\n');
        print_block(&function.body, "end", output, depth.saturating_add(1));
    }
}

const UNARY_BINDING: u8 = 7;

fn binding_power(expression: &Expr) -> u8 {
    match &expression.kind {
        ExprKind::Integer(value) if *value < 0 => UNARY_BINDING,
        ExprKind::Float(text) if text.starts_with('-') => UNARY_BINDING,
        ExprKind::Binary { op, .. } => binary_binding(op),
        ExprKind::Unary { op, .. } if op != "not" => UNARY_BINDING,
        ExprKind::Unary { .. } => 3,
        ExprKind::Paren(_)
        | ExprKind::Call { .. }
        | ExprKind::MethodCall { .. } => 9,
        _ => 9,
    }
}

fn binary_binding(op: &str) -> u8 {
    match op {
        "or" => 1,
        "and" => 2,
        "==" | "~=" | "<" | "<=" | ">" | ">=" => 3,
        ".." => 4,
        "+" | "-" => 5,
        "*" | "/" | "//" | "%" => 6,
        "^" => 8,
        "&" => 5,
        "|" => 4,
        "~" => 4,
        "<<" | ">>" => 5,
        _ => 9,
    }
}

fn is_right_associative(op: &str) -> bool {
    matches!(op, "^" | "..")
}

fn print_operand(child: &Expr, parent: &str, right: bool, output: &mut String) {
    let parent_binding = binary_binding(parent);
    let child_binding = binding_power(child);
    let needs = child_binding < parent_binding
        || (child_binding == parent_binding
            && if is_right_associative(parent) {
                !right
            } else {
                right
            });
    if needs {
        output.push('(');
        print_expr(child, output);
        output.push(')');
    } else {
        print_expr(child, output);
    }
}

fn is_prefix(expression: &Expr) -> bool {
    match &expression.kind {
        ExprKind::Var(_)
        | ExprKind::Call { .. }
        | ExprKind::MethodCall { .. }
        | ExprKind::Paren(_) => true,
        ExprKind::Field { object, .. } => is_prefix(object),
        ExprKind::Index { object, .. } => is_prefix(object),
        _ => false,
    }
}

fn print_expr(expression: &Expr, output: &mut String) {
    if let ExprKind::Raw(text) = &expression.kind {
        output.push_str(text);
        return;
    }
    if let Some(text) = &expression.original {
        output.push_str(text);
        return;
    }
    match &expression.kind {
        ExprKind::Nil => output.push_str("nil"),
        ExprKind::Bool(true) => output.push_str("true"),
        ExprKind::Bool(false) => output.push_str("false"),
        ExprKind::Integer(value) => {
            let _ = write!(output, "{}", value);
        }
        ExprKind::Float(value) => output.push_str(value),
        ExprKind::String(value) => quote(value, output),
        ExprKind::Varargs => output.push_str("..."),
        ExprKind::Var(name) => output.push_str(name),
        ExprKind::Field {
            object,
            field,
            separator,
        } => {
            if is_prefix(object) {
                print_expr(object, output);
            } else {
                output.push('(');
                print_expr(object, output);
                output.push(')');
            }
            output.push_str(separator);
            output.push_str(field);
        }
        ExprKind::Index { object, index } => {
            if is_prefix(object) {
                print_expr(object, output);
            } else {
                output.push('(');
                print_expr(object, output);
                output.push(')');
            }
            output.push('[');
            print_expr(index, output);
            output.push(']');
        }
        ExprKind::Unary { op, operand } => {
            if op == "not" {
                output.push_str("not ");
            } else {
                output.push_str(op);
                if matches!(&operand.kind, ExprKind::Unary { op, .. } if op == "-")
                {
                    output.push(' ');
                }
            }
            if binding_power(operand) < UNARY_BINDING {
                output.push('(');
                print_expr(operand, output);
                output.push(')');
            } else {
                print_expr(operand, output);
            }
        }
        ExprKind::Binary { lhs, op, rhs } => {
            print_operand(lhs, op, false, output);
            output.push(' ');
            output.push_str(op);
            output.push(' ');
            print_operand(rhs, op, true, output);
        }
        ExprKind::Paren(inner) => {
            output.push('(');
            print_expr(inner, output);
            output.push(')');
        }
        ExprKind::Call { callee, args } => {
            if is_prefix(callee) {
                print_expr(callee, output);
            } else {
                output.push('(');
                print_expr(callee, output);
                output.push(')');
            }
            output.push('(');
            for (index, arg) in args.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                print_expr(arg, output);
            }
            output.push(')');
        }
        ExprKind::MethodCall {
            object,
            method,
            args,
        } => {
            if is_prefix(object) {
                print_expr(object, output);
            } else {
                output.push('(');
                print_expr(object, output);
                output.push(')');
            }
            output.push(':');
            output.push_str(method);
            output.push('(');
            for (index, arg) in args.iter().enumerate() {
                if index > 0 {
                    output.push_str(", ");
                }
                print_expr(arg, output);
            }
            output.push(')');
        }
        ExprKind::Table(fields) => {
            output.push('{');
            for field in fields {
                print_field(field, output);
            }
            output.push('}');
        }
        ExprKind::Function(function) => {
            if function.original.is_none() {
                output.push_str("function");
            }
            print_function(function, output, 0);
        }
        ExprKind::Raw(_) => {}
    }
}

fn print_field(field: &TableField, output: &mut String) {
    let meta = match field {
        TableField::Named { meta, .. }
        | TableField::Keyed { meta, .. }
        | TableField::Positional { meta, .. } => meta,
    };
    if let Some(text) = &meta.original {
        output.push_str(&meta.leading);
        output.push_str(text);
        output.push_str(&meta.separator);
        return;
    }
    output.push_str(&meta.leading);
    match field {
        TableField::Named { name, value, .. } => {
            if is_identifier(name) && !is_luau_keyword(name) {
                output.push_str(name);
            } else {
                output.push('[');
                quote(name, output);
                output.push(']');
            }
            output.push_str(" = ");
            print_expr(value, output);
        }
        TableField::Keyed { key, value, .. } => {
            output.push('[');
            print_expr(key, output);
            output.push_str("] = ");
            print_expr(value, output);
        }
        TableField::Positional { value, .. } => print_expr(value, output),
    }
    output.push_str(&meta.separator);
}

fn quote(value: &str, output: &mut String) {
    output.push_str(&crate::quote(value));
}
