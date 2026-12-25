use super::*;
impl Runtime {
    pub(crate) fn expr_inner_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        match expr {
            Expr::Lit(lit) => Runtime::literal_rt(emitter_ref, lit),
            Expr::Path(path) => Runtime::path_rt(emitter_ref, expr, path),
            Expr::Let(item) => {
                let condition = Runtime::let_condition(emitter_ref, item)?;
                Ok((condition, Ty::BOOL))
            }
            Expr::Paren(paren) => Runtime::expr(emitter_ref, &paren.expr),
            Expr::Group(group) => Runtime::expr(emitter_ref, &group.expr),
            Expr::Reference(reference) => {
                Runtime::expr(emitter_ref, &reference.expr)
            }
            Expr::Unary(unary) => Runtime::unary_rt(emitter_ref, unary),
            Expr::Binary(binary)
                if matches!(binary.op, BinOp::And(_))
                    && and_let_count(&Expr::Binary(binary.clone())) > 1 =>
            {
                Runtime::chain_condition_rt(emitter_ref, binary)
            }
            Expr::Binary(binary) => Runtime::binary_rt(emitter_ref, binary),
            Expr::MethodCall(call)
                if call.method == "collect"
                    && call.turbofish.as_ref().is_some_and(|generic| {
                        generic.args.iter().any(|argument| {
                            matches!(
                                argument,
                                syn::GenericArgument::Type(Type::Path(path))
                                    if path.path.segments.last().is_some_and(
                                        |segment| segment.ident == "String"
                                    )
                            )
                        })
                    }) =>
            {
                if Runtime::adaptor_has_callback(&call.receiver) {
                    return Runtime::method(emitter_ref, call);
                }
                let (text, ty) = Runtime::expr(emitter_ref, &call.receiver)?;
                if matches!(ty.base, Base::Str | Base::Text) {
                    return Ok((text, ty));
                }
                if Runtime::is_chars(emitter_ref, &text) {
                    return Ok((
                        format!(
                            "table.concat({text}, \"\", ({text}.__next or 1))"
                        ),
                        Ty::STR,
                    ));
                }
                Ok((format!("table.concat({text})"), Ty::STR))
            }
            Expr::MethodCall(call) if call.method == "chars" => {
                if matches!(strip_reference(&call.receiver), Expr::Block(_)) {
                    return Err(Error::at(
                        call.span(),
                        "block receivers for `chars()` are not supported by the Luau compiler",
                    ));
                }
                let (source, ty) = Runtime::expr(emitter_ref, &call.receiver)?;
                if !matches!(ty.base, Base::Str | Base::Text) {
                    return Runtime::method(emitter_ref, call);
                }
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {source}"),
                );
                let chars = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {chars} = (function() local __parts = {{}}; for __position, __codepoint in utf8.codes({value}) do __parts[#__parts + 1] = utf8.char(__codepoint) end; __parts.__noctalia_chars = true; __parts.__next = 1; __parts.__byte_cursor = 1; __parts.__source = {value}; return __parts end)()"
                    ),
                );
                Runtime::mark_chars(emitter_ref, &chars);
                Ok((chars, Ty::LIST))
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "next" | "skip" | "take"
                ) =>
            {
                if !Runtime::receiver_is_chars_rt(emitter_ref, &call.receiver) {
                    return Runtime::method(emitter_ref, call);
                }
                let text = Runtime::expr(emitter_ref, &call.receiver)?.0;
                let args = call.args.iter().collect::<Vec<_>>();
                let method = call.method.to_string();
                let body = if method == "next" {
                    format!(
                        "(function() local __list = {text}; local __position = __list.__next or 1; local __value = __list[__position]; if __value ~= nil then __list.__next = __position + 1; __list.__byte_cursor = (__list.__byte_cursor or 1) + #__value end; return __value end)()"
                    )
                } else {
                    let count =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                    let bounded =
                        format!("math.min(#__list, math.max(0, {count}))");
                    let start = if method == "skip" {
                        format!("(__list.__next or 1) + {bounded}")
                    } else {
                        "(__list.__next or 1)".to_owned()
                    };
                    let limit = if method == "take" {
                        format!("math.min(#__list, ({start}) + {bounded} - 1)")
                    } else {
                        "#__list".to_owned()
                    };
                    format!(
                        "(function() local __list = {text}; local __out = {{}}; local __byte = 1; for __i = 1, ({start}) - 1 do __byte = __byte + #(__list[__i] or \"\") end; for __i = {start}, {limit} do __out[#__out + 1] = __list[__i] end; __out.__noctalia_chars = true; __out.__next = 1; __out.__byte_cursor = 1; __out.__source = string.sub(__list.__source, __byte); return __out end)()"
                    )
                };
                let value = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {value} = {body}"));
                if method != "next" {
                    Runtime::mark_chars(emitter_ref, &value);
                }
                Ok((
                    value,
                    if method == "next" {
                        Ty::OPT_STR
                    } else {
                        Ty::LIST
                    },
                ))
            }
            Expr::MethodCall(call) if call.method == "as_str" => {
                let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                if !Runtime::is_chars(emitter_ref, &text) {
                    return Runtime::method(emitter_ref, call);
                }
                Ok((
                    format!(
                        "string.sub({text}.__source, {text}.__byte_cursor or 1)"
                    ),
                    Ty::STR,
                ))
            }
            Expr::MethodCall(call) => Runtime::method(emitter_ref, call),
            Expr::Call(call) => {
                match Runtime::std_call_rt(emitter_ref, call)? {
                    Some(value) => Ok(value),
                    None => Runtime::call(emitter_ref, call),
                }
            }
            Expr::Field(field) => Runtime::field_rt(emitter_ref, expr, field),
            Expr::Macro(mac) => Runtime::macro_expr(emitter_ref, mac),
            Expr::Index(index) => Runtime::index_rt(emitter_ref, index),
            Expr::Cast(cast) => Runtime::cast_rt(emitter_ref, cast),
            Expr::Try(item) => Runtime::try_expr_rt(emitter_ref, &item.expr),
            Expr::Block(block) => {
                Runtime::push_scope(emitter_ref);
                emitter_ref.local_statics.push(HashMap::new());
                // Only this block's own value may supply a pending id, so an
                // id from a nested block cannot survive into the parent.
                emitter_ref.pending_action_id = None;
                let result = Runtime::block_expr_rt(emitter_ref, &block.block);
                // Resolve a trailing handle while its own bindings still
                // exist. A nested block's id never describes this value.
                emitter_ref.pending_action_id =
                    block.block.stmts.last().and_then(|stmt| match stmt {
                        Stmt::Expr(expr, _) => {
                            Runtime::typed_action_id(emitter_ref, expr)
                        }
                        _ => None,
                    });
                let chars = match &result {
                    Ok((text, _)) => Runtime::is_chars(emitter_ref, text),
                    Err(_) => false,
                };
                emitter_ref.local_statics.pop();
                Runtime::pop_scope(emitter_ref);
                if chars && let Ok((text, _)) = &result {
                    Runtime::mark_chars(emitter_ref, text);
                }
                result
            }
            Expr::Repeat(repeat) => {
                let len = match &*repeat.len {
                    Expr::Lit(ExprLit {
                        lit: Lit::Int(value),
                        ..
                    }) => value.base10_parse::<usize>().map_err(|error| {
                        Error::at(
                            repeat.len.span(),
                            format!("invalid array length: {error}"),
                        )
                    })?,
                    other => {
                        return Err(Error::at(
                            other.span(),
                            "array length must be a literal",
                        ));
                    }
                };
                let (value, _) = Runtime::expr(emitter_ref, &repeat.expr)?;
                Ok((format!("{{ {} }}", vec![value; len].join(", ")), Ty::LIST))
            }
            Expr::Closure(item) => Runtime::closure_rt(emitter_ref, item),
            Expr::Match(item) => {
                {
                    let mut escape = Escape::default();
                    escape.match_value(item);
                    if let Some(span) = escape.span {
                        return Err(Error::at(
                            span,
                            "a `?` or `return` inside a match used as a value cannot leave the generated Luau function; bind the match to a local statement instead",
                        ));
                    }
                }
                let saved_out = std::mem::take(&mut emitter_ref.out);
                let saved_indent = emitter_ref.indent;
                let saved_target = emitter_ref.tail_target.clone();
                emitter_ref.indent = 0;
                emitter_ref.tail_target = None;
                let result = Runtime::match_stmt(emitter_ref, item, true);
                let body = std::mem::replace(&mut emitter_ref.out, saved_out);
                emitter_ref.indent = saved_indent;
                emitter_ref.tail_target = saved_target;
                result?;
                let ty = if match_returns_string(item) {
                    Ty::STR
                } else {
                    Ty::VALUE
                };
                Ok((format!("(function()\n{body}end)()"), ty))
            }
            Expr::Struct(item) => Runtime::struct_expr_rt(emitter_ref, item),
            Expr::If(item) => {
                let (chain, else_branch) = if_chain(item);
                if chain.iter().all(|(condition, _)| {
                    Runtime::const_bool(emitter_ref, condition).is_some()
                }) {
                    for (condition, block) in &chain {
                        if Runtime::const_bool(emitter_ref, condition)
                            == Some(true)
                        {
                            return Runtime::block_value_rt(emitter_ref, block);
                        }
                    }
                    return match else_branch {
                        Some(Expr::Block(block)) => {
                            Runtime::block_value_rt(emitter_ref, &block.block)
                        }
                        _ => Ok(("nil".to_owned(), Ty::VALUE)),
                    };
                }
                let name = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {name}"));
                let let_frame = condition_contains_let(&item.cond);
                if let_frame {
                    Runtime::push_let_frame(emitter_ref);
                }
                emitter_ref.condition_depth += 1;
                let condition = match strip_reference(&item.cond) {
                    Expr::Let(condition) => {
                        match Runtime::let_condition(emitter_ref, condition) {
                            Ok(text) => text,
                            Err(error) => {
                                if let_frame {
                                    Runtime::pop_let_frame(emitter_ref);
                                }
                                return Err(error);
                            }
                        }
                    }
                    other => Runtime::expr(emitter_ref, other)?.0,
                };
                emitter_ref.condition_depth -= 1;
                Runtime::line(emitter_ref, &format!("if {condition} then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::push_present_frame(emitter_ref);
                for place in positive_present_places(&item.cond) {
                    Runtime::mark_present_cond(emitter_ref, &place);
                }
                let then_result =
                    Runtime::block_value_rt(emitter_ref, &item.then_branch);
                Runtime::pop_present_frame(emitter_ref);
                if let_frame {
                    Runtime::pop_let_frame(emitter_ref);
                }
                let (value, then_ty) = then_result?;
                let mut then_chars = Runtime::is_chars(emitter_ref, &value);
                let mut then_shapes =
                    emitter_ref.tuple_expr_shapes.get(&value).cloned();
                let mut then_types =
                    emitter_ref.tuple_types.get(&value).cloned();
                let mut result = then_ty;
                if !value.is_empty() && then_ty.base != Base::Void {
                    Runtime::line(emitter_ref, &format!("{name} = {value}"));
                } else {
                    result = Ty::VALUE;
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                if let Some((_, branch)) = &item.else_branch {
                    Runtime::line(emitter_ref, "else");
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    Runtime::push_present_frame(emitter_ref);
                    for place in negative_present_places(&item.cond) {
                        Runtime::mark_present_cond(emitter_ref, &place);
                    }
                    let (value, else_ty) = match &**branch {
                        Expr::Block(block) => {
                            Runtime::block_value_rt(emitter_ref, &block.block)?
                        }
                        other => Runtime::expr(emitter_ref, other)?,
                    };
                    Runtime::pop_present_frame(emitter_ref);
                    then_chars =
                        then_chars && Runtime::is_chars(emitter_ref, &value);
                    let else_shapes =
                        emitter_ref.tuple_expr_shapes.get(&value).cloned();
                    let else_types =
                        emitter_ref.tuple_types.get(&value).cloned();
                    if then_shapes != else_shapes || then_types != else_types {
                        then_shapes = None;
                        then_types = None;
                    }
                    result.null = then_ty.null || else_ty.null;
                    result.absent = then_ty.absent && else_ty.absent;
                    result.optional = then_ty.optional || else_ty.optional;
                    if !value.is_empty() && else_ty.base != Base::Void {
                        Runtime::line(
                            emitter_ref,
                            &format!("{name} = {value}"),
                        );
                    } else {
                        // A branch that produces nothing leaves nil.
                        result = Ty::NULL;
                    }
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                } else {
                    then_chars = false;
                    result.null = true;
                }
                if let (Some(shapes), Some(types)) = (then_shapes, then_types) {
                    emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
                    emitter_ref.tuple_types.insert(name.clone(), types);
                }
                if then_chars {
                    Runtime::mark_chars(emitter_ref, &name);
                }
                Runtime::line(emitter_ref, "end");
                Ok((name, result))
            }
            Expr::Array(array) => {
                let mut values = Vec::new();
                let mut all_bytes = true;
                let mut any_bytes = false;
                let mut only_empty = true;
                let mut depth = 0u8;
                for item in &array.elems {
                    let (text, item_ty) = Runtime::expr(emitter_ref, item)?;
                    all_bytes = all_bytes && item_ty.base == Base::Bytes;
                    let child = if item_ty.base == Base::Bytes {
                        0
                    } else if item_ty.base == Base::List
                        && item_ty.element_bytes > 0
                    {
                        item_ty.element_bytes
                    } else {
                        u8::MAX
                    };
                    if item_ty.empty {
                        all_bytes = false;
                    } else {
                        only_empty = false;
                        depth = if depth == 0 {
                            child
                        } else if depth == child {
                            depth
                        } else {
                            u8::MAX
                        };
                    }
                    any_bytes = any_bytes
                        || item_ty.base == Base::Bytes
                        || item_ty.bytes;
                    reject_null(
                        &text,
                        item_ty,
                        item.span(),
                        "an array literal",
                        Runtime::strict(emitter_ref),
                        Runtime::proven_present(emitter_ref, item),
                    )?;
                    if !text.is_empty() {
                        values.push(text);
                    }
                }
                let empty = array.elems.is_empty();
                let known = !empty && !only_empty && depth != u8::MAX;
                let ty = Ty {
                    element: if empty {
                        None
                    } else if all_bytes {
                        Some(Base::Bytes)
                    } else if known && depth > 1 {
                        Some(Base::List)
                    } else {
                        None
                    },
                    bytes: any_bytes,
                    element_bytes: if known {
                        depth.saturating_add(1)
                    } else {
                        0
                    },
                    empty: empty || only_empty,
                    ..Ty::LIST
                };
                Ok((format!("{{ {} }}", values.join(", ")), ty))
            }
            Expr::Tuple(tuple) if tuple.elems.is_empty() => {
                Ok(("nil".to_owned(), Ty::VOID))
            }
            Expr::Tuple(tuple) => {
                let mut values = Vec::new();
                let mut types = Vec::new();
                let mut all_bytes = true;
                let mut any_bytes = false;
                for element in &tuple.elems {
                    let (text, ty) = Runtime::expr(emitter_ref, element)?;
                    all_bytes = all_bytes && ty.base == Base::Bytes;
                    any_bytes = any_bytes || ty.base == Base::Bytes || ty.bytes;
                    types.push(TupleShape::Leaf(ty));
                    values.push(text);
                }
                let text = format!("{{ {} }}", values.join(", "));
                emitter_ref
                    .tuple_expr_shapes
                    .insert(text.clone(), types.clone());
                emitter_ref.tuple_types.insert(text.clone(), types);
                let ty = Ty {
                    element: all_bytes.then_some(Base::Bytes),
                    bytes: any_bytes,
                    ..Ty::LIST
                };
                Ok((text, ty))
            }
            other => Err(Error::at(
                other.span(),
                "unsupported expression in a compilable handler",
            )),
        }
    }

    pub(crate) fn struct_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprStruct,
    ) -> Result<(String, Ty), Error> {
        let segments = item
            .path
            .segments
            .iter()
            .map(|segment| segment.ident.to_string())
            .collect::<Vec<_>>();
        if segments
            .get(segments.len().saturating_sub(2))
            .is_some_and(|name| name == "Op")
        {
            Runtime::op_expr(emitter_ref, &Expr::Struct(item.clone()))?;
            return Ok((String::new(), Ty::VOID));
        }
        let class = segments.last().cloned().unwrap_or_default();
        let class = if class == "Self" {
            emitter_ref.self_class.clone().unwrap_or(class)
        } else {
            class
        };
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        let mut copied = None;
        if let Some(rest) = &item.rest {
            let is_default = matches!(&**rest, Expr::Call(call)
                if path_last_name(&call.func).as_deref() == Some("Default::default"));
            if is_default {
                let def = emitter_ref
                    .program
                    .struct_def(&emitter_ref.module, &class)
                    .ok_or_else(|| {
                        Error::at(
                            item.path.span(),
                            format!("unknown struct `{class}`"),
                        )
                    })?;
                for (name, ty) in &def.fields {
                    fields.insert(
                        name.clone(),
                        Runtime::default_value(
                            emitter_ref,
                            ty,
                            item.path.span(),
                        )?,
                    );
                }
            } else {
                let (base, _) = Runtime::expr(emitter_ref, rest)?;
                let target = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {target} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for __k, __v in pairs({base}) do {target}[__k] = __v end"
                    ),
                );
                copied = Some(target);
            }
        }
        let mut null_fields = BTreeSet::new();
        for field in &item.fields {
            let syn::Member::Named(name) = &field.member else {
                return Err(Error::at(
                    field.member.span(),
                    "tuple structs are not supported by the Luau compiler",
                ));
            };
            let (value, value_ty) = Runtime::expr(emitter_ref, &field.expr)?;
            if let Some(shapes) =
                emitter_ref.tuple_expr_shapes.get(&value).cloned()
            {
                emitter_ref
                    .tuple_expr_shapes
                    .insert(format!("{class}.{name}"), shapes);
            }
            if value_ty.null {
                null_fields.insert(name.to_string());
            }
            if let Some(target) = &copied {
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "{} = {value}",
                        lua_member(target, &name.to_string())
                    ),
                );
            } else {
                fields.insert(name.to_string(), value);
            }
        }
        emitter_ref.pending_class = Some(class);
        if !null_fields.is_empty() {
            emitter_ref.pending_null_fields = Some(null_fields);
        }
        if let Some(target) = copied {
            return Ok((target, Ty::VALUE));
        }
        let fields = fields
            .into_iter()
            .map(|(name, value)| format!("{} = {value}", lua_key(&name)))
            .collect::<Vec<_>>();
        Ok((format!("{{ {} }}", fields.join(", ")), Ty::VALUE))
    }

    pub(crate) fn block_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(String, Ty), Error> {
        let Some((last, rest)) = block.stmts.split_last() else {
            return Ok(("nil".to_owned(), Ty::VALUE));
        };
        if rest.is_empty() {
            return match last {
                Stmt::Expr(expr, _) => Runtime::expr(emitter_ref, expr),
                _ => Ok(("nil".to_owned(), Ty::VALUE)),
            };
        }
        // Statements in a value block must not leak locals into the
        // enclosing Luau block when they shadow an outer binding. A block
        // that binds only fresh names (monomorphization staging) keeps the
        // direct lowering.
        let mut names = Vec::new();
        for stmt in rest {
            if let Stmt::Local(local) = stmt {
                pattern_binding_names(&local.pat, &mut names);
            }
        }
        let shadows = names.iter().any(|name| {
            Runtime::lookup(emitter_ref, name).is_some()
                || emitter_ref
                    .kw_scopes
                    .iter()
                    .any(|scope| scope.contains_key(name))
        });
        if shadows {
            return Runtime::block_value_rt(emitter_ref, block);
        }
        for stmt in rest {
            Runtime::stmt(emitter_ref, stmt)?;
        }
        match last {
            Stmt::Expr(expr, _) => Runtime::expr(emitter_ref, expr),
            _ => Ok(("nil".to_owned(), Ty::VALUE)),
        }
    }

    pub(crate) fn std_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
    ) -> Result<OptionalValue, Error> {
        let Some(name) = path_last_name(&call.func) else {
            return Ok(None);
        };
        if !name.contains("::") {
            let found = Runtime::lookup(emitter_ref, &name).is_some()
                || emitter_ref
                    .program
                    .resolve(&emitter_ref.module, std::slice::from_ref(&name))
                    .is_some();
            if found {
                return Ok(None);
            }
        }
        if let Expr::Path(path) = strip_reference(&call.func)
            && let Some(segments) = path_segments(&path.path)
            && emitter_ref
                .program
                .resolve(&emitter_ref.module, &segments)
                .is_some()
        {
            return Ok(None);
        }
        if name == "std::str::from_utf8_lossy" {
            return Err(Error::at(
                call.span(),
                "UTF-8 conversion from bytes is not supported by the Luau compiler",
            ));
        }
        if matches!(
            name.as_str(),
            "std::str::from_utf8"
                | "core::str::from_utf8"
                | "str::from_utf8"
                | "from_utf8"
        ) {
            // The bare name reaches here only after the local and crate
            // resolution checks above found nothing, so the typed
            // frontend's proven `std::str::from_utf8` import is the match.
            if call.args.len() != 1 {
                return Err(Error::at(
                    call.span(),
                    "`std::str::from_utf8` takes one argument",
                ));
            }
            let argument = &call.args[0];
            let inner = strip_reference(argument);
            let (text, ty) = if matches!(inner, Expr::Array(_))
                || matches!(inner, Expr::Macro(mac) if macro_name(mac) == "vec")
            {
                Runtime::byte_string(emitter_ref, argument)?
            } else {
                Runtime::expr(emitter_ref, argument)?
            };
            // `&[u8]` parameters hint to Value, and every proven byte
            // producer is a Luau string. Known container bases fail closed.
            if matches!(
                ty.base,
                Base::List
                    | Base::Table
                    | Base::Props
                    | Base::Node
                    | Base::Ops
                    | Base::Int
                    | Base::Float
                    | Base::Bool
                    | Base::Info
                    | Base::Handle
                    | Base::Context
                    | Base::Void
            ) {
                return Err(Error::at(
                    call.span(),
                    "UTF-8 conversion from bytes is not supported by the Luau compiler",
                ));
            }
            emitter_ref.uses_utf8_check = true;
            return Ok(Some((
                format!("__check_utf8({text})"),
                Ty::result(Base::Text),
            )));
        }
        let args = call.args.iter().collect::<Vec<_>>();
        if matches!(
            name.as_str(),
            "Box::new" | "Arc::new" | "std::sync::Arc::new" | "Arc::clone"
        ) && args.len() == 1
        {
            return Ok(Some((
                Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0,
                Ty::VALUE,
            )));
        }
        if name == "std::time::SystemTime::now" && args.is_empty() {
            return Ok(Some(("noctalia.nowMs()".to_owned(), Ty::INT)));
        }
        if Runtime::strict(emitter_ref)
            && (name == "ClockBudget::new"
                || name.ends_with("::ClockBudget::new"))
            && args.len() == 1
            && emitter_ref
                .program
                .struct_def(&emitter_ref.module, "ClockBudget")
                .is_none()
        {
            let seconds = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
            emitter_ref.pending_class = Some("ClockBudget".to_owned());
            return Ok(Some((
                format!("(os.clock() + ({seconds}))"),
                Ty::FLOAT,
            )));
        }
        if Runtime::strict(emitter_ref)
            && (name == "ClockBudget::expired"
                || name.ends_with("::ClockBudget::expired")
                || name == "ClockBudget::remaining"
                || name.ends_with("::ClockBudget::remaining"))
            && args.len() == 1
            && emitter_ref
                .program
                .struct_def(&emitter_ref.module, "ClockBudget")
                .is_none()
        {
            let deadline = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
            emitter_ref.pending_class = None;
            return Ok(Some(if name.ends_with("ClockBudget::expired") {
                (format!("(os.clock() >= ({deadline}))"), Ty::BOOL)
            } else {
                (
                    format!("(math.max(({deadline}) - os.clock(), 0.0))"),
                    Ty::FLOAT,
                )
            }));
        }
        if Runtime::strict(emitter_ref)
            && (name == "Context::new" || name.ends_with("::Context::new"))
            && args.len() == 2
            && matches!(strip_reference(arg(&args, 0, call)?), Expr::Struct(item)
                if item.path.segments.last().is_some_and(|s| s.ident == "Parts"))
            && emitter_ref
                .program
                .struct_def(&emitter_ref.module, "Context")
                .is_none()
        {
            return Ok(Some(Runtime::expr(emitter_ref, arg(&args, 0, call)?)?));
        }
        if name == "PathBuf::new" && args.is_empty() {
            return Ok(Some(("\"\"".to_owned(), Ty::STR)));
        }
        if name == "OpenOptions::new" && args.is_empty() {
            return Ok(Some(("{}".to_owned(), Ty::VALUE)));
        }
        let last = name.rsplit("::").next().unwrap_or(&name);
        let ui_import = name == "callback"
            || name == "call"
            || name == "node"
            || name.contains("::ui::");
        if name == "ByteBuf::new"
            && !Runtime::strict(emitter_ref)
            && args.len() == 1
            && matches!(
                strip_reference(arg(&args, 0, call)?),
                Expr::Macro(_) | Expr::Array(_)
            )
        {
            return Ok(Some((
                Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0,
                Ty::VALUE,
            )));
        }
        if ui_import && matches!(last, "callback" | "call") && args.len() == 1 {
            if Runtime::strict(emitter_ref) {
                let mut strict_call = call.clone();
                strict_call.func = if last == "call" {
                    syn::parse_quote!(ui::call)
                } else {
                    syn::parse_quote!(ui::callback)
                };
                return Ok(Some(Runtime::call(emitter_ref, &strict_call)?));
            }
            let value = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
            let marker = if last == "call" {
                "__call"
            } else {
                "__host_callback"
            };
            return Ok(Some((format!("{{ {marker} = {value} }}"), Ty::VALUE)));
        }
        if ui_import && last == "node" && !args.is_empty() {
            let kind_expr = arg(&args, 0, call)?;
            let kind = Runtime::expr(emitter_ref, kind_expr)?.0;
            let props = match args.get(1) {
                Some(props) => Runtime::props_arg(emitter_ref, props)?,
                None => ("{}".to_owned(), Ty::TABLE),
            };
            let props = if Runtime::strict(emitter_ref) {
                Runtime::hold_props(emitter_ref, props)
            } else {
                props
            };
            let children = match args.get(2) {
                Some(children) => {
                    let children = strip_reference(children);
                    if matches!(children, Expr::Call(call) if is_vec_new(call))
                        || matches!(children, Expr::Macro(mac) if macro_name(mac) == "vec"
                            && parse_vec(mac).is_ok_and(|items| items.is_empty()))
                    {
                        empty_array()
                    } else {
                        Runtime::expr(emitter_ref, children)?.0
                    }
                }
                None => empty_array(),
            };
            return Ok(Some(Runtime::dynamic_ui_node(
                emitter_ref,
                kind_expr,
                kind,
                props,
                children,
                call.span(),
            )?));
        }
        let numeric = ["f64", "f32", "i64", "u64", "usize", "i32", "u32"];
        if (name.ends_with("::max") || name.ends_with("::min"))
            && numeric
                .iter()
                .any(|kind| name.starts_with(&format!("{kind}::")))
            && args.len() == 2
        {
            let left = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
            let right = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
            let function = if name.ends_with("::max") {
                "max"
            } else {
                "min"
            };
            let text = if name.starts_with("f64::") || name.starts_with("f32::")
            {
                format!(
                    "(function() local __a, __b = {left}, {right}; if __a ~= __a then return __b end; if __b ~= __b then return __a end; return math.{function}(__a, __b) end)()"
                )
            } else {
                format!("math.{function}({left}, {right})")
            };
            let ty = if name.starts_with("f64::") || name.starts_with("f32::") {
                Ty::FLOAT
            } else {
                Ty::INT
            };
            return Ok(Some((text, ty)));
        }
        Ok(None)
    }

    pub(crate) fn block_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(String, Ty), Error> {
        let value = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {value} = nil"));
        Runtime::line(emitter_ref, "do");
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_scope(emitter_ref);
        let result = match block.stmts.split_last() {
            Some((last, rest)) => {
                for stmt in rest {
                    Runtime::stmt(emitter_ref, stmt)?;
                }
                match last {
                    Stmt::Expr(expr, _) => Runtime::expr(emitter_ref, expr),
                    _ => Ok(("nil".to_owned(), Ty::VALUE)),
                }
            }
            None => Ok(("nil".to_owned(), Ty::VALUE)),
        };
        let (text, ty) = result?;
        let chars = Runtime::is_chars(emitter_ref, &text);
        let shapes = emitter_ref.tuple_expr_shapes.get(&text).cloned();
        let tuple_types = emitter_ref.tuple_types.get(&text).cloned();
        if !text.is_empty() {
            Runtime::line(emitter_ref, &format!("{value} = {text}"));
        }
        if let Some(shapes) = shapes {
            emitter_ref.tuple_expr_shapes.insert(value.clone(), shapes);
        }
        if let Some(types) = tuple_types {
            emitter_ref.tuple_types.insert(value.clone(), types);
        }
        if let Some(Stmt::Expr(tail, _)) = block.stmts.last() {
            let start = tail.span().start();
            let key = (emitter_ref.module.clone(), start.line, start.column);
            if let Some(id) = Runtime::typed_action_id(emitter_ref, tail) {
                emitter_ref.block_action_ids.insert(key.clone(), id);
            }
            if let Some(id) = Runtime::typed_callback_id(emitter_ref, tail) {
                emitter_ref.block_callback_ids.insert(key, id);
            }
        }
        Runtime::pop_scope(emitter_ref);
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        if chars {
            Runtime::mark_chars(emitter_ref, &value);
        }
        Ok((value, ty))
    }

    /// The declared type behind a place expression, for statics, struct
    /// fields, and calls whose signatures the program resolves. Anything
    /// else returns `None` and stays unproven.
    pub(crate) fn place_type_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<Type> {
        match strip_reference(expr) {
            Expr::Path(path) => {
                let segments = path_segments(&path.path)?;
                if segments.len() == 1
                    && Runtime::lookup(emitter_ref, &segments[0]).is_some()
                {
                    return None;
                }
                let (_, item) = emitter_ref
                    .program
                    .resolve_static(&emitter_ref.module, &segments)?;
                Some((*item.ty).clone())
            }
            Expr::Field(field) => {
                let Member::Named(member) = &field.member else {
                    return None;
                };
                let class =
                    Runtime::receiver_class_rt(emitter_ref, &field.base)?;
                let def = emitter_ref
                    .program
                    .struct_def(&emitter_ref.module, &class)?;
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member.to_string())
                    .map(|(_, ty)| ty.clone())
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::place_type_rt(emitter_ref, &unary.expr)
            }
            Expr::Call(call) => {
                let Expr::Path(path) = &*call.func else {
                    return None;
                };
                let segments = path_segments(&path.path)?;
                let resolved = emitter_ref
                    .program
                    .resolve(&emitter_ref.module, &segments)?;
                match &resolved.function.sig.output {
                    syn::ReturnType::Type(_, ty) => Some((**ty).clone()),
                    syn::ReturnType::Default => None,
                }
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "get_or_init"
                ) =>
            {
                let ty = Runtime::place_type_rt(emitter_ref, &call.receiver)?;
                let (head, args) = type_head(&ty)?;
                if matches!(head.as_str(), "OnceLock" | "LazyLock") {
                    args.into_iter().next()
                } else {
                    None
                }
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "as_ref"
                        | "as_deref"
                        | "deref"
                        | "borrow"
                        | "borrow_mut"
                        | "as_mut"
                ) =>
            {
                let ty = Runtime::place_type_rt(emitter_ref, &call.receiver)?;
                match type_head(&ty) {
                    Some((head, args))
                        if matches!(head.as_str(), "Option" | "Result") =>
                    {
                        args.into_iter().next()
                    }
                    _ => Some(ty),
                }
            }
            _ => None,
        }
    }

    /// The wrapped struct type a lock place proves once a guard is taken:
    /// `Mutex<T>` and `RwLock<T>` prove `T`, and a once or lazy slot of a
    /// lock proves the lock's contents.
    pub(crate) fn lock_inner_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
    ) -> Option<String> {
        let (head, args) = type_head(ty)?;
        match head.as_str() {
            "Mutex" | "RwLock" => args
                .first()
                .and_then(|arg| Runtime::declared_class(emitter_ref, arg)),
            "OnceLock" | "LazyLock" => args
                .first()
                .and_then(|arg| Runtime::lock_inner_rt(emitter_ref, arg)),
            _ => None,
        }
    }

    pub(crate) fn lock_place_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        place: &Expr,
    ) -> Option<String> {
        let ty = Runtime::place_type_rt(emitter_ref, place)?;
        Runtime::lock_inner_rt(emitter_ref, &ty)
    }

    pub(crate) fn cast_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        cast: &syn::ExprCast,
    ) -> Result<(String, Ty), Error> {
        let (text, _) = Runtime::expr(emitter_ref, &cast.expr)?;
        Ok((text, type_hint(&cast.ty)))
    }

    pub(crate) fn try_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        let (text, ty) = Runtime::expr(emitter_ref, expr)?;
        let name = Runtime::temp(emitter_ref);
        if ty.result {
            let error = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {name}, {error} = {text}"),
            );
            if emitter_ref.helper_result {
                Runtime::line(
                    emitter_ref,
                    &format!("if {error} ~= nil then return nil, {error} end"),
                );
            } else {
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {error} ~= nil then error(tostring({error})) end"
                    ),
                );
            }
        } else {
            Runtime::line(emitter_ref, &format!("local {name} = {text}"));
            if ty.optional {
                let bare = if emitter_ref.helper_pair {
                    "return nil, nil"
                } else if emitter_ref.helper_result {
                    "return nil"
                } else {
                    "return"
                };
                Runtime::line(
                    emitter_ref,
                    &format!("if {name} == nil then {bare} end"),
                );
            }
        }
        Ok((
            name,
            Ty {
                optional: false,
                result: false,
                ..ty
            },
        ))
    }

    /// A closure body whose only statement is a call to a unit helper stays a
    /// statement; anything else is an expression.
    pub(crate) fn value_or_statement_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && !is_ops_push(emitter_ref, call)
            && let Some(helper) = Runtime::helper(emitter_ref, call)
            && matches!(return_kind(&helper.function)?, Returns::Unit)
        {
            let bindings = Runtime::bindings(emitter_ref, &helper, call)?;
            Runtime::inline_resolved(
                emitter_ref,
                helper,
                Inline::Statement,
                call.span(),
                bindings,
            )?;
            return Ok((String::new(), Ty::VOID));
        }
        Runtime::expr(emitter_ref, expr)
    }

    pub(crate) fn emit_chain_parts_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        parts: &[&Expr],
    ) -> Result<(), Error> {
        let Some((part, rest)) = parts.split_first() else {
            Runtime::line(emitter_ref, "return true");
            return Ok(());
        };
        let (condition, bindings) = match part {
            Expr::Let(item) => {
                let (condition, bindings, ty) =
                    Runtime::let_condition_pair(emitter_ref, item)?;
                for (name, _) in &bindings {
                    let binding =
                        Runtime::binding_ty(emitter_ref, &item.pat, name, ty);
                    Runtime::record_let_save(emitter_ref, name);
                    Runtime::push(emitter_ref, name, binding);
                }
                (condition, bindings)
            }
            other => (Runtime::expr(emitter_ref, other)?.0, Vec::new()),
        };
        Runtime::line(emitter_ref, &format!("if {condition} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        for (name, text) in bindings {
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("{lua} = {text}"));
        }
        Runtime::emit_chain_parts_rt(emitter_ref, rest)?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    pub(crate) fn chain_condition_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        binary: &ExprBinary,
    ) -> Result<(String, Ty), Error> {
        let mut parts = Vec::new();
        let owned = Expr::Binary(binary.clone());
        collect_and(&owned, &mut parts);
        for part in &parts {
            if let Expr::Let(item) = part {
                let mut names = Vec::new();
                pattern_binding_names(&item.pat, &mut names);
                for name in names {
                    if Runtime::lookup(emitter_ref, &name).is_some() {
                        return Err(Error::at(
                            binary.span(),
                            "let-chain bindings cannot shadow an outer local",
                        ));
                    }
                    let lua = Runtime::bind_name(emitter_ref, &name);
                    Runtime::line(emitter_ref, &format!("local {lua} = nil"));
                }
            }
        }
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        emitter_ref.indent = 0;
        Runtime::emit_chain_parts_rt(emitter_ref, &parts)?;
        Runtime::line(emitter_ref, "return false");
        let body = std::mem::replace(&mut emitter_ref.out, saved_out);
        emitter_ref.indent = saved_indent;
        Ok((format!("(function()\n{body}end)()"), Ty::BOOL))
    }

    pub(crate) fn receiver_is_chars_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => path.path.get_ident().is_some_and(|ident| {
                Runtime::is_chars(
                    emitter_ref,
                    &Runtime::local_name(emitter_ref, &ident.to_string()),
                )
            }),
            Expr::MethodCall(call) if call.method == "chars" => true,
            Expr::MethodCall(call) => {
                matches!(call.method.to_string().as_str(), "skip" | "take")
                    && Runtime::receiver_is_chars_rt(
                        emitter_ref,
                        &call.receiver,
                    )
            }
            _ => false,
        }
    }

    pub(crate) fn bind_closure_pattern_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        pattern: &Pat,
        value: &str,
        ty: Option<Ty>,
    ) -> Result<(), Error> {
        match pattern {
            Pat::Ident(pattern) => {
                let name = pattern.ident.to_string();
                let lua = Runtime::bind_name(emitter_ref, &name);
                Runtime::line(emitter_ref, &format!("local {lua} = {value}"));
                Runtime::push(emitter_ref, &name, ty.unwrap_or(Ty::VALUE));
                Runtime::clear_place_alias(emitter_ref, &name);
                Ok(())
            }
            Pat::Wild(_) => Ok(()),
            Pat::Reference(reference) => Runtime::bind_closure_pattern_rt(
                emitter_ref,
                &reference.pat,
                value,
                ty,
            ),
            Pat::Paren(paren) => Runtime::bind_closure_pattern_rt(
                emitter_ref,
                &paren.pat,
                value,
                ty,
            ),
            Pat::Type(typed) => Runtime::bind_closure_pattern_rt(
                emitter_ref,
                &typed.pat,
                value,
                ty,
            ),
            Pat::Tuple(tuple) => {
                for (index, element) in tuple.elems.iter().enumerate() {
                    let item = ty.map(|outer| match outer.element {
                        Some(base) if index == 0 => Ty::new(base),
                        Some(_) => Ty::VALUE,
                        None => outer,
                    });
                    let source = if value.starts_with('{') {
                        format!("({value})")
                    } else {
                        value.to_owned()
                    };
                    Runtime::bind_closure_pattern_rt(
                        emitter_ref,
                        element,
                        &format!("{source}[{}]", index + 1),
                        item,
                    )?;
                }
                Ok(())
            }
            other => Err(Error::at(
                other.span(),
                "closure parameters must be plain identifiers or tuples",
            )),
        }
    }
}

