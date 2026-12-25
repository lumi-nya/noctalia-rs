use super::*;

fn literal_pattern(expr: &Expr) -> Option<String> {
    let (text, ty) = constant(strip_reference(expr))?;
    if ty.is_string()
        && text.starts_with('"')
        && text.ends_with('"')
        && text.len() >= 2
    {
        Some(text[1..text.len() - 1].to_owned())
    } else {
        None
    }
}

/// Rust `split("")` yields an empty first part, one part per character,
/// and an empty last part. Luau `string.split(s, "")` drops the empties.
pub(super) fn empty_split(receiver: &str) -> String {
    format!(
        "(function() local __s = {receiver}; local __out = {{ \"\" }}; for __pos, __code in utf8.codes(__s) do __out[#__out + 1] = utf8.char(__code) end; __out[#__out + 1] = \"\"; __out.__next = 1; return __out end)()"
    )
}

/// Rust `bytes()` yields byte numbers, not one-character strings.
pub(crate) fn byte_table(receiver: &str) -> String {
    format!(
        "(function() local __s = {receiver}; local __out = {{}}; for __i = 1, #__s do __out[__i] = string.byte(__s, __i) end; __out.__next = 1; return __out end)()"
    )
}

/// Rust `chars()` yields one string per Unicode scalar, not per byte.
pub(crate) fn char_table(receiver: &str) -> String {
    format!(
        "(function() local __s = {receiver}; local __out = {{}}; for __pos, __code in utf8.codes(__s) do __out[#__out + 1] = utf8.char(__code) end; __out.__next = 1; return __out end)()"
    )
}
fn codepoint_predicate(receiver: &str, predicate: &str) -> String {
    format!(
        "(function() local __v = {receiver}; local __b; if type(__v) == \"number\" then __b = math.floor(__v) elseif type(__v) == \"string\" then if #__v == 0 then return false end; __b = utf8.codepoint(__v, 1) else return false end; if __b == nil then return false end; return {predicate} end)()"
    )
}

fn ascii_predicate(
    receiver: &str,
    ty: Ty,
    pattern: &str,
    predicate: &str,
) -> String {
    if ty.is_string() {
        format!("(string.find({receiver}, \"{pattern}\") ~= nil)")
    } else {
        format!(
            "(function() local __v = {receiver}; if type(__v) == \"string\" then return string.find(__v, \"{pattern}\") ~= nil end; if type(__v) ~= \"number\" then return false end; local __b = math.floor(__v); return {predicate} end)()"
        )
    }
}

fn char_is_whitespace_arg(expr: &Expr) -> bool {
    let Expr::Path(path) = strip_reference(expr) else {
        return false;
    };
    let Some(segments) = path_segments(&path.path) else {
        return false;
    };
    segments.len() >= 2
        && segments[segments.len() - 2] == "char"
        && segments.last().is_some_and(|last| last == "is_whitespace")
}

/// Trim by a predicate over Unicode codepoints (`__code`). A Luau pattern
/// class cannot hold the multibyte members of a Unicode predicate.
fn predicate_trim(
    receiver: &str,
    predicate: &str,
    trim_start: bool,
    trim_end: bool,
) -> String {
    let start_scan = if trim_start {
        "while __i <= __j and __ws(__codes[__i]) do __i = __i + 1 end; "
    } else {
        ""
    };
    let end_scan = if trim_end {
        "while __j >= __i and __ws(__codes[__j]) do __j = __j - 1 end; "
    } else {
        ""
    };
    format!(
        "(function() local __s = {receiver}; local __starts = {{}}; local __codes = {{}}; for __pos, __code in utf8.codes(__s) do __starts[#__starts + 1] = __pos; __codes[#__codes + 1] = __code end; local __ws = function(__code) return {predicate} end; local __i, __j = 1, #__codes; {start_scan}{end_scan}if __i > __j then return \"\" end; return string.sub(__s, __starts[__i], (__starts[__j + 1] or (#__s + 1)) - 1) end)()"
    )
}

pub(crate) const WS_CODE_PREDICATE: &str = "(__code == 9 or (__code >= 10 and __code <= 13) or __code == 32 or __code == 133 or __code == 160 or __code == 5760 or (__code >= 8192 and __code <= 8202) or __code == 8232 or __code == 8233 or __code == 8239 or __code == 8287 or __code == 12288)";

