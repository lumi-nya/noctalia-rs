use super::*;

use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};

/// Builds the mangled Luau name for one strict helper.
fn helper_name(key: &str) -> String {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in key.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("__noctalia_helper_{}_{hash:08x}", sanitize(key))
}

fn has_result_return(helper: &Helper) -> bool {
    matches!(
        &helper.function.sig.output,
        syn::ReturnType::Type(_, ty) if is_result(ty)
    )
}

fn helper_key(helper: &Helper) -> String {
    format!("{}::{}", helper.module, helper.name)
}

fn is_mut_ops_vec(ty: &Type) -> bool {
    matches!(ty, Type::Reference(reference) if reference.mutability.is_some() && is_ops_vec(&reference.elem))
}

/// A binding that cannot change an earlier place argument.
fn quiet_place(binding: &Binding) -> bool {
    matches!(
        binding,
        Binding::Context(_)
            | Binding::Ops(_)
            | Binding::Local {
                place: true,
                silent: true,
                ..
            }
    )
}

/// Helpers that can cross the local-function boundary without changing
/// semantics. Mutable aliases other than `&mut Vec<Op>` still use the inline
/// path, which preserves their writebacks.
fn emittable(helper: &Helper) -> bool {
    if helper.class.is_some() {
        return false;
    }
    typed_args(&helper.function).iter().all(|(pattern, ty)| {
        matches!(pattern, Pat::Ident(_)) && !is_mut_other(ty)
    })
}

fn is_mut_other(ty: &Type) -> bool {
    matches!(ty, Type::Reference(reference) if reference.mutability.is_some() && !is_ops_vec(&reference.elem))
}

/// Whether a helper can hand back `nil` from its tail expression. Strict emit
/// reads the answer at the call site, the way the inline path kept the inferred
/// nullness of the inlined body.
fn returns_null(block: &syn::Block) -> bool {
    fn path_is_null(path: &syn::Path) -> bool {
        path.segments
            .last()
            .is_some_and(|segment| segment.ident == "Null")
    }

    fn macro_is_null(item: &syn::ExprMacro) -> bool {
        let Some(segment) = item.mac.path.segments.last() else {
            return false;
        };
        if segment.ident != "json" {
            return false;
        }
        item.mac
            .tokens
            .to_string()
            .split_whitespace()
            .collect::<String>()
            == "null"
    }

    fn expr_is_null(expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => path_is_null(&path.path),
            Expr::Macro(item) => macro_is_null(item),
            Expr::Paren(item) => expr_is_null(&item.expr),
            Expr::Group(item) => expr_is_null(&item.expr),
            Expr::Block(item) => returns_null(&item.block),
            Expr::If(item) => {
                let Some((_, branch)) = &item.else_branch else {
                    return false;
                };
                expr_is_null(&Expr::Block(syn::ExprBlock {
                    attrs: Vec::new(),
                    label: None,
                    block: item.then_branch.clone(),
                })) && expr_is_null(branch)
            }
            Expr::Match(item) => {
                !item.arms.is_empty()
                    && item.arms.iter().all(|arm| expr_is_null(&arm.body))
            }
            Expr::Return(item) => {
                item.expr.as_deref().is_some_and(expr_is_null)
            }
            _ => false,
        }
    }

    let Some(last) = block.stmts.last() else {
        return true;
    };
    match last {
        Stmt::Expr(expr, _) => expr_is_null(expr),
        _ => false,
    }
}

/// Names bound by a pattern, so discovery does not mistake a local for a crate
/// function that happens to share its name.
fn pattern_names(pattern: &Pat, out: &mut BTreeSet<String>) {
    match pattern {
        Pat::Ident(ident) => {
            if ident.ident != "_" {
                out.insert(ident.ident.to_string());
            }
        }
        Pat::Type(typed) => pattern_names(&typed.pat, out),
        Pat::Paren(paren) => pattern_names(&paren.pat, out),
        Pat::Reference(reference) => pattern_names(&reference.pat, out),
        Pat::Tuple(tuple) => {
            for element in &tuple.elems {
                pattern_names(element, out);
            }
        }
        Pat::TupleStruct(tuple) => {
            for element in &tuple.elems {
                pattern_names(element, out);
            }
        }
        Pat::Struct(item) => {
            for field in &item.fields {
                pattern_names(&field.pat, out);
            }
        }
        Pat::Slice(slice) => {
            for element in &slice.elems {
                pattern_names(element, out);
            }
        }
        Pat::Or(or) => {
            for case in &or.cases {
                pattern_names(case, out);
            }
        }
        Pat::Guard(guard) => pattern_names(&guard.pat, out),
        _ => {}
    }
}