pub(super) fn is_config_expr(expr: &Expr) -> bool {
    let Expr::Field(field) = strip_reference(expr) else {
        return false;
    };
    matches!(&field.member, Member::Named(name) if name == "config")
        && matches!(&*field.base, Expr::Path(_))
}

pub(super) fn path_ident(expr: &Expr) -> Option<String> {
    let Expr::Path(path) = expr else {
        return None;
    };
    path.path.get_ident().map(ToString::to_string)
}

fn compare_operator(operator: &BinOp) -> Option<&'static str> {
    match operator {
        BinOp::Eq(_) => Some("=="),
        BinOp::Ne(_) => Some("~="),
        BinOp::Lt(_) => Some("<"),
        BinOp::Le(_) => Some("<="),
        BinOp::Gt(_) => Some(">"),
        BinOp::Ge(_) => Some(">="),
        BinOp::And(_) => Some("and"),
        BinOp::Or(_) => Some("or"),
        _ => None,
    }
}

/// `Ord for Path` compares components, so `<` on two paths is not a byte
/// comparison.
fn path_compare(left: &str, right: &str) -> String {
    format!(
        "(function() local __left, __right = {left}, {right}; __left = string.gsub(__left, \"//+\", \"/\"); __right = string.gsub(__right, \"//+\", \"/\"); while #__left > 1 and string.sub(__left, -1) == \"/\" do __left = string.sub(__left, 1, -2) end; while #__right > 1 and string.sub(__right, -1) == \"/\" do __right = string.sub(__right, 1, -2) end; local __left_root = string.sub(__left, 1, 1) == \"/\"; local __right_root = string.sub(__right, 1, 1) == \"/\"; if __left_root ~= __right_root then return __left_root and -1 or 1 end; local __lefts, __rights = {{}}, {{}}; for __part in string.gmatch(__left, \"[^/]+\") do __lefts[#__lefts + 1] = __part end; for __part in string.gmatch(__right, \"[^/]+\") do __rights[#__rights + 1] = __part end; local __index = 1; while true do local __a, __b = __lefts[__index], __rights[__index]; if __a == nil and __b == nil then return 0 end; if __a == nil then return -1 end; if __b == nil then return 1 end; if __a ~= __b then if __a < __b then return -1 end; return 1 end; __index = __index + 1 end end)()"
    )
}

