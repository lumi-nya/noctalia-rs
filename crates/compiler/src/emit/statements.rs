use super::*;
use syn::visit::Visit as _;

impl<'a> Emitter<'a> {
    pub(super) fn stmt(&mut self, stmt: &Stmt) -> Result<(), Error> {
        self.invalidate_escaped_places(stmt);
        match stmt {
            Stmt::Local(local) => self.local(local),
            Stmt::Item(syn::Item::Static(item)) => self.local_static(item),
            Stmt::Item(syn::Item::Const(item)) => {
                let value = constant(&item.expr).ok_or_else(|| {
                    Error::at(item.span(), "unsupported local constant")
                })?;
                if let Some(scope) = self.constant_scopes.last_mut() {
                    scope.insert(item.ident.to_string(), value);
                } else {
                    self.constants.insert(item.ident.to_string(), value);
                }
                Ok(())
            }
            Stmt::Item(syn::Item::Use(_)) => Ok(()),
            Stmt::Expr(expr, _) if diverges(expr) => {
                self.line("do");
                self.indent = self.indent.saturating_add(1);
                self.expr_stmt(expr)?;
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                Ok(())
            }
            Stmt::Expr(expr, _) => self.expr_stmt(expr),
            other => Err(Error::at(
                other.span(),
                "unsupported statement in a compilable handler",
            )),
        }
    }

    pub(super) fn tail_stmt(&mut self, stmt: &Stmt) -> Result<(), Error> {
        match stmt {
            Stmt::Expr(expr, _) => self.tail_expr(expr),
            other => self.stmt(other),
        }
    }

    pub(super) fn tail_expr(&mut self, expr: &Expr) -> Result<(), Error> {
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && self.inline_call(call, Inline::Tail)?.is_some()
        {
            self.note_call_effects(expr);
            return Ok(());
        }
        if let Expr::Macro(mac) = expr
            && macro_name(mac) == "vec"
        {
            let items = parse_vec(mac)?;
            if items.iter().any(is_op_expr) {
                for item in &items {
                    self.op_expr(item)?;
                }
                return Ok(());
            }
        }
        match expr {
            Expr::Call(call) if is_ok_call(call) => {
                if self.value_helper {
                    let value = call.args.first().ok_or_else(|| {
                        Error::at(call.span(), "Ok() needs a value")
                    })?;
                    let (text, ty) = self.expr(value)?;
                    if let Some(target) = self.tail_target.clone() {
                        self.line(&format!("{target} = {text}"));
                    } else {
                        self.line(&self.pair_return(&text, ty));
                    }
                    Ok(())
                } else {
                    self.ok_tail(&call.args)
                }
            }
            Expr::Call(call) if is_err_call(call) => {
                let value = call.args.first().ok_or_else(|| {
                    Error::at(call.span(), "Err() needs a value")
                })?;
                let (text, _) = self.expr(value)?;
                if (self.helper_pair || self.value_helper || self.helper_result)
                    && let Some(target) = self.tail_target.clone()
                {
                    self.line(&format!(
                        "{target} = (function() return nil, {text} end)()"
                    ));
                } else if self.helper_pair || self.helper_result {
                    self.line(&format!("return nil, {text}"));
                } else if self.tail_return_exits {
                    return Err(Error::at(
                        call.span(),
                        "`Err` outside a return or tail position is not supported by the Luau compiler",
                    ));
                } else {
                    self.line(&format!("error({text})"));
                }
                Ok(())
            }
            Expr::If(item) => self.if_stmt(item, true),
            Expr::Match(item) => self.match_stmt(item, true),
            Expr::Return(item) => self.ret(item.expr.as_deref()),
            Expr::Block(block) => self.block(&block.block),
            Expr::Paren(paren) => self.tail_expr(&paren.expr),
            Expr::Group(group) => self.tail_expr(&group.expr),
            Expr::Tuple(tuple) if tuple.elems.is_empty() => Ok(()),
            _ => {
                let saved_statement = self.in_statement;
                self.in_statement = true;
                let result = self.expr(expr);
                self.in_statement = saved_statement;
                let (text, ty) = result?;
                if self.tail_return_exits && ty.result {
                    return Err(Error::at(
                        expr.span(),
                        "a Result value cannot be bound by a statement match; unwrap it or return it instead",
                    ));
                }
                if ty.base != Base::Void {
                    if let Some(target) = self.tail_target.clone() {
                        self.line(&format!("{target} = {text}"));
                        self.last_value_ty = Some(ty);
                        if let Expr::Tuple(items) = strip_reference(expr) {
                            let shapes = self.tuple_shapes(
                                &items
                                    .elems
                                    .iter()
                                    .cloned()
                                    .collect::<Vec<_>>(),
                            )?;
                            self.tuple_expr_shapes
                                .insert(target.clone(), shapes);
                        } else if let Some(source) =
                            path_ident(strip_reference(expr))
                            && let Some(shapes) =
                                self.tuple_types.get(&source).cloned()
                        {
                            self.tuple_expr_shapes
                                .insert(target.clone(), shapes);
                        }
                    } else {
                        self.line(&format!("return {text}"));
                    }
                }
                Ok(())
            }
        }
    }

