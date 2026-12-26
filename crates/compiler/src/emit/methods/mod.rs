//! Method-call lowering, split by receiver class.
//!
//! `mod.rs` classifies a call and holds the dispatch shared by every class:
//! context methods, statics, crate methods, `Option`/`Result` combinators,
//! iterators and the `entry` chain. `value.rs` covers the `serde_json` value
//! model, `string.rs` string methods, `number.rs` numeric methods,
//! `collection.rs` `Vec`/`HashMap` and `Option`/`Result` values, and `fs.rs`
//! and `path.rs` are the `std::fs` and `std::path` receivers.

use super::*;

fn handle_method(
    call: &ExprMethodCall,
    method: &str,
    args: &[&Expr],
    receiver: &str,
    strict: bool,
) -> Result<(String, Ty), Error> {
    if !strict {
        return Err(Error::at(
            call.method.span(),
            format!("handle method `{method}` needs strict mode"),
        ));
    }
    if !args.is_empty() {
        return Err(Error::at(
            call.span(),
            format!("handle method `{method}` takes no arguments"),
        ));
    }
    match method {
        "stop" | "cancel" => Ok((format!("{receiver}.stop()"), Ty::VOID)),
        "started" => Ok((format!("{receiver}.started()"), Ty::BOOL)),
        "clone" => Ok((receiver.to_owned(), Ty::HANDLE)),
        _ => Err(Error::at(
            call.method.span(),
            format!("handle method `{method}` is not supported"),
        )),
    }
}

pub(crate) mod collection;
pub(crate) mod fs;
pub(crate) mod number;
pub(crate) mod path;
pub(crate) mod string;
pub(crate) mod value;

fn host_path(path: &str) -> Result<&'static str, Error> {
    let value = match path {
        "now_ms" => "noctalia.nowMs()",
        "dark" => "noctalia.isDarkMode()",
        "outputs" => "noctalia.outputs()",
        "focused_output_name" => "noctalia.focusedOutputName()",
        "pluginDir" => "noctalia.pluginDir()",
        "pluginDataDir" => "noctalia.pluginDataDir()",
        "clipboard" => "noctalia.clipboardText()",
        "calendar" => "noctalia.calendarEvents()",
        "media" => "noctalia.mediaPlayer()",
        "stats" => "noctalia.systemStats()",
        "nightlight.state" => "noctalia.nightlight.state",
        "compositor.name" => "noctalia.compositor.name",
        "bar.vertical" => "barWidget.isVertical()",
        "bar.output_name" => "barWidget.outputName()",
        _ => {
            return Err(Error::plain(format!(
                "host path `{path}` is not supported by the Luau compiler"
            )));
        }
    };
    Ok(value)
}

/// `i64` bounds as Luau literals. `u64::MAX` rounds to 2^64, which keeps the
/// comparison below exact because no integer above `i64::MAX` is representable
/// as a Luau integer anyway.
pub(crate) const I64_RANGE: (&str, &str) =
    ("-9223372036854775808", "9223372036854775807");
pub(crate) const U64_RANGE: (&str, &str) = ("0", "18446744073709551615");
pub(crate) const I128_RANGE: (&str, &str) =
    ("-1.7014118346046923e38", "1.7014118346046923e38");

/// `Value::as_str` and friends only answer for the matching JSON type. A
/// receiver already known to hold that type needs no check.
fn string_check(receiver: &str, ty: Ty) -> String {
    if ty.base == Base::Str {
        receiver.to_owned()
    } else {
        format!("(type({receiver}) == \"string\" and {receiver} or nil)")
    }
}

fn boolean_check(receiver: &str, ty: Ty) -> String {
    if ty.base == Base::Bool {
        receiver.to_owned()
    } else {
        // `false or nil` is nil, so a false payload needs the branch form.
        format!(
            "(function(__value) if type(__value) == \"boolean\" then return __value end end)({receiver})"
        )
    }
}

fn number_check(receiver: &str, ty: Ty) -> String {
    if ty.is_numeric() {
        receiver.to_owned()
    } else {
        format!("(type({receiver}) == \"number\" and {receiver} or nil)")
    }
}

/// `serde_json` stores integers and floats apart, and Luau keeps the same
/// distinction in its integer subtype. A value that is integral and inside the
/// bounds is an integer whatever its storage.
fn integer_test(receiver: &str, ty: Ty, range: (&str, &str)) -> String {
    let (low, high) = range;
    match ty.base {
        Base::Int => "(true)".to_owned(),
        // `serde_json` keeps integers and floats apart, and a value that a
        // float expression produced is a float however it prints.
        Base::Float => "(false)".to_owned(),
        _ => format!(
            "(type({receiver}) == \"number\" and {receiver} % 1 == 0 and {receiver} >= {low} and {receiver} <= {high})"
        ),
    }
}

