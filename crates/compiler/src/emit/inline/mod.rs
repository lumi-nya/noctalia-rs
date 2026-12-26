use super::*;

pub(crate) const MAX_INLINE_DEPTH: usize = 8;
pub(crate) const WRITE_BACK_MARKER: &str = "\u{1}wb";
pub(crate) const FRAME_START: &str = "--__s6_frame_start";
pub(crate) const FRAME_END: &str = "--__s6_frame_end";

pub(crate) type MutPredicate<'a> = &'a dyn Fn(&ExprCall, usize) -> bool;
pub(crate) type StringParams<'a> =
    &'a [(String, String, proc_macro2::Span, usize)];
pub(crate) type ForwardProof<'a> =
    &'a dyn Fn(&ExprCall, usize, &[String]) -> bool;
impl Runtime {
    /// A place reads storage, so its text can be passed to a helper without a
    /// snapshot. A call or a literal is a value and keeps the snapshot.
    pub(crate) fn place_argument_rt(expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => true,
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::place_argument_rt(&unary.expr)
            }
            _ => false,
        }
    }

    pub(crate) fn is_shared_param_type_rt(ty: &Type) -> bool {
        match ty {
            Type::Reference(reference) => reference.mutability.is_none(),
            Type::Paren(paren) => Runtime::is_shared_param_type_rt(&paren.elem),
            Type::Group(group) => Runtime::is_shared_param_type_rt(&group.elem),
            _ => false,
        }
    }

    pub(crate) fn assigned_via_calls_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        block: &syn::Block,
        depth: usize,
    ) -> std::collections::HashSet<String> {
        fn arg_ident(expr: &Expr) -> Option<String> {
            match strip_reference(expr) {
                Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                    arg_ident(&unary.expr)
                }
                Expr::Paren(paren) => arg_ident(&paren.expr),
                Expr::Group(group) => arg_ident(&group.expr),
                Expr::Path(path) => {
                    path.path.get_ident().map(ToString::to_string)
                }
                _ => None,
            }
        }

        fn walk<'emitter>(
            emitter: &'emitter Emitter<'emitter>,
            expr: &Expr,
            depth: usize,
            out: &mut std::collections::HashSet<String>,
        ) {
            match expr {
                Expr::Call(call) => {
                    if depth < MAX_INLINE_DEPTH
                        && let Some(helper) = Runtime::helper(emitter, call)
                    {
                        let mut assigned =
                            assigned_params(&helper.function.block);
                        assigned.extend(Runtime::assigned_via_calls_rt(
                            emitter,
                            &helper.function.block,
                            depth + 1,
                        ));
                        for ((pattern, ty), argument) in
                            typed_args(&helper.function)
                                .into_iter()
                                .zip(&call.args)
                        {
                            if let syn::Pat::Ident(pattern) = pattern
                                && matches!(
                                    ty,
                                    Type::Reference(reference)
                                        if reference.mutability.is_some()
                                )
                                && assigned.contains(&pattern.ident.to_string())
                                && let Some(name) = arg_ident(argument)
                            {
                                out.insert(name);
                            }
                        }
                    }
                    walk(emitter, &call.func, depth, out);
                    for argument in &call.args {
                        walk(emitter, argument, depth, out);
                    }
                }
                Expr::MethodCall(call) => {
                    walk(emitter, &call.receiver, depth, out);
                    for argument in &call.args {
                        walk(emitter, argument, depth, out);
                    }
                }
                Expr::Block(item) => {
                    body(emitter, &item.block, depth, out);
                }
                Expr::If(item) => {
                    walk(emitter, &item.cond, depth, out);
                    body(emitter, &item.then_branch, depth, out);
                    if let Some((_, branch)) = &item.else_branch {
                        walk(emitter, branch, depth, out);
                    }
                }
                Expr::Match(item) => {
                    walk(emitter, &item.expr, depth, out);
                    for arm in &item.arms {
                        walk(emitter, &arm.body, depth, out);
                    }
                }
                Expr::ForLoop(item) => body(emitter, &item.body, depth, out),
                Expr::While(item) => {
                    walk(emitter, &item.cond, depth, out);
                    body(emitter, &item.body, depth, out);
                }
                Expr::Loop(item) => body(emitter, &item.body, depth, out),
                Expr::Closure(item) => walk(emitter, &item.body, depth, out),
                Expr::Assign(item) => {
                    walk(emitter, &item.left, depth, out);
                    walk(emitter, &item.right, depth, out);
                }
                Expr::Unary(item) => walk(emitter, &item.expr, depth, out),
                Expr::Binary(item) => {
                    walk(emitter, &item.left, depth, out);
                    walk(emitter, &item.right, depth, out);
                }
                Expr::Paren(item) => walk(emitter, &item.expr, depth, out),
                Expr::Group(item) => walk(emitter, &item.expr, depth, out),
                Expr::Reference(item) => walk(emitter, &item.expr, depth, out),
                Expr::Try(item) => walk(emitter, &item.expr, depth, out),
                Expr::Return(item) => {
                    if let Some(value) = &item.expr {
                        walk(emitter, value, depth, out);
                    }
                }
                Expr::Field(item) => walk(emitter, &item.base, depth, out),
                Expr::Index(item) => {
                    walk(emitter, &item.expr, depth, out);
                    walk(emitter, &item.index, depth, out);
                }
                Expr::Array(item) => {
                    for element in &item.elems {
                        walk(emitter, element, depth, out);
                    }
                }
                Expr::Tuple(item) => {
                    for element in &item.elems {
                        walk(emitter, element, depth, out);
                    }
                }
                Expr::Struct(item) => {
                    for field in &item.fields {
                        walk(emitter, &field.expr, depth, out);
                    }
                }
                _ => {}
            }
        }

        fn body<'emitter>(
            emitter: &'emitter Emitter<'emitter>,
            block: &syn::Block,
            depth: usize,
            out: &mut std::collections::HashSet<String>,
        ) {
            for stmt in &block.stmts {
                match stmt {
                    Stmt::Expr(expr, _) => walk(emitter, expr, depth, out),
                    Stmt::Local(local) => {
                        if let Some(init) = &local.init {
                            walk(emitter, &init.expr, depth, out);
                        }
                    }
                    _ => {}
                }
            }
        }

        let mut out = std::collections::HashSet::new();
        body(emitter_ref, block, depth, &mut out);
        out
    }

    pub(crate) fn proven_inner_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        helper: &Helper,
        name: &str,
        seen: &[String],
    ) -> bool {
        let key = format!("{}::{}::{name}", helper.module, helper.name);
        if seen.contains(&key) {
            return false;
        }
        let Some((_, param_ty)) =
            typed_args(&helper.function).into_iter().find(|(pattern, _)| {
                matches!(pattern, Pat::Ident(pattern) if pattern.ident == name)
            })
        else {
            return false;
        };
        if !plain_mut_scalar(param_ty) {
            return false;
        }
        if helper_output_is_closure(&helper.function) {
            return false;
        }
        let mut seen = seen.to_vec();
        seen.push(key);
        let current_module = helper.module.clone();
        let current_class = helper.class.clone();
        let current_ident = helper.function.sig.ident.clone();
        let prove = |call: &ExprCall, index: usize, seen: &[String]| -> bool {
            let Some(target) = Runtime::helper(emitter_ref, call) else {
                return false;
            };
            if target.module == current_module
                && target.class == current_class
                && target.function.sig.ident == current_ident
            {
                return false;
            }
            let ty_args = typed_args(&target.function);
            let Some((pattern, ty)) = ty_args.get(index) else {
                return false;
            };
            if !plain_mut_scalar(ty) {
                return false;
            }
            if Runtime::local_helper_name(emitter_ref, &target).is_some() {
                return false;
            }
            if emitter_ref.known_native.contains_key(&native_key(&target)) {
                return false;
            }
            if !matches!(forced_native(&target.function), Ok(None)) {
                return false;
            }
            if helper_output_is_closure(&target.function) {
                return false;
            }
            let Pat::Ident(pattern) = pattern else {
                return false;
            };
            Runtime::proven_inner_rt(
                emitter_ref,
                &target,
                &pattern.ident.to_string(),
                seen,
            )
        };
        let mut check = ForwardVisit {
            prove: &prove,
            name: name.to_owned(),
            shielded: 0,
            ok: true,
            seen,
        };
        syn::visit::Visit::visit_block(&mut check, &helper.function.block);
        check.ok
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Inline {
    Tail,
    Statement,
    Value,
    Ops,
}

#[derive(Clone)]
pub(crate) enum Binding {
    Context(String),
    Ops(String),
    Local {
        width: Option<(usize, bool)>,
        name: String,
        text: String,
        ty: Ty,
        container: StaticKind,
        /// The argument is a place, so its text can be passed without a
        /// snapshot and re-evaluated where it appears.
        place: bool,
        /// Lowering the argument emitted no statements, so nothing between it
        /// and the call can change what the place reads.
        silent: bool,
    },
    Mut {
        name: String,
        text: String,
        ty: Ty,
        target: Option<String>,
        scalar: bool,
        operands: Vec<String>,
        span: proc_macro2::Span,
    },
}

fn is_mut_scalar(name: &str) -> bool {
    matches!(
        name,
        "String"
            | "str"
            | "bool"
            | "char"
            | "Path"
            | "PathBuf"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
}

fn unsupported_lvalue(expr: &Expr) -> Option<&'static str> {
    fn walk(expr: &Expr) -> Option<&'static str> {
        match strip_reference(expr) {
            Expr::Field(field) => walk(&field.base),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                walk(&unary.expr)
            }
            Expr::Index(index) => {
                match strip_reference(&index.index) {
                    Expr::Range(_) => {
                        return Some("slice destinations are not assignable");
                    }
                    Expr::Path(_) => {}
                    _ => {
                        return Some(
                            "computed index operands cannot be snapshotted",
                        );
                    }
                }
                walk(&index.expr)
            }
            Expr::Group(group) => walk(&group.expr),
            Expr::Paren(paren) => walk(&paren.expr),
            _ => None,
        }
    }

    walk(expr)
}