/// `Ord for Path` compares components, so ordering on two paths is not a byte
/// comparison. Equality stays the string equality of the same bytes.
fn path_ordering(operator: &BinOp) -> Option<&'static str> {
    match operator {
        BinOp::Lt(_) => Some("<"),
        BinOp::Le(_) => Some("<="),
        BinOp::Gt(_) => Some(">"),
        BinOp::Ge(_) => Some(">="),
        _ => None,
    }
}

fn compound_operator(operator: &BinOp) -> Option<&'static str> {
    match operator {
        BinOp::AddAssign(_) => Some("+="),
        BinOp::SubAssign(_) => Some("-="),
        BinOp::MulAssign(_) => Some("*="),
        _ => None,
    }
}

fn numeric(left: &Ty, right: &Ty) -> Ty {
    if left.base == Base::Float || right.base == Base::Float {
        Ty::FLOAT
    } else {
        Ty::INT
    }
}

pub(super) fn wider(left: Ty, right: Ty) -> Ty {
    let null = left.null || right.null;
    let mut ty = if left.base == right.base {
        left
    } else if left.is_numeric() && right.is_numeric() {
        Ty::FLOAT
    } else {
        Ty::VALUE
    };
    ty.null = null;
    ty.absent = left.absent && right.absent;
    ty.optional = left.optional || right.optional;
    ty
}

