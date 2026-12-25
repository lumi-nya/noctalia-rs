use super::*;

impl Runtime {
    pub(crate) fn helper_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        call: &ExprCall,
    ) -> Option<Helper> {
        let Expr::Path(path) = &*call.func else {
            return None;
        };
        let segments = path_segments(&path.path)?;
        let resolved = emitter_ref
            .program
            .resolve(&emitter_ref.module, &segments)?;
        Some(Helper {
            module: resolved.module.clone(),
            function: resolved.function.clone(),
            name: segments.join("::"),
            class: None,
        })
    }

    pub(crate) fn check_inline_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        helper: &Helper,
        mode: Inline,
        returns: Returns,
        span: &proc_macro2::Span,
    ) -> Result<BodyCheck, Error> {
        if emitter_ref.inline_stack.len() >= MAX_INLINE_DEPTH {
            return Err(Error::at(
                *span,
                format!(
                    "inlining `{}` exceeds the depth limit of {MAX_INLINE_DEPTH}",
                    helper.name
                ),
            ));
        }
        if emitter_ref.inline_budget == 0 {
            return Err(Error::at(
                *span,
                format!(
                    "inlining `{}` exceeds the limit of {MAX_INLINE_CALLS} calls per body",
                    helper.name
                ),
            ));
        }
        let key = format!("{}::{}", helper.module, helper.name);
        if emitter_ref
            .inline_stack
            .iter()
            .any(|entry| entry.split('\u{1}').next() == Some(key.as_str()))
        {
            return Err(Error::at(
                *span,
                format!("recursive helper `{}` cannot be inlined", helper.name),
            ));
        }
        match (mode, returns) {
            (Inline::Tail | Inline::Value, Returns::Value(_))
            | (Inline::Tail, Returns::Ops | Returns::Unit)
            | (Inline::Value, Returns::VecOps)
            | (Inline::Statement, Returns::Value(_) | Returns::VecOps) => {}
            (Inline::Statement, Returns::Unit)
            | (Inline::Ops, Returns::VecOps) => {}
            (Inline::Value, Returns::Ops) => {
                return Err(Error::at(
                    *span,
                    format!(
                        "helper `{}` returns `Result<Vec<Op>>` and can only be called in tail position",
                        helper.name
                    ),
                ));
            }
            (Inline::Tail, Returns::VecOps) => {
                return Err(Error::at(
                    *span,
                    format!(
                        "helper `{}` returns `Vec<Op>` and can only be used inside `Ok(...)`",
                        helper.name
                    ),
                ));
            }
            (_, Returns::Ops) => {
                return Err(Error::at(
                    *span,
                    format!(
                        "helper `{}` returns `Result<Vec<Op>>` and must be called in tail position",
                        helper.name
                    ),
                ));
            }
            (Inline::Ops, Returns::Unit | Returns::Value(_)) => {
                return Err(Error::at(
                    *span,
                    format!(
                        "helper `{}` does not build a `Vec<Op>`",
                        helper.name
                    ),
                ));
            }
            (Inline::Value, Returns::Unit) => {
                return Err(Error::at(
                    *span,
                    format!("helper `{}` returns no value", helper.name),
                ));
            }
        }
        check_body(&helper.function, mode)
    }

    pub(crate) fn bindings_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        call: &ExprCall,
    ) -> Result<Vec<Binding>, Error> {
        let params = typed_args(&helper.function);
        emitter_ref.binding_classes.clear();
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
        let mut bindings = Vec::new();
        let mut classes = Vec::new();
        for (index, ((pattern, ty), argument)) in
            params.iter().zip(call.args.iter()).enumerate()
        {
            let mut binding =
                Runtime::binding(emitter_ref, pattern, ty, argument)?;
            let pending = emitter_ref.pending_class.take();
            classes.push(Runtime::declared_class(emitter_ref, ty).or(pending));
            // Arguments lower in source order, but their texts evaluate
            // later at the parameter locals. Snapshot each earlier
            // argument before a later one can emit statements or mutate
            // what its text reads, mirroring `local_invoke`.
            let keeps = call
                .args
                .iter()
                .skip(index + 1)
                .all(|arg| Runtime::statement_free_place(emitter_ref, arg));
            if let Binding::Local { text, place, .. } = &mut binding
                && !keeps
            {
                let local = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {local} = {text}"));
                emitter_ref.staged_args =
                    emitter_ref.staged_args.saturating_add(1);
                if let Some(shape) =
                    emitter_ref.tuple_expr_shapes.get(text).cloned()
                {
                    emitter_ref.tuple_expr_shapes.insert(local.clone(), shape);
                }
                if let Some(types) = emitter_ref.tuple_types.get(text).cloned()
                {
                    emitter_ref.tuple_types.insert(local.clone(), types);
                }
                if let Some(origin) =
                    emitter_ref.tuple_expr_text.get(text).cloned()
                {
                    emitter_ref.tuple_expr_text.insert(local.clone(), origin);
                }
                *text = local;
                *place = false;
            }
            bindings.push(binding);
        }
        emitter_ref.binding_classes = classes;
        Ok(bindings)
    }

    pub(crate) fn binding_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        pattern: &Pat,
        ty: &Type,
        argument: &Expr,
    ) -> Result<Binding, Error> {
        let Pat::Ident(pattern) = pattern else {
            return Err(Error::at(
                ty.span(),
                "helper parameters must be plain identifiers",
            ));
        };
        let name = pattern.ident.to_string();
        let width = shape_from_type(ty);
        if is_context(ty) {
            if !Runtime::is_ctx_expr(emitter_ref, strip_reference(argument)) {
                return Err(Error::at(
                    argument.span(),
                    format!(
                        "argument for `{name}` must be the context passed to the caller"
                    ),
                ));
            }
            return Ok(Binding::Context(name));
        }
        if is_ops_vec(ty) {
            let Expr::Path(path) = strip_reference(argument) else {
                return Err(Error::at(
                    argument.span(),
                    "expected a local `Vec<Op>` for this argument",
                ));
            };
            let Some(ident) = path.path.get_ident() else {
                return Err(Error::at(
                    argument.span(),
                    "expected a local `Vec<Op>` for this argument",
                ));
            };
            if Runtime::lookup(emitter_ref, &ident.to_string()) != Some(Ty::OPS)
            {
                return Err(Error::at(
                    argument.span(),
                    "expected a local `Vec<Op>` for this argument",
                ));
            }
            return Ok(Binding::Ops(name));
        }
        if let Type::Reference(reference) = ty
            && reference.mutability.is_some()
        {
            if matches!(
                &*reference.elem,
                Type::Reference(_)
                    | Type::ImplTrait(_)
                    | Type::TraitObject(_)
                    | Type::Ptr(_)
            ) {
                return Err(Error::at(
                    ty.span(),
                    "`&mut` helper parameters other than `&mut Vec<Op>` cannot be inlined",
                ));
            }
            if let Some(reason) = unsupported_lvalue(argument) {
                return Err(Error::at(
                    argument.span(),
                    format!(
                        "cannot preserve `&mut` aliasing for this argument: {reason}"
                    ),
                ));
            }
            let (text, value) = Runtime::expr(emitter_ref, argument)?;
            let target = mutable_lvalue(argument).then(|| text.clone());
            let operands = lvalue_operands(argument);
            let scalar = is_mut_scalar(&type_text(&reference.elem));
            // A `&mut` argument can rewrite the caller's table.
            if let Some(source) = path_ident(strip_reference(argument)) {
                Runtime::invalidate_literal_json_props(emitter_ref, &source);
            }
            return Ok(Binding::Mut {
                name,
                text,
                ty: value,
                target,
                scalar,
                operands,
                span: argument.span(),
            });
        }
        let before = emitter_ref.out.len();
        let (text, value) = Runtime::expr(emitter_ref, argument)?;
        let silent = emitter_ref.out.len() == before;
        let argument_null = value.null || text == "nil";
        let declared = type_hint(ty);
        let mut value = if declared.base == Base::Value {
            Ty {
                optional: declared.optional,
                ..Ty::VALUE
            }
        } else {
            value
        };
        value.null = argument_null && declared.base == Base::Value;
        if value.null {
            value.element = None;
        }
        let kind = static_kind(ty);
        if kind != StaticKind::Value
            && let Expr::Path(path) = strip_reference(argument)
            && let Some(name) = path.path.get_ident()
        {
            emitter_ref.containers.insert(name.to_string(), kind);
        }
        // A by-value argument aliases the caller's table inside the body.
        // A shared reference cannot write through it, so it stays live.
        let shared = Runtime::is_shared_param_type_rt(ty);
        if !shared && let Some(source) = path_ident(strip_reference(argument)) {
            Runtime::invalidate_literal_json_props(emitter_ref, &source);
        }
        Ok(Binding::Local {
            width,
            name,
            text,
            ty: value,
            container: kind,
            place: Runtime::place_argument_rt(argument),
            silent,
        })
    }

    pub(crate) fn inline_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        mode: Inline,
    ) -> Result<Inlined, Error> {
        let Some(helper) = Runtime::helper(emitter_ref, call) else {
            return Ok(None);
        };
        if let Some(value) =
            Runtime::local_invoke(emitter_ref, &helper, call, mode)?
        {
            return Ok(Some(value));
        }
        let bindings = Runtime::bindings(emitter_ref, &helper, call)?;
        Runtime::inline_resolved(
            emitter_ref,
            helper,
            mode,
            call.span(),
            bindings,
        )
    }

    pub(crate) fn inline_resolved_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: Helper,
        mode: Inline,
        span: proc_macro2::Span,
        bindings: Vec<Binding>,
    ) -> Result<Inlined, Error> {
        let binding_classes = std::mem::take(&mut emitter_ref.binding_classes);
        if Runtime::strict(emitter_ref)
            && let Some(value) = Runtime::local_call(
                emitter_ref,
                &helper,
                mode,
                span,
                bindings.clone(),
            )?
        {
            return Ok(Some(value));
        }
        let returns = return_kind(&helper.function)?;
        let key = native_key(&helper);
        if let Some(known) = emitter_ref.known_native.get(&key).cloned() {
            return Runtime::native_call(
                emitter_ref,
                &known,
                value_type(returns),
                mode,
                span,
                &bindings,
            );
        }
        if emitter_ref.native_mode == NativeMode::Allow
            && let Some(cache_ms) = forced_native(&helper.function)?
        {
            let item = Runtime::register_native(
                emitter_ref,
                &helper,
                cache_ms,
                true,
                "marked `#[native]`",
                span,
            )?;
            return Runtime::native_call(
                emitter_ref,
                &item,
                value_type(returns),
                mode,
                span,
                &bindings,
            );
        }
        let check = Runtime::check_inline_rt(
            emitter_ref,
            &helper,
            mode,
            returns,
            &span,
        )?;
        let saved = emitter_ref.clone();
        emitter_ref.binding_classes = binding_classes;
        match Runtime::inline_rt(
            emitter_ref,
            &helper,
            bindings.clone(),
            mode,
            returns,
            check,
        ) {
            Ok((text, _)) => {
                let ty = emitter_ref
                    .last_value_ty
                    .take()
                    .unwrap_or(value_type(returns));
                Ok(Some((text, ty)))
            }
            Err(error) => {
                *emitter_ref = saved;
                if error.fatal {
                    return Err(error);
                }
                let demotable = emitter_ref.native_mode == NativeMode::Allow
                    && mode == Inline::Value
                    && matches!(returns, Returns::Value(_));
                if !demotable {
                    return Err(error);
                }
                let item = Runtime::register_native(
                    emitter_ref,
                    &helper,
                    0,
                    false,
                    &native_reason(&error),
                    span,
                )?;
                Runtime::native_call(
                    emitter_ref,
                    &item,
                    value_type(returns),
                    mode,
                    span,
                    &bindings,
                )
            }
        }
    }

    pub(crate) fn ops_body_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        let Some((last, rest)) = block.stmts.split_last() else {
            return Ok(());
        };
        for stmt in rest {
            Runtime::stmt(emitter_ref, stmt)?;
        }
        if let Stmt::Expr(Expr::Path(path), _) = last
            && let Some(ident) = path.path.get_ident()
            && Runtime::lookup(emitter_ref, &ident.to_string())
                .is_some_and(|ty| matches!(ty.base, Base::Ops | Base::List))
        {
            return Ok(());
        }
        Runtime::stmt(emitter_ref, last)
    }

    /// Whether every forward of this `&mut` scalar parameter inside
    /// `helper` goes to a helper that inlines in this mode with its own
    /// writeback, so the chain of writebacks reaches the caller's local.
    /// Local-function and native targets, closure returns, plain
    /// reassignment of the parameter, and unshielded uses stay rejected.
    pub(crate) fn forwarded_writeback_proven_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        helper: &Helper,
        name: &str,
    ) -> bool {
        Runtime::proven_inner_rt(emitter_ref, helper, name, &[])
    }

    pub(crate) fn inline_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        bindings: Vec<Binding>,
        mode: Inline,
        returns: Returns,
        check: BodyCheck,
    ) -> Result<(String, Ty), Error> {
        if mode == Inline::Tail
            && emitter_ref.tail_return_exits
            && matches!(
                &helper.function.sig.output,
                syn::ReturnType::Type(_, ty) if is_result(ty)
            )
        {
            return Err(Error::at(
                helper.function.span(),
                "a Result value cannot be bound by a statement match; unwrap it or return it instead",
            ));
        }
        let nested_frame = !emitter_ref.inline_stack.is_empty();
        let nested_with_writebacks = emitter_ref
            .inline_stack
            .last()
            .is_some_and(|key| key.ends_with(WRITE_BACK_MARKER));
        let iife = check.needs_iife || nested_with_writebacks;
        let saved_class = emitter_ref.self_class.clone();
        let saved_classes = emitter_ref.classes.clone();
        let temp = (mode == Inline::Value || (mode == Inline::Tail && iife))
            .then(|| Runtime::temp(emitter_ref));
        if let Some(name) = &temp {
            if iife {
                Runtime::line(emitter_ref, &format!("local {name}"));
                Runtime::line(emitter_ref, &format!("{name} = (function()"));
            } else {
                Runtime::line(emitter_ref, &format!("local {name}"));
                Runtime::line(emitter_ref, "do");
            }
        } else if iife {
            Runtime::line(emitter_ref, "do");
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            Runtime::line(emitter_ref, "(function()");
        } else {
            Runtime::line(emitter_ref, "do");
        }
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        push_param_width_scope();
        let saved_module =
            std::mem::replace(&mut emitter_ref.module, helper.module.clone());
        let scope = Runtime::module_constants(emitter_ref, &helper.module);
        emitter_ref.constant_scopes.push(scope);
        let saved_target = emitter_ref.tail_target.clone();
        emitter_ref.tail_target = if iife { None } else { temp.clone() };
        let saved_tail_exits = emitter_ref.tail_return_exits;
        emitter_ref.tail_return_exits = false;
        let saved_value_helper = emitter_ref.value_helper;
        let mut assigned = assigned_params(&helper.function.block);
        assigned.extend(Runtime::assigned_via_calls_rt(
            emitter_ref,
            &helper.function.block,
            0,
        ));
        let mut_names: std::collections::HashSet<String> = bindings
            .iter()
            .filter_map(|binding| match binding {
                Binding::Mut { name, .. } => Some(name.clone()),
                _ => None,
            })
            .collect();
        emitter_ref
            .inline_mut_params
            .push(mut_names.iter().cloned().collect());
        let mut_spans: Vec<(String, proc_macro2::Span)> = bindings
            .iter()
            .filter_map(|binding| match binding {
                Binding::Mut { name, span, .. } => Some((name.clone(), *span)),
                _ => None,
            })
            .collect();
        let dest_names: std::collections::HashSet<String> = bindings
            .iter()
            .filter_map(|binding| match binding {
                Binding::Mut { operands, .. } => Some(operands.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        let foreign = helper.module != emitter_ref.home;
        let module = helper.module.clone();
        let attach = |error: Error| {
            if foreign {
                error.with_file(&module)
            } else {
                error
            }
        };
        if nested_frame {
            Runtime::line(emitter_ref, FRAME_START);
        }
        let body_start = emitter_ref.out.len();
        let mut write_backs = Vec::new();
        let mut string_params = Vec::new();
        let mut renames = Vec::new();
        let binding_classes = std::mem::take(&mut emitter_ref.binding_classes);
        let param_classes: Vec<Option<String>> = if helper.class.is_none()
            && bindings.len() == typed_args(&helper.function).len()
        {
            typed_args(&helper.function)
                .iter()
                .map(|(_, ty)| Runtime::declared_class(emitter_ref, ty))
                .collect()
        } else {
            Vec::new()
        };
        // Keyed by parameter name, not binding index: method calls
        // prepend a synthetic `self` binding, so binding positions sit
        // one past `typed_args` positions and a length gate drops every
        // mark. `typed_args` excludes the receiver, so a method's `raw`
        // parameter never matched its mark and `get(range)` on it fell
        // through as unsupported.
        let param_byte_slices: HashMap<String, bool> =
            typed_args(&helper.function)
                .iter()
                .filter_map(|(pattern, ty)| {
                    let Pat::Ident(pattern) = pattern else {
                        return None;
                    };
                    Some((
                        pattern.ident.to_string(),
                        super::declared_byte_slice_type(ty),
                    ))
                })
                .collect();
        for (index, binding) in bindings.into_iter().enumerate() {
            match binding {
                Binding::Context(name) => {
                    Runtime::push(emitter_ref, &name, Ty::CONTEXT);
                    Runtime::clear_place_alias(emitter_ref, &name);
                }
                Binding::Ops(name) => {
                    Runtime::push(emitter_ref, &name, Ty::OPS);
                    Runtime::clear_place_alias(emitter_ref, &name);
                }
                Binding::Local {
                    width,
                    name,
                    text,
                    ty,
                    container,
                    ..
                } => {
                    let lua = Runtime::bind_name(emitter_ref, &name);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {lua} = {text}"),
                    );
                    if container != StaticKind::Value {
                        emitter_ref.containers.insert(name.clone(), container);
                    }
                    let pending = emitter_ref.pending_class.take();
                    let class = if name == "self" {
                        helper.class.clone()
                    } else {
                        None
                    }
                    .or_else(|| binding_classes.get(index).cloned().flatten())
                    .or_else(|| param_classes.get(index).cloned().flatten())
                    .or(pending);
                    if let Some(class) = class {
                        emitter_ref.classes.insert(name.clone(), class);
                    }
                    if let Some(shapes) = emitter_ref
                        .tuple_expr_shapes
                        .get(&text)
                        .cloned()
                        .or_else(|| emitter_ref.last_tuple_shape.take())
                    {
                        emitter_ref
                            .tuple_types
                            .insert(name.clone(), shapes.clone());
                        emitter_ref
                            .tuple_expr_shapes
                            .insert(name.clone(), shapes);
                    }
                    Runtime::push(emitter_ref, &name, ty);
                    if param_byte_slices.get(&name).copied().unwrap_or(false) {
                        Runtime::mark_byte_slice_proven(
                            emitter_ref,
                            &name,
                            true,
                        );
                    }
                    Runtime::clear_place_alias(emitter_ref, &name);
                    if let Some(width) = width {
                        add_param_width(&name, width);
                    }
                }
                Binding::Mut {
                    name,
                    text,
                    ty,
                    target,
                    scalar,
                    operands,
                    span,
                } => {
                    let local_name = if target.as_deref() == Some(name.as_str())
                    {
                        let fresh = Runtime::temp(emitter_ref);
                        // The fresh temp is this binding's own name, so
                        // `bind_name` must not rename it away.
                        emitter_ref.allocated_temps.remove(&fresh);
                        renames.push((name.clone(), fresh.clone(), span));
                        fresh
                    } else {
                        name.clone()
                    };
                    let lua_name = Runtime::bind_name(emitter_ref, &local_name);
                    if let Some(class) =
                        binding_classes.get(index).cloned().flatten().or_else(
                            || param_classes.get(index).cloned().flatten(),
                        )
                    {
                        emitter_ref.classes.insert(name.clone(), class.clone());
                        if local_name != name {
                            emitter_ref
                                .classes
                                .insert(local_name.clone(), class);
                        }
                    }
                    Runtime::line(
                        emitter_ref,
                        &format!("local {lua_name} = {text}"),
                    );
                    if scalar && ty.base == Base::Str {
                        string_params.push((
                            lua_name.clone(),
                            name.clone(),
                            span,
                            emitter_ref.indent,
                        ));
                    }
                    if scalar || assigned.contains(&name) {
                        let target = target.ok_or_else(|| {
                            Error::at(
                                span,
                                format!(
                                    "cannot preserve `&mut` aliasing for the `{}` argument of `{}`",
                                    name, helper.name
                                ),
                            )
                        })?;
                        if operands.iter().any(|operand| {
                            operand != &name
                                && (assigned.contains(operand)
                                    || mut_names.contains(operand))
                        }) {
                            return Err(Error::at(
                                span,
                                format!(
                                    "cannot preserve `&mut` aliasing for the `{}` argument of `{}`",
                                    name, helper.name
                                ),
                            ));
                        }
                        let forwarded = call_args_mut(
                            &helper.function.block,
                            &name,
                            &|call, index| {
                                Runtime::helper(emitter_ref, call)
                                    .and_then(|target| {
                                        typed_args(&target.function)
                                            .get(index)
                                            .map(|(_, ty)| (*ty).clone())
                                    })
                                    .is_some_and(|ty| {
                                        matches!(
                                            ty,
                                            Type::Reference(reference)
                                                if reference.mutability.is_some()
                                        )
                                    })
                            },
                        );
                        if forwarded
                            && !Runtime::forwarded_writeback_proven_rt(
                                emitter_ref,
                                helper,
                                &name,
                            )
                        {
                            return Err(Error::at(
                                span,
                                format!(
                                    "cannot preserve `&mut` aliasing for the `{}` argument of `{}`: nested calls may mutate it",
                                    name, helper.name
                                ),
                            ));
                        }
                        write_backs.push((target, lua_name.clone()));
                    }
                    if let Some(shapes) = emitter_ref
                        .tuple_expr_shapes
                        .get(&text)
                        .cloned()
                        .or_else(|| emitter_ref.last_tuple_shape.take())
                    {
                        emitter_ref
                            .tuple_types
                            .insert(lua_name.clone(), shapes.clone());
                        emitter_ref
                            .tuple_expr_shapes
                            .insert(lua_name.clone(), shapes);
                    }
                    if let Some(types) =
                        emitter_ref.tuple_types.get(&text).cloned()
                    {
                        emitter_ref.tuple_types.insert(lua_name.clone(), types);
                    }
                    let origin = emitter_ref
                        .tuple_expr_text
                        .get(&text)
                        .cloned()
                        .unwrap_or_else(|| text.clone());
                    if let Some(shapes) =
                        emitter_ref.tuple_expr_shapes.get(&origin).cloned()
                    {
                        emitter_ref
                            .tuple_expr_shapes
                            .insert(lua_name.clone(), shapes);
                    }
                    emitter_ref
                        .tuple_expr_text
                        .insert(lua_name.clone(), origin);
                    Runtime::push(emitter_ref, &local_name, ty);
                    Runtime::clear_place_alias(emitter_ref, &local_name);
                    if local_name != name {
                        Runtime::clear_place_alias(emitter_ref, &name);
                    }
                }
            }
        }
        for (name, _) in &mut_spans {
            if let Some(reborrow) = mut_reborrow(&helper.function.block, name) {
                return Err(attach(Error::at(
                    reborrow,
                    format!(
                        "cannot preserve `&mut` aliasing for the `{name}` argument of `{}`: mutable reborrows cannot be inlined",
                        helper.name
                    ),
                )));
            }
        }
        for (_, original, span, _) in &string_params {
            if let Some(method) =
                unsupported_string_mutator(&helper.function.block, original)
            {
                return Err(attach(Error::at(
                    *span,
                    format!(
                        "cannot preserve `&mut` aliasing for the `{original}` argument of `{}`: String::{method} has no faithful rewrite",
                        helper.name
                    ),
                )));
            }
        }
        let mut shadow_names = std::collections::HashSet::new();
        shadow_names.extend(mut_names.iter().cloned());
        shadow_names.extend(dest_names.iter().cloned());
        for name in &shadow_names {
            if let Some(shadow) = shadowed_local(&helper.function.block, name) {
                return Err(attach(Error::at(
                    shadow,
                    format!(
                        "cannot preserve `&mut` aliasing for the `{name}` argument of `{}`: the name is shadowed",
                        helper.name
                    ),
                )));
            }
        }
        let mut block = helper.function.block.clone();
        for (from, to, span) in &renames {
            if implicit_macro_capture(&helper.function.block, from).is_some() {
                return Err(Error::at(
                    *span,
                    format!(
                        "cannot preserve `&mut` aliasing for the `{from}` argument of `{}`: implicit format captures cannot be renamed",
                        helper.name
                    ),
                ));
            }
            rename_paths(&mut block, from, to);
        }
        if let Some(frame) = emitter_ref.inline_mut_params.last_mut() {
            for (_, to, _) in &renames {
                frame.insert(to.clone());
            }
        }
        emitter_ref.value_helper = mode == Inline::Value;
        let key = format!("{}::{}", helper.module, helper.name);
        let stack_key = if write_backs.is_empty() {
            key
        } else {
            format!("{key}{WRITE_BACK_MARKER}")
        };
        emitter_ref.inline_stack.push(stack_key);
        emitter_ref.inline_budget = emitter_ref.inline_budget.saturating_sub(1);
        let result = match mode {
            Inline::Value => Runtime::block_inner(emitter_ref, &block, true)
                .map(|()| {
                    (
                        temp.clone().unwrap_or_default(),
                        match returns {
                            Returns::Value(ty) => ty,
                            _ => Ty::VALUE,
                        },
                    )
                }),
            Inline::Tail => Runtime::block_inner(emitter_ref, &block, true)
                .map(|()| (String::new(), Ty::VOID)),
            Inline::Statement => {
                Runtime::block_inner(emitter_ref, &block, false)
                    .map(|()| (String::new(), Ty::VOID))
            }
            Inline::Ops => Runtime::ops_body(emitter_ref, &block)
                .map(|()| (String::new(), Ty::VOID)),
        };
        if !write_backs.is_empty() {
            let body = emitter_ref.out.split_off(body_start);
            let (body, ends_in_return) =
                copy_back_returns(&body, &write_backs, &string_params);
            emitter_ref.out.push_str(&body);
            if !ends_in_return {
                for (target, name) in &write_backs {
                    Runtime::line(emitter_ref, &format!("{target} = {name}"));
                }
            }
        }
        if nested_frame {
            Runtime::line(emitter_ref, FRAME_END);
        }
        emitter_ref.inline_stack.pop();
        emitter_ref.inline_mut_params.pop();
        pop_param_width_scope();
        emitter_ref.value_helper = saved_value_helper;
        emitter_ref.self_class = saved_class;
        emitter_ref.tail_target = saved_target;
        emitter_ref.tail_return_exits = saved_tail_exits;
        emitter_ref.constant_scopes.pop();
        emitter_ref.module = saved_module;
        Runtime::pop_scope(emitter_ref);
        emitter_ref.local_statics.pop();
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        if iife {
            Runtime::line(emitter_ref, "end)()");
            if temp.is_none() {
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
            }
        } else {
            Runtime::line(emitter_ref, "end");
        }
        if mode == Inline::Tail
            && iife
            && let Some(value) = &temp
        {
            if let Some(target) = emitter_ref.tail_target.clone() {
                Runtime::line(emitter_ref, &format!("{target} = {value}"));
            } else {
                Runtime::line(emitter_ref, &format!("return {value}"));
            }
        }
        if emitter_ref.inline_stack.is_empty() {
            let kept: String = emitter_ref
                .out
                .lines()
                .filter(|line| {
                    line.trim() != FRAME_START && line.trim() != FRAME_END
                })
                .map(|line| format!("{line}\n"))
                .collect();
            emitter_ref.out = kept;
        }
        emitter_ref.classes = saved_classes;
        let foreign = helper.module != emitter_ref.home;
        result.map_err(|error| {
            if foreign {
                error.with_file(&helper.module)
            } else {
                error
            }
        })
    }

    pub(crate) fn inline_block_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::push_literal_json_scope(emitter_ref);
        if tail {
            let result = Runtime::block_inner(emitter_ref, block, true);
            Runtime::pop_literal_json_scope(emitter_ref);
            return result;
        }
        Runtime::line(emitter_ref, "do");
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        let result = Runtime::block_inner(emitter_ref, block, false);
        Runtime::pop_literal_json_scope(emitter_ref);
        result?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    pub(crate) fn inline_arm_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        body: &Expr,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::push_literal_json_scope(emitter_ref);
        if tail {
            let result = Runtime::arm_body(emitter_ref, body, true);
            Runtime::pop_literal_json_scope(emitter_ref);
            return result;
        }
        Runtime::line(emitter_ref, "do");
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        let result = Runtime::arm_body(emitter_ref, body, false);
        Runtime::pop_literal_json_scope(emitter_ref);
        result?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    pub(crate) fn arm_body_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        body: &Expr,
        tail: bool,
    ) -> Result<(), Error> {
        match body {
            Expr::Block(block) => {
                Runtime::block_inner(emitter_ref, &block.block, tail)
            }
            other if tail => Runtime::tail_expr(emitter_ref, other),
            other => Runtime::expr_stmt(emitter_ref, other),
        }
    }
}