    pub(super) fn local(&mut self, local: &syn::Local) -> Result<(), Error> {
        // A pending id belongs to the initializer that produced it, never to
        // the next declaration.
        self.pending_action_id = None;
        let (pattern, hint) = match &local.pat {
            Pat::Type(typed) => (&*typed.pat, Some(&*typed.ty)),
            other => (other, None),
        };
        if let (Pat::Wild(_), Some(init)) = (pattern, &local.init)
            && self.is_ctx_expr(&init.expr)
        {
            return Ok(());
        }
        if let Some(init) = &local.init
            && let Some((_, diverge)) = &init.diverge
        {
            return self.let_else(pattern, &init.expr, diverge);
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
                    let (value, ty) = self.expr(item)?;
                    let shape = if let Expr::Tuple(inner) =
                        strip_reference(item)
                    {
                        TupleShape::Tuple(self.tuple_shapes(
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
                self.unknown_value_tuple = false;
                let (text, _) = self.expr(initializer)?;
                shapes = self.last_tuple_shape.take().unwrap_or_default();
                if shapes.is_empty() && self.unknown_value_tuple {
                    return Err(Error::at(
                        local.pat.span(),
                        "tuple destructuring needs a tuple initializer with known element types",
                    ));
                }
                self.unknown_value_tuple = false;
                text
            };
            if shapes.is_empty()
                && let Some(types) = path_ident(strip_reference(initializer))
                    .and_then(|name| self.tuple_types.get(&name))
            {
                shapes = types.to_vec();
            }
            self.pending_action_id = None;
            if shapes.is_empty()
                && let Some(types) = self.tuple_expr_shapes.get(&text)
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
                        let name = self.binding_name(pattern)?;
                        self.clear_place_alias(&name);
                        let index = names.len();
                        if let Some(TupleShape::Tuple(parts)) =
                            shapes.get(index)
                        {
                            self.tuple_types
                                .insert(name.clone(), parts.to_vec());
                        }
                        self.push(&name, element_ty(index));
                        names.push(name.clone());
                        lua_names.push(self.bind_name(&name));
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
                            self.tuple_types
                                .insert(name.clone(), parts.to_vec());
                        }
                        self.push(name, element_ty(index));
                    }
                }
                self.line(&format!("local {} = {text}", lua_names.join(", ")));
                return Ok(());
            }
            let temp = self.temp();
            self.line(&format!("local {temp} = {text}"));
            let values = names
                .iter()
                .enumerate()
                .map(|(index, _)| format!("{temp}[{}]", index + 1))
                .collect::<Vec<_>>();
            self.line(&format!(
                "local {} = {}",
                lua_names.join(", "),
                values.join(", ")
            ));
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
                self.containers.insert(name.clone(), kind);
            }
            self.push(&name, ty);
            self.clear_place_alias(&name);
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = nil"));
            return Ok(());
        };
        if let Expr::Call(call) = &*init.expr
            && is_vec_new(call)
        {
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {}", empty_array()));
            let ty = hint
                .filter(|hint| !is_ops_vec(hint))
                .map_or(Ty::OPS, type_hint);
            self.push(&name, ty);
            self.clear_place_alias(&name);
            return Ok(());
        }
        if let Expr::Macro(mac) = &*init.expr
            && macro_name(mac) == "vec"
        {
            let items = parse_vec(mac)?;
            if items.iter().any(is_op_expr) {
                for item in &items {
                    self.op_expr(item)?;
                }
                let lua = self.bind_name(&name);
                self.line(&format!("local {lua} = nil"));
                self.push(&name, Ty::OPS);
                self.clear_place_alias(&name);
                return Ok(());
            }
            let (text, ty) = self.list(&items)?;
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {text}"));
            self.push(&name, ty);
            self.clear_place_alias(&name);
            return Ok(());
        }
        if is_default_call(&init.expr) {
            let hint =
                hint.ok_or_else(|| bare_default_error(init.expr.span()))?;
            let text = default_value(self, hint, init.expr.span())?;
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {text}"));
            self.push(&name, type_hint(hint));
            self.clear_place_alias(&name);
            return Ok(());
        }
        if let Expr::Match(item) = strip_reference(&init.expr)
            && self.statementisable_match(
                item,
                hint.is_some_and(|hint| is_result(hint)),
            )
        {
            let (temp, mut ty) = self.statement_match(item)?;
            if let Some(hint) = hint {
                ty = type_hint(hint);
                if self.strict() && ty.optional && !ty.absent {
                    ty.optional = true;
                }
            }
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {temp}"));
            if ty.base == Base::Str {
                self.values.insert(name.clone(), temp.clone());
                if lua != name {
                    self.values.insert(lua.clone(), temp);
                }
            }
            if let Some(kind) = hint.map(static_kind)
                && kind != StaticKind::Value
            {
                self.containers.insert(name.clone(), kind);
            }
            self.push(&name, ty);
            return Ok(());
        }
        // A literal map held in an immutable binding keeps the validation
        // from the call-site path. A mutable binding gets none, because a
        // later write or a mutable capture can change its shape.
        if self.strict()
            && matches!(pattern, Pat::Ident(ident) if ident.mutability.is_none())
            && name != "_"
            && let Some(node) =
                self.validated_literal_json_props(&init.expr, true)?
        {
            let (text, _) = self.json_node(&node)?;
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {text}"));
            let mut ty = hint.map_or(Ty::VALUE, type_hint);
            if hint.is_some_and(|hint| type_hint(hint).optional) {
                ty.optional = true;
            }
            self.push(&name, ty);
            if let Some(kind) = hint.map(static_kind)
                && kind != StaticKind::Value
            {
                self.containers.insert(name.clone(), kind);
            }
            self.mark_literal_json_props(&name);
            // A shadowed action binding loses its earlier identity, the
            // same bookkeeping the generic path runs below.
            let tracked_action = self
                .action_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            if tracked_action && let Some(scope) = self.action_ids.last_mut() {
                scope.insert(
                    name.clone(),
                    super::ops::UNRESOLVED_ACTION_ID.to_owned(),
                );
            }
            return Ok(());
        }
        let saved_value = self.value_needed;
        if !matches!(pattern, Pat::Wild(_)) {
            self.value_needed = true;
        }
        let result = self.expr(&init.expr);
        self.value_needed = saved_value;
        let lua = self.bind_name(&name);
        let (text, mut ty) = result?;
        if ty.result && matches!(ty.base, Base::Ops) {
            return Err(Error::at(
                init.expr.span(),
                "a `Result<Vec<Op>>` helper keeps its error in a second value, which a binding cannot hold; call it with `?` instead",
            ));
        }
        if self.strict()
            && hint.is_some_and(|hint| type_hint(hint).optional)
            && !ty.absent
        {
            ty.optional = true;
        }
        if let Expr::Tuple(items) = strip_reference(&init.expr) {
            let element_types = self.tuple_shapes(
                &items.elems.iter().cloned().collect::<Vec<_>>(),
            )?;
            self.tuple_types.insert(name.clone(), element_types);
        } else if let Some(shapes) = self.last_tuple_shape.take() {
            self.tuple_types.insert(name.clone(), shapes.clone());
            self.tuple_expr_shapes.insert(name.clone(), shapes);
        } else if let Some(shapes) = self.tuple_expr_shapes.get(&text).cloned()
        {
            self.tuple_types.insert(name.clone(), shapes.clone());
            self.tuple_expr_shapes.insert(name.clone(), shapes);
        } else if let Expr::Struct(item) = strip_reference(&init.expr)
            && let Some(class) =
                self.class_of_receiver(&init.expr).or_else(|| {
                    item.path.segments.last().map(|s| s.ident.to_string())
                })
        {
            let prefix = format!("{class}.");
            let inherited = self
                .tuple_expr_shapes
                .iter()
                .filter_map(|(key, shapes)| {
                    key.strip_prefix(&prefix)
                        .map(|field| (field.to_owned(), shapes.clone()))
                })
                .collect::<Vec<_>>();
            for (field, shapes) in inherited {
                self.tuple_expr_shapes
                    .insert(format!("{name}.{field}"), shapes);
            }
            for field in &item.fields {
                if let syn::Member::Named(member) = &field.member
                    && let Expr::Tuple(items) = strip_reference(&field.expr)
                {
                    let shapes = self.tuple_shapes(
                        &items.elems.iter().cloned().collect::<Vec<_>>(),
                    )?;
                    self.tuple_expr_shapes
                        .insert(format!("{name}.{member}"), shapes);
                }
            }
            let _ = class;
        } else if let Some(source) = path_ident(strip_reference(&init.expr)) {
            if let Some(types) = self.tuple_types.get(&source).cloned() {
                self.tuple_types.insert(name.clone(), types);
            }
            if let Some(origin) = self.tuple_expr_text.get(&source).cloned()
                && let Some(shapes) =
                    self.tuple_expr_shapes.get(&origin).cloned()
            {
                self.tuple_expr_shapes.insert(name.clone(), shapes);
            }
            let prefix = format!("{source}.");
            let fields = self
                .tuple_expr_shapes
                .iter()
                .filter_map(|(key, shapes)| {
                    key.strip_prefix(&prefix)
                        .map(|field| (field.to_owned(), shapes.clone()))
                })
                .collect::<Vec<_>>();
            for (field, shapes) in fields {
                self.tuple_expr_shapes
                    .insert(format!("{name}.{field}"), shapes);
            }
        }
        if !text.is_empty() {
            self.tuple_expr_text.insert(name.clone(), text.clone());
        }
        if let Expr::Call(call) = strip_reference(&init.expr)
            && call.args.len() == 1
            && path_last_name(&call.func).is_some_and(|newtype| {
                self.program.is_newtype(&self.module, &newtype)
            })
        {
            let value_ty = self
                .expr(arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?)?
                .1;
            self.newtype_types.insert(name.clone(), value_ty);
        } else if let Some(ty) = path_ident(strip_reference(&init.expr))
            .and_then(|source| self.newtype_types.get(&source).copied())
        {
            self.newtype_types.insert(name.clone(), ty);
        }
        if let Some(id) = self.typed_callback_id(&init.expr)
            && let Some(scope) = self.callback_ids.last_mut()
        {
            scope.insert(name.clone(), id);
        }
        // Only a block binds its own value here. An id left by a nested
        // expression, or by a branch of a conditional, belongs to that
        // expression, not to this binding.
        let pending = match strip_reference(&init.expr) {
            Expr::Block(_) => self.pending_action_id.take(),
            _ => {
                self.pending_action_id = None;
                None
            }
        };
        let action_id = pending.or_else(|| self.typed_action_id(&init.expr));
        let tracked = self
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
        if let (Some(id), Some(scope)) = (declared, self.action_ids.last_mut())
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
        self.line(&format!("local {lua} = {text}"));
        if self.is_chars(&text) {
            self.mark_chars(&lua);
        } else if ty.base != Base::List {
            self.unmark_chars(&lua);
        }
        if ty.base == Base::Str {
            self.values.insert(name.clone(), text.clone());
            if lua != name {
                self.values.insert(lua.clone(), text.clone());
            }
        }
        if let Some(kind) = hint.map(static_kind)
            && kind != StaticKind::Value
        {
            self.containers.insert(name.clone(), kind);
        }
        if let Some(class) = self
            .pending_class
            .take()
            .or_else(|| self.class_of_receiver(&init.expr))
        {
            self.classes.insert(name.clone(), class);
        }
        if let Some(nulls) = self.pending_null_fields.take() {
            self.null_fields.insert(name.clone(), nulls);
        }
        if text == "nil" && !ty.absent {
            ty.null = true;
        }
        self.push(&name, ty);
        self.record_place_alias(&name, &init.expr, &text);
        // A plain alias shares the source table. Writes through the alias
        // must not leave the source binding live.
        if let Some(source) = path_ident(strip_reference(&init.expr))
            && source != name
        {
            self.invalidate_literal_json_props(&source);
        }
        Ok(())
    }

    fn let_else(
        &mut self,
        pattern: &Pat,
        init: &Expr,
        diverge: &Expr,
    ) -> Result<(), Error> {
        let (text, ty) = self.expr(init)?;
        let value = self.temp();
        let error = if ty.result {
            let error = self.temp();
            self.line(&format!("local {value}, {error} = {text}"));
            Some(error)
        } else {
            self.line(&format!("local {value} = {text}"));
            None
        };
        let (condition, bindings) =
            self.pattern_match(&value, pattern, error.as_deref())?;
        self.line(&format!("if not ({condition}) then"));
        self.indent = self.indent.saturating_add(1);
        self.expr_stmt(diverge)?;
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        for (name, text) in bindings {
            let binding = self.binding_ty(pattern, &name, ty);
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {text}"));
            self.push(&name, binding);
            self.clear_place_alias(&name);
        }
        if pattern_is_some(pattern) {
            self.mark_present_expr(init);
        }
        Ok(())
    }

    pub(super) fn expr_stmt(&mut self, expr: &Expr) -> Result<(), Error> {
        if self.strict()
            && let Expr::Block(block) = expr
            && self.strict_mode_block(block)?
        {
            self.emitted = true;
            return Ok(());
        }
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && !is_ops_push(self, call)
            && self.inline_call(call, Inline::Statement)?.is_some()
        {
            self.note_call_effects(expr);
            return Ok(());
        }
        match expr {
            Expr::Call(call) if is_ok_call(call) => self.ok_tail(&call.args),
            Expr::Call(call) if is_ops_push(self, call) => {
                let value = call.args.first().ok_or_else(|| {
                    Error::at(call.span(), "push() needs a value")
                })?;
                self.op_expr(value)
            }
            Expr::If(item) => self.if_stmt(item, false),
            Expr::Match(item) => self.match_stmt(item, false),
            Expr::ForLoop(item) => self.for_stmt(item),
            Expr::While(item) => {
                if self.present_marked {
                    for place in
                        loop_mutation_places(&item.cond, self.seeded_aliases())
                    {
                        self.clear_present_place(&place);
                    }
                    for place in loop_mutation_places_block(
                        &item.body,
                        self.seeded_aliases(),
                    ) {
                        self.clear_present_place(&place);
                    }
                }
                if condition_has_break(&item.cond) {
                    return Err(Error::at(
                        item.cond.span(),
                        "break or continue inside a loop condition helper cannot be raised to the loop top",
                    ));
                }
                let staged = self.staged();
                let before = self.out.len();
                let let_item = match strip_reference(&item.cond) {
                    Expr::Let(condition) => Some(condition),
                    _ => None,
                };
                let let_frame = condition_contains_let(&item.cond);
                if let_frame {
                    self.push_let_frame();
                }
                let condition_result = match let_item {
                    Some(condition_item) => {
                        self.let_condition_pair(condition_item).map(
                            |(text, bindings, ty)| (text, Some((bindings, ty))),
                        )
                    }
                    None => self.expr(&item.cond).map(|(text, _)| (text, None)),
                };
                let (condition, let_bindings) = match condition_result {
                    Ok(pair) => pair,
                    Err(error) => {
                        if let_frame {
                            self.pop_let_frame();
                        }
                        return Err(error);
                    }
                };
                let chunk = self.out[before..].to_owned();
                self.out.truncate(before);
                let rewrite = let_bindings.is_some()
                    || let_frame
                    || self.staged() != staged;
                if !rewrite && !chunk.trim().is_empty() {
                    return Err(Error::at(
                        item.cond.span(),
                        "a loop condition that emits statements is not supported",
                    ));
                }
                if !rewrite {
                    self.line(&format!("while {condition} do"));
                    self.indent = self.indent.saturating_add(1);
                    self.statement_block(&item.body)?;
                    self.indent = self.indent.saturating_sub(1);
                    self.line("end");
                    return Ok(());
                }
                if chunk_has_top_level_break(&chunk) {
                    if let_frame {
                        self.pop_let_frame();
                    }
                    return Err(Error::at(
                        item.cond.span(),
                        "break or continue inside a loop condition helper cannot be raised to the loop top",
                    ));
                }
                let class = if let_bindings.is_some() {
                    self.pending_class.take()
                } else {
                    None
                };
                self.line("while true do");
                self.indent = self.indent.saturating_add(1);
                self.push_scope();
                for chunk_line in chunk.lines() {
                    if chunk_line.trim().is_empty() {
                        self.out.push('\n');
                    } else {
                        self.out.push_str("  ");
                        self.out.push_str(chunk_line);
                        self.out.push('\n');
                    }
                }
                if let Some((bindings, ty)) = let_bindings {
                    let pattern = &let_item.expect("while let").pat;
                    for (name, text) in bindings {
                        let binding = self.binding_ty(pattern, &name, ty);
                        let lua = self.bind_name(&name);
                        if is_identifier(&text) {
                            self.line(&format!("local {lua} = {text}"));
                            if let Some(class) = &class {
                                self.classes.insert(lua.clone(), class.clone());
                            }
                        } else {
                            self.line(&format!("local {lua} = nil"));
                            self.line(&format!(
                                "if {condition} then {lua} = {text} end"
                            ));
                        }
                        self.record_let_save(&name);
                        self.push(&name, binding);
                        self.clear_place_alias(&name);
                    }
                }
                self.line(&format!("if not ({condition}) then break end"));
                let result = self.statement_block(&item.body);
                self.pop_scope();
                if let_frame {
                    self.pop_let_frame();
                }
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                result?;
                Ok(())
            }
            Expr::Loop(item) => {
                if self.present_marked {
                    for place in loop_mutation_places_block(
                        &item.body,
                        self.seeded_aliases(),
                    ) {
                        self.clear_present_place(&place);
                    }
                }
                self.line("while true do");
                self.indent = self.indent.saturating_add(1);
                self.statement_block(&item.body)?;
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                Ok(())
            }
            Expr::Break(_) => {
                self.line("break");
                Ok(())
            }
            Expr::Continue(_) => {
                self.line("continue");
                Ok(())
            }
            Expr::Assign(item) => self.assign(&item.left, &item.right, "="),
            Expr::Return(item) => self.ret(item.expr.as_deref()),
            Expr::Block(block) => {
                self.line("do");
                self.indent = self.indent.saturating_add(1);
                self.push_scope();
                self.local_statics.push(HashMap::new());
                let result = self.block_inner(&block.block, false);
                self.local_statics.pop();
                self.pop_scope();
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                result
            }
            Expr::Struct(_) => self.op_expr(expr),
            Expr::Macro(mac) if macro_name(mac) == "vec" => {
                for item in parse_vec(mac)? {
                    self.op_expr(&item)?;
                }
                Ok(())
            }
            Expr::Paren(paren) => self.expr_stmt(&paren.expr),
            Expr::Group(group) => self.expr_stmt(&group.expr),
            Expr::Tuple(tuple) if tuple.elems.is_empty() => Ok(()),
            _ => {
                let saved_statement = self.in_statement;
                let saved_value = self.value_needed;
                self.in_statement = true;
                self.value_needed = false;
                let result = self.expr(expr);
                self.in_statement = saved_statement;
                self.value_needed = saved_value;
                self.pending_class = None;
                let (text, ty) = result?;
                if ty.base == Base::Void {
                    if text.starts_with('(') || text.starts_with('{') {
                        self.line("do");
                        self.indent = self.indent.saturating_add(1);
                        self.line(&text);
                        self.indent = self.indent.saturating_sub(1);
                        self.line("end");
                    } else if text.contains('(') {
                        self.line(&text);
                    }
                    // Anything else is a temp: the call already ran on its
                    // own `local` line, and a bare name is not a statement.
                    self.emitted = true;
                    return Ok(());
                }
                if matches!(expr, Expr::MethodCall(_)) {
                    self.emitted = true;
                    return Ok(());
                }
                Err(Error::at(
                    expr.span(),
                    "this expression has no effect and is not a supported op",
                ))
            }
        }
    }

    fn contains_err_call(expr: &Expr) -> bool {
        struct Finder {
            found: bool,
        }
        impl<'ast> syn::visit::Visit<'ast> for Finder {
            fn visit_expr_call(&mut self, call: &'ast syn::ExprCall) {
                if is_err_call(call) {
                    self.found = true;
                }
                syn::visit::visit_expr_call(self, call);
            }
        }
        let mut finder = Finder { found: false };
        finder.visit_expr(expr);
        finder.found
    }
    pub(super) fn ret(&mut self, expr: Option<&Expr>) -> Result<(), Error> {
        let Some(mut expr) = expr else {
            let bare = if self.helper_pair {
                "return nil, nil"
            } else if self.helper_result {
                "return nil"
            } else {
                "return"
            };
            if let Some(target) = self.tail_target.clone()
                && !self.tail_return_exits
            {
                self.line(&format!("{target} = nil"));
            } else {
                self.line(bare);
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
                return self.ok(&call.args);
            }
            if is_err_call(call) {
                let (text, _) =
                    self.expr(call.args.first().ok_or_else(|| {
                        Error::at(call.span(), "Err() needs a value")
                    })?)?;
                if self.helper_result {
                    self.line(&format!("return nil, {text}"));
                } else {
                    self.line(&format!("error({text})"));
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
                    self.op_expr(item)?;
                }
                if self.tail_target.is_none() || self.tail_return_exits {
                    self.helper_return();
                }
                return Ok(());
            }
        }
        if matches!(expr, Expr::If(_) | Expr::Match(_) | Expr::Block(_))
            && Self::contains_err_call(expr)
        {
            return self.tail_expr(expr);
        }
        let (text, ty) = self.expr(expr)?;
        if let Some(target) = self.tail_target.clone()
            && !self.tail_return_exits
        {
            self.line(&format!("{target} = {text}"));
        } else {
            self.line(&self.pair_return(&text, ty));
        }
        Ok(())
    }

    /// A `Result<T>` helper returns two values. Forwarding an expression that
    /// already yields the pair must not append a second `nil`.
    pub(super) fn pair_return(&self, text: &str, ty: Ty) -> String {
        if self.helper_pair && !ty.result {
            format!("return {text}, nil")
        } else {
            format!("return {text}")
        }
    }

    pub(super) fn ok(
        &mut self,
        args: &Punctuated<Expr, Token![,]>,
    ) -> Result<(), Error> {
        self.ok_impl(args, true)
    }

    fn ok_tail(
        &mut self,
        args: &Punctuated<Expr, Token![,]>,
    ) -> Result<(), Error> {
        self.ok_impl(args, false)
    }
    pub(super) fn helper_return(&mut self) {
        if self.helper_pair {
            self.line("return nil");
        } else {
            self.line("return");
        }
    }

    fn ok_impl(
        &mut self,
        args: &Punctuated<Expr, Token![,]>,
        emit_return: bool,
    ) -> Result<(), Error> {
        let value = args.first().ok_or_else(|| {
            Error::at(proc_macro2::Span::call_site(), "Ok() needs a value")
        })?;
        if matches!(value, Expr::Tuple(tuple) if tuple.elems.is_empty()) {
            if emit_return {
                self.helper_return();
            }
            return Ok(());
        }
        if self.value_helper || self.helper_pair {
            let (text, ty) = self.expr(value)?;
            if let Some(target) = self.tail_target.clone()
                && !self.tail_return_exits
            {
                self.line(&format!("{target} = {text}"));
            } else {
                self.line(&self.pair_return(&text, ty));
            }
            return Ok(());
        }
        if let Expr::Call(call) = value
            && let Some(helper) = self.helper(call)
            && matches!(return_kind(&helper.function)?, Returns::VecOps)
        {
            if self.local_invoke(&helper, call, Inline::Ops)?.is_none() {
                let bindings = self.bindings(&helper, call)?;
                self.inline_resolved(
                    helper,
                    Inline::Ops,
                    call.span(),
                    bindings,
                )?;
            }
            if emit_return {
                self.helper_return();
            }
            return Ok(());
        }
        if let Expr::Call(call) = value
            && is_vec_new(call)
        {
            if emit_return {
                self.helper_return();
            }
            return Ok(());
        }
        if let Expr::Macro(mac) = value
            && macro_name(mac) == "vec"
        {
            for item in parse_vec(mac)? {
                self.op_expr(&item)?;
            }
            if emit_return {
                self.helper_return();
            }
            return Ok(());
        }
        if let Expr::Path(path) = value
            && let Some(segment) = path.path.get_ident()
            && self
                .lookup(&segment.to_string())
                .is_some_and(|ty| matches!(ty.base, Base::Ops | Base::List))
        {
            if emit_return {
                self.helper_return();
            }
            return Ok(());
        }
        Err(Error::at(
            value.span(),
            "Ok(...) must wrap Vec::new(), vec![...] or a local built from them",
        ))
    }

    fn if_stmt(&mut self, item: &syn::ExprIf, tail: bool) -> Result<(), Error> {
        let (chain, else_branch) = if_chain(item);
        if chain
            .iter()
            .all(|(condition, _)| self.const_bool(condition).is_some())
        {
            for (condition, block) in &chain {
                if self.const_bool(condition) == Some(true) {
                    return self.inline_block(block, tail);
                }
            }
            return self.emit_else(else_branch, tail);
        }
        let after_places = if_chain_after_places(&chain, else_branch);
        let then_mutated: Vec<String> = if chain.len() == 1
            && !after_places.is_empty()
            && else_branch.is_some_and(expr_diverges)
        {
            loop_mutation_places_block(chain[0].1, self.seeded_aliases())
        } else {
            Vec::new()
        };
        let saved_clears = std::mem::take(&mut self.condition_mutated_roots);
        let result = self.write_if_chain(&chain, else_branch, tail, false);
        let clears = std::mem::take(&mut self.condition_mutated_roots);
        self.condition_mutated_roots = saved_clears;
        self.condition_mutated_roots.extend(clears.iter().cloned());
        result?;
        for place in &after_places {
            let root = place.split('.').next().unwrap_or(place);
            let mutated = then_mutated.iter().any(|m| {
                place.as_str() == m
                    || place.starts_with(&format!("{m}."))
                    || m.starts_with(&format!("{place}."))
            });
            if !clears.contains(root) && !mutated {
                self.mark_present(place);
            }
        }
        Ok(())
    }

    fn emit_else(
        &mut self,
        else_branch: Option<&Expr>,
        tail: bool,
    ) -> Result<(), Error> {
        match else_branch {
            None => Ok(()),
            Some(Expr::Block(block)) => self.inline_block(&block.block, tail),
            Some(other) => Err(Error::at(
                other.span(),
                "only `else` and `else if` are supported",
            )),
        }
    }

    pub(super) fn let_condition_pair(
        &mut self,
        item: &syn::ExprLet,
    ) -> Result<(String, PatternBindings, Ty), Error> {
        let (text, ty) = self.expr(&item.expr)?;
        let value = self.temp();
        let error = if ty.result {
            let error = self.temp();
            self.line(&format!("local {value}, {error} = {text}"));
            Some(error)
        } else {
            self.line(&format!("local {value} = {text}"));
            None
        };
        let (condition, bindings) =
            self.pattern_match(&value, &item.pat, error.as_deref())?;
        Ok((condition, bindings, ty))
    }

    pub(super) fn push_let_frame(&mut self) {
        self.kw_scopes.push(HashMap::new());
        self.present_scopes.push(HashMap::new());
        self.present_aliases.push(HashMap::new());
        self.deref_places.push(HashMap::new());
        self.let_scope_saves.push(Vec::new());
    }

    pub(super) fn record_let_save(&mut self, name: &str) {
        let mut saved: LetScopeSave = (name.to_owned(), None, None);
        for (index, scope) in self.scopes.iter().enumerate().rev() {
            if let Some(ty) = scope.get(name) {
                saved = (name.to_owned(), Some(*ty), Some(index));
                break;
            }
        }
        if let Some(saves) = self.let_scope_saves.last_mut()
            && !saves.iter().any(|(saved_name, _, _)| saved_name == name)
        {
            saves.push(saved);
        }
    }
    pub(super) fn pop_let_frame(&mut self) {
        self.kw_scopes.pop();
        self.deref_places.pop();
        self.present_scopes.pop();
        self.present_aliases.pop();
        let Some(saves) = self.let_scope_saves.pop() else {
            return;
        };
        for (name, saved_ty, saved_at) in saves {
            for scope in self.scopes.iter_mut().rev() {
                if scope.remove(&name).is_some() {
                    break;
                }
            }
            if let (Some(ty), Some(at)) = (saved_ty, saved_at) {
                if at < self.scopes.len() {
                    self.scopes[at].insert(name, ty);
                } else if let Some(scope) = self.scopes.last_mut() {
                    scope.insert(name, ty);
                }
            }
        }
    }
    fn shadow_bind_name(&mut self, name: &str) -> String {
        if self.lookup(name).is_none() {
            return self.bind_name(name);
        }
        let mut candidate = format!("{name}__let");
        let mut suffix = 1;
        while self.declared(&candidate) {
            suffix += 1;
            candidate = format!("{name}__let{suffix}");
        }
        if let Some(scope) = self.kw_scopes.last_mut() {
            scope.insert(name.to_owned(), candidate.clone());
        }
        candidate
    }
    pub(super) fn let_condition(
        &mut self,
        item: &syn::ExprLet,
    ) -> Result<String, Error> {
        let (condition, bindings, ty) = self.let_condition_pair(item)?;
        let class = self.pending_class.take();
        for (name, text) in bindings {
            let binding = self.binding_ty(&item.pat, &name, ty);
            let lua = self.shadow_bind_name(&name);
            if is_identifier(&text) {
                self.line(&format!("local {lua} = {text}"));
                if let Some(class) = &class {
                    self.classes.insert(lua.clone(), class.clone());
                }
            } else {
                self.line(&format!("local {lua} = nil"));
                self.line(&format!("if {condition} then {lua} = {text} end"));
            }
            self.record_let_save(&name);
            self.push(&name, binding);
            self.clear_place_alias(&name);
        }
        Ok(condition)
    }

    fn write_if_chain(
        &mut self,
        chain: &[(&Expr, &syn::Block)],
        else_branch: Option<&Expr>,
        tail: bool,
        elseif: bool,
    ) -> Result<(), Error> {
        let Some((condition, block)) = chain.first().copied() else {
            return self.emit_else(else_branch, tail);
        };
        let let_condition_frame = condition_contains_let(condition);
        if let_condition_frame {
            self.push_let_frame();
        }
        self.push_literal_json_scope();
        self.condition_depth += 1;
        let condition_result = match condition {
            Expr::Let(item) => {
                self.let_condition(item).map(|text| (text, Ty::BOOL))
            }
            other => self.expr(other),
        };
        self.condition_depth -= 1;
        let then_places = positive_present_places(condition);
        let else_places = negative_present_places(condition);
        let (condition, _) = match condition_result {
            Ok(pair) => pair,
            Err(error) => {
                self.pop_literal_json_scope();
                if let_condition_frame {
                    self.pop_let_frame();
                }
                return Err(error);
            }
        };
        let keyword = if elseif { "elseif" } else { "if" };
        self.line(&format!("{keyword} {condition} then"));
        self.indent = self.indent.saturating_add(1);
        self.push_present_frame();
        for place in &then_places {
            self.mark_present_cond(place);
        }
        let block_result = self.block_inner(block, tail);
        self.pop_present_frame();
        self.pop_literal_json_scope();
        if let_condition_frame {
            self.pop_let_frame();
        }
        block_result?;
        self.indent = self.indent.saturating_sub(1);
        if chain.len() > 1 {
            if !simple_condition(chain[1].0) {
                self.line("else");
                self.indent = self.indent.saturating_add(1);
                self.write_if_chain(&chain[1..], else_branch, tail, false)?;
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                return Ok(());
            }
            return self.write_if_chain(&chain[1..], else_branch, tail, true);
        }
        match else_branch {
            Some(Expr::Block(block)) => {
                self.line("else");
                self.indent = self.indent.saturating_add(1);
                self.push_literal_json_scope();
                self.push_present_frame();
                for place in &else_places {
                    self.mark_present_cond(place);
                }
                let branch = self.block_inner(&block.block, tail);
                self.pop_present_frame();
                self.pop_literal_json_scope();
                branch?;
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                Ok(())
            }
            None => {
                self.line("end");
                Ok(())
            }
            Some(other) => Err(Error::at(
                other.span(),
                "only `else` and `else if` are supported",
            )),
        }
    }

    pub(super) fn const_bool(&self, expr: &Expr) -> Option<bool> {
        match expr {
            Expr::Lit(ExprLit {
                lit: Lit::Bool(value),
                ..
            }) => Some(value.value),
            Expr::Paren(paren) => self.const_bool(&paren.expr),
            Expr::Group(group) => self.const_bool(&group.expr),
            Expr::Reference(reference) => self.const_bool(&reference.expr),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_)) => {
                self.const_bool(&unary.expr).map(|value| !value)
            }
            Expr::Binary(binary) => {
                if matches!(binary.op, BinOp::And(_)) {
                    return Some(
                        self.const_bool(&binary.left)?
                            && self.const_bool(&binary.right)?,
                    );
                }
                if matches!(binary.op, BinOp::Or(_)) {
                    return Some(
                        self.const_bool(&binary.left)?
                            || self.const_bool(&binary.right)?,
                    );
                }
                let negate = matches!(binary.op, BinOp::Ne(_));
                if !negate && !matches!(binary.op, BinOp::Eq(_)) {
                    return None;
                }
                let left = self.const_literal(&binary.left);
                let right = self.const_literal(&binary.right);
                let left_variant = self.typed_variant_label(&binary.left);
                let right_variant = self.typed_variant_label(&binary.right);
                let value = match (
                    self.is_event_expr(&binary.left),
                    self.is_event_expr(&binary.right),
                ) {
                    (true, false) => {
                        let label = right.as_deref().or(right_variant)?;
                        self.bound_event.as_deref()? == label
                    }
                    (false, true) => {
                        let label = left.as_deref().or(left_variant)?;
                        self.bound_event.as_deref()? == label
                    }
                    (false, false) => left? == right?,
                    (true, true) => return None,
                };
                Some(if negate { !value } else { value })
            }
            Expr::MethodCall(call) if call.method == "is_load_event" => {
                match self.bound_event.as_deref() {
                    Some("load") => Some(true),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn const_literal(&self, expr: &Expr) -> Option<String> {
        match expr {
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            Expr::Lit(ExprLit {
                lit: Lit::Int(value),
                ..
            }) => Some(value.base10_digits().to_owned()),
            Expr::Lit(ExprLit {
                lit: Lit::Bool(value),
                ..
            }) => Some(if value.value { "true" } else { "false" }.to_owned()),
            Expr::Paren(paren) => self.const_literal(&paren.expr),
            Expr::Group(group) => self.const_literal(&group.expr),
            _ => None,
        }
    }

    fn match_arms(
        &mut self,
        arms: &[&syn::Arm],
        scrutinee: &str,
        scrutinee_ty: Ty,
        error: Option<&str>,
        tail: bool,
    ) -> Result<(), Error> {
        let Some((arm, rest)) = arms.split_first() else {
            return Ok(());
        };
        let (pattern, guard) = split_guard(&arm.pat);
        let (condition, bindings) =
            self.pattern_match(scrutinee, pattern, error)?;
        if guard.is_none() {
            self.line(&format!("if {condition} then"));
            self.indent = self.indent.saturating_add(1);
            self.push_scope();
            for (name, text) in bindings {
                let lua = self.bind_name(&name);
                self.line(&format!("local {lua} = {text}"));
                self.push(&name, self.binding_ty(pattern, &name, scrutinee_ty));
                self.clear_place_alias(&name);
            }
            let body = self.arm_body(&arm.body, tail);
            self.pop_scope();
            self.indent = self.indent.saturating_sub(1);
            if !rest.is_empty() {
                self.line("else");
                self.indent = self.indent.saturating_add(1);
                let rest_result =
                    self.match_arms(rest, scrutinee, scrutinee_ty, error, tail);
                self.indent = self.indent.saturating_sub(1);
                self.line("end");
                body?;
                return rest_result;
            }
            self.line("end");
            return body;
        }
        let matched = self.temp();
        self.line(&format!("local {matched} = false"));
        self.line(&format!("if {condition} then"));
        self.indent = self.indent.saturating_add(1);
        self.push_scope();
        for (name, text) in bindings {
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = {text}"));
            self.push(&name, self.binding_ty(pattern, &name, scrutinee_ty));
            self.clear_place_alias(&name);
        }
        let Some(guard) = guard else { unreachable!() };
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        self.indent = 0;
        let guard_result = self.expr(guard);
        let guard_lines = std::mem::replace(&mut self.out, saved_out);
        self.indent = saved_indent;
        let (guard_text, _) = guard_result?;
        if !guard_lines.trim().is_empty() {
            self.out.push_str(&guard_lines);
        }
        self.line(&format!("if {guard_text} then"));
        self.indent = self.indent.saturating_add(1);
        self.line(&format!("{matched} = true"));
        let body = self.arm_body(&arm.body, tail);
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        self.pop_scope();
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        let rest_result = if !rest.is_empty() {
            self.line(&format!("if not {matched} then"));
            self.indent = self.indent.saturating_add(1);
            let result =
                self.match_arms(rest, scrutinee, scrutinee_ty, error, tail);
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            result
        } else {
            Ok(())
        };
        body?;
        rest_result
    }

    pub(super) fn match_stmt(
        &mut self,
        item: &syn::ExprMatch,
        tail: bool,
    ) -> Result<(), Error> {
        if let Some(method) = self.typed_event_method(&item.expr) {
            return self.typed_event_match(item, method, tail);
        }
        let guarded =
            item.arms.iter().any(|arm| matches!(arm.pat, Pat::Guard(_)));
        if !guarded
            && let Some(bound) = self.bound_event.clone()
            && self.is_event_expr(&item.expr)
        {
            for arm in &item.arms {
                match pattern_strings(&arm.pat)? {
                    Some(patterns)
                        if patterns.iter().any(|pattern| pattern == &bound) =>
                    {
                        return self.inline_arm(&arm.body, tail);
                    }
                    Some(_) => {}
                    None if is_wild(&arm.pat) => {
                        return self.inline_arm(&arm.body, tail);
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
        let (mut scrutinee, scrutinee_ty) = self.expr(&item.expr)?;
        let result_error = if scrutinee_ty.result {
            let value = self.temp();
            let error = self.temp();
            self.line(&format!("local {value}, {error} = {scrutinee}"));
            scrutinee = value;
            Some(error)
        } else {
            None
        };
        let event_match = self.is_event_expr(&item.expr);
        if event_match {
            for arm in &item.arms {
                if let Some(patterns) = pattern_strings(&arm.pat)? {
                    for pattern in patterns {
                        self.events.insert(pattern);
                    }
                }
            }
        }
        let arms = item.arms.iter().collect::<Vec<_>>();
        self.match_arms(
            &arms,
            &scrutinee,
            scrutinee_ty,
            result_error.as_deref(),
            tail,
        )?;
        Ok(())
    }
}

pub(super) struct TypedPattern {
    pub(super) label: Option<String>,
    pub(super) bindings: Vec<String>,
    pub(super) wild: bool,
    pub(super) unknown: bool,
    pub(super) unknown_binding: Option<String>,
}

impl TypedPattern {
    pub(super) fn label(&self) -> Option<&str> {
        self.label.as_deref()
    }
}

pub(super) fn typed_patterns(
    pattern: &Pat,
) -> Result<Vec<TypedPattern>, Error> {
    match pattern {
        Pat::Paren(paren) => typed_patterns(&paren.pat),
        Pat::Or(or) => {
            let mut result = Vec::new();
            for case in &or.cases {
                result.extend(typed_patterns(case)?);
            }
            Ok(result)
        }
        Pat::Wild(_) => Ok(vec![TypedPattern {
            label: None,
            bindings: Vec::new(),
            wild: true,
            unknown: false,
            unknown_binding: None,
        }]),
        Pat::Path(path) => {
            let name = path
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default();
            if name == "Unknown" {
                return Ok(vec![TypedPattern {
                    label: None,
                    bindings: Vec::new(),
                    wild: false,
                    unknown: true,
                    unknown_binding: None,
                }]);
            }
            let label = events::variant_label(&name).ok_or_else(|| {
                Error::at(
                    path.span(),
                    format!("typed event variant `{name}` is not recognized"),
                )
            })?;
            Ok(vec![TypedPattern {
                label: Some(label.to_owned()),
                bindings: Vec::new(),
                wild: false,
                unknown: false,
                unknown_binding: None,
            }])
        }
        Pat::TupleStruct(item) => {
            let name = item
                .path
                .segments
                .last()
                .map(|segment| segment.ident.to_string())
                .unwrap_or_default();
            if name == "Unknown" {
                let unknown_binding =
                    item.elems.first().and_then(|element| match element {
                        Pat::Ident(ident) => Some(ident.ident.to_string()),
                        _ => None,
                    });
                return Ok(vec![TypedPattern {
                    label: None,
                    bindings: Vec::new(),
                    wild: false,
                    unknown: true,
                    unknown_binding,
                }]);
            }
            let label = events::variant_label(&name).ok_or_else(|| {
                Error::at(
                    item.span(),
                    format!("typed event variant `{name}` is not recognized"),
                )
            })?;
            let mut bindings = Vec::new();
            for element in &item.elems {
                match element {
                    Pat::Ident(ident) => {
                        bindings.push(ident.ident.to_string());
                    }
                    Pat::Wild(_) => {}
                    other => {
                        return Err(Error::at(
                            other.span(),
                            "typed event payload must bind a plain name",
                        ));
                    }
                }
            }
            Ok(vec![TypedPattern {
                label: Some(label.to_owned()),
                bindings,
                wild: false,
                unknown: false,
                unknown_binding: None,
            }])
        }
        other => Err(Error::at(
            other.span(),
            "typed event match only supports enum variants and wildcards",
        )),
    }
}

impl<'a> Emitter<'a> {
    fn typed_event_match(
        &mut self,
        item: &syn::ExprMatch,
        method: &str,
        tail: bool,
    ) -> Result<(), Error> {
        let patterns = item
            .arms
            .iter()
            .map(|arm| {
                let (pattern, guard) = split_guard(&arm.pat);
                if guard.is_some() {
                    return Err(Error::at(
                        arm.pat.span(),
                        "guards are not supported in typed event matches",
                    ));
                }
                Ok((arm, typed_patterns(pattern)?))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        if self.bound_event.is_none() {
            let unknown = patterns
                .iter()
                .flat_map(|(_, cases)| cases)
                .any(|case| case.unknown);
            for (_, cases) in &patterns {
                for case in cases {
                    if let Some(label) = &case.label {
                        self.events.insert(label.clone());
                    }
                }
            }
            if unknown {
                for label in events::known_labels(method) {
                    self.events.insert((*label).to_owned());
                }
            }
            return Ok(());
        }
        let bound = self.bound_event.clone().unwrap_or_default();
        for (arm, cases) in patterns {
            for case in cases {
                let unknown = case.unknown
                    && !events::known_labels(method).contains(&bound.as_str());
                if case.label.as_deref() == Some(bound.as_str())
                    || (case.wild && case.label.is_none())
                    || unknown
                {
                    return self.inline_typed_arm(
                        arm,
                        case.label.as_deref(),
                        case.bindings,
                        case.unknown_binding.as_deref(),
                        &bound,
                        tail,
                    );
                }
            }
        }
        Err(Error::at(
            item.span(),
            format!("typed event match has no arm for `{bound}`"),
        ))
    }

    fn inline_typed_arm(
        &mut self,
        arm: &syn::Arm,
        label: Option<&str>,
        bindings: Vec<String>,
        unknown_binding: Option<&str>,
        event: &str,
        tail: bool,
    ) -> Result<(), Error> {
        if bindings.is_empty() && unknown_binding.is_none() {
            return self.inline_arm(&arm.body, tail);
        }
        self.push_scope();
        if let Some(name) = unknown_binding {
            let lua = self.bind_name(name);
            self.line(&format!("local {lua} = {}", quote(event)));
            self.push(name, Ty::STR);
            self.clear_place_alias(name);
        }
        let class = label.and_then(events::payload_struct);
        for name in bindings {
            self.uses_payload = true;
            self.payload_escapes = true;
            let lua = self.bind_name(&name);
            self.line(&format!("local {lua} = payload"));
            if matches!(class, Some("ActionPayload" | "HostCallbackPayload")) {
                self.line(&format!(
                    "{lua}.args = payload.args or {}",
                    empty_array()
                ));
            }
            if let Some(class) = class {
                self.classes.insert(lua.clone(), class.to_owned());
            }
            self.push(&name, Ty::VALUE);
            self.clear_place_alias(&name);
        }
        let result = self.inline_arm(&arm.body, tail);
        self.pop_scope();
        result
    }
}

impl<'a> Emitter<'a> {
    fn binding_name(&self, pattern: &syn::PatIdent) -> Result<String, Error> {
        let name = pattern.ident.to_string();
        Ok(name)
    }

    fn pattern_bound(&self, expr: &Expr) -> Option<(String, Ty)> {
        constant(expr).or_else(|| {
            if let Expr::Path(path) = expr {
                path.path
                    .get_ident()
                    .and_then(|ident| self.pattern_constant(&ident.to_string()))
            } else {
                None
            }
        })
    }

    pub(super) fn pattern_match(
        &self,
        value: &str,
        pattern: &Pat,
        error: Option<&str>,
    ) -> Result<(String, PatternBindings), Error> {
        match pattern {
            Pat::Wild(_) => Ok(("true".to_owned(), Vec::new())),
            Pat::Paren(paren) => self.pattern_match(value, &paren.pat, error),
            Pat::Lit(lit) => {
                let literal = Expr::Lit(lit.clone());
                let (text, _) = constant(&literal).ok_or_else(|| {
                    Error::at(lit.span(), "unsupported match literal")
                })?;
                Ok((format!("({value} == {text})"), Vec::new()))
            }
            Pat::Or(or) => {
                let mut conditions = Vec::new();
                let mut bindings = Vec::new();
                for case in &or.cases {
                    let (condition, case_bindings) =
                        self.pattern_match(value, case, error)?;
                    conditions.push(condition);
                    if bindings.is_empty() {
                        bindings = case_bindings;
                    }
                }
                Ok((format!("({})", conditions.join(" or ")), bindings))
            }
            Pat::Ident(pattern) => {
                let name = self.binding_name(pattern)?;
                if let Some((_, subpat)) = &pattern.subpat {
                    let (condition, mut bindings) =
                        self.pattern_match(value, subpat, error)?;
                    bindings.insert(0, (name.clone(), value.to_owned()));
                    return Ok((condition, bindings));
                }
                match name.as_str() {
                    "None" | "Null" => {
                        Ok((format!("({value} == nil)"), Vec::new()))
                    }
                    _ => {
                        Ok(("true".to_owned(), vec![(name, value.to_owned())]))
                    }
                }
            }
            Pat::Path(path) => {
                let name = path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                let segments = path
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                if segments.len() >= 2
                    && matches!(name.as_str(), "None" | "Some")
                    && let Some(variant) =
                        self.program.enum_variant(&self.module, &segments)
                {
                    return Ok((
                        format!("({value} == {})", quote(&variant)),
                        Vec::new(),
                    ));
                }
                match name.as_str() {
                    "None" | "Null" => {
                        Ok((format!("({value} == nil)"), Vec::new()))
                    }
                    "Some" => Ok((format!("({value} ~= nil)"), Vec::new())),
                    _ => {
                        if let Some(variant) =
                            self.program.enum_variant(&self.module, &segments)
                        {
                            return Ok((
                                format!("({value} == {})", quote(&variant)),
                                Vec::new(),
                            ));
                        }
                        Err(Error::at(
                            path.span(),
                            format!(
                                "match pattern `{name}` is not supported by the Luau compiler"
                            ),
                        ))
                    }
                }
            }
            Pat::TupleStruct(item)
                if error.is_some()
                    && item
                        .path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "Ok") =>
            {
                let error = error.unwrap_or_default();
                let mut conditions = vec![format!("({error} == nil)")];
                let mut bindings = Vec::new();
                for element in &item.elems {
                    self.nested_pattern(
                        value,
                        element,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            Pat::TupleStruct(item)
                if error.is_some()
                    && item
                        .path
                        .segments
                        .last()
                        .is_some_and(|segment| segment.ident == "Err") =>
            {
                let error = error.unwrap_or_default();
                let mut conditions = vec![format!("({error} ~= nil)")];
                let mut bindings = Vec::new();
                for element in &item.elems {
                    let text = format!("tostring({error})");
                    self.nested_pattern(
                        &text,
                        element,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            Pat::TupleStruct(item) => {
                let name = item
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                let mut conditions = Vec::new();
                let mut bindings = Vec::new();
                let mut tagged = false;
                let local_tuple =
                    matches!(name.as_str(), "None" | "Some" | "Ok" | "Err")
                        .then(|| {
                            let segments = item
                                .path
                                .segments
                                .iter()
                                .map(|segment| segment.ident.to_string())
                                .collect::<Vec<_>>();
                            self.program.tuple_variant(&self.module, &segments)
                        })
                        .flatten();
                if let Some((variant, _arity)) = &local_tuple {
                    tagged = true;
                    conditions.push(format!(
                        "(type({value}) == \"table\" and ({value})[1] == {})",
                        quote(variant)
                    ));
                }
                if local_tuple.is_none() {
                    match name.as_str() {
                        "Some" => conditions.push(format!("({value} ~= nil)")),
                        "Null" | "None" => {
                            conditions.push(format!("({value} == nil)"))
                        }
                        "Bool" | "String" | "Number" | "Object" | "Array" => {
                            let lua_type = match name.as_str() {
                                "Bool" => "boolean",
                                "String" => "string",
                                "Number" => "number",
                                _ => "table",
                            };
                            conditions.push(format!(
                                "(type({value}) == \"{lua_type}\")"
                            ));
                        }
                        "Ok" => conditions.push(format!("({value} ~= nil)")),
                        "Err" => conditions.push(format!("({value} == nil)")),
                        _ => {
                            let segments = item
                                .path
                                .segments
                                .iter()
                                .map(|segment| segment.ident.to_string())
                                .collect::<Vec<_>>();
                            if let Some(variant) = self
                                .program
                                .enum_variant(&self.module, &segments)
                            {
                                tagged = true;
                                conditions.push(format!(
                                "(type({value}) == \"table\" and ({value})[1] == {})",
                                quote(&variant)
                            ));
                            } else {
                                return Err(Error::at(
                                    item.span(),
                                    format!(
                                        "match pattern `{name}` is not supported by the Luau compiler"
                                    ),
                                ));
                            }
                        }
                    }
                }
                for (index, element) in item.elems.iter().enumerate() {
                    let text = if tagged {
                        format!("({value})[{}]", index + 2)
                    } else {
                        value.to_owned()
                    };
                    self.nested_pattern(
                        &text,
                        element,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            Pat::Slice(slice) => {
                let mut conditions = Vec::new();
                let mut bindings = Vec::new();
                let rest = slice
                    .elems
                    .iter()
                    .position(|element| matches!(element, Pat::Rest(_)));
                let fixed = slice.elems.len() - usize::from(rest.is_some());
                conditions.push(format!("(#({value}) >= {fixed})"));
                for (index, element) in slice.elems.iter().enumerate() {
                    if matches!(element, Pat::Rest(_)) {
                        continue;
                    }
                    let item = match rest {
                        Some(rest) if index > rest => {
                            let after = slice.elems.len() - rest - 1;
                            let offset = index - rest - 1;
                            format!(
                                "({value})[#({value}) - {after} + 1 + {offset}]"
                            )
                        }
                        _ => format!("({value})[{}]", index + 1),
                    };
                    if !pattern_is_none(element) {
                        conditions.push(format!("({item} ~= nil)"));
                    }
                    self.nested_pattern(
                        &item,
                        element,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            Pat::Tuple(tuple) => {
                let mut conditions = Vec::new();
                let mut bindings = Vec::new();
                for (index, element) in tuple.elems.iter().enumerate() {
                    let item = format!("({value})[{}]", index + 1);
                    self.nested_pattern(
                        &item,
                        element,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            Pat::Range(range) => {
                let mut conditions = Vec::new();
                if let Some(start) = range.start.as_deref()
                    && let Some((text, _)) = self.pattern_bound(start)
                {
                    conditions.push(format!("({value} >= {text})"));
                }
                if let Some(end) = range.end.as_deref()
                    && let Some((text, _)) = self.pattern_bound(end)
                {
                    let operator = if matches!(
                        range.limits,
                        syn::RangeLimits::Closed(_)
                    ) {
                        "<="
                    } else {
                        "<"
                    };
                    conditions.push(format!("({value} {operator} {text})"));
                }
                Ok((condition_text(&conditions), Vec::new()))
            }
            Pat::Struct(item) => {
                let mut conditions =
                    vec![format!("(type({value}) == \"table\")")];
                let mut bindings = Vec::new();
                for field in &item.fields {
                    let Member::Named(name) = &field.member else {
                        continue;
                    };
                    let member = pattern_field(value, &name.to_string());
                    self.nested_pattern(
                        &member,
                        &field.pat,
                        &mut conditions,
                        &mut bindings,
                    )?;
                }
                Ok((condition_text(&conditions), bindings))
            }
            _ => Err(Error::at(
                pattern.span(),
                "match pattern is not supported by the Luau compiler",
            )),
        }
    }

    /// The static type a pattern binds, so `Value::String(text)` reads as a
    /// string and `Some(items)` keeps the scrutee's array shape.
    pub(super) fn binding_ty(
        &self,
        pattern: &Pat,
        name: &str,
        outer: Ty,
    ) -> Ty {
        match pattern {
            Pat::Ident(item) => {
                if item.ident == name {
                    Ty {
                        optional: false,
                        result: false,
                        ..outer
                    }
                } else {
                    Ty::VALUE
                }
            }
            Pat::Or(or) => or
                .cases
                .iter()
                .map(|case| self.binding_ty(case, name, outer))
                .find(|ty| *ty != Ty::VALUE)
                .unwrap_or(Ty::VALUE),
            Pat::Path(path) => {
                let last = path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                if last == "Null" { Ty::NULL } else { Ty::VALUE }
            }
            Pat::Paren(paren) => self.binding_ty(&paren.pat, name, outer),
            Pat::Reference(reference) => {
                self.binding_ty(&reference.pat, name, outer)
            }
            Pat::TupleStruct(item) => {
                let kind = item
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                let inner = match kind.as_str() {
                    "Some" | "Ok" | "Err" => {
                        // A matched Some/Ok/Err holds a present value; the
                        // Option's own nullness describes None, not the inner
                        // value. A nested `Null` pattern reintroduces null.
                        let mut present = outer;
                        if present.optional || present.absent {
                            present.null = false;
                            present.absent = false;
                            present.optional = false;
                        }
                        present
                    }
                    "String" => Ty::STR,
                    "Bool" => Ty::BOOL,
                    // An integral double is an integer in Luau, so number
                    // formatting goes through the JSON encoder instead.
                    "Number" => Ty::VALUE,
                    "Null" => Ty::NULL,
                    "Object" => Ty::TABLE,
                    "Array" => Ty::LIST,
                    _ => Ty::VALUE,
                };
                item.elems
                    .iter()
                    .map(|element| self.binding_ty(element, name, inner))
                    .find(|ty| ty.null || *ty != Ty::VALUE)
                    .unwrap_or(Ty::VALUE)
            }
            Pat::Tuple(tuple) => tuple
                .elems
                .iter()
                .map(|element| {
                    let inner = Ty {
                        optional: false,
                        result: false,
                        ..outer
                    };
                    self.binding_ty(element, name, inner)
                })
                .find(|ty| *ty != Ty::VALUE)
                .unwrap_or(Ty::VALUE),
            _ => Ty::VALUE,
        }
    }

    /// The Luau literal for a constant used as a match pattern.
    pub(super) fn pattern_constant(&self, name: &str) -> Option<(String, Ty)> {
        if name.chars().any(char::is_lowercase) {
            return None;
        }
        if let Some(value) = self.constant(name) {
            return Some(value);
        }
        let value = self.program.imported_constant(&self.module, name)?;
        constant(value)
    }

    pub(super) fn nested_pattern(
        &self,
        value: &str,
        pattern: &Pat,
        conditions: &mut Vec<String>,
        bindings: &mut PatternBindings,
    ) -> Result<(), Error> {
        match pattern {
            Pat::Ident(pattern) => {
                let name = self.binding_name(pattern)?;
                match name.as_str() {
                    "None" | "Null" => {
                        conditions.push(format!("({value} == nil)"));
                        return Ok(());
                    }
                    "Some" => {
                        conditions.push(format!("({value} ~= nil)"));
                        return Ok(());
                    }
                    _ => {}
                }
                if let Some((_, subpat)) = &pattern.subpat
                    && self.pattern_constant(&name).is_none()
                {
                    bindings.push((name.clone(), value.to_owned()));
                    self.nested_pattern(value, subpat, conditions, bindings)?;
                    return Ok(());
                }
                match self.pattern_constant(&name) {
                    Some((text, _)) => {
                        conditions.push(format!("({value} == {text})"));
                    }
                    None => bindings.push((name, value.to_owned())),
                }
            }
            Pat::Wild(_) => {}
            Pat::Or(or) => {
                let mut alternatives = Vec::new();
                let mut open = false;
                for case in &or.cases {
                    let mut case_conditions = Vec::new();
                    let mut case_bindings = Vec::new();
                    self.nested_pattern(
                        value,
                        case,
                        &mut case_conditions,
                        &mut case_bindings,
                    )?;
                    if case_conditions.is_empty() {
                        open = true;
                        continue;
                    }
                    alternatives
                        .push(format!("({})", case_conditions.join(" and ")));
                }
                if !open {
                    conditions.push(format!("({})", alternatives.join(" or ")));
                }
            }
            Pat::Paren(paren) => {
                self.nested_pattern(value, &paren.pat, conditions, bindings)?;
            }
            Pat::Reference(reference) => {
                self.nested_pattern(
                    value,
                    &reference.pat,
                    conditions,
                    bindings,
                )?;
            }
            Pat::Lit(lit) => {
                let literal = Expr::Lit(lit.clone());
                let (text, _) = constant(&literal).ok_or_else(|| {
                    Error::at(lit.span(), "unsupported match literal")
                })?;
                conditions.push(format!("({value} == {text})"));
            }
            Pat::Path(path) => {
                let name = path
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                let segments = path
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                let local_variant = segments.len() >= 2
                    && matches!(name.as_str(), "None" | "Some");
                if local_variant
                    && let Some(variant) =
                        self.program.enum_variant(&self.module, &segments)
                {
                    conditions
                        .push(format!("({value} == {})", quote(&variant)));
                } else {
                    match name.as_str() {
                        "None" | "Null" => {
                            conditions.push(format!("({value} == nil)"))
                        }
                        "Some" => conditions.push(format!("({value} ~= nil)")),
                        _ => {
                            if let Some(variant) = self
                                .program
                                .enum_variant(&self.module, &segments)
                            {
                                conditions.push(format!(
                                    "({value} == {})",
                                    quote(&variant)
                                ));
                            } else {
                                return Err(Error::at(
                                    path.span(),
                                    format!(
                                        "match pattern `{name}` is not supported by the Luau compiler"
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
            Pat::TupleStruct(item) => {
                let name = item
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())
                    .unwrap_or_default();
                let mut tagged = false;
                let local_tuple =
                    matches!(name.as_str(), "None" | "Some" | "Ok" | "Err")
                        .then(|| {
                            let segments = item
                                .path
                                .segments
                                .iter()
                                .map(|segment| segment.ident.to_string())
                                .collect::<Vec<_>>();
                            self.program.tuple_variant(&self.module, &segments)
                        })
                        .flatten();
                if let Some((variant, _arity)) = &local_tuple {
                    tagged = true;
                    conditions.push(format!(
                        "(type({value}) == \"table\" and ({value})[1] == {})",
                        quote(variant)
                    ));
                }
                if local_tuple.is_none() {
                    match name.as_str() {
                        "Some" => conditions.push(format!("({value} ~= nil)")),
                        "None" | "Null" => {
                            conditions.push(format!("({value} == nil)"))
                        }
                        "Bool" | "String" | "Number" | "Object" | "Array" => {
                            let lua_type = match name.as_str() {
                                "Bool" => "boolean",
                                "String" => "string",
                                "Number" => "number",
                                _ => "table",
                            };
                            conditions.push(format!(
                                "(type({value}) == \"{lua_type}\")"
                            ));
                        }
                        "Ok" => conditions.push(format!("({value} ~= nil)")),
                        "Err" => conditions.push(format!("({value} == nil)")),
                        _ => {
                            let segments = item
                                .path
                                .segments
                                .iter()
                                .map(|segment| segment.ident.to_string())
                                .collect::<Vec<_>>();
                            if let Some(variant) = self
                                .program
                                .enum_variant(&self.module, &segments)
                            {
                                tagged = true;
                                conditions.push(format!(
                                "(type({value}) == \"table\" and ({value})[1] == {})",
                                quote(&variant)
                            ));
                            } else {
                                return Err(Error::at(
                                    item.span(),
                                    format!(
                                        "match pattern `{name}` is not supported by the Luau compiler"
                                    ),
                                ));
                            }
                        }
                    }
                }
                for (index, element) in item.elems.iter().enumerate() {
                    let text = if tagged {
                        format!("({value})[{}]", index + 2)
                    } else {
                        value.to_owned()
                    };
                    self.nested_pattern(&text, element, conditions, bindings)?;
                }
            }
            Pat::Tuple(tuple) => {
                for (index, element) in tuple.elems.iter().enumerate() {
                    let item = format!("({value})[{}]", index + 1);
                    if !pattern_is_none(element) {
                        conditions.push(format!("({item} ~= nil)"));
                    }
                    self.nested_pattern(&item, element, conditions, bindings)?;
                }
            }
            Pat::Slice(slice) => {
                let rest = slice
                    .elems
                    .iter()
                    .position(|element| matches!(element, Pat::Rest(_)));
                let fixed = slice.elems.len() - usize::from(rest.is_some());
                conditions.push(format!("(#({value}) >= {fixed})"));
                for (index, element) in slice.elems.iter().enumerate() {
                    if matches!(element, Pat::Rest(_)) {
                        continue;
                    }
                    let item = match rest {
                        Some(rest) if index > rest => {
                            let after = slice.elems.len() - rest - 1;
                            let offset = index - rest - 1;
                            format!(
                                "({value})[#({value}) - {after} + 1 + {offset}]"
                            )
                        }
                        _ => format!("({value})[{}]", index + 1),
                    };
                    if !pattern_is_none(element) {
                        conditions.push(format!("({item} ~= nil)"));
                    }
                    self.nested_pattern(&item, element, conditions, bindings)?;
                }
            }
            Pat::Struct(item) => {
                conditions.push(format!("(type({value}) == \"table\")"));
                for field in &item.fields {
                    let Member::Named(name) = &field.member else {
                        continue;
                    };
                    let member = pattern_field(value, &name.to_string());
                    self.nested_pattern(
                        &member, &field.pat, conditions, bindings,
                    )?;
                }
            }
            Pat::Range(range) => {
                if let Some(start) = range.start.as_deref()
                    && let Some((text, _)) = self.pattern_bound(start)
                {
                    conditions.push(format!("({value} >= {text})"));
                }
                if let Some(end) = range.end.as_deref()
                    && let Some((text, _)) = self.pattern_bound(end)
                {
                    let operator = if matches!(
                        range.limits,
                        syn::RangeLimits::Closed(_)
                    ) {
                        "<="
                    } else {
                        "<"
                    };
                    conditions.push(format!("({value} {operator} {text})"));
                }
            }
            Pat::Type(typed) => {
                self.nested_pattern(value, &typed.pat, conditions, bindings)?;
            }
            Pat::Rest(_) => {}
            _ => {
                return Err(Error::at(
                    pattern.span(),
                    "nested match patterns are not supported by the Luau compiler",
                ));
            }
        }
        Ok(())
    }

    fn loop_producer(
        &mut self,
        iterable: &Expr,
    ) -> Result<Option<LoopProducer>, Error> {
        let Expr::MethodCall(call) = strip_reference(iterable) else {
            return Ok(None);
        };
        let method = call.method.to_string();
        match method.as_str() {
            "as_bytes" | "into_bytes" | "bytes" | "chars" => {
                let (receiver_text, receiver_ty) = self.expr(&call.receiver)?;
                if matches!(method.as_str(), "as_bytes" | "into_bytes")
                    && !receiver_ty.is_string()
                {
                    return Err(Error::at(
                        call.method.span(),
                        format!(
                            "`{method}()` in a loop needs a proven string receiver"
                        ),
                    ));
                }
                let (text, elem) = if method == "chars" {
                    (
                        super::methods::string::char_table(&receiver_text),
                        Ty::STR,
                    )
                } else {
                    (
                        super::methods::string::byte_table(&receiver_text),
                        Ty::INT,
                    )
                };
                Ok(Some((text, Ty::LIST, elem)))
            }
            "iter" | "into_iter" => self.loop_producer(&call.receiver),
            _ => Ok(None),
        }
    }
    fn for_stmt(&mut self, item: &syn::ExprForLoop) -> Result<(), Error> {
        if self.present_marked {
            for place in
                loop_mutation_places_block(&item.body, self.seeded_aliases())
            {
                self.clear_present_place(&place);
            }
        }
        let mut bindings: Vec<Option<String>> = Vec::new();
        match &*item.pat {
            Pat::Ident(pattern) => {
                bindings.push(Some(self.binding_name(pattern)?))
            }
            Pat::Tuple(tuple) => {
                for element in &tuple.elems {
                    match element {
                        Pat::Ident(pattern) => {
                            bindings.push(Some(self.binding_name(pattern)?))
                        }
                        Pat::Wild(_) => bindings.push(None),
                        other => {
                            return Err(Error::at(
                                other.span(),
                                "tuple loop bindings must be plain identifiers",
                            ));
                        }
                    }
                }
            }
            other => {
                return Err(Error::at(
                    other.span(),
                    "only plain and tuple loop variables are supported",
                ));
            }
        }
        let mut iterable = strip_reference(&item.expr);
        let enumerate = if let Expr::MethodCall(call) = iterable
            && call.method == "enumerate"
        {
            iterable = strip_reference(&call.receiver);
            true
        } else {
            false
        };
        if let Expr::Range(range) = iterable
            && (bindings.len() == 1 || (enumerate && bindings.len() == 2))
        {
            let start = match range.start.as_deref() {
                Some(start) => self.expr(start)?.0,
                None => "0".to_owned(),
            };
            let inclusive = matches!(range.limits, syn::RangeLimits::Closed(_));
            let Some(end) = range.end.as_deref() else {
                return Err(Error::at(
                    range.span(),
                    "open-ended ranges are not supported",
                ));
            };
            let end = self.expr(end)?.0;
            let end = if inclusive {
                end
            } else {
                format!("({end}) - 1")
            };
            let first_name = bindings.first().cloned().flatten();
            let lua_name = match &first_name {
                Some(name) => {
                    self.push(name, Ty::INT);
                    self.clear_place_alias(name);
                    self.bind_name(name)
                }
                None => self.temp(),
            };
            self.line(&format!("for {lua_name} = {start}, {end} do"));
            self.indent = self.indent.saturating_add(1);
            if enumerate && bindings.len() == 2 {
                if let Some(second) = bindings[1].as_deref() {
                    self.push(second, Ty::INT);
                    self.clear_place_alias(second);
                    let second_lua = self.bind_name(second);
                    self.line(&format!("local {second_lua} = {lua_name}"));
                }
            }
            self.statement_block(&item.body)?;
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            return Ok(());
        }
        if enumerate && bindings.len() != 2 {
            return Err(Error::at(
                item.pat.span(),
                "`enumerate()` needs a two-element tuple binding",
            ));
        }
        let is_iterator = false;
        let mut producer_elem: Option<Ty> = None;
        let (text, ty) = match self.loop_producer(iterable)? {
            Some((text, ty, elem)) => {
                producer_elem = Some(elem);
                (text, ty)
            }
            None => self.expr(iterable)?,
        };
        let lua_bindings = bindings
            .iter()
            .map(|binding| match binding.as_deref() {
                Some(name) => self.bind_name(name),
                None => "_".to_owned(),
            })
            .collect::<Vec<_>>();
        if is_iterator {
            let values = self.temp();
            self.line(&format!(
                "local {values} = (function() local __cursor = ({text}); local __meta = getmetatable(__cursor); local __out = {{}}; while true do local __position = (__meta and __meta.{CURSOR_MARKER} or (__cursor.__next or 0)) + 1; local __value = __cursor[__position]; if __value == nil then break end; __out[#__out + 1] = __value; if __meta and __meta.{CURSOR_MARKER} ~= nil then __meta.{CURSOR_MARKER} = __position end end; return __out end)()"
            ));
            let source = self.temp();
            self.line(&format!("local {source} = {values}"));
            let name = bindings[0].clone().unwrap_or_default();
            self.push(&name, Ty::STR);
            self.clear_place_alias(&name);
            self.line(&format!("for _, {name} in ipairs({source}) do"));
            self.indent = self.indent.saturating_add(1);
            self.statement_block(&item.body)?;
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            return Ok(());
        }
        if ty.base != Base::List
            && ty.base != Base::Value
            && ty.base != Base::Table
        {
            return Err(Error::at(
                item.expr.span(),
                "only ranges, list and map values can be looped over",
            ));
        }
        let source = self.temp();
        self.line(&format!("local {source} = {text}"));
        if ty.base == Base::Table {
            if enumerate {
                return Err(Error::at(
                    item.pat.span(),
                    "`enumerate()` needs a list, not a map",
                ));
            }
            let sorted = matches!(
                iterable,
                Expr::MethodCall(call)
                    if matches!(
                        call.method.to_string().as_str(),
                        "iter" | "into_iter"
                    )
            );
            let names = lua_bindings.clone();
            let keys = self.temp();
            let position = self.temp();
            self.line(&format!("local {keys} = {{}}"));
            self.line(&format!(
                "for __key in pairs({source}) do {keys}[#({keys}) + 1] = __key end"
            ));
            self.line(&format!(
                "table.sort({keys}, function(a, b) return tostring(a) < tostring(b) end)"
            ));
            self.line(&format!("for {position} = 1, #{keys} do"));
            self.indent = self.indent.saturating_add(1);
            match names.as_slice() {
                [name] => {
                    if let Some(raw) = bindings.iter().flatten().next() {
                        self.push(
                            raw,
                            if sorted { Ty::VALUE } else { Ty::STR },
                        );
                        self.clear_place_alias(raw);
                    }
                    if sorted {
                        self.line(&format!(
                            "local {name} = {source}[{keys}[{position}]]"
                        ));
                    } else {
                        self.line(&format!(
                            "local {name} = {keys}[{position}]"
                        ));
                    }
                }
                [first, second] => {
                    for (position, raw) in bindings.iter().flatten().enumerate()
                    {
                        self.push(raw, self.key_ty(position));
                        self.clear_place_alias(raw);
                    }
                    self.line(&format!("local {first} = {keys}[{position}]"));
                    self.line(&format!("local {second} = {source}[{first}]"));
                }
                _ => {
                    return Err(Error::at(
                        item.pat.span(),
                        "map loops take one or two bindings",
                    ));
                }
            }
            self.statement_block(&item.body)?;
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            return Ok(());
        }
        if bindings.len() > 1 && ty.base == Base::Value && !enumerate {
            if bindings.len() != 2 {
                return Err(Error::at(
                    item.pat.span(),
                    "tuple loop bindings over a JSON object need two names",
                ));
            }
            self.line(&format!(
                "if type({source}) == \"table\" and type({source}[1]) == \"table\" then"
            ));
            self.indent = self.indent.saturating_add(1);
            let index = self.temp();
            self.line(&format!("local {index} = {source}.__next or 1"));
            self.line(&format!("for {index} = {index}, #{source} do"));
            self.indent = self.indent.saturating_add(1);
            for (position, name) in bindings.iter().enumerate() {
                let Some(name) = name else { continue };
                self.push(name, Ty::VALUE);
                self.clear_place_alias(name);
                self.line(&format!(
                    "local {} = {source}[{index}][{}]",
                    lua_bindings[position],
                    position + 1
                ));
            }
            self.line(&format!(
                "if {source}.__next ~= nil then {source}.__next = {index} + 1 end"
            ));
            self.statement_block(&item.body)?;
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            self.indent = self.indent.saturating_sub(1);
            self.line("else");
            self.indent = self.indent.saturating_add(1);
            let first = lua_bindings[0].clone();
            let second = lua_bindings[1].clone();
            for (position, name) in bindings.iter().flatten().enumerate() {
                self.push(name, self.key_ty(position));
                self.clear_place_alias(name);
            }
            self.line(&format!(
                "for {first}, {second} in pairs(type({source}) == \"table\" and {source} or {{}}) do"
            ));
            self.indent = self.indent.saturating_add(1);
            self.statement_block(&item.body)?;
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            self.indent = self.indent.saturating_sub(1);
            self.line("end");
            return Ok(());
        }
        let index = self.temp();
        self.line(&format!("local {index} = {source}.__next or 1"));
        self.line(&format!("for {index} = {index}, #{source} do"));
        self.indent = self.indent.saturating_add(1);
        for (position, name) in bindings.iter().enumerate() {
            let Some(name) = name else {
                continue;
            };
            // A tuple binding unpacks one element of a list of tuples. Under
            // `enumerate` the second binding is the element itself.
            let unpack = !enumerate && matches!(&*item.pat, Pat::Tuple(_));
            let value = if enumerate && position == 0 {
                format!("({index} - 1)")
            } else if unpack {
                format!("{source}[{index}][{}]", position + 1)
            } else {
                format!("{source}[{index}]")
            };
            let binding_ty = if enumerate && position == 0 {
                Ty::INT
            } else {
                producer_elem.unwrap_or(Ty::VALUE)
            };
            self.push(name, binding_ty);
            self.clear_place_alias(name);
            self.line(&format!("local {} = {value}", lua_bindings[position]));
        }
        self.line(&format!(
            "if {source}.__next ~= nil then {source}.__next = {index} + 1 end"
        ));
        self.statement_block(&item.body)?;
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        Ok(())
    }

    pub(super) fn tuple_shapes(
        &mut self,
        items: &[Expr],
    ) -> Result<Vec<TupleShape>, Error> {
        let mut shapes = Vec::new();
        for item in items {
            let (_, ty) = self.expr(item)?;
            let shape = if let Expr::Tuple(inner) = strip_reference(item) {
                TupleShape::Tuple(self.tuple_shapes(
                    &inner.elems.iter().cloned().collect::<Vec<_>>(),
                )?)
            } else {
                TupleShape::Leaf(ty)
            };
            shapes.push(shape);
        }
        Ok(shapes)
    }

    /// A map loop's first binding is the key, a string in every JSON object.
    fn key_ty(&self, position: usize) -> Ty {
        if position == 0 { Ty::STR } else { Ty::VALUE }
    }

    fn target_has_index(expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Index(_) => true,
            Expr::Field(field) => Self::target_has_index(&field.base),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Self::target_has_index(&unary.expr)
            }
            _ => false,
        }
    }

    pub(super) fn assign(
        &mut self,
        left: &Expr,
        right: &Expr,
        op: &str,
    ) -> Result<(), Error> {
        self.emitted = true;
        if op == "="
            && let Expr::Tuple(tuple) = strip_reference(left)
        {
            let (text, _) = self.expr(right)?;
            let source = self.temp();
            self.uses_deep_clone = true;
            self.line(&format!("local {source} = {text}"));
            let mut values = Vec::new();
            for index in 0..tuple.elems.len() {
                let value = self.temp();
                self.line(&format!(
                    "local {value} = deep_clone({source}[{}])",
                    index + 1
                ));
                values.push(value);
            }
            for (index, element) in tuple.elems.iter().enumerate() {
                let mut local = false;
                let target =
                    self.assign_target(strip_reference(element), &mut local)?;
                self.line(&format!("{target} = {}", values[index]));
                if local
                    && let Some(name) = path_ident(strip_reference(element))
                {
                    self.push(&name, Ty::VALUE);
                }
            }
            for element in &tuple.elems {
                self.clear_present_target(element);
            }
            return Ok(());
        }
        let mut is_local = false;
        // Rust evaluates the right side before the place components of a
        // plain assignment, so lower it first and let index expressions in
        // the target observe its effects. Compound assignment keeps the
        // place first.
        let (target, rhs) = if op == "=" {
            let (mut text, ty) = match strip_reference(right) {
                Expr::Match(item)
                    if self.statementisable_match(item, false) =>
                {
                    self.statement_match(item)?
                }
                _ => self.expr(right)?,
            };
            // The target components run next and may mutate what the
            // right side read, so a place target needs the value staged.
            let rereads = match strip_reference(right) {
                Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => true,
                Expr::Unary(unary) => matches!(unary.op, UnOp::Deref(_)),
                _ => text.contains('('),
            };
            if !text.is_empty()
                && ty.base != Base::Void
                && rereads
                && Self::target_has_index(left)
            {
                let staged = self.temp();
                self.line(&format!("local {staged} = {text}"));
                if let Some(shape) = self.tuple_expr_shapes.get(&text).cloned()
                {
                    self.tuple_expr_shapes.insert(staged.clone(), shape);
                }
                if let Some(types) = self.tuple_types.get(&text).cloned() {
                    self.tuple_types.insert(staged.clone(), types);
                }
                if let Some(origin) = self.tuple_expr_text.get(&text).cloned() {
                    self.tuple_expr_text.insert(staged.clone(), origin);
                }
                text = staged;
            }
            let target =
                self.assign_target(strip_reference(left), &mut is_local)?;
            (target, (text, ty))
        } else {
            let target =
                self.assign_target(strip_reference(left), &mut is_local)?;
            (target, self.expr(right)?)
        };
        let (text, ty) = rhs;
        if text.is_empty() || ty.base == Base::Void {
            if !text.is_empty() {
                self.line(&text);
            }
            return Ok(());
        }
        if matches!(strip_reference(left), Expr::Index(_)) {
            reject_null(
                &text,
                ty,
                right.span(),
                "an index assignment",
                self.strict(),
                self.proven_present(right),
            )?;
        }
        let call_shape = if matches!(strip_reference(right), Expr::Call(_)) {
            self.last_tuple_shape
                .take()
                .or_else(|| self.tuple_expr_shapes.get(&text).cloned())
        } else {
            None
        };
        self.clear_present_target(left);
        self.line(&format!("{target} {op} {text}"));
        if is_local
            && op == "="
            && let Some(name) = path_ident(strip_reference(left))
        {
            let owned = self
                .callback_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            let id = match self.typed_callback_id(right) {
                Some(_) if owned => {
                    Some(super::ops::UNRESOLVED_CALLBACK_ID.to_owned())
                }
                other => other,
            };
            self.set_callback_id(&name, id);
            let owned_action = self
                .action_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            // An assignment to a known binding keeps it unresolved even when
            // this branch has no id, so a later branch cannot establish one.
            let action_id = if owned_action {
                Some(super::ops::UNRESOLVED_ACTION_ID.to_owned())
            } else {
                self.typed_action_id(right)
            };
            self.set_action_id(&name, action_id);
        }
        if is_local && let Some(name) = path_ident(strip_reference(left)) {
            self.tuple_types.remove(&name);
            self.tuple_expr_text.remove(&name);
            let prefix = format!("{name}.");
            let stale = self
                .tuple_expr_shapes
                .keys()
                .filter(|key| {
                    key.starts_with(&prefix) || *key == &name || *key == &text
                })
                .cloned()
                .collect::<Vec<_>>();
            for key in stale {
                self.tuple_expr_shapes.remove(&key);
            }
            if let Expr::Tuple(items) = strip_reference(right) {
                let shapes = self.tuple_shapes(
                    &items.elems.iter().cloned().collect::<Vec<_>>(),
                )?;
                self.tuple_types.insert(name.clone(), shapes.clone());
                self.tuple_expr_shapes.insert(name.clone(), shapes);
            } else if let Expr::Struct(item) = strip_reference(right)
                && let Some(class) =
                    item.path.segments.last().map(|s| s.ident.to_string())
            {
                let prefix = format!("{class}.");
                let inherited = self
                    .tuple_expr_shapes
                    .iter()
                    .filter_map(|(key, shapes)| {
                        key.strip_prefix(&prefix)
                            .map(|field| (field.to_owned(), shapes.clone()))
                    })
                    .collect::<Vec<_>>();
                for (field, shapes) in inherited {
                    self.tuple_expr_shapes
                        .insert(format!("{name}.{field}"), shapes);
                }
                for field in &item.fields {
                    if let syn::Member::Named(member) = &field.member
                        && let Expr::Tuple(items) = strip_reference(&field.expr)
                    {
                        let shapes = self.tuple_shapes(
                            &items.elems.iter().cloned().collect::<Vec<_>>(),
                        )?;
                        self.tuple_expr_shapes
                            .insert(format!("{name}.{member}"), shapes);
                    }
                }
            } else if let Some(source) = path_ident(strip_reference(right)) {
                if let Some(shapes) = self.tuple_types.get(&source).cloned() {
                    self.tuple_types.insert(name.clone(), shapes.clone());
                    self.tuple_expr_shapes.insert(name.clone(), shapes);
                }
                let prefix = format!("{source}.");
                let fields = self
                    .tuple_expr_shapes
                    .iter()
                    .filter_map(|(key, shapes)| {
                        key.strip_prefix(&prefix)
                            .map(|field| (field.to_owned(), shapes.clone()))
                    })
                    .collect::<Vec<_>>();
                for (field, shapes) in fields {
                    self.tuple_expr_shapes
                        .insert(format!("{name}.{field}"), shapes);
                }
            } else if let Some(shapes) = call_shape {
                self.tuple_types.insert(name.clone(), shapes.clone());
                self.tuple_expr_shapes.insert(name.clone(), shapes);
            } else if let Some(shapes) =
                self.tuple_expr_shapes.get(&text).cloned()
            {
                self.tuple_types.insert(name.clone(), shapes.clone());
                self.tuple_expr_shapes.insert(name.clone(), shapes);
            }
            self.push(&name, ty);
        }
        Ok(())
    }

    /// The storage behind a guard chain such as `MUTEX.lock().unwrap()`, so
    /// `*guard = value` and `guard.field = value` write the static instead of
    /// the guard copy. Only a static is proven storage, and only the writable wrappers
    /// whose Luau mapping returns it are stripped.
    /// A lock static is storage a guard can alias, and only a std lock is
    /// proven. A crate type that happens to be named `Mutex` is not.
    pub(super) fn guard_storage(&self, ty: &Type, module: &str) -> bool {
        match static_kind(ty) {
            StaticKind::Mutex | StaticKind::RwLock => {
                self.lock_type(ty, module)
            }
            // A lazy or once static stores its inner value, so accept it only
            // when that value is a lock and the wrapper itself is proven.
            StaticKind::Lazy | StaticKind::OnceLock => {
                if !self.lock_type(ty, module) {
                    return false;
                }
                let Type::Path(path) = ty else {
                    return false;
                };
                let Some(segment) = path.path.segments.last() else {
                    return false;
                };
                let syn::PathArguments::AngleBracketed(arguments) =
                    &segment.arguments
                else {
                    return false;
                };
                arguments.args.iter().any(|argument| match argument {
                    syn::GenericArgument::Type(inner) => {
                        self.guard_storage(inner, module)
                    }
                    _ => false,
                })
            }
            _ => false,
        }
    }

    fn lock_type(&self, ty: &Type, module: &str) -> bool {
        let Type::Path(path) = ty else {
            return false;
        };
        let Some(last) = path.path.segments.last() else {
            return false;
        };
        let name = last.ident.to_string();
        match path
            .path
            .segments
            .first()
            .map(|segment| segment.ident.to_string())
            .as_deref()
        {
            Some("std") | Some("core") | Some("alloc") => true,
            _ => {
                path.path.segments.len() == 1
                    && !self.program.has_type(module, &name)
                    && self.program.imports_std_type(module, &name)
            }
        }
    }

    pub(super) fn place_alias(&self, name: &str) -> Option<DerefPlace> {
        for scope in self.deref_places.iter().rev() {
            if let Some(place) = scope.get(name) {
                return place.clone();
            }
        }
        None
    }

    pub(super) fn clear_place_alias(&mut self, name: &str) {
        if let Some(scope) = self.deref_places.last_mut() {
            scope.insert(name.to_owned(), None);
        }
    }

    fn clear_place_alias_everywhere(&mut self, name: &str) {
        for scope in &mut self.deref_places {
            scope.insert(name.to_owned(), None);
        }
    }

    fn set_place_alias(&mut self, name: &str, place: DerefPlace) {
        if let Some(scope) = self.deref_places.last_mut() {
            scope.insert(name.to_owned(), Some(place));
        }
    }

    fn is_stable_mut_place(&self, expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Path(_) => true,
            Expr::Field(field) => self.is_stable_mut_place(&field.base),
            Expr::Index(index) => {
                matches!(strip_reference(&index.index), Expr::Lit(_))
                    && self.is_stable_mut_place(&index.expr)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                path_ident(strip_reference(&unary.expr))
                    .is_some_and(|name| self.place_alias(&name).is_some())
            }
            _ => false,
        }
    }
    fn record_place_alias(&mut self, name: &str, init: &Expr, text: &str) {
        self.clear_place_alias(name);
        if let Some(place) = place_key(init) {
            let place = self.alias_resolved(&place).unwrap_or(place);
            if let Some(scope) = self.present_aliases.last_mut() {
                scope.insert(name.to_owned(), place);
            }
        }
        let mut peeled = init;
        loop {
            match peeled {
                Expr::Paren(paren) => peeled = &paren.expr,
                Expr::Group(group) => peeled = &group.expr,
                _ => break,
            }
        }
        if let Expr::Reference(reference) = peeled
            && reference.mutability.is_some()
        {
            let inner = strip_reference(&reference.expr);
            if self.is_stable_mut_place(inner) {
                let kind = self.place_root_static_kind(inner);
                let recorded = match strip_reference(inner) {
                    Expr::Unary(unary)
                        if matches!(unary.op, UnOp::Deref(_)) =>
                    {
                        path_ident(strip_reference(&unary.expr))
                            .and_then(|root| self.place_alias(&root))
                            .map(|place| place.text)
                            .unwrap_or_else(|| text.to_owned())
                    }
                    _ => text.to_owned(),
                };
                self.set_place_alias(
                    name,
                    DerefPlace {
                        text: recorded,
                        kind,
                    },
                );
            }
        }
        if matches!(strip_reference(init), Expr::Reference(_)) {
            return;
        }
        let Some(root) = self.guard_place_bound(init) else {
            return;
        };
        let Some((place_text, kind)) = self.guard_root_place(root) else {
            return;
        };
        self.set_place_alias(
            name,
            DerefPlace {
                text: place_text,
                kind: Some(kind),
            },
        );
    }

    fn guard_root_place(
        &mut self,
        root: &Expr,
    ) -> Option<(String, StaticKind)> {
        let Expr::Path(path) = root else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = self
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return Some((local.name.clone(), local.kind));
            }
            let (module, item) = self
                .program
                .resolve_static(&self.module, std::slice::from_ref(&name))?;
            let def = self
                .register_static(&module, &item.ident.to_string())
                .ok()?;
            return Some((def.name, def.kind));
        }
        let segments = path_segments(&path.path)?;
        let (module, item) =
            self.program.resolve_static(&self.module, &segments)?;
        let def = self
            .register_static(&module, &item.ident.to_string())
            .ok()?;
        Some((def.name, def.kind))
    }

    fn place_root_static_kind(&self, expr: &Expr) -> Option<StaticKind> {
        let mut current = strip_reference(expr);
        loop {
            match current {
                Expr::Field(field) => current = strip_reference(&field.base),
                Expr::Index(index) => current = strip_reference(&index.expr),
                Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                    current = strip_reference(&unary.expr);
                }
                _ => break,
            }
        }
        let Expr::Path(path) = current else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = self
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return Some(local.kind);
            }
            let (_, item) = self
                .program
                .resolve_static(&self.module, std::slice::from_ref(&name))?;
            return Some(static_kind(&item.ty));
        }
        let segments = path_segments(&path.path)?;
        let (_, item) = self.program.resolve_static(&self.module, &segments)?;
        Some(static_kind(&item.ty))
    }

    fn alias_target_text(
        &self,
        expr: &Expr,
        span: proc_macro2::Span,
    ) -> Result<Option<String>, Error> {
        let Some(name) = path_ident(expr) else {
            return Ok(None);
        };
        let Some(place) = self.place_alias(&name) else {
            return Ok(None);
        };
        if let Some(kind) = place.kind {
            Self::reject_lazy_static_write(kind, span)?;
        }
        Ok(Some(place.text))
    }

    fn invalidate_escaped_places(&mut self, stmt: &Stmt) {
        let mut keys = BTreeSet::new();
        for scope in &self.deref_places {
            keys.extend(scope.keys().cloned());
        }
        let names: Vec<String> = keys
            .into_iter()
            .filter(|key| self.place_alias(key).is_some())
            .collect();
        if names.is_empty() {
            return;
        }
        let mut visitor = EscapeVisit {
            names: names.iter().cloned().collect(),
            escaped: BTreeSet::new(),
            through: false,
        };
        visitor.visit_stmt(stmt);
        for name in visitor.escaped {
            self.clear_place_alias_everywhere(&name);
        }
    }
    fn assign_base(
        &mut self,
        base_expr: &Expr,
        is_local: &mut bool,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        if let Some(text) = self.alias_target_text(base_expr, span)? {
            return Ok(text);
        }
        if let Some(place) = self.guard_place(base_expr) {
            return self.assign_target(place, is_local);
        }
        if unproven_guard_chain(base_expr) {
            return Err(Error::at(
                span,
                "an assignment target must be a local, a field, an index, or a dereferenced static; a read guard or unproven guard chain cannot be written through",
            ));
        }
        match strip_reference(base_expr) {
            Expr::Path(_) | Expr::Field(_) | Expr::Index(_) => {
                self.assign_target(base_expr, is_local)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                self.assign_target(base_expr, is_local)
            }
            _ => {
                let (text, _) = self.expr(base_expr)?;
                if text.is_empty() {
                    return Err(Error::at(
                        base_expr.span(),
                        "an assignment target must be a local, a field, an index, or a dereferenced static; the base has no value to write through",
                    ));
                }
                let temp = self.temp();
                self.line(&format!("local {temp} = {text}"));
                Ok(temp)
            }
        }
    }
    fn guard_place<'e>(&mut self, expr: &'e Expr) -> Option<&'e Expr> {
        self.guard_place_inner(expr, false)
    }

    fn guard_place_bound<'e>(&mut self, expr: &'e Expr) -> Option<&'e Expr> {
        self.guard_place_inner(expr, true)
    }

    fn guard_place_inner<'e>(
        &mut self,
        expr: &'e Expr,
        bound: bool,
    ) -> Option<&'e Expr> {
        let mut current = strip_reference(expr);
        loop {
            match current {
                Expr::Try(item) if bound => {
                    current = strip_reference(&item.expr);
                }
                Expr::Try(_) => break,
                Expr::MethodCall(call) => {
                    match call.method.to_string().as_str() {
                        "unwrap" => {
                            current = strip_reference(&call.receiver);
                        }
                        "map_err" if bound => {
                            current = strip_reference(&call.receiver);
                        }
                        "map_err" => break,
                        "expect" => {
                            let argument = call.args.first()?;
                            if !matches!(
                                strip_reference(argument),
                                Expr::Lit(ExprLit {
                                    lit: Lit::Str(_),
                                    ..
                                })
                            ) {
                                return None;
                            }
                            current = strip_reference(&call.receiver);
                        }
                        "unwrap_or_else" => {
                            let argument = call.args.first()?;
                            if !poison_recovery(argument) {
                                return None;
                            }
                            current = strip_reference(&call.receiver);
                        }
                        _ => break,
                    }
                }
                _ => break,
            }
        }
        let mut locked = false;
        while let Expr::MethodCall(call) = current {
            match call.method.to_string().as_str() {
                "lock" | "write" | "borrow_mut" => {
                    locked = true;
                    current = strip_reference(&call.receiver);
                }
                _ => return None,
            }
        }
        if !locked {
            return None;
        }
        let Expr::Path(path) = current else {
            return None;
        };
        if let Some(ident) = path.path.get_ident() {
            let name = ident.to_string();
            if let Some(local) = self
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(&name))
            {
                return local.guard.then_some(current);
            }
            return self
                .program
                .resolve_static(&self.module, std::slice::from_ref(&name))
                .is_some_and(|(decl, item)| self.guard_storage(&item.ty, &decl))
                .then_some(current);
        }
        let segments = path_segments(&path.path)?;
        self.program
            .resolve_static(&self.module, &segments)
            .is_some_and(|(decl, item)| self.guard_storage(&item.ty, &decl))
            .then_some(current)
    }

    /// A lazy or once static emits `nil` for its slot, so writing that slot
    /// directly would skip its initializer on first access.
    fn reject_lazy_static_write(
        kind: StaticKind,
        span: proc_macro2::Span,
    ) -> Result<(), Error> {
        if matches!(kind, StaticKind::Lazy | StaticKind::OnceLock) {
            return Err(Error::at(
                span,
                "assignment target is a `LazyLock` or `OnceLock` static whose initializer is not proven to have run",
            ));
        }
        Ok(())
    }

    pub(super) fn assign_target(
        &mut self,
        expr: &Expr,
        is_local: &mut bool,
    ) -> Result<String, Error> {
        match expr {
            Expr::Path(path) => {
                if let Some(ident) = path.path.get_ident() {
                    let name = ident.to_string();
                    if let Some(local) = self
                        .local_statics
                        .iter()
                        .rev()
                        .find_map(|scope| scope.get(&name))
                    {
                        let kind = local.kind;
                        Self::reject_lazy_static_write(kind, expr.span())?;
                        let lua = local.name.clone();
                        *is_local = true;
                        return Ok(lua);
                    }
                    if self.lookup(&name).is_some()
                        || self.containers.contains_key(&name)
                    {
                        *is_local = true;
                        return Ok(self.local_name(&name));
                    }
                    let resolved = self
                        .program
                        .resolve_static(
                            &self.module,
                            std::slice::from_ref(&name),
                        )
                        .map(|(module, item)| (module, item.ident.to_string()));
                    if let Some((module, canonical)) = resolved {
                        let def = self.register_static(&module, &canonical)?;
                        Self::reject_lazy_static_write(def.kind, expr.span())?;
                        return Ok(def.name);
                    }
                    return Err(Error::at(
                        expr.span(),
                        format!("assignment to undeclared local `{name}`"),
                    ));
                }
                let resolved = path_segments(&path.path).and_then(|segments| {
                    self.program
                        .resolve_static(&self.module, &segments)
                        .map(|(module, item)| (module, item.ident.to_string()))
                });
                if let Some((module, name)) = resolved {
                    let def = self.register_static(&module, &name)?;
                    Self::reject_lazy_static_write(def.kind, expr.span())?;
                    return Ok(def.name);
                }
                Err(Error::at(
                    expr.span(),
                    "only assignments to local variables, statics, and table fields are supported",
                ))
            }
            Expr::Field(field) => {
                let base_expr = strip_reference(&field.base);
                let base =
                    self.assign_base(base_expr, is_local, expr.span())?;
                match &field.member {
                    Member::Named(name) => {
                        Ok(lua_member(&base, &name.to_string()))
                    }
                    Member::Unnamed(index) => {
                        Ok(format!("{base}[{}]", index.index + 1))
                    }
                }
            }
            Expr::Index(index) => {
                let base_expr = strip_reference(&index.expr);
                let base =
                    self.assign_base(base_expr, is_local, expr.span())?;
                let (key, key_ty) = self.expr(&index.index)?;
                if key_ty.base == Base::Int {
                    Ok(format!("{base}[({key}) + 1]"))
                } else {
                    Ok(format!("{base}[{key}]"))
                }
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                let inner = strip_reference(&unary.expr);
                if let Some(text) =
                    self.alias_target_text(inner, expr.span())?
                {
                    return Ok(text);
                }
                match self.guard_place(inner) {
                    Some(place) => self.assign_target(place, is_local),
                    None => {
                        // Inlined `&mut` parameters write through a copy
                        // that is written back after the call. A plain
                        // local reference has no writeback, so assigning
                        // through it would silently write the local copy.
                        let is_mut_param =
                            path_ident(inner).is_some_and(|name| {
                                self.inline_mut_params
                                    .iter()
                                    .any(|frame| frame.contains(&name))
                            });
                        if is_mut_param || !matches!(inner, Expr::Path(_)) {
                            self.assign_target(inner, is_local)
                        } else {
                            Err(Error::at(
                                expr.span(),
                                "assignment through a dereference that is not rooted at a proven static or an inlined `&mut` parameter is unsupported",
                            ))
                        }
                    }
                }
            }
            _ => Err(Error::at(
                expr.span(),
                "an assignment target must be a local, a field, an index, or a dereferenced static; a call result or a temporary cannot be assigned",
            )),
        }
    }
}

/// Places a loop body can write, so a presence proof from before the loop
/// cannot ride into later iterations.
struct MutationVisit {
    places: Vec<String>,
    aliases: HashMap<String, String>,
}

impl MutationVisit {
    fn resolve(&self, place: String) -> String {
        let mut place = place;
        for _ in 0..8 {
            let root = place.split('.').next().unwrap_or(&place).to_owned();
            let Some(backing) = self.aliases.get(&root) else {
                break;
            };
            place = format!("{}{}", backing, &place[root.len()..]);
        }
        place
    }

    fn record(&mut self, place: &Expr) {
        let place = target_place(place)
            .or_else(|| place_root(place))
            .map(|place| self.resolve(place));
        if let Some(place) = place
            && !self.places.contains(&place)
        {
            self.places.push(place);
        }
    }

    fn record_arg(&mut self, arg: &Expr) {
        match arg {
            Expr::Reference(reference) if reference.mutability.is_some() => {
                self.record(&reference.expr);
            }
            Expr::Reference(_) => {}
            Expr::Paren(paren) => self.record_arg(&paren.expr),
            Expr::Group(group) => self.record_arg(&group.expr),
            _ => {
                if let Some(place) = place_key(arg)
                    && let Some(root) = place.split('.').next()
                    && self.aliases.contains_key(root)
                {
                    self.record(arg);
                }
            }
        }
    }
}

impl syn::visit::Visit<'_> for MutationVisit {
    fn visit_block(&mut self, block: &syn::Block) {
        let saved = self.aliases.clone();
        syn::visit::visit_block(self, block);
        self.aliases = saved;
    }

    fn visit_stmt(&mut self, stmt: &Stmt) {
        syn::visit::visit_stmt(self, stmt);
        if let Stmt::Local(local) = stmt
            && let Pat::Ident(pat) = &local.pat
        {
            let name = pat.ident.to_string();
            self.aliases.remove(&name);
            // The frontend strips `&` from a reference binding, so a plain
            // place initializer is an alias candidate here.
            if let Some(init) = &local.init
                && let Some(place) = place_key(&init.expr)
            {
                let place = self.resolve(place);
                self.aliases.insert(name, place);
            }
        }
    }
    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Assign(assign) => self.record(&assign.left),
            Expr::MethodCall(call) => {
                let method = call.method.to_string();
                if !NON_MUTATING_METHODS.contains(&method.as_str())
                    && !matches!(
                        method.as_str(),
                        "is_some" | "is_none" | "is_ok" | "is_err"
                    )
                {
                    self.record(&call.receiver);
                }
                for arg in &call.args {
                    self.record_arg(arg);
                }
            }
            Expr::Call(call) => {
                for arg in &call.args {
                    self.record_arg(arg);
                }
            }
            Expr::Binary(binary)
                if matches!(
                    binary.op,
                    BinOp::AddAssign(_)
                        | BinOp::SubAssign(_)
                        | BinOp::MulAssign(_)
                        | BinOp::DivAssign(_)
                        | BinOp::RemAssign(_)
                        | BinOp::BitXorAssign(_)
                        | BinOp::BitAndAssign(_)
                        | BinOp::BitOrAssign(_)
                        | BinOp::ShlAssign(_)
                        | BinOp::ShrAssign(_)
                ) =>
            {
                self.record(&binary.left);
            }
            _ => {}
        }
        syn::visit::visit_expr(self, expr);
    }
}

pub(super) fn loop_mutation_places(
    expr: &Expr,
    aliases: HashMap<String, String>,
) -> Vec<String> {
    let mut visitor = MutationVisit {
        places: Vec::new(),
        aliases,
    };
    visitor.visit_expr(expr);
    visitor.places
}

pub(super) fn loop_mutation_places_block(
    block: &syn::Block,
    aliases: HashMap<String, String>,
) -> Vec<String> {
    let mut visitor = MutationVisit {
        places: Vec::new(),
        aliases,
    };
    visitor.visit_block(block);
    visitor.places
}
struct EscapeVisit {
    names: BTreeSet<String>,
    escaped: BTreeSet<String>,
    through: bool,
}

impl syn::visit::Visit<'_> for EscapeVisit {
    fn visit_block(&mut self, _block: &syn::Block) {}

    fn visit_expr(&mut self, expr: &Expr) {
        match expr {
            Expr::Path(path) => {
                if let Some(ident) = path.path.get_ident() {
                    let name = ident.to_string();
                    if self.names.contains(&name) && !self.through {
                        self.escaped.insert(name);
                    }
                }
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&unary.expr);
                self.through = saved;
            }
            Expr::Field(field) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&field.base);
                self.through = saved;
            }
            Expr::Index(index) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&index.expr);
                self.through = saved;
                self.through = false;
                self.visit_expr(&index.index);
                self.through = saved;
            }
            Expr::MethodCall(call) => {
                let saved = self.through;
                self.through = true;
                self.visit_expr(&call.receiver);
                self.through = saved;
                for argument in &call.args {
                    self.through = false;
                    self.visit_expr(argument);
                }
                self.through = saved;
            }
            Expr::Assign(assign) => {
                let saved = self.through;
                self.through = false;
                self.visit_expr(&assign.left);
                self.visit_expr(&assign.right);
                self.through = saved;
            }
            Expr::Block(_) | Expr::Loop(_) => {}
            Expr::ForLoop(item) => {
                self.visit_expr(&item.expr);
            }
            Expr::While(item) => {
                self.visit_expr(&item.cond);
            }
            _ => {
                let saved = self.through;
                self.through = false;
                syn::visit::visit_expr(self, expr);
                self.through = saved;
            }
        }
    }
}

struct BreakVisit {
    found: bool,
}

impl syn::visit::Visit<'_> for BreakVisit {
    fn visit_expr_break(&mut self, _node: &syn::ExprBreak) {
        self.found = true;
    }

    fn visit_expr_continue(&mut self, _node: &syn::ExprContinue) {
        self.found = true;
    }
}

pub(super) fn condition_contains_let(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Let(_) => true,
        Expr::Binary(binary) => {
            condition_contains_let(&binary.left)
                || condition_contains_let(&binary.right)
        }
        Expr::Unary(unary) => condition_contains_let(&unary.expr),
        _ => false,
    }
}
fn condition_has_break(expr: &Expr) -> bool {
    let mut visitor = BreakVisit { found: false };
    visitor.visit_expr(expr);
    visitor.found
}
fn unproven_guard_chain(expr: &Expr) -> bool {
    let mut current = strip_reference(expr);
    while let Expr::MethodCall(call) = current {
        if matches!(
            call.method.to_string().as_str(),
            "lock" | "read" | "write" | "borrow" | "borrow_mut"
        ) {
            return true;
        }
        current = strip_reference(&call.receiver);
    }
    false
}

fn chunk_has_top_level_break(chunk: &str) -> bool {
    let mut depth: i64 = 0;
    for line in chunk.lines() {
        let trimmed = line.trim();
        if depth == 0
            && (trimmed == "break"
                || trimmed == "continue"
                || trimmed.starts_with("break ")
                || trimmed.starts_with("continue "))
        {
            return true;
        }
        if trimmed == "end" {
            depth = depth.saturating_sub(1);
        } else if trimmed.ends_with(" do")
            || trimmed.ends_with(" then")
            || trimmed.starts_with("local function")
            || trimmed.starts_with("function(")
        {
            depth += 1;
        }
    }
    false
}
pub(crate) type LoopProducer = (String, Ty, Ty);
pub(crate) type IfChain<'a> =
    (Vec<(&'a Expr, &'a syn::Block)>, Option<&'a Expr>);

fn diverges(expr: &Expr) -> bool {
    match expr {
        Expr::Return(_) => true,
        Expr::Call(call) => is_ok_call(call),
        Expr::Paren(paren) => diverges(&paren.expr),
        Expr::Group(group) => diverges(&group.expr),
        _ => false,
    }
}

/// A condition that never emits statements, so `else if` can become `elseif`.
fn simple_condition(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Lit(_) | Expr::Path(_) => true,
        Expr::Paren(paren) => simple_condition(&paren.expr),
        Expr::Group(group) => simple_condition(&group.expr),
        Expr::Unary(unary) => simple_condition(&unary.expr),
        Expr::Binary(binary) => {
            simple_condition(&binary.left) && simple_condition(&binary.right)
        }
        Expr::Field(field) => simple_condition(&field.base),
        _ => false,
    }
}
fn pattern_is_none(pattern: &Pat) -> bool {
    match strip_reference_pattern(pattern) {
        Pat::Ident(ident) => ident.ident == "None" || ident.ident == "Null",
        Pat::Path(path) => path.path.segments.last().is_some_and(|segment| {
            segment.ident == "None" || segment.ident == "Null"
        }),
        Pat::TupleStruct(item) => {
            item.path.segments.last().is_some_and(|segment| {
                segment.ident == "None" || segment.ident == "Null"
            })
        }
        Pat::Struct(item) => item.path.segments.last().is_some_and(|segment| {
            segment.ident == "None" || segment.ident == "Null"
        }),
        Pat::Paren(paren) => pattern_is_none(&paren.pat),
        _ => false,
    }
}

/// A closure or path that only recovers the guarded value from a poisoned
/// lock. Anything with another effect cannot be dropped.
fn poison_recovery(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Closure(closure) => match &*closure.body {
            Expr::MethodCall(call) => {
                call.method == "into_inner"
                    && matches!(strip_reference(&call.receiver), Expr::Path(_))
            }
            _ => false,
        },
        Expr::Path(path) => path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "into_inner"),
        _ => false,
    }
}