fn mutable_lvalue(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Path(_) => true,
        Expr::Field(field) => mutable_lvalue(&field.base),
        Expr::Index(index) => mutable_lvalue(&index.expr),
        Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
            mutable_lvalue(&unary.expr)
        }
        Expr::Group(group) => mutable_lvalue(&group.expr),
        Expr::Paren(paren) => mutable_lvalue(&paren.expr),
        _ => false,
    }
}

fn rename_tokens(
    tokens: proc_macro2::TokenStream,
    from: &str,
    to: &str,
) -> proc_macro2::TokenStream {
    rename_tokens_inner(tokens, from, to, true)
}

fn rename_tokens_inner(
    tokens: proc_macro2::TokenStream,
    from: &str,
    to: &str,
    labels_allowed: bool,
) -> proc_macro2::TokenStream {
    use proc_macro2::TokenTree;
    let items: Vec<TokenTree> = tokens.into_iter().collect();
    let mut out = proc_macro2::TokenStream::new();
    let mut after_separator = false;
    for (index, token) in items.iter().enumerate() {
        let is_separator = matches!(
            items.get(index + 1),
            Some(TokenTree::Punct(punct))
                if (punct.as_char() == ':'
                    && !matches!(
                        items.get(index + 2),
                        Some(TokenTree::Punct(next)) if next.as_char() == ':'
                    ))
                    || (punct.as_char() == '='
                        && labels_allowed
                        && punct.spacing() == proc_macro2::Spacing::Alone)
        );
        let renamed = match token {
            TokenTree::Ident(ident)
                if ident == from && !after_separator && !is_separator =>
            {
                TokenTree::Ident(proc_macro2::Ident::new(to, ident.span()))
            }
            TokenTree::Ident(ident) => TokenTree::Ident(ident.clone()),
            TokenTree::Group(group) => {
                let mut renamed = proc_macro2::Group::new(
                    group.delimiter(),
                    rename_tokens_inner(group.stream(), from, to, false),
                );
                renamed.set_span(group.span());
                TokenTree::Group(renamed)
            }
            other => other.clone(),
        };
        after_separator = matches!(
            &renamed,
            TokenTree::Punct(punct)
                if punct.as_char() == '.' || punct.as_char() == ':'
        );
        out.extend(std::iter::once(renamed));
    }
    out
}