pub(super) fn path_last_name(expr: &Expr) -> Option<String> {
    let Expr::Path(path) = expr else {
        return None;
    };
    let segments = path
        .path
        .segments
        .iter()
        .map(|segment| segment.ident.to_string())
        .collect::<Vec<_>>();
    if segments.is_empty() {
        None
    } else {
        Some(segments.join("::"))
    }
}

/// `Default::default` passed as a callback, so the type comes from the caller.
pub(super) fn is_default_path(expr: &Expr) -> bool {
    matches!(expr, Expr::Path(_))
        && path_last_name(expr).as_deref() == Some("Default::default")
}

/// `Default::default()` called without a type the emitter can read.
pub(super) fn is_default_call(expr: &Expr) -> bool {
    matches!(
        expr,
        Expr::Call(call)
            if call.args.is_empty()
                && path_last_name(&call.func).as_deref()
                    == Some("Default::default")
    )
}

pub(super) fn bare_default_error(span: proc_macro2::Span) -> Error {
    Error::at(
        span,
        "`Default::default()` needs a known type annotation to pick its literal",
    )
}

pub(super) fn is_ok_call(call: &ExprCall) -> bool {
    path_last_name(&call.func).as_deref() == Some("Ok")
}

pub(super) fn is_err_call(call: &ExprCall) -> bool {
    path_last_name(&call.func).as_deref() == Some("Err")
}

