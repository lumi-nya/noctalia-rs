use super::*;

impl<'a> Emitter<'a> {
    pub(super) fn list(
        &mut self,
        items: &[Expr],
    ) -> Result<(String, Ty), Error> {
        if items.is_empty() {
            return Ok((
                empty_array(),
                Ty {
                    empty: true,
                    ..Ty::LIST
                },
            ));
        }
        let mut values = Vec::new();
        let mut all_bytes = true;
        let mut any_bytes = false;
        let mut only_empty = true;
        let mut depth = 0u8;
        for item in items {
            let (text, item_ty) = self.expr(item)?;
            all_bytes = all_bytes && item_ty.base == Base::Bytes;
            let child = if item_ty.base == Base::Bytes {
                0
            } else if item_ty.base == Base::List && item_ty.element_bytes > 0 {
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
            any_bytes =
                any_bytes || item_ty.base == Base::Bytes || item_ty.bytes;
            if text.is_empty() {
                continue;
            }
            reject_null(
                &text,
                item_ty,
                item.span(),
                "a list literal",
                self.strict(),
                self.proven_present(item),
            )?;
            values.push(text);
        }
        let known = !only_empty && depth != u8::MAX;
        let ty = Ty {
            element: if all_bytes {
                Some(Base::Bytes)
            } else if known && depth > 1 {
                Some(Base::List)
            } else {
                None
            },
            bytes: any_bytes,
            element_bytes: if !known { 0 } else { depth.saturating_add(1) },
            empty: only_empty,
            ..Ty::LIST
        };
        Ok((format!("{{ {} }}", values.join(", ")), ty))
    }

    pub(super) fn expr(&mut self, expr: &Expr) -> Result<(String, Ty), Error> {
        let result = self.expr_inner(expr);
        if let Ok((text, ty)) = &result
            && ty.null
        {
            self.null_texts.insert(text.clone());
        }
        if result.is_ok() {
            self.note_call_effects(expr);
        }
        result
    }

    fn expr_inner(&mut self, expr: &Expr) -> Result<(String, Ty), Error> {
        match expr {
            Expr::Lit(lit) => self.literal(lit),
            Expr::Path(path) => self.path(expr, path),
            Expr::Let(item) => {
                let condition = self.let_condition(item)?;
                Ok((condition, Ty::BOOL))
            }
            Expr::Paren(paren) => self.expr(&paren.expr),
            Expr::Group(group) => self.expr(&group.expr),
            Expr::Reference(reference) => self.expr(&reference.expr),
            Expr::Unary(unary) => self.unary(unary),
            Expr::Binary(binary)
                if matches!(binary.op, BinOp::And(_))
                    && and_let_count(&Expr::Binary(binary.clone())) > 1 =>
            {
                self.chain_condition(binary)
            }
            Expr::Binary(binary) => self.binary(binary),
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
                if Self::adaptor_has_callback(&call.receiver) {
                    return self.method(call);
                }
                let (text, ty) = self.expr(&call.receiver)?;
                if matches!(ty.base, Base::Str | Base::Text) {
                    return Ok((text, ty));
                }
                if self.is_chars(&text) {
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
                let (source, ty) = self.expr(&call.receiver)?;
                if !matches!(ty.base, Base::Str | Base::Text) {
                    return self.method(call);
                }
                let value = self.temp();
                self.line(&format!("local {value} = {source}"));
                let chars = self.temp();
                self.line(&format!(
                    "local {chars} = (function() local __parts = {{}}; for __position, __codepoint in utf8.codes({value}) do __parts[#__parts + 1] = utf8.char(__codepoint) end; __parts.__noctalia_chars = true; __parts.__next = 1; __parts.__byte_cursor = 1; __parts.__source = {value}; return __parts end)()"
                ));
                self.mark_chars(&chars);
                Ok((chars, Ty::LIST))
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "next" | "skip" | "take"
                ) =>
            {
                if !self.receiver_is_chars(&call.receiver) {
                    return self.method(call);
                }
                let text = self.expr(&call.receiver)?.0;
                let args = call.args.iter().collect::<Vec<_>>();
                let method = call.method.to_string();
                let body = if method == "next" {
                    format!(
                        "(function() local __list = {text}; local __position = __list.__next or 1; local __value = __list[__position]; if __value ~= nil then __list.__next = __position + 1; __list.__byte_cursor = (__list.__byte_cursor or 1) + #__value end; return __value end)()"
                    )
                } else {
                    let count = self.expr(arg(&args, 0, call)?)?.0;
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
                let value = self.temp();
                self.line(&format!("local {value} = {body}"));
                if method != "next" {
                    self.mark_chars(&value);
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
                let (text, _) = self.expr(&call.receiver)?;
                if !self.is_chars(&text) {
                    return self.method(call);
                }
                Ok((
                    format!(
                        "string.sub({text}.__source, {text}.__byte_cursor or 1)"
                    ),
                    Ty::STR,
                ))
            }
            Expr::MethodCall(call) => self.method(call),
            Expr::Call(call) => match self.std_call(call)? {
                Some(value) => Ok(value),
                None => self.call(call),
            },
            Expr::Field(field) => self.field(expr, field),
            Expr::Macro(mac) => self.macro_expr(mac),
            Expr::Index(index) => self.index(index),
            Expr::Cast(cast) => self.cast(cast),
            Expr::Try(item) => self.try_expr(&item.expr),
            Expr::Block(block) => {
                self.push_scope();
                self.local_statics.push(HashMap::new());
                // Only this block's own value may supply a pending id, so an
                // id from a nested block cannot survive into the parent.
                self.pending_action_id = None;
                let result = self.block_expr(&block.block);
                // Resolve a trailing handle while its own bindings still
                // exist. A nested block's id never describes this value.
                self.pending_action_id =
                    block.block.stmts.last().and_then(|stmt| match stmt {
                        Stmt::Expr(expr, _) => self.typed_action_id(expr),
                        _ => None,
                    });
                let chars = match &result {
                    Ok((text, _)) => self.is_chars(text),
                    Err(_) => false,
                };
                self.local_statics.pop();
                self.pop_scope();
                if chars && let Ok((text, _)) = &result {
                    self.mark_chars(text);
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
                let (value, _) = self.expr(&repeat.expr)?;
                Ok((format!("{{ {} }}", vec![value; len].join(", ")), Ty::LIST))
            }
            Expr::Closure(item) => self.closure(item),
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
                let saved_out = std::mem::take(&mut self.out);
                let saved_indent = self.indent;
                let saved_target = self.tail_target.clone();
                self.indent = 0;
                self.tail_target = None;
                let result = self.match_stmt(item, true);
                let body = std::mem::replace(&mut self.out, saved_out);
                self.indent = saved_indent;
                self.tail_target = saved_target;
                result?;
                let ty = if match_returns_string(item) {
                    Ty::STR
                } else {
                    Ty::VALUE
                };
                Ok((format!("(function()\n{body}end)()"), ty))
            }
            Expr::Struct(item) => self.struct_expr(item),
            Expr::If(item) => {
                let (chain, else_branch) = if_chain(item);
                if chain
                    .iter()
                    .all(|(condition, _)| self.const_bool(condition).is_some())
                {
                    for (condition, block) in &chain {
                        if self.const_bool(condition) == Some(true) {
                            return self.block_value(block);
                        }
                    }
                    return match else_branch {
                        Some(Expr::Block(block)) => {
                            self.block_value(&block.block)
                        }
                        _ => Ok(("nil".to_owned(), Ty::VALUE)),
                    };
                }
                let name = self.temp();
                self.line(&format!("local {name}"));
                let let_frame = condition_contains_let(&item.cond);
                if let_frame {
                    self.push_let_frame();
                }
                self.condition_depth += 1;
                let condition = match strip_reference(&item.cond) {
                    Expr::Let(condition) => match self.let_condition(condition)
                    {
                        Ok(text) => text,
                        Err(error) => {
                            if let_frame {
                                self.pop_let_frame();
                            }
                            return Err(error);
                        }
                    },
                    other => self.expr(other)?.0,
                };
                self.condition_depth -= 1;
                self.line(&format!("if {condition} then"));
                self.indent = self.indent.saturating_add(1);
                self.push_present_frame();
                for place in positive_present_places(&item.cond) {
                    self.mark_present_cond(&place);
                }
                let then_result = self.block_value(&item.then_branch);
                self.pop_present_frame();
                if let_frame {
                    self.pop_let_frame();
                }
                let (value, then_ty) = then_result?;
                let mut then_chars = self.is_chars(&value);
                let mut then_shapes =
                    self.tuple_expr_shapes.get(&value).cloned();
                let mut then_types = self.tuple_types.get(&value).cloned();
                let mut result = then_ty;
                if !value.is_empty() && then_ty.base != Base::Void {
                    self.line(&format!("{name} = {value}"));
                } else {
                    result = Ty::VALUE;
                }
                self.indent = self.indent.saturating_sub(1);
                if let Some((_, branch)) = &item.else_branch {
                    self.line("else");
                    self.indent = self.indent.saturating_add(1);
                    self.push_present_frame();
                    for place in negative_present_places(&item.cond) {
                        self.mark_present_cond(&place);
                    }
                    let (value, else_ty) = match &**branch {
                        Expr::Block(block) => self.block_value(&block.block)?,
                        other => self.expr(other)?,
                    };
                    self.pop_present_frame();
                    then_chars = then_chars && self.is_chars(&value);
                    let else_shapes =
                        self.tuple_expr_shapes.get(&value).cloned();
                    let else_types = self.tuple_types.get(&value).cloned();
                    if then_shapes != else_shapes || then_types != else_types {
                        then_shapes = None;
                        then_types = None;
                    }
                    result.null = then_ty.null || else_ty.null;
                    result.absent = then_ty.absent && else_ty.absent;
                    result.optional = then_ty.optional || else_ty.optional;
                    if !value.is_empty() && else_ty.base != Base::Void {
                        self.line(&format!("{name} = {value}"));
                    } else {
                        // A branch that produces nothing leaves nil.
                        result = Ty::NULL;
                    }
                    self.indent = self.indent.saturating_sub(1);
                } else {
                    then_chars = false;
                    result.null = true;
                }
                if let (Some(shapes), Some(types)) = (then_shapes, then_types) {
                    self.tuple_expr_shapes.insert(name.clone(), shapes);
                    self.tuple_types.insert(name.clone(), types);
                }
                if then_chars {
                    self.mark_chars(&name);
                }
                self.line("end");
                Ok((name, result))
            }
            Expr::Array(array) => {
                let mut values = Vec::new();
                let mut all_bytes = true;
                let mut any_bytes = false;
                let mut only_empty = true;
                let mut depth = 0u8;
                for item in &array.elems {
                    let (text, item_ty) = self.expr(item)?;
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
                        self.strict(),
                        self.proven_present(item),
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
                    let (text, ty) = self.expr(element)?;
                    all_bytes = all_bytes && ty.base == Base::Bytes;
                    any_bytes = any_bytes || ty.base == Base::Bytes || ty.bytes;
                    types.push(TupleShape::Leaf(ty));
                    values.push(text);
                }
                let text = format!("{{ {} }}", values.join(", "));
                self.tuple_expr_shapes.insert(text.clone(), types.clone());
                self.tuple_types.insert(text.clone(), types);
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

    fn struct_expr(
        &mut self,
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
            self.op_expr(&Expr::Struct(item.clone()))?;
            return Ok((String::new(), Ty::VOID));
        }
        let class = segments.last().cloned().unwrap_or_default();
        let class = if class == "Self" {
            self.self_class.clone().unwrap_or(class)
        } else {
            class
        };
        let mut fields: BTreeMap<String, String> = BTreeMap::new();
        let mut copied = None;
        if let Some(rest) = &item.rest {
            let is_default = matches!(&**rest, Expr::Call(call)
                if path_last_name(&call.func).as_deref() == Some("Default::default"));
            if is_default {
                let def = self
                    .program
                    .struct_def(&self.module, &class)
                    .ok_or_else(|| {
                        Error::at(
                            item.path.span(),
                            format!("unknown struct `{class}`"),
                        )
                    })?;
                for (name, ty) in &def.fields {
                    fields.insert(
                        name.clone(),
                        default_value(self, ty, item.path.span())?,
                    );
                }
            } else {
                let (base, _) = self.expr(rest)?;
                let target = self.temp();
                self.line(&format!("local {target} = {{}}"));
                self.line(&format!(
                    "for __k, __v in pairs({base}) do {target}[__k] = __v end"
                ));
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
            let (value, value_ty) = self.expr(&field.expr)?;
            if let Some(shapes) = self.tuple_expr_shapes.get(&value).cloned() {
                self.tuple_expr_shapes
                    .insert(format!("{class}.{name}"), shapes);
            }
            if value_ty.null {
                null_fields.insert(name.to_string());
            }
            if let Some(target) = &copied {
                self.line(&format!(
                    "{} = {value}",
                    lua_member(target, &name.to_string())
                ));
            } else {
                fields.insert(name.to_string(), value);
            }
        }
        self.pending_class = Some(class);
        if !null_fields.is_empty() {
            self.pending_null_fields = Some(null_fields);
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

    fn block_expr(
        &mut self,
        block: &syn::Block,
    ) -> Result<(String, Ty), Error> {
        let Some((last, rest)) = block.stmts.split_last() else {
            return Ok(("nil".to_owned(), Ty::VALUE));
        };
        if rest.is_empty() {
            return match last {
                Stmt::Expr(expr, _) => self.expr(expr),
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
            self.lookup(name).is_some()
                || self.kw_scopes.iter().any(|scope| scope.contains_key(name))
        });
        if shadows {
            return self.block_value(block);
        }
        for stmt in rest {
            self.stmt(stmt)?;
        }
        match last {
            Stmt::Expr(expr, _) => self.expr(expr),
            _ => Ok(("nil".to_owned(), Ty::VALUE)),
        }
    }
    fn std_call(&mut self, call: &ExprCall) -> Result<OptionalValue, Error> {
        let Some(name) = path_last_name(&call.func) else {
            return Ok(None);
        };
        if !name.contains("::") {
            let found = self.lookup(&name).is_some()
                || self
                    .program
                    .resolve(&self.module, std::slice::from_ref(&name))
                    .is_some();
            if found {
                return Ok(None);
            }
        }
        if let Expr::Path(path) = strip_reference(&call.func)
            && let Some(segments) = path_segments(&path.path)
            && self.program.resolve(&self.module, &segments).is_some()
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
                self.byte_string(argument)?
            } else {
                self.expr(argument)?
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
            self.uses_utf8_check = true;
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
            return Ok(Some((self.expr(arg(&args, 0, call)?)?.0, Ty::VALUE)));
        }
        if name == "std::time::SystemTime::now" && args.is_empty() {
            return Ok(Some(("noctalia.nowMs()".to_owned(), Ty::INT)));
        }
        if self.strict()
            && (name == "ClockBudget::new"
                || name.ends_with("::ClockBudget::new"))
            && args.len() == 1
            && self
                .program
                .struct_def(&self.module, "ClockBudget")
                .is_none()
        {
            let seconds = self.expr(arg(&args, 0, call)?)?.0;
            self.pending_class = Some("ClockBudget".to_owned());
            return Ok(Some((
                format!("(os.clock() + ({seconds}))"),
                Ty::FLOAT,
            )));
        }
        if self.strict()
            && (name == "ClockBudget::expired"
                || name.ends_with("::ClockBudget::expired")
                || name == "ClockBudget::remaining"
                || name.ends_with("::ClockBudget::remaining"))
            && args.len() == 1
            && self
                .program
                .struct_def(&self.module, "ClockBudget")
                .is_none()
        {
            let deadline = self.expr(arg(&args, 0, call)?)?.0;
            self.pending_class = None;
            return Ok(Some(if name.ends_with("ClockBudget::expired") {
                (format!("(os.clock() >= ({deadline}))"), Ty::BOOL)
            } else {
                (
                    format!("(math.max(({deadline}) - os.clock(), 0.0))"),
                    Ty::FLOAT,
                )
            }));
        }
        if self.strict()
            && (name == "Context::new" || name.ends_with("::Context::new"))
            && args.len() == 2
            && matches!(strip_reference(arg(&args, 0, call)?), Expr::Struct(item)
                if item.path.segments.last().is_some_and(|s| s.ident == "Parts"))
            && self.program.struct_def(&self.module, "Context").is_none()
        {
            return Ok(Some(self.expr(arg(&args, 0, call)?)?));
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
            && !self.strict()
            && args.len() == 1
            && matches!(
                strip_reference(arg(&args, 0, call)?),
                Expr::Macro(_) | Expr::Array(_)
            )
        {
            return Ok(Some((self.expr(arg(&args, 0, call)?)?.0, Ty::VALUE)));
        }
        if ui_import && matches!(last, "callback" | "call") && args.len() == 1 {
            if self.strict() {
                let mut strict_call = call.clone();
                strict_call.func = if last == "call" {
                    syn::parse_quote!(ui::call)
                } else {
                    syn::parse_quote!(ui::callback)
                };
                return Ok(Some(self.call(&strict_call)?));
            }
            let value = self.expr(arg(&args, 0, call)?)?.0;
            let marker = if last == "call" {
                "__call"
            } else {
                "__host_callback"
            };
            return Ok(Some((format!("{{ {marker} = {value} }}"), Ty::VALUE)));
        }
        if ui_import && last == "node" && !args.is_empty() {
            let kind_expr = arg(&args, 0, call)?;
            let kind = self.expr(kind_expr)?.0;
            let props = match args.get(1) {
                Some(props) => self.props_arg(props)?,
                None => ("{}".to_owned(), Ty::TABLE),
            };
            let props = if self.strict() {
                self.hold_props(props)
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
                        self.expr(children)?.0
                    }
                }
                None => empty_array(),
            };
            return Ok(Some(self.dynamic_ui_node(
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
            let left = self.expr(arg(&args, 0, call)?)?.0;
            let right = self.expr(arg(&args, 1, call)?)?.0;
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

    fn block_value(
        &mut self,
        block: &syn::Block,
    ) -> Result<(String, Ty), Error> {
        let value = self.temp();
        self.line(&format!("local {value} = nil"));
        self.line("do");
        self.indent = self.indent.saturating_add(1);
        self.push_scope();
        let result = match block.stmts.split_last() {
            Some((last, rest)) => {
                for stmt in rest {
                    self.stmt(stmt)?;
                }
                match last {
                    Stmt::Expr(expr, _) => self.expr(expr),
                    _ => Ok(("nil".to_owned(), Ty::VALUE)),
                }
            }
            None => Ok(("nil".to_owned(), Ty::VALUE)),
        };
        let (text, ty) = result?;
        let chars = self.is_chars(&text);
        let shapes = self.tuple_expr_shapes.get(&text).cloned();
        let tuple_types = self.tuple_types.get(&text).cloned();
        if !text.is_empty() {
            self.line(&format!("{value} = {text}"));
        }
        if let Some(shapes) = shapes {
            self.tuple_expr_shapes.insert(value.clone(), shapes);
        }
        if let Some(types) = tuple_types {
            self.tuple_types.insert(value.clone(), types);
        }
        if let Some(Stmt::Expr(tail, _)) = block.stmts.last() {
            let start = tail.span().start();
            let key = (self.module.clone(), start.line, start.column);
            if let Some(id) = self.typed_action_id(tail) {
                self.block_action_ids.insert(key.clone(), id);
            }
            if let Some(id) = self.typed_callback_id(tail) {
                self.block_callback_ids.insert(key, id);
            }
        }
        self.pop_scope();
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        if chars {
            self.mark_chars(&value);
        }
        Ok((value, ty))
    }

    pub(super) fn literal(
        &mut self,
        lit: &ExprLit,
    ) -> Result<(String, Ty), Error> {
        match &lit.lit {
            Lit::Str(value) => Ok((quote(&value.value()), Ty::STR)),
            Lit::Int(value) => Ok((value.base10_digits().to_owned(), Ty::INT)),
            Lit::Float(value) => {
                Ok((value.base10_digits().to_owned(), Ty::FLOAT))
            }
            Lit::Bool(value) => Ok((
                if value.value { "true" } else { "false" }.to_owned(),
                Ty::BOOL,
            )),
            Lit::Char(value) => {
                Ok((quote(&value.value().to_string()), Ty::STR))
            }
            Lit::Byte(value) => Ok((value.value().to_string(), Ty::INT)),
            Lit::ByteStr(value) => Err(Error::at(
                value.span(),
                "byte strings are not supported by the Luau compiler",
            )),
            other => Err(Error::at(other.span(), "unsupported literal")),
        }
    }

    /// Lowers an associated function used as a value to a closure over its
    /// inlined body. Only plain, non-generic, receiver-free functions with
    /// plain identifier parameters lower. Anything else stays unsupported.
    pub(super) fn assoc_function_value(
        &mut self,
        class: &str,
        name: &str,
    ) -> Result<OptionalValue, Error> {
        let Some((module, function)) =
            self.program.resolve_method(&self.module, class, name)
        else {
            return Ok(None);
        };
        let function = function.clone();
        if !function.sig.generics.params.is_empty()
            || function
                .sig
                .inputs
                .iter()
                .any(|arg| matches!(arg, syn::FnArg::Receiver(_)))
        {
            return Ok(None);
        }
        let returns = return_kind(&function)?;
        if matches!(returns, Returns::VecOps | Returns::Ops) {
            return Ok(None);
        }
        let params = typed_args(&function);
        let mut names = Vec::new();
        for (pattern, ty) in &params {
            let syn::Pat::Ident(pattern) = pattern else {
                return Ok(None);
            };
            if is_context(ty) {
                return Ok(None);
            }
            if let syn::Type::Reference(reference) = &**ty
                && reference.mutability.is_some()
            {
                return Ok(None);
            }
            names.push(pattern.ident.to_string());
        }
        let guard = format!("{module}::{class}::{name}");
        if self.inline_stack.iter().any(|key| key == &guard) {
            return Ok(None);
        }
        let result_return = matches!(
            &function.sig.output,
            syn::ReturnType::Type(_, ty) if is_result(ty)
        );
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        let saved_target = self.tail_target.clone();
        let saved_tail_exits = self.tail_return_exits;
        let saved_deferred = self.deferred;
        let saved_result = self.helper_result;
        let saved_pair = self.helper_pair;
        let saved_value_helper = self.value_helper;
        let saved_pending_class = self.pending_class.clone();
        let saved_pending_null = self.pending_null_fields.clone();
        let saved_class = self.self_class.clone();
        let saved_module = std::mem::replace(&mut self.module, module.clone());
        self.helper_result = result_return;
        self.helper_pair = result_return;
        self.value_helper = matches!(returns, Returns::Value(_));
        self.pending_class = None;
        self.pending_null_fields = None;
        self.inline_stack.push(guard);
        super::methods::push_param_width_scope();
        self.deferred = self.deferred.saturating_add(1);
        self.indent = 0;
        self.tail_target = None;
        self.tail_return_exits = false;
        self.self_class = Some(class.to_owned());
        self.push_scope();
        self.local_statics.push(HashMap::new());
        self.constant_scopes.push(self.module_constants(&module));
        let mut lua_params = Vec::new();
        for ((_, ty), name) in params.iter().zip(names.iter()) {
            let lua = self.bind_name(name);
            self.push(name, type_hint(ty));
            self.mark_byte_slice(name, ty);
            if let Some(width) = super::methods::shape_from_type(ty) {
                super::methods::add_param_width(name, width);
            }
            lua_params.push(lua);
        }
        self.out
            .push_str(&format!("function({})\n", lua_params.join(", ")));
        self.indent = 1;
        let result = match returns {
            Returns::Unit => self.statement_block(&function.block),
            Returns::Value(_) => self.block_inner(&function.block, true),
            Returns::VecOps | Returns::Ops => Ok(()),
        };
        self.indent = 0;
        self.line("end");
        let text = std::mem::replace(&mut self.out, saved_out);
        self.constant_scopes.pop();
        self.local_statics.pop();
        self.pop_scope();
        self.module = saved_module;
        self.self_class = saved_class;
        self.indent = saved_indent;
        self.tail_target = saved_target;
        self.deferred = saved_deferred;
        self.tail_return_exits = saved_tail_exits;
        super::methods::pop_param_width_scope();
        self.helper_result = saved_result;
        self.helper_pair = saved_pair;
        self.value_helper = saved_value_helper;
        self.pending_class = saved_pending_class;
        self.pending_null_fields = saved_pending_null;
        self.inline_stack.pop();
        result?;
        let mut ty = match returns {
            Returns::Value(ty) => ty,
            Returns::VecOps | Returns::Ops | Returns::Unit => Ty::VALUE,
        };
        if let syn::ReturnType::Type(_, output) = &function.sig.output
            && is_result(output)
        {
            ty.result = true;
        }
        Ok(Some((text, ty)))
    }

    pub(super) fn path(
        &mut self,
        expr: &Expr,
        path: &syn::ExprPath,
    ) -> Result<(String, Ty), Error> {
        if path.qself.is_none()
            && path.path.segments.len() > 1
            && let Some(segments) = path_segments(&path.path)
            && let Some(value) =
                self.program.resolve_constant(&self.module, &segments)
            && let Some((text, ty)) = constant(value)
        {
            return Ok((text, ty));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.last().is_some_and(|name| name == "from")
            && segments.iter().any(|name| name == "PathBuf")
        {
            return Ok((
                "(function(__value) return __value end)".to_owned(),
                Ty::VALUE,
            ));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.last().is_some_and(|name| name == "Null")
            && segments.iter().any(|name| name == "Value")
        {
            return Ok(("nil".to_owned(), Ty::NULL));
        }
        if let Some(segments) = path_segments(&path.path)
            && let Some(variant) =
                self.program.enum_variant(&self.module, &segments)
        {
            return Ok((quote(&variant), Ty::STR));
        }
        if let Some(segments) = path_segments(&path.path)
            && let Some(name) = segments.last()
        {
            if let Some(local) = self
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(name))
            {
                return Ok((local.name.clone(), Ty::VALUE));
            }
            let resolved = self
                .program
                .resolve_static(&self.module, &segments)
                .map(|(module, item)| (module, item.ident.to_string()));
            if let Some((module, canonical)) = resolved {
                let def = self.register_static(&module, &canonical)?;
                return Ok((def.name, Ty::VALUE));
            }
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.iter().any(|name| name == "Value")
            && let Some(name) = segments.last()
            && matches!(
                name.as_str(),
                "String" | "Number" | "Bool" | "Array" | "Object"
            )
        {
            return Ok((
                "(function(__value) return __value end)".to_owned(),
                Ty::VALUE,
            ));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.iter().any(|name| name == "Ordering")
            && let Some(last) = segments.last()
            && matches!(
                last.as_str(),
                "Relaxed" | "Acquire" | "Release" | "AcqRel" | "SeqCst"
            )
        {
            return Ok((quote(last), Ty::STR));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.iter().any(|name| name == "Value")
            && let Some((lua_type, ty)) =
                segments.last().and_then(|name| value_accessor(name))
        {
            return Ok((
                format!(
                    "(function(__value) if type(__value) == \"{lua_type}\" then return __value end end)"
                ),
                ty,
            ));
        }
        if let Some(segments) = path_segments(&path.path) {
            let last = segments.last().map_or("", String::as_str);
            match last {
                "MAIN_SEPARATOR" | "MAIN_SEPARATOR_STR" => {
                    return Ok(("\"/\"".to_owned(), Ty::STR));
                }
                "PI" if segments.iter().any(|name| name == "consts") => {
                    return Ok(("math.pi".to_owned(), Ty::FLOAT));
                }
                "INFINITY" if segments.iter().any(|name| name == "f64") => {
                    return Ok(("math.huge".to_owned(), Ty::FLOAT));
                }
                "NEG_INFINITY" if segments.iter().any(|name| name == "f64") => {
                    return Ok(("(-math.huge)".to_owned(), Ty::FLOAT));
                }
                "NAN" if segments.iter().any(|name| name == "f64") => {
                    return Ok(("(0/0)".to_owned(), Ty::FLOAT));
                }
                "to_owned" | "to_string" | "as_slice" | "into_inner" => {
                    return Ok((
                        "(function(__value) return __value end)".to_owned(),
                        Ty::VALUE,
                    ));
                }
                "len"
                    if segments
                        .iter()
                        .any(|name| name == "Vec" || name == "String") =>
                {
                    return Ok((
                        "(function(__value) return #__value end)".to_owned(),
                        Ty::VALUE,
                    ));
                }
                _ => {}
            }
            if let Some(found) = str_method_fn_value(&segments) {
                let owner = &segments[segments.len() - 2];
                let local = owner == "String"
                    && self
                        .program
                        .resolve_method(
                            &self.module,
                            owner,
                            &segments[segments.len() - 1],
                        )
                        .is_some();
                if !local {
                    return Ok(found);
                }
            }
            if segments.first().is_some_and(|name| name == "ui")
                && let Some(kind) = segments.last().and_then(|name| {
                    ui_constructor(&format!("ui::{name}"), self.strict())
                })
            {
                if self.strict() {
                    // The host constructor builds the node. The bridge-shaped
                    // wrapper would bypass the API 57 node table.
                    return Ok((format!("ui.{kind}"), Ty::VALUE));
                }
                return Ok((
                    format!(
                        "(function(__props, __children) return {{ kind = {}, props = __props, children = __children or {{}} }} end)",
                        quote(kind)
                    ),
                    Ty::VALUE,
                ));
            }
        }
        if let Some(segments) = path_segments(&path.path) {
            let last = segments.last().map_or("", String::as_str);
            if let Some(kind) = segments
                .iter()
                .find(|name| name.as_str() == "f64" || name.as_str() == "f32")
                && let Some(value) = float_bound(kind.as_str(), last)
            {
                return Ok((value.to_owned(), Ty::FLOAT));
            }
            if let Some(lua_type) =
                segments.last().and_then(|name| value_predicate(name))
            {
                return Ok((
                    format!(
                        "(function(__value) return type(__value) == \"{lua_type}\" end)"
                    ),
                    Ty::VALUE,
                ));
            }
            if let Some((text, ty)) = constant(expr) {
                return Ok((text, ty));
            }
            if last == "is_empty" {
                return Ok((
                    "(function(__value) return #__value == 0 end)".to_owned(),
                    Ty::VALUE,
                ));
            }
            if last == "is_null" {
                return Ok((
                    "(function(__value) return __value == nil end)".to_owned(),
                    Ty::BOOL,
                ));
            }
            if matches!(
                last,
                "as_str"
                    | "as_bool"
                    | "as_f64"
                    | "as_i64"
                    | "as_u64"
                    | "as_array"
                    | "as_object"
            ) && segments
                .iter()
                .any(|name| matches!(name.as_str(), "Value" | "String" | "str"))
            {
                return Ok((
                    "(function(__value) return __value end)".to_owned(),
                    Ty::VALUE,
                ));
            }
            let math_call = match last {
                "floor" => Some("math.floor"),
                "ceil" => Some("math.ceil"),
                "round" => Some("math.floor(__value + 0.5)"),
                "abs" => Some("math.abs"),
                _ => None,
            };
            if let Some(function) = math_call
                && segments.len() > 1
                && segments.iter().any(|name| {
                    matches!(
                        name.as_str(),
                        "f64" | "f32" | "i64" | "u64" | "usize" | "i32"
                    )
                })
            {
                let body = if function.contains("__value") {
                    function.to_owned()
                } else {
                    format!("{function}(__value)")
                };
                return Ok((
                    format!("(function(__value) return {body} end)"),
                    Ty::VALUE,
                ));
            }
            if matches!(last, "new" | "default")
                && segments.len() > 1
                && container_default(&segments[segments.len() - 2]).is_some()
            {
                let literal = container_default(&segments[segments.len() - 2])
                    .unwrap_or_default();
                return Ok((
                    format!("(function() return {literal} end)"),
                    Ty::VALUE,
                ));
            }
            if last == "default"
                && segments.iter().any(|name| name == "Default")
            {
                return Ok((
                    "(function() return {} end)".to_owned(),
                    Ty::VALUE,
                ));
            }
            if segments.len() >= 2
                && let Some(value) =
                    self.program.resolve_constant(&self.module, &segments)
            {
                if let Some((text, ty)) = constant(value) {
                    return Ok((text, ty));
                }
                return Err(Error::at(
                    expr.span(),
                    "imported constant expression cannot be lowered in the handler scope",
                ));
            }
            if segments.len() == 2
                && segments.last().is_some_and(|name| name == "KEY")
                && let Some(def) = self
                    .program
                    .state_def(&self.module, &segments[segments.len() - 2])
            {
                return Ok((quote(&def.key), Ty::STR));
            }
            if segments.len() >= 2
                && let Some(name) = segments.last()
                && let Some(value) = self.program.associated_const(
                    &self.module,
                    &segments[segments.len() - 2],
                    name,
                )
            {
                if let Some((text, ty)) = constant(value) {
                    return Ok((text, ty));
                }
                let value = value.clone();
                let text = self.static_value(&value)?;
                return Ok((text, Ty::VALUE));
            }
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.len() > 1
        {
            if segments.iter().any(|name| name == "Ordering")
                && let Some(last) = segments.last()
                && matches!(last.as_str(), "Less" | "Equal" | "Greater")
            {
                return Ok((quote(last), Ty::STR));
            }
            if let Some(found) =
                std_fn_value(&segments, &mut self.uses_array_shape)
            {
                return Ok(found);
            }
            if let Some(resolved) =
                self.program.resolve(&self.module, &segments)
            {
                let helper = Helper {
                    module: resolved.module.clone(),
                    name: segments.join("::"),
                    function: resolved.function.clone(),
                    class: None,
                };
                let generic = !helper.function.sig.generics.params.is_empty();
                let context = typed_args(&helper.function)
                    .iter()
                    .any(|(_, ty)| is_context(ty));
                if !generic
                    && !context
                    && let Some(name) = self.local_helper_name(&helper)
                {
                    let key = format!("{}::{}", helper.module, helper.name);
                    let mut ty = match return_kind(&helper.function)? {
                        Returns::Value(ty) => ty,
                        Returns::VecOps | Returns::Ops | Returns::Unit => {
                            Ty::VALUE
                        }
                    };
                    if let syn::ReturnType::Type(_, output) =
                        &helper.function.sig.output
                        && is_result(output)
                    {
                        ty.result = true;
                    }
                    if !(ty.base == Base::Value
                        && self.helper_null.contains(&key))
                    {
                        return Ok((name, ty));
                    }
                }
            }
        }
        let segments = &path.path.segments;
        let bare_none = segments.len() == 1
            && segments
                .first()
                .is_some_and(|segment| segment.ident == "None");
        let qualified_none = self.strict()
            && segments.len() == 2
            && segments
                .first()
                .is_some_and(|segment| segment.ident == "Option")
            && segments
                .last()
                .is_some_and(|segment| segment.ident == "None");
        if bare_none || qualified_none {
            let ty = if self.strict() { Ty::ABSENT } else { Ty::NULL };
            return Ok(("nil".to_owned(), ty));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.len() == 2
        {
            let class = if segments[0] == "Self" {
                self.self_class.clone()
            } else {
                Some(segments[0].clone())
            };
            if let Some(class) = class {
                let assoc = segments[1].clone();
                if segments[0] == "Self" {
                    let rewritten = vec![class.clone(), assoc.clone()];
                    if let Some(variant) =
                        self.program.enum_variant(&self.module, &rewritten)
                    {
                        return Ok((quote(&variant), Ty::STR));
                    }
                    if let Some(value) = self.program.associated_const(
                        &self.module,
                        &class,
                        &assoc,
                    ) {
                        let value = value.clone();
                        if let Some((text, ty)) = constant(&value) {
                            return Ok((text, ty));
                        }
                        let text = self.static_value(&value)?;
                        return Ok((text, Ty::VALUE));
                    }
                }
                if let Some(found) =
                    self.assoc_function_value(&class, &assoc)?
                {
                    return Ok(found);
                }
                if segments[0] == "Self" {
                    return Err(Error::at(
                        expr.span(),
                        "unsupported path expression",
                    ));
                }
            }
        }
        if let Some(segments) = path_segments(&path.path) {
            if str_owner(&segments).is_some()
                && str_method_name(&segments).is_none()
            {
                return Err(Error::at(
                    expr.span(),
                    format!(
                        "`{}` is not a supported str or String method value",
                        segments.join("::")
                    ),
                ));
            }
        }
        let Some(name) = path.path.get_ident() else {
            return Err(Error::at(expr.span(), "unsupported path expression"));
        };
        let name = name.to_string();
        if name == "true" || name == "false" {
            return Ok((name, Ty::BOOL));
        }
        if name == "None" {
            let ty = if self.strict() { Ty::ABSENT } else { Ty::NULL };
            return Ok(("nil".to_owned(), ty));
        }
        if name == self.ctx {
            return Err(Error::at(
                expr.span(),
                "the context must be accessed through a supported field or method",
            ));
        }
        if self.lookup(&name) == Some(Ty::CONTEXT) {
            return Err(Error::at(
                expr.span(),
                "the context can only be passed to an inlined helper",
            ));
        }
        if let Some(ty) = self.lookup(&name) {
            return Ok((self.local_name(&name), ty));
        }
        if let Some((value, ty)) = self.constant(&name) {
            return Ok((value, ty));
        }
        if let Some(value) = self.program.imported_constant(&self.module, &name)
            && let Some((text, ty)) = constant(value)
        {
            return Ok((text, ty));
        }
        if let Some(value) = self.program.imported_constant(&self.module, &name)
        {
            let value = value.clone();
            return Ok((self.static_value(&value)?, Ty::VALUE));
        }
        Err(Error::at(
            expr.span(),
            format!("unknown variable `{name}` in a compilable handler"),
        ))
    }

    pub(super) fn unary(
        &mut self,
        unary: &syn::ExprUnary,
    ) -> Result<(String, Ty), Error> {
        let (text, ty) = self.expr(&unary.expr)?;
        match unary.op {
            UnOp::Not(_) => Ok((format!("(not {text})"), Ty::BOOL)),
            UnOp::Neg(_) => Ok((format!("(-{text})"), ty)),
            UnOp::Deref(_) => Ok((text, ty)),
            other => Err(Error::at(other.span(), "unsupported unary operator")),
        }
    }

    pub(super) fn binary(
        &mut self,
        binary: &ExprBinary,
    ) -> Result<(String, Ty), Error> {
        if let Some(operator) = compound_operator(&binary.op) {
            self.assign(&binary.left, &binary.right, operator)?;
            return Ok((String::new(), Ty::VOID));
        }
        if matches!(binary.op, BinOp::Eq(_) | BinOp::Ne(_)) {
            let negated = matches!(binary.op, BinOp::Ne(_));
            for operand in [&binary.left, &binary.right] {
                if let Some(display) = str_method_pointer(operand) {
                    return Err(Error::at(
                        operand.span(),
                        format!(
                            "`{display}` is used as a value here, and its function pointer identity has no Luau equivalent"
                        ),
                    ));
                }
            }
            self.record_event(&binary.left, &binary.right, negated);
            self.record_event(&binary.right, &binary.left, negated);
        }
        let left_event = self.is_event_expr(&binary.left);
        let right_event = self.is_event_expr(&binary.right);
        let left_variant = (!left_event && right_event)
            .then(|| self.typed_variant_label(&binary.left))
            .flatten();
        let right_variant = (left_event && !right_event)
            .then(|| self.typed_variant_label(&binary.right))
            .flatten();
        let (left, left_ty) = match left_variant {
            Some(label) => (quote(label), Ty::STR),
            None => self.expr(&binary.left)?,
        };
        let (right, right_ty) = match right_variant {
            Some(label) => (quote(label), Ty::STR),
            None if matches!(binary.op, BinOp::And(_) | BinOp::Or(_)) => {
                // A right side that emits statements must run only when
                // the left side does not decide the result. Capture its
                // lines and replay them under the condition.
                let saved_out = std::mem::take(&mut self.out);
                let saved_indent = self.indent;
                self.indent = 0;
                let result = self.expr(&binary.right);
                let lines = std::mem::replace(&mut self.out, saved_out);
                self.indent = saved_indent;
                let (right, right_ty) = result?;
                if lines.trim().is_empty() {
                    (right, right_ty)
                } else {
                    let temp = self.temp();
                    let negated = matches!(binary.op, BinOp::Or(_));
                    self.line(&format!("local {temp} = ({left})"));
                    if negated {
                        self.line(&format!("if not {temp} then"));
                    } else {
                        self.line(&format!("if {temp} then"));
                    }
                    self.indent = self.indent.saturating_add(1);
                    self.out.push_str(&lines);
                    self.line(&format!("{temp} = ({right})"));
                    self.indent = self.indent.saturating_sub(1);
                    self.line("end");
                    return Ok((temp, Ty::BOOL));
                }
            }
            None => self.expr(&binary.right)?,
        };
        if let Some(operator) = compare_operator(&binary.op) {
            if let Some(ordering) = path_ordering(&binary.op)
                && (left_ty.base == Base::Path || right_ty.base == Base::Path)
            {
                return Ok((
                    format!("({} {ordering} 0)", path_compare(&left, &right)),
                    Ty::BOOL,
                ));
            }
            return Ok((format!("({left} {operator} {right})"), Ty::BOOL));
        }
        let integer = left_ty.base == Base::Int && right_ty.base == Base::Int;
        match binary.op {
            BinOp::Add(_) => Ok((
                format!("({left} + {right})"),
                numeric(&left_ty, &right_ty),
            )),
            BinOp::Sub(_) => Ok((
                format!("({left} - {right})"),
                numeric(&left_ty, &right_ty),
            )),
            BinOp::Mul(_) => Ok((
                format!("({left} * {right})"),
                numeric(&left_ty, &right_ty),
            )),
            BinOp::Div(_) if integer => {
                self.uses_irem = true;
                Ok((format!("idiv({left}, {right})"), Ty::INT))
            }
            BinOp::Div(_) => Ok((
                format!("({left} / {right})"),
                numeric(&left_ty, &right_ty),
            )),
            BinOp::Rem(_) if integer => {
                self.uses_irem = true;
                Ok((format!("irem({left}, {right})"), Ty::INT))
            }
            BinOp::Rem(_) => Ok((
                format!("({left} % {right})"),
                numeric(&left_ty, &right_ty),
            )),
            other => {
                Err(Error::at(other.span(), "unsupported binary operator"))
            }
        }
    }

    /// The struct class a declared type proves for field access. Lock
    /// guards and deref wrappers (`Box`, `Rc`, `Arc`) pass through to the
    /// wrapped struct in their first type argument. Lock values, options,
    /// results, containers, and undeclared names prove nothing and return
    /// `None`, so callers keep the unknown field type and fail closed.
    pub(super) fn declared_class(&self, ty: &Type) -> Option<String> {
        let (head, args) = type_head(ty)?;
        let first = args.first();
        match head.as_str() {
            "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard" | "Box"
            | "Rc" | "Arc" => first.and_then(|arg| self.declared_class(arg)),
            "Mutex" | "RwLock" | "OnceLock" | "LazyLock" | "Option"
            | "Result" | "Vec" | "VecDeque" | "HashMap" | "BTreeMap"
            | "HashSet" | "BTreeSet" | "LinkedList" | "Cell" | "RefCell"
            | "String" | "str" | "Path" | "PathBuf" | "OsString" | "OsStr"
            | "Value" | "bool" | "char" | "f32" | "f64" | "i8" | "i16"
            | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32"
            | "u64" | "u128" | "usize" => None,
            _ => self.program.struct_def(&self.module, &head).map(|_| head),
        }
    }

    /// The declared type behind a place expression, for statics, struct
    /// fields, and calls whose signatures the program resolves. Anything
    /// else returns `None` and stays unproven.
    fn place_type(&self, expr: &Expr) -> Option<Type> {
        match strip_reference(expr) {
            Expr::Path(path) => {
                let segments = path_segments(&path.path)?;
                if segments.len() == 1 && self.lookup(&segments[0]).is_some() {
                    return None;
                }
                let (_, item) =
                    self.program.resolve_static(&self.module, &segments)?;
                Some((*item.ty).clone())
            }
            Expr::Field(field) => {
                let Member::Named(member) = &field.member else {
                    return None;
                };
                let class = self.receiver_class(&field.base)?;
                let def = self.program.struct_def(&self.module, &class)?;
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member.to_string())
                    .map(|(_, ty)| ty.clone())
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                self.place_type(&unary.expr)
            }
            Expr::Call(call) => {
                let Expr::Path(path) = &*call.func else {
                    return None;
                };
                let segments = path_segments(&path.path)?;
                let resolved = self.program.resolve(&self.module, &segments)?;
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
                let ty = self.place_type(&call.receiver)?;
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
                let ty = self.place_type(&call.receiver)?;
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
    fn lock_inner(&self, ty: &Type) -> Option<String> {
        let (head, args) = type_head(ty)?;
        match head.as_str() {
            "Mutex" | "RwLock" => {
                args.first().and_then(|arg| self.declared_class(arg))
            }
            "OnceLock" | "LazyLock" => {
                args.first().and_then(|arg| self.lock_inner(arg))
            }
            _ => None,
        }
    }

    fn lock_place_class(&self, place: &Expr) -> Option<String> {
        let ty = self.place_type(place)?;
        self.lock_inner(&ty)
    }

    /// The struct class behind a receiver expression, following plain
    /// locals, nested fields, derefs, and lock guard chains whose lock
    /// place and wrapped struct type are both proven. Unproven receivers
    /// return `None`.
    pub(super) fn receiver_class(&self, expr: &Expr) -> Option<String> {
        match strip_reference(expr) {
            Expr::Path(path) => {
                let name = path.path.get_ident()?;
                self.classes.get(&name.to_string()).cloned()
            }
            Expr::Field(field) => {
                let Member::Named(member) = &field.member else {
                    return None;
                };
                let class = self.receiver_class(&field.base)?;
                let def = self.program.struct_def(&self.module, &class)?;
                let (_, ty) = def
                    .fields
                    .iter()
                    .find(|(name, _)| name == &member.to_string())?;
                self.declared_class(ty)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                self.receiver_class(&unary.expr)
            }
            Expr::Struct(item) => {
                let name = item
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())?;
                self.program.struct_def(&self.module, &name).map(|_| name)
            }
            Expr::Call(_) => {
                let ty = self.place_type(expr)?;
                self.declared_class(&ty)
            }
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "lock" | "read" | "write" => {
                    self.lock_place_class(&call.receiver)
                }
                "unwrap" | "expect" => {
                    let lock_place = match strip_reference(&call.receiver) {
                        Expr::MethodCall(inner)
                            if matches!(
                                inner.method.to_string().as_str(),
                                "lock" | "read" | "write"
                            ) =>
                        {
                            &inner.receiver
                        }
                        other => other,
                    };
                    if let Some(class) = self.lock_place_class(lock_place) {
                        return Some(class);
                    }
                    let ty = self.place_type(&call.receiver)?;
                    match type_head(&ty) {
                        Some((head, args))
                            if matches!(head.as_str(), "Result" | "Option") =>
                        {
                            args.first()
                                .and_then(|arg| self.declared_class(arg))
                        }
                        _ => self.declared_class(&ty),
                    }
                }
                "clone" | "to_owned" | "deref" | "borrow" | "borrow_mut" => {
                    self.receiver_class(&call.receiver)
                }
                "as_ref" | "as_deref" | "as_mut" => {
                    let ty = self.place_type(&call.receiver)?;
                    match type_head(&ty) {
                        Some((head, args))
                            if matches!(head.as_str(), "Option" | "Result") =>
                        {
                            args.first()
                                .and_then(|arg| self.declared_class(arg))
                        }
                        _ => self.declared_class(&ty),
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }
    pub(super) fn field(
        &mut self,
        _expr: &Expr,
        field: &syn::ExprField,
    ) -> Result<(String, Ty), Error> {
        let member = match &field.member {
            Member::Named(name) => name.to_string(),
            Member::Unnamed(index) => {
                if index.index == 0
                    && let Expr::Call(call) = strip_reference(&field.base)
                    && call.args.len() == 1
                    && path_last_name(&call.func).is_some_and(|name| {
                        self.program.is_newtype(&self.module, &name)
                    })
                {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (value, value_ty) = self.expr(arg(&args, 0, call)?)?;
                    self.newtype_types.insert(value.clone(), value_ty);
                    return Ok((value, value_ty));
                }
                let (base, base_ty) = self.expr(&field.base)?;
                if index.index == 0
                    && (self.class_of_receiver(&field.base).is_some_and(
                        |class| self.program.is_newtype(&self.module, &class),
                    ) || self.newtype_types.contains_key(&base))
                {
                    let ty = path_ident(strip_reference(&field.base))
                        .and_then(|name| self.newtype_types.get(&name).copied())
                        .or_else(|| self.newtype_types.get(&base).copied())
                        .unwrap_or(base_ty);
                    self.newtype_types.insert(base.clone(), ty);
                    return Ok((base, ty));
                }
                let key = self
                    .tuple_expr_text
                    .get(&base)
                    .cloned()
                    .unwrap_or_else(|| base.clone());
                let ty = self
                    .tuple_expr_shapes
                    .get(&key)
                    .and_then(|shapes| shapes.get(index.index as usize))
                    .map(|shape| match shape {
                        TupleShape::Leaf(ty) => *ty,
                        TupleShape::Tuple(parts) => Ty {
                            null: parts.iter().any(TupleShape::any_null),
                            ..Ty::VALUE
                        },
                    })
                    .unwrap_or(Ty::VALUE);
                return Ok((format!("{base}[{}]", index.index + 1), ty));
            }
        };
        if self.is_ctx_expr(&field.base) {
            return match member.as_str() {
                "event" => Ok(match &self.bound_event {
                    Some(event) => (quote(event), Ty::STR),
                    None => {
                        self.uses_event = true;
                        ("event".to_owned(), Ty::STR)
                    }
                }),
                "now_ms" => Ok(("noctalia.nowMs()".to_owned(), Ty::INT)),
                "entry" => {
                    self.uses_entry = true;
                    Ok(("entry".to_owned(), Ty::STR))
                }
                "payload" => {
                    self.uses_payload = true;
                    self.payload_escapes = true;
                    Ok(("payload".to_owned(), Ty::VALUE))
                }
                "state" => {
                    self.uses_state = true;
                    Ok(("plugin_state".to_owned(), Ty::VALUE))
                }
                "data_dir" => Ok((
                    "(noctalia.pluginDataDir() or noctalia.pluginDir())"
                        .to_owned(),
                    Ty::PATH,
                )),
                "config" => {
                    if self.strict() {
                        self.uses_config_table = true;
                        return Ok(("CONFIG".to_owned(), Ty::VALUE));
                    }
                    Ok(("noctalia".to_owned(), Ty::VALUE))
                }
                other => Err(Error::at(
                    field.member.span(),
                    format!(
                        "context field `{other}` is not supported by the Luau compiler"
                    ),
                )),
            };
        }
        let chained_parts = matches!(
            strip_reference(&field.base),
            Expr::Call(call)
                if path_last_name(&call.func).is_some_and(|name| {
                    name == "Context::new" || name.ends_with("::Context::new")
                })
                    && call.args.len() == 2
                    && matches!(strip_reference(&call.args[0]), Expr::Struct(item)
                        if item.path.segments.last().is_some_and(|s| s.ident == "Parts"))
        );
        if member == "now_ms"
            && ((self.class_of_receiver(&field.base).as_deref()
                == Some("Parts")
                && self.program.struct_def(&self.module, "Parts").is_none())
                || (self.strict()
                    && chained_parts
                    && self
                        .program
                        .struct_def(&self.module, "Context")
                        .is_none()))
        {
            return Err(Error::at(
                field.member.span(),
                "`now_ms` is derived by `Context::new` from the live host, so a read-only `Parts` context has no literal value for it",
            ));
        }
        let (base, base_ty) = self.expr(&field.base)?;
        if base_ty.base == Base::Info {
            return Ok(match member.as_str() {
                "size" => (format!("{base}.size"), Ty::INT),
                "mtime" => (format!("{base}.mtime"), Ty::INT),
                "is_dir" => (format!("{base}.isDir"), Ty::BOOL),
                _ => (format!("{base}[{}]", quote(&member)), Ty::OPT_VALUE),
            });
        }
        let class = self.receiver_class(&field.base);
        let declared = class
            .as_deref()
            .and_then(|class| self.program.struct_def(&self.module, class))
            .and_then(|def| {
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member)
                    .map(|(_, ty)| ty.clone())
            });
        let field_ty = class
            .as_deref()
            .and_then(|class| self.program.struct_def(&self.module, class))
            .and_then(|def| {
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member)
                    .map(|(_, ty)| type_hint(ty))
            })
            .unwrap_or(Ty::OPT_VALUE);
        self.pending_class =
            declared.as_ref().and_then(|ty| self.declared_class(ty));
        let text = if is_identifier(&member) && !is_luau_keyword(&member) {
            format!("{base}.{member}")
        } else {
            format!("{base}[{}]", quote(&member))
        };
        let mut field_ty = field_ty;
        if let Some(shapes) = self.tuple_expr_shapes.get(&text).cloned() {
            self.last_tuple_shape = Some(shapes);
        } else if let Some(Type::Tuple(items)) = declared.as_ref()
            && items.elems.iter().any(|item| {
                matches!(item, Type::Path(path)
                    if path.path.segments.last().is_some_and(|s| s.ident == "Value"))
            })
        {
            self.unknown_value_tuple = true;
        }
        if let Some(name) = path_ident(strip_reference(&field.base))
            && self
                .null_fields
                .get(&name)
                .is_some_and(|nulls| nulls.contains(&member))
        {
            field_ty.null = true;
        }
        Ok((text, field_ty))
    }

    pub(super) fn index(
        &mut self,
        index: &syn::ExprIndex,
    ) -> Result<(String, Ty), Error> {
        if let Expr::Range(range) = strip_reference(&index.index) {
            let (base, base_ty) = self.expr(&index.expr)?;
            if base_ty.base == Base::Str {
                let start = match &range.start {
                    Some(start) => {
                        let (text, _) = self.expr(strip_reference(start))?;
                        format!("({text}) + 1")
                    }
                    None => "1".to_owned(),
                };
                let stop = match &range.end {
                    Some(end) => {
                        let (text, _) = self.expr(strip_reference(end))?;
                        if matches!(range.limits, syn::RangeLimits::Closed(_)) {
                            format!("({text}) + 1")
                        } else {
                            text
                        }
                    }
                    None => format!("#{base}"),
                };
                return Ok((
                    format!("string.sub({base}, {start}, {stop})"),
                    Ty::STR,
                ));
            }
            if base_ty.base == Base::List && slice_receiver_allowed(&index.expr)
            {
                let start = match &range.start {
                    Some(start) => self.expr(strip_reference(start))?.0,
                    None => "0".to_owned(),
                };
                let stop = match &range.end {
                    Some(end) => {
                        let (text, _) = self.expr(strip_reference(end))?;
                        if matches!(range.limits, syn::RangeLimits::Closed(_)) {
                            format!("({text}) + 1")
                        } else {
                            text
                        }
                    }
                    None => "#__list".to_owned(),
                };
                return Ok((
                    format!(
                        "(function(__list) local __out = {{}}; for __i = ({start}) + 1, math.min({stop}, #__list) do __out[#__out + 1] = __list[__i] end; return __out end)({base})"
                    ),
                    base_ty,
                ));
            }
            return Err(Error::at(
                range.span(),
                "range indexes need a string receiver or a proven list receiver from a literal or a read-only method, and this one is not proven",
            ));
        }
        let (key, key_ty) = self.expr(&index.index)?;
        if is_config_expr(&index.expr) {
            let declared =
                self.strict() && self.is_declared_config_key(&index.index);
            if declared {
                self.uses_config_table = true;
                return Ok((format!("CONFIG[{key}]"), Ty::OPT_VALUE));
            }
            return Ok((
                self.coerced_string(format!("noctalia.getConfig({key})"), true),
                Ty::OPT_VALUE,
            ));
        }
        let (base, base_ty) = self.expr(&index.expr)?;
        if base_ty.base == Base::Bytes {
            if key_ty.base != Base::Int {
                return Err(Error::at(
                    index.index.span(),
                    "byte slices are indexed by an integer",
                ));
            }
            return Ok((
                format!(
                    "(function(__bytes, __index) if __index < 0 or __index >= #__bytes then error(\"byte index out of bounds\") end return string.byte(__bytes, __index + 1) end)({base}, {key})"
                ),
                Ty::INT,
            ));
        }
        let base = if base.starts_with('{') {
            format!("({base})")
        } else {
            base
        };
        let element = match base_ty.element_bytes {
            0 => Ty::OPT_VALUE,
            1 => Ty::opt(Base::Bytes),
            depth => Ty {
                element: Some(Base::List),
                element_bytes: depth.saturating_sub(1),
                ..Ty::LIST
            },
        };
        if key_ty.base == Base::Int {
            Ok((format!("{base}[({key}) + 1]"), element))
        } else {
            Ok((format!("{base}[{key}]"), element))
        }
    }

    pub(super) fn statementisable_match(
        &self,
        item: &syn::ExprMatch,
        result_hint: bool,
    ) -> bool {
        if result_hint {
            return false;
        }
        // An Ok or Err tail is a Result pair. One temp cannot hold it.
        if item.arms.iter().any(|arm| expr_is_result_pair(&arm.body)) {
            return false;
        }
        let mut escape = Escape::default();
        escape.match_value(item);
        escape.span.is_some()
    }

    pub(super) fn statement_match(
        &mut self,
        item: &syn::ExprMatch,
    ) -> Result<(String, Ty), Error> {
        let temp = self.temp();
        self.line(&format!("local {temp}"));
        let saved_target = self.tail_target.take();
        let saved_exits = self.tail_return_exits;
        self.tail_target = Some(temp.clone());
        self.tail_return_exits = true;
        let result = self.match_stmt(item, true);
        self.tail_target = saved_target;
        self.tail_return_exits = saved_exits;
        result?;
        self.last_value_ty = None;
        let ty = if match_returns_string(item) {
            Ty::STR
        } else {
            Ty::VALUE
        };
        Ok((temp, ty))
    }

    fn cast(&mut self, cast: &syn::ExprCast) -> Result<(String, Ty), Error> {
        let (text, _) = self.expr(&cast.expr)?;
        Ok((text, type_hint(&cast.ty)))
    }

    fn try_expr(&mut self, expr: &Expr) -> Result<(String, Ty), Error> {
        let (text, ty) = self.expr(expr)?;
        let name = self.temp();
        if ty.result {
            let error = self.temp();
            self.line(&format!("local {name}, {error} = {text}"));
            if self.helper_result {
                self.line(&format!(
                    "if {error} ~= nil then return nil, {error} end"
                ));
            } else {
                self.line(&format!(
                    "if {error} ~= nil then error(tostring({error})) end"
                ));
            }
        } else {
            self.line(&format!("local {name} = {text}"));
            if ty.optional {
                let bare = if self.helper_pair {
                    "return nil, nil"
                } else if self.helper_result {
                    "return nil"
                } else {
                    "return"
                };
                self.line(&format!("if {name} == nil then {bare} end"));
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

    pub(super) fn closure(
        &mut self,
        closure: &syn::ExprClosure,
    ) -> Result<(String, Ty), Error> {
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        let saved_target = self.tail_target.clone();
        let saved_deferred = self.deferred;
        let saved_result = self.helper_result;
        let saved_pair = self.helper_pair;
        self.helper_result = false;
        self.helper_pair = false;
        self.deferred = self.deferred.saturating_add(1);
        self.indent = 0;
        self.tail_target = None;
        self.push_scope();
        self.push_present_barrier();
        self.local_statics.push(HashMap::new());
        let mut params = Vec::new();
        for input in &closure.inputs {
            let input = match input {
                Pat::Type(typed) => &*typed.pat,
                other => other,
            };
            match input {
                syn::Pat::Ident(pattern) => {
                    let name = pattern.ident.to_string();
                    self.push(&name, Ty::VALUE);
                    self.clear_place_alias(&name);
                    params.push(self.bind_name(&name));
                }
                syn::Pat::Wild(_) => params.push("_".to_owned()),
                other => {
                    self.local_statics.pop();
                    self.pop_scope();
                    self.pop_present_frame();
                    self.out = saved_out;
                    self.indent = saved_indent;
                    self.tail_target = saved_target;
                    self.deferred = saved_deferred;
                    self.helper_result = saved_result;
                    self.helper_pair = saved_pair;
                    return Err(Error::at(
                        other.span(),
                        "closure parameters must be plain identifiers",
                    ));
                }
            }
        }
        self.out
            .push_str(&format!("function({})\n", params.join(", ")));
        self.indent = 1;
        let result = match &*closure.body {
            Expr::Block(block) => self.block_inner(&block.block, true),
            body => self.tail_expr(body),
        };
        self.indent = 0;
        self.line("end");
        let text = std::mem::replace(&mut self.out, saved_out);
        self.local_statics.pop();
        self.pop_present_frame();
        self.pop_scope();
        self.indent = saved_indent;
        self.tail_target = saved_target;
        self.deferred = saved_deferred;
        self.helper_result = saved_result;
        self.helper_pair = saved_pair;
        result?;
        Ok((text, Ty::VALUE))
    }

    /// A closure body whose only statement is a call to a unit helper stays a
    /// statement; anything else is an expression.
    fn value_or_statement(
        &mut self,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        if let Expr::Call(call) = expr
            && !is_ok_call(call)
            && !is_ops_push(self, call)
            && let Some(helper) = self.helper(call)
            && matches!(return_kind(&helper.function)?, Returns::Unit)
        {
            let bindings = self.bindings(&helper, call)?;
            self.inline_resolved(
                helper,
                Inline::Statement,
                call.span(),
                bindings,
            )?;
            return Ok((String::new(), Ty::VOID));
        }
        self.expr(expr)
    }
    fn emit_chain_parts(&mut self, parts: &[&Expr]) -> Result<(), Error> {
        let Some((part, rest)) = parts.split_first() else {
            self.line("return true");
            return Ok(());
        };
        let (condition, bindings) = match part {
            Expr::Let(item) => {
                let (condition, bindings, ty) =
                    self.let_condition_pair(item)?;
                for (name, _) in &bindings {
                    let binding = self.binding_ty(&item.pat, name, ty);
                    self.record_let_save(name);
                    self.push(name, binding);
                }
                (condition, bindings)
            }
            other => (self.expr(other)?.0, Vec::new()),
        };
        self.line(&format!("if {condition} then"));
        self.indent = self.indent.saturating_add(1);
        for (name, text) in bindings {
            let lua = self.bind_name(&name);
            self.line(&format!("{lua} = {text}"));
        }
        self.emit_chain_parts(rest)?;
        self.indent = self.indent.saturating_sub(1);
        self.line("end");
        Ok(())
    }

    fn chain_condition(
        &mut self,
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
                    if self.lookup(&name).is_some() {
                        return Err(Error::at(
                            binary.span(),
                            "let-chain bindings cannot shadow an outer local",
                        ));
                    }
                    let lua = self.bind_name(&name);
                    self.line(&format!("local {lua} = nil"));
                }
            }
        }
        let saved_out = std::mem::take(&mut self.out);
        let saved_indent = self.indent;
        self.indent = 0;
        self.emit_chain_parts(&parts)?;
        self.line("return false");
        let body = std::mem::replace(&mut self.out, saved_out);
        self.indent = saved_indent;
        Ok((format!("(function()\n{body}end)()"), Ty::BOOL))
    }

    fn receiver_is_chars(&self, expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Path(path) => path.path.get_ident().is_some_and(|ident| {
                self.is_chars(&self.local_name(&ident.to_string()))
            }),
            Expr::MethodCall(call) if call.method == "chars" => true,
            Expr::MethodCall(call) => {
                matches!(call.method.to_string().as_str(), "skip" | "take")
                    && self.receiver_is_chars(&call.receiver)
            }
            _ => false,
        }
    }

    fn bind_closure_pattern(
        &mut self,
        pattern: &Pat,
        value: &str,
        ty: Option<Ty>,
    ) -> Result<(), Error> {
        match pattern {
            Pat::Ident(pattern) => {
                let name = pattern.ident.to_string();
                let lua = self.bind_name(&name);
                self.line(&format!("local {lua} = {value}"));
                self.push(&name, ty.unwrap_or(Ty::VALUE));
                self.clear_place_alias(&name);
                Ok(())
            }
            Pat::Wild(_) => Ok(()),
            Pat::Reference(reference) => {
                self.bind_closure_pattern(&reference.pat, value, ty)
            }
            Pat::Paren(paren) => {
                self.bind_closure_pattern(&paren.pat, value, ty)
            }
            Pat::Type(typed) => {
                self.bind_closure_pattern(&typed.pat, value, ty)
            }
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
                    self.bind_closure_pattern(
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

    pub(super) fn closure_value(
        &mut self,
        closure: &syn::ExprClosure,
        args: &[String],
    ) -> Result<(String, Ty), Error> {
        self.closure_value_typed(closure, args, &[], None)
    }

    pub(super) fn closure_value_typed(
        &mut self,
        closure: &syn::ExprClosure,
        args: &[String],
        types: &[Option<Ty>],
        pair_types: Option<(Ty, Ty)>,
    ) -> Result<(String, Ty), Error> {
        if closure.inputs.len() != args.len() {
            return Err(Error::at(
                closure.span(),
                format!(
                    "closure takes {} arguments but {} were passed",
                    closure.inputs.len(),
                    args.len()
                ),
            ));
        }
        self.push_scope();
        self.local_statics.push(HashMap::new());
        for ((input, value), ty) in closure
            .inputs
            .iter()
            .zip(args)
            .zip(types.iter().copied().chain(std::iter::repeat(None)))
        {
            let input = match input {
                Pat::Type(typed) => &*typed.pat,
                other => other,
            };
            let bound = if let Some((key_ty, value_ty)) = pair_types
                && closure.inputs.len() == 1
                && let Pat::Tuple(tuple) = input
                && tuple.elems.len() == 2
            {
                let source = if value.starts_with('{') {
                    format!("({value})")
                } else {
                    value.to_owned()
                };
                let first = self.bind_closure_pattern(
                    &tuple.elems[0],
                    &format!("{source}[1]"),
                    Some(key_ty),
                );
                let second = self.bind_closure_pattern(
                    &tuple.elems[1],
                    &format!("{source}[2]"),
                    Some(value_ty),
                );
                first.and(second)
            } else {
                self.bind_closure_pattern(input, value, ty)
            };
            if let Err(error) = bound {
                self.local_statics.pop();
                self.pop_scope();
                return Err(error);
            }
        }
        let result = match &*closure.body {
            Expr::Block(block) => match block.block.stmts.split_last() {
                Some((last, rest)) => {
                    for stmt in rest {
                        self.stmt(stmt)?;
                    }
                    match last {
                        Stmt::Expr(expr, _) => {
                            if self.in_statement
                                && !rest.is_empty()
                                && let Expr::Call(call) = expr
                                && let Some(helper) = self.helper(call)
                                && !helper.name.ends_with("retain")
                                && matches!(
                                    return_kind(&helper.function)?,
                                    Returns::Value(_)
                                )
                            {
                                let bindings = self.bindings(&helper, call)?;
                                self.inline_resolved(
                                    helper,
                                    Inline::Statement,
                                    call.span(),
                                    bindings,
                                )?;
                                Ok((String::new(), Ty::VOID))
                            } else {
                                self.value_or_statement(expr)
                            }
                        }
                        _ => Ok(("nil".to_owned(), Ty::VALUE)),
                    }
                }
                None => Ok(("nil".to_owned(), Ty::NULL)),
            },
            body => self.value_or_statement(body),
        };
        self.local_statics.pop();
        self.pop_scope();
        result
    }
}

pub(super) fn is_config_expr(expr: &Expr) -> bool {
    let Expr::Field(field) = strip_reference(expr) else {
        return false;
    };
    matches!(&field.member, Member::Named(name) if name == "config")
        && matches!(&*field.base, Expr::Path(_))
}

pub(super) fn default_value(
    emitter: &Emitter<'_>,
    ty: &Type,
    span: proc_macro2::Span,
) -> Result<String, Error> {
    let ty = match ty {
        Type::Reference(reference) => &*reference.elem,
        other => other,
    };
    let name = type_text(ty);
    if name == "Option" {
        return Ok("nil".to_owned());
    }
    let literal = match name.as_str() {
        "String" | "str" => Some("\"\""),
        "bool" => Some("false"),
        "i64" | "u64" | "usize" | "u32" | "i32" | "f64" | "f32" => Some("0"),
        "Value" => Some("nil"),
        "Vec" | "VecDeque" | "HashMap" | "BTreeMap" | "HashSet"
        | "BTreeSet" | "Map" | "IndexMap" | "IndexSet" => Some("{}"),
        _ => None,
    };
    if let Some(literal) = literal {
        return Ok(literal.to_owned());
    }
    let def = emitter
        .program
        .struct_def(&emitter.module, &name)
        .ok_or_else(|| {
            Error::at(
                span,
                format!("type `{name}` has no default in a compilable handler"),
            )
        })?;
    if let Some(config) = &def.config {
        let fields = config
            .iter()
            .map(|field| {
                format!("{} = {}", lua_key(&field.name), field.default.lua())
            })
            .collect::<Vec<_>>();
        return Ok(format!("{{ {} }}", fields.join(", ")));
    }
    if !def.derives_default {
        return Err(Error::at(
            span,
            format!("type `{name}` has no derived Default implementation"),
        ));
    }
    let mut fields = Vec::new();
    for (field, field_ty) in &def.fields {
        fields.push(format!(
            "{} = {}",
            lua_key(field),
            default_value(emitter, field_ty, span)?
        ));
    }
    Ok(format!("{{ {} }}", fields.join(", ")))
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
struct Escape {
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