fn integer_check(receiver: &str, ty: Ty, range: (&str, &str)) -> String {
    match ty.base {
        Base::Int => receiver.to_owned(),
        Base::Float => "nil".to_owned(),
        _ => format!(
            "({} and {receiver} or nil)",
            integer_test(receiver, ty, range)
        ),
    }
}

pub(super) fn reject_null(
    text: &str,
    ty: Ty,
    span: proc_macro2::Span,
    construct: &str,
    strict: bool,
    proven: bool,
) -> Result<(), Error> {
    if proven && !ty.null && text != "nil" {
        return Ok(());
    }
    if text != "nil" && !ty.null && !(strict && (ty.absent || ty.optional)) {
        return Ok(());
    }
    let reason = if ty.null || text == "nil" {
        format!(
            "json null cannot be stored by {construct}: a Luau table has no null, so the key or slot would disappear; omit the key or guard the value with is_null()"
        )
    } else {
        format!(
            "a missing value cannot be stored by {construct}: a Luau table has no null, so the slot would disappear; unwrap the value or use an object key"
        )
    };
    Err(Error::at(span, reason))
}

/// `Value::as_object` as a Luau expression. A list is never an object and a
/// `Map` always is, so only an unknown receiver needs the runtime shape test.
fn object_test(receiver: &str, ty: Ty, uses_array_shape: &mut bool) -> String {
    match ty.base {
        Base::List => "nil".to_owned(),
        Base::Table => receiver.to_owned(),
        _ => {
            *uses_array_shape = true;
            format!(
                "(type({receiver}) == \"table\" and not is_array({receiver}) and {receiver} or nil)"
            )
        }
    }
}

/// The assignable expression behind lock and deref wrappers, so `take()` can
/// clear the storage the receiver reads from.
fn guard_target(expr: &Expr) -> &Expr {
    let expr = strip_reference(expr);
    let Expr::MethodCall(call) = expr else {
        return expr;
    };
    if !matches!(
        call.method.to_string().as_str(),
        "lock"
            | "read"
            | "write"
            | "borrow"
            | "borrow_mut"
            | "deref"
            | "as_mut"
            | "as_ref"
            | "unwrap"
            | "expect"
            | "unwrap_or_else"
    ) {
        return expr;
    }
    guard_target(&call.receiver)
}

/// `flatten` opens an inner loop, so a `break` in the callback would only
/// leave that inner loop.
fn has_flatten_adaptor(expr: &Expr) -> bool {
    let Expr::MethodCall(call) = strip_reference(expr) else {
        return false;
    };
    matches!(call.method.to_string().as_str(), "flatten" | "flat_map")
        || has_flatten_adaptor(&call.receiver)
}

fn predicate_strip(mut expr: &Expr) -> &Expr {
    loop {
        match expr {
            Expr::Reference(reference) => expr = &reference.expr,
            Expr::Paren(paren) => expr = &paren.expr,
            Expr::Group(group) => expr = &group.expr,
            Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
                expr = &unary.expr
            }
            _ => return expr,
        }
    }
}

fn predicate_is_param(expr: &Expr, param: &str) -> bool {
    let Expr::Path(path) = predicate_strip(expr) else {
        return false;
    };
    path.qself.is_none()
        && path_segments(&path.path)
            .is_some_and(|segments| segments.len() == 1 && segments[0] == param)
}

fn predicate_pat_ident(pat: &Pat) -> Option<String> {
    match pat {
        Pat::Type(typed) => predicate_pat_ident(&typed.pat),
        Pat::Ident(pattern) => Some(pattern.ident.to_string()),
        _ => None,
    }
}

fn predicate_fn_param(arg: &syn::FnArg) -> Option<String> {
    let syn::FnArg::Typed(typed) = arg else {
        return None;
    };
    predicate_pat_ident(&typed.pat)
}

fn predicate_single_expr(block: &syn::Block) -> Option<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(expr, _)] => Some(expr),
        _ => None,
    }
}