fn strip_reference_pattern(pattern: &Pat) -> &Pat {
    match pattern {
        Pat::Reference(reference) => strip_reference_pattern(&reference.pat),
        other => other,
    }
}

fn pattern_field(value: &str, name: &str) -> String {
    if is_luau_keyword(name) {
        format!("{value}[{}]", quote(name))
    } else {
        format!("{value}.{name}")
    }
}

fn condition_text(conditions: &[String]) -> String {
    if conditions.is_empty() {
        "true".to_owned()
    } else {
        format!("({})", conditions.join(" and "))
    }
}

pub(super) fn if_chain(item: &syn::ExprIf) -> IfChain<'_> {
    let mut chain = Vec::new();
    let mut current = item;
    loop {
        chain.push((&*current.cond, &current.then_branch));
        let next = current.else_branch.as_ref().map(|(_, expr)| &**expr);
        match next {
            Some(Expr::If(nested)) => current = nested,
            other => return (chain, other),
        }
    }
}

fn split_guard(pattern: &Pat) -> (&Pat, Option<&Expr>) {
    match pattern {
        Pat::Guard(guard) => (&guard.pat, Some(&guard.guard)),
        other => (other, None),
    }
}

fn is_wild(pattern: &Pat) -> bool {
    matches!(pattern, Pat::Wild(_))
}