pub(super) fn is_vec_new(call: &ExprCall) -> bool {
    path_last_name(&call.func).as_deref() == Some("Vec::new")
}

pub(super) fn multi_return(expr: &Expr) -> bool {
    match expr {
        Expr::MethodCall(call) => {
            call.method.to_string().ends_with("_result")
                || matches!(
                    call.method.to_string().as_str(),
                    "query_pair" | "query_response"
                )
        }
        Expr::Call(call) => path_last_name(&call.func)
            .is_some_and(|name| name.ends_with("_result")),
        _ => false,
    }
}

pub(super) fn arg<'a>(
    args: &[&'a Expr],
    index: usize,
    call: &impl Spanned,
) -> Result<&'a Expr, Error> {
    args.get(index).copied().ok_or_else(|| {
        Error::at(call.span(), format!("missing argument {index}"))
    })
}

pub(super) fn expr_string(expr: &Expr) -> Result<String, Error> {
    let Expr::Lit(ExprLit {
        lit: Lit::Str(value),
        ..
    }) = expr
    else {
        return Err(Error::at(expr.span(), "expected a string literal"));
    };
    Ok(value.value())
}

pub(super) fn unquote(value: &str) -> String {
    value.trim_matches('"').to_owned()
}

pub(super) fn lua_key(key: &str) -> String {
    if is_identifier(key) && !is_luau_keyword(key) {
        key.to_owned()
    } else {
        format!("[{}]", quote(key))
    }
}