/// The codepoint test for a `char` method, over `__code`.
fn char_code_predicate(method: &str) -> Option<&'static str> {
    Some(match method {
        "is_whitespace" => string::WS_CODE_PREDICATE,
        "is_ascii_whitespace" => {
            "(__code == 32 or (__code >= 9 and __code <= 13))"
        }
        "is_ascii_digit" => "(__code >= 48 and __code <= 57)",
        "is_ascii_alphabetic" => {
            "((__code >= 65 and __code <= 90) or (__code >= 97 and __code <= 122))"
        }
        "is_ascii_alphanumeric" => {
            "((__code >= 65 and __code <= 90) or (__code >= 97 and __code <= 122) or (__code >= 48 and __code <= 57))"
        }
        "is_ascii_uppercase" => "(__code >= 65 and __code <= 90)",
        "is_ascii_lowercase" => "(__code >= 97 and __code <= 122)",
        "is_ascii_hexdigit" => {
            "((__code >= 48 and __code <= 57) or (__code >= 65 and __code <= 70) or (__code >= 97 and __code <= 102))"
        }
        "is_ascii_control" => "(__code < 32 or __code == 127)",
        "is_control" => "(__code < 32 or (__code >= 127 and __code <= 159))",
        "is_ascii_punctuation" => {
            "((__code >= 33 and __code <= 47) or (__code >= 58 and __code <= 64) or (__code >= 91 and __code <= 96) or (__code >= 123 and __code <= 126))"
        }
        "is_ascii_graphic" => "(__code >= 33 and __code <= 126)",
        "is_ascii" => "(__code <= 127)",
        _ => return None,
    })
}

fn code_eq_predicate(chars: &str) -> String {
    let mut seen: Vec<char> = Vec::new();
    for character in chars.chars() {
        if !seen.contains(&character) {
            seen.push(character);
        }
    }
    if seen.is_empty() {
        return "false".to_owned();
    }
    let parts: Vec<String> = seen
        .iter()
        .map(|character| format!("__code == {}", *character as u32))
        .collect();
    format!("({})", parts.join(" or "))
}

/// Every character an or-pattern of literals matches.
fn pattern_chars(pattern: &Pat, out: &mut String) -> Result<bool, Error> {
    match pattern {
        Pat::Or(or) => {
            for case in &or.cases {
                if !pattern_chars(case, out)? {
                    return Ok(false);
                }
            }
            Ok(true)
        }
        Pat::Paren(paren) => pattern_chars(&paren.pat, out),
        Pat::Lit(lit) => match constant(&Expr::Lit(lit.clone())) {
            Some((text, _)) => {
                out.push_str(&unquote(&text));
                Ok(true)
            }
            None => Ok(false),
        },
        Pat::Path(path) => match path.path.segments.last() {
            Some(segment) => match constant(&Expr::Path(syn::ExprPath {
                attrs: Vec::new(),
                qself: None,
                path: syn::Path {
                    leading_colon: None,
                    segments: std::iter::once(segment.clone()).collect(),
                },
            })) {
                Some((text, _)) => {
                    out.push_str(&unquote(&text));
                    Ok(true)
                }
                None => Ok(false),
            },
            None => Ok(false),
        },
        _ => Ok(false),
    }
}