pub(crate) struct Discovery<'a> {
    program: &'a Program,
    helpers: BTreeMap<String, Helper>,
    scopes: Vec<BTreeSet<String>>,
}

impl<'a> Discovery<'a> {
    fn new(program: &'a Program) -> Self {
        Self {
            program,
            helpers: BTreeMap::new(),
            scopes: vec![BTreeSet::new()],
        }
    }

    fn push(&mut self) {
        self.scopes.push(BTreeSet::new());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: String) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name);
        }
    }

    fn bound(&self, name: &str) -> bool {
        self.scopes.iter().rev().any(|scope| scope.contains(name))
    }

    fn note(&mut self, module: &str, path: &syn::Path) {
        let Some(segments) = path_segments(path) else {
            return;
        };
        if let Some(first) = segments.first()
            && self.bound(first)
        {
            return;
        }
        let Some(resolved) = self.program.resolve(module, &segments) else {
            return;
        };
        let key = format!("{}::{}", resolved.module, segments.join("::"));
        if self.helpers.contains_key(&key) {
            return;
        }
        self.helpers.insert(
            key,
            Helper {
                module: resolved.module.clone(),
                function: resolved.function.clone(),
                name: segments.join("::"),
                class: None,
            },
        );
    }

    fn block(&mut self, module: &str, block: &syn::Block) {
        self.push();
        for statement in &block.stmts {
            match statement {
                Stmt::Local(local) => {
                    if let Some(init) = &local.init {
                        self.expr(module, &init.expr);
                        if let Some((_, diverge)) = &init.diverge {
                            self.expr(module, diverge);
                        }
                    }
                    let mut names = BTreeSet::new();
                    pattern_names(&local.pat, &mut names);
                    for name in names {
                        self.bind(name);
                    }
                }
                Stmt::Expr(expr, _) => self.expr(module, expr),
                Stmt::Item(syn::Item::Static(item)) => {
                    self.expr(module, &item.expr)
                }
                Stmt::Item(syn::Item::Const(item)) => {
                    self.expr(module, &item.expr)
                }
                _ => {}
            }
        }
        self.pop();
    }

    fn arm(&mut self, module: &str, arm: &syn::Arm) {
        self.push();
        let mut names = BTreeSet::new();
        pattern_names(&arm.pat, &mut names);
        for name in names {
            self.bind(name);
        }
        if let Pat::Guard(guard) = &arm.pat {
            self.expr(module, &guard.guard);
        }
        self.expr(module, &arm.body);
        self.pop();
    }

    fn closure(&mut self, module: &str, closure: &syn::ExprClosure) {
        self.push();
        for input in &closure.inputs {
            let pattern = match input {
                Pat::Type(typed) => &*typed.pat,
                other => other,
            };
            let mut names = BTreeSet::new();
            pattern_names(pattern, &mut names);
            for name in names {
                self.bind(name);
            }
        }
        self.expr(module, &closure.body);
        self.pop();
    }

    /// Walks the expressions inside a supported macro, so a helper that only
    /// appears in `vec![...]` or `format!(...)` is still discovered.
    fn mac(&mut self, module: &str, item: &syn::ExprMacro) {
        let Ok(group) =
            syn::parse2::<Expr>(TokenStream::from(TokenTree::Group(
                Group::new(Delimiter::Parenthesis, item.mac.tokens.clone()),
            )))
        else {
            return;
        };
        self.expr(module, &group);
    }

    fn expr(&mut self, module: &str, expr: &Expr) {
        match expr {
            Expr::Array(item) => {
                for element in &item.elems {
                    self.expr(module, element);
                }
            }
            Expr::Assign(item) => {
                self.expr(module, &item.left);
                self.expr(module, &item.right);
            }
            Expr::Binary(item) => {
                self.expr(module, &item.left);
                self.expr(module, &item.right);
            }
            Expr::Block(item) => self.block(module, &item.block),
            Expr::Call(item) => {
                self.expr(module, &item.func);
                for argument in &item.args {
                    self.expr(module, argument);
                }
                self.call(module, item);
            }
            Expr::Cast(item) => self.expr(module, &item.expr),
            Expr::Closure(item) => self.closure(module, item),
            Expr::Field(item) => self.expr(module, &item.base),
            Expr::ForLoop(item) => {
                self.expr(module, &item.expr);
                self.push();
                let mut names = BTreeSet::new();
                pattern_names(&item.pat, &mut names);
                for name in names {
                    self.bind(name);
                }
                self.block(module, &item.body);
                self.pop();
            }
            Expr::Group(item) => self.expr(module, &item.expr),
            Expr::If(item) => {
                self.expr(module, &item.cond);
                self.block(module, &item.then_branch);
                if let Some((_, branch)) = &item.else_branch {
                    self.expr(module, branch);
                }
            }
            Expr::Index(item) => {
                self.expr(module, &item.expr);
                self.expr(module, &item.index);
            }
            Expr::Let(item) => self.expr(module, &item.expr),
            Expr::Loop(item) => self.block(module, &item.body),
            Expr::Macro(item) => self.mac(module, item),
            Expr::Match(item) => {
                self.expr(module, &item.expr);
                for arm in &item.arms {
                    self.arm(module, arm);
                }
            }
            Expr::MethodCall(item) => {
                self.expr(module, &item.receiver);
                for argument in &item.args {
                    self.expr(module, argument);
                }
            }
            Expr::Paren(item) => self.expr(module, &item.expr),
            Expr::Path(item) => self.note(module, &item.path),
            Expr::Range(item) => {
                if let Some(start) = &item.start {
                    self.expr(module, start);
                }
                if let Some(end) = &item.end {
                    self.expr(module, end);
                }
            }
            Expr::Reference(item) => self.expr(module, &item.expr),
            Expr::Repeat(item) => {
                self.expr(module, &item.expr);
                self.expr(module, &item.len);
            }
            Expr::Return(item) => {
                if let Some(value) = &item.expr {
                    self.expr(module, value);
                }
            }
            Expr::Struct(item) => {
                for field in &item.fields {
                    self.expr(module, &field.expr);
                }
                if let Some(rest) = &item.rest {
                    self.expr(module, rest);
                }
            }
            Expr::Try(item) => self.expr(module, &item.expr),
            Expr::Tuple(item) => {
                for element in &item.elems {
                    self.expr(module, element);
                }
            }
            Expr::Unary(item) => self.expr(module, &item.expr),
            Expr::While(item) => {
                self.expr(module, &item.cond);
                self.block(module, &item.body);
            }
            _ => {}
        }
    }

    fn call(&mut self, module: &str, call: &ExprCall) {
        let Expr::Path(path) = &*call.func else {
            return;
        };
        self.note(module, &path.path);
    }
}

