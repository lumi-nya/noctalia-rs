use super::*;

impl Runtime {
    pub(crate) fn pattern_match_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        value: &str,
        pattern: &Pat,
        error: Option<&str>,
    ) -> Result<(String, PatternBindings), Error> {
        match pattern {
            Pat::Wild(_) => Ok(("true".to_owned(), Vec::new())),
            Pat::Paren(paren) => {
                Runtime::pattern_match(emitter_ref, value, &paren.pat, error)
            }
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
                    let (condition, case_bindings) = Runtime::pattern_match(
                        emitter_ref,
                        value,
                        case,
                        error,
                    )?;
                    conditions.push(condition);
                    if bindings.is_empty() {
                        bindings = case_bindings;
                    }
                }
                Ok((format!("({})", conditions.join(" or ")), bindings))
            }
            Pat::Ident(pattern) => {
                let name = Runtime::binding_name_rt(emitter_ref, pattern)?;
                if let Some((_, subpat)) = &pattern.subpat {
                    let (condition, mut bindings) = Runtime::pattern_match(
                        emitter_ref,
                        value,
                        subpat,
                        error,
                    )?;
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
                    && let Some(variant) = emitter_ref
                        .program
                        .enum_variant(&emitter_ref.module, &segments)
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
                        if let Some(variant) = emitter_ref
                            .program
                            .enum_variant(&emitter_ref.module, &segments)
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                            emitter_ref
                                .program
                                .tuple_variant(&emitter_ref.module, &segments)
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
                            if let Some(variant) = emitter_ref
                                .program
                                .enum_variant(&emitter_ref.module, &segments)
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                    && let Some((text, _)) =
                        Runtime::pattern_bound_rt(emitter_ref, start)
                {
                    conditions.push(format!("({value} >= {text})"));
                }
                if let Some(end) = range.end.as_deref()
                    && let Some((text, _)) =
                        Runtime::pattern_bound_rt(emitter_ref, end)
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
    pub(crate) fn binding_ty_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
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
                .map(|case| Runtime::binding_ty(emitter_ref, case, name, outer))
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
            Pat::Paren(paren) => {
                Runtime::binding_ty(emitter_ref, &paren.pat, name, outer)
            }
            Pat::Reference(reference) => {
                Runtime::binding_ty(emitter_ref, &reference.pat, name, outer)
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
                    .map(|element| {
                        Runtime::binding_ty(emitter_ref, element, name, inner)
                    })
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
                    Runtime::binding_ty(emitter_ref, element, name, inner)
                })
                .find(|ty| *ty != Ty::VALUE)
                .unwrap_or(Ty::VALUE),
            _ => Ty::VALUE,
        }
    }

    /// The Luau literal for a constant used as a match pattern.
    pub(crate) fn pattern_constant_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<(String, Ty)> {
        if name.chars().any(char::is_lowercase) {
            return None;
        }
        if let Some(value) = Runtime::constant(emitter_ref, name) {
            return Some(value);
        }
        let value = emitter_ref
            .program
            .imported_constant(&emitter_ref.module, name)?;
        constant(value)
    }

    pub(crate) fn nested_pattern_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        value: &str,
        pattern: &Pat,
        conditions: &mut Vec<String>,
        bindings: &mut PatternBindings,
    ) -> Result<(), Error> {
        match pattern {
            Pat::Ident(pattern) => {
                let name = Runtime::binding_name_rt(emitter_ref, pattern)?;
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
                    && Runtime::pattern_constant_rt(emitter_ref, &name)
                        .is_none()
                {
                    bindings.push((name.clone(), value.to_owned()));
                    Runtime::nested_pattern_rt(
                        emitter_ref,
                        value,
                        subpat,
                        conditions,
                        bindings,
                    )?;
                    return Ok(());
                }
                match Runtime::pattern_constant_rt(emitter_ref, &name) {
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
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
                Runtime::nested_pattern_rt(
                    emitter_ref,
                    value,
                    &paren.pat,
                    conditions,
                    bindings,
                )?;
            }
            Pat::Reference(reference) => {
                Runtime::nested_pattern_rt(
                    emitter_ref,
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
                    && let Some(variant) = emitter_ref
                        .program
                        .enum_variant(&emitter_ref.module, &segments)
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
                            if let Some(variant) = emitter_ref
                                .program
                                .enum_variant(&emitter_ref.module, &segments)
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
                            emitter_ref
                                .program
                                .tuple_variant(&emitter_ref.module, &segments)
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
                            if let Some(variant) = emitter_ref
                                .program
                                .enum_variant(&emitter_ref.module, &segments)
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
                        &text,
                        element,
                        conditions,
                        bindings,
                    )?;
                }
            }
            Pat::Tuple(tuple) => {
                for (index, element) in tuple.elems.iter().enumerate() {
                    let item = format!("({value})[{}]", index + 1);
                    if !pattern_is_none(element) {
                        conditions.push(format!("({item} ~= nil)"));
                    }
                    Runtime::nested_pattern_rt(
                        emitter_ref,
                        &item,
                        element,
                        conditions,
                        bindings,
                    )?;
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
                    Runtime::nested_pattern_rt(
                        emitter_ref,
                        &item,
                        element,
                        conditions,
                        bindings,
                    )?;
                }
            }
            Pat::Struct(item) => {
                conditions.push(format!("(type({value}) == \"table\")"));
                for field in &item.fields {
                    let Member::Named(name) = &field.member else {
                        continue;
                    };
                    let member = pattern_field(value, &name.to_string());
                    Runtime::nested_pattern_rt(
                        emitter_ref,
                        &member,
                        &field.pat,
                        conditions,
                        bindings,
                    )?;
                }
            }
            Pat::Range(range) => {
                if let Some(start) = range.start.as_deref()
                    && let Some((text, _)) =
                        Runtime::pattern_bound_rt(emitter_ref, start)
                {
                    conditions.push(format!("({value} >= {text})"));
                }
                if let Some(end) = range.end.as_deref()
                    && let Some((text, _)) =
                        Runtime::pattern_bound_rt(emitter_ref, end)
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
                Runtime::nested_pattern_rt(
                    emitter_ref,
                    value,
                    &typed.pat,
                    conditions,
                    bindings,
                )?;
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

    pub(crate) fn tuple_shapes_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        items: &[Expr],
    ) -> Result<Vec<TupleShape>, Error> {
        let mut shapes = Vec::new();
        for item in items {
            let (_, ty) = Runtime::expr(emitter_ref, item)?;
            let shape = if let Expr::Tuple(inner) = strip_reference(item) {
                TupleShape::Tuple(Runtime::tuple_shapes(
                    emitter_ref,
                    &inner.elems.iter().cloned().collect::<Vec<_>>(),
                )?)
            } else {
                TupleShape::Leaf(ty)
            };
            shapes.push(shape);
        }
        Ok(shapes)
    }

    pub(crate) fn assign_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        left: &Expr,
        right: &Expr,
        op: &str,
    ) -> Result<(), Error> {
        emitter_ref.emitted = true;
        if op == "="
            && let Expr::Tuple(tuple) = strip_reference(left)
        {
            let (text, _) = Runtime::expr(emitter_ref, right)?;
            let source = Runtime::temp(emitter_ref);
            emitter_ref.uses_deep_clone = true;
            Runtime::line(emitter_ref, &format!("local {source} = {text}"));
            let mut values = Vec::new();
            for index in 0..tuple.elems.len() {
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {value} = deep_clone({source}[{}])",
                        index + 1
                    ),
                );
                values.push(value);
            }
            for (index, element) in tuple.elems.iter().enumerate() {
                let mut local = false;
                let target = Runtime::assign_target(
                    emitter_ref,
                    strip_reference(element),
                    &mut local,
                )?;
                Runtime::line(
                    emitter_ref,
                    &format!("{target} = {}", values[index]),
                );
                if local
                    && let Some(name) = path_ident(strip_reference(element))
                {
                    Runtime::push(emitter_ref, &name, Ty::VALUE);
                }
            }
            for element in &tuple.elems {
                Runtime::clear_present_target(emitter_ref, element);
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
                    if Runtime::statementisable_match(
                        emitter_ref,
                        item,
                        false,
                    ) =>
                {
                    Runtime::statement_match(emitter_ref, item)?
                }
                _ => Runtime::expr(emitter_ref, right)?,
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
                && Runtime::target_has_index_rt(left)
            {
                let staged = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {staged} = {text}"));
                if let Some(shape) =
                    emitter_ref.tuple_expr_shapes.get(&text).cloned()
                {
                    emitter_ref.tuple_expr_shapes.insert(staged.clone(), shape);
                }
                if let Some(types) = emitter_ref.tuple_types.get(&text).cloned()
                {
                    emitter_ref.tuple_types.insert(staged.clone(), types);
                }
                if let Some(origin) =
                    emitter_ref.tuple_expr_text.get(&text).cloned()
                {
                    emitter_ref.tuple_expr_text.insert(staged.clone(), origin);
                }
                text = staged;
            }
            let target = Runtime::assign_target(
                emitter_ref,
                strip_reference(left),
                &mut is_local,
            )?;
            (target, (text, ty))
        } else {
            let target = Runtime::assign_target(
                emitter_ref,
                strip_reference(left),
                &mut is_local,
            )?;
            (target, Runtime::expr(emitter_ref, right)?)
        };
        let (text, ty) = rhs;
        if text.is_empty() || ty.base == Base::Void {
            if !text.is_empty() {
                Runtime::line(emitter_ref, &text);
            }
            return Ok(());
        }
        if matches!(strip_reference(left), Expr::Index(_)) {
            reject_null(
                &text,
                ty,
                right.span(),
                "an index assignment",
                Runtime::strict(emitter_ref),
                Runtime::proven_present(emitter_ref, right),
            )?;
        }
        let call_shape = if matches!(strip_reference(right), Expr::Call(_)) {
            emitter_ref
                .last_tuple_shape
                .take()
                .or_else(|| emitter_ref.tuple_expr_shapes.get(&text).cloned())
        } else {
            None
        };
        Runtime::clear_present_target(emitter_ref, left);
        Runtime::line(emitter_ref, &format!("{target} {op} {text}"));
        if is_local
            && op == "="
            && let Some(name) = path_ident(strip_reference(left))
        {
            let owned = emitter_ref
                .callback_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            let id = match Runtime::typed_callback_id(emitter_ref, right) {
                Some(_) if owned => {
                    Some(super::ops::UNRESOLVED_CALLBACK_ID.to_owned())
                }
                other => other,
            };
            Runtime::set_callback_id(emitter_ref, &name, id);
            let owned_action = emitter_ref
                .action_ids
                .iter()
                .rev()
                .any(|scope| scope.contains_key(&name));
            // An assignment to a known binding keeps it unresolved even when
            // this branch has no id, so a later branch cannot establish one.
            let action_id = if owned_action {
                Some(super::ops::UNRESOLVED_ACTION_ID.to_owned())
            } else {
                Runtime::typed_action_id(emitter_ref, right)
            };
            Runtime::set_action_id(emitter_ref, &name, action_id);
        }
        if is_local && let Some(name) = path_ident(strip_reference(left)) {
            emitter_ref.tuple_types.remove(&name);
            emitter_ref.tuple_expr_text.remove(&name);
            let prefix = format!("{name}.");
            let stale = emitter_ref
                .tuple_expr_shapes
                .keys()
                .filter(|key| {
                    key.starts_with(&prefix) || *key == &name || *key == &text
                })
                .cloned()
                .collect::<Vec<_>>();
            for key in stale {
                emitter_ref.tuple_expr_shapes.remove(&key);
            }
            if let Expr::Tuple(items) = strip_reference(right) {
                let shapes = Runtime::tuple_shapes(
                    emitter_ref,
                    &items.elems.iter().cloned().collect::<Vec<_>>(),
                )?;
                emitter_ref.tuple_types.insert(name.clone(), shapes.clone());
                emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
            } else if let Expr::Struct(item) = strip_reference(right)
                && let Some(class) =
                    item.path.segments.last().map(|s| s.ident.to_string())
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
            } else if let Some(source) = path_ident(strip_reference(right)) {
                if let Some(shapes) =
                    emitter_ref.tuple_types.get(&source).cloned()
                {
                    emitter_ref
                        .tuple_types
                        .insert(name.clone(), shapes.clone());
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
            } else if let Some(shapes) = call_shape {
                emitter_ref.tuple_types.insert(name.clone(), shapes.clone());
                emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
            } else if let Some(shapes) =
                emitter_ref.tuple_expr_shapes.get(&text).cloned()
            {
                emitter_ref.tuple_types.insert(name.clone(), shapes.clone());
                emitter_ref.tuple_expr_shapes.insert(name.clone(), shapes);
            }
            Runtime::push(emitter_ref, &name, ty);
        }
        Ok(())
    }

    /// The storage behind a guard chain such as `MUTEX.lock().unwrap()`, so
    /// `*guard = value` and `guard.field = value` write the static instead of
    /// the guard copy. Only a static is proven storage, and only the writable wrappers
    /// whose Luau mapping returns it are stripped.
    /// A lock static is storage a guard can alias, and only a std lock is
    /// proven. A crate type that happens to be named `Mutex` is not.
    pub(crate) fn guard_storage_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
        module: &str,
    ) -> bool {
        match static_kind(ty) {
            StaticKind::Mutex | StaticKind::RwLock => {
                Runtime::lock_type_rt(emitter_ref, ty, module)
            }
            // A lazy or once static stores its inner value, so accept it only
            // when that value is a lock and the wrapper itself is proven.
            StaticKind::Lazy | StaticKind::OnceLock => {
                if !Runtime::lock_type_rt(emitter_ref, ty, module) {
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
                        Runtime::guard_storage(emitter_ref, inner, module)
                    }
                    _ => false,
                })
            }
            _ => false,
        }
    }

    pub(crate) fn place_alias_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<DerefPlace> {
        for scope in emitter_ref.deref_places.iter().rev() {
            if let Some(place) = scope.get(name) {
                return place.clone();
            }
        }
        None
    }

    pub(crate) fn clear_place_alias_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        if let Some(scope) = emitter_ref.deref_places.last_mut() {
            scope.insert(name.to_owned(), None);
        }
    }

    pub(crate) fn assign_target_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        is_local: &mut bool,
    ) -> Result<String, Error> {
        match expr {
            Expr::Path(path) => {
                if let Some(ident) = path.path.get_ident() {
                    let name = ident.to_string();
                    if let Some(local) = emitter_ref
                        .local_statics
                        .iter()
                        .rev()
                        .find_map(|scope| scope.get(&name))
                    {
                        let kind = local.kind;
                        Runtime::reject_lazy_static_write_rt(
                            kind,
                            expr.span(),
                        )?;
                        let lua = local.name.clone();
                        *is_local = true;
                        return Ok(lua);
                    }
                    if Runtime::lookup(emitter_ref, &name).is_some()
                        || emitter_ref.containers.contains_key(&name)
                    {
                        *is_local = true;
                        return Ok(Runtime::local_name(emitter_ref, &name));
                    }
                    let resolved = emitter_ref
                        .program
                        .resolve_static(
                            &emitter_ref.module,
                            std::slice::from_ref(&name),
                        )
                        .map(|(module, item)| (module, item.ident.to_string()));
                    if let Some((module, canonical)) = resolved {
                        let def = Runtime::register_static(
                            emitter_ref,
                            &module,
                            &canonical,
                        )?;
                        Runtime::reject_lazy_static_write_rt(
                            def.kind,
                            expr.span(),
                        )?;
                        return Ok(def.name);
                    }
                    return Err(Error::at(
                        expr.span(),
                        format!("assignment to undeclared local `{name}`"),
                    ));
                }
                let resolved = path_segments(&path.path).and_then(|segments| {
                    emitter_ref
                        .program
                        .resolve_static(&emitter_ref.module, &segments)
                        .map(|(module, item)| (module, item.ident.to_string()))
                });
                if let Some((module, name)) = resolved {
                    let def =
                        Runtime::register_static(emitter_ref, &module, &name)?;
                    Runtime::reject_lazy_static_write_rt(
                        def.kind,
                        expr.span(),
                    )?;
                    return Ok(def.name);
                }
                Err(Error::at(
                    expr.span(),
                    "only assignments to local variables, statics, and table fields are supported",
                ))
            }
            Expr::Field(field) => {
                let base_expr = strip_reference(&field.base);
                let base = Runtime::assign_base_rt(
                    emitter_ref,
                    base_expr,
                    is_local,
                    expr.span(),
                )?;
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
                let base = Runtime::assign_base_rt(
                    emitter_ref,
                    base_expr,
                    is_local,
                    expr.span(),
                )?;
                let (key, key_ty) = Runtime::expr(emitter_ref, &index.index)?;
                if key_ty.base == Base::Int {
                    Ok(format!("{base}[({key}) + 1]"))
                } else {
                    Ok(format!("{base}[{key}]"))
                }
            }
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                let inner = strip_reference(&unary.expr);
                if let Some(text) = Runtime::alias_target_text_rt(
                    emitter_ref,
                    inner,
                    expr.span(),
                )? {
                    return Ok(text);
                }
                match Runtime::guard_place_rt(emitter_ref, inner) {
                    Some(place) => {
                        Runtime::assign_target(emitter_ref, place, is_local)
                    }
                    None => {
                        // Inlined `&mut` parameters write through a copy
                        // that is written back after the call. A plain
                        // local reference has no writeback, so assigning
                        // through it would silently write the local copy.
                        let is_mut_param =
                            path_ident(inner).is_some_and(|name| {
                                emitter_ref
                                    .inline_mut_params
                                    .iter()
                                    .any(|frame| frame.contains(&name))
                            });
                        if is_mut_param || !matches!(inner, Expr::Path(_)) {
                            Runtime::assign_target(emitter_ref, inner, is_local)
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
