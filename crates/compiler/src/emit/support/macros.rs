use super::*;
impl Runtime {
    pub(crate) fn matches_macro_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
    ) -> Result<(String, Ty), Error> {
        let parsed: MatchesArgs = syn::parse2(mac.mac.tokens.clone())?;
        Runtime::record_pattern_events(emitter_ref, &parsed.expr, &parsed.pat);
        if let Some(method) =
            Runtime::typed_event_method(emitter_ref, &parsed.expr)
        {
            if parsed.guard.is_some() {
                return Err(Error::at(
                    mac.span(),
                    "guards are not supported in typed event matches",
                ));
            }
            let (expr, _) = Runtime::expr(emitter_ref, &parsed.expr)?;
            let bound = emitter_ref.bound_event.clone().unwrap_or_default();
            let mut conditions = Vec::new();
            for case in typed_patterns(&parsed.pat)? {
                if case.wild {
                    conditions.push("true".to_owned());
                } else if case.unknown {
                    if !events::known_labels(method).contains(&bound.as_str()) {
                        conditions.push("true".to_owned());
                    }
                } else {
                    if !case.bindings.is_empty() {
                        return Err(Error::at(
                            mac.span(),
                            "typed payload bindings are not supported in matches!",
                        ));
                    }
                    let label = case.label.unwrap_or_default();
                    conditions.push(format!("({expr} == {})", quote(&label)));
                }
            }
            if conditions.is_empty() {
                conditions.push("false".to_owned());
            }
            return Ok((format!("({})", conditions.join(" or ")), Ty::BOOL));
        }
        let (expr, ty) = Runtime::expr(emitter_ref, &parsed.expr)?;
        let Some(guard) = parsed.guard else {
            let (condition, _) =
                Runtime::pattern_match(emitter_ref, &expr, &parsed.pat, None)?;
            return Ok((format!("({condition})"), Ty::BOOL));
        };
        let value = Runtime::temp(emitter_ref);
        let result = Runtime::temp(emitter_ref);
        let saved_out = std::mem::take(&mut emitter_ref.out);
        let saved_indent = emitter_ref.indent;
        emitter_ref.indent = 0;
        Runtime::line(emitter_ref, &format!("local {value} = {expr}"));
        Runtime::line(emitter_ref, &format!("local {result} = false"));
        let (condition, bindings) =
            Runtime::pattern_match(emitter_ref, &value, &parsed.pat, None)?;
        Runtime::line(emitter_ref, &format!("if {condition} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::push_scope(emitter_ref);
        for (name, text) in bindings {
            let binding =
                Runtime::binding_ty(emitter_ref, &parsed.pat, &name, ty);
            let lua = Runtime::bind_name(emitter_ref, &name);
            Runtime::line(emitter_ref, &format!("local {lua} = {text}"));
            Runtime::push(emitter_ref, &name, binding);
            Runtime::clear_place_alias(emitter_ref, &name);
        }
        let guard = Runtime::expr(emitter_ref, &guard);
        Runtime::pop_scope(emitter_ref);
        let (guard, _) = guard?;
        Runtime::line(emitter_ref, &format!("{result} = ({guard})"));
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Runtime::line(emitter_ref, &format!("return {result}"));
        let body = std::mem::replace(&mut emitter_ref.out, saved_out);
        emitter_ref.indent = saved_indent;
        Ok((format!("(function()\n{body}end)()"), Ty::BOOL))
    }
}

/// One `{value:spec}` placeholder of a `format!` call.
fn format_specifier(
    value: String,
    ty: Ty,
    spec: &str,
    span: proc_macro2::Span,
) -> Result<String, Error> {
    let unsupported = || {
        Error::at(
            span,
            format!(
                "format specifier `{spec}` is not supported by the Luau compiler"
            ),
        )
    };
    if let Some(debug) = spec.strip_suffix('?') {
        if !debug.is_empty() {
            return Err(unsupported());
        }
        match ty.base {
            Base::Int | Base::Float | Base::Bool => {
                return Ok(format!("tostring({value})"));
            }
            Base::Value => {
                return Err(Error::at(
                    span,
                    "`{:?}` on a JSON value has no Luau equivalent: Rust prints `String(\"x\")` and `Number(1)`",
                ));
            }
            _ => return Err(unsupported()),
        }
    }
    let mut left = matches!(ty.base, Base::Str | Base::Text);
    let mut plus = false;
    let mut rest = spec;
    while let Some(first) = rest.chars().next() {
        match first {
            '<' => left = true,
            '>' => left = false,
            '+' => plus = true,
            _ => break,
        }
        rest = &rest[first.len_utf8()..];
    }
    if !rest
        .chars()
        .all(|character| character.is_ascii_digit() || character == '.')
    {
        return Err(unsupported());
    }
    if plus && !ty.is_numeric() {
        return Err(unsupported());
    }
    if ty.base == Base::Text
        && rest
            .chars()
            .any(|character| character.is_ascii_digit() || character == '.')
    {
        return Err(Error::at(
            span,
            "width and precision on Utf8Text are not supported: Rust counts characters and Luau counts bytes",
        ));
    }
    let mut format = String::from("%");
    if plus {
        format.push('+');
    }
    if left {
        format.push('-');
    }
    format.push_str(rest);
    let conversion = match ty.base {
        Base::Str | Base::Text | Base::Path => 's',
        Base::Bytes => return Err(unsupported()),
        Base::Int => 'd',
        Base::Float => {
            if rest.contains('.') {
                'f'
            } else {
                'd'
            }
        }
        Base::Bool | Base::Value | Base::List | Base::Table | Base::Node => 's',
        Base::Props
        | Base::Info
        | Base::Ops
        | Base::Context
        | Base::Void
        | Base::Handle => {
            return Err(unsupported());
        }
    };
    format.push(conversion);
    let value = match ty.base {
        Base::Str | Base::Text | Base::Path | Base::Int | Base::Float => value,
        _ => format!("tostring({value})"),
    };
    Ok(format!("string.format({}, {value})", quote(&format)))
}

fn format_piece(value: String, ty: Ty) -> String {
    if ty.is_string() || ty.is_numeric() {
        value
    } else if ty.base == Base::Value {
        format!("(json.encode({value}))")
    } else {
        format!("tostring({value})")
    }
}

pub(crate) fn macro_name(mac: &ExprMacro) -> String {
    mac.mac
        .path
        .segments
        .last()
        .map_or_else(String::new, |segment| segment.ident.to_string())
}

pub(crate) fn parse_vec(mac: &ExprMacro) -> Result<Vec<Expr>, Error> {
    let list = syn::parse::Parser::parse2(
        Punctuated::<Expr, Token![,]>::parse_terminated,
        mac.mac.tokens.clone(),
    )?;
    Ok(list.into_iter().collect())
}

pub(crate) struct MatchesArgs {
    pub(crate) expr: Expr,
    pub(crate) pat: Pat,
    pub(crate) guard: Option<Expr>,
}

impl Parse for MatchesArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let expr: Expr = input.parse()?;
        let _: Token![,] = input.parse()?;
        let pat: Pat = Pat::parse_multi(input)?;
        let guard = if input.peek(Token![if]) {
            let _: Token![if] = input.parse()?;
            Some(input.parse()?)
        } else {
            None
        };
        Ok(Self { expr, pat, guard })
    }
}