/// A field access on `base` for a name that may not be a bare identifier.
pub(super) fn lua_member(base: &str, key: &str) -> String {
    let name = lua_key(key);
    if name.starts_with('[') {
        format!("{base}{name}")
    } else {
        format!("{base}.{name}")
    }
}

/// Receivers a range index may copy without widening the proven-list step.
/// A literal is built fresh, and a read-only method runs once for the copy.
fn slice_receiver_allowed(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Array(_) => true,
        Expr::Macro(item) => macro_name(item) == "vec",
        Expr::MethodCall(call) => matches!(
            call.method.to_string().as_str(),
            "as_array"
                | "as_slice"
                | "clone"
                | "cloned"
                | "collect"
                | "copied"
                | "flatten"
                | "into_iter"
                | "into_vec"
                | "iter"
                | "rev"
                | "skip"
                | "split"
                | "take"
                | "to_owned"
                | "to_vec"
                | "unwrap"
                | "values"
        ),
        _ => false,
    }
}

/// Std paths used as function values, with the same semantics as their
/// direct calls. Generic paths such as Option::as_ref and Clone::clone
/// stay rejected.
fn std_fn_value(
    segments: &[String],
    uses_array_shape: &mut bool,
) -> Option<(String, Ty)> {
    let owner = segments.get(segments.len().wrapping_sub(2))?;
    let last = segments.last()?;
    let found = match (owner.as_str(), last.as_str()) {
        ("Number", "from_f64") => (
            "(function(__value) if __value == __value and __value ~= math.huge and __value ~= -math.huge then return __value end end)"
                .to_owned(),
            Ty::OPT_FLOAT,
        ),
        ("Value", "from") => (
            "(function(__value) return __value end)".to_owned(),
            Ty::VALUE,
        ),
        ("Value", "as_array_mut") => {
            *uses_array_shape = true;
            (
                "(function(__value) if is_array(__value) then return __value end end)"
                    .to_owned(),
                Ty::OPT_LIST,
            )
        }
        ("Value", "as_object_mut") => {
            *uses_array_shape = true;
            (
                "(function(__value) if type(__value) == \"table\" and not is_array(__value) then return __value end end)"
                    .to_owned(),
                Ty::OPT_VALUE,
            )
        }
        ("Instant", "now") => (
            "(function() return noctalia.nowMs() end)".to_owned(),
            Ty::INT,
        ),
        ("u8" | "char", name) => {
            let predicate = ascii_predicate(name)?;
            (
                format!(
                    "(function(__value) local __byte = __value; if type(__byte) == \"string\" then __byte = string.byte(__byte, 1) or -1 end; return {predicate} end)"
                ),
                Ty::BOOL,
            )
        }
        _ => return None,
    };
    Some(found)
}