/// `char::is_whitespace` is the Unicode White_Space property, so trim by
/// codepoint. A Luau pattern class cannot hold the multibyte members.
fn unicode_ws_trim(receiver: &str, trim_start: bool, trim_end: bool) -> String {
    predicate_trim(receiver, WS_CODE_PREDICATE, trim_start, trim_end)
}
fn inclusive_split(receiver: &str, separator: &str) -> String {
    format!(
        "(function() local __s, __sep = {receiver}, {separator}; local __out = {{}}; if __sep == \"\" then __out[1] = \"\"; for __pos, __code in utf8.codes(__s) do __out[#__out + 1] = utf8.char(__code) end; __out.__next = 1; return __out end; local __start = 1; while true do local __at = string.find(__s, __sep, __start, true); if not __at then if __start <= #__s then __out[#__out + 1] = string.sub(__s, __start) end; break end; local __stop = __at + #__sep - 1; __out[#__out + 1] = string.sub(__s, __start, __stop); __start = __stop + 1 end; __out.__next = 1; return __out end)()"
    )
}

impl Runtime {
    pub(crate) fn string_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
        ty: Ty,
    ) -> Result<OptionalValue, Error> {
        let value: Result<(String, Ty), Error> = match method {
            "as_bytes" | "into_bytes" if ty.base == Base::Text => {
                Ok((receiver.to_owned(), Ty::BYTES))
            }
            "push_str" => {
                let value = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("{receiver} = {receiver} .. ({value})"),
                );
                Ok((String::new(), Ty::VOID))
            }
            "find" if !matches!(args.first(), Some(Expr::Closure(_))) => {
                let needle = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "find() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __at = string.find({receiver}, {needle}, 1, true); if __at then return __at - 1 end end)()"
                    ),
                    Ty::OPT_INT,
                ))
            }
            "is_ascii_hexdigit" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^[0-9A-Fa-f]$",
                    "(__b >= 48 and __b <= 57) or (__b >= 65 and __b <= 70) or (__b >= 97 and __b <= 102)",
                ),
                Ty::BOOL,
            )),
            "rfind" => {
                let needle = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "rfind() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __s = {receiver}; local __p = {needle}; local __i = string.find(__s, __p, 1, true); local __last; while __i do __last = __i - 1; __i = string.find(__s, __p, __i + 1, true) end; return __last end)()"
                    ),
                    Ty::OPT_INT,
                ))
            }
            "split_once" => {
                let separator =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "split_once() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __s, __sep = {receiver}, {separator}; local __at = string.find(__s, __sep, 1, true); if not __at then return nil end; return {{ string.sub(__s, 1, __at - 1), string.sub(__s, __at + #__sep) }} end)()"
                    ),
                    Ty::opt(Base::List),
                ))
            }
            "rsplit" => {
                let separator =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "rsplit() needs a string receiver",
                    ));
                }
                Ok((Runtime::reverse_split_rt(receiver, &separator), Ty::LIST))
            }
            "match_indices" if ty.is_string() || ty.base == Base::Value => {
                if literal_pattern(arg(args, 0, call)?) == Some(String::new()) {
                    return Err(Error::at(
                        call.method.span(),
                        "match_indices() needs a non-empty literal needle",
                    ));
                }
                let needle = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __s, __needle = {receiver}, {needle}; local __out = {{}}; local __at = string.find(__s, __needle, 1, true); while __at do __out[#__out + 1] = {{ __at - 1, string.sub(__s, __at, __at + #__needle - 1) }}; __at = string.find(__s, __needle, __at + math.max(1, #__needle), true) end; return __out end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "trim_start" => Ok((
                format!("string.gsub({receiver}, \"^%s+\", \"\")"),
                Ty::STR,
            )),
            "trim_end" => Ok((
                format!("string.gsub({receiver}, \"%s+$\", \"\")"),
                Ty::STR,
            )),
            "strip_suffix" => {
                let suffix = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                let suffix_local = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {suffix_local} = {suffix}"),
                );
                Ok((
                    format!(
                        "(string.sub({value}, -#{suffix_local}) == {suffix_local} and string.sub({value}, 1, #{value} - #{suffix_local}) or nil)"
                    ),
                    if ty.base == Base::Bytes {
                        Ty::opt(Base::Bytes)
                    } else {
                        Ty::OPT_STR
                    },
                ))
            }
            "is_ascii_uppercase" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%u+$",
                    "(__b >= 65 and __b <= 90)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_lowercase" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%l+$",
                    "(__b >= 97 and __b <= 122)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_alphabetic" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%a+$",
                    "(__b >= 65 and __b <= 90) or (__b >= 97 and __b <= 122)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_alphanumeric" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%w+$",
                    "(__b >= 65 and __b <= 90) or (__b >= 97 and __b <= 122) or (__b >= 48 and __b <= 57)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_digit" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%d+$",
                    "(__b >= 48 and __b <= 57)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_whitespace" => Ok((
                ascii_predicate(
                    receiver,
                    ty,
                    "^%s+$",
                    "(__b == 32 or (__b >= 9 and __b <= 13))",
                ),
                Ty::BOOL,
            )),
            "is_whitespace" => Ok((
                codepoint_predicate(
                    receiver,
                    "(__b == 9 or (__b >= 10 and __b <= 13) or __b == 32 or __b == 133 or __b == 160 or __b == 5760 or (__b >= 8192 and __b <= 8202) or __b == 8232 or __b == 8233 or __b == 8239 or __b == 8287 or __b == 12288)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_punctuation" => Ok((
                codepoint_predicate(
                    receiver,
                    "(__b >= 33 and __b <= 47) or (__b >= 58 and __b <= 64) or (__b >= 91 and __b <= 96) or (__b >= 123 and __b <= 126)",
                ),
                Ty::BOOL,
            )),
            "is_ascii_control" => Ok((
                codepoint_predicate(receiver, "(__b < 32 or __b == 127)"),
                Ty::BOOL,
            )),
            "is_ascii" => Ok((
                format!(
                    "(function() local __v = {receiver}; if type(__v) == \"number\" then return __v >= 0 and __v <= 127 end; if type(__v) ~= \"string\" then return false end; for __i = 1, #__v do if string.byte(__v, __i) >= 128 then return false end end; return true end)()"
                ),
                Ty::BOOL,
            )),
            "is_control" => Ok((
                codepoint_predicate(
                    receiver,
                    "(__b < 32 or (__b >= 127 and __b <= 159))",
                ),
                Ty::BOOL,
            )),
            "to_digit" => {
                let radix = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let start = call.method.span().start();
                Ok((
                    format!(
                        "(function() local __v = {receiver}; local __r = {radix}; if __r < 2 or __r > 36 then error(\"{}.rs:{}:{}: to_digit() radix must be within 2..=36\") end; local __b; if type(__v) == \"number\" then __b = math.floor(__v) elseif type(__v) == \"string\" then if #__v == 0 then return nil end; __b = utf8.codepoint(__v, 1) else return nil end; if __b == nil then return nil end; if __b >= 48 and __b <= 57 then local __d = __b - 48; if __d < __r then return __d end; return nil end; if __b >= 65 and __b <= 90 then local __d = __b - 55; if __d < __r then return __d end; return nil end; if __b >= 97 and __b <= 122 then local __d = __b - 87; if __d < __r then return __d end end; return nil end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1
                    ),
                    Ty::OPT_INT,
                ))
            }
            "is_char_boundary" => {
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "`is_char_boundary` needs a string receiver and is not supported by the Luau compiler for other receivers",
                    ));
                }
                let index = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let start = call.method.span().start();
                Ok((
                    format!(
                        "(function() local __s, __n = {receiver}, math.floor({index}); if __n < 0 or __n > #__s then error(\"{}.rs:{}:{}: byte index out of bounds\") end; if __n == #__s then return true end; local __b = string.byte(__s, __n + 1); return not (__b >= 128 and __b <= 191) end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                    ),
                    Ty::BOOL,
                ))
            }
            "to_string_lossy" | "display" => Ok((receiver.to_owned(), Ty::STR)),
            "strip_prefix" => {
                let prefix = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                let prefix_local = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {prefix_local} = {prefix}"),
                );
                Ok((
                    format!(
                        "(string.sub({value}, 1, #{prefix_local}) == {prefix_local} and string.sub({value}, #{prefix_local} + 1) or nil)"
                    ),
                    if ty.base == Base::Bytes {
                        Ty::opt(Base::Bytes)
                    } else {
                        Ty::OPT_STR
                    },
                ))
            }
            "trim_matches" | "trim_start_matches" | "trim_end_matches" => {
                let argument = arg(args, 0, call)?;
                if char_is_whitespace_arg(argument) {
                    let trimmed = unicode_ws_trim(
                        receiver,
                        method != "trim_end_matches",
                        method != "trim_start_matches",
                    );
                    return Ok(Some((trimmed, Ty::STR)));
                }
                if let Some(predicate) =
                    Runtime::trim_predicate_rt(emitter_ref, argument)
                {
                    let trimmed = predicate_trim(
                        receiver,
                        &predicate,
                        method != "trim_end_matches",
                        method != "trim_start_matches",
                    );
                    return Ok(Some((trimmed, Ty::STR)));
                }
                if matches!(
                    strip_reference(argument),
                    Expr::Closure(_) | Expr::Path(_)
                ) {
                    return Err(Error::at(
                        call.method.span(),
                        "expected a string or char literal argument",
                    ));
                }
                let pattern =
                    Runtime::char_class_rt(emitter_ref, argument, call)?;
                let leading = quote(&format!("^{pattern}+"));
                let trailing = quote(&format!("{pattern}+$"));
                let trimmed =
                    format!("string.gsub({receiver}, {leading}, \"\")");
                if method == "trim_start_matches" {
                    return Ok(Some((trimmed, Ty::STR)));
                }
                let base = if method == "trim_end_matches" {
                    receiver.to_owned()
                } else {
                    trimmed
                };
                Ok((format!("string.gsub({base}, {trailing}, \"\")"), Ty::STR))
            }
            "to_ascii_uppercase" => {
                Ok((format!("string.upper({receiver})"), Ty::STR))
            }
            "to_ascii_lowercase" => {
                Ok((format!("string.lower({receiver})"), Ty::STR))
            }
            "starts_with" => {
                let prefix = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                let prefix_local = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {prefix_local} = {prefix}"),
                );
                Ok((
                    format!(
                        "(string.sub({value}, 1, #{prefix_local}) == {prefix_local})"
                    ),
                    Ty::BOOL,
                ))
            }
            "ends_with" => {
                let suffix = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let value = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {value} = {receiver}"),
                );
                let suffix_local = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {suffix_local} = {suffix}"),
                );
                Ok((
                    format!(
                        "(string.sub({value}, -#{suffix_local}) == {suffix_local})"
                    ),
                    Ty::BOOL,
                ))
            }
            "replace" => {
                let from = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let to = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                emitter_ref.uses_replace = true;
                Ok((format!("replace_all({receiver}, {from}, {to})"), Ty::STR))
            }
            "split" => {
                if literal_pattern(arg(args, 0, call)?).as_deref() == Some("") {
                    return Ok(Some((empty_split(receiver), Ty::LIST)));
                }
                let delimiter =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __parts = string.split({receiver}, {delimiter}); __parts.__next = 1; return __parts end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "split_whitespace" => Ok((
                Runtime::whitespace_split_rt(emitter_ref, receiver),
                Ty::LIST,
            )),
            "bytes" => Ok((byte_table(receiver), Ty::LIST)),
            "chars" => Ok((char_table(receiver), Ty::LIST)),
            "lines" => {
                Ok((Runtime::split_lines_rt(emitter_ref, receiver), Ty::LIST))
            }
            "trim" => Ok((format!("string.trim({receiver})"), Ty::STR)),
            "to_lowercase" => {
                if let Some(literal) = literal_string(&call.receiver)
                    && !literal.is_ascii()
                {
                    return Err(Error::at(
                        call.method.span(),
                        "to_lowercase() has no Luau equivalent for non-ASCII text",
                    ));
                }
                let start = call.method.span().start();
                Ok((
                    format!(
                        "(function() local __s = {receiver}; for __i = 1, #__s do if string.byte(__s, __i) >= 128 then error(\"{}:{}:{}: to_lowercase() has no Luau equivalent for non-ASCII text\") end end; return string.lower(__s) end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                    ),
                    Ty::STR,
                ))
            }
            "to_uppercase" => {
                if let Some(literal) = literal_string(&call.receiver)
                    && !literal.is_ascii()
                {
                    return Err(Error::at(
                        call.method.span(),
                        "to_uppercase() has no Luau equivalent for non-ASCII text",
                    ));
                }
                let start = call.method.span().start();
                Ok((
                    format!(
                        "(function() local __s = {receiver}; for __i = 1, #__s do if string.byte(__s, __i) >= 128 then error(\"{}:{}:{}: to_uppercase() has no Luau equivalent for non-ASCII text\") end end; return string.upper(__s) end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                    ),
                    Ty::STR,
                ))
            }
            "contains" => {
                let (needle, _) =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                Ok((
                    format!(
                        "(string.find({receiver}, {needle}, 1, true) ~= nil)"
                    ),
                    Ty::BOOL,
                ))
            }
            "split_terminator" => {
                let separator_expr = arg(args, 0, call)?;
                match literal_pattern(separator_expr).as_deref() {
                    Some("") | None => {
                        return Err(Error::at(
                            call.method.span(),
                            "split_terminator() needs a literal non-empty separator",
                        ));
                    }
                    Some(_) => {}
                }
                let separator = Runtime::expr(emitter_ref, separator_expr)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "split_terminator() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __parts = string.split({receiver}, {separator}); if #__parts > 0 and __parts[#__parts] == \"\" then table.remove(__parts) end; __parts.__next = 1; return __parts end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "rsplit_once" => {
                let separator =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "rsplit_once() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __s, __sep = {receiver}, {separator}; local __at = string.find(__s, __sep, 1, true); local __last; while __at do __last = __at; __at = string.find(__s, __sep, __at + 1, true) end; if not __last then return nil end; return {{ string.sub(__s, 1, __last - 1), string.sub(__s, __last + #__sep) }} end)()"
                    ),
                    Ty::opt(Base::List),
                ))
            }
            "replacen" => {
                let from_expr = arg(args, 0, call)?;
                match literal_pattern(from_expr).as_deref() {
                    Some("") => {
                        return Err(Error::at(
                            call.method.span(),
                            "replacen() with an empty pattern has no faithful Luau lowering",
                        ));
                    }
                    None => {
                        return Err(Error::at(
                            call.method.span(),
                            "replacen() needs a literal non-empty pattern",
                        ));
                    }
                    Some(_) => {}
                }
                let from = Runtime::expr(emitter_ref, from_expr)?.0;
                let to = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                let count = Runtime::expr(emitter_ref, arg(args, 2, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "replacen() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __text, __from, __to, __limit = {receiver}, {from}, {to}, {count}; if __from == \"\" or __limit <= 0 then return __text end; local __out, __start, __done = {{}}, 1, 0; while __done < __limit do local __at = string.find(__text, __from, __start, true); if not __at then break end; __out[#__out + 1] = string.sub(__text, __start, __at - 1); __out[#__out + 1] = __to; __start = __at + #__from; __done = __done + 1 end; __out[#__out + 1] = string.sub(__text, __start); return table.concat(__out) end)()"
                    ),
                    Ty::STR,
                ))
            }
            "eq_ignore_ascii_case" => {
                let other = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(string.lower({receiver}) == string.lower({other}))"
                    ),
                    Ty::BOOL,
                ))
            }
            "truncate" if ty.is_string() && !ty.optional => {
                if matches!(
                    strip_reference(&call.receiver),
                    Expr::MethodCall(inner)
                        if matches!(
                            inner.method.to_string().as_str(),
                            "clone" | "to_owned" | "into_owned" | "unwrap" | "as_mut"
                        )
                ) {
                    return Err(Error::at(
                        call.method.span(),
                        "truncate() needs a writable string lvalue",
                    ));
                }
                if receiver.contains('(') || receiver.starts_with('{') {
                    return Err(Error::at(
                        call.method.span(),
                        "truncate() needs a writable string lvalue",
                    ));
                }
                let length = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let start = call.method.span().start();
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "(function() local __s, __n = {receiver}, math.floor({length}); if __n < 0 then error(\"{}:{}:{}: byte index out of bounds\") end; if __n > #__s then return end; local __next = string.byte(__s, __n + 1); if __n ~= #__s and __next >= 128 and __next <= 191 then error(\"{}:{}:{}: not a char boundary\") end; {receiver} = string.sub(__s, 1, __n) end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                    ),
                );
                Ok((String::new(), Ty::VOID))
            }
            "char_indices" if ty.is_string() || ty.base == Base::Value => Ok((
                format!(
                    "(function() local __out = {{}}; for __offset, __code in utf8.codes({receiver}) do __out[#__out + 1] = {{ __offset - 1, utf8.char(__code) }} end; __out.__next = 1; return __out end)()"
                ),
                Ty::LIST,
            )),
            "cmp"
                if !matches!(
                    ty.base,
                    Base::Ops | Base::Void | Base::Context
                ) =>
            {
                let other = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __a, __b = {receiver}, {other}; if type(__a) ~= \"string\" and type(__a) ~= \"number\" then error(\"{}:{}:{}: cmp needs strings or numbers\") end; if type(__b) ~= \"string\" and type(__b) ~= \"number\" then error(\"{}:{}:{}: cmp needs strings or numbers\") end; if __a < __b then return \"Less\" end; if __a > __b then return \"Greater\" end; return \"Equal\" end)()",
                        emitter_ref.module,
                        call.method.span().start().line,
                        call.method.span().start().column + 1,
                        emitter_ref.module,
                        call.method.span().start().line,
                        call.method.span().start().column + 1,
                    ),
                    Ty::VALUE,
                ))
            }
            "splitn" => {
                let limit = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                if matches!(args.get(1), Some(Expr::Closure(_))) {
                    return Err(Error::at(
                        call.method.span(),
                        "splitn() needs a string separator",
                    ));
                }
                let separator =
                    Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                if !ty.is_string() && ty.base != Base::Value {
                    return Err(Error::at(
                        call.method.span(),
                        "splitn() needs a string receiver",
                    ));
                }
                Ok((
                    format!(
                        "(function() local __s = {receiver}; local __n = math.max(0, math.floor({limit})); local __sep = {separator}; local __out = {{}}; if __n == 0 then return __out end; local __start = 1; while __n > 1 do local __at = string.find(__s, __sep, __start, true); if not __at then break end; __out[#__out + 1] = string.sub(__s, __start, __at - 1); __start = __at + #__sep; __n = __n - 1 end; __out[#__out + 1] = string.sub(__s, __start); __out.__next = 1; return __out end)()"
                    ),
                    Ty::LIST,
                ))
            }
            "repeat" if ty.is_string() || ty.base == Base::Value => {
                let count = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((format!("string.rep({receiver}, {count})"), Ty::STR))
            }
            "len_utf8" if ty.is_string() || ty.base == Base::Value => Ok((
                format!(
                    "(function() local __s = {receiver}; for __offset in utf8.codes(__s) do if __offset > 1 then return __offset - 1 end end; return #__s end)()"
                ),
                Ty::INT,
            )),
            "split_at" if ty.is_string() || ty.base == Base::Value => {
                let index = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let start = call.method.span().start();
                Ok((
                    format!(
                        "(function() local __s, __n = {receiver}, math.floor({index}); if __n < 0 or __n > #__s then error(\"{}.rs:{}:{}: byte index out of bounds\") end; if __n ~= #__s then local __b = string.byte(__s, __n + 1); if __b >= 128 and __b <= 191 then error(\"{}.rs:{}:{}: not a char boundary\") end end; return {{ string.sub(__s, 1, __n), string.sub(__s, __n + 1) }} end)()",
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                        emitter_ref.module,
                        start.line,
                        start.column + 1,
                    ),
                    Ty::STRING_LIST,
                ))
            }
            "split_inclusive" if ty.is_string() || ty.base == Base::Value => {
                if matches!(args.first(), Some(Expr::Closure(_))) {
                    return Err(Error::at(
                        call.method.span(),
                        "split_inclusive() needs a string separator",
                    ));
                }
                let separator =
                    Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((inclusive_split(receiver, &separator), Ty::LIST))
            }
            _ => return Ok(None),
        };
        Ok(Some(value?))
    }
}