fn pattern_strings(pattern: &Pat) -> Result<Option<Vec<String>>, Error> {
    let pattern = match pattern {
        Pat::Guard(guard) => &*guard.pat,
        other => other,
    };
    match pattern {
        Pat::Lit(literal) => {
            let Lit::Str(value) = &literal.lit else {
                return Ok(None);
            };
            Ok(Some(vec![value.value()]))
        }
        Pat::Or(or) => {
            let mut values = Vec::new();
            for case in &or.cases {
                let Some(mut item) = pattern_strings(case)? else {
                    return Ok(None);
                };
                values.append(&mut item);
            }
            Ok(Some(values))
        }
        Pat::Paren(paren) => pattern_strings(&paren.pat),
        _ => Ok(None),
    }
}

impl Emitter<'_> {
    /// Folds a strict `#[cfg(unix)]` chmod block on a declared asset.
    ///
    /// The build already gives the asset the mode the handler asks for, so the
    /// chmod is a no-op. A path that is not a declared asset fails the build.
    fn strict_mode_block(
        &mut self,
        block: &syn::ExprBlock,
    ) -> Result<bool, Error> {
        let unix = block.attrs.iter().any(|attr| {
            let mut unix = false;
            let _ = attr.parse_nested_meta(|meta| {
                if meta.path.is_ident("unix") {
                    unix = true;
                }
                Ok(())
            });
            unix
        });
        if !unix {
            return Ok(false);
        }
        let mut permissions_use = false;
        let Some(strict) = self.strict else {
            return Ok(false);
        };
        let mut condition = None;
        for stmt in &block.block.stmts {
            match stmt {
                Stmt::Item(syn::Item::Use(item)) => {
                    if use_last_ident(&item.tree).as_deref()
                        == Some("PermissionsExt")
                    {
                        permissions_use = true;
                    } else {
                        return Ok(false);
                    }
                }
                Stmt::Expr(Expr::If(item), _) => {
                    if condition.is_some() {
                        return Ok(false);
                    }
                    condition = Some(item);
                }
                _ => return Ok(false),
            }
        }
        if !permissions_use {
            return Err(Error::at(
                block.span(),
                "the strict chmod fold needs `use std::os::unix::fs::PermissionsExt`",
            ));
        }
        let Some(item) = condition else {
            return Ok(false);
        };
        let Expr::Let(binding) = &*item.cond else {
            return Ok(false);
        };
        let Pat::TupleStruct(pattern) = &*binding.pat else {
            return Ok(false);
        };
        if !pattern
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "Ok")
        {
            return Ok(false);
        }
        let Expr::Call(call) = strip_reference(&binding.expr) else {
            return Ok(false);
        };
        if !path_last_name(&call.func)
            .is_some_and(|name| name.ends_with("metadata"))
        {
            return Ok(false);
        }
        let arguments = call.args.iter().collect::<Vec<_>>();
        let Some(path) = arguments
            .first()
            .and_then(|argument| self.strict_asset_text(argument))
        else {
            return Ok(false);
        };
        let Some(requested) = block_mode(&item.then_branch) else {
            return Ok(false);
        };
        let mut matched = false;
        for (asset, mode) in strict.assets {
            if asset_at_boundary(&path, asset) {
                matched = true;
                if mode & requested != requested {
                    return Err(Error::at(
                        block.span(),
                        format!(
                            "declared asset `{asset}` has mode {mode:o}, which does not include the requested {requested:o}"
                        ),
                    ));
                }
            }
        }
        if !matched {
            return Err(Error::at(
                block.span(),
                "strict emit cannot change the mode of a path that is not a declared asset",
            ));
        }
        Ok(true)
    }

    fn strict_asset_text(&self, argument: &Expr) -> Option<String> {
        match strip_reference(argument) {
            Expr::Path(path) => {
                let name = path.path.get_ident()?.to_string();
                self.values.get(&name).cloned()
            }
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            _ => None,
        }
    }
}