pub(crate) struct FormatArgs {
    pub(crate) literal: String,
    /// Span of the format string itself, which every diagnostic about a
    /// specifier points at.
    pub(crate) span: proc_macro2::Span,
    pub(crate) arguments: Vec<(Option<String>, Expr)>,
}

impl Parse for FormatArgs {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        let literal: syn::LitStr = input.parse()?;
        let span = literal.span();
        let mut arguments = Vec::new();
        while !input.is_empty() {
            let _: Token![,] = input.parse()?;
            if input.is_empty() {
                break;
            }
            let mut name = None;
            if input.peek(syn::Ident) && input.peek2(Token![=]) {
                let ident: syn::Ident = input.parse()?;
                let _: Token![=] = input.parse()?;
                name = Some(ident.to_string());
            }
            let expr: Expr = input.parse()?;
            arguments.push((name, expr));
        }
        Ok(Self {
            literal: literal.value(),
            span,
            arguments,
        })
    }
}

pub(crate) enum JsonNode {
    Object(Vec<(String, JsonNode)>),
    Array(Vec<JsonNode>),
    Expr(Box<Expr>),
}

impl Parse for JsonNode {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::token::Brace) {
            let content;
            syn::braced!(content in input);
            let mut entries = Vec::new();
            while !content.is_empty() {
                let key = if content.peek(syn::LitStr) {
                    content.parse::<syn::LitStr>()?.value()
                } else {
                    content.parse::<syn::Ident>()?.to_string()
                };
                let _: Token![:] = content.parse()?;
                let value: JsonNode = content.parse()?;
                entries.push((key, value));
                if content.peek(Token![,]) {
                    let _: Token![,] = content.parse()?;
                }
            }
            return Ok(Self::Object(entries));
        }
        if input.peek(syn::token::Bracket) {
            let content;
            syn::bracketed!(content in input);
            let mut values = Vec::new();
            while !content.is_empty() {
                values.push(content.parse()?);
                if content.peek(Token![,]) {
                    let _: Token![,] = content.parse()?;
                }
            }
            return Ok(Self::Array(values));
        }
        Ok(Self::Expr(Box::new(input.parse()?)))
    }
}