/// Every reachable helper, discovered through a worklist so a helper reached
/// only through another helper is still queued exactly once.
pub(crate) type Discovered = (BTreeMap<String, Helper>, BTreeSet<String>);

impl<'a> Discovery<'a> {
    fn collect(
        mut self,
        module: &str,
        block: &syn::Block,
    ) -> Result<Discovered, Error> {
        self.block(module, block);
        let mut queue = self.helpers.keys().cloned().collect::<Vec<_>>();
        let mut seen = queue.iter().cloned().collect::<BTreeSet<String>>();
        let mut index = 0;
        while let Some(key) = queue.get(index).cloned() {
            index = index.saturating_add(1);
            let Some(helper) = self.helpers.get(&key).cloned() else {
                continue;
            };
            self.block(&helper.module, &helper.function.block);
            for key in self.helpers.keys().cloned().collect::<Vec<_>>() {
                if seen.insert(key.clone()) {
                    queue.push(key);
                }
            }
        }
        let helpers = self
            .helpers
            .into_iter()
            .filter(|(_, helper)| emittable(helper))
            .collect::<BTreeMap<_, _>>();
        let mut null = BTreeSet::new();
        for (key, helper) in &helpers {
            let returns = return_kind(&helper.function)?;
            if matches!(returns, Returns::Value(ty) if ty.base == Base::Value)
                && returns_null(&helper.function.block)
            {
                null.insert(key.clone());
            }
        }
        Ok((helpers, null))
    }
}

