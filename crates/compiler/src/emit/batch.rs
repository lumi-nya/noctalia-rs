//! Batching of adjacent native calls in a straight-line block.

use super::*;

pub(crate) struct BatchCall<'a> {
    local: &'a syn::Local,
    call: &'a ExprCall,
    item: NativeFn,
    ty: Ty,
}
impl Runtime {
    pub(crate) fn batch_arg_null_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|name| {
                    Runtime::lookup(emitter_ref, &name.to_string())
                })
                .is_some_and(|ty| ty.null),
            _ => false,
        }
    }

    pub(crate) fn batch_call_rt<'emitter, 'b>(
        emitter_ref: &Emitter<'emitter>,
        stmt: &'b Stmt,
    ) -> Option<BatchCall<'b>> {
        let Stmt::Local(local) = stmt else {
            return None;
        };
        let pattern = match &local.pat {
            Pat::Type(typed) => &*typed.pat,
            other => other,
        };
        let Pat::Ident(pattern) = pattern else {
            return None;
        };
        if pattern.by_ref.is_some() || pattern.mutability.is_some() {
            return None;
        }
        let init = local.init.as_ref()?;
        if init.diverge.is_some() {
            return None;
        }
        let Expr::Call(call) = &*init.expr else {
            return None;
        };
        if !call.args.iter().all(is_batch_arg) {
            return None;
        }
        let helper = Runtime::helper(emitter_ref, call)?;
        let item = emitter_ref.known_native.get(&native_key(&helper))?.clone();
        if item.result {
            return None;
        }
        let returns = return_kind(&helper.function).ok()?;
        if !matches!(returns, Returns::Value(_)) {
            return None;
        }
        Some(BatchCall {
            local,
            call,
            item,
            ty: value_type(returns),
        })
    }
}

fn is_batch_arg(expr: &Expr) -> bool {
    matches!(strip_reference(expr), Expr::Lit(_) | Expr::Path(_))
}

fn arg_uses(expr: &Expr, bound: &BTreeSet<String>) -> bool {
    match strip_reference(expr) {
        Expr::Path(path) => path
            .path
            .get_ident()
            .is_some_and(|name| bound.contains(&name.to_string())),
        _ => false,
    }
}

impl Runtime {
    /// Emits a maximal run of adjacent native calls as one helper request.
    ///
    /// Returns the number of statements consumed. A call qualifies only when
    /// the binding is a plain local and every argument is a literal or an
    /// existing local, so argument evaluation stays ahead of the request in
    /// exactly the same order as the unbatched calls. Calls run in order on
    /// the helper, so a call that uses an earlier result splits the batch.
    pub(crate) fn native_batch_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmts: &[Stmt],
    ) -> Result<usize, Error> {
        if emitter_ref.native_mode == NativeMode::Deny
            || emitter_ref.deferred > 0
        {
            return Ok(0);
        }
        let mut calls = Vec::new();
        for stmt in stmts {
            let Some(call) = Runtime::batch_call_rt(emitter_ref, stmt) else {
                break;
            };
            if call
                .call
                .args
                .iter()
                .any(|arg| Runtime::batch_arg_null_rt(emitter_ref, arg))
            {
                break;
            }
            calls.push(call);
        }
        if calls.len() < 2 {
            return Ok(0);
        }
        let mut bound = BTreeSet::new();
        for entry in &calls {
            if entry.call.args.iter().any(|arg| arg_uses(arg, &bound)) {
                return Ok(0);
            }
            let pattern = match &entry.local.pat {
                Pat::Type(typed) => &*typed.pat,
                other => other,
            };
            if let Pat::Ident(pattern) = pattern {
                bound.insert(pattern.ident.to_string());
            }
        }
        let count = calls.len();
        let table = Runtime::temp(emitter_ref);
        let mut descriptors = Vec::new();
        let mut needs_context = false;
        for (index, entry) in calls.iter().enumerate() {
            if entry.item.params.len() != entry.call.args.len() {
                return Ok(0);
            }
            let mut fields = Vec::new();
            for (param, expr) in entry.item.params.iter().zip(&entry.call.args)
            {
                if param.kind == NativeParamKind::Context {
                    continue;
                }
                let (text, _) = Runtime::expr(emitter_ref, expr)?;
                let name = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {name} = {text}"));
                let key = if is_identifier(&param.name)
                    && !is_luau_keyword(&param.name)
                {
                    param.name.clone()
                } else {
                    format!("[{}]", quote(&param.name))
                };
                fields.push(format!("{key} = {name}"));
            }
            let context = entry
                .item
                .params
                .iter()
                .any(|param| param.kind == NativeParamKind::Context);
            needs_context |= context;
            let args = if fields.is_empty() {
                "{}".to_owned()
            } else {
                format!("{{ {} }}", fields.join(", "))
            };
            descriptors.push(format!(
                "{{ id = {}, name = {}, args = {args}, cache_ms = {}, needs_context = {context} }}",
                quote(&index.to_string()),
                quote(&entry.item.name),
                entry.item.cache_ms,
            ));
        }
        Runtime::line(
            emitter_ref,
            &format!(
                "local {table} = __native.batch({{ {} }})",
                descriptors.join(", ")
            ),
        );
        for (index, entry) in calls.iter().enumerate() {
            let (pattern, hint) = match &entry.local.pat {
                Pat::Type(typed) => (&*typed.pat, Some(&*typed.ty)),
                other => (other, None),
            };
            let Pat::Ident(pattern) = pattern else {
                return Ok(0);
            };
            let name = pattern.ident.to_string();
            let lua = Runtime::bind_name(emitter_ref, &name);
            let ty = hint.map_or(entry.ty, type_hint);
            Runtime::push(emitter_ref, &name, ty);
            Runtime::line(
                emitter_ref,
                &format!("local {lua} = {table}[{}].value", index + 1),
            );
        }
        for entry in calls {
            emitter_ref
                .native_found
                .insert(entry.item.name.clone(), entry.item);
        }
        emitter_ref.uses_native = true;
        emitter_ref.uses_native_context |= needs_context;
        Ok(count)
    }
}