fn block_mode(block: &syn::Block) -> Option<u32> {
    block.stmts.iter().find_map(statement_mode)
}

fn statement_mode(stmt: &Stmt) -> Option<u32> {
    let Stmt::Expr(expr, _) = stmt else {
        return None;
    };
    expression_mode(expr)
}

fn expression_mode(expr: &Expr) -> Option<u32> {
    match expr {
        Expr::MethodCall(call) => {
            if call.method == "set_mode"
                && let Some(Expr::Lit(ExprLit {
                    lit: Lit::Int(value),
                    ..
                })) = call.args.first()
            {
                return value.base10_parse().ok();
            }
            None
        }
        Expr::If(item) => block_mode(&item.then_branch).or_else(|| {
            item.else_branch
                .as_ref()
                .and_then(|(_, branch)| expression_mode(branch))
        }),
        Expr::Block(item) => block_mode(&item.block),
        Expr::Paren(paren) => expression_mode(&paren.expr),
        Expr::Group(group) => expression_mode(&group.expr),
        _ => None,
    }
}

fn use_last_ident(tree: &syn::UseTree) -> Option<String> {
    match tree {
        syn::UseTree::Path(path) => use_last_ident(&path.tree),
        syn::UseTree::Name(name) => Some(name.ident.to_string()),
        syn::UseTree::Rename(rename) => Some(rename.rename.to_string()),
        syn::UseTree::Glob(_) | syn::UseTree::Group(_) => None,
    }
}

