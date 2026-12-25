use super::*;

mod more;

impl Runtime {
    pub(crate) fn stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmt: &Stmt,
    ) -> Result<(), Error> {
        Runtime::invalidate_escaped_places_rt(emitter_ref, stmt);
        match stmt {
            Stmt::Local(local) => Runtime::local_rt(emitter_ref, local),
            Stmt::Item(syn::Item::Static(item)) => {
                Runtime::local_static(emitter_ref, item)
            }
            Stmt::Item(syn::Item::Const(item)) => {
                let value = constant(&item.expr).ok_or_else(|| {
                    Error::at(item.span(), "unsupported local constant")
                })?;
                if let Some(scope) = emitter_ref.constant_scopes.last_mut() {
                    scope.insert(item.ident.to_string(), value);
                } else {
                    emitter_ref.constants.insert(item.ident.to_string(), value);
                }
                Ok(())
            }
            Stmt::Item(syn::Item::Use(_)) => Ok(()),
            Stmt::Expr(expr, _) if diverges(expr) => {
                Runtime::line(emitter_ref, "do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::expr_stmt(emitter_ref, expr)?;
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok(())
            }
            Stmt::Expr(expr, _) => Runtime::expr_stmt(emitter_ref, expr),
            other => Err(Error::at(
                other.span(),
                "unsupported statement in a compilable handler",
            )),
        }
    }

    pub(crate) fn tail_stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmt: &Stmt,
    ) -> Result<(), Error> {
        match stmt {
            Stmt::Expr(expr, _) => Runtime::tail_expr(emitter_ref, expr),
            other => Runtime::stmt(emitter_ref, other),
        }
    }

    pub(crate) fn tail_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && Runtime::inline_call(emitter_ref, call, Inline::Tail)?.is_some()
        {
            Runtime::note_call_effects(emitter_ref, expr);
            return Ok(());
        }
        if let Expr::Macro(mac) = expr
            && macro_name(mac) == "vec"
        {
            let items = parse_vec(mac)?;
            if items.iter().any(is_op_expr) {
                for item in &items {
                    Runtime::op_expr(emitter_ref, item)?;
                }
                return Ok(());
            }
        }
        match expr {
            Expr::Call(call) if is_ok_call(call) => {
                if emitter_ref.value_helper {
                    let value = call.args.first().ok_or_else(|| {
                        Error::at(call.span(), "Ok() needs a value")
                    })?;
                    let (text, ty) = Runtime::expr(emitter_ref, value)?;
                    if let Some(target) = emitter_ref.tail_target.clone() {
                        Runtime::line(
                            emitter_ref,
                            &format!("{target} = {text}"),
                        );
                    } else {
                        Runtime::line(
                            emitter_ref,
                            &Runtime::pair_return_rt(emitter_ref, &text, ty),
                        );
                    }
                    Ok(())
                } else {
                    Runtime::ok_tail_rt(emitter_ref, &call.args)
                }
            }
            Expr::Call(call) if is_err_call(call) => {
                let value = call.args.first().ok_or_else(|| {
                    Error::at(call.span(), "Err() needs a value")
                })?;
                let (text, _) = Runtime::expr(emitter_ref, value)?;
                if (emitter_ref.helper_pair
                    || emitter_ref.value_helper
                    || emitter_ref.helper_result)
                    && let Some(target) = emitter_ref.tail_target.clone()
                {
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "{target} = (function() return nil, {text} end)()"
                        ),
                    );
                } else if emitter_ref.helper_pair || emitter_ref.helper_result {
                    Runtime::line(emitter_ref, &format!("return nil, {text}"));
                } else if emitter_ref.tail_return_exits {
                    return Err(Error::at(
                        call.span(),
                        "`Err` outside a return or tail position is not supported by the Luau compiler",
                    ));
                } else {
                    Runtime::line(emitter_ref, &format!("error({text})"));
                }
                Ok(())
            }
            Expr::If(item) => Runtime::if_stmt_rt(emitter_ref, item, true),
            Expr::Match(item) => Runtime::match_stmt(emitter_ref, item, true),
            Expr::Return(item) => {
                Runtime::ret_rt(emitter_ref, item.expr.as_deref())
            }
            Expr::Block(block) => Runtime::block(emitter_ref, &block.block),
            Expr::Paren(paren) => Runtime::tail_expr(emitter_ref, &paren.expr),
            Expr::Group(group) => Runtime::tail_expr(emitter_ref, &group.expr),
            Expr::Tuple(tuple) if tuple.elems.is_empty() => Ok(()),
            _ => {
                let saved_statement = emitter_ref.in_statement;
                emitter_ref.in_statement = true;
                let result = Runtime::expr(emitter_ref, expr);
                emitter_ref.in_statement = saved_statement;
                let (text, ty) = result?;
                if emitter_ref.tail_return_exits && ty.result {
                    return Err(Error::at(
                        expr.span(),
                        "a Result value cannot be bound by a statement match; unwrap it or return it instead",
                    ));
                }
                if ty.base != Base::Void {
                    if let Some(target) = emitter_ref.tail_target.clone() {
                        Runtime::line(
                            emitter_ref,
                            &format!("{target} = {text}"),
                        );
                        emitter_ref.last_value_ty = Some(ty);
                        if let Expr::Tuple(items) = strip_reference(expr) {
                            let shapes = Runtime::tuple_shapes(
                                emitter_ref,
                                &items
                                    .elems
                                    .iter()
                                    .cloned()
                                    .collect::<Vec<_>>(),
                            )?;
                            emitter_ref
                                .tuple_expr_shapes
                                .insert(target.clone(), shapes);
                        } else if let Some(source) =
                            path_ident(strip_reference(expr))
                            && let Some(shapes) =
                                emitter_ref.tuple_types.get(&source).cloned()
                        {
                            emitter_ref
                                .tuple_expr_shapes
                                .insert(target.clone(), shapes);
                        }
                    } else {
                        Runtime::line(emitter_ref, &format!("return {text}"));
                    }
                }
                Ok(())
            }
        }
    }

    pub(crate) fn local_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        local: &syn::Local,
    ) -> Result<(), Error> {
        // A pending id belongs to the initializer that produced it, never to
        // the next declaration.
        emitter_ref.pending_action_id = None;
        let (pattern, hint) = match &local.pat {
            Pat::Type(typed) => (&*typed.pat, Some(&*typed.ty)),
            other => (other, None),
        };
        if let (Pat::Wild(_), Some(init)) = (pattern, &local.init)
            && Runtime::is_ctx_expr(emitter_ref, &init.expr)
        {
            return Ok(());
        }
        if let Some(init) = &local.init
            && let Some((_, diverge)) = &init.diverge
        {
            return Runtime::let_else_rt(
                emitter_ref,
                pattern,
                &init.expr,
                diverge,
            );
        }
        if let Pat::Tuple(tuple) = pattern {
            let initializer =
                local.init.as_ref().map(|init| &*init.expr).ok_or_else(
                    || {
                        Error::at(
                            local.span(),
                            "tuple binding needs an initializer",
                        )
                    },
                )?;
            let multi = multi_return(initializer);
            let mut shapes: Vec<TupleShape> = Vec::new();
            let text = if let Expr::Tuple(items) = strip_reference(initializer)
                && !multi
            {
                let mut parts = Vec::new();
                for item in &items.elems {
                    let (value, ty) = Runtime::expr(emitter_ref, item)?;
                    let shape = if let Expr::Tuple(inner) =
                        strip_reference(item)
                    {
                        TupleShape::Tuple(Runtime::tuple_shapes(
                            emitter_ref,
                            &inner.elems.iter().cloned().collect::<Vec<_>>(),
                        )?)
                    } else {
                        TupleShape::Leaf(ty)
                    };
                    shapes.push(shape);
                    parts.push(value);
                }
                format!("{{ {} }}", parts.join(", "))
            } else {
                emitter_ref.unknown_value_tuple = false;
                let (text, _) = Runtime::expr(emitter_ref, initializer)?;
                shapes =
                    emitter_ref.last_tuple_shape.take().unwrap_or_default();
                if shapes.is_empty() && emitter_ref.unknown_value_tuple {
                    return Err(Error::at(
                        local.pat.span(),
                        "tuple destructuring needs a tuple initializer with known element types",
                    ));
                }
                emitter_ref.unknown_value_tuple = false;
                text
            };
            if shapes.is_empty()
                && let Some(types) = path_ident(strip_reference(initializer))
                    .and_then(|name| emitter_ref.tuple_types.get(&name))
            {
                shapes = types.to_vec();
            }
            emitter_ref.pending_action_id = None;
            if shapes.is_empty()
                && let Some(types) = emitter_ref.tuple_expr_shapes.get(&text)
            {
                shapes = types.to_vec();
            } else if shapes.is_empty() {
            }
            let element_ty = |index: usize| {
                let mut ty = match shapes.get(index) {
                    Some(TupleShape::Leaf(ty)) => *ty,
                    Some(TupleShape::Tuple(parts)) => Ty {
                        null: parts.iter().any(TupleShape::any_null),
                        ..Ty::VALUE
                    },
                    None => Ty::VALUE,
                };
                if ty.null {
                    ty.element = None;
                }
                ty
            };
            let mut names = Vec::new();
            let mut lua_names = Vec::new();
            for element in &tuple.elems {
                match element {
                    Pat::Ident(pattern) => {
                        let name =
                            Runtime::binding_name_rt(emitter_ref, pattern)?;
                        Runtime::clear_place_alias(emitter_ref, &name);
                        let index = names.len();
                        if let Some(TupleShape::Tuple(parts)) =
                            shapes.get(index)
                        {
                            emitter_ref
                                .tuple_types
                                .insert(name.clone(), parts.to_vec());
                        }
                        Runtime::push(emitter_ref, &name, element_ty(index));
                        names.push(name.clone());
                        lua_names.push(Runtime::bind_name(emitter_ref, &name));
                    }
                    Pat::Wild(_) => {
                        names.push("_".to_owned());
                        lua_names.push("_".to_owned());
                    }
                    other => {
                        return Err(Error::at(
                            other.span(),
                            "tuple bindings must be plain identifiers",
                        ));
                    }
                }
            }
            if multi {
                for (index, name) in names.iter().enumerate() {
                    if name != "_" {
                        if let Some(TupleShape::Tuple(parts)) =
                            shapes.get(index)
                        {
                            emitter_ref
                                .tuple_types
                                .insert(name.clone(), parts.to_vec());
                        }
                        Runtime::push(emitter_ref, name, element_ty(index));
                    }
                }
                Runtime::line(
                    emitter_ref,
                    &format!("local {} = {text}", lua_names.join(", ")),
                );
                return Ok(());
            }
            let temp = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {temp} = {text}"));
            let values = names
                .iter()
                .enumerate()
                .map(|(index, _)| format!("{temp}[{}]", index + 1))
                .collect::<Vec<_>>();
            Runtime::line(
                emitter_ref,
                &format!(
                    "local {} = {}",
                    lua_names.join(", "),
                    values.join(", ")
                ),
            );
            return Ok(());
        }
        let name = match pattern {
            Pat::Ident(pattern) => pattern.ident.to_string(),
            Pat::Wild(_) => "_".to_owned(),
            _ => {
                return Err(Error::at(
                    local.pat.span(),
                    "only plain `let` bindings are supported",
                ));
            }
        };
        let Some(init) = &local.init else {
            let ty = hint.map_or(Ty::VALUE, type_hint);
            if let Some(kind) = hint.map(static_kind)
                && kind != StaticKind::Value
            {
                emitter_ref.containers.insert(name.clone(), kind);
            }
            Runtime::push(emitter_ref, &name, ty);
            Runtime::clear_place_alias(emitter_ref, &name);
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = nil"));
            return Ok(());
        };
        if let Expr::Call(call) = &*init.expr
            && is_vec_new(call)
        {
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(
                emitter_ref,
                &format!("local {lua} = {}", empty_array()),
            );
            let ty = hint
                .filter(|hint| !is_ops_vec(hint))
                .map_or(Ty::OPS, type_hint);
            Runtime::push(emitter_ref, &name, ty);
            Runtime::clear_place_alias(emitter_ref, &name);
            return Ok(());
        }
        if let Expr::Macro(mac) = &*init.expr
            && macro_name(mac) == "vec"
        {
            let items = parse_vec(mac)?;
            if items.iter().any(is_op_expr) {
                for item in &items {
                    Runtime::op_expr(emitter_ref, item)?;
                }
                let lua = Runtime::bind_name(emitter_ref, &name);
                Runtime::line(emitter_ref, &format!("local {lua} = nil"));
                Runtime::push(emitter_ref, &name, Ty::OPS);
                Runtime::clear_place_alias(emitter_ref, &name);
                return Ok(());
            }
            let (text, ty) = Runtime::list(emitter_ref, &items)?;
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            Runtime::push(emitter_ref, &name, ty);
            Runtime::clear_place_alias(emitter_ref, &name);
            return Ok(());
        }
        if is_default_call(&init.expr) {
            let hint =
                hint.ok_or_else(|| bare_default_error(init.expr.span()))?;
            let text =
                Runtime::default_value(emitter_ref, hint, init.expr.span())?;
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            Runtime::push(emitter_ref, &name, type_hint(hint));
            Runtime::clear_place_alias(emitter_ref, &name);
            return Ok(());
        }
        if let Expr::Match(item) = strip_reference(&init.expr)
            && Runtime::statementisable_match(
                emitter_ref,
                item,
                hint.is_some_and(|hint| is_result(hint)),
            )
        {
            let (temp, mut ty) = Runtime::statement_match(emitter_ref, item)?;
            if let Some(hint) = hint {
                ty = type_hint(hint);
                if Runtime::strict(emitter_ref) && ty.optional && !ty.absent {
                    ty.optional = true;
                }
            }
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {temp}"));
            if ty.base == Base::Str {
                emitter_ref.values.insert(name.clone(), temp.clone());
                if lua != name {
                    emitter_ref.values.insert(lua.clone(), temp);
                }
            }
            if let Some(kind) = hint.map(static_kind)
                && kind != StaticKind::Value
            {
                emitter_ref.containers.insert(name.clone(), kind);
            }
            Runtime::push(emitter_ref, &name, ty);
            return Ok(());
        }
        // A literal map held in an immutable binding keeps the validation
        // from the call-site path. A mutable binding gets none, because a
        // later write or a mutable capture can change its shape.
        if Runtime::strict(emitter_ref)
            && matches!(pattern, Pat::Ident(ident) if ident.mutability.is_none())
            && name != "_"
            && let Some(node) = Runtime::validated_literal_json_props(
                emitter_ref,
                &init.expr,
                true,
            )?
        {
            let (text, _) = Runtime::json_node(emitter_ref, &node)?;
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            let mut ty = hint.map_or(Ty::VALUE, type_hint);
            if hint.is_some_and(|hint| type_hint(hint).optional) {
                ty.optional = true;
            }
            Runtime::push(emitter_ref, &name, ty);
            if let Some(kind) = hint.map(static_kind)
                && kind != StaticKind::Value
            {
                emitter_ref.containers.insert(name.clone(), kind);
            }
            Runtime::mark_literal_json_props(emitter_ref, &name);
            // A shadowed action binding loses its earlier identity, the
            // same bookkeeping the generic path runs below.
            let tracked_action = emitter_ref
                .action_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            if tracked_action
                && let Some(scope) = emitter_ref.action_ids.last_mut()
            {
                scope.insert(
                    name.clone(),
                    super::ops::UNRESOLVED_ACTION_ID.to_owned(),
                );
            }
            return Ok(());
        }
        let saved_value = emitter_ref.value_needed;
        if !matches!(pattern, Pat::Wild(_)) {
            emitter_ref.value_needed = true;
        }
        let result = Runtime::expr(emitter_ref, &init.expr);
        emitter_ref.value_needed = saved_value;
        let lua = Runtime::bind_name(emitter_ref, &name);
        let (text, mut ty) = result?;
        if ty.result && matches!(ty.base, Base::Ops) {
            return Err(Error::at(
                init.expr.span(),
                "a `Result<Vec<Op>>` helper keeps its error in a second value, which a binding cannot hold; call it with `?` instead",
            ));
        }
        if Runtime::strict(emitter_ref)
            && hint.is_some_and(|hint| type_hint(hint).optional)
            && !ty.absent
        {
            ty.optional = true;
        }
        if let Expr::Tuple(items) = strip_reference(&init.expr) {
            let element_types = Runtime::tuple_shapes(
                emitter_ref,
                &items.elems.iter().cloned().collect::<Vec<_>>(),
            )?;
            emitter_ref.tuple_types.insert(name.clone(), element_types);
        } else if let Some(shapes) = emitter_ref.last_tuple_shape.take() {
            emitter_ref.tuple_types.insert(name.clone(), shapes.clone());
            emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
        } else if let Some(shapes) =
            emitter_ref.tuple_expr_shapes.get(&text).cloned()
        {
            emitter_ref.tuple_types.insert(name.clone(), shapes.clone());
            emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
        } else if let Expr::Struct(item) = strip_reference(&init.expr)
            && let Some(class) =
                Runtime::class_of_receiver(emitter_ref, &init.expr).or_else(
                    || item.path.segments.last().map(|s| s.ident.to_string()),
                )
        {
            let prefix = format!("{class}.");
            let inherited = emitter_ref
                .tuple_expr_shapes
                .iter()
                .filter_map(|(key, shapes)| {
                    key.strip_prefix(&prefix)
                        .map(|field| (field.to_owned(), shapes.clone()))
                })
                .collect::<Vec<_>>();
            for (field, shapes) in inherited {
                emitter_ref
                    .tuple_expr_shapes
                    .insert(format!("{name}.{field}"), shapes);
            }
            for field in &item.fields {
                if let syn::Member::Named(member) = &field.member
                    && let Expr::Tuple(items) = strip_reference(&field.expr)
                {
                    let shapes = Runtime::tuple_shapes(
                        emitter_ref,
                        &items.elems.iter().cloned().collect::<Vec<_>>(),
                    )?;
                    emitter_ref
                        .tuple_expr_shapes
                        .insert(format!("{name}.{member}"), shapes);
                }
            }
            let _ = class;
        } else if let Some(source) = path_ident(strip_reference(&init.expr)) {
            if let Some(types) = emitter_ref.tuple_types.get(&source).cloned() {
                emitter_ref.tuple_types.insert(name.clone(), types);
            }
            if let Some(origin) =
                emitter_ref.tuple_expr_text.get(&source).cloned()
                && let Some(shapes) =
                    emitter_ref.tuple_expr_shapes.get(&origin).cloned()
            {
                emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
            }
            let prefix = format!("{source}.");
            let fields = emitter_ref
                .tuple_expr_shapes
                .iter()
                .filter_map(|(key, shapes)| {
                    key.strip_prefix(&prefix)
                        .map(|field| (field.to_owned(), shapes.clone()))
                })
                .collect::<Vec<_>>();
            for (field, shapes) in fields {
                emitter_ref
                    .tuple_expr_shapes
                    .insert(format!("{name}.{field}"), shapes);
            }
        }
        if !text.is_empty() {
            emitter_ref
                .tuple_expr_text
                .insert(name.clone(), text.clone());
        }
        if let Expr::Call(call) = strip_reference(&init.expr)
            && call.args.len() == 1
            && path_last_name(&call.func).is_some_and(|newtype| {
                emitter_ref
                    .program
                    .is_newtype(&emitter_ref.module, &newtype)
            })
        {
            let value_ty = Runtime::expr(
                emitter_ref,
                arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?,
            )?
            .1;
            emitter_ref.newtype_types.insert(name.clone(), value_ty);
        } else if let Some(ty) = path_ident(strip_reference(&init.expr))
            .and_then(|source| emitter_ref.newtype_types.get(&source).copied())
        {
            emitter_ref.newtype_types.insert(name.clone(), ty);
        }
        if let Some(id) = Runtime::typed_callback_id(emitter_ref, &init.expr)
            && let Some(scope) = emitter_ref.callback_ids.last_mut()
        {
            scope.insert(name.clone(), id);
        }
        // Only a block binds its own value here. An id left by a nested
        // expression, or by a branch of a conditional, belongs to that
        // expression, not to this binding.
        let pending = match strip_reference(&init.expr) {
            Expr::Block(_) => emitter_ref.pending_action_id.take(),
            _ => {
                emitter_ref.pending_action_id = None;
                None
            }
        };
        let action_id = pending
            .or_else(|| Runtime::typed_action_id(emitter_ref, &init.expr));
        let tracked = emitter_ref
            .action_ids
            .iter()
            .rev()
            .any(|scope| scope.contains_key(&name));
        // A declaration shadows an outer binding, so it writes to the current
        // scope. An unknown id on a binding that mentions a handle still marks
        // it unresolved, so a later assignment cannot establish a fresh id.
        let declared = action_id.or_else(|| {
            (tracked || mentions_action_handle(&init.expr))
                .then(|| super::ops::UNRESOLVED_ACTION_ID.to_owned())
        });
        if let (Some(id), Some(scope)) =
            (declared, emitter_ref.action_ids.last_mut())
        {
            scope.insert(name.clone(), id);
        }
        if ty.result
            && let Some(hint) = hint
        {
            ty.base = json_base_for_type(hint)?;
        }
        let text = if text.is_empty() {
            "nil".to_owned()
        } else {
            text
        };
        Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
        if Runtime::is_chars(emitter_ref, &text) {
            Runtime::mark_chars(emitter_ref, &lua);
        } else if ty.base != Base::List {
            Runtime::unmark_chars(emitter_ref, &lua);
        }
        if ty.base == Base::Str {
            emitter_ref.values.insert(name.clone(), text.clone());
            if lua != name {
                emitter_ref.values.insert(lua.clone(), text.clone());
            }
        }
        if let Some(kind) = hint.map(static_kind)
            && kind != StaticKind::Value
        {
            emitter_ref.containers.insert(name.clone(), kind);
        }
        if let Some(class) = emitter_ref
            .pending_class
            .take()
            .or_else(|| Runtime::class_of_receiver(emitter_ref, &init.expr))
        {
            emitter_ref.classes.insert(name.clone(), class);
        }
        if let Some(nulls) = emitter_ref.pending_null_fields.take() {
            emitter_ref.null_fields.insert(name.clone(), nulls);
        }
        if text == "nil" && !ty.absent {
            ty.null = true;
        }
        Runtime::push(emitter_ref, &name, ty);
        Runtime::record_place_alias_rt(emitter_ref, &name, &init.expr, &text);
        // A plain alias shares the source table. Writes through the alias
        // must not leave the source binding live.
        if let Some(source) = path_ident(strip_reference(&init.expr))
            && source != name
        {
            Runtime::invalidate_literal_json_props(emitter_ref, &source);
        }
        Ok(())
    }

    pub(crate) fn expr_stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        if Runtime::strict(emitter_ref)
            && let Expr::Block(block) = expr
            && Runtime::strict_mode_block_rt(emitter_ref, block)?
        {
            emitter_ref.emitted = true;
            return Ok(());
        }
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && !is_ops_push(emitter_ref, call)
            && Runtime::inline_call(emitter_ref, call, Inline::Statement)?
                .is_some()
        {
            Runtime::note_call_effects(emitter_ref, expr);
            return Ok(());
        }
        match expr {
            Expr::Call(call) if is_ok_call(call) => {
                Runtime::ok_tail_rt(emitter_ref, &call.args)
            }
            Expr::Call(call) if is_ops_push(emitter_ref, call) => {
                let value = call.args.first().ok_or_else(|| {
                    Error::at(call.span(), "push() needs a value")
                })?;
                Runtime::op_expr(emitter_ref, value)
            }
            Expr::If(item) => Runtime::if_stmt_rt(emitter_ref, item, false),
            Expr::Match(item) => Runtime::match_stmt(emitter_ref, item, false),
            Expr::ForLoop(item) => Runtime::for_stmt_rt(emitter_ref, item),
            Expr::While(item) => {
                if emitter_ref.present_marked {
                    for place in loop_mutation_places(
                        &item.cond,
                        Runtime::seeded_aliases(emitter_ref),
                    ) {
                        Runtime::clear_present_place(emitter_ref, &place);
                    }
                    for place in loop_mutation_places_block(
                        &item.body,
                        Runtime::seeded_aliases(emitter_ref),
                    ) {
                        Runtime::clear_present_place(emitter_ref, &place);
                    }
                }
                if condition_has_break(&item.cond) {
                    return Err(Error::at(
                        item.cond.span(),
                        "break or continue inside a loop condition helper cannot be raised to the loop top",
                    ));
                }
                let staged = Runtime::staged(emitter_ref);
                let before = emitter_ref.out.len();
                let let_item = match strip_reference(&item.cond) {
                    Expr::Let(condition) => Some(condition),
                    _ => None,
                };
                let let_frame = condition_contains_let(&item.cond);
                if let_frame {
                    Runtime::push_let_frame(emitter_ref);
                }
                let condition_result = match let_item {
                    Some(condition_item) => {
                        Runtime::let_condition_pair(emitter_ref, condition_item)
                            .map(|(text, bindings, ty)| {
                                (text, Some((bindings, ty)))
                            })
                    }
                    None => Runtime::expr(emitter_ref, &item.cond)
                        .map(|(text, _)| (text, None)),
                };
                let (condition, let_bindings) = match condition_result {
                    Ok(pair) => pair,
                    Err(error) => {
                        if let_frame {
                            Runtime::pop_let_frame(emitter_ref);
                        }
                        return Err(error);
                    }
                };
                let chunk = emitter_ref.out[before..].to_owned();
                emitter_ref.out.truncate(before);
                let rewrite = let_bindings.is_some()
                    || let_frame
                    || Runtime::staged(emitter_ref) != staged;
                if !rewrite && !chunk.trim().is_empty() {
                    return Err(Error::at(
                        item.cond.span(),
                        "a loop condition that emits statements is not supported",
                    ));
                }
                if !rewrite {
                    Runtime::line(
                        emitter_ref,
                        &format!("while {condition} do"),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    Runtime::statement_block(emitter_ref, &item.body)?;
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                    Runtime::line(emitter_ref, "end");
                    return Ok(());
                }
                if chunk_has_top_level_break(&chunk) {
                    if let_frame {
                        Runtime::pop_let_frame(emitter_ref);
                    }
                    return Err(Error::at(
                        item.cond.span(),
                        "break or continue inside a loop condition helper cannot be raised to the loop top",
                    ));
                }
                let class = if let_bindings.is_some() {
                    emitter_ref.pending_class.take()
                } else {
                    None
                };
                Runtime::line(emitter_ref, "while true do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::push_scope(emitter_ref);
                for chunk_line in chunk.lines() {
                    if chunk_line.trim().is_empty() {
                        emitter_ref.out.push('\n');
                    } else {
                        emitter_ref.out.push_str("  ");
                        emitter_ref.out.push_str(chunk_line);
                        emitter_ref.out.push('\n');
                    }
                }
                if let Some((bindings, ty)) = let_bindings {
                    let pattern = &let_item.expect("while let").pat;
                    for (name, text) in bindings {
                        let binding = Runtime::binding_ty(
                            emitter_ref,
                            pattern,
                            &name,
                            ty,
                        );
                        let lua = Runtime::bind_name(emitter_ref, &name);
                        if is_identifier(&text) {
                            Runtime::line(
                                emitter_ref,
                                &format!("local {lua} = {text}"),
                            );
                            if let Some(class) = &class {
                                emitter_ref
                                    .classes
                                    .insert(lua.clone(), class.clone());
                            }
                        } else {
                            Runtime::line(
                                emitter_ref,
                                &format!("local {lua} = nil"),
                            );
                            Runtime::line(
                                emitter_ref,
                                &format!(
                                    "if {condition} then {lua} = {text} end"
                                ),
                            );
                        }
                        Runtime::record_let_save(emitter_ref, &name);
                        Runtime::push(emitter_ref, &name, binding);
                        Runtime::clear_place_alias(emitter_ref, &name);
                    }
                }
                Runtime::line(
                    emitter_ref,
                    &format!("if not ({condition}) then break end"),
                );
                let result = Runtime::statement_block(emitter_ref, &item.body);
                Runtime::pop_scope(emitter_ref);
                if let_frame {
                    Runtime::pop_let_frame(emitter_ref);
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                result?;
                Ok(())
            }
            Expr::Loop(item) => {
                if emitter_ref.present_marked {
                    for place in loop_mutation_places_block(
                        &item.body,
                        Runtime::seeded_aliases(emitter_ref),
                    ) {
                        Runtime::clear_present_place(emitter_ref, &place);
                    }
                }
                Runtime::line(emitter_ref, "while true do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::statement_block(emitter_ref, &item.body)?;
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok(())
            }
            Expr::Break(_) => {
                Runtime::line(emitter_ref, "break");
                Ok(())
            }
            Expr::Continue(_) => {
                Runtime::line(emitter_ref, "continue");
                Ok(())
            }
            Expr::Assign(item) => {
                Runtime::assign(emitter_ref, &item.left, &item.right, "=")
            }
            Expr::Return(item) => {
                Runtime::ret_rt(emitter_ref, item.expr.as_deref())
            }
            Expr::Block(block) => {
                Runtime::line(emitter_ref, "do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::push_scope(emitter_ref);
                emitter_ref.local_statics.push(HashMap::new());
                let result =
                    Runtime::block_inner(emitter_ref, &block.block, false);
                emitter_ref.local_statics.pop();
                Runtime::pop_scope(emitter_ref);
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                result
            }
            Expr::Struct(_) => Runtime::op_expr(emitter_ref, expr),
            Expr::Macro(mac) if macro_name(mac) == "vec" => {
                for item in parse_vec(mac)? {
                    Runtime::op_expr(emitter_ref, &item)?;
                }
                Ok(())
            }
            Expr::Paren(paren) => Runtime::expr_stmt(emitter_ref, &paren.expr),
            Expr::Group(group) => Runtime::expr_stmt(emitter_ref, &group.expr),
            Expr::Tuple(tuple) if tuple.elems.is_empty() => Ok(()),
            _ => {
                let saved_statement = emitter_ref.in_statement;
                let saved_value = emitter_ref.value_needed;
                emitter_ref.in_statement = true;
                emitter_ref.value_needed = false;
                let result = Runtime::expr(emitter_ref, expr);
                emitter_ref.in_statement = saved_statement;
                emitter_ref.value_needed = saved_value;
                emitter_ref.pending_class = None;
                let (text, ty) = result?;
                if ty.base == Base::Void {
                    if text.starts_with('(') || text.starts_with('{') {
                        Runtime::line(emitter_ref, "do");
                        emitter_ref.indent =
                            emitter_ref.indent.saturating_add(1);
                        Runtime::line(emitter_ref, &text);
                        emitter_ref.indent =
                            emitter_ref.indent.saturating_sub(1);
                        Runtime::line(emitter_ref, "end");
                    } else if text.contains('(') {
                        Runtime::line(emitter_ref, &text);
                    }
                    // Anything else is a temp: the call already ran on its
                    // own `local` line, and a bare name is not a statement.
                    emitter_ref.emitted = true;
                    return Ok(());
                }
                if matches!(expr, Expr::MethodCall(_)) {
                    emitter_ref.emitted = true;
                    return Ok(());
                }
                Err(Error::at(
                    expr.span(),
                    "this expression has no effect and is not a supported op",
                ))
            }
        }
    }

    pub(crate) fn ret_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: Option<&Expr>,
    ) -> Result<(), Error> {
        let Some(mut expr) = expr else {
            let bare = if emitter_ref.helper_pair {
                "return nil, nil"
            } else if emitter_ref.helper_result {
                "return nil"
            } else {
                "return"
            };
            if let Some(target) = emitter_ref.tail_target.clone()
                && !emitter_ref.tail_return_exits
            {
                Runtime::line(emitter_ref, &format!("{target} = nil"));
            } else {
                Runtime::line(emitter_ref, bare);
            }
            return Ok(());
        };
        while matches!(expr, Expr::Paren(_) | Expr::Group(_)) {
            expr = match expr {
                Expr::Paren(paren) => &paren.expr,
                Expr::Group(group) => &group.expr,
                _ => unreachable!(),
            };
        }
        if let Expr::Call(call) = expr {
            if is_ok_call(call) {
                return Runtime::ok_rt(emitter_ref, &call.args);
            }
            if is_err_call(call) {
                let (text, _) = Runtime::expr(
                    emitter_ref,
                    call.args.first().ok_or_else(|| {
                        Error::at(call.span(), "Err() needs a value")
                    })?,
                )?;
                if emitter_ref.helper_result {
                    Runtime::line(emitter_ref, &format!("return nil, {text}"));
                } else {
                    Runtime::line(emitter_ref, &format!("error({text})"));
                }
                return Ok(());
            }
        }
        if let Expr::Macro(mac) = expr
            && macro_name(mac) == "vec"
        {
            let items = parse_vec(mac)?;
            if items.iter().any(is_op_expr) {
                for item in &items {
                    Runtime::op_expr(emitter_ref, item)?;
                }
                if emitter_ref.tail_target.is_none()
                    || emitter_ref.tail_return_exits
                {
                    Runtime::helper_return_rt(emitter_ref);
                }
                return Ok(());
            }
        }
        if matches!(expr, Expr::If(_) | Expr::Match(_) | Expr::Block(_))
            && Runtime::contains_err_call_rt(expr)
        {
            return Runtime::tail_expr(emitter_ref, expr);
        }
        let (text, ty) = Runtime::expr(emitter_ref, expr)?;
        if let Some(target) = emitter_ref.tail_target.clone()
            && !emitter_ref.tail_return_exits
        {
            Runtime::line(emitter_ref, &format!("{target} = {text}"));
        } else {
            Runtime::line(
                emitter_ref,
                &Runtime::pair_return_rt(emitter_ref, &text, ty),
            );
        }
        Ok(())
    }

    /// A `Result<T>` helper returns two values. Forwarding an expression that
    /// already yields the pair must not append a second `nil`.
    pub(crate) fn pair_return_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        text: &str,
        ty: Ty,
    ) -> String {
        if emitter_ref.helper_pair && !ty.result {
            format!("return {text}, nil")
        } else {
            format!("return {text}")
        }
    }

    pub(crate) fn ok_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &Punctuated<Expr, Token![,]>,
    ) -> Result<(), Error> {
        Runtime::ok_impl_rt(emitter_ref, args, true)
    }

    pub(crate) fn helper_return_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        if emitter_ref.helper_pair {
            Runtime::line(emitter_ref, "return nil");
        } else {
            Runtime::line(emitter_ref, "return");
        }
    }

    pub(crate) fn let_condition_pair_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprLet,
    ) -> Result<(String, PatternBindings, Ty), Error> {
        let (text, ty) = Runtime::expr(emitter_ref, &item.expr)?;
        let value = Runtime::temp(emitter_ref);
        let error = if ty.result {
            let error = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {value}, {error} = {text}"),
            );
            Some(error)
        } else {
            Runtime::line(emitter_ref, &format!("local {value} = {text}"));
            None
        };
        let (condition, bindings) = Runtime::pattern_match(
            emitter_ref,
            &value,
            &item.pat,
            error.as_deref(),
        )?;
        Ok((condition, bindings, ty))
    }

    pub(crate) fn push_let_frame_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        emitter_ref.kw_scopes.push(HashMap::new());
        emitter_ref.present_scopes.push(HashMap::new());
        emitter_ref.present_aliases.push(HashMap::new());
        emitter_ref.deref_places.push(HashMap::new());
        emitter_ref.let_scope_saves.push(Vec::new());
    }

    pub(crate) fn record_let_save_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        let mut saved: LetScopeSave = (name.to_owned(), None, None);
        for (index, scope) in emitter_ref.scopes.iter().enumerate().rev() {
            if let Some(ty) = scope.get(name) {
                saved = (name.to_owned(), Some(*ty), Some(index));
                break;
            }
        }
        if let Some(saves) = emitter_ref.let_scope_saves.last_mut()
            && !saves.iter().any(|(saved_name, _, _)| saved_name == name)
        {
            saves.push(saved);
        }
    }

    pub(crate) fn pop_let_frame_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        emitter_ref.kw_scopes.pop();
        emitter_ref.deref_places.pop();
        emitter_ref.present_scopes.pop();
        emitter_ref.present_aliases.pop();
        let Some(saves) = emitter_ref.let_scope_saves.pop() else {
            return;
        };
        for (name, saved_ty, saved_at) in saves {
            for scope in emitter_ref.scopes.iter_mut().rev() {
                if scope.remove(&name).is_some() {
                    break;
                }
            }
            if let (Some(ty), Some(at)) = (saved_ty, saved_at) {
                if at < emitter_ref.scopes.len() {
                    emitter_ref.scopes[at].insert(name, ty);
                } else if let Some(scope) = emitter_ref.scopes.last_mut() {
                    scope.insert(name, ty);
                }
            }
        }
    }

    pub(crate) fn let_condition_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprLet,
    ) -> Result<String, Error> {
        let (condition, bindings, ty) =
            Runtime::let_condition_pair(emitter_ref, item)?;
        let class = emitter_ref.pending_class.take();
        for (name, text) in bindings {
            let binding =
                Runtime::binding_ty(emitter_ref, &item.pat, &name, ty);
            let lua = Runtime::shadow_bind_name_rt(emitter_ref, &name);
            if is_identifier(&text) {
                Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
                if let Some(class) = &class {
                    emitter_ref.classes.insert(lua.clone(), class.clone());
                }
            } else {
                Runtime::line(emitter_ref, &format!("local {lua} = nil"));
                Runtime::line(
                    emitter_ref,
                    &format!("if {condition} then {lua} = {text} end"),
                );
            }
            Runtime::record_let_save(emitter_ref, &name);
            Runtime::push(emitter_ref, &name, binding);
            Runtime::clear_place_alias(emitter_ref, &name);
        }
        Ok(condition)
    }

    pub(crate) fn const_bool_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<bool> {
        match expr {
            Expr::Lit(ExprLit {
                lit: Lit::Bool(value),
                ..
            }) => Some(value.value),
            Expr::Paren(paren) => Runtime::const_bool(emitter_ref, &paren.expr),
            Expr::Group(group) => Runtime::const_bool(emitter_ref, &group.expr),
            Expr::Reference(reference) => {
                Runtime::const_bool(emitter_ref, &reference.expr)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_)) => {
                Runtime::const_bool(emitter_ref, &unary.expr)
                    .map(|value| !value)
            }
            Expr::Binary(binary) => {
                if matches!(binary.op, BinOp::And(_)) {
                    return Some(
                        Runtime::const_bool(emitter_ref, &binary.left)?
                            && Runtime::const_bool(emitter_ref, &binary.right)?,
                    );
                }
                if matches!(binary.op, BinOp::Or(_)) {
                    return Some(
                        Runtime::const_bool(emitter_ref, &binary.left)?
                            || Runtime::const_bool(emitter_ref, &binary.right)?,
                    );
                }
                let negate = matches!(binary.op, BinOp::Ne(_));
                if !negate && !matches!(binary.op, BinOp::Eq(_)) {
                    return None;
                }
                let left = Runtime::const_literal_rt(emitter_ref, &binary.left);
                let right =
                    Runtime::const_literal_rt(emitter_ref, &binary.right);
                let left_variant =
                    Runtime::typed_variant_label(emitter_ref, &binary.left);
                let right_variant =
                    Runtime::typed_variant_label(emitter_ref, &binary.right);
                let value = match (
                    Runtime::is_event_expr(emitter_ref, &binary.left),
                    Runtime::is_event_expr(emitter_ref, &binary.right),
                ) {
                    (true, false) => {
                        let label = right.as_deref().or(right_variant)?;
                        emitter_ref.bound_event.as_deref()? == label
                    }
                    (false, true) => {
                        let label = left.as_deref().or(left_variant)?;
                        emitter_ref.bound_event.as_deref()? == label
                    }
                    (false, false) => left? == right?,
                    (true, true) => return None,
                };
                Some(if negate { !value } else { value })
            }
            Expr::MethodCall(call) if call.method == "is_load_event" => {
                match emitter_ref.bound_event.as_deref() {
                    Some("load") => Some(true),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn match_stmt_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprMatch,
        tail: bool,
    ) -> Result<(), Error> {
        if let Some(method) =
            Runtime::typed_event_method(emitter_ref, &item.expr)
        {
            return Runtime::typed_event_match_rt(
                emitter_ref,
                item,
                method,
                tail,
            );
        }
        let guarded =
            item.arms.iter().any(|arm| matches!(arm.pat, Pat::Guard(_)));
        if !guarded
            && let Some(bound) = emitter_ref.bound_event.clone()
            && Runtime::is_event_expr(emitter_ref, &item.expr)
        {
            for arm in &item.arms {
                match pattern_strings(&arm.pat)? {
                    Some(patterns)
                        if patterns.iter().any(|pattern| pattern == &bound) =>
                    {
                        return Runtime::inline_arm(
                            emitter_ref,
                            &arm.body,
                            tail,
                        );
                    }
                    Some(_) => {}
                    None if is_wild(&arm.pat) => {
                        return Runtime::inline_arm(
                            emitter_ref,
                            &arm.body,
                            tail,
                        );
                    }
                    None => {
                        return Err(Error::at(
                            arm.pat.span(),
                            "only string literal, wildcard and guarded match patterns are supported by the Luau compiler",
                        ));
                    }
                }
            }
            return Ok(());
        }
        let (mut scrutinee, scrutinee_ty) =
            Runtime::expr(emitter_ref, &item.expr)?;
        let result_error = if scrutinee_ty.result {
            let value = Runtime::temp(emitter_ref);
            let error = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {value}, {error} = {scrutinee}"),
            );
            scrutinee = value;
            Some(error)
        } else {
            None
        };
        let event_match = Runtime::is_event_expr(emitter_ref, &item.expr);
        if event_match {
            for arm in &item.arms {
                if let Some(patterns) = pattern_strings(&arm.pat)? {
                    for pattern in patterns {
                        emitter_ref.events.insert(pattern);
                    }
                }
            }
        }
        let arms = item.arms.iter().collect::<Vec<_>>();
        Runtime::match_arms_rt(
            emitter_ref,
            &arms,
            &scrutinee,
            scrutinee_ty,
            result_error.as_deref(),
            tail,
        )?;
        Ok(())
    }
}