fn context_name(helper: &Helper, fallback: &str) -> String {
    typed_args(&helper.function)
        .iter()
        .find_map(|(pattern, ty)| {
            if is_context(ty)
                && let Pat::Ident(pattern) = pattern
            {
                Some(pattern.ident.to_string())
            } else {
                None
            }
        })
        .unwrap_or_else(|| fallback.to_owned())
}
impl Runtime {
    pub(crate) fn emit_helper_definition_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        name: &str,
    ) -> Result<(), Error> {
        let returns = return_kind(&helper.function)?;
        let params = typed_args(&helper.function);
        let args = (0..params.len())
            .map(|index| format!("__arg{index}"))
            .collect::<Vec<_>>();
        Runtime::push_scope(emitter_ref);
        for arg in &args {
            if let Some(scope) = emitter_ref.kw_scopes.last_mut() {
                scope.insert(arg.clone(), arg.clone());
            }
        }
        Runtime::line(
            emitter_ref,
            &format!("{name} = function({})", args.join(", ")),
        );
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        push_param_width_scope();
        let saved_module =
            std::mem::replace(&mut emitter_ref.module, helper.module.clone());
        emitter_ref
            .constant_scopes
            .push(Runtime::module_constants(emitter_ref, &helper.module));
        let helper_ctx = context_name(helper, &emitter_ref.ctx);
        let saved_ctx = std::mem::replace(&mut emitter_ref.ctx, helper_ctx);
        let saved_target = emitter_ref.tail_target.clone();
        let saved_value_helper = emitter_ref.value_helper;
        let saved_result = emitter_ref.helper_result;
        let saved_pair = emitter_ref.helper_pair;
        emitter_ref.tail_target = None;
        emitter_ref.value_helper = matches!(returns, Returns::Value(_));
        emitter_ref.helper_result =
            matches!(returns, Returns::Ops) || has_result_return(helper);
        emitter_ref.helper_pair =
            has_result_return(helper) && !matches!(returns, Returns::Ops);
        for ((pattern, ty), arg) in params.iter().zip(args.iter()) {
            let Pat::Ident(pattern) = pattern else {
                return Err(Error::at(
                    ty.span(),
                    "helper parameters must be plain identifiers",
                ));
            };
            let param = pattern.ident.to_string();
            let lua = Runtime::bind_name(emitter_ref, &param);
            Runtime::line(emitter_ref, &format!("local {lua} = {arg}"));
            if is_context(ty) {
                emitter_ref.ctx = lua.clone();
                Runtime::push(emitter_ref, &param, Ty::CONTEXT);
            } else if is_mut_ops_vec(ty) || is_ops_vec(ty) {
                Runtime::push(emitter_ref, &param, Ty::OPS);
            } else {
                Runtime::push(emitter_ref, &param, type_hint(ty));
                Runtime::mark_byte_slice(emitter_ref, &param, ty);
            }
            let kind = static_kind(ty);
            if kind != StaticKind::Value {
                emitter_ref.containers.insert(param.clone(), kind);
            }
            if let Some(class) = Runtime::declared_class(emitter_ref, ty) {
                emitter_ref.classes.insert(param.clone(), class);
            }
            if let Some(width) = shape_from_type(ty) {
                add_param_width(&param, width);
            }
        }
        let result = match returns {
            Returns::Unit => {
                Runtime::statement_block(emitter_ref, &helper.function.block)
            }
            Returns::VecOps | Returns::Ops => {
                Runtime::ops_body(emitter_ref, &helper.function.block)
            }
            Returns::Value(_) => {
                Runtime::block_inner(emitter_ref, &helper.function.block, true)
            }
        };
        pop_param_width_scope();
        emitter_ref.helper_pair = saved_pair;
        emitter_ref.helper_result = saved_result;
        emitter_ref.value_helper = saved_value_helper;
        emitter_ref.tail_target = saved_target;
        emitter_ref.ctx = saved_ctx;
        emitter_ref.constant_scopes.pop();
        emitter_ref.module = saved_module;
        emitter_ref.local_statics.pop();
        Runtime::pop_scope(emitter_ref);
        Runtime::pop_scope(emitter_ref);
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        result?;
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    pub(crate) fn merge_helper_body_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        body: &Body,
    ) {
        emitter_ref.events.extend(body.events.iter().cloned());
        emitter_ref
            .negative_events
            .extend(body.negative_events.iter().cloned());
        emitter_ref.uses_event |= body.uses_event;
        emitter_ref.uses_state |= body.uses_state;
        emitter_ref.uses_entry |= body.uses_entry;
        emitter_ref.uses_payload |= body.uses_payload;
        emitter_ref.payload_escapes |= body.payload_escapes;
        emitter_ref.uses_irem |= body.uses_irem;
        emitter_ref.uses_unwrap |= body.uses_unwrap;
        emitter_ref.uses_host_call |= body.uses_host_call;
        emitter_ref.uses_query |= body.uses_query;
        emitter_ref.uses_timers |= body.uses_timers;
        emitter_ref.uses_join |= body.uses_join;
        emitter_ref.uses_bool_or |= body.uses_bool_or;
        emitter_ref.uses_replace |= body.uses_replace;
        emitter_ref.uses_source |= body.uses_source;
        emitter_ref.uses_native |= body.uses_native;
        emitter_ref.uses_native_context |= body.uses_native_context;
        emitter_ref.native_calls =
            emitter_ref.native_calls.saturating_add(body.native_calls);
        emitter_ref.uses_config_table |= body.uses_config_table;
        emitter_ref.uses_translations_table |= body.uses_translations_table;
        emitter_ref.uses_unpack |= body.uses_unpack;
        emitter_ref.uses_pcall |= body.uses_pcall;
        emitter_ref.uses_run_handle |= body.uses_run_handle;
        emitter_ref.uses_http_handle |= body.uses_http_handle;
        emitter_ref.uses_stream_handle |= body.uses_stream_handle;
        emitter_ref.uses_watch_handle |= body.uses_watch_handle;
        emitter_ref.uses_action_dispatch |= body.uses_action_dispatch;
        emitter_ref.actions.extend(body.actions.iter().cloned());
        emitter_ref
            .notify_actions
            .extend(body.notify_actions.iter().cloned());
        for (name, init) in &body.statics {
            emitter_ref.statics.insert(
                name.clone(),
                StaticDef {
                    name: name.clone(),
                    kind: StaticKind::Value,
                    init: init.clone(),
                },
            );
        }
        for native in &body.native {
            emitter_ref
                .native_found
                .entry(native.name.clone())
                .or_insert_with(|| native.clone());
        }
        emitter_ref.emitted |= !body.is_empty;
    }

    pub(crate) fn call_error_check_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        error: &str,
    ) {
        if emitter_ref.helper_result {
            Runtime::line(
                emitter_ref,
                &format!("if {error} ~= nil then return nil, {error} end"),
            );
        } else {
            Runtime::line(
                emitter_ref,
                &format!("if {error} ~= nil then error(tostring({error})) end"),
            );
        }
    }

    pub(crate) fn emit_local_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        name: &str,
        args: &[String],
        mode: Inline,
        span: proc_macro2::Span,
    ) -> Result<Inlined, Error> {
        let returns = return_kind(&helper.function)?;
        let call = format!("{name}({})", args.join(", "));
        let key = helper_key(helper);
        match mode {
            Inline::Value => match returns {
                Returns::Unit => Err(Error::at(
                    span,
                    format!("helper `{}` returns no value", helper.name),
                )),
                Returns::Value(mut ty) => {
                    if has_result_return(helper) {
                        ty.result = true;
                    }
                    if ty.base == Base::Value
                        && emitter_ref.helper_null.contains(&key)
                    {
                        ty.null = true;
                    }
                    Ok(Some((call, ty)))
                }
                Returns::VecOps => Ok(Some((call, Ty::OPS))),
                Returns::Ops => Ok(Some((call, Ty::result(Base::Ops)))),
            },
            Inline::Tail => {
                if emitter_ref.tail_return_exits && has_result_return(helper) {
                    return Err(Error::at(
                        span,
                        "a Result value cannot be bound by a statement match; unwrap it or return it instead",
                    ));
                }
                let target = emitter_ref.tail_target.clone();
                match returns {
                    Returns::Ops => {
                        let value = Runtime::temp(emitter_ref);
                        let error = Runtime::temp(emitter_ref);
                        Runtime::line(
                            emitter_ref,
                            &format!("local {value}, {error} = {call}"),
                        );
                        Runtime::call_error_check_rt(emitter_ref, &error);
                        if let Some(target) = target {
                            Runtime::line(
                                emitter_ref,
                                &format!("{target} = {value}"),
                            );
                        }
                        Runtime::line(emitter_ref, "return");
                    }
                    Returns::Value(ty) if ty.result => {
                        let value = Runtime::temp(emitter_ref);
                        let error = Runtime::temp(emitter_ref);
                        Runtime::line(
                            emitter_ref,
                            &format!("local {value}, {error} = {call}"),
                        );
                        Runtime::call_error_check_rt(emitter_ref, &error);
                        if let Some(target) = target {
                            Runtime::line(
                                emitter_ref,
                                &format!("{target} = {value}"),
                            );
                        } else {
                            Runtime::line(
                                emitter_ref,
                                &format!("return {value}"),
                            );
                        }
                    }
                    Returns::Value(_) => {
                        if let Some(target) = target {
                            Runtime::line(
                                emitter_ref,
                                &format!("{target} = {call}"),
                            );
                        } else {
                            Runtime::line(
                                emitter_ref,
                                &format!("return {call}"),
                            );
                        }
                    }
                    Returns::VecOps | Returns::Unit => {
                        Runtime::line(emitter_ref, &call);
                        if target.is_none() {
                            Runtime::line(emitter_ref, "return");
                        }
                    }
                }
                Ok(Some((String::new(), Ty::VOID)))
            }
            Inline::Statement | Inline::Ops => {
                if matches!(returns, Returns::Ops) {
                    let value = Runtime::temp(emitter_ref);
                    let error = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {value}, {error} = {call}"),
                    );
                    Runtime::call_error_check_rt(emitter_ref, &error);
                } else {
                    Runtime::line(emitter_ref, &call);
                }
                Ok(Some((String::new(), Ty::VOID)))
            }
        }
    }
}