/// Whether `asset` appears in `text` as a whole path, not as a prefix.
fn asset_at_boundary(text: &str, asset: &str) -> bool {
    text.match_indices(asset).any(|(index, _)| {
        let before =
            index.checked_sub(1).and_then(|at| text.as_bytes().get(at));
        let after = text.as_bytes().get(index.saturating_add(asset.len()));
        let before_ok =
            before.is_none_or(|byte| *byte == b'/' || *byte == b'"');
        let after_ok = after.is_none_or(|byte| *byte == b'"' || *byte == b'/');
        before_ok && after_ok
    })
}

/// Whether an expression mentions a typed action handle constructor.
///
/// A binding whose id cannot be resolved records an unresolved marker only when
/// the initializer could carry a handle, so ordinary locals stay untracked.
fn mentions_action_handle(expr: &Expr) -> bool {
    let expr = strip_reference(expr);
    if let Expr::Call(call) = expr
        && let Some(name) = path_last_name(&call.func)
        && name.contains("Action")
    {
        return true;
    }
    match expr {
        Expr::Block(block) => child_exprs(&block.block).is_some_and(|exprs| {
            exprs.iter().any(|expr| mentions_action_handle(expr))
        }),
        Expr::If(item) => {
            item.then_branch.stmts.iter().any(stmt_mentions_action)
                || item
                    .else_branch
                    .as_ref()
                    .is_some_and(|(_, branch)| mentions_action_handle(branch))
        }
        Expr::Tuple(tuple) => tuple.elems.iter().any(mentions_action_handle),
        Expr::Paren(paren) => mentions_action_handle(&paren.expr),
        Expr::Group(group) => mentions_action_handle(&group.expr),
        _ => false,
    }
}

fn stmt_mentions_action(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Expr(expr, _) => mentions_action_handle(expr),
        Stmt::Local(local) => local
            .init
            .as_ref()
            .is_some_and(|init| mentions_action_handle(&init.expr)),
        _ => false,
    }
}

fn child_exprs(block: &syn::Block) -> Option<Vec<&Expr>> {
    let mut exprs = Vec::new();
    for stmt in &block.stmts {
        match stmt {
            Stmt::Expr(expr, _) => exprs.push(expr),
            Stmt::Local(local) => {
                if let Some(init) = &local.init {
                    exprs.push(&init.expr);
                }
            }
            _ => {}
        }
    }
    (!exprs.is_empty()).then_some(exprs)
}
