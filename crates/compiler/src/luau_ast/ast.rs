use std::collections::BTreeSet;
use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    pub(crate) file: Option<String>,
    pub(crate) line: usize,
    pub(crate) column: usize,
}

impl Span {
    pub(crate) fn new(
        file: Option<String>,
        line: usize,
        column: usize,
    ) -> Self {
        Self { file, line, column }
    }

    pub(crate) fn render(&self) -> String {
        match &self.file {
            Some(file) => format!("{}:{}:{}", file, self.line, self.column),
            None => format!("{}:{}", self.line, self.column),
        }
    }
}

impl fmt::Display for Span {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.render())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Script {
    pub(crate) file: Option<String>,
    pub(crate) statements: Vec<Stmt>,
    pub(crate) trailing: String,
    /// Set when any statement or expression had to be kept as opaque text.
    pub(crate) opaque: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Stmt {
    pub(crate) span: Span,
    pub(crate) kind: StmtKind,
    pub(crate) leading: String,
    pub(crate) trailing: String,
    pub(crate) original: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StmtKind {
    Local {
        names: Vec<String>,
        values: Vec<Expr>,
    },
    LocalFunction {
        function: Function,
    },
    Function {
        target: Expr,
        function: Function,
    },
    Assign {
        targets: Vec<Expr>,
        values: Vec<Expr>,
    },
    Call(Expr),
    Return(Vec<Expr>),
    Break,
    If {
        #[expect(
            clippy::type_complexity,
            reason = "the branch tuple keeps the AST below eight mutually recursive types"
        )]
        branches: Vec<(Span, String, String, Expr, String, Block)>,
        else_body: Option<Block>,
    },
    Do(Block),
    While {
        lead: String,
        condition: Expr,
        tail: String,
        body: Block,
    },
    Repeat {
        body: Block,
        condition: Expr,
    },
    NumericFor {
        lead: String,
        name: String,
        start: Expr,
        limit: Expr,
        step: Option<Expr>,
        tail: String,
        body: Block,
    },
    GenericFor {
        lead: String,
        names: Vec<String>,
        iterator: Expr,
        tail: String,
        body: Block,
    },
    Raw(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Block {
    pub(crate) span: Span,
    pub(crate) statements: Vec<Stmt>,
    pub(crate) close_leading: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Function {
    pub(crate) name: String,
    pub(crate) span: Span,
    pub(crate) params: Vec<String>,
    pub(crate) varargs: bool,
    pub(crate) body: Block,
    pub(crate) original: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Expr {
    pub(crate) span: Span,
    pub(crate) kind: ExprKind,
    pub(crate) original: Option<String>,
}

impl Expr {
    pub(crate) fn is_effect_free(&self) -> bool {
        match &self.kind {
            ExprKind::Nil
            | ExprKind::Bool(_)
            | ExprKind::Integer(_)
            | ExprKind::Float(_)
            | ExprKind::String(_)
            | ExprKind::Varargs
            | ExprKind::Var(_) => true,
            ExprKind::Paren(inner) => inner.is_effect_free(),
            ExprKind::Unary { .. } | ExprKind::Binary { .. } => false,
            ExprKind::Table(fields) => {
                fields.iter().all(TableField::is_effect_free)
            }
            ExprKind::Function(_) => true,
            ExprKind::Field { .. }
            | ExprKind::Index { .. }
            | ExprKind::Call { .. }
            | ExprKind::MethodCall { .. }
            | ExprKind::Raw(_) => false,
        }
    }

    pub(crate) fn global_name(&self) -> Option<&str> {
        match &self.kind {
            ExprKind::Var(name) => Some(name),
            ExprKind::Paren(inner) => inner.global_name(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ExprKind {
    Nil,
    Bool(bool),
    Integer(i128),
    Float(String),
    String(String),
    Varargs,
    Var(String),
    Field {
        object: Box<Expr>,
        field: String,
        separator: String,
    },
    Index {
        object: Box<Expr>,
        index: Box<Expr>,
    },
    Unary {
        op: String,
        operand: Box<Expr>,
    },
    Binary {
        lhs: Box<Expr>,
        op: String,
        rhs: Box<Expr>,
    },
    Paren(Box<Expr>),
    Call {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    MethodCall {
        object: Box<Expr>,
        method: String,
        args: Vec<Expr>,
    },
    Table(Vec<TableField>),
    Function(Function),
    Raw(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FieldMeta {
    pub(crate) span: Span,
    pub(crate) leading: String,
    pub(crate) separator: String,
    pub(crate) original: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum TableField {
    Named {
        meta: FieldMeta,
        name: String,
        value: Expr,
    },
    Keyed {
        meta: FieldMeta,
        key: Expr,
        value: Expr,
    },
    Positional {
        meta: FieldMeta,
        value: Expr,
    },
}

impl TableField {
    pub(crate) fn is_effect_free(&self) -> bool {
        match self {
            Self::Named { value, .. } | Self::Positional { value, .. } => {
                value.is_effect_free()
            }
            Self::Keyed { .. } => false,
        }
    }
}

pub(crate) fn expr_names(expr: &Expr, names: &mut BTreeSet<String>) {
    match &expr.kind {
        ExprKind::Var(name) => {
            let _ = names.insert(name.clone());
        }
        ExprKind::Field { object, .. }
        | ExprKind::Unary {
            operand: object, ..
        } => {
            expr_names(object, names);
        }
        ExprKind::Index { object, index } => {
            expr_names(object, names);
            expr_names(index, names);
        }
        ExprKind::Binary { lhs, rhs, .. } => {
            expr_names(lhs, names);
            expr_names(rhs, names);
        }
        ExprKind::Paren(inner) => expr_names(inner, names),
        ExprKind::Call { callee, args } => {
            expr_names(callee, names);
            for arg in args {
                expr_names(arg, names);
            }
        }
        ExprKind::MethodCall { object, args, .. } => {
            expr_names(object, names);
            for arg in args {
                expr_names(arg, names);
            }
        }
        ExprKind::Table(fields) => {
            for field in fields {
                match field {
                    TableField::Named { value, .. }
                    | TableField::Positional { value, .. } => {
                        expr_names(value, names);
                    }
                    TableField::Keyed { key, value, .. } => {
                        expr_names(key, names);
                        expr_names(value, names);
                    }
                }
            }
        }
        ExprKind::Function(function) => {
            block_names(&function.body, names);
        }
        ExprKind::Nil
        | ExprKind::Bool(_)
        | ExprKind::Integer(_)
        | ExprKind::Float(_)
        | ExprKind::String(_)
        | ExprKind::Varargs
        | ExprKind::Raw(_) => {}
    }
}

pub(crate) fn block_names(block: &Block, names: &mut BTreeSet<String>) {
    for statement in &block.statements {
        stmt_names(statement, names);
    }
}

pub(crate) fn stmt_names(statement: &Stmt, names: &mut BTreeSet<String>) {
    match &statement.kind {
        StmtKind::Local { values, .. } => {
            for value in values {
                expr_names(value, names);
            }
        }
        StmtKind::LocalFunction { function } => {
            block_names(&function.body, names);
        }
        StmtKind::Function { target, function } => {
            match &target.kind {
                ExprKind::Field { object, .. } => expr_names(object, names),
                ExprKind::Var(name) => {
                    let _ = names.insert(name.clone());
                }
                _ => expr_names(target, names),
            }
            block_names(&function.body, names);
        }
        StmtKind::Assign { targets, values } => {
            for target in targets {
                expr_names(target, names);
            }
            for value in values {
                expr_names(value, names);
            }
        }
        StmtKind::Call(expr) => expr_names(expr, names),
        StmtKind::Return(values) => {
            for value in values {
                expr_names(value, names);
            }
        }
        StmtKind::Break => {}
        StmtKind::If {
            branches,
            else_body,
        } => {
            for (_, _, _, condition, _, body) in branches {
                expr_names(condition, names);
                block_names(body, names);
            }
            if let Some(body) = else_body {
                block_names(body, names);
            }
        }
        StmtKind::Do(body) => block_names(body, names),
        StmtKind::While {
            condition, body, ..
        } => {
            expr_names(condition, names);
            block_names(body, names);
        }
        StmtKind::Repeat { body, condition } => {
            block_names(body, names);
            expr_names(condition, names);
        }
        StmtKind::NumericFor {
            start,
            limit,
            step,
            body,
            ..
        } => {
            expr_names(start, names);
            expr_names(limit, names);
            if let Some(step) = step {
                expr_names(step, names);
            }
            block_names(body, names);
        }
        StmtKind::GenericFor { iterator, body, .. } => {
            expr_names(iterator, names);
            block_names(body, names);
        }
        StmtKind::Raw(_) => {}
    }
}