impl Runtime {
    pub(crate) fn invoke_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arg: &Expr,
        values: &[String],
    ) -> Result<(String, Ty), Error> {
        if let Expr::Closure(closure) = arg {
            return Runtime::closure_value(emitter_ref, closure, values);
        }
        if let Some((text, ty)) =
            Runtime::function_reference(emitter_ref, arg, values)?
        {
            return Ok((text, ty));
        }
        let (text, ty) = Runtime::expr(emitter_ref, arg)?;
        Ok((format!("({text})({})", values.join(", ")), ty))
    }

    pub(crate) fn adaptor_has_callback_rt(expr: &Expr) -> bool {
        let Expr::MethodCall(call) = strip_reference(expr) else {
            return false;
        };
        match call.method.to_string().as_str() {
            "map" | "filter" | "filter_map" | "flat_map" | "take_while"
            | "skip_while" => true,
            "zip" | "chain" => {
                Runtime::adaptor_has_callback(&call.receiver)
                    || call
                        .args
                        .first()
                        .is_some_and(Runtime::adaptor_has_callback)
            }
            "enumerate" | "rev" | "take" | "skip" | "flatten" | "copied"
            | "cloned" => Runtime::adaptor_has_callback(&call.receiver),
            _ => false,
        }
    }

    pub(crate) fn class_of_receiver_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let Expr::Path(path) = strip_reference(expr) else {
            return None;
        };
        let name = path.path.get_ident()?.to_string();
        emitter_ref.classes.get(&name).cloned()
    }

    pub(crate) fn method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<(String, Ty), Error> {
        if let Some(value) = Runtime::props_method(emitter_ref, call)? {
            return Ok(value);
        }
        if call.method == "collect"
            && let Some(value) = Runtime::collect_method_rt(emitter_ref, call)?
        {
            return Ok(value);
        }
        if let Some(value) = Runtime::aggregate_method_rt(emitter_ref, call)? {
            return Ok(value);
        }
        if let Some(value) = Runtime::adaptor_value_rt(emitter_ref, call)? {
            return Ok(value);
        }
        let method = call.method.to_string();
        let args = call.args.iter().collect::<Vec<_>>();
        if method == "open"
            && let Some(value) =
                Runtime::open_append_rt(emitter_ref, call, &args)?
        {
            return Ok(value);
        }
        if let Some(value) =
            Runtime::entry_method_rt(emitter_ref, call, &method, &args)?
        {
            return Ok(value);
        }
        if method == "contains"
            && let Expr::Range(range) = strip_reference(&call.receiver)
        {
            return Runtime::range_contains_rt(emitter_ref, call, &args, range);
        }
        let handle_receiver = if let Expr::Path(path) =
            strip_reference(&call.receiver)
        {
            path.path.get_ident().and_then(|name| {
                let name = name.to_string();
                let by_class =
                    Runtime::class_of_receiver(emitter_ref, &call.receiver)
                        .is_some_and(|class| handles::is_class(&class));
                let by_type = Runtime::lookup(emitter_ref, &name)
                    .is_some_and(|ty| !ty.optional && ty.base == Base::Handle);
                (by_class || by_type)
                    .then(|| Runtime::local_name(emitter_ref, &name))
            })
        } else {
            None
        };
        if matches!(method.as_str(), "stop" | "cancel" | "started" | "clone")
            && let Some(receiver) = handle_receiver
        {
            let value = handle_method(
                call,
                &method,
                &args,
                &receiver,
                Runtime::strict(emitter_ref),
            )?;
            if value.1.base != Base::Handle {
                emitter_ref.pending_class = None;
            }
            return Ok(value);
        }
        if Runtime::is_ctx_expr(emitter_ref, &call.receiver) {
            return Runtime::context_method_rt(
                emitter_ref,
                call,
                &method,
                &args,
            );
        }
        if is_config_expr(&call.receiver) && method == "get" {
            let (key, _) = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
            if Runtime::strict(emitter_ref)
                && Runtime::is_declared_config_key(
                    emitter_ref,
                    arg(&args, 0, call)?,
                )
            {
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
        if let Some((lua, kind)) =
            Runtime::static_receiver_rt(emitter_ref, &call.receiver)?
        {
            return Runtime::static_method_rt(
                emitter_ref,
                &lua,
                kind,
                call,
                &args,
            );
        }
        if let Some(value) = Runtime::derived_state_method(emitter_ref, call)? {
            return Ok(value);
        }
        let named_class =
            Runtime::class_of_receiver(emitter_ref, &call.receiver);
        let class = named_class.clone().or_else(|| {
            Runtime::strict(emitter_ref)
                .then(|| {
                    Runtime::chained_json_class_rt(emitter_ref, &call.receiver)
                })
                .flatten()
        });
        if let Some(value) = Runtime::slice_unwrap_or_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
        )? {
            return Ok(value);
        }
        if let Some(value) = Runtime::plain_slice_get_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
        )? {
            return Ok(value);
        }
        let (mut receiver, ty) = Runtime::expr(emitter_ref, &call.receiver)?;
        if named_class.is_none() && class.is_some() {
            let slot = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {slot} = {receiver}"));
            receiver = slot;
        }
        let budget_receiver = named_class.as_deref() == Some("ClockBudget")
            || matches!(
                strip_reference(&call.receiver),
                Expr::Call(inner)
                    if path_last_name(&inner.func).is_some_and(|name| {
                        name == "ClockBudget::new" || name.ends_with("::ClockBudget::new")
                    })
            );
        if Runtime::strict(emitter_ref)
            && budget_receiver
            && emitter_ref
                .program
                .struct_def(&emitter_ref.module, "ClockBudget")
                .is_none()
            && args.is_empty()
            && matches!(method.as_str(), "expired" | "remaining")
        {
            emitter_ref.pending_class = None;
            return Ok(if method == "expired" {
                (format!("(os.clock() >= ({receiver}))"), Ty::BOOL)
            } else {
                (
                    format!("(math.max(({receiver}) - os.clock(), 0.0))"),
                    Ty::FLOAT,
                )
            });
        }
        if let Some(class) = class {
            if Runtime::strict(emitter_ref)
                && Runtime::json_model_class_rt(emitter_ref, &class)
                && class == "Object"
                && let Some(value) = Runtime::json_object_method_rt(
                    emitter_ref,
                    call,
                    &method,
                    &args,
                    &receiver,
                )?
            {
                emitter_ref.pending_class = Some(class.clone());
                return Ok(value);
            }
            if Runtime::strict(emitter_ref)
                && Runtime::json_model_class_rt(emitter_ref, &class)
                && class == "Array"
                && let Some(value) = Runtime::json_array_method_rt(
                    emitter_ref,
                    call,
                    &method,
                    &args,
                    &receiver,
                )?
            {
                emitter_ref.pending_class = Some(class.clone());
                return Ok(value);
            }
            if let Some(value) =
                Runtime::method_call_rt(emitter_ref, call, &receiver, &class)?
            {
                return Ok(value);
            }
            if class == fs::APPEND_HANDLE
                && let Some(value) = Runtime::append_method_rt(
                    emitter_ref,
                    call,
                    &method,
                    &args,
                    &receiver,
                )?
            {
                return Ok(value);
            }
        }
        let receiver = if receiver.starts_with('{') {
            format!("({receiver})")
        } else {
            receiver
        };
        if matches!(method.as_str(), "stop" | "cancel" | "started" | "clone")
            && !ty.optional
            && ty.base == Base::Handle
        {
            let value = handle_method(
                call,
                &method,
                &args,
                &receiver,
                Runtime::strict(emitter_ref),
            )?;
            if value.1.base != Base::Handle {
                emitter_ref.pending_class = None;
            }
            return Ok(value);
        }
        if let Some(value) = Runtime::combinator_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok(value);
        }
        if ty.base == Base::Path
            && let Some((text, ty)) = Runtime::path_method_rt(
                emitter_ref,
                call,
                &method,
                &args,
                &receiver,
                ty,
            )?
        {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::fs_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::value_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::number_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::string_method(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::collection_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        if let Some((text, ty)) = Runtime::path_method_rt(
            emitter_ref,
            call,
            &method,
            &args,
            &receiver,
            ty,
        )? {
            return Ok((text, ty));
        }
        Err(Error::at(
            call.method.span(),
            format!("method `{method}` is not supported by the Luau compiler"),
        ))
    }

    pub(crate) fn coerced_string_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        value: String,
        allow_bool: bool,
    ) -> String {
        let name = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {name} = {value}"));
        if allow_bool {
            format!(
                "((type({name}) == \"string\" and {name}) or ((type({name}) == \"number\" or type({name}) == \"boolean\") and tostring({name})) or nil)"
            )
        } else {
            format!(
                "((type({name}) == \"string\" and {name}) or (type({name}) == \"number\" and tostring({name})) or nil)"
            )
        }
    }

    /// A trim predicate as a Luau boolean expression over `__code`, when the
    /// predicate shape is proven: a closure or named `char -> bool` function
    /// built only from char tests on its parameter, equality against char
    /// literals, `contains` on a proven constant char set, and boolean
    /// combinations of those. Captures and statement bodies stay rejected.
    pub(crate) fn trim_predicate_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let module = emitter_ref.module.clone();
        match predicate_strip(expr) {
            Expr::Closure(closure) => {
                if closure.inputs.len() != 1 {
                    return None;
                }
                let param = predicate_pat_ident(&closure.inputs[0])?;
                Runtime::predicate_expr_rt(
                    emitter_ref,
                    &closure.body,
                    &param,
                    &module,
                    0,
                    true,
                )
            }
            Expr::Path(path) => {
                let segments = path_segments(&path.path)?;
                if segments.len() >= 2 && segments[segments.len() - 2] == "char"
                {
                    return char_code_predicate(segments.last()?)
                        .map(str::to_owned);
                }
                let resolved =
                    emitter_ref.program.resolve(&module, &segments)?;
                let function = resolved.function.clone();
                let resolved_module = resolved.module.clone();
                Runtime::named_trim_predicate_rt(
                    emitter_ref,
                    &function,
                    &resolved_module,
                    0,
                )
            }
            _ => None,
        }
    }

    pub(crate) fn std_constructor_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        let Some(name) = path_last_name(&call.func) else {
            return Ok(None);
        };
        let parts = name.split("::").collect::<Vec<_>>();
        let variant = if parts.last().is_some_and(|part| *part == "new") {
            parts
                .get(parts.len().saturating_sub(2))
                .copied()
                .unwrap_or("new")
        } else {
            parts.last().copied().unwrap_or("")
        };
        match variant {
            "Object"
                if Runtime::strict(emitter_ref)
                    && Runtime::json_model_class_rt(emitter_ref, "Object")
                    && name.ends_with("::new")
                    && args.is_empty() =>
            {
                emitter_ref.pending_class = Some("Object".to_owned());
                Ok(Some(("{}".to_owned(), Ty::VALUE)))
            }
            "Array"
                if Runtime::strict(emitter_ref)
                    && Runtime::json_model_class_rt(emitter_ref, "Array")
                    && name.ends_with("::new")
                    && args.is_empty() =>
            {
                emitter_ref.pending_class = Some("Array".to_owned());
                Ok(Some((empty_array(), Ty::LIST)))
            }
            "HashMap" | "BTreeMap" | "Map" => {
                Ok(Some(("{}".to_owned(), Ty::TABLE)))
            }
            "HashSet" | "BTreeSet" => Ok(Some(("{}".to_owned(), Ty::LIST))),
            "Bool" | "String" | "Number"
                if name.starts_with("String::")
                    || name.starts_with("bool::") =>
            {
                let inner = arg(args, 0, call)?;
                Runtime::expr(emitter_ref, inner).map(Some)
            }
            "Mutex" | "RwLock" | "Cell" | "RefCell" => {
                let inner = arg(args, 0, call)?;
                let (text, ty) = Runtime::expr(emitter_ref, inner)?;
                if variant == "Mutex" || variant == "RwLock" {
                    if let Some(class) = emitter_ref.pending_class.take() {
                        emitter_ref.classes.insert(text.clone(), class);
                    }
                    return Ok(Some((text, Ty::result(Base::Value))));
                }
                Ok(Some((text, ty)))
            }
            "OnceLock" | "LazyLock" => Ok(Some(("nil".to_owned(), Ty::VALUE))),
            "node" if name.contains("ui::") => {
                let kind_expr = arg(args, 0, call)?;
                let kind = Runtime::expr(emitter_ref, kind_expr)?.0;
                let props =
                    Runtime::props_arg(emitter_ref, arg(args, 1, call)?)?;
                let props = if Runtime::strict(emitter_ref) {
                    Runtime::hold_props(emitter_ref, props)
                } else {
                    props
                };
                let children =
                    Runtime::expr(emitter_ref, arg(args, 2, call)?)?.0;
                let node = Runtime::dynamic_ui_node(
                    emitter_ref,
                    kind_expr,
                    kind,
                    props,
                    children,
                    call.span(),
                )?;
                Ok(Some(node))
            }
            "Some" => Runtime::expr(emitter_ref, arg(args, 0, call)?).map(Some),
            "Ok" => Runtime::expr(emitter_ref, arg(args, 0, call)?).map(Some),
            _ => Ok(None),
        }
    }

    pub(crate) fn associated_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        let Expr::Path(path) = &*call.func else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        if segments.len() < 2 {
            return Ok(None);
        }
        if let Some(value) =
            Runtime::derived_state_call(emitter_ref, call, args)?
        {
            return Ok(Some(value));
        }
        let method = segments.last().map_or("", String::as_str);
        let class = segments[segments.len() - 2].as_str();
        let Some((module, function)) = emitter_ref.program.resolve_method(
            &emitter_ref.module,
            class,
            method,
        ) else {
            return Ok(None);
        };
        let function = function.clone();
        let helper = Helper {
            module,
            name: format!("{class}::{method}"),
            function,
            class: Some(class.to_owned()),
        };
        let mut bindings = Vec::new();
        let params = typed_args(&helper.function);
        if params.len() != args.len() {
            return Err(Error::at(
                call.span(),
                format!(
                    "`{class}::{method}` takes {} arguments but {} were passed",
                    params.len(),
                    args.len()
                ),
            ));
        }
        for ((pattern, ty), argument) in params.iter().zip(args.iter()) {
            bindings.push(Runtime::binding(
                emitter_ref,
                pattern,
                ty,
                argument,
            )?);
        }
        emitter_ref.self_class = Some(class.to_owned());
        let result = Runtime::inline_resolved(
            emitter_ref,
            helper,
            Inline::Value,
            call.span(),
            bindings,
        );
        emitter_ref.self_class = None;
        result
    }
}

mod impls;