/// Inherent `str` and `String` methods used as function values, such as
/// `section.map(str::trim)`. Only receiver-only methods whose method-call
/// lowering is a single Luau expression belong here. The closure applies
/// that same expression to its argument. A local type named `String`
/// with its own method wins through the associated-function path below,
/// so callers check `resolve_method` before using this table.
/// `trim` composes the `trim_start` and `trim_end` gsub lowerings
/// because the Luau `string` library has no `trim` function.
fn str_method_fn_value(segments: &[String]) -> Option<(String, Ty)> {
    let method = str_method_name(segments)?;
    let (body, ty) = match method {
        "trim" => (
            "(string.gsub(string.gsub(__value, \"^%s+\", \"\"), \"%s+$\", \"\"))",
            Ty::STR,
        ),
        "trim_start" => ("(string.gsub(__value, \"^%s+\", \"\"))", Ty::STR),
        "trim_end" => ("(string.gsub(__value, \"%s+$\", \"\"))", Ty::STR),
        "to_ascii_lowercase" => ("string.lower(__value)", Ty::STR),
        "to_ascii_uppercase" => ("string.upper(__value)", Ty::STR),
        "as_bytes" => ("__value", Ty::BYTES),
        "len" => ("#__value", Ty::INT),
        _ => return None,
    };
    Some((format!("(function(__value) return {body} end)"), ty))
}

/// The method name when `segments` is a proven inherent `str` or
/// `String` method path from the table above.
fn str_owner(segments: &[String]) -> Option<&str> {
    if segments.len() < 2 {
        return None;
    }
    let (prefix, tail) = segments.split_at(segments.len() - 2);
    let owner = tail[0].as_str();
    let proven_prefix = match owner {
        "str" => {
            prefix.is_empty()
                || (prefix.len() == 1
                    && matches!(prefix[0].as_str(), "std" | "core"))
        }
        "String" => match prefix {
            [] => true,
            [first] => matches!(first.as_str(), "std" | "core" | "alloc"),
            [first, second] => {
                matches!(first.as_str(), "std" | "core" | "alloc")
                    && second == "string"
            }
            _ => false,
        },
        _ => false,
    };
    proven_prefix.then_some(owner)
}

/// The method name when `segments` is a proven inherent `str` or
/// `String` method path from the table above.
fn str_method_name(segments: &[String]) -> Option<&str> {
    str_owner(segments)?;
    let method = segments.last()?.as_str();
    match method {
        "trim" | "trim_start" | "trim_end" | "to_ascii_lowercase"
        | "to_ascii_uppercase" | "as_bytes" | "len" => Some(method),
        _ => None,
    }
}

/// Display name when `expr` is a proven `str` or `String` method used as
/// a function value. Its identity is a fresh closure in Luau, so callers
/// that would observe it (equality, formatting) must fail closed.
pub(super) fn str_method_pointer(expr: &Expr) -> Option<String> {
    let Expr::Path(path) = strip_reference(expr) else {
        return None;
    };
    if path.qself.is_some() {
        return None;
    }
    // Cheap owner pre-check so ordinary paths cost no allocation. This
    // runs for every equality operand and format argument.
    let owner = path.path.segments.iter().nth_back(1)?;
    if owner.ident != "str" && owner.ident != "String" {
        return None;
    }
    let segments = path_segments(&path.path)?;
    str_method_name(&segments)?;
    Some(segments.join("::"))
}

fn ascii_predicate(name: &str) -> Option<String> {
    let byte = "__byte";
    let between =
        |low: u32, high: u32| format!("({byte} >= {low} and {byte} <= {high})");
    let any = |parts: &[String]| parts.join(" or ");
    Some(match name {
        "is_ascii_digit" => between(48, 57),
        "is_ascii_hexdigit" => {
            any(&[between(48, 57), between(65, 70), between(97, 102)])
        }
        "is_ascii_lowercase" => between(97, 122),
        "is_ascii_uppercase" => between(65, 90),
        "is_ascii_alphabetic" => any(&[between(65, 90), between(97, 122)]),
        "is_ascii_alphanumeric" => {
            any(&[between(48, 57), between(65, 90), between(97, 122)])
        }
        "is_ascii_whitespace" => {
            format!(
                "({byte} == 32 or {byte} == 9 or {byte} == 10 or {byte} == 12 or {byte} == 13)"
            )
        }
        "is_ascii_control" => format!("({byte} < 32 or {byte} == 127)"),
        "is_ascii_graphic" => between(33, 126),
        "is_ascii_punctuation" => format!(
            "({} and not {})",
            between(33, 126),
            any(&[between(48, 57), between(65, 90), between(97, 122)])
        ),
        _ => return None,
    })
}

/// Whether an arm tail produces an Ok or Err pair, through block, if, and
/// match tails. A `return Ok` tail is not a pair here: it exits correctly.
fn expr_is_result_pair(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Call(call) => is_ok_call(call) || is_err_call(call),
        Expr::Block(block) => block_is_result_pair(&block.block),
        Expr::If(item) => {
            block_is_result_pair(&item.then_branch)
                || item
                    .else_branch
                    .as_ref()
                    .is_some_and(|(_, branch)| expr_is_result_pair(branch))
        }
        Expr::Match(item) => {
            item.arms.iter().any(|arm| expr_is_result_pair(&arm.body))
        }
        _ => false,
    }
}