fn rename_paths(block: &mut syn::Block, from: &str, to: &str) {
    fn visit(expr: &mut Expr, from: &str, to: &str) {
        match expr {
            Expr::Path(path) => {
                if path.path.get_ident().is_some_and(|id| id == from) {
                    path.path = syn::parse_str(to).expect("fresh local name");
                }
            }
            Expr::Block(item) => visit_block(&mut item.block, from, to),
            Expr::If(item) => {
                visit(&mut item.cond, from, to);
                visit_block(&mut item.then_branch, from, to);
                if let Some((_, branch)) = &mut item.else_branch {
                    visit(branch, from, to);
                }
            }
            Expr::Match(item) => {
                visit(&mut item.expr, from, to);
                for arm in &mut item.arms {
                    visit(&mut arm.body, from, to);
                }
            }
            Expr::ForLoop(item) => {
                visit(&mut item.expr, from, to);
                visit_block(&mut item.body, from, to);
            }
            Expr::While(item) => {
                visit(&mut item.cond, from, to);
                visit_block(&mut item.body, from, to);
            }
            Expr::Loop(item) => visit_block(&mut item.body, from, to),
            Expr::Closure(item) => visit(&mut item.body, from, to),
            Expr::MethodCall(item) => {
                visit(&mut item.receiver, from, to);
                for argument in &mut item.args {
                    visit(argument, from, to);
                }
            }
            Expr::Call(item) => {
                visit(&mut item.func, from, to);
                for argument in &mut item.args {
                    visit(argument, from, to);
                }
            }
            Expr::Assign(item) => {
                visit(&mut item.left, from, to);
                visit(&mut item.right, from, to);
            }
            Expr::Unary(item) => visit(&mut item.expr, from, to),
            Expr::Binary(item) => {
                visit(&mut item.left, from, to);
                visit(&mut item.right, from, to);
            }
            Expr::Paren(item) => visit(&mut item.expr, from, to),
            Expr::Group(item) => visit(&mut item.expr, from, to),
            Expr::Reference(item) => visit(&mut item.expr, from, to),
            Expr::Try(item) => visit(&mut item.expr, from, to),
            Expr::Return(item) => {
                if let Some(value) = &mut item.expr {
                    visit(value, from, to);
                }
            }
            Expr::Field(item) => visit(&mut item.base, from, to),
            Expr::Index(item) => {
                visit(&mut item.expr, from, to);
                visit(&mut item.index, from, to);
            }
            Expr::Array(item) => {
                for element in &mut item.elems {
                    visit(element, from, to);
                }
            }
            Expr::Tuple(item) => {
                for element in &mut item.elems {
                    visit(element, from, to);
                }
            }
            Expr::Struct(item) => {
                for field in &mut item.fields {
                    visit(&mut field.expr, from, to);
                }
            }
            Expr::Cast(item) => visit(&mut item.expr, from, to),
            Expr::Range(item) => {
                if let Some(start) = &mut item.start {
                    visit(start, from, to);
                }
                if let Some(end) = &mut item.end {
                    visit(end, from, to);
                }
            }
            Expr::Macro(item) => {
                item.mac.tokens = rename_tokens(
                    std::mem::take(&mut item.mac.tokens),
                    from,
                    to,
                );
            }
            _ => {}
        }
    }

    fn visit_block(block: &mut syn::Block, from: &str, to: &str) {
        for stmt in &mut block.stmts {
            match stmt {
                Stmt::Expr(item, _) => visit(item, from, to),
                Stmt::Local(local) => {
                    if let Some(init) = &mut local.init {
                        visit(&mut init.expr, from, to);
                    }
                }
                _ => {}
            }
        }
    }

    visit_block(block, from, to);
}

fn lvalue_operands(expr: &Expr) -> Vec<String> {
    fn walk(expr: &Expr, out: &mut Vec<String>) {
        match strip_reference(expr) {
            Expr::Path(path) => {
                if let Some(name) = path.path.get_ident() {
                    out.push(name.to_string());
                }
            }
            Expr::Field(field) => walk(&field.base, out),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                walk(&unary.expr, out);
            }
            Expr::Index(index) => {
                walk(&index.expr, out);
                walk(&index.index, out);
            }
            Expr::Group(group) => walk(&group.expr, out),
            Expr::Paren(paren) => walk(&paren.expr, out),
            _ => {}
        }
    }

    let mut out = Vec::new();
    walk(expr, &mut out);
    out
}

fn pattern_ident(pattern: &Pat) -> Option<&syn::Ident> {
    match pattern {
        Pat::Ident(item) => Some(&item.ident),
        Pat::Type(item) => pattern_ident(&item.pat),
        Pat::Paren(item) => pattern_ident(&item.pat),
        _ => None,
    }
}

