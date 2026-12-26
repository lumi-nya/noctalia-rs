use super::*;

mod more;

impl Runtime {
    pub(crate) fn static_receiver_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<OptionalStatic, Error> {
        let Expr::Path(path) = strip_reference(expr) else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        let Some(name) = segments.last() else {
            return Ok(None);
        };
        if let Some(local) = emitter_ref
            .local_statics
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
        {
            return Ok(Some((local.name.clone(), local.kind)));
        }
        if let Some(kind) = emitter_ref.containers.get(name) {
            return Ok(Some((name.clone(), *kind)));
        }
        let Some((module, _)) = emitter_ref
            .program
            .resolve_static(&emitter_ref.module, &segments)
        else {
            return Ok(None);
        };
        let def = Runtime::register_static(emitter_ref, &module, name)?;
        Ok(Some((def.name, def.kind)))
    }

    pub(crate) fn alias_target_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        lua: &str,
    ) -> Option<String> {
        let needle = format!("local {lua} = ");
        for line in emitter_ref.out.lines().rev() {
            if line.contains("local function ") {
                break;
            }
            if let Some(position) = line.find(&needle) {
                let value = line[position + needle.len()..].trim();
                if value.contains('(') || value == "nil" {
                    return None;
                }
                if value.starts_with("__static_")
                    || value.contains('[')
                    || value.contains('.')
                {
                    return Some(value.to_owned());
                }
                return None;
            }
        }
        None
    }

    pub(crate) fn static_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        lua: &str,
        kind: StaticKind,
        call: &ExprMethodCall,
        args: &[&Expr],
    ) -> Result<(String, Ty), Error> {
        match call.method.to_string().as_str() {
            "call_once" => {
                let closure = arg(args, 0, call)?;
                Runtime::line(emitter_ref, &format!("if not {lua} then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(emitter_ref, &format!("{lua} = true"));
                let (text, _) = Runtime::invoke_arg(emitter_ref, closure, &[])?;
                if !text.is_empty() {
                    Runtime::line(emitter_ref, &text);
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok((String::new(), Ty::VOID))
            }
            "get_or_init" | "get_or_try_init" => {
                let target = Runtime::alias_target_rt(emitter_ref, lua)
                    .unwrap_or_else(|| lua.to_owned());
                let closure = arg(args, 0, call)?;
                Runtime::line(emitter_ref, &format!("if {target} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, ty) =
                    Runtime::invoke_arg(emitter_ref, closure, &[])?;
                if text.is_empty() || ty.base == Base::Void {
                    Runtime::line(emitter_ref, &format!("{target} = true"));
                } else {
                    Runtime::line(emitter_ref, &format!("{target} = {text}"));
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok((
                    target,
                    Ty {
                        result: false,
                        ..ty
                    },
                ))
            }
            "set" => {
                let value = arg(args, 0, call)?;
                let (text, _) = Runtime::expr(emitter_ref, value)?;
                let previous = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {previous} = ({lua} ~= nil)"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("if not {previous} then {lua} = {text} end"),
                );
                if emitter_ref.in_statement {
                    Ok((String::new(), Ty::VOID))
                } else {
                    Ok((previous, Ty::BOOL))
                }
            }
            "take" => {
                Runtime::line(emitter_ref, &format!("local __taken = {lua}"));
                Runtime::line(emitter_ref, &format!("{lua} = nil"));
                Ok(("__taken".to_owned(), Ty::VALUE))
            }
            "lock" | "read" | "write" => {
                Ok((lua.to_owned(), Ty::result(Base::Value)))
            }
            "get" | "get_mut" | "load" | "deref" | "borrow" | "borrow_mut" => {
                Ok((lua.to_owned(), Ty::VALUE))
            }
            "store" | "swap" => {
                let value = arg(args, 0, call)?;
                let (text, _) = Runtime::expr(emitter_ref, value)?;
                let previous = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {previous} = {lua}"),
                );
                Runtime::line(emitter_ref, &format!("{lua} = {text}"));
                Ok((previous, Ty::VALUE))
            }
            "fetch_add" | "fetch_sub" => {
                let value = arg(args, 0, call)?;
                let (text, _) = Runtime::expr(emitter_ref, value)?;
                let previous = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {previous} = {lua}"),
                );
                let operator =
                    if call.method == "fetch_add" { "+" } else { "-" };
                Runtime::line(
                    emitter_ref,
                    &format!("{lua} = {previous} {operator} {text}"),
                );
                Ok((previous, Ty::INT))
            }
            "is_completed" | "is_finished" => {
                Ok((format!("({lua} ~= nil)"), Ty::BOOL))
            }
            _ => {
                let _ = kind;
                Err(Error::at(
                    call.method.span(),
                    format!(
                        "method `{}` on a static is not supported by the Luau compiler",
                        call.method
                    ),
                ))
            }
        }
    }

    /// Whether an iterator chain yields `(key, value)` pairs.
    pub(crate) fn pair_source_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "iter" | "into_iter" => match strip_reference(&call.receiver) {
                    Expr::Path(path) => path
                        .path
                        .get_ident()
                        .and_then(|name| {
                            Runtime::lookup(emitter_ref, &name.to_string())
                        })
                        .is_some_and(|ty| ty.base == Base::Table),
                    _ => false,
                },
                "enumerate" | "zip" => true,
                "rev" | "take_while" | "skip_while" | "flat_map" | "chain" => {
                    Runtime::pair_source_rt(emitter_ref, &call.receiver)
                }
                "map" | "filter" | "filter_map" | "take" | "skip"
                | "flatten" | "copied" | "cloned" => {
                    Runtime::pair_source_rt(emitter_ref, &call.receiver)
                }
                _ => false,
            },
            _ => false,
        }
    }

    /// Whether this expression is already an iterator source or adaptor
    /// chain, as opposed to an `Option` or `Result` value. This keeps
    /// `Option::map` and friends on the combinator path.
    pub(crate) fn adaptor_shaped_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "iter" | "into_iter" | "values" | "keys" | "chars"
                | "bytes" | "lines" | "split" | "split_whitespace"
                | "splitn" | "match_indices" | "rsplit" | "split_inclusive" => {
                    true
                }
                "map" | "filter" | "filter_map" | "flat_map" | "take"
                | "skip" | "take_while" | "skip_while" | "zip" | "chain"
                | "enumerate" | "rev" | "flatten" | "copied" | "cloned" => {
                    Runtime::adaptor_shaped_rt(_emitter_ref, &call.receiver)
                }
                _ => false,
            },
            Expr::Range(_) | Expr::Array(_) => true,
            Expr::Macro(mac) => macro_name(mac) == "vec",
            _ => false,
        }
    }

    pub(crate) fn adaptor_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<OptionalValue, Error> {
        if !(call.method == "map"
            || call.method == "filter"
            || call.method == "filter_map"
            || call.method == "flat_map"
            || call.method == "take_while"
            || call.method == "skip_while"
            || call.method == "zip"
            || call.method == "chain"
            || call.method == "enumerate"
            || call.method == "rev")
            || !Runtime::adaptor_shaped_rt(emitter_ref, &call.receiver)
        {
            return Ok(None);
        }
        let expr = Expr::MethodCall(call.clone());
        if Runtime::adaptor_has_callback(&expr) {
            return Ok(None);
        }
        let pair = Runtime::pair_source_rt(emitter_ref, &expr);
        let table = Runtime::materialize_iter_rt(emitter_ref, &expr, pair)?;
        Ok(Some((table, Ty::LIST)))
    }

    pub(crate) fn has_deferred_callback_rt(expr: &Expr) -> bool {
        let Expr::MethodCall(call) = strip_reference(expr) else {
            return false;
        };
        matches!(
            call.method.to_string().as_str(),
            "map"
                | "filter"
                | "filter_map"
                | "flat_map"
                | "flatten"
                | "take_while"
                | "skip_while"
                | "zip"
                | "rev"
                | "enumerate"
                | "chain"
        ) || Runtime::has_deferred_callback_rt(&call.receiver)
    }

    pub(crate) fn done_names_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
    ) -> Vec<String> {
        ITER_DONE.with(|slot| slot.borrow().clone())
    }

    pub(crate) fn emit_done_break_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        for name in Runtime::done_names_rt(emitter_ref) {
            Runtime::line(emitter_ref, &format!("if {name} then break end"));
        }
    }

    /// `take` gates adaptor closures: once its counter is exhausted the
    /// loop must stop before an upstream `map` or `filter` closure runs.
    pub(crate) fn emit_guard_breaks_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        guards: &[String],
    ) {
        for guard in guards {
            Runtime::line(
                emitter_ref,
                &format!("if not ({guard}) then break end"),
            );
        }
    }

    pub(crate) fn with_done_rt<'emitter, T>(
        emitter_ref: &mut Emitter<'emitter>,
        name: Option<String>,
        action: impl FnOnce(&mut Emitter) -> Result<T, Error>,
    ) -> Result<T, Error> {
        if let Some(name) = name.clone() {
            ITER_DONE.with(|slot| slot.borrow_mut().push(name));
        }
        let result = action(emitter_ref);
        if name.is_some() {
            ITER_DONE.with(|slot| {
                slot.borrow_mut().pop();
            });
        }
        result
    }

    pub(crate) fn materialize_iter_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        pair: bool,
    ) -> Result<String, Error> {
        let table = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {table} = {{}}"));
        Runtime::emit_iter_rt(emitter_ref, expr, pair, &|emitter, value| {
            Runtime::line(emitter, &format!("table.insert({table}, {value})"));
            Ok(())
        })?;
        Runtime::line(emitter_ref, &format!("{table}.__next = 1"));
        Ok(table)
    }

    pub(crate) fn expr_element_ty_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Ty {
        let expr = strip_reference(expr);
        match expr {
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "iter" | "into_iter"
                ) =>
            {
                Runtime::expr_element_ty_rt(emitter_ref, &call.receiver)
            }
            Expr::Array(array) => array
                .elems
                .first()
                .map(|item| constant(item).map_or(Ty::VALUE, |(_, ty)| ty))
                .unwrap_or(Ty::VALUE),
            Expr::Macro(mac) if mac.mac.path.is_ident("vec") => {
                match syn::parse2::<syn::ExprArray>(mac.mac.tokens.clone()) {
                    Ok(array) => Runtime::expr_element_ty_rt(
                        emitter_ref,
                        &Expr::Array(array),
                    ),
                    Err(_) => Ty::VALUE,
                }
            }
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|name| {
                    Runtime::lookup(emitter_ref, &name.to_string())
                })
                .and_then(|ty| ty.element.map(Ty::new))
                .unwrap_or(Ty::VALUE),
            _ => Ty::VALUE,
        }
    }

    pub(crate) fn pair_types_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> (Ty, Ty) {
        match strip_reference(expr) {
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "enumerate" => (
                    Ty::INT,
                    Runtime::expr_element_ty_rt(emitter_ref, &call.receiver),
                ),
                "zip" => {
                    let key = Runtime::expr_element_ty_rt(
                        emitter_ref,
                        &call.receiver,
                    );
                    let value = call
                        .args
                        .first()
                        .map(|arg| {
                            Runtime::expr_element_ty_rt(emitter_ref, arg)
                        })
                        .unwrap_or(Ty::VALUE);
                    (key, value)
                }
                "map" | "filter" | "filter_map" | "take" | "skip"
                | "flatten" | "copied" | "cloned" | "rev" | "take_while"
                | "skip_while" | "flat_map" | "chain" => {
                    Runtime::pair_types_rt(emitter_ref, &call.receiver)
                }
                "iter" | "into_iter" => {
                    if let Expr::Path(path) = strip_reference(&call.receiver)
                        && let Some(name) = path.path.get_ident()
                        && Runtime::lookup(emitter_ref, &name.to_string())
                            .is_some_and(|ty| ty.base == Base::Table)
                    {
                        (Ty::STRING_LIST, Ty::VALUE)
                    } else {
                        (Ty::VALUE, Ty::VALUE)
                    }
                }
                _ => (Ty::VALUE, Ty::VALUE),
            },
            _ => (Ty::VALUE, Ty::VALUE),
        }
    }

    pub(crate) fn invoke_pair_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arg: &Expr,
        value: &str,
        key_ty: Ty,
        value_ty: Ty,
    ) -> Result<(String, Ty), Error> {
        if let Expr::Closure(closure) = arg {
            return Runtime::closure_value_typed(
                emitter_ref,
                closure,
                std::slice::from_ref(&value.to_owned()),
                &[],
                Some((key_ty, value_ty)),
            );
        }
        Runtime::invoke_arg(
            emitter_ref,
            arg,
            std::slice::from_ref(&value.to_owned()),
        )
    }

    pub(crate) fn combinator_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
        ty: Ty,
    ) -> Result<OptionalValue, Error> {
        match method {
            "lock" | "read" | "write" => {
                return Ok(Some((receiver.to_owned(), Ty::result(ty.base))));
            }
            "map_err" => {
                return Ok(Some((receiver.to_owned(), ty)));
            }
            "err" if ty.result => {
                let multi_return = match strip_reference(&call.receiver) {
                    Expr::Call(_) => true,
                    Expr::MethodCall(inner) => {
                        inner.method == "parse"
                            || inner.method.to_string().ends_with("_result")
                    }
                    _ => false,
                };
                if !multi_return {
                    return Err(Error::at(
                        call.method.span(),
                        "err() needs a call returning a Result pair; a stored Result binds only its value in Luau, so its error is not available",
                    ));
                }
                let value = Runtime::temp(emitter_ref);
                let error = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value}, {error} = {receiver}"),
                );
                let error_ty = match strip_reference(&call.receiver) {
                    Expr::MethodCall(inner) if inner.method == "parse" => {
                        Ty::OPT_STR
                    }
                    Expr::Call(inner) => Runtime::helper(emitter_ref, inner)
                        .and_then(|helper| match &helper.function.sig.output {
                            syn::ReturnType::Type(_, ret_ty) => {
                                let Type::Path(path) = &**ret_ty else {
                                    return None;
                                };
                                let segment = path.path.segments.last()?;
                                let syn::PathArguments::AngleBracketed(args) =
                                    &segment.arguments
                                else {
                                    return None;
                                };
                                let err_ty = args.args.iter().nth(1)?;
                                let syn::GenericArgument::Type(err_ty) = err_ty
                                else {
                                    return None;
                                };
                                let mut hinted = type_hint(err_ty);
                                hinted.optional = true;
                                hinted.result = false;
                                Some(hinted)
                            }
                            syn::ReturnType::Default => None,
                        })
                        .unwrap_or(Ty::OPT_VALUE),
                    _ => Ty::OPT_VALUE,
                };
                return Ok(Some((error, error_ty)));
            }
            "get_or_init" | "get_or_try_init"
                if is_identifier(receiver)
                    || (receiver.starts_with(|c: char| {
                        c.is_ascii_alphabetic() || c == '_'
                    }) && (receiver.ends_with(']')
                        || receiver.contains('.'))) =>
            {
                let target = Runtime::alias_target_rt(emitter_ref, receiver)
                    .unwrap_or_else(|| receiver.to_owned());
                if target == receiver
                    && is_identifier(receiver)
                    && (Runtime::lookup(emitter_ref, receiver).is_some()
                        || receiver.starts_with("__t"))
                {
                    return Err(Error::at(
                        call.method.span(),
                        "get_or_init() needs an assignable static or field lvalue",
                    ));
                }
                let closure = arg(args, 0, call)?;
                Runtime::line(emitter_ref, &format!("if {target} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, value_ty) =
                    Runtime::invoke_arg(emitter_ref, closure, &[])?;
                if text.is_empty() || value_ty.base == Base::Void {
                    Runtime::line(emitter_ref, &format!("{target} = true"));
                } else {
                    Runtime::line(emitter_ref, &format!("{target} = {text}"));
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((
                    target,
                    Ty {
                        result: false,
                        ..value_ty
                    },
                )));
            }
            "unwrap_or_else" if ty.result => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let error = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value}, {error} = {receiver}"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("local {result} = {value}"),
                );
                Runtime::line(emitter_ref, &format!("if {error} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, fallback_ty) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&error),
                )?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((
                    result,
                    Ty::new(wider(ty, fallback_ty).base),
                )));
            }
            "map" | "and_then" => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result}"));
                Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, value_ty) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&value),
                )?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((
                    result,
                    Ty {
                        optional: true,
                        ..value_ty
                    },
                )));
            }
            "filter" => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result}"));
                Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, _) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&value),
                )?;
                Runtime::line(
                    emitter_ref,
                    &format!("if {text} then {result} = {value} end"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((result, Ty::opt(ty.base))));
            }
            "is_some_and" => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result} = false"));
                Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, _) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&value),
                )?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((result, Ty::BOOL)));
            }
            "map_or" => {
                let default = arg(args, 0, call)?;
                let closure = arg(args, 1, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                let (fallback, fallback_ty) =
                    Runtime::expr(emitter_ref, default)?;
                Runtime::line(
                    emitter_ref,
                    &format!("local {result} = {fallback}"),
                );
                Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, value_ty) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&value),
                )?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((result, wider(fallback_ty, value_ty))));
            }
            "map_or_else" => {
                let default = arg(args, 0, call)?;
                let closure = arg(args, 1, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result}"));
                Runtime::line(emitter_ref, &format!("if {value} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (fallback, fallback_ty) =
                    Runtime::invoke_arg(emitter_ref, default, &[])?;
                Runtime::line(emitter_ref, &format!("{result} = {fallback}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, value_ty) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&value),
                )?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((result, wider(fallback_ty, value_ty))));
            }
            "unwrap_or_else" | "or_else" => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("local {result} = {value}"),
                );
                Runtime::line(emitter_ref, &format!("if {value} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, mut fallback_ty) =
                    Runtime::fallback(emitter_ref, closure, ty)?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                // Only a real fallback value clears the receiver's nullness;
                // a fallback that is itself null must reach the insertion
                // check like any other null.
                if text != "nil" && !fallback_ty.null {
                    fallback_ty.null = false;
                }
                return Ok(Some((result, fallback_ty)));
            }
            "ok_or" => {
                let message = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("if {value} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (error, _) = Runtime::expr(emitter_ref, message)?;
                Runtime::line(
                    emitter_ref,
                    &format!("error(tostring({error}))"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((
                    value,
                    Ty {
                        result: false,
                        ..ty
                    },
                )));
            }
            "ok_or_else" => {
                let message = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("if {value} == nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (error, _) =
                    Runtime::invoke_arg(emitter_ref, message, &[])?;
                Runtime::line(
                    emitter_ref,
                    &format!("error(tostring({error}))"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return Ok(Some((
                    value,
                    Ty {
                        result: false,
                        ..ty
                    },
                )));
            }
            _ => {}
        }
        Ok(None)
    }

    /// Whether `expr` is an iterator shape whose reverse search order
    /// and 0-based index this emitter can prove: a plain slice, byte, or
    /// char iterator, a range, or those under `rev`, `copied`, or
    /// `cloned`. Callback adaptors and pair iterators stay unsupported,
    /// because their predicate call order cannot match Rust.
    pub(crate) fn rposition_receiver_proven_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        if Runtime::pair_source_rt(emitter_ref, expr) {
            return false;
        }
        match strip_reference(expr) {
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "iter" | "into_iter" | "bytes" | "chars" => true,
                "rev" | "copied" | "cloned" => {
                    Runtime::rposition_receiver_proven_rt(
                        emitter_ref,
                        &call.receiver,
                    )
                }
                _ => false,
            },
            Expr::Range(_) => true,
            _ => false,
        }
    }

    /// Iterator terminal calls that fold a collection into one value.
    pub(crate) fn aggregate_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<OptionalValue, Error> {
        let method = call.method.to_string();
        if method != "nth"
            && !matches!(
                method.as_str(),
                "any"
                    | "all"
                    | "sum"
                    | "count"
                    | "for_each"
                    | "find"
                    | "position"
                    | "find_map"
                    | "rposition"
            )
        {
            return Ok(None);
        }
        let args = call.args.iter().collect::<Vec<_>>();
        if method == "nth" {
            let wanted = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
            let wanted_local = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {wanted_local} = ({wanted})"),
            );
            let result = Runtime::temp(emitter_ref);
            let seen = Runtime::temp(emitter_ref);
            let done = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {result}, {seen}, {done} = nil, 0, false"),
            );
            let body = |emitter: &mut Emitter,
                        value: &str|
             -> Result<(), Error> {
                Runtime::line(emitter, &format!("if {done} then break end"));
                Runtime::line(
                    emitter,
                    &format!("if {seen} == ({wanted_local}) then"),
                );
                emitter.indent = emitter.indent.saturating_add(1);
                Runtime::line(emitter, &format!("{result} = {value}"));
                Runtime::line(emitter, &format!("{done} = true"));
                Runtime::line(emitter, "break");
                emitter.indent = emitter.indent.saturating_sub(1);
                Runtime::line(emitter, "end");
                Runtime::line(
                    emitter,
                    &format!("if {result} == nil then {seen} = {seen} + 1 end"),
                );
                Ok(())
            };
            Runtime::with_done_rt(
                emitter_ref,
                Some(done.clone()),
                |emitter| {
                    Runtime::emit_iter_rt(emitter, &call.receiver, false, &body)
                },
            )?;
            return Ok(Some((result, Ty::OPT_VALUE)));
        }
        let Some(closure) = args.first().copied() else {
            if method == "sum" {
                let result = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {result} = 0"));
                let body =
                    |emitter: &mut Emitter, value: &str| -> Result<(), Error> {
                        Runtime::line(
                            emitter,
                            &format!("{result} = {result} + ({value})"),
                        );
                        Ok(())
                    };
                Runtime::emit_iter_rt(
                    emitter_ref,
                    &call.receiver,
                    false,
                    &body,
                )?;
                let ty =
                    if Runtime::expr_element_ty_rt(emitter_ref, &call.receiver)
                        .base
                        == Base::Float
                    {
                        Ty::FLOAT
                    } else {
                        Ty::INT
                    };
                return Ok(Some((result, ty)));
            }
            if method == "count" {
                if Runtime::adaptor_shaped_rt(emitter_ref, &call.receiver) {
                    let result = Runtime::temp(emitter_ref);
                    Runtime::line(emitter_ref, &format!("local {result} = 0"));
                    let body = |emitter: &mut Emitter,
                                _value: &str|
                     -> Result<(), Error> {
                        Runtime::line(
                            emitter,
                            &format!("{result} = {result} + 1"),
                        );
                        Ok(())
                    };
                    Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        false,
                        &body,
                    )?;
                    return Ok(Some((result, Ty::INT)));
                }
                let (receiver, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                return Ok(Some((format!("#{receiver}"), Ty::INT)));
            }
            return Ok(None);
        };
        if matches!(method.as_str(), "find" | "position")
            && matches!(closure, Expr::Closure(_))
        {
            let result = Runtime::temp(emitter_ref);
            let done = Runtime::temp(emitter_ref);
            Runtime::line(
                emitter_ref,
                &format!("local {result}, {done} = nil, false"),
            );
            let index = (method == "position").then(|| {
                let index = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {index} = 0"));
                index
            });
            let nested = has_flatten_adaptor(&call.receiver);
            let body = |emitter: &mut Emitter,
                        value: &str|
             -> Result<(), Error> {
                if let Some(index) = &index {
                    Runtime::line(emitter, &format!("{index} = {index} + 1"));
                }
                if nested {
                    Runtime::line(emitter, &format!("if {result} == nil then"));
                    emitter.indent = emitter.indent.saturating_add(1);
                }
                let (text, _) = Runtime::invoke_arg(
                    emitter,
                    closure,
                    std::slice::from_ref(&value.to_owned()),
                )?;
                let condition = if nested {
                    format!("({text})")
                } else {
                    text.clone()
                };
                Runtime::line(emitter, &format!("if {condition} then"));
                emitter.indent = emitter.indent.saturating_add(1);
                let found = index.as_deref().unwrap_or(value);
                Runtime::line(emitter, &format!("{result} = {found}"));
                Runtime::line(emitter, &format!("{done} = true"));
                Runtime::line(emitter, "break");
                emitter.indent = emitter.indent.saturating_sub(1);
                Runtime::line(emitter, "end");
                if nested {
                    emitter.indent = emitter.indent.saturating_sub(1);
                    Runtime::line(emitter, "end");
                }
                Ok(())
            };
            Runtime::with_done_rt(
                emitter_ref,
                Some(done.clone()),
                |emitter| {
                    Runtime::emit_iter_rt(emitter, &call.receiver, false, &body)
                },
            )?;
            let ty = if index.is_some() {
                Ty::OPT_INT
            } else {
                Ty::OPT_VALUE
            };
            return Ok(Some((result, ty)));
        }
        if matches!(method.as_str(), "find_map" | "rposition")
            && matches!(closure, Expr::Closure(_))
        {
            if method == "find_map" {
                let result = Runtime::temp(emitter_ref);
                let done = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {result}, {done} = nil, false"),
                );
                let body = |emitter: &mut Emitter,
                            value: &str|
                 -> Result<(), Error> {
                    let (text, _) = Runtime::invoke_arg(
                        emitter,
                        closure,
                        std::slice::from_ref(&value.to_owned()),
                    )?;
                    if text.is_empty() {
                        return Ok(());
                    }
                    let mapped = Runtime::temp(emitter);
                    Runtime::line(
                        emitter,
                        &format!("local {mapped} = ({text})"),
                    );
                    Runtime::line(emitter, &format!("if {mapped} ~= nil then"));
                    emitter.indent = emitter.indent.saturating_add(1);
                    Runtime::line(emitter, &format!("{result} = {mapped}"));
                    Runtime::line(emitter, &format!("{done} = true"));
                    Runtime::line(emitter, "break");
                    emitter.indent = emitter.indent.saturating_sub(1);
                    Runtime::line(emitter, "end");
                    Ok(())
                };
                Runtime::with_done_rt(
                    emitter_ref,
                    Some(done.clone()),
                    |emitter| {
                        Runtime::emit_iter_rt(
                            emitter,
                            &call.receiver,
                            false,
                            &body,
                        )
                    },
                )?;
                return Ok(Some((result, Ty::OPT_VALUE)));
            }
            if !Runtime::rposition_receiver_proven_rt(
                emitter_ref,
                &call.receiver,
            ) {
                return Ok(None);
            }
            let table = Runtime::materialize_iter_rt(
                emitter_ref,
                &call.receiver,
                false,
            )?;
            let result = Runtime::temp(emitter_ref);
            let index = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {result} = nil"));
            Runtime::line(
                emitter_ref,
                &format!("for {index} = #{table}, 1, -1 do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let (text, _) = Runtime::invoke_arg(
                emitter_ref,
                closure,
                std::slice::from_ref(&format!("{table}[{index}]")),
            )?;
            Runtime::line(emitter_ref, &format!("if ({text}) then"));
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            Runtime::line(emitter_ref, &format!("{result} = {index} - 1"));
            Runtime::line(emitter_ref, "break");
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return Ok(Some((result, Ty::OPT_INT)));
        }
        if matches!(method.as_str(), "find_map" | "rposition") {
            return Ok(None);
        }
        if matches!(method.as_str(), "find" | "position") {
            return Ok(None);
        }
        let result = Runtime::temp(emitter_ref);
        let initial = match method.as_str() {
            "all" => "true",
            "sum" | "count" => "0",
            "any" => "false",
            _ => "nil",
        };
        if method == "for_each" {
            let body =
                |emitter: &mut Emitter, value: &str| -> Result<(), Error> {
                    let (text, _) = Runtime::invoke_arg(
                        emitter,
                        closure,
                        std::slice::from_ref(&value.to_owned()),
                    )?;
                    if !text.is_empty() {
                        Runtime::line(emitter, &text);
                    }
                    Ok(())
                };
            Runtime::emit_iter_rt(emitter_ref, &call.receiver, false, &body)?;
            return Ok(Some((String::new(), Ty::VOID)));
        }
        Runtime::line(emitter_ref, &format!("local {result} = {initial}"));
        let body = |emitter: &mut Emitter, value: &str| -> Result<(), Error> {
            let (text, _) = Runtime::invoke_arg(
                emitter,
                closure,
                std::slice::from_ref(&value.to_owned()),
            )?;
            match method.as_str() {
                "any" => {
                    Runtime::line(emitter, &format!("if {text} then"));
                    emitter.indent = emitter.indent.saturating_add(1);
                    Runtime::line(emitter, &format!("{result} = true"));
                    Runtime::line(emitter, "break");
                    emitter.indent = emitter.indent.saturating_sub(1);
                    Runtime::line(emitter, "end");
                }
                "all" => {
                    Runtime::line(emitter, &format!("if not ({text}) then"));
                    emitter.indent = emitter.indent.saturating_add(1);
                    Runtime::line(emitter, &format!("{result} = false"));
                    Runtime::line(emitter, "break");
                    emitter.indent = emitter.indent.saturating_sub(1);
                    Runtime::line(emitter, "end");
                }
                "sum" => {
                    Runtime::line(
                        emitter,
                        &format!("{result} = {result} + ({text})"),
                    );
                }
                _ => {
                    Runtime::line(emitter, &format!("{result} = {result} + 1"));
                }
            }
            Ok(())
        };
        Runtime::emit_iter_rt(emitter_ref, &call.receiver, false, &body)?;
        let ty = match method.as_str() {
            "any" | "all" => Ty::BOOL,
            "count" => Ty::INT,
            _ => Ty::FLOAT,
        };
        Ok(Some((result, ty)))
    }

    pub(crate) fn collect_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        method: &ExprMethodCall,
    ) -> Result<OptionalValue, Error> {
        let result = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {result} = {{}}"));
        let insert =
            |emitter: &mut Emitter, value: &str| -> Result<(), Error> {
                Runtime::line(
                    emitter,
                    &format!("{result}[#{result} + 1] = {value}"),
                );
                Ok(())
            };
        Runtime::emit_iter_rt(emitter_ref, &method.receiver, false, &insert)?;
        if turbofish_type(method.turbofish.as_ref()).base == Base::Str {
            return Ok(Some((format!("table.concat({result})"), Ty::STR)));
        }
        Ok(Some((result, Ty::LIST)))
    }
}