impl Runtime {
    /// A place whose lowering emits no statements and whose index keys are also
    /// statement-free. Nothing after it can change what it reads. A path to a
    /// static that is not registered yet emits its initializer statements on
    /// first use, so it is not statement-free until registration.
    pub(crate) fn statement_free_place_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => {
                let Some(segments) = path_segments(&path.path) else {
                    return true;
                };
                let Some((module, item)) = emitter_ref
                    .program
                    .resolve_static(&emitter_ref.module, &segments)
                else {
                    return true;
                };
                emitter_ref
                    .statics
                    .contains_key(&format!("{}::{}", module, item.ident))
            }
            Expr::Lit(_) => true,
            Expr::Field(field) => {
                Runtime::statement_free_place(emitter_ref, &field.base)
            }
            Expr::Index(index) => {
                Runtime::statement_free_place(emitter_ref, &index.expr)
                    && Runtime::statement_free_place(emitter_ref, &index.index)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::statement_free_place(emitter_ref, &unary.expr)
            }
            _ => false,
        }
    }

    /// Emits one local function per strict helper before the handler body.
    pub(crate) fn emit_local_helpers_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        if !Runtime::strict(emitter_ref) {
            return Ok(());
        }
        let (helpers, null) = Discovery::new(emitter_ref.program)
            .collect(&emitter_ref.module, block)?;
        if helpers.is_empty() {
            return Ok(());
        }
        let names = helpers
            .keys()
            .map(|key| (key.clone(), helper_name(key)))
            .collect::<BTreeMap<_, _>>();
        emitter_ref.local_helpers = names.clone();
        emitter_ref.helper_null = null;
        let owned_strings = emitter_ref.strings.clone();
        let owned_settings = emitter_ref.settings.clone();
        let strings =
            owned_strings.iter().map(String::as_str).collect::<Vec<_>>();
        let settings = owned_settings
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>();
        let mut defs = String::new();
        for name in names.values() {
            let indent = " ".repeat(emitter_ref.indent.saturating_mul(2));
            defs.push_str(&format!("{indent}local {name}\n"));
        }
        for (key, helper) in &helpers {
            let returns = return_kind(&helper.function)?;
            let ctx = context_name(helper, &emitter_ref.ctx);
            let ident = syn::Ident::new(&ctx, proc_macro2::Span::call_site());
            let mut emitter = Runtime::new_emitter(
                &ident,
                None,
                &strings,
                &settings,
                &[],
                emitter_ref.program,
                &helper.module,
                emitter_ref.native_mode,
                emitter_ref.known_native,
                emitter_ref.strict,
                emitter_ref.has_action,
                emitter_ref.has_host_callback,
            );
            emitter.local_helpers = names.clone();
            emitter.helper_null = emitter_ref.helper_null.clone();
            emitter.helper_result =
                matches!(returns, Returns::Ops) || has_result_return(helper);
            emitter.helper_pair =
                has_result_return(helper) && !matches!(returns, Returns::Ops);
            emitter.value_helper = matches!(returns, Returns::Value(_));
            let name = names.get(key).ok_or_else(|| {
                Error::at(helper.function.span(), "missing helper name")
            })?;
            Runtime::emit_helper_definition_rt(&mut emitter, helper, name)?;
            emitter_ref.uses_array_shape |= emitter.uses_array_shape;
            emitter_ref.uses_count_keys |= emitter.uses_count_keys;
            emitter_ref.uses_deep_clone |= emitter.uses_deep_clone;
            emitter_ref.uses_utf8_check |= emitter.uses_utf8_check;
            let body = Runtime::finish(emitter.clone());
            Runtime::merge_helper_body_rt(emitter_ref, &body);
            defs.push_str(&emitter.out);
        }
        emitter_ref.local_defs = defs;
        Ok(())
    }

    /// Calls a local helper, lowering each argument in source order before the
    /// next one runs, so side effects keep their Rust order.
    pub(crate) fn local_invoke_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        call: &ExprCall,
        mode: Inline,
    ) -> Result<Inlined, Error> {
        let key = helper_key(helper);
        let Some(name) = emitter_ref.local_helpers.get(&key).cloned() else {
            return Ok(None);
        };
        let params = typed_args(&helper.function);
        if params.len() != call.args.len() {
            return Err(Error::at(
                call.span(),
                format!(
                    "helper `{}` takes {} arguments but {} were passed",
                    helper.name,
                    params.len(),
                    call.args.len()
                ),
            ));
        }
        let mut args = Vec::new();
        for (index, ((pattern, ty), argument)) in
            params.iter().zip(call.args.iter()).enumerate()
        {
            let binding = Runtime::binding(emitter_ref, pattern, ty, argument)?;
            // A later argument that lowers statements can change a place, so
            // snapshot this one before that happens.
            let keeps = call
                .args
                .iter()
                .skip(index + 1)
                .all(|arg| Runtime::statement_free_place(emitter_ref, arg));
            match binding {
                Binding::Context(_) | Binding::Ops(_) => {
                    args.push("nil".to_owned());
                }
                Binding::Local {
                    text, place: true, ..
                } if keeps => {
                    args.push(text);
                }
                Binding::Local { text, .. } => {
                    let local = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {local} = {text}"),
                    );
                    emitter_ref.staged_args =
                        emitter_ref.staged_args.saturating_add(1);
                    args.push(local);
                }
                Binding::Mut { span, .. } => {
                    return Err(Error::at(
                        span,
                        format!(
                            "helper `{}` has a mutable parameter that strict local functions cannot preserve",
                            helper.name
                        ),
                    ));
                }
            }
        }
        Runtime::emit_local_call_rt(
            emitter_ref,
            helper,
            &name,
            &args,
            mode,
            call.span(),
        )
    }

    pub(crate) fn local_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        mode: Inline,
        span: proc_macro2::Span,
        bindings: Vec<Binding>,
    ) -> Result<Inlined, Error> {
        let key = helper_key(helper);
        let Some(name) = emitter_ref.local_helpers.get(&key).cloned() else {
            return Ok(None);
        };
        let mut args = Vec::new();
        for (index, binding) in bindings.iter().enumerate() {
            let keeps = bindings[index + 1..].iter().all(quiet_place);
            match binding {
                Binding::Context(_) | Binding::Ops(_) => {
                    args.push("nil".to_owned());
                }
                Binding::Local {
                    text, place: true, ..
                } if keeps => {
                    args.push(text.clone());
                }
                Binding::Local { text, .. } => {
                    let arg = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {arg} = {text}"),
                    );
                    emitter_ref.staged_args =
                        emitter_ref.staged_args.saturating_add(1);
                    args.push(arg);
                }
                Binding::Mut { span, .. } => {
                    return Err(Error::at(
                        *span,
                        format!(
                            "helper `{}` has a mutable parameter that strict local functions cannot preserve",
                            helper.name
                        ),
                    ));
                }
            }
        }
        Runtime::emit_local_call_rt(
            emitter_ref,
            helper,
            &name,
            &args,
            mode,
            span,
        )
    }

    pub(crate) fn local_helper_name_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        helper: &Helper,
    ) -> Option<String> {
        emitter_ref.local_helpers.get(&helper_key(helper)).cloned()
    }
}