fn find_local_span(
    block: &syn::Block,
    name: &str,
    local: fn(&syn::Local, &str) -> Option<proc_macro2::Span>,
) -> Option<proc_macro2::Span> {
    fn statements(
        block: &syn::Block,
        name: &str,
        local: fn(&syn::Local, &str) -> Option<proc_macro2::Span>,
    ) -> Option<proc_macro2::Span> {
        for stmt in &block.stmts {
            if let Stmt::Local(item) = stmt
                && let Some(span) = local(item, name)
            {
                return Some(span);
            }
            if let Some(span) = match stmt {
                Stmt::Expr(expr, _) => exprs(expr, name, local),
                Stmt::Local(item) => item
                    .init
                    .as_ref()
                    .and_then(|init| exprs(&init.expr, name, local)),
                _ => None,
            } {
                return Some(span);
            }
        }
        None
    }

    fn exprs(
        expr: &Expr,
        name: &str,
        local: fn(&syn::Local, &str) -> Option<proc_macro2::Span>,
    ) -> Option<proc_macro2::Span> {
        match expr {
            Expr::Block(item) => statements(&item.block, name, local),
            Expr::If(item) => statements(&item.then_branch, name, local)
                .or_else(|| {
                    item.else_branch.as_ref().and_then(|(_, branch)| {
                        match &**branch {
                            Expr::Block(block) => {
                                statements(&block.block, name, local)
                            }
                            other => exprs(other, name, local),
                        }
                    })
                }),
            Expr::Match(item) => {
                item.arms.iter().find_map(|arm| match &*arm.body {
                    Expr::Block(block) => statements(&block.block, name, local),
                    other => exprs(other, name, local),
                })
            }
            Expr::ForLoop(item) => statements(&item.body, name, local),
            Expr::While(item) => statements(&item.body, name, local),
            Expr::Loop(item) => statements(&item.body, name, local),
            _ => None,
        }
    }

    statements(block, name, local)
}

fn shadowed_local(block: &syn::Block, name: &str) -> Option<proc_macro2::Span> {
    find_local_span(block, name, |local, name| {
        (pattern_ident(&local.pat).is_some_and(|id| id == name))
            .then(|| local.pat.span())
    })
}

fn mut_reborrow(block: &syn::Block, name: &str) -> Option<proc_macro2::Span> {
    fn reborrow(expr: &Expr, name: &str) -> bool {
        let Expr::Reference(reference) = expr else {
            return false;
        };
        if reference.mutability.is_none() {
            return false;
        }
        match strip_reference(&reference.expr) {
            Expr::Path(path) => {
                path.path.get_ident().is_some_and(|id| id == name)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                let Expr::Path(path) = strip_reference(&unary.expr) else {
                    return false;
                };
                path.path.get_ident().is_some_and(|id| id == name)
            }
            _ => false,
        }
    }

    find_local_span(block, name, |local, name| {
        let init = local.init.as_ref()?;
        reborrow(&init.expr, name).then(|| init.expr.span())
    })
}

fn implicit_macro_capture(
    block: &syn::Block,
    name: &str,
) -> Option<proc_macro2::Span> {
    use proc_macro2::TokenTree;

    #[allow(clippy::while_let_on_iterator)]
    fn literal_placeholders(literal: &str) -> Vec<String> {
        let raw = literal.trim_start().starts_with('r');
        let text = literal
            .trim_start_matches('r')
            .trim_matches('#')
            .trim_matches('"');
        let mut out = Vec::new();
        let mut chars = text.chars().peekable();
        while let Some(character) = chars.next() {
            if !raw && character == '\\' {
                chars.next();
                continue;
            }
            if character == '{' && chars.peek() == Some(&'{') {
                chars.next();
                continue;
            }
            if character == '{' {
                let mut placeholder = String::new();
                while let Some(next) = chars.next() {
                    if next == '}' {
                        break;
                    }
                    if next == ':' {
                        break;
                    }
                    placeholder.push(next);
                }
                if !placeholder.is_empty()
                    && placeholder
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    out.push(placeholder);
                }
            }
        }
        out
    }

    fn tokens(stream: proc_macro2::TokenStream, name: &str) -> bool {
        let items: Vec<TokenTree> = stream.into_iter().collect();
        let explicit = items.iter().enumerate().any(|(index, token)| {
            matches!(token, TokenTree::Ident(ident) if ident == name)
                && matches!(
                    items.get(index + 1),
                    Some(TokenTree::Punct(punct))
                        if punct.as_char() == '='
                            && punct.spacing() == proc_macro2::Spacing::Alone
                )
        });
        items.iter().any(|token| match token {
            TokenTree::Literal(literal) => {
                !explicit
                    && literal_placeholders(&literal.to_string())
                        .iter()
                        .any(|key| key == name)
            }
            TokenTree::Group(group) => tokens(group.stream(), name),
            _ => false,
        })
    }

    fn walk(expr: &Expr, name: &str) -> bool {
        match expr {
            Expr::Macro(item) => tokens(item.mac.tokens.clone(), name),
            Expr::Block(item) => body(&item.block, name),
            Expr::If(item) => {
                walk(&item.cond, name)
                    || body(&item.then_branch, name)
                    || item
                        .else_branch
                        .as_ref()
                        .is_some_and(|(_, branch)| walk(branch, name))
            }
            Expr::Match(item) => {
                walk(&item.expr, name)
                    || item.arms.iter().any(|arm| walk(&arm.body, name))
            }
            Expr::ForLoop(item) => {
                walk(&item.expr, name) || body(&item.body, name)
            }
            Expr::While(item) => {
                walk(&item.cond, name) || body(&item.body, name)
            }
            Expr::Loop(item) => body(&item.body, name),
            Expr::Call(item) => {
                walk(&item.func, name)
                    || item.args.iter().any(|arg| walk(arg, name))
            }
            Expr::MethodCall(item) => {
                walk(&item.receiver, name)
                    || item.args.iter().any(|arg| walk(arg, name))
            }
            Expr::Assign(item) => {
                walk(&item.left, name) || walk(&item.right, name)
            }
            Expr::Unary(item) => walk(&item.expr, name),
            Expr::Binary(item) => {
                walk(&item.left, name) || walk(&item.right, name)
            }
            Expr::Paren(item) => walk(&item.expr, name),
            Expr::Group(item) => walk(&item.expr, name),
            Expr::Reference(item) => walk(&item.expr, name),
            Expr::Try(item) => walk(&item.expr, name),
            Expr::Return(item) => {
                item.expr.as_ref().is_some_and(|value| walk(value, name))
            }
            Expr::Field(item) => walk(&item.base, name),
            Expr::Index(item) => {
                walk(&item.expr, name) || walk(&item.index, name)
            }
            Expr::Array(item) => item.elems.iter().any(|item| walk(item, name)),
            Expr::Tuple(item) => item.elems.iter().any(|item| walk(item, name)),
            Expr::Struct(item) => {
                item.fields.iter().any(|field| walk(&field.expr, name))
            }
            _ => false,
        }
    }

    fn body(block: &syn::Block, name: &str) -> bool {
        block.stmts.iter().any(|stmt| match stmt {
            Stmt::Expr(expr, _) => walk(expr, name),
            Stmt::Local(local) => local
                .init
                .as_ref()
                .is_some_and(|init| walk(&init.expr, name)),
            _ => false,
        })
    }

    body(block, name).then_some(proc_macro2::Span::call_site())
}

