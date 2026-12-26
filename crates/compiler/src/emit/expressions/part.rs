use super::*;

impl Runtime {
    pub(crate) fn list_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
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
            let (text, item_ty) = Runtime::expr(emitter_ref, item)?;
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
                Runtime::strict(emitter_ref),
                Runtime::proven_present(emitter_ref, item),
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

    pub(crate) fn expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        let result = Runtime::expr_inner_rt(emitter_ref, expr);
        if let Ok((text, ty)) = &result
            && ty.null
        {
            emitter_ref.null_texts.insert(text.clone());
        }
        if result.is_ok() {
            Runtime::note_call_effects(emitter_ref, expr);
        }
        result
    }

    pub(crate) fn literal_rt<'emitter>(
        _emitter_ref: &mut Emitter<'emitter>,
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
            Lit::ByteStr(value) => Ok((quote_bytes(&value.value()), Ty::BYTES)),
            other => Err(Error::at(other.span(), "unsupported literal")),
        }
    }

    /// Lowers an associated function used as a value to a closure over its
    /// inlined body. Only plain, non-generic, receiver-free functions with
    /// plain identifier parameters lower. Anything else stays unsupported.
    pub(crate) fn assoc_function_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        class: &str,
        name: &str,
    ) -> Result<OptionalValue, Error> {
        let Some((module, function)) = emitter_ref.program.resolve_method(
            &emitter_ref.module,
            class,
            name,
        ) else {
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
        if emitter_ref.inline_stack.iter().any(|key| key == &guard) {
            return Ok(None);
        }
        let result_return = matches!(
            &function.sig.output,
            syn::ReturnType::Type(_, ty) if is_result(ty)
        );
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        let saved_target = emitter_ref.tail_target.clone();
        let saved_tail_exits = emitter_ref.tail_return_exits;
        let saved_deferred = emitter_ref.deferred;
        let saved_result = emitter_ref.helper_result;
        let saved_pair = emitter_ref.helper_pair;
        let saved_value_helper = emitter_ref.value_helper;
        let saved_pending_class = emitter_ref.pending_class.clone();
        let saved_pending_null = emitter_ref.pending_null_fields.clone();
        let saved_class = emitter_ref.self_class.clone();
        let saved_module =
            std::mem::replace(&mut emitter_ref.module, module.clone());
        emitter_ref.helper_result = result_return;
        emitter_ref.helper_pair = result_return;
        emitter_ref.value_helper = matches!(returns, Returns::Value(_));
        emitter_ref.pending_class = None;
        emitter_ref.pending_null_fields = None;
        emitter_ref.inline_stack.push(guard);
        push_param_width_scope();
        emitter_ref.deferred = emitter_ref.deferred.saturating_add(1);
        emitter_ref.indent = 0;
        emitter_ref.tail_target = None;
        emitter_ref.tail_return_exits = false;
        emitter_ref.self_class = Some(class.to_owned());
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        emitter_ref
            .constant_scopes
            .push(Runtime::module_constants(emitter_ref, &module));
        let mut lua_params = Vec::new();
        for ((_, ty), name) in params.iter().zip(names.iter()) {
            let lua = Runtime::bind_name(emitter_ref, name);
            Runtime::push(emitter_ref, name, type_hint(ty));
            Runtime::mark_byte_slice(emitter_ref, name, ty);
            if let Some(width) = shape_from_type(ty) {
                add_param_width(name, width);
            }
            lua_params.push(lua);
        }
        emitter_ref
            .out
            .push_str(&format!("function({})\n", lua_params.join(", ")));
        emitter_ref.indent = 1;
        let result = match returns {
            Returns::Unit => {
                Runtime::statement_block(emitter_ref, &function.block)
            }
            Returns::Value(_) => {
                Runtime::block_inner(emitter_ref, &function.block, true)
            }
            Returns::VecOps | Returns::Ops => Ok(()),
        };
        emitter_ref.indent = 0;
        Runtime::line(emitter_ref, "end");
        let text = std::mem::replace(&mut emitter_ref.out, saved_out);
        emitter_ref.constant_scopes.pop();
        emitter_ref.local_statics.pop();
        Runtime::pop_scope(emitter_ref);
        emitter_ref.module = saved_module;
        emitter_ref.self_class = saved_class;
        emitter_ref.indent = saved_indent;
        emitter_ref.tail_target = saved_target;
        emitter_ref.deferred = saved_deferred;
        emitter_ref.tail_return_exits = saved_tail_exits;
        pop_param_width_scope();
        emitter_ref.helper_result = saved_result;
        emitter_ref.helper_pair = saved_pair;
        emitter_ref.value_helper = saved_value_helper;
        emitter_ref.pending_class = saved_pending_class;
        emitter_ref.pending_null_fields = saved_pending_null;
        emitter_ref.inline_stack.pop();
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

    pub(crate) fn path_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        path: &syn::ExprPath,
    ) -> Result<(String, Ty), Error> {
        if path.qself.is_none()
            && path.path.segments.len() > 1
            && let Some(segments) = path_segments(&path.path)
            && let Some(value) = emitter_ref
                .program
                .resolve_constant(&emitter_ref.module, &segments)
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
            && let Some(variant) = emitter_ref
                .program
                .enum_variant(&emitter_ref.module, &segments)
        {
            return Ok((quote(&variant), Ty::STR));
        }
        if let Some(segments) = path_segments(&path.path)
            && let Some(name) = segments.last()
        {
            if let Some(local) = emitter_ref
                .local_statics
                .iter()
                .rev()
                .find_map(|scope| scope.get(name))
            {
                return Ok((local.name.clone(), Ty::VALUE));
            }
            let resolved = emitter_ref
                .program
                .resolve_static(&emitter_ref.module, &segments)
                .map(|(module, item)| (module, item.ident.to_string()));
            if let Some((module, canonical)) = resolved {
                let def =
                    Runtime::register_static(emitter_ref, &module, &canonical)?;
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
                    && emitter_ref
                        .program
                        .resolve_method(
                            &emitter_ref.module,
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
                    ui_constructor(
                        &format!("ui::{name}"),
                        Runtime::strict(emitter_ref),
                    )
                })
            {
                if Runtime::strict(emitter_ref) {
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
                && let Some(value) = emitter_ref
                    .program
                    .resolve_constant(&emitter_ref.module, &segments)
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
                && let Some(def) = emitter_ref.program.state_def(
                    &emitter_ref.module,
                    &segments[segments.len() - 2],
                )
            {
                return Ok((quote(&def.key), Ty::STR));
            }
            if segments.len() >= 2
                && let Some(name) = segments.last()
                && let Some(value) = emitter_ref.program.associated_const(
                    &emitter_ref.module,
                    &segments[segments.len() - 2],
                    name,
                )
            {
                if let Some((text, ty)) = constant(value) {
                    return Ok((text, ty));
                }
                let value = value.clone();
                let text = Runtime::static_value(emitter_ref, &value)?;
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
                std_fn_value(&segments, &mut emitter_ref.uses_array_shape)
            {
                return Ok(found);
            }
            if let Some(resolved) =
                emitter_ref.program.resolve(&emitter_ref.module, &segments)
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
                    && let Some(name) =
                        Runtime::local_helper_name(emitter_ref, &helper)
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
                        && emitter_ref.helper_null.contains(&key))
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
        let qualified_none = Runtime::strict(emitter_ref)
            && segments.len() == 2
            && segments
                .first()
                .is_some_and(|segment| segment.ident == "Option")
            && segments
                .last()
                .is_some_and(|segment| segment.ident == "None");
        if bare_none || qualified_none {
            let ty = if Runtime::strict(emitter_ref) {
                Ty::ABSENT
            } else {
                Ty::NULL
            };
            return Ok(("nil".to_owned(), ty));
        }
        if let Some(segments) = path_segments(&path.path)
            && segments.len() == 2
        {
            let class = if segments[0] == "Self" {
                emitter_ref.self_class.clone()
            } else {
                Some(segments[0].clone())
            };
            if let Some(class) = class {
                let assoc = segments[1].clone();
                if segments[0] == "Self" {
                    let rewritten = vec![class.clone(), assoc.clone()];
                    if let Some(variant) = emitter_ref
                        .program
                        .enum_variant(&emitter_ref.module, &rewritten)
                    {
                        return Ok((quote(&variant), Ty::STR));
                    }
                    if let Some(value) = emitter_ref.program.associated_const(
                        &emitter_ref.module,
                        &class,
                        &assoc,
                    ) {
                        let value = value.clone();
                        if let Some((text, ty)) = constant(&value) {
                            return Ok((text, ty));
                        }
                        let text = Runtime::static_value(emitter_ref, &value)?;
                        return Ok((text, Ty::VALUE));
                    }
                }
                if let Some(found) = Runtime::assoc_function_value_rt(
                    emitter_ref,
                    &class,
                    &assoc,
                )? {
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
            let ty = if Runtime::strict(emitter_ref) {
                Ty::ABSENT
            } else {
                Ty::NULL
            };
            return Ok(("nil".to_owned(), ty));
        }
        if name == emitter_ref.ctx {
            return Err(Error::at(
                expr.span(),
                "the context must be accessed through a supported field or method",
            ));
        }
        if Runtime::lookup(emitter_ref, &name) == Some(Ty::CONTEXT) {
            return Err(Error::at(
                expr.span(),
                "the context can only be passed to an inlined helper",
            ));
        }
        if let Some(ty) = Runtime::lookup(emitter_ref, &name) {
            return Ok((Runtime::local_name(emitter_ref, &name), ty));
        }
        if let Some((value, ty)) = Runtime::constant(emitter_ref, &name) {
            return Ok((value, ty));
        }
        if let Some(value) = emitter_ref
            .program
            .imported_constant(&emitter_ref.module, &name)
            && let Some((text, ty)) = constant(value)
        {
            return Ok((text, ty));
        }
        if let Some(value) = emitter_ref
            .program
            .imported_constant(&emitter_ref.module, &name)
        {
            let value = value.clone();
            return Ok((
                Runtime::static_value(emitter_ref, &value)?,
                Ty::VALUE,
            ));
        }
        Err(Error::at(
            expr.span(),
            format!("unknown variable `{name}` in a compilable handler"),
        ))
    }

    pub(crate) fn unary_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        unary: &syn::ExprUnary,
    ) -> Result<(String, Ty), Error> {
        let (text, ty) = Runtime::expr(emitter_ref, &unary.expr)?;
        match unary.op {
            UnOp::Not(_) => Ok((format!("(not {text})"), Ty::BOOL)),
            UnOp::Neg(_) => Ok((format!("(-{text})"), ty)),
            UnOp::Deref(_) => Ok((text, ty)),
            other => Err(Error::at(other.span(), "unsupported unary operator")),
        }
    }

    pub(crate) fn binary_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        binary: &ExprBinary,
    ) -> Result<(String, Ty), Error> {
        if let Some(operator) = compound_operator(&binary.op) {
            Runtime::assign(
                emitter_ref,
                &binary.left,
                &binary.right,
                operator,
            )?;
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
            Runtime::record_event(
                emitter_ref,
                &binary.left,
                &binary.right,
                negated,
            );
            Runtime::record_event(
                emitter_ref,
                &binary.right,
                &binary.left,
                negated,
            );
        }
        let left_event = Runtime::is_event_expr(emitter_ref, &binary.left);
        let right_event = Runtime::is_event_expr(emitter_ref, &binary.right);
        let left_variant = (!left_event && right_event)
            .then(|| Runtime::typed_variant_label(emitter_ref, &binary.left))
            .flatten();
        let right_variant = (left_event && !right_event)
            .then(|| Runtime::typed_variant_label(emitter_ref, &binary.right))
            .flatten();
        let (left, left_ty) = match left_variant {
            Some(label) => (quote(label), Ty::STR),
            None => Runtime::expr(emitter_ref, &binary.left)?,
        };
        let (right, right_ty) = match right_variant {
            Some(label) => (quote(label), Ty::STR),
            None if matches!(binary.op, BinOp::And(_) | BinOp::Or(_)) => {
                // A right side that emits statements must run only when
                // the left side does not decide the result. Capture its
                // lines and replay them under the condition.
                let saved_out = std::mem::take(&mut emitter_ref.out);
                let saved_indent = emitter_ref.indent;
                emitter_ref.indent = 0;
                let result = Runtime::expr(emitter_ref, &binary.right);
                let lines = std::mem::replace(&mut emitter_ref.out, saved_out);
                emitter_ref.indent = saved_indent;
                let (right, right_ty) = result?;
                if lines.trim().is_empty() {
                    (right, right_ty)
                } else {
                    let temp = Runtime::temp(emitter_ref);
                    let negated = matches!(binary.op, BinOp::Or(_));
                    Runtime::line(
                        emitter_ref,
                        &format!("local {temp} = ({left})"),
                    );
                    if negated {
                        Runtime::line(
                            emitter_ref,
                            &format!("if not {temp} then"),
                        );
                    } else {
                        Runtime::line(emitter_ref, &format!("if {temp} then"));
                    }
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    emitter_ref.out.push_str(&lines);
                    Runtime::line(emitter_ref, &format!("{temp} = ({right})"));
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                    Runtime::line(emitter_ref, "end");
                    return Ok((temp, Ty::BOOL));
                }
            }
            None => Runtime::expr(emitter_ref, &binary.right)?,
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
                emitter_ref.uses_irem = true;
                Ok((format!("idiv({left}, {right})"), Ty::INT))
            }
            BinOp::Div(_) => Ok((
                format!("({left} / {right})"),
                numeric(&left_ty, &right_ty),
            )),
            BinOp::Rem(_) if integer => {
                emitter_ref.uses_irem = true;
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
    pub(crate) fn declared_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
    ) -> Option<String> {
        let (head, args) = type_head(ty)?;
        let first = args.first();
        match head.as_str() {
            "MutexGuard" | "RwLockReadGuard" | "RwLockWriteGuard" | "Box"
            | "Rc" | "Arc" => {
                first.and_then(|arg| Runtime::declared_class(emitter_ref, arg))
            }
            "Mutex" | "RwLock" | "OnceLock" | "LazyLock" | "Option"
            | "Result" | "Vec" | "VecDeque" | "HashMap" | "BTreeMap"
            | "HashSet" | "BTreeSet" | "LinkedList" | "Cell" | "RefCell"
            | "String" | "str" | "Path" | "PathBuf" | "OsString" | "OsStr"
            | "Value" | "bool" | "char" | "f32" | "f64" | "i8" | "i16"
            | "i32" | "i64" | "i128" | "isize" | "u8" | "u16" | "u32"
            | "u64" | "u128" | "usize" => None,
            _ => emitter_ref
                .program
                .struct_def(&emitter_ref.module, &head)
                .map(|_| head),
        }
    }

    /// The struct class behind a receiver expression, following plain
    /// locals, nested fields, derefs, and lock guard chains whose lock
    /// place and wrapped struct type are both proven. Unproven receivers
    /// return `None`.
    pub(crate) fn receiver_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        match strip_reference(expr) {
            Expr::Path(path) => {
                let name = path.path.get_ident()?;
                emitter_ref.classes.get(&name.to_string()).cloned()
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
                let (_, ty) = def
                    .fields
                    .iter()
                    .find(|(name, _)| name == &member.to_string())?;
                Runtime::declared_class(emitter_ref, ty)
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                Runtime::receiver_class_rt(emitter_ref, &unary.expr)
            }
            Expr::Struct(item) => {
                let name = item
                    .path
                    .segments
                    .last()
                    .map(|segment| segment.ident.to_string())?;
                emitter_ref
                    .program
                    .struct_def(&emitter_ref.module, &name)
                    .map(|_| name)
            }
            Expr::Call(_) => {
                let ty = Runtime::place_type_rt(emitter_ref, expr)?;
                Runtime::declared_class(emitter_ref, &ty)
            }
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "lock" | "read" | "write" => {
                    Runtime::lock_place_class_rt(emitter_ref, &call.receiver)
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
                    if let Some(class) =
                        Runtime::lock_place_class_rt(emitter_ref, lock_place)
                    {
                        return Some(class);
                    }
                    let ty =
                        Runtime::place_type_rt(emitter_ref, &call.receiver)?;
                    match type_head(&ty) {
                        Some((head, args))
                            if matches!(head.as_str(), "Result" | "Option") =>
                        {
                            args.first().and_then(|arg| {
                                Runtime::declared_class(emitter_ref, arg)
                            })
                        }
                        _ => Runtime::declared_class(emitter_ref, &ty),
                    }
                }
                "clone" | "to_owned" | "deref" | "borrow" | "borrow_mut" => {
                    Runtime::receiver_class_rt(emitter_ref, &call.receiver)
                }
                "as_ref" | "as_deref" | "as_mut" => {
                    let ty =
                        Runtime::place_type_rt(emitter_ref, &call.receiver)?;
                    match type_head(&ty) {
                        Some((head, args))
                            if matches!(head.as_str(), "Option" | "Result") =>
                        {
                            args.first().and_then(|arg| {
                                Runtime::declared_class(emitter_ref, arg)
                            })
                        }
                        _ => Runtime::declared_class(emitter_ref, &ty),
                    }
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub(crate) fn field_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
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
                        emitter_ref
                            .program
                            .is_newtype(&emitter_ref.module, &name)
                    })
                {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (value, value_ty) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    emitter_ref.newtype_types.insert(value.clone(), value_ty);
                    return Ok((value, value_ty));
                }
                let (base, base_ty) = Runtime::expr(emitter_ref, &field.base)?;
                if index.index == 0
                    && (Runtime::class_of_receiver(emitter_ref, &field.base)
                        .is_some_and(|class| {
                            emitter_ref
                                .program
                                .is_newtype(&emitter_ref.module, &class)
                        })
                        || emitter_ref.newtype_types.contains_key(&base))
                {
                    let ty = path_ident(strip_reference(&field.base))
                        .and_then(|name| {
                            emitter_ref.newtype_types.get(&name).copied()
                        })
                        .or_else(|| {
                            emitter_ref.newtype_types.get(&base).copied()
                        })
                        .unwrap_or(base_ty);
                    emitter_ref.newtype_types.insert(base.clone(), ty);
                    return Ok((base, ty));
                }
                let key = emitter_ref
                    .tuple_expr_text
                    .get(&base)
                    .cloned()
                    .unwrap_or_else(|| base.clone());
                let ty = emitter_ref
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
        if Runtime::is_ctx_expr(emitter_ref, &field.base) {
            return match member.as_str() {
                "event" => Ok(match &emitter_ref.bound_event {
                    Some(event) => (quote(event), Ty::STR),
                    None => {
                        emitter_ref.uses_event = true;
                        ("event".to_owned(), Ty::STR)
                    }
                }),
                "now_ms" => Ok(("noctalia.nowMs()".to_owned(), Ty::INT)),
                "entry" => {
                    emitter_ref.uses_entry = true;
                    Ok(("entry".to_owned(), Ty::STR))
                }
                "payload" => {
                    emitter_ref.uses_payload = true;
                    emitter_ref.payload_escapes = true;
                    Ok(("payload".to_owned(), Ty::VALUE))
                }
                "state" => {
                    emitter_ref.uses_state = true;
                    Ok(("plugin_state".to_owned(), Ty::VALUE))
                }
                "data_dir" => Ok((
                    "(noctalia.pluginDataDir() or noctalia.pluginDir())"
                        .to_owned(),
                    Ty::PATH,
                )),
                "config" => {
                    if Runtime::strict(emitter_ref) {
                        emitter_ref.uses_config_table = true;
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
            && ((Runtime::class_of_receiver(emitter_ref, &field.base)
                .as_deref()
                == Some("Parts")
                && emitter_ref
                    .program
                    .struct_def(&emitter_ref.module, "Parts")
                    .is_none())
                || (Runtime::strict(emitter_ref)
                    && chained_parts
                    && emitter_ref
                        .program
                        .struct_def(&emitter_ref.module, "Context")
                        .is_none()))
        {
            return Err(Error::at(
                field.member.span(),
                "`now_ms` is derived by `Context::new` from the live host, so a read-only `Parts` context has no literal value for it",
            ));
        }
        let (base, base_ty) = Runtime::expr(emitter_ref, &field.base)?;
        if base_ty.base == Base::Info {
            return Ok(match member.as_str() {
                "size" => (format!("{base}.size"), Ty::INT),
                "mtime" => (format!("{base}.mtime"), Ty::INT),
                "is_dir" => (format!("{base}.isDir"), Ty::BOOL),
                _ => (format!("{base}[{}]", quote(&member)), Ty::OPT_VALUE),
            });
        }
        let class = Runtime::receiver_class_rt(emitter_ref, &field.base);
        let declared = class
            .as_deref()
            .and_then(|class| {
                emitter_ref.program.struct_def(&emitter_ref.module, class)
            })
            .and_then(|def| {
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member)
                    .map(|(_, ty)| ty.clone())
            });
        let field_ty = class
            .as_deref()
            .and_then(|class| {
                emitter_ref.program.struct_def(&emitter_ref.module, class)
            })
            .and_then(|def| {
                def.fields
                    .iter()
                    .find(|(name, _)| name == &member)
                    .map(|(_, ty)| type_hint(ty))
            })
            .unwrap_or(Ty::OPT_VALUE);
        emitter_ref.pending_class = declared
            .as_ref()
            .and_then(|ty| Runtime::declared_class(emitter_ref, ty));
        let text = if is_identifier(&member) && !is_luau_keyword(&member) {
            format!("{base}.{member}")
        } else {
            format!("{base}[{}]", quote(&member))
        };
        let mut field_ty = field_ty;
        if let Some(shapes) = emitter_ref.tuple_expr_shapes.get(&text).cloned() {
            emitter_ref.last_tuple_shape = Some(shapes);
        } else if let Some(Type::Tuple(items)) = declared.as_ref()
            && items.elems.iter().any(|item| {
                matches!(item, Type::Path(path)
                    if path.path.segments.last().is_some_and(|s| s.ident == "Value"))
            })
        {
            emitter_ref.unknown_value_tuple = true;
        }
        if let Some(name) = path_ident(strip_reference(&field.base))
            && emitter_ref
                .null_fields
                .get(&name)
                .is_some_and(|nulls| nulls.contains(&member))
        {
            field_ty.null = true;
        }
        Ok((text, field_ty))
    }

    pub(crate) fn index_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        index: &syn::ExprIndex,
    ) -> Result<(String, Ty), Error> {
        if let Expr::Range(range) = strip_reference(&index.index) {
            let (base, base_ty) = Runtime::expr(emitter_ref, &index.expr)?;
            if base_ty.base == Base::Str {
                let start = match &range.start {
                    Some(start) => {
                        let (text, _) =
                            Runtime::expr(emitter_ref, strip_reference(start))?;
                        format!("({text}) + 1")
                    }
                    None => "1".to_owned(),
                };
                let stop = match &range.end {
                    Some(end) => {
                        let (text, _) =
                            Runtime::expr(emitter_ref, strip_reference(end))?;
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
                    Some(start) => {
                        Runtime::expr(emitter_ref, strip_reference(start))?.0
                    }
                    None => "0".to_owned(),
                };
                let stop = match &range.end {
                    Some(end) => {
                        let (text, _) =
                            Runtime::expr(emitter_ref, strip_reference(end))?;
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
        let (key, key_ty) = Runtime::expr(emitter_ref, &index.index)?;
        if is_config_expr(&index.expr) {
            let declared = Runtime::strict(emitter_ref)
                && Runtime::is_declared_config_key(emitter_ref, &index.index);
            if declared {
                emitter_ref.uses_config_table = true;
                return Ok((format!("CONFIG[{key}]"), Ty::OPT_VALUE));
            }
            return Ok((
                Runtime::coerced_string(
                    emitter_ref,
                    format!("noctalia.getConfig({key})"),
                    true,
                ),
                Ty::OPT_VALUE,
            ));
        }
        let (base, base_ty) = Runtime::expr(emitter_ref, &index.expr)?;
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

    pub(crate) fn statementisable_match_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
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

    pub(crate) fn statement_match_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprMatch,
    ) -> Result<(String, Ty), Error> {
        let temp = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {temp}"));
        let saved_target = emitter_ref.tail_target.take();
        let saved_exits = emitter_ref.tail_return_exits;
        emitter_ref.tail_target = Some(temp.clone());
        emitter_ref.tail_return_exits = true;
        let result = Runtime::match_stmt(emitter_ref, item, true);
        emitter_ref.tail_target = saved_target;
        emitter_ref.tail_return_exits = saved_exits;
        result?;
        emitter_ref.last_value_ty = None;
        let ty = if match_returns_string(item) {
            Ty::STR
        } else {
            Ty::VALUE
        };
        Ok((temp, ty))
    }

    pub(crate) fn closure_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        closure: &syn::ExprClosure,
    ) -> Result<(String, Ty), Error> {
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        let saved_target = emitter_ref.tail_target.clone();
        let saved_deferred = emitter_ref.deferred;
        let saved_result = emitter_ref.helper_result;
        let saved_pair = emitter_ref.helper_pair;
        emitter_ref.helper_result = false;
        emitter_ref.helper_pair = false;
        emitter_ref.deferred = emitter_ref.deferred.saturating_add(1);
        emitter_ref.indent = 0;
        emitter_ref.tail_target = None;
        Runtime::push_scope(emitter_ref);
        Runtime::push_present_barrier(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        let mut params = Vec::new();
        for input in &closure.inputs {
            let input = match input {
                Pat::Type(typed) => &*typed.pat,
                other => other,
            };
            match input {
                syn::Pat::Ident(pattern) => {
                    let name = pattern.ident.to_string();
                    Runtime::push(emitter_ref, &name, Ty::VALUE);
                    Runtime::clear_place_alias(emitter_ref, &name);
                    params.push(Runtime::bind_name(emitter_ref, &name));
                }
                syn::Pat::Wild(_) => params.push("_".to_owned()),
                other => {
                    emitter_ref.local_statics.pop();
                    Runtime::pop_scope(emitter_ref);
                    Runtime::pop_present_frame(emitter_ref);
                    emitter_ref.out = saved_out;
                    emitter_ref.indent = saved_indent;
                    emitter_ref.tail_target = saved_target;
                    emitter_ref.deferred = saved_deferred;
                    emitter_ref.helper_result = saved_result;
                    emitter_ref.helper_pair = saved_pair;
                    return Err(Error::at(
                        other.span(),
                        "closure parameters must be plain identifiers",
                    ));
                }
            }
        }
        emitter_ref
            .out
            .push_str(&format!("function({})\n", params.join(", ")));
        emitter_ref.indent = 1;
        let result = match &*closure.body {
            Expr::Block(block) => {
                Runtime::block_inner(emitter_ref, &block.block, true)
            }
            body => Runtime::tail_expr(emitter_ref, body),
        };
        emitter_ref.indent = 0;
        Runtime::line(emitter_ref, "end");
        let text = std::mem::replace(&mut emitter_ref.out, saved_out);
        emitter_ref.local_statics.pop();
        Runtime::pop_present_frame(emitter_ref);
        Runtime::pop_scope(emitter_ref);
        emitter_ref.indent = saved_indent;
        emitter_ref.tail_target = saved_target;
        emitter_ref.deferred = saved_deferred;
        emitter_ref.helper_result = saved_result;
        emitter_ref.helper_pair = saved_pair;
        result?;
        Ok((text, Ty::VALUE))
    }

    pub(crate) fn closure_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        closure: &syn::ExprClosure,
        args: &[String],
    ) -> Result<(String, Ty), Error> {
        Runtime::closure_value_typed(emitter_ref, closure, args, &[], None)
    }

    pub(crate) fn closure_value_typed_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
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
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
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
                let first = Runtime::bind_closure_pattern_rt(
                    emitter_ref,
                    &tuple.elems[0],
                    &format!("{source}[1]"),
                    Some(key_ty),
                );
                let second = Runtime::bind_closure_pattern_rt(
                    emitter_ref,
                    &tuple.elems[1],
                    &format!("{source}[2]"),
                    Some(value_ty),
                );
                first.and(second)
            } else {
                Runtime::bind_closure_pattern_rt(emitter_ref, input, value, ty)
            };
            if let Err(error) = bound {
                emitter_ref.local_statics.pop();
                Runtime::pop_scope(emitter_ref);
                return Err(error);
            }
        }
        let result = match &*closure.body {
            Expr::Block(block) => match block.block.stmts.split_last() {
                Some((last, rest)) => {
                    for stmt in rest {
                        Runtime::stmt(emitter_ref, stmt)?;
                    }
                    match last {
                        Stmt::Expr(expr, _) => {
                            if emitter_ref.in_statement
                                && !rest.is_empty()
                                && let Expr::Call(call) = expr
                                && let Some(helper) =
                                    Runtime::helper(emitter_ref, call)
                                && !helper.name.ends_with("retain")
                                && matches!(
                                    return_kind(&helper.function)?,
                                    Returns::Value(_)
                                )
                            {
                                let bindings = Runtime::bindings(
                                    emitter_ref,
                                    &helper,
                                    call,
                                )?;
                                Runtime::inline_resolved(
                                    emitter_ref,
                                    helper,
                                    Inline::Statement,
                                    call.span(),
                                    bindings,
                                )?;
                                Ok((String::new(), Ty::VOID))
                            } else {
                                Runtime::value_or_statement_rt(
                                    emitter_ref,
                                    expr,
                                )
                            }
                        }
                        _ => Ok(("nil".to_owned(), Ty::VALUE)),
                    }
                }
                None => Ok(("nil".to_owned(), Ty::NULL)),
            },
            body => Runtime::value_or_statement_rt(emitter_ref, body),
        };
        emitter_ref.local_statics.pop();
        Runtime::pop_scope(emitter_ref);
        result
    }

    pub(crate) fn default_value_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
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
            "i64" | "u64" | "usize" | "u32" | "i32" | "f64" | "f32" => {
                Some("0")
            }
            "Value" => Some("nil"),
            "Vec" | "VecDeque" | "HashMap" | "BTreeMap" | "HashSet"
            | "BTreeSet" | "Map" | "IndexMap" | "IndexSet" => Some("{}"),
            _ => None,
        };
        if let Some(literal) = literal {
            return Ok(literal.to_owned());
        }
        let def = emitter_ref
            .program
            .struct_def(&emitter_ref.module, &name)
            .ok_or_else(|| {
                Error::at(
                    span,
                    format!(
                        "type `{name}` has no default in a compilable handler"
                    ),
                )
            })?;
        if let Some(config) = &def.config {
            let fields = config
                .iter()
                .map(|field| {
                    format!(
                        "{} = {}",
                        lua_key(&field.name),
                        field.default.lua()
                    )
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
                Runtime::default_value(emitter_ref, field_ty, span)?
            ));
        }
        Ok(format!("{{ {} }}", fields.join(", ")))
    }
}