impl JsonNode {
    pub(crate) fn span(&self) -> proc_macro2::Span {
        match self {
            Self::Object(entries) => entries
                .first()
                .map_or_else(proc_macro2::Span::call_site, |(_, value)| {
                    value.span()
                }),
            Self::Array(values) => values
                .first()
                .map_or_else(proc_macro2::Span::call_site, |value| {
                    value.span()
                }),
            Self::Expr(expr) => expr.span(),
        }
    }
}

/// The global name in a `json!` object's `onAction` field, when literal.
pub(crate) fn json_action_name(expr: &Expr) -> Option<String> {
    let Expr::Macro(mac) = strip_reference(expr) else {
        return None;
    };
    if macro_name(mac) != "json" {
        return None;
    }
    let node: JsonNode = syn::parse2(mac.mac.tokens.clone()).ok()?;
    let JsonNode::Object(entries) = node else {
        return None;
    };
    entries.into_iter().find_map(|(key, value)| {
        if key != "onAction" {
            return None;
        }
        let JsonNode::Expr(expr) = value else {
            return None;
        };
        literal_string(&expr)
    })
}

impl Runtime {
    pub(crate) fn macro_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
    ) -> Result<(String, Ty), Error> {
        match macro_name(mac).as_str() {
            "format" => Runtime::format_rt(emitter_ref, mac),
            "write" => Runtime::write_macro(emitter_ref, mac, false),
            "writeln" => Runtime::write_macro(emitter_ref, mac, true),
            "matches" => Runtime::matches_macro_rt(emitter_ref, mac),
            "json" => Runtime::json_rt(emitter_ref, mac),
            "vec" => {
                let items = parse_vec(mac)?;
                if items.iter().any(is_op_expr) {
                    return Err(Error::at(
                        mac.span(),
                        "vec! of ops is only supported as Ok(vec![...]) or a let binding",
                    ));
                }
                Runtime::list(emitter_ref, &items)
            }
            other => Err(Error::at(
                mac.span(),
                format!(
                    "macro `{other}!` is not supported by the Luau compiler"
                ),
            )),
        }
    }

    pub(crate) fn format_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
    ) -> Result<(String, Ty), Error> {
        let parsed: FormatArgs = syn::parse2(mac.mac.tokens.clone())?;
        let text = Runtime::format_text(emitter_ref, mac, &parsed)?;
        Ok((text, Ty::STR))
    }

    /// The `format!` body, shared with `write!` and `writeln!`.
    pub(crate) fn format_text_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
        parsed: &FormatArgs,
    ) -> Result<String, Error> {
        let mut pieces = Vec::new();
        let mut text = String::new();
        let mut chars = parsed.literal.chars().peekable();
        let mut positional =
            parsed.arguments.iter().filter(|(name, _)| name.is_none());
        while let Some(character) = chars.next() {
            match character {
                '{' => {
                    if chars.peek() == Some(&'{') {
                        chars.next();
                        text.push('{');
                        continue;
                    }
                    let mut placeholder = String::new();
                    for inner in chars.by_ref() {
                        if inner == '}' {
                            break;
                        }
                        placeholder.push(inner);
                    }
                    if !text.is_empty() {
                        pieces.push(quote(&text));
                        text.clear();
                    }
                    let (placeholder, spec) = match placeholder.split_once(':')
                    {
                        Some((name, spec)) => {
                            (name.to_owned(), Some(spec.to_owned()))
                        }
                        None => (placeholder, None),
                    };
                    let (value, ty) = if placeholder.is_empty() {
                        let (_, expr) = positional.next().ok_or_else(|| {
                            Error::at(
                                mac.span(),
                                "format! has more placeholders than arguments",
                            )
                        })?;
                        if let Some(display) = str_method_pointer(expr) {
                            return Err(Error::at(
                                expr.span(),
                                format!(
                                    "`{display}` is formatted here, and its function pointer identity has no Luau equivalent"
                                ),
                            ));
                        }
                        Runtime::expr(emitter_ref, expr)?
                    } else if let Some((_, expr)) = parsed
                        .arguments
                        .iter()
                        .find(|(key, _)| key.as_deref() == Some(&placeholder))
                    {
                        if let Some(display) = str_method_pointer(expr) {
                            return Err(Error::at(
                                expr.span(),
                                format!(
                                    "`{display}` is formatted here, and its function pointer identity has no Luau equivalent"
                                ),
                            ));
                        }
                        Runtime::expr(emitter_ref, expr)?
                    } else if let Some(ty) =
                        Runtime::lookup(emitter_ref, &placeholder)
                    {
                        (Runtime::local_name(emitter_ref, &placeholder), ty)
                    } else if let Some((text, ty)) =
                        Runtime::constant(emitter_ref, &placeholder)
                    {
                        (text, ty)
                    } else if let Some(value) = emitter_ref
                        .program
                        .imported_constant(&emitter_ref.module, &placeholder)
                        && let Some((text, ty)) = constant(value)
                    {
                        (text, ty)
                    } else {
                        return Err(Error::at(
                            mac.span(),
                            format!(
                                "format! placeholder `{placeholder}` has no matching argument"
                            ),
                        ));
                    };
                    match spec {
                        Some(spec) => pieces.push(format_specifier(
                            value,
                            ty,
                            &spec,
                            parsed.span,
                        )?),
                        None => pieces.push(format_piece(value, ty)),
                    }
                }
                '}' => {
                    if chars.peek() == Some(&'}') {
                        chars.next();
                    }
                    text.push('}');
                }
                other => text.push(other),
            }
        }
        if !text.is_empty() {
            pieces.push(quote(&text));
        }
        if pieces.is_empty() {
            pieces.push("\"\"".to_owned());
        }
        Ok(pieces.join(" .. "))
    }

    pub(crate) fn json_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
    ) -> Result<(String, Ty), Error> {
        let node: JsonNode = syn::parse2(mac.mac.tokens.clone())?;
        Runtime::json_node(emitter_ref, &node)
    }

    pub(crate) fn json_node_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        node: &JsonNode,
    ) -> Result<(String, Ty), Error> {
        match node {
            JsonNode::Object(entries) => {
                let mut slots: Vec<(String, String, bool)> = Vec::new();
                for (key, value) in entries {
                    let (text, ty) = Runtime::json_node(emitter_ref, value)?;
                    if ty.null {
                        if Runtime::strict(emitter_ref) && text == "nil" {
                            continue;
                        }
                        if !Runtime::strict(emitter_ref) {
                            return Err(Error::at(
                                value.span(),
                                "json null inside an object is not supported; omit the key instead",
                            ));
                        }
                    }
                    if Runtime::strict(emitter_ref)
                        && text == "nil"
                        && ty.absent
                    {
                        continue;
                    }
                    if text == "nil" {
                        return Err(Error::at(
                            value.span(),
                            "json null inside an object is not supported; omit the key instead",
                        ));
                    }
                    slots.push((
                        key.clone(),
                        text,
                        Runtime::strict(emitter_ref)
                            && (ty.optional || ty.absent || ty.null),
                    ));
                }
                if !slots.iter().any(|(_, _, optional)| *optional) {
                    let parts = slots
                        .iter()
                        .map(|(key, text, _)| {
                            format!("{} = {text}", lua_key(key))
                        })
                        .collect::<Vec<_>>();
                    return Ok((
                        format!("{{ {} }}", parts.join(", ")),
                        Ty::VALUE,
                    ));
                }
                let saved_out = std::mem::take(&mut emitter_ref.out);
                let saved_indent = emitter_ref.indent;
                emitter_ref.indent = 0;
                let object = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {object} = {{}}"));
                for (key, text, optional) in slots {
                    if optional {
                        let value = Runtime::temp(emitter_ref);
                        Runtime::line(
                            emitter_ref,
                            &format!("local {value} = {text}"),
                        );
                        Runtime::line(
                            emitter_ref,
                            &format!(
                                "if {value} ~= nil then {object}[{}] = {value} end",
                                quote(&key)
                            ),
                        );
                    } else {
                        Runtime::line(
                            emitter_ref,
                            &format!("{object}[{}] = {text}", quote(&key)),
                        );
                    }
                }
                Runtime::line(emitter_ref, &format!("return {object}"));
                let body = std::mem::replace(&mut emitter_ref.out, saved_out);
                emitter_ref.indent = saved_indent;
                Ok((format!("(function()\n{body}end)()"), Ty::VALUE))
            }
            JsonNode::Array(values) => {
                let mut parts = Vec::new();
                for value in values {
                    let (text, ty) = Runtime::json_node(emitter_ref, value)?;
                    if ty.null {
                        return Err(Error::at(
                            value.span(),
                            "json null inside an array is not supported",
                        ));
                    }
                    let proven = matches!(value, JsonNode::Expr(expr) if Runtime::proven_present(emitter_ref, expr));
                    if Runtime::strict(emitter_ref)
                        && !proven
                        && (text == "nil" || ty.optional || ty.absent)
                    {
                        return Err(Error::at(
                            value.span(),
                            "a missing value cannot be stored in a json array; unwrap the value or use an object key",
                        ));
                    }
                    if text == "nil" {
                        return Err(Error::at(
                            value.span(),
                            "json null inside an array is not supported",
                        ));
                    }
                    parts.push(text);
                }
                if parts.is_empty() {
                    return Ok((empty_array(), Ty::VALUE));
                }
                Ok((format!("{{ {} }}", parts.join(", ")), Ty::VALUE))
            }
            JsonNode::Expr(expr) => {
                if let Expr::Path(path) = &**expr
                    && path.path.is_ident("null")
                {
                    return Ok(("nil".to_owned(), Ty::NULL));
                }
                let (text, ty) = Runtime::expr(emitter_ref, expr)?;
                if Runtime::strict(emitter_ref)
                    && (ty.base == Base::Bytes
                        || ty.bytes
                        || Runtime::carries_bytes(emitter_ref, expr))
                {
                    return Err(Error::at(
                        expr.span(),
                        "Bytes cannot be placed in json!; convert to Utf8Text first",
                    ));
                }
                if ty.is_numeric() {
                    return Ok((text, ty));
                }
                let ty = if Runtime::strict(emitter_ref) {
                    Ty {
                        base: Base::Value,
                        ..ty
                    }
                } else {
                    Ty::VALUE
                };
                Ok((text, ty))
            }
        }
    }
}