fn plain_mut_scalar(ty: &Type) -> bool {
    let Type::Reference(reference) = ty else {
        return false;
    };
    if reference.mutability.is_none() {
        return false;
    }
    matches!(
        type_text(&reference.elem).as_str(),
        "bool"
            | "char"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
    )
}

fn helper_output_is_closure(function: &ItemFn) -> bool {
    let syn::ReturnType::Type(_, ty) = &function.sig.output else {
        return false;
    };
    let text = quote::ToTokens::to_token_stream(ty).to_string();
    text.split(|character: char| {
        !character.is_alphanumeric() && character != '_'
    })
    .any(|word| matches!(word, "Fn" | "FnMut" | "FnOnce" | "impl"))
}

fn param_ident(expr: &Expr, name: &str) -> bool {
    match strip_reference(expr) {
        Expr::Path(path) => path.path.get_ident().is_some_and(|id| id == name),
        Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
            param_ident(&unary.expr, name)
        }
        _ => false,
    }
}

/// Whether `expr` hands the named parameter on as a `&mut` reborrow: a
/// bare move of the parameter or an explicit `&mut` of the parameter
/// itself. A deref reborrow (`&mut *p`) is an attempted forward that
/// stays rejected.
fn forward_arg(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Paren(paren) => forward_arg(&paren.expr, name),
        Expr::Group(group) => forward_arg(&group.expr, name),
        Expr::Reference(reference) if reference.mutability.is_some() => {
            matches!(
                strip_reference(&reference.expr),
                Expr::Path(path) if path.path.get_ident().is_some_and(|id| id == name)
            )
        }
        Expr::Path(path) => path.path.get_ident().is_some_and(|id| id == name),
        _ => false,
    }
}

fn attempted_forward(expr: &Expr, name: &str) -> bool {
    match expr {
        Expr::Paren(paren) => attempted_forward(&paren.expr, name),
        Expr::Group(group) => attempted_forward(&group.expr, name),
        Expr::Reference(reference) if reference.mutability.is_some() => {
            param_ident(&reference.expr, name)
        }
        _ => false,
    }
}

/// Walks one helper body proving every forward of a `&mut` scalar
/// parameter lands on a helper that inlines with its own writeback.
/// Unshielded uses of the parameter (escapes, plain reassignment, stores
/// into containers) fail the check.
pub(crate) struct ForwardVisit<'a> {
    prove: ForwardProof<'a>,
    name: String,
    shielded: usize,
    ok: bool,
    seen: Vec<String>,
}

