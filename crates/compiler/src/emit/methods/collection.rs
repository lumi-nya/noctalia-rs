use super::*;

/// Methods that would mutate a byte string in place, which a Luau string cannot do.
pub(crate) const BYTE_MUTATORS: &[&str] = &[
    "clear",
    "extend",
    "extend_from_slice",
    "insert",
    "pop",
    "push",
    "push_back",
    "remove",
    "retain",
    "reverse",
    "sort",
    "sort_by",
    "sort_by_key",
    "sort_unstable_by",
    "truncate",
];

#[derive(Clone, Copy)]
pub(crate) enum SliceMiss {
    Empty,
    Nil,
}

#[derive(Clone, Copy)]
pub(crate) enum SliceKind {
    Text,
    List,
    Value,
}

/// Whether `expr` is an empty slice or text literal used as a `get(range)`
/// default: `&[]`, `[]`, `""`, or `b""`, each optionally behind references.
fn empty_slice_default(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Array(array) => array.elems.is_empty(),
        Expr::Lit(literal) => match &literal.lit {
            syn::Lit::Str(value) => value.value().is_empty(),
            syn::Lit::ByteStr(value) => value.value().is_empty(),
            _ => false,
        },
        _ => false,
    }
}

impl Runtime {
    pub(crate) fn json_object_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
    ) -> Result<OptionalValue, Error> {
        match method {
            "insert" => {
                let key_expr = arg(args, 0, call)?;
                let (key, _) = Runtime::expr(emitter_ref, key_expr)?;
                let key = if key.starts_with('"') && key.ends_with('"') {
                    key
                } else {
                    let slot = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {slot} = {key}"),
                    );
                    slot
                };
                let value_expr = arg(args, 1, call)?;
                let (value, ty) = Runtime::expr(emitter_ref, value_expr)?;
                if ty.null {
                    return Err(Error::at(
                        value_expr.span(),
                        "json null cannot be stored by Object::insert; use None to omit the key",
                    ));
                }
                if value == "nil" && !ty.absent {
                    return Err(Error::at(
                        value_expr.span(),
                        "a missing value cannot be stored by Object::insert",
                    ));
                }
                if value != "nil" && (ty.optional || ty.absent) {
                    let slot = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {slot} = {value}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {slot} ~= nil then {receiver}[{key}] = {slot} end"
                        ),
                    );
                } else if value != "nil" {
                    Runtime::line(
                        emitter_ref,
                        &format!("{receiver}[{key}] = {value}"),
                    );
                }
                Ok(Some((receiver.to_owned(), Ty::VALUE)))
            }
            "get" => {
                let (key, _) = Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                Ok(Some((format!("{receiver}[{key}]"), Ty::OPT_VALUE)))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn json_array_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
    ) -> Result<OptionalValue, Error> {
        match method {
            "push" => {
                let value = arg(args, 0, call)?;
                let (text, ty) = Runtime::expr(emitter_ref, value)?;
                reject_null(
                    &text,
                    ty,
                    value.span(),
                    "Array::push",
                    true,
                    Runtime::proven_present(emitter_ref, value),
                )?;
                Runtime::line(
                    emitter_ref,
                    &format!("table.insert({receiver}, {text})"),
                );
                Ok(Some((receiver.to_owned(), Ty::LIST)))
            }
            "get" => {
                let (index, _) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                Ok(Some((
                    format!(
                        "(function(__v, __i) if type(__v) == \"string\" then if __i < 0 or __i >= #__v then return nil end return string.byte(__v, __i + 1) end return __v[__i + 1] end)({receiver}, {index})"
                    ),
                    Ty::OPT_VALUE,
                )))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn range_contains_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        args: &[&Expr],
        range: &syn::ExprRange,
    ) -> Result<(String, Ty), Error> {
        let start = match &range.start {
            Some(expr) => Runtime::expr(emitter_ref, expr)?.0,
            None => "(-math.huge)".to_owned(),
        };
        let end = match &range.end {
            Some(expr) => Runtime::expr(emitter_ref, expr)?.0,
            None => "math.huge".to_owned(),
        };
        let value = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
        let upper = match range.limits {
            syn::RangeLimits::HalfOpen(_) => "<",
            syn::RangeLimits::Closed(_) => "<=",
        };
        Ok((
            format!(
                "(function() local __start, __end = {start}, {end}; local __v = {value}; return (__v >= __start and __v {upper} __end) end)()"
            ),
            Ty::BOOL,
        ))
    }

    /// `recv.get(range)` and `recv.get(range).unwrap_or(<empty slice>)`
    /// with Rust slice semantics: a miss (out of bounds, inverted range, or
    /// a non-char-boundary on text) yields nil or the empty slice in the
    /// receiver representation, a hit yields the subslice. Only string,
    /// text, byte, list, and value receivers whose runtime shape decides
    /// string versus table semantics are proven here.
    /// Char boundaries are checked only for text receivers. The value kind
    /// is gated to bindings proven byte slices at declaration, because
    /// `&[u8]` parameters type as value while text holders share that type.
    pub(crate) fn slice_get_range_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        get_call: &ExprMethodCall,
        range: &syn::ExprRange,
        miss: SliceMiss,
    ) -> Result<OptionalValue, Error> {
        // Probe the receiver type on a clone so bail paths emit nothing on
        // this emitter and the generic path cannot run the receiver twice.
        let recv_ty = {
            let mut probe = emitter_ref.clone();
            Runtime::expr(&mut probe, &get_call.receiver)?.1
        };
        let boundary = matches!(recv_ty.base, Base::Str | Base::Text);
        let kind = match recv_ty.base {
            Base::Str | Base::Text | Base::Bytes => SliceKind::Text,
            Base::List => SliceKind::List,
            Base::Value => SliceKind::Value,
            _ => return Ok(None),
        };
        if matches!(kind, SliceKind::Value) {
            // A value receiver qualifies only as a plain binding proven to
            // hold a byte slice at its declaration. `&[u8]` parameters type
            // as value. Text holders such as `Box<str>` parameters share
            // that type but lack the byte-slice mark, and computed places
            // (calls, fields) have no binding mark at all. Bail out so the
            // generic path rejects the range instead of guessing.
            let proven = matches!(
                strip_reference(&get_call.receiver),
                Expr::Path(path)
                    if path.path.get_ident().is_some_and(|ident| {
                        Runtime::byte_slice_binding(emitter_ref, &ident.to_string())
                    })
            );
            if !proven {
                return Ok(None);
            }
        }
        let (receiver, _) = Runtime::expr(emitter_ref, &get_call.receiver)?;
        let bound =
            |emitter: &mut Emitter, expr: &Expr| -> Result<String, Error> {
                let (text, ty) = Runtime::expr(emitter, strip_reference(expr))?;
                if !matches!(ty.base, Base::Int | Base::Value) {
                    return Err(Error::at(
                        expr.span(),
                        "`get(range)` bounds must be integers",
                    ));
                }
                Ok(text)
            };
        let start = match &range.start {
            Some(expr) => bound(emitter_ref, expr)?,
            None => "0".to_owned(),
        };
        let inclusive = matches!(range.limits, syn::RangeLimits::Closed(_));
        let end = match &range.end {
            Some(expr) => bound(emitter_ref, expr)?,
            None => "nil".to_owned(),
        };
        let hi_init = if inclusive {
            "local __hi = __end; if __hi == nil then __hi = __len elseif __hi == 18446744073709551615 then __hi = __len else __hi = __hi + 1 end;"
        } else {
            "local __hi = __end; if __hi == nil then __hi = __len end;"
        };
        let length_miss = "__start < 0 or __hi < 0 or __start > __len or __hi > __len or __start > __hi";
        let text_miss = if matches!(miss, SliceMiss::Nil) {
            "nil"
        } else {
            "\"\""
        };
        let list_miss = if matches!(miss, SliceMiss::Nil) {
            "nil"
        } else {
            "{}"
        };
        let boundary_check = if boundary {
            format!(
                "local __bnd = function(__p) return __p == 0 or __p == __len or string.byte(__recv, __p + 1) < 128 or string.byte(__recv, __p + 1) >= 192 end; if not __bnd(__start) or not __bnd(__hi) then return {text_miss} end; "
            )
        } else {
            String::new()
        };
        let body = match kind {
            SliceKind::Text => format!(
                "if {length_miss} then return {text_miss} end; {boundary_check}return string.sub(__recv, __start + 1, __hi)"
            ),
            SliceKind::List => format!(
                "if {length_miss} then return {list_miss} end; local __out = {{}}; for __i = __start + 1, __hi do __out[#__out + 1] = __recv[__i] end; return __out"
            ),
            SliceKind::Value => format!(
                "if type(__recv) == \"string\" then if {length_miss} then return {text_miss} end; return string.sub(__recv, __start + 1, __hi) end; if {length_miss} then return {list_miss} end; local __out = {{}}; for __i = __start + 1, __hi do __out[#__out + 1] = __recv[__i] end; return __out"
            ),
        };
        let text = format!(
            "(function(__recv, __start, __end) local __len = #__recv; {hi_init} {body} end)({receiver}, {start}, {end})"
        );
        let mut ty = recv_ty;
        ty.optional = matches!(miss, SliceMiss::Nil);
        ty.result = false;
        if matches!(kind, SliceKind::Value) {
            // Proven byte-slice bindings hold bytes, so consumers such as
            // `memchr` and `byte_string` see a byte string type.
            ty = Ty {
                bytes: true,
                ..Ty::BYTES
            };
            ty.optional = matches!(miss, SliceMiss::Nil);
        }
        Ok(Some((text, ty)))
    }

    /// The whole `get(range).unwrap_or(<empty>)` shape, or `None` when the
    /// call is some other `unwrap_or` and must take the generic path.
    pub(crate) fn slice_unwrap_or_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        if method != "unwrap_or" || args.len() != 1 {
            return Ok(None);
        }
        if !empty_slice_default(args[0]) {
            return Ok(None);
        }
        let Expr::MethodCall(get_call) = strip_reference(&call.receiver) else {
            return Ok(None);
        };
        if get_call.method != "get" || get_call.args.len() != 1 {
            return Ok(None);
        }
        let Expr::Range(range) = strip_reference(&get_call.args[0]) else {
            return Ok(None);
        };
        if Runtime::class_of_receiver(emitter_ref, &get_call.receiver).is_some()
        {
            return Ok(None);
        }
        Runtime::slice_get_range_rt(
            emitter_ref,
            get_call,
            range,
            SliceMiss::Empty,
        )
    }

    /// Plain `recv.get(range)` as an Option: a miss is nil, so let-else,
    /// if-let, and other Option bindings take their None path, and a hit
    /// keeps the subslice (including an empty slice at the end). Class
    /// receivers and unproven value receivers bail to the generic path,
    /// which rejects the range instead of guessing.
    pub(crate) fn plain_slice_get_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        if method != "get" || args.len() != 1 {
            return Ok(None);
        }
        let Expr::Range(range) = strip_reference(args[0]) else {
            return Ok(None);
        };
        if Runtime::class_of_receiver(emitter_ref, &call.receiver).is_some() {
            return Ok(None);
        }
        Runtime::slice_get_range_rt(emitter_ref, call, range, SliceMiss::Nil)
    }

    pub(crate) fn collection_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
        ty: Ty,
    ) -> Result<OptionalValue, Error> {
        if Runtime::strict(emitter_ref)
            && ty.base == Base::Bytes
            && BYTE_MUTATORS.contains(&method)
        {
            return Err(Error::at(
                call.method.span(),
                format!(
                    "`{method}` would mutate a byte string, which Luau cannot do; build a new byte vector instead"
                ),
            ));
        }
        let value: Result<(String, Ty), Error> = match method {
            "to_string" => Ok((format!("tostring({receiver})"), Ty::STR)),
            "clone" | "cloned" | "to_owned" | "into_owned"
                if matches!(
                    ty.base,
                    Base::Value | Base::Table | Base::List
                ) =>
            {
                emitter_ref.uses_deep_clone = true;
                Ok((format!("deep_clone({receiver})"), ty))
            }
            "into_vec" if Runtime::strict(emitter_ref) => {
                Ok((receiver.to_owned(), ty))
            }
            "into_owned" | "to_owned" | "clone" | "as_ref" | "as_deref"
            | "cloned" | "into_inner" | "into" | "as_mut" | "as_slice"
            | "as_bytes" | "into_bytes" | "copied" | "peekable"
            | "iter_mut" => Ok((receiver.to_owned(), ty)),
            "first" => Ok((
                format!(
                    "(function() local __v = {receiver}; if type(__v) == \"string\" then return string.byte(__v, 1) end; return __v[1] end)()"
                ),
                Ty::OPT_VALUE,
            )),
            "last" => Ok((
                format!(
                    "(function() local __v = {receiver}; if type(__v) == \"string\" then return string.byte(__v, #__v) end; return __v[#__v] end)()"
                ),
                Ty::OPT_VALUE,
            )),
            "pop" => Ok((format!("table.remove({receiver})"), Ty::OPT_VALUE)),
            "push_back" => {
                let item = arg(args, 0, call)?;
                let (text, value_ty) = Runtime::expr(emitter_ref, item)?;
                reject_null(
                    &text,
                    value_ty,
                    item.span(),
                    "push_back",
                    Runtime::strict(emitter_ref),
                    Runtime::proven_present(emitter_ref, item),
                )?;
                Ok((format!("table.insert({receiver}, {text})"), Ty::VOID))
            }
            "push" if args.len() == 1 && ty.base != Base::Ops => {
                let item = arg(args, 0, call)?;
                let (text, value_ty) = Runtime::expr(emitter_ref, item)?;
                reject_null(
                    &text,
                    value_ty,
                    item.span(),
                    "push",
                    Runtime::strict(emitter_ref),
                    Runtime::proven_present(emitter_ref, item),
                )?;
                Ok((format!("table.insert({receiver}, {text})"), Ty::VOID))
            }
            "flatten" if ty.optional || ty.base == Base::List => {
                if ty.optional {
                    Ok((format!("({receiver} or {{}})"), Ty::LIST))
                } else {
                    Ok((
                        format!(
                            "(function() local __out = {{}}; local __lists = {receiver}; for __i = 1, #__lists do local __inner = __lists[__i]; if type(__inner) == \"table\" then for __j = 1, #__inner do __out[#__out + 1] = __inner[__j] end end end; __out.__next = 1; return __out end)()"
                        ),
                        Ty::LIST,
                    ))
                }
            }
            "skip" if ty.base == Base::List && !ty.optional => {
                let count = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __out = {{}}; local __n = math.max(0, {count}); for __i = __n + 1, #{receiver} do __out[#__out + 1] = {receiver}[__i] end; __out.__next = 1; return __out end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "take" if ty.base == Base::List && !ty.optional => {
                let count = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __out = {{}}; local __n = math.min(math.max(0, {count}), #{receiver}); for __i = 1, __n do __out[#__out + 1] = {receiver}[__i] end; __out.__next = 1; return __out end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "extend_from_slice" => {
                let (value, _) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let item = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for _, {item} in ipairs({value}) do table.insert({receiver}, {item}) end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "truncate" if ty.base == Base::List && !ty.optional => {
                let length = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for __i = #{receiver}, ({length}) + 1, -1 do table.remove({receiver}, __i) end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "retain" => {
                let closure = arg(args, 0, call)?;
                let arity = match closure {
                    Expr::Closure(closure) => closure.inputs.len(),
                    _ => 1,
                };
                if ty.base == Base::Table
                    || (ty.base == Base::Value && arity == 2)
                {
                    if arity != 2 {
                        return Err(Error::at(
                            call.method.span(),
                            "retain() on a map needs a closure with key and value",
                        ));
                    }
                    let key = Runtime::temp(emitter_ref);
                    let value = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("for {key}, {value} in pairs({receiver}) do"),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    let (text, _) = Runtime::invoke_arg(
                        emitter_ref,
                        closure,
                        &[key.clone(), value.clone()],
                    )?;
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if not ({text}) then {receiver}[{key}] = nil end"
                        ),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                    Runtime::line(emitter_ref, "end");
                } else if matches!(
                    ty.base,
                    Base::List | Base::Ops | Base::Value
                ) {
                    if arity != 1 {
                        return Err(Error::at(
                            call.method.span(),
                            "retain() on a list needs a closure with one argument",
                        ));
                    }
                    let index = Runtime::temp(emitter_ref);
                    let rejected = Runtime::temp(emitter_ref);
                    let position = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {rejected} = {{}}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!("for {index} = 1, #{receiver} do"),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    let item = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {item} = {receiver}[{index}]"),
                    );
                    let (text, _) = Runtime::invoke_arg(
                        emitter_ref,
                        closure,
                        std::slice::from_ref(&item),
                    )?;
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if not ({text}) then {rejected}[#{rejected} + 1] = {index} end"
                        ),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                    Runtime::line(emitter_ref, "end");
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "for {position} = #{rejected}, 1, -1 do table.remove({receiver}, {rejected}[{position}]) end"
                        ),
                    );
                } else {
                    return Err(Error::at(
                        call.method.span(),
                        "retain() needs a list or map receiver",
                    ));
                }
                Ok((String::new(), Ty::VOID))
            }
            "sort"
                if matches!(ty.base, Base::List | Base::Ops | Base::Value)
                    && args.is_empty() =>
            {
                let location = call.method.span().start();
                let indices = Runtime::temp(emitter_ref);
                let left = Runtime::temp(emitter_ref);
                let right = Runtime::temp(emitter_ref);
                let sorted = Runtime::temp(emitter_ref);
                let position = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {indices} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{receiver} do {indices}[{position}] = {position} end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("table.sort({indices}, function({left}, {right})"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local __ka, __kb = {receiver}[{left}], {receiver}[{right}]; if type(__ka) ~= \"string\" and type(__ka) ~= \"number\" then error(\"{module}:{line}:{column}: unsupported sort key\") end; if __ka < __kb then return true end",
                        module = emitter_ref.module,
                        line = location.line,
                        column = location.column + 1
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    "if __kb < __ka then return false end",
                );
                Runtime::line(emitter_ref, &format!("return {left} < {right}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end)");
                Runtime::line(emitter_ref, &format!("local {sorted} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{indices} do {sorted}[{position}] = {receiver}[{indices}[{position}]] end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{sorted} do {receiver}[{position}] = {sorted}[{position}] end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "sort_by"
                if matches!(ty.base, Base::List | Base::Ops | Base::Value) =>
            {
                let closure = arg(args, 0, call)?;
                let indices = Runtime::temp(emitter_ref);
                let left = Runtime::temp(emitter_ref);
                let right = Runtime::temp(emitter_ref);
                let sorted = Runtime::temp(emitter_ref);
                let position = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {indices} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{receiver} do {indices}[{position}] = {position} end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("table.sort({indices}, function({left}, {right})"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(emitter_ref, "do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (order, _) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    &[
                        format!("{receiver}[{left}]"),
                        format!("{receiver}[{right}]"),
                    ],
                )?;
                Runtime::line(
                    emitter_ref,
                    &format!("if ({order}) == \"Less\" then return true end"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if ({order}) == \"Greater\" then return false end"
                    ),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Runtime::line(emitter_ref, &format!("return {left} < {right}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end)");
                Runtime::line(emitter_ref, &format!("local {sorted} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{indices} do {sorted}[{position}] = {receiver}[{indices}[{position}]] end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{sorted} do {receiver}[{position}] = {sorted}[{position}] end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "sort_by_key"
                if matches!(ty.base, Base::List | Base::Ops | Base::Value) =>
            {
                let location = call.method.span().start();
                let closure = arg(args, 0, call)?;
                let indices = Runtime::temp(emitter_ref);
                let keys = Runtime::temp(emitter_ref);
                let left = Runtime::temp(emitter_ref);
                let right = Runtime::temp(emitter_ref);
                let sorted = Runtime::temp(emitter_ref);
                let position = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {indices}, {keys} = {{}}, {{}}"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("for {position} = 1, #{receiver} do"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(emitter_ref, "do");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (key, _) = Runtime::invoke_arg(
                    emitter_ref,
                    closure,
                    std::slice::from_ref(&format!("{receiver}[{position}]")),
                )?;
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if type({key}) ~= \"string\" and type({key}) ~= \"number\" then error(\"{}:{}:{}: unsupported sort key\") end; {keys}[{position}] = {key}",
                        emitter_ref.module,
                        location.line,
                        location.column + 1,
                    ),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{receiver} do {indices}[{position}] = {position} end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("table.sort({indices}, function({left}, {right})"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if ({keys}[{left}]) < ({keys}[{right}]) then return true end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if ({keys}[{right}]) < ({keys}[{left}]) then return false end"
                    ),
                );
                Runtime::line(emitter_ref, &format!("return {left} < {right}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end)");
                Runtime::line(emitter_ref, &format!("local {sorted} = {{}}"));
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{indices} do {sorted}[{position}] = {receiver}[{indices}[{position}]] end"
                    ),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for {position} = 1, #{sorted} do {receiver}[{position}] = {sorted}[{position}] end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "sort_unstable_by" | "sort_unstable_by_key" => {
                return Err(Error::at(
                    call.method.span(),
                    format!(
                        "`{method}` has no Luau equivalent: it reorders equal elements"
                    ),
                ));
            }
            "then" if matches!(args.first(), Some(Expr::Closure(_))) => {
                let closure = arg(args, 0, call)?;
                let flag = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {flag} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result}"));
                Runtime::line(emitter_ref, &format!("if {flag} then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, value_ty) =
                    Runtime::invoke_arg(emitter_ref, closure, &[])?;
                Runtime::line(emitter_ref, &format!("{result} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok((result, Ty::opt(value_ty.base)))
            }
            "then_with" => {
                let closure = arg(args, 0, call)?;
                let order = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {order} = {receiver}"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("if {order} == \"Equal\" then"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                let (text, _) = Runtime::invoke_arg(emitter_ref, closure, &[])?;
                Runtime::line(emitter_ref, &format!("{order} = {text}"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok((order, Ty::VALUE))
            }
            "reverse" if ty.base == Base::Value => {
                let order = Runtime::temp(emitter_ref);
                let mapping = "(function(__o) if __o == \"Less\" then return \"Greater\" elseif __o == \"Greater\" then return \"Less\" end return __o end)";
                Runtime::line(
                    emitter_ref,
                    &format!("local {order} = {mapping}({receiver})"),
                );
                Ok((order, Ty::VALUE))
            }
            "then_some" => {
                let value = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let stored = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {stored} = {value}"),
                );
                Ok((
                    format!(
                        "(function() if {receiver} then return {stored} end end)()"
                    ),
                    Ty::OPT_VALUE,
                ))
            }
            "is_none_or" => {
                let closure = arg(args, 0, call)?;
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Runtime::line(emitter_ref, &format!("local {result} = true"));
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
                Ok((result, Ty::BOOL))
            }
            "or" if ty.optional => {
                let other = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                Ok((
                    format!(
                        "(function() if {value} ~= nil then return {value} end return {other} end)()"
                    ),
                    ty,
                ))
            }
            "is_some" => Ok((format!("({receiver} ~= nil)"), Ty::BOOL)),
            "is_none" => Ok((format!("({receiver} == nil)"), Ty::BOOL)),
            "is_ok" => Ok((format!("({receiver} ~= nil)"), Ty::BOOL)),
            "is_err" => Ok((format!("({receiver} == nil)"), Ty::BOOL)),
            "join" if args.len() == 1 => {
                let part = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if ty.base == Base::List {
                    return Ok(Some((
                        format!("table.concat({receiver}, {part})"),
                        Ty::STR,
                    )));
                }
                if ty.base != Base::Str {
                    emitter_ref.uses_join = true;
                    return Ok(Some((
                        format!("join({receiver}, {part})"),
                        Ty::STR,
                    )));
                }
                Ok((super::path::path_join(receiver, &part), Ty::PATH))
            }
            "values" if matches!(ty.base, Base::Value | Base::Table) => {
                let values = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {values} = (function() local __keys = {{}} for __key in pairs({receiver}) do __keys[#__keys + 1] = __key end table.sort(__keys, function(a, b) return tostring(a) < tostring(b) end) local __out = {{}} for __index, __key in ipairs(__keys) do __out[__index] = {receiver}[__key] end __out.__next = 1; return __out end)()"
                    ),
                );
                Ok((values, Ty::LIST))
            }
            "iter" | "into_iter"
                if matches!(ty.base, Base::List | Base::Value) =>
            {
                Ok((
                    format!(
                        "(function() local __src = {receiver}; if type(__src) ~= \"table\" or #__src == 0 then return __src end; local __out = {{}}; for __i = 1, #__src do __out[__i] = __src[__i] end; __out.__next = 1; return __out end)()"
                    ),
                    ty,
                ))
            }
            "iter" | "into_iter" if ty.base == Base::Table => Ok((
                format!(
                    "(function() local __src = {receiver}; local __keys = {{}}; for __key in pairs(__src) do __keys[#__keys + 1] = __key end; table.sort(__keys, function(a, b) return tostring(a) < tostring(b) end); local __out = {{}}; for __i = 1, #__keys do __out[__i] = {{ __keys[__i], __src[__keys[__i]] }} end; __out.__next = 1; return __out end)()"
                ),
                Ty::LIST,
            )),
            "iter" | "into_iter" if ty.base == Base::Bytes => {
                Ok((super::string::byte_table(receiver), Ty::LIST))
            }
            "iter" | "into_iter" | "values" => Ok((receiver.to_owned(), ty)),
            "next" => {
                let staged = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {staged} = {receiver}"),
                );
                let receiver = staged.clone();
                let value = Runtime::temp(emitter_ref);
                let meta = Runtime::temp(emitter_ref);
                let mark = Runtime::temp(emitter_ref);
                let index = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {meta} = getmetatable({receiver})"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {mark} = type({meta}) == \"table\" and {meta}.{CURSOR_MARKER} or nil"
                    ),
                );
                Runtime::line(emitter_ref, &format!("local {index}"));
                Runtime::line(emitter_ref, &format!("if {mark} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(emitter_ref, &format!("{index} = {mark} + 1"));
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!("{index} = {receiver}.__next or 1"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}[{index}]"),
                );
                Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if type({meta}) == \"table\" and {meta}.{CURSOR_MARKER} ~= nil then"
                    ),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!("{meta}.{CURSOR_MARKER} = {index}"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "else");
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {receiver}.__next ~= nil then {receiver}.__next = {index} + 1 end"
                    ),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                let element = ty.element.unwrap_or(Base::Value);
                Ok((value, Ty::opt(element)))
            }
            "as_os_str" | "to_str" | "to_vec" => {
                Ok((receiver.to_owned(), Ty::VALUE))
            }
            "clear" => {
                Runtime::line(emitter_ref, &format!("table.clear({receiver})"));
                Ok((String::new(), Ty::VOID))
            }
            "insert" if args.len() == 1 => {
                let value = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("{receiver}[{value}] = true"),
                );
                Ok((String::new(), Ty::VOID))
            }
            "insert" if args.len() == 2 => {
                let key = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let item = arg(args, 1, call)?;
                let (value, value_ty) = Runtime::expr(emitter_ref, item)?;
                reject_null(
                    &value,
                    value_ty,
                    item.span(),
                    "insert",
                    Runtime::strict(emitter_ref),
                    Runtime::proven_present(emitter_ref, item),
                )?;
                if ty.base != Base::Table {
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "table.insert({receiver}, ({key}) + 1, {value})"
                        ),
                    );
                    return Ok(Some((String::new(), Ty::VOID)));
                }
                if emitter_ref.in_statement {
                    Runtime::line(
                        emitter_ref,
                        &format!("{receiver}[{key}] = {value}"),
                    );
                    return Ok(Some((String::new(), Ty::VOID)));
                }
                let previous = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {previous} = {receiver}[{key}]"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!("{receiver}[{key}] = {value}"),
                );
                Ok((previous, Ty::OPT_VALUE))
            }
            "remove" if args.len() == 1 => {
                let (key, key_ty) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let removed = Runtime::temp(emitter_ref);
                if ty.base == Base::Table {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {removed} = {receiver}[{key}]"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!("{receiver}[{key}] = nil"),
                    );
                    return Ok(Some((removed, Ty::OPT_VALUE)));
                }
                if ty.base == Base::List && key_ty.base == Base::Int {
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "local {removed} = table.remove({receiver}, ({key}) + 1)"
                        ),
                    );
                    return Ok(Some((removed, Ty::VALUE)));
                }
                if key_ty.base != Base::Int {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {removed} = {receiver}[{key}]"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!("{receiver}[{key}] = nil"),
                    );
                    return Ok(Some((removed, Ty::OPT_VALUE)));
                }
                // A JSON object key is a string, so an integer key on a value
                // whose container kind is not known indexes an array.
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "local {removed} = table.remove({receiver}, ({key}) + 1)"
                    ),
                );
                Ok((removed, Ty::VALUE))
            }
            "expect" => {
                let (message, _) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let value = Runtime::temp(emitter_ref);
                if ty.result {
                    let error = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {value}, {error} = {receiver}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {error} ~= nil then error(tostring({message})) end"
                        ),
                    );
                } else {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {value} = {receiver}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {value} == nil then error(tostring({message})) end"
                        ),
                    );
                }
                Ok((value, Ty::new(ty.base)))
            }
            "parse" => {
                let parsed_ty = turbofish_type(call.turbofish.as_ref());
                let target = call
                    .turbofish
                    .as_ref()
                    .and_then(|arguments| match arguments.args.first() {
                        Some(syn::GenericArgument::Type(ty)) => {
                            Some(type_text(ty))
                        }
                        _ => None,
                    })
                    .unwrap_or_default();
                let integer_target = matches!(
                    target.as_str(),
                    "i8" | "i16"
                        | "i32"
                        | "i64"
                        | "isize"
                        | "u8"
                        | "u16"
                        | "u32"
                        | "u64"
                        | "usize"
                );
                let span = call.method.span().start();
                let location = format!(
                    "{}.rs:{}:{}",
                    emitter_ref.module,
                    span.line,
                    span.column + 1
                );
                let exact =
                    super::number::exact_parse(receiver, &target, &location);
                let body = if integer_target {
                    exact
                } else {
                    match parsed_ty.base {
                        Base::Float => format!(
                            "(function() local __s = {receiver}; if string.find(__s, \"^[+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%d+%.%d*$\") == nil and string.find(__s, \"^[+-]?%d+%.%d*[eE][+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%d+[eE][+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%.%d+$\") == nil and string.find(__s, \"^[+-]?%.%d+[eE][+-]?%d+$\") == nil then return nil, \"invalid float literal\" end; local __n = tonumber(__s); if __n == nil then return nil, \"invalid float literal\" end; return __n end)()"
                        ),
                        Base::Value => format!(
                            "(function() local __s = {receiver}; if string.find(__s, \"^[+-]?%d+$\") ~= nil then return {exact} end; if string.find(__s, \"^[+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%d+%.%d*$\") == nil and string.find(__s, \"^[+-]?%d+%.%d*[eE][+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%d+[eE][+-]?%d+$\") == nil and string.find(__s, \"^[+-]?%.%d+$\") == nil and string.find(__s, \"^[+-]?%.%d+[eE][+-]?%d+$\") == nil then return nil, \"invalid number literal\" end; local __n = tonumber(__s); if __n == nil then return nil, \"invalid number literal\" end; return __n end)()"
                        ),
                        _ => {
                            return Err(Error::at(
                                call.method.span(),
                                "parse::<T>() has no faithful Luau lowering for this type",
                            ));
                        }
                    }
                };
                Ok((body, Ty::result(parsed_ty.base)))
            }
            "ok" if ty.result => {
                let value = Runtime::temp(emitter_ref);
                let error = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value}, {error} = {receiver}"),
                );
                Ok((value, Ty::opt(ty.base)))
            }
            "ok" => Ok((
                receiver.to_owned(),
                Ty {
                    optional: true,
                    ..ty
                },
            )),
            "get_or_insert" | "get_or_insert_with" => {
                let value = arg(args, 0, call)?;
                let (text, value_ty) = if method == "get_or_insert" {
                    Runtime::expr(emitter_ref, value)?
                } else {
                    Runtime::invoke_arg(emitter_ref, value, &[])?
                };
                Runtime::line(
                    emitter_ref,
                    &format!("if {receiver} == nil then"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                if text.is_empty() || value_ty.base == Base::Void {
                    Runtime::line(emitter_ref, &format!("{receiver} = true"));
                } else {
                    Runtime::line(emitter_ref, &format!("{receiver} = {text}"));
                }
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                Ok((receiver.to_owned(), value_ty))
            }
            "unwrap" if ty.result => {
                let value = Runtime::temp(emitter_ref);
                let error = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value}, {error} = {receiver}"),
                );
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "if {error} ~= nil then error(tostring({error})) end"
                    ),
                );
                Ok((value, Ty::new(ty.base)))
            }
            "unwrap" => {
                emitter_ref.uses_unwrap = true;
                Ok((format!("unwrap({receiver})"), Ty::new(ty.base)))
            }
            "unwrap_or" => {
                let fallback = arg(args, 0, call)?;
                let (default, default_ty) =
                    match path_last_name(fallback).as_deref() {
                        Some(name) if name.ends_with("Ordering::Equal") => {
                            ("\"Equal\"".to_owned(), Ty::VALUE)
                        }
                        Some(name) if name.ends_with("Ordering::Less") => {
                            ("\"Less\"".to_owned(), Ty::VALUE)
                        }
                        Some(name) if name.ends_with("Ordering::Greater") => {
                            ("\"Greater\"".to_owned(), Ty::VALUE)
                        }
                        _ => Runtime::expr(emitter_ref, fallback)?,
                    };
                if !ty.result
                    && (ty.base == Base::Bool || default_ty.base == Base::Bool)
                {
                    emitter_ref.uses_bool_or = true;
                    return Ok(Some((
                        format!("bool_or({receiver}, {default})"),
                        Ty::BOOL,
                    )));
                }
                if ty.result {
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
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {error} ~= nil then {result} = {default} end"
                        ),
                    );
                    return Ok(Some((
                        result,
                        Ty::new(wider(ty, default_ty).base),
                    )));
                }
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                if ty.base == Base::Value || default_ty.base == Base::Value {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {result} = {value}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {value} == nil then {result} = {default} end"
                        ),
                    );
                } else {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {result} = {value} or {default}"),
                    );
                }
                let mut out = Ty::new(wider(ty, default_ty).base);
                out.null = default == "nil" && ty.null;
                Ok((result, out))
            }
            "unwrap_or_default" => {
                let nil_default = ty.base == Base::Value;
                let default = if nil_default {
                    "nil".to_owned()
                } else {
                    ty.default_literal().ok_or_else(|| {
                        Error::at(
                            call.span(),
                            "this type has no default in a compilable handler",
                        )
                    })?.to_owned()
                };
                if ty.result {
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
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {error} ~= nil then {result} = {default} end"
                        ),
                    );
                    let mut out = Ty::new(ty.base);
                    out.null = nil_default && ty.null;
                    return Ok(Some((result, out)));
                }
                let value = Runtime::temp(emitter_ref);
                let result = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                if ty.base == Base::Bool || ty.base == Base::Value {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {result} = {value}"),
                    );
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "if {value} == nil then {result} = {default} end"
                        ),
                    );
                } else {
                    Runtime::line(
                        emitter_ref,
                        &format!("local {result} = {value} or {default}"),
                    );
                }
                let mut out = Ty::new(ty.base);
                out.null = nil_default && ty.null;
                Ok((result, out))
            }
            "len" => Ok((format!("#{receiver}"), Ty::INT)),
            "is_empty" if ty.base == Base::Table => {
                emitter_ref.uses_count_keys = true;
                Ok((format!("(count_keys({receiver}) == 0)"), Ty::BOOL))
            }
            "is_empty" if ty.base == Base::Value => {
                emitter_ref.uses_count_keys = true;
                Ok((
                    format!(
                        "((type({receiver}) == \"table\" and count_keys({receiver}) == 0) or (type({receiver}) == \"string\" and #{receiver} == 0))"
                    ),
                    Ty::BOOL,
                ))
            }
            "is_empty" => Ok((format!("(#{receiver} == 0)"), Ty::BOOL)),
            "get" | "get_mut" => {
                let (key, key_ty) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                if ty.base == Base::Bytes && key_ty.base == Base::Int {
                    return Err(Error::at(
                        call.method.span(),
                        "byte strings are indexed directly; use `bytes[index]` to read a byte",
                    ));
                }
                if ty.base != Base::Table && key_ty.base == Base::Int {
                    Ok((format!("{receiver}[({key}) + 1]"), Ty::OPT_VALUE))
                } else {
                    Ok((format!("{receiver}[{key}]"), Ty::OPT_VALUE))
                }
            }
            "push" if ty.base == Base::Ops => {
                let value = arg(args, 0, call)?;
                if is_op_expr(value) {
                    Runtime::op_expr(emitter_ref, value)?;
                } else {
                    let (text, value_ty) = Runtime::expr(emitter_ref, value)?;
                    reject_null(
                        &text,
                        value_ty,
                        value.span(),
                        "push",
                        Runtime::strict(emitter_ref),
                        Runtime::proven_present(emitter_ref, value),
                    )?;
                    Runtime::line(
                        emitter_ref,
                        &format!("table.insert({receiver}, {text})"),
                    );
                }
                Ok((String::new(), Ty::VOID))
            }
            "extend" => {
                let (value, _) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let item = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "for _, {item} in ipairs({value}) do {receiver}[#({receiver}) + 1] = {item} end"
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            _ => return Ok(None),
        };
        Ok(Some(value?))
    }
}