fn block_is_result_pair(block: &syn::Block) -> bool {
    block.stmts.last().is_some_and(
        |stmt| matches!(stmt, Stmt::Expr(expr, _) if expr_is_result_pair(expr)),
    )
}

/// The head name and type arguments of a path type, looking through
/// references and parentheses. Tuple and other non-path types prove no
/// head name.
pub(super) fn type_head(ty: &Type) -> Option<(String, Vec<Type>)> {
    match ty {
        Type::Reference(reference) => type_head(&reference.elem),
        Type::Paren(paren) => type_head(&paren.elem),
        Type::Group(group) => type_head(&group.elem),
        Type::Path(path) => {
            let segment = path.path.segments.last()?;
            let args = match &segment.arguments {
                PathArguments::AngleBracketed(arguments) => arguments
                    .args
                    .iter()
                    .filter_map(|arg| match arg {
                        syn::GenericArgument::Type(inner) => {
                            Some(inner.clone())
                        }
                        _ => None,
                    })
                    .collect(),
                _ => Vec::new(),
            };
            Some((segment.ident.to_string(), args))
        }
        _ => None,
    }
}
pub(super) fn strip_reference(expr: &Expr) -> &Expr {
    match expr {
        Expr::Reference(reference) => strip_reference(&reference.expr),
        Expr::Paren(paren) => strip_reference(&paren.expr),
        Expr::Group(group) => strip_reference(&group.expr),
        other => other,
    }
}

fn match_returns_string(item: &syn::ExprMatch) -> bool {
    !item.arms.is_empty()
        && item.arms.iter().all(|arm| {
            let expr = match &*arm.body {
                Expr::Block(block) => {
                    block.block.stmts.last().and_then(|stmt| {
                        if let Stmt::Expr(expr, _) = stmt {
                            Some(expr)
                        } else {
                            None
                        }
                    })
                }
                other => Some(other),
            };
            expr.is_some_and(|expr| match strip_reference(expr) {
                Expr::Lit(ExprLit {
                    lit: Lit::Str(_), ..
                }) => true,
                Expr::MethodCall(call) => {
                    matches!(
                        call.method.to_string().as_str(),
                        "to_owned" | "to_string"
                    )
                }
                Expr::Macro(mac) => macro_name(mac) == "format",
                Expr::Call(call) => {
                    path_last_name(&call.func).as_deref() == Some("String::new")
                }
                _ => false,
            })
        })
}

fn collect_and<'a>(expr: &'a Expr, parts: &mut Vec<&'a Expr>) {
    if let Expr::Binary(binary) = expr
        && matches!(binary.op, BinOp::And(_))
    {
        collect_and(&binary.left, parts);
        collect_and(&binary.right, parts);
    } else {
        parts.push(expr);
    }
}

fn and_let_count(expr: &Expr) -> usize {
    let mut parts = Vec::new();
    collect_and(expr, &mut parts);
    parts
        .iter()
        .filter(|part| matches!(part, Expr::Let(_)))
        .count()
}

fn pattern_binding_names(pattern: &Pat, names: &mut Vec<String>) {
    match pattern {
        Pat::Ident(ident) => names.push(ident.ident.to_string()),
        Pat::Tuple(tuple) => {
            for element in &tuple.elems {
                pattern_binding_names(element, names);
            }
        }
        Pat::TupleStruct(item) => {
            for element in &item.elems {
                pattern_binding_names(element, names);
            }
        }
        Pat::Paren(paren) => pattern_binding_names(&paren.pat, names),
        Pat::Type(typed) => pattern_binding_names(&typed.pat, names),
        Pat::Reference(reference) => {
            pattern_binding_names(&reference.pat, names)
        }
        Pat::Or(or) => {
            if let Some(first) = or.cases.first() {
                pattern_binding_names(first, names);
            }
        }
        Pat::Struct(item) => {
            for field in &item.fields {
                pattern_binding_names(&field.pat, names);
            }
        }
        _ => {}
    }
}

/// Finds a `?` or `return` that would leave the enclosing helper. A return
/// inside a nested closure belongs to that closure, so the walk stops there.
#[derive(Default)]
pub(crate) struct Escape {
    span: Option<proc_macro2::Span>,
}

impl Escape {
    /// A value-position match lowers to a function, so any `?` in the
    /// scrutinee, a guard, or an arm would leave that function instead of the
    /// helper.
    fn match_value(&mut self, item: &syn::ExprMatch) {
        self.expr(&item.expr);
        for arm in &item.arms {
            if let Pat::Guard(guard) = &arm.pat {
                self.expr(&guard.guard);
            }
            self.expr(&arm.body);
        }
    }

    fn expr(&mut self, expr: &Expr) {
        if self.span.is_some() {
            return;
        }
        match expr {
            Expr::Try(item) => {
                self.span = Some(item.span());
            }
            Expr::Return(item) => {
                self.span = Some(item.span());
            }
            Expr::Closure(_) => {}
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
            Expr::Macro(item) => self.mac(item),
            Expr::While(item) => {
                self.expr(&item.cond);
                self.block(&item.body);
            }
            Expr::Loop(item) => self.block(&item.body),
            Expr::Paren(item) => self.expr(&item.expr),
            Expr::Group(item) => self.expr(&item.expr),
            Expr::Binary(item) => {
                self.expr(&item.left);
                self.expr(&item.right);
            }
            Expr::Unary(item) => self.expr(&item.expr),
            Expr::Call(item) => {
                self.expr(&item.func);
                for argument in &item.args {
                    self.expr(argument);
                }
            }
            Expr::MethodCall(item) => {
                self.expr(&item.receiver);
                for argument in &item.args {
                    self.expr(argument);
                }
            }
            Expr::Field(item) => self.expr(&item.base),
            Expr::Index(item) => {
                self.expr(&item.expr);
                self.expr(&item.index);
            }
            Expr::Reference(item) => self.expr(&item.expr),
            Expr::Cast(item) => self.expr(&item.expr),
            Expr::Range(item) => {
                if let Some(start) = &item.start {
                    self.expr(start);
                }
                if let Some(end) = &item.end {
                    self.expr(end);
                }
            }
            Expr::Repeat(item) => {
                self.expr(&item.expr);
                self.expr(&item.len);
            }
            Expr::Assign(item) => {
                self.expr(&item.left);
                self.expr(&item.right);
            }
            Expr::Let(item) => self.expr(&item.expr),
            Expr::Struct(item) => {
                for field in &item.fields {
                    self.expr(&field.expr);
                }
                if let Some(rest) = &item.rest {
                    self.expr(rest);
                }
            }
            Expr::Tuple(item) => {
                for element in &item.elems {
                    self.expr(element);
                }
            }
            Expr::Array(item) => {
                for element in &item.elems {
                    self.expr(element);
                }
            }
            _ => {}
        }
    }

    fn mac(&mut self, item: &syn::ExprMacro) {
        use proc_macro2::{Delimiter, Group, TokenStream, TokenTree};
        let Ok(group) =
            syn::parse2::<Expr>(TokenStream::from(TokenTree::Group(
                Group::new(Delimiter::Parenthesis, item.mac.tokens.clone()),
            )))
        else {
            return;
        };
        self.expr(&group);
    }

    fn block(&mut self, block: &syn::Block) {
        for statement in &block.stmts {
            match statement {
                Stmt::Expr(expr, _) => self.expr(expr),
                Stmt::Local(local) => {
                    if let Some(init) = &local.init {
                        self.expr(&init.expr);
                    }
                }
                _ => {}
            }
        }
    }
}

mod part;