impl syn::visit::Visit<'_> for ForwardVisit<'_> {
    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Path(path) => {
                if self.shielded == 0
                    && path
                        .path
                        .get_ident()
                        .is_some_and(|id| *id == self.name.as_str())
                {
                    self.ok = false;
                }
            }
            Expr::Call(call) => {
                self.visit_expr(&call.func);
                for (index, argument) in call.args.iter().enumerate() {
                    let forward = forward_arg(argument, &self.name);
                    let attempted = attempted_forward(argument, &self.name);
                    if forward {
                        if !(self.prove)(call, index, &self.seen) {
                            self.ok = false;
                        }
                    } else if attempted {
                        self.ok = false;
                    } else {
                        self.visit_expr(argument);
                    }
                }
            }
            Expr::MethodCall(call) => {
                self.shielded += 1;
                self.visit_expr(&call.receiver);
                self.shielded -= 1;
                for argument in &call.args {
                    if forward_arg(argument, &self.name)
                        || attempted_forward(argument, &self.name)
                    {
                        self.ok = false;
                    } else {
                        self.visit_expr(argument);
                    }
                }
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                self.shielded += 1;
                self.visit_expr(&unary.expr);
                self.shielded -= 1;
            }
            Expr::Reference(reference) if reference.mutability.is_none() => {
                self.shielded += 1;
                self.visit_expr(&reference.expr);
                self.shielded -= 1;
            }
            Expr::Reference(reference) => {
                self.visit_expr(&reference.expr);
            }
            Expr::Closure(closure) => {
                self.visit_expr(&closure.body);
            }
            _ => syn::visit::visit_expr(self, expr),
        }
    }
}
fn call_args_mut(block: &syn::Block, name: &str, is_mut: MutPredicate) -> bool {
    fn argument(expr: &Expr, name: &str) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => {
                path.path.get_ident().is_some_and(|id| id == name)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                argument(&unary.expr, name)
            }
            Expr::Paren(paren) => argument(&paren.expr, name),
            Expr::Group(group) => argument(&group.expr, name),
            _ => false,
        }
    }

    fn walk(expr: &Expr, name: &str, is_mut: MutPredicate) -> bool {
        match expr {
            Expr::Call(item) => {
                item.args.iter().enumerate().any(|(index, arg)| {
                    is_mut(item, index) && argument(arg, name)
                }) || walk(&item.func, name, is_mut)
                    || item.args.iter().any(|arg| walk(arg, name, is_mut))
            }
            Expr::MethodCall(item) => {
                item.args.iter().any(|arg| {
                    matches!(arg, Expr::Reference(reference) if reference.mutability.is_some())
                        && argument(arg, name)
                }) || walk(&item.receiver, name, is_mut)
                    || item.args.iter().any(|arg| walk(arg, name, is_mut))
            }
            Expr::Block(item) => body(&item.block, name, is_mut),
            Expr::If(item) => {
                walk(&item.cond, name, is_mut)
                    || body(&item.then_branch, name, is_mut)
                    || item
                        .else_branch
                        .as_ref()
                        .is_some_and(|(_, branch)| walk(branch, name, is_mut))
            }
            Expr::Match(item) => {
                walk(&item.expr, name, is_mut)
                    || item.arms.iter().any(|arm| walk(&arm.body, name, is_mut))
            }
            Expr::ForLoop(item) => body(&item.body, name, is_mut),
            Expr::While(item) => {
                walk(&item.cond, name, is_mut) || body(&item.body, name, is_mut)
            }
            Expr::Loop(item) => body(&item.body, name, is_mut),
            Expr::Closure(item) => walk(&item.body, name, is_mut),
            Expr::Assign(item) => {
                walk(&item.left, name, is_mut)
                    || walk(&item.right, name, is_mut)
            }
            Expr::Unary(item) => walk(&item.expr, name, is_mut),
            Expr::Binary(item) => {
                walk(&item.left, name, is_mut)
                    || walk(&item.right, name, is_mut)
            }
            Expr::Paren(item) => walk(&item.expr, name, is_mut),
            Expr::Group(item) => walk(&item.expr, name, is_mut),
            Expr::Reference(item) => walk(&item.expr, name, is_mut),
            Expr::Try(item) => walk(&item.expr, name, is_mut),
            Expr::Return(item) => item
                .expr
                .as_ref()
                .is_some_and(|value| walk(value, name, is_mut)),
            Expr::Field(item) => walk(&item.base, name, is_mut),
            Expr::Index(item) => {
                walk(&item.expr, name, is_mut)
                    || walk(&item.index, name, is_mut)
            }
            Expr::Array(item) => {
                item.elems.iter().any(|item| walk(item, name, is_mut))
            }
            Expr::Tuple(item) => {
                item.elems.iter().any(|item| walk(item, name, is_mut))
            }
            Expr::Struct(item) => item
                .fields
                .iter()
                .any(|field| walk(&field.expr, name, is_mut)),
            _ => false,
        }
    }

    fn body(block: &syn::Block, name: &str, is_mut: MutPredicate) -> bool {
        block.stmts.iter().any(|stmt| match stmt {
            Stmt::Expr(expr, _) => walk(expr, name, is_mut),
            Stmt::Local(local) => local
                .init
                .as_ref()
                .is_some_and(|init| walk(&init.expr, name, is_mut)),
            _ => false,
        })
    }

    body(block, name, is_mut)
}

fn unsupported_string_mutator(
    block: &syn::Block,
    name: &str,
) -> Option<String> {
    fn walk(expr: &Expr, name: &str, out: &mut Option<String>) {
        if out.is_some() {
            return;
        }
        match expr {
            Expr::MethodCall(call) => {
                if let Expr::Path(path) = strip_reference(&call.receiver)
                    && path.path.get_ident().is_some_and(|id| id == name)
                {
                    let method = call.method.to_string();
                    if matches!(
                        method.as_str(),
                        "insert"
                            | "insert_str"
                            | "remove"
                            | "truncate"
                            | "drain"
                            | "replace_range"
                    ) {
                        *out = Some(method);
                        return;
                    }
                }
                walk(&call.receiver, name, out);
                for argument in &call.args {
                    walk(argument, name, out);
                }
            }
            Expr::Block(item) => body(&item.block, name, out),
            Expr::If(item) => {
                walk(&item.cond, name, out);
                body(&item.then_branch, name, out);
                if let Some((_, branch)) = &item.else_branch {
                    walk(branch, name, out);
                }
            }
            Expr::Match(item) => {
                walk(&item.expr, name, out);
                for arm in &item.arms {
                    walk(&arm.body, name, out);
                }
            }
            Expr::ForLoop(item) => body(&item.body, name, out),
            Expr::While(item) => {
                walk(&item.cond, name, out);
                body(&item.body, name, out);
            }
            Expr::Loop(item) => body(&item.body, name, out),
            Expr::Closure(item) => walk(&item.body, name, out),
            Expr::Call(item) => {
                walk(&item.func, name, out);
                for argument in &item.args {
                    walk(argument, name, out);
                }
            }
            Expr::Assign(item) => {
                walk(&item.left, name, out);
                walk(&item.right, name, out);
            }
            Expr::Unary(item) => walk(&item.expr, name, out),
            Expr::Binary(item) => {
                walk(&item.left, name, out);
                walk(&item.right, name, out);
            }
            Expr::Paren(item) => walk(&item.expr, name, out),
            Expr::Group(item) => walk(&item.expr, name, out),
            Expr::Reference(item) => walk(&item.expr, name, out),
            Expr::Try(item) => walk(&item.expr, name, out),
            Expr::Return(item) => {
                if let Some(value) = &item.expr {
                    walk(value, name, out);
                }
            }
            Expr::Field(item) => walk(&item.base, name, out),
            Expr::Index(item) => {
                walk(&item.expr, name, out);
                walk(&item.index, name, out);
            }
            _ => {}
        }
    }

    fn body(block: &syn::Block, name: &str, out: &mut Option<String>) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Expr(expr, _) => walk(expr, name, out),
                Stmt::Local(local) => {
                    if let Some(init) = &local.init {
                        walk(&init.expr, name, out);
                    }
                }
                _ => {}
            }
        }
    }

    let mut out = None;
    body(block, name, &mut out);
    out
}