impl Runtime {
    /// Every character a predicate accepts, when it is a plain set.
    pub(crate) fn char_set_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<Option<String>, Error> {
        match strip_reference(expr) {
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Ok(Some(value.value())),
            Expr::Lit(ExprLit {
                lit: Lit::Char(value),
                ..
            }) => Ok(Some(value.value().to_string())),
            Expr::Lit(ExprLit {
                lit: Lit::Byte(value),
                ..
            }) => Ok(Some((value.value() as char).to_string())),
            Expr::Lit(ExprLit {
                lit: Lit::ByteStr(value),
                ..
            }) => Ok(Some(
                value.value().iter().map(|byte| *byte as char).collect(),
            )),
            Expr::Array(array) => {
                let mut chars = String::new();
                for item in &array.elems {
                    match constant(item) {
                        Some((text, _)) => chars.push_str(&unquote(&text)),
                        None => return Ok(None),
                    }
                }
                Ok(Some(chars))
            }
            Expr::Index(index) => {
                Runtime::char_set_rt(emitter_ref, &index.expr)
            }
            Expr::Closure(closure) => {
                Runtime::char_set_from_body_rt(emitter_ref, &closure.body)
            }
            Expr::Paren(paren) => {
                Runtime::char_set_rt(emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::char_set_rt(emitter_ref, &group.expr)
            }
            Expr::Path(path) => {
                let Expr::Path(item) = strip_reference(expr) else {
                    return Ok(None);
                };
                let Some(segments) = path_segments(&item.path) else {
                    return Ok(None);
                };
                if path_segments(&path.path).is_some()
                    && let Some(resolved) = emitter_ref
                        .program
                        .resolve(&emitter_ref.module, &segments)
                {
                    let body = resolved.function.block.clone();
                    return Runtime::char_set_from_body_rt(
                        emitter_ref,
                        &Expr::Block(syn::ExprBlock {
                            attrs: Vec::new(),
                            label: None,
                            block: *body,
                        }),
                    );
                }
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn char_set_from_body_rt<'emitter>(
        _emitter_ref: &mut Emitter<'emitter>,
        body: &Expr,
    ) -> Result<Option<String>, Error> {
        match body {
            Expr::Block(block) => match block.block.stmts.as_slice() {
                [Stmt::Expr(expr, _)] => {
                    Runtime::char_set_from_body_rt(_emitter_ref, expr)
                }
                _ => Ok(None),
            },
            Expr::Return(ret) => match &ret.expr {
                Some(expr) => {
                    Runtime::char_set_from_body_rt(_emitter_ref, expr)
                }
                None => Ok(None),
            },
            Expr::Paren(paren) => {
                Runtime::char_set_from_body_rt(_emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::char_set_from_body_rt(_emitter_ref, &group.expr)
            }
            Expr::Binary(binary) if matches!(binary.op, BinOp::Or(_)) => {
                let mut chars = String::new();
                for side in [&binary.left, &binary.right] {
                    match Runtime::char_set_from_body_rt(_emitter_ref, side)? {
                        Some(found) => chars.push_str(&found),
                        None => return Ok(None),
                    }
                }
                Ok(Some(chars))
            }
            Expr::Macro(mac) if macro_name(mac) == "matches" => {
                let parsed: MatchesArgs = syn::parse2(mac.mac.tokens.clone())?;
                let mut chars = String::new();
                if !pattern_chars(&parsed.pat, &mut chars)? {
                    return Ok(None);
                }
                Ok(Some(chars))
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "is_ascii_whitespace" | "is_whitespace"
                ) =>
            {
                Ok(Some(" \t\n\r\u{0b}\u{0c}".to_owned()))
            }
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "is_ascii_digit" | "is_digit"
                ) =>
            {
                Ok(Some("0123456789".to_owned()))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn named_trim_predicate_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        function: &ItemFn,
        module: &str,
        depth: usize,
    ) -> Option<String> {
        if depth > 16 || function.sig.inputs.len() != 1 {
            return None;
        }
        let param = predicate_fn_param(&function.sig.inputs[0])?;
        match &function.sig.output {
            syn::ReturnType::Type(_, ty) if type_text(ty) == "bool" => {}
            _ => return None,
        }
        let body = predicate_single_expr(&function.block)?;
        Runtime::predicate_expr_rt(
            emitter_ref,
            body,
            &param,
            module,
            depth,
            false,
        )
    }

    pub(crate) fn predicate_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        param: &str,
        module: &str,
        depth: usize,
        captures: bool,
    ) -> Option<String> {
        if depth > 16 {
            return None;
        }
        match predicate_strip(expr) {
            Expr::Block(block) => {
                let body = predicate_single_expr(&block.block)?;
                Runtime::predicate_expr_rt(
                    emitter_ref,
                    body,
                    param,
                    module,
                    depth,
                    captures,
                )
            }
            Expr::Return(ret) => Runtime::predicate_expr_rt(
                emitter_ref,
                ret.expr.as_deref()?,
                param,
                module,
                depth,
                captures,
            ),
            Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_)) => {
                let inner = Runtime::predicate_expr_rt(
                    emitter_ref,
                    &unary.expr,
                    param,
                    module,
                    depth,
                    captures,
                )?;
                Some(format!("(not ({inner}))"))
            }
            Expr::Binary(binary) => match binary.op {
                BinOp::And(_) | BinOp::Or(_) => {
                    let left = Runtime::predicate_expr_rt(
                        emitter_ref,
                        &binary.left,
                        param,
                        module,
                        depth,
                        captures,
                    )?;
                    let right = Runtime::predicate_expr_rt(
                        emitter_ref,
                        &binary.right,
                        param,
                        module,
                        depth,
                        captures,
                    )?;
                    let op = if matches!(binary.op, BinOp::And(_)) {
                        "and"
                    } else {
                        "or"
                    };
                    Some(format!("({left} {op} {right})"))
                }
                BinOp::Eq(_) | BinOp::Ne(_) => {
                    let literal = if predicate_is_param(&binary.left, param) {
                        Runtime::predicate_char_literal_rt(
                            emitter_ref,
                            &binary.right,
                            module,
                            param,
                            captures,
                        )
                    } else if predicate_is_param(&binary.right, param) {
                        Runtime::predicate_char_literal_rt(
                            emitter_ref,
                            &binary.left,
                            module,
                            param,
                            captures,
                        )
                    } else {
                        None
                    }?;
                    let op = if matches!(binary.op, BinOp::Eq(_)) {
                        "=="
                    } else {
                        "~="
                    };
                    Some(format!("(__code {op} {})", literal as u32))
                }
                _ => None,
            },
            Expr::MethodCall(call) => {
                let method = call.method.to_string();
                if predicate_is_param(&call.receiver, param)
                    && call.args.is_empty()
                {
                    return char_code_predicate(&method).map(str::to_owned);
                }
                if method == "contains"
                    && call.args.len() == 1
                    && predicate_is_param(&call.args[0], param)
                {
                    let chars = Runtime::predicate_const_value_rt(
                        emitter_ref,
                        &call.receiver,
                        module,
                        0,
                        param,
                        captures,
                    )?;
                    return Some(code_eq_predicate(&chars));
                }
                if method == "is_digit"
                    && predicate_is_param(&call.receiver, param)
                    && call.args.len() == 1
                    && matches!(
                        predicate_strip(&call.args[0]),
                        Expr::Lit(ExprLit {
                            lit: Lit::Int(value),
                            ..
                        }) if value.base10_digits() == "10"
                    )
                {
                    return char_code_predicate("is_ascii_digit")
                        .map(str::to_owned);
                }
                None
            }
            Expr::Call(call) => {
                if call.args.len() != 1
                    || !predicate_is_param(&call.args[0], param)
                {
                    return None;
                }
                let Expr::Path(func) = predicate_strip(&call.func) else {
                    return None;
                };
                let segments = path_segments(&func.path)?;
                if segments.len() >= 2 && segments[segments.len() - 2] == "char"
                {
                    return char_code_predicate(segments.last()?)
                        .map(str::to_owned);
                }
                let resolved =
                    emitter_ref.program.resolve(module, &segments)?;
                let function = resolved.function.clone();
                let resolved_module = resolved.module.clone();
                Runtime::named_trim_predicate_rt(
                    emitter_ref,
                    &function,
                    &resolved_module,
                    depth + 1,
                )
            }
            Expr::Macro(mac) if macro_name(mac) == "matches" => {
                let parsed: MatchesArgs =
                    syn::parse2(mac.mac.tokens.clone()).ok()?;
                if parsed.guard.is_some()
                    || !predicate_is_param(&parsed.expr, param)
                {
                    return None;
                }
                let mut found: Vec<char> = Vec::new();
                if !Runtime::predicate_pattern_chars_rt(
                    emitter_ref,
                    &parsed.pat,
                    module,
                    param,
                    captures,
                    &mut found,
                ) {
                    return None;
                }
                let chars: String = found.iter().collect();
                Some(code_eq_predicate(&chars))
            }
            _ => None,
        }
    }

    pub(crate) fn predicate_char_literal_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
        module: &str,
        param: &str,
        captures: bool,
    ) -> Option<char> {
        match predicate_strip(expr) {
            Expr::Lit(ExprLit {
                lit: Lit::Char(value),
                ..
            }) => Some(value.value()),
            Expr::Path(path) => {
                let segments = path_segments(&path.path)?;
                if segments.len() == 1
                    && (segments[0] == param
                        || (captures
                            && Runtime::lookup(emitter_ref, &segments[0])
                                .is_some()))
                {
                    return None;
                }
                let value =
                    emitter_ref.program.resolve_constant(module, &segments)?;
                match predicate_strip(value) {
                    Expr::Lit(ExprLit {
                        lit: Lit::Char(value),
                        ..
                    }) => Some(value.value()),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn predicate_const_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        module: &str,
        depth: usize,
        param: &str,
        captures: bool,
    ) -> Option<String> {
        if depth > 8 {
            return None;
        }
        match predicate_strip(expr) {
            Expr::Index(index) => match predicate_strip(&index.index) {
                Expr::Range(range)
                    if range.start.is_none() && range.end.is_none() =>
                {
                    Runtime::predicate_const_value_rt(
                        emitter_ref,
                        &index.expr,
                        module,
                        depth + 1,
                        param,
                        captures,
                    )
                }
                _ => None,
            },
            Expr::Path(path) => {
                let segments = path_segments(&path.path)?;
                if segments.len() == 1
                    && (segments[0] == param
                        || (captures
                            && Runtime::lookup(emitter_ref, &segments[0])
                                .is_some()))
                {
                    return None;
                }
                let value = emitter_ref
                    .program
                    .resolve_constant(module, &segments)?
                    .clone();
                Runtime::predicate_const_value_rt(
                    emitter_ref,
                    &value,
                    module,
                    depth + 1,
                    param,
                    captures,
                )
            }
            Expr::Array(array) => {
                let mut chars = String::new();
                for item in &array.elems {
                    chars.push(Runtime::predicate_char_literal_rt(
                        emitter_ref,
                        item,
                        module,
                        param,
                        captures,
                    )?);
                }
                Some(chars)
            }
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            Expr::Lit(ExprLit {
                lit: Lit::Char(value),
                ..
            }) => Some(value.value().to_string()),
            _ => None,
        }
    }

    pub(crate) fn predicate_pattern_chars_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        pattern: &Pat,
        module: &str,
        param: &str,
        captures: bool,
        out: &mut Vec<char>,
    ) -> bool {
        match pattern {
            Pat::Or(or) => {
                for case in &or.cases {
                    if !Runtime::predicate_pattern_chars_rt(
                        emitter_ref,
                        case,
                        module,
                        param,
                        captures,
                        out,
                    ) {
                        return false;
                    }
                }
                true
            }
            Pat::Paren(paren) => Runtime::predicate_pattern_chars_rt(
                emitter_ref,
                &paren.pat,
                module,
                param,
                captures,
                out,
            ),
            Pat::Lit(lit) => match &lit.lit {
                Lit::Char(value) => {
                    out.push(value.value());
                    true
                }
                Lit::Str(value) => {
                    out.extend(value.value().chars());
                    true
                }
                _ => false,
            },
            Pat::Path(path) => {
                let expr = Expr::Path(syn::ExprPath {
                    attrs: Vec::new(),
                    qself: None,
                    path: path.path.clone(),
                });
                match Runtime::predicate_char_literal_rt(
                    emitter_ref,
                    &expr,
                    module,
                    param,
                    captures,
                ) {
                    Some(character) => {
                        out.push(character);
                        true
                    }
                    None => false,
                }
            }
            _ => false,
        }
    }

    /// A path or format argument. Values of unknown type are coerced the same
    /// way `Host` does, so a config field can be passed where a string is
    /// expected.
    pub(crate) fn path_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
        call: &ExprMethodCall,
    ) -> Result<String, Error> {
        let value = arg(args, index, call)?;
        let (text, ty) = Runtime::expr(emitter_ref, value)?;
        if ty.is_string() {
            return Ok(text);
        }
        Ok(format!("tostring({text})"))
    }
}