fn assigned_params(block: &syn::Block) -> std::collections::HashSet<String> {
    fn collect(expr: &Expr, out: &mut std::collections::HashSet<String>) {
        match expr {
            Expr::Assign(item) => {
                target(&item.left, out);
                collect(&item.right, out);
            }
            Expr::Closure(item) => collect(&item.body, out),
            Expr::Block(item) => body(&item.block, out),
            Expr::If(item) => {
                collect(&item.cond, out);
                body(&item.then_branch, out);
                if let Some((_, branch)) = &item.else_branch {
                    collect(branch, out);
                }
            }
            Expr::Match(item) => {
                collect(&item.expr, out);
                for arm in &item.arms {
                    collect(&arm.body, out);
                }
            }
            Expr::ForLoop(item) => body(&item.body, out),
            Expr::While(item) => body(&item.body, out),
            Expr::Loop(item) => body(&item.body, out),
            Expr::MethodCall(item) => {
                collect(&item.receiver, out);
                for argument in &item.args {
                    collect(argument, out);
                }
            }
            Expr::Call(item) => {
                collect(&item.func, out);
                for argument in &item.args {
                    collect(argument, out);
                }
            }
            Expr::Unary(item) => collect(&item.expr, out),
            Expr::Binary(item) => {
                collect(&item.left, out);
                collect(&item.right, out);
            }
            Expr::Paren(item) => collect(&item.expr, out),
            Expr::Group(item) => collect(&item.expr, out),
            Expr::Reference(item) => collect(&item.expr, out),
            Expr::Try(item) => collect(&item.expr, out),
            Expr::Return(item) => {
                if let Some(value) = &item.expr {
                    collect(value, out);
                }
            }
            Expr::Field(item) => collect(&item.base, out),
            Expr::Index(item) => {
                collect(&item.expr, out);
                collect(&item.index, out);
            }
            Expr::Array(item) => {
                for element in &item.elems {
                    collect(element, out);
                }
            }
            Expr::Tuple(item) => {
                for element in &item.elems {
                    collect(element, out);
                }
            }
            Expr::Struct(item) => {
                for field in &item.fields {
                    collect(&field.expr, out);
                }
            }
            _ => {}
        }
    }

    fn target(expr: &Expr, out: &mut std::collections::HashSet<String>) {
        match strip_reference(expr) {
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                target(&unary.expr, out);
            }
            Expr::Path(path) => {
                if let Some(name) = path.path.get_ident() {
                    out.insert(name.to_string());
                }
            }
            Expr::Tuple(tuple) => {
                for element in &tuple.elems {
                    target(element, out);
                }
            }
            Expr::Paren(paren) => target(&paren.expr, out),
            Expr::Group(group) => target(&group.expr, out),
            Expr::Array(array) => {
                for element in &array.elems {
                    target(element, out);
                }
            }
            _ => {}
        }
    }

    fn body(block: &syn::Block, out: &mut std::collections::HashSet<String>) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Expr(expr, _) => collect(expr, out),
                Stmt::Local(local) => {
                    if let Some(init) = &local.init {
                        collect(&init.expr, out);
                    }
                }
                _ => {}
            }
        }
    }

    let mut out = std::collections::HashSet::new();
    body(block, &mut out);
    out
}

fn strip_strings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut quoted = false;
    let mut escaped = false;
    for character in text.chars() {
        if quoted {
            out.push(' ');
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                quoted = false;
            }
        } else if character == '"' {
            quoted = true;
            out.push(' ');
        } else {
            out.push(character);
        }
    }
    out
}

fn copy_back_returns(
    body: &str,
    write_backs: &[(String, String)],
    string_params: StringParams,
) -> (String, bool) {
    let mut out = String::with_capacity(body.len());
    let mut blocks: Vec<bool> = Vec::new();
    let mut nested_depth = 0usize;
    let mut ends_in_return = false;
    for line in body.split_inclusive('\n') {
        let trimmed = line.trim_start_matches(' ');
        let indent = &line[..line.len() - trimmed.len()];
        let newline = trimmed.ends_with('\n');
        let content = trimmed.strip_suffix('\n').unwrap_or(trimmed);
        let scan = strip_strings(content);
        let one_line = scan.contains(" end") || scan.contains("end)");
        if (scan.contains("function(") || scan.contains("(function()"))
            && !one_line
        {
            blocks.push(true);
        } else if !one_line
            && !scan.trim_start().starts_with("elseif")
            && (scan == "do"
                || scan.ends_with(" then")
                || scan.ends_with(" do"))
        {
            blocks.push(false);
        }
        if content.trim() == FRAME_START {
            nested_depth = nested_depth.saturating_add(1);
        } else if content.trim() == FRAME_END {
            nested_depth = nested_depth.saturating_sub(1);
        }
        let mut line = content.to_owned();
        for (name, _, _, _) in string_params {
            if nested_depth > 0 {
                continue;
            }
            if let Some(value) = line
                .strip_prefix(&format!("table.insert({name}, "))
                .and_then(|rest| rest.strip_suffix(')'))
            {
                line = format!("{name} = {name} .. ({value})");
            } else if line == format!("table.clear({name})") {
                line = format!("{name} = \"\"");
            }
        }
        let outside_function =
            nested_depth == 0 && !blocks.iter().any(|function| *function);
        let early_return = outside_function && scan.contains("then return end");
        ends_in_return = outside_function
            && scan.trim_start().starts_with("return")
            && !scan
                .trim_start()
                .strip_prefix("return")
                .is_some_and(|rest| {
                    rest.starts_with(|c: char| {
                        c.is_ascii_alphanumeric() || c == '_'
                    })
                });
        if ends_in_return || early_return {
            for (target, name) in write_backs {
                out.push_str(indent);
                out.push_str(target);
                out.push_str(" = ");
                out.push_str(name);
                out.push('\n');
            }
        }
        out.push_str(indent);
        out.push_str(&line);
        if newline {
            out.push('\n');
        }
        if content.starts_with("end") {
            blocks.pop();
        }
    }
    (out, ends_in_return)
}

#[derive(Default)]
pub(crate) struct Scan {
    pub(crate) return_span: Option<proc_macro2::Span>,
    pub(crate) try_span: Option<proc_macro2::Span>,
    pub(crate) closure_span: Option<proc_macro2::Span>,
}

impl Scan {
    pub(super) fn block(&mut self, block: &syn::Block) {
        for stmt in &block.stmts {
            self.stmt(stmt);
        }
    }

    pub(super) fn stmt(&mut self, stmt: &Stmt) {
        match stmt {
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    self.expr(&init.expr);
                    if let Some((_, diverge)) = &init.diverge {
                        self.expr(diverge);
                    }
                }
            }
            Stmt::Expr(expr, _) => self.expr(expr),
            _ => {}
        }
    }

    pub(super) fn expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Return(item) => {
                if self.return_span.is_none() {
                    self.return_span = Some(item.span());
                }
                if let Some(value) = &item.expr {
                    self.expr(value);
                }
            }
            Expr::Try(item) => {
                if self.try_span.is_none() {
                    self.try_span = Some(item.span());
                }
                self.expr(&item.expr);
            }
            Expr::Closure(item) => {
                if self.closure_span.is_none() {
                    self.closure_span = Some(item.span());
                }
                self.expr(&item.body);
            }
            Expr::Block(item) => self.block(&item.block),
            Expr::If(item) => {
                self.expr(&item.cond);
                self.block(&item.then_branch);
                if let Some((_, branch)) = &item.else_branch {
                    self.expr(branch);
                }
            }
            Expr::Match(item) => {
                self.expr(&item.expr);
                for arm in &item.arms {
                    if let Pat::Guard(guard) = &arm.pat {
                        self.expr(&guard.guard);
                    }
                    self.expr(&arm.body);
                }
            }
            Expr::ForLoop(item) => {
                self.expr(&item.expr);
                self.block(&item.body);
            }
            Expr::While(item) => {
                self.expr(&item.cond);
                self.block(&item.body);
            }
            Expr::Loop(item) => self.block(&item.body),
            Expr::Let(item) => self.expr(&item.expr),
            Expr::Binary(item) => {
                self.expr(&item.left);
                self.expr(&item.right);
            }
            Expr::Unary(item) => self.expr(&item.expr),
            Expr::Paren(item) => self.expr(&item.expr),
            Expr::Group(item) => self.expr(&item.expr),
            Expr::Reference(item) => self.expr(&item.expr),
            Expr::Assign(item) => {
                self.expr(&item.left);
                self.expr(&item.right);
            }
            Expr::Cast(item) => self.expr(&item.expr),
            Expr::Field(item) => self.expr(&item.base),
            Expr::Index(item) => {
                self.expr(&item.expr);
                self.expr(&item.index);
            }
            Expr::MethodCall(item) => {
                self.expr(&item.receiver);
                for argument in &item.args {
                    self.expr(argument);
                }
            }
            Expr::Call(item) => {
                self.expr(&item.func);
                for argument in &item.args {
                    self.expr(argument);
                }
            }
            Expr::Array(item) => {
                for element in &item.elems {
                    self.expr(element);
                }
            }
            Expr::Tuple(item) => {
                for element in &item.elems {
                    self.expr(element);
                }
            }
            Expr::Struct(item) => {
                for field in &item.fields {
                    self.expr(&field.expr);
                }
            }
            _ => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct BodyCheck {
    pub(crate) needs_iife: bool,
}

fn check_body(function: &ItemFn, mode: Inline) -> Result<BodyCheck, Error> {
    let mut scan = Scan::default();
    scan.block(&function.block);
    let tail_return = matches!(
        function.block.stmts.last(),
        Some(Stmt::Expr(Expr::Return(_), _))
    );
    let needs_iife = (scan.return_span.is_some()
        && !(tail_return && !matches!(mode, Inline::Statement | Inline::Ops)))
        || scan.try_span.is_some();
    if mode == Inline::Value
        && !matches!(function.block.stmts.last(), Some(Stmt::Expr(_, _)))
    {
        return Err(Error::at(
            function.sig.ident.span(),
            "a value helper must end in an expression",
        ));
    }
    Ok(BodyCheck { needs_iife })
}

mod part;
