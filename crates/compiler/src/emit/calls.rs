use super::*;
impl Runtime {
    /// `Type::default` used as a callback value, such as
    /// `get_or_insert_with(WidgetState::default)`.
    pub(crate) fn default_reference_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        values: &[String],
    ) -> Result<OptionalValue, Error> {
        if !values.is_empty() {
            return Ok(None);
        }
        let Expr::Path(path) = strip_reference(expr) else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        if segments.len() < 2
            || segments.last().is_none_or(|name| name != "default")
        {
            return Ok(None);
        }
        let class = segments[segments.len() - 2].clone();
        if let Some((module, function)) = emitter_ref.program.resolve_method(
            &emitter_ref.module,
            &class,
            "default",
        ) {
            let function = function.clone();
            let helper = Helper {
                module,
                name: format!("{class}::default"),
                function,
                class: Some(class.clone()),
            };
            let value = Runtime::inline_resolved(
                emitter_ref,
                helper,
                Inline::Value,
                expr.span(),
                Vec::new(),
            )?;
            let (text, _) = value.ok_or_else(|| {
                Error::at(expr.span(), "helper did not produce a value")
            })?;
            return Ok(Some((text, Ty::VALUE)));
        }
        let ty: Type = syn::parse_str(&class).map_err(|error| {
            Error::at(expr.span(), format!("invalid default type: {error}"))
        })?;
        let text = Runtime::default_value(emitter_ref, &ty, expr.span())?;
        Ok(Some((text, type_hint(&ty))))
    }

    /// `std::fs`, `std::path` and the path calls of `std::env`. Every host
    /// mapping goes through the API 57 members the fixture declares.
    pub(crate) fn fs_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        name: &str,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        let mut parts = name.rsplit("::");
        let last = parts.next().unwrap_or_default();
        let scope = parts.next().unwrap_or_default();
        match (scope, last) {
            ("Path", "new")
            | ("Path", "from")
            | ("PathBuf", "from")
            | ("OsStr", "new")
            | ("OsString", "from") => {
                if args.is_empty() {
                    return Ok(Some(("\"\"".to_owned(), Ty::PATH)));
                }
                let text = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((text, Ty::PATH)));
            }
            ("PathBuf", "new")
            | ("OsString", "new")
            | ("PathBuf", "default")
            | ("OsString", "default") => {
                return Ok(Some(("\"\"".to_owned(), Ty::PATH)));
            }
            ("fs", "read_to_string") | ("fs", "read") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.readFile({path})"),
                    Ty::result(Base::Str),
                )));
            }
            ("fs", "write") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let contents =
                    Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "create_dir_all") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.mkdirAll({path})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "remove_file") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.removeFile({path})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "rename") => {
                let from = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let to = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.renameFile({from}, {to})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "read_dir") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.listDir({path})"),
                    Ty::result(Base::List),
                )));
            }
            ("fs", "metadata") => {
                let path = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.fileInfo({path})"),
                    Ty::result(Base::Info),
                )));
            }
            ("env", "var_os") => {
                let key = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.getenv({key})"),
                    Ty::OPT_PATH,
                )));
            }
            ("env", "temp_dir") => {
                return Err(Error::at(
                    call.span(),
                    "`std::env::temp_dir` has no API 57 member; scratch space belongs in `pluginDataDir`",
                ));
            }
            ("env", "split_paths") => {
                return Err(Error::at(
                    call.span(),
                    "`std::env::split_paths` has no API 57 member; `noctalia.commandExists` answers the same question",
                ));
            }
            ("fs", other) => {
                return Err(Error::at(
                    call.span(),
                    format!(
                        "`std::fs::{other}` has no API 57 mapping: the host exposes readFile, writeFile, mkdirAll, removeFile, renameFile, fileExists, fileInfo and listDir"
                    ),
                ));
            }
            _ => {}
        }
        Ok(None)
    }

    /// A byte constructor argument through `as_bytes()` / `to_vec()`
    /// layers, which are identity on the Luau string.
    pub(crate) fn byte_text_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        let mut inner = expr;
        loop {
            match strip_reference(inner) {
                Expr::MethodCall(method)
                    if matches!(
                        method.method.to_string().as_str(),
                        "as_bytes" | "into_bytes" | "to_vec"
                    ) =>
                {
                    inner = &method.receiver;
                }
                _ => break,
            }
        }
        Runtime::byte_string(emitter_ref, inner)
    }

    /// Emits `Utf8Text` as a Luau string. A value already known to be text is
    /// used as is. Bytes are checked by a generated local function that
    /// returns `(text, error)` for Rust's `Result` lowering.
    pub(crate) fn utf8_text_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        call: &ExprCall,
        result: bool,
    ) -> Result<(String, Ty), Error> {
        let inner = strip_reference(expr);
        let (text, ty) = if matches!(inner, Expr::Array(_))
            || matches!(inner, Expr::Macro(mac) if macro_name(mac) == "vec")
        {
            Runtime::byte_string(emitter_ref, expr)?
        } else {
            Runtime::expr(emitter_ref, expr)?
        };
        if matches!(ty.base, Base::Text | Base::Str | Base::Path) {
            if result {
                return Ok((
                    format!("(function() return {text}, nil end)()"),
                    Ty::result(Base::Text),
                ));
            }
            return Ok((text, Ty::TEXT));
        }
        if !result {
            return Err(Error::at(
                call.span(),
                "Utf8Text::new needs text; use Utf8Text::from_bytes for validation",
            ));
        }
        emitter_ref.uses_utf8_check = true;
        Ok((format!("__check_utf8({text})"), Ty::result(Base::Text)))
    }

    /// Whether the crate itself defines this exact path.
    ///
    /// A crate function wins over the pure-crate table, so a plugin module that
    /// happens to share a name is never rewritten into an API 57 call.
    pub(crate) fn resolves_crate_function_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        call: &ExprCall,
    ) -> bool {
        let Expr::Path(path) = &*call.func else {
            return false;
        };
        let Some(segments) = path_segments(&path.path) else {
            return false;
        };
        if emitter_ref
            .program
            .resolve(&emitter_ref.module, &segments)
            .is_some()
        {
            return true;
        }
        let Some((method, owner)) = segments.split_last() else {
            return false;
        };
        let Some(class) = owner.last() else {
            return false;
        };
        emitter_ref
            .program
            .resolve_method(&emitter_ref.module, class, method)
            .is_some()
    }

    /// `std::mem::take`, `replace`, and `swap` on a place. The old value
    /// is staged in a temp, then the place is written through
    /// `assign_target`, so field and index places keep working.
    pub(crate) fn mem_place_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        name: &str,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        let mut parts = name.rsplit("::");
        let method = parts.next().unwrap_or_default();
        if parts.next() != Some("mem") {
            return Ok(None);
        }
        match method {
            "take" => {
                let place = strip_reference(arg(args, 0, call)?);
                let (text, ty) = Runtime::expr(emitter_ref, place)?;
                let default = Runtime::mem_default_rt(ty, call.span())?;
                let taken = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {taken} = {text}"));
                Runtime::write_mem_place_rt(emitter_ref, place, &default)?;
                Ok(Some((taken, ty)))
            }
            "replace" => {
                let place = strip_reference(arg(args, 0, call)?);
                let (new_text, _) =
                    Runtime::expr(emitter_ref, arg(args, 1, call)?)?;
                let (text, ty) = Runtime::expr(emitter_ref, place)?;
                let old = Runtime::temp(emitter_ref);
                Runtime::line(emitter_ref, &format!("local {old} = {text}"));
                Runtime::write_mem_place_rt(emitter_ref, place, &new_text)?;
                Ok(Some((old, ty)))
            }
            "swap" => {
                let first = strip_reference(arg(args, 0, call)?);
                let second = strip_reference(arg(args, 1, call)?);
                let (first_text, _) = Runtime::expr(emitter_ref, first)?;
                let (second_text, _) = Runtime::expr(emitter_ref, second)?;
                let first_temp = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {first_temp} = {first_text}"),
                );
                let second_temp = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {second_temp} = {second_text}"),
                );
                Runtime::write_mem_place_rt(emitter_ref, first, &second_temp)?;
                Runtime::write_mem_place_rt(emitter_ref, second, &first_temp)?;
                Ok(Some((String::new(), Ty::VOID)))
            }
            _ => Ok(None),
        }
    }

    pub(crate) fn write_mem_place_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &Expr,
        value: &str,
    ) -> Result<(), Error> {
        let mut is_local = false;
        let target = Runtime::assign_target(emitter_ref, place, &mut is_local)?;
        Runtime::line(emitter_ref, &format!("{target} = {value}"));
        Runtime::clear_present_target(emitter_ref, place);
        if let Some(root) = place_root(place) {
            Runtime::invalidate_literal_json_props(emitter_ref, &root);
        }
        Ok(())
    }

    pub(crate) fn mem_default_rt(
        ty: Ty,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        if ty.optional {
            return Ok("nil".to_owned());
        }
        ty.default_literal().map(str::to_owned).ok_or_else(|| {
            Error::at(
                span,
                "`std::mem::take` needs a place whose default value is known in Luau; this type has none",
            )
        })
    }

    /// `Self::method(...)` inside an impl, rewritten with the impl class
    /// `associated_call` resolves methods by.
    pub(crate) fn self_associated_call_rt<'emitter>(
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
        if segments.len() != 2 || segments[0] != "Self" {
            return Ok(None);
        }
        let Some(class) = emitter_ref.self_class.clone() else {
            return Ok(None);
        };
        let method = &segments[1];
        let path: syn::Path = syn::parse_str(&format!("{class}::{method}"))
            .map_err(|error| {
                Error::at(
                    call.span(),
                    format!("invalid associated path: {error}"),
                )
            })?;
        let mut synthetic = call.clone();
        *synthetic.func = Expr::Path(syn::ExprPath {
            attrs: Vec::new(),
            qself: None,
            path,
        });
        Runtime::associated_call(emitter_ref, &synthetic, args)
    }

    /// Whether an expression builds a struct value anywhere inside it. A
    /// struct literal has no provable field order in a Luau table, so the
    /// pretty printer rejects it instead of sorting its keys.
    pub(crate) fn contains_struct_literal_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Struct(_) => true,
            Expr::Array(array) => array.elems.iter().any(|item| {
                Runtime::contains_struct_literal_rt(emitter_ref, item)
            }),
            Expr::Tuple(tuple) => tuple.elems.iter().any(|item| {
                Runtime::contains_struct_literal_rt(emitter_ref, item)
            }),
            Expr::Macro(mac) => {
                macro_name(mac) == "vec"
                    && parse_vec(mac).is_ok_and(|items| {
                        items.iter().any(|item| {
                            Runtime::contains_struct_literal_rt(
                                emitter_ref,
                                item,
                            )
                        })
                    })
            }
            Expr::Call(call) => call.args.iter().any(|item| {
                Runtime::contains_struct_literal_rt(emitter_ref, item)
            }),
            Expr::MethodCall(call) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &call.receiver)
                    || call.args.iter().any(|item| {
                        Runtime::contains_struct_literal_rt(emitter_ref, item)
                    })
            }
            Expr::Try(item) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &item.expr)
            }
            Expr::Cast(cast) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &cast.expr)
            }
            Expr::Paren(paren) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &group.expr)
            }
            Expr::If(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.cond)
                    || Runtime::contains_struct_literal_in_block_rt(
                        emitter_ref,
                        &run.then_branch,
                    )
                    || run.else_branch.as_ref().is_some_and(|(_, branch)| {
                        Runtime::contains_struct_literal_rt(emitter_ref, branch)
                    })
            }
            Expr::Match(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.expr)
                    || run.arms.iter().any(|arm| {
                        Runtime::contains_struct_literal_rt(
                            emitter_ref,
                            &arm.body,
                        )
                    })
            }
            Expr::Block(block) => Runtime::contains_struct_literal_in_block_rt(
                emitter_ref,
                &block.block,
            ),
            Expr::Loop(run) => Runtime::contains_struct_literal_in_block_rt(
                emitter_ref,
                &run.body,
            ),
            Expr::While(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.cond)
                    || Runtime::contains_struct_literal_in_block_rt(
                        emitter_ref,
                        &run.body,
                    )
            }
            Expr::ForLoop(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.expr)
                    || Runtime::contains_struct_literal_in_block_rt(
                        emitter_ref,
                        &run.body,
                    )
            }
            Expr::Assign(assign) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &assign.left)
                    || Runtime::contains_struct_literal_rt(
                        emitter_ref,
                        &assign.right,
                    )
            }
            Expr::Binary(binary) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &binary.left)
                    || Runtime::contains_struct_literal_rt(
                        emitter_ref,
                        &binary.right,
                    )
            }
            Expr::Unary(unary) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &unary.expr)
            }
            Expr::Index(index) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &index.expr)
                    || Runtime::contains_struct_literal_rt(
                        emitter_ref,
                        &index.index,
                    )
            }
            Expr::Field(field) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &field.base)
            }
            Expr::Range(range) => {
                range.start.as_ref().is_some_and(|start| {
                    Runtime::contains_struct_literal_rt(emitter_ref, start)
                }) || range.end.as_ref().is_some_and(|end| {
                    Runtime::contains_struct_literal_rt(emitter_ref, end)
                })
            }
            Expr::Repeat(repeat) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &repeat.expr)
            }
            Expr::Return(run) => run.expr.as_ref().is_some_and(|value| {
                Runtime::contains_struct_literal_rt(emitter_ref, value)
            }),
            Expr::Break(run) => run.expr.as_ref().is_some_and(|value| {
                Runtime::contains_struct_literal_rt(emitter_ref, value)
            }),
            Expr::Let(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.expr)
            }
            Expr::Closure(closure) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &closure.body)
            }
            Expr::Await(run) => {
                Runtime::contains_struct_literal_rt(emitter_ref, &run.base)
            }
            Expr::Async(run) => Runtime::contains_struct_literal_in_block_rt(
                emitter_ref,
                &run.block,
            ),
            _ => false,
        }
    }

    pub(crate) fn contains_struct_literal_in_block_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        block: &syn::Block,
    ) -> bool {
        block.stmts.iter().any(|stmt| match stmt {
            Stmt::Local(local) => local.init.as_ref().is_some_and(|init| {
                Runtime::contains_struct_literal_rt(emitter_ref, &init.expr)
            }),
            Stmt::Expr(expr, _) => {
                Runtime::contains_struct_literal_rt(emitter_ref, expr)
            }
            Stmt::Item(_) | Stmt::Macro(_) => false,
        })
    }

    /// Lowers one allowlisted pure crate call into the strict script.
    pub(crate) fn pure_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        name: &str,
        args: &[&Expr],
    ) -> Result<(String, Ty), Error> {
        let pure = crate::pure::call(name).ok_or_else(|| {
            Error::at(
                call.span(),
                format!("`{name}` is not an allowed pure call"),
            )
        })?;
        if args.len() != pure.arity {
            return Err(Error::at(
                call.span(),
                format!("`{name}` takes {} argument(s)", pure.arity),
            ));
        }
        match pure.lowering {
            crate::pure::Lowering::EmptyMap => Ok(("{}".to_owned(), Ty::TABLE)),
            crate::pure::Lowering::JsonEncode => {
                let argument = args[0];
                let (value, value_ty) = Runtime::expr(emitter_ref, argument)?;
                if value_ty.result {
                    return Err(Error::at(
                        call.span(),
                        format!(
                            "`{name}` needs a finished value, and a `Result` still carries its error branch; unwrap it first"
                        ),
                    ));
                }
                if Runtime::strict(emitter_ref)
                    && (value_ty.base == Base::Bytes
                        || value_ty.bytes
                        || Runtime::carries_bytes(emitter_ref, argument))
                {
                    return Err(Error::at(
                        call.span(),
                        "Bytes cannot be JSON encoded without UTF-8 validation; convert to Utf8Text first",
                    ));
                }
                Ok((
                    format!("noctalia.json.encode({value})"),
                    Ty::result(Base::Bytes),
                ))
            }
            crate::pure::Lowering::JsonDecode => {
                let text = Runtime::byte_string(emitter_ref, args[0])?.0;
                let base = json_parse_base(call)?;
                if matches!(base, Base::Bytes | Base::Text) {
                    return Ok((
                        format!(
                            "(function(__value) if type(__value) ~= \"string\" then return nil, \"expected a JSON string\" end return __value end)(noctalia.json.decode({text}))"
                        ),
                        Ty::result(base),
                    ));
                }
                Ok((format!("noctalia.json.decode({text})"), Ty::result(base)))
            }
            crate::pure::Lowering::Identity => {
                let (text, ty) = Runtime::expr(emitter_ref, args[0])?;
                if ty.result {
                    return Err(Error::at(
                        call.span(),
                        format!(
                            "`{name}` needs a finished value, and a `Result` still carries its error branch; unwrap it first"
                        ),
                    ));
                }
                if ty.null || ty.optional {
                    return Err(Error::at(
                        call.span(),
                        format!(
                            "`{name}` cannot carry a JSON null or optional value into strict Luau; omit the key instead"
                        ),
                    ));
                }
                if !matches!(
                    ty.base,
                    Base::Str
                        | Base::Path
                        | Base::Int
                        | Base::Float
                        | Base::Bool
                ) {
                    return Err(Error::at(
                        call.span(),
                        format!(
                            "`{name}` needs a JSON-shaped scalar; a container can hide a JSON null"
                        ),
                    ));
                }
                Ok((text, Ty::result(Base::Value)))
            }
            crate::pure::Lowering::Helper(helper) => {
                emitter_ref.uses_pure.insert(helper);
                match helper {
                    crate::pure::Helper::HexEncode => {
                        let bytes =
                            Runtime::byte_string(emitter_ref, args[0])?.0;
                        Ok((format!("{}({bytes})", helper.name()), Ty::STR))
                    }
                    crate::pure::Helper::HexDecode => {
                        let text = Runtime::expr(emitter_ref, args[0])?.0;
                        Ok((format!("{}({text})", helper.name()), Ty::BYTES))
                    }
                    crate::pure::Helper::JsonPretty => {
                        let argument = args[0];
                        let (value, value_ty) =
                            Runtime::expr(emitter_ref, argument)?;
                        if value_ty.result {
                            return Err(Error::at(
                                call.span(),
                                format!(
                                    "`{name}` needs a finished value, and a `Result` still carries its error branch; unwrap it first"
                                ),
                            ));
                        }
                        if Runtime::strict(emitter_ref)
                            && (value_ty.base == Base::Bytes
                                || value_ty.bytes
                                || Runtime::carries_bytes(
                                    emitter_ref,
                                    argument,
                                ))
                        {
                            return Err(Error::at(
                                call.span(),
                                "Bytes cannot be JSON encoded without UTF-8 validation; convert to Utf8Text first",
                            ));
                        }
                        if Runtime::contains_struct_literal_rt(
                            emitter_ref,
                            argument,
                        ) {
                            return Err(Error::at(
                                call.span(),
                                format!(
                                    "`{name}` cannot pretty print a struct literal because struct field order has no Luau table order; convert to a serde_json::Value first"
                                ),
                            ));
                        }
                        Ok((
                            format!("{}({value})", helper.name()),
                            Ty::result(Base::Str),
                        ))
                    }
                    crate::pure::Helper::Memchr => {
                        let (needle, needle_ty) =
                            Runtime::expr(emitter_ref, args[0])?;
                        if needle_ty.base != Base::Int || needle_ty.result {
                            return Err(Error::at(
                                call.span(),
                                format!("`{name}` needs a byte needle"),
                            ));
                        }
                        let bytes = match strip_reference(args[1]) {
                            Expr::Lit(literal) => match &literal.lit {
                                syn::Lit::ByteStr(value) => {
                                    let raw = value.value();
                                    if raw.is_empty() {
                                        "\"\"".to_owned()
                                    } else {
                                        format!(
                                            "string.char({})",
                                            raw.iter()
                                                .map(u8::to_string)
                                                .collect::<Vec<_>>()
                                                .join(", ")
                                        )
                                    }
                                }
                                _ => {
                                    Runtime::byte_string(emitter_ref, args[1])?
                                        .0
                                }
                            },
                            _ => Runtime::byte_string(emitter_ref, args[1])?.0,
                        };
                        Ok((
                            format!("{}({needle}, {bytes})", helper.name()),
                            Ty::OPT_INT,
                        ))
                    }
                }
            }
        }
    }

    /// A real callback value for strict emit.
    ///
    /// `ui::callback(id)` becomes a closure that forwards its arguments to the
    /// host-callback body, and `ui::call(name)` becomes the name of the plugin
    /// global emitted for that action. A dynamic action name becomes a
    /// closure that forwards to the shared action dispatcher.
    pub(crate) fn strict_ui_marker_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        variant: &str,
        argument: &Expr,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        match variant {
            "callback" => {
                if !emitter_ref.has_host_callback {
                    return Err(Error::at(
                        span,
                        "ui::callback needs a host_callback branch in strict mode",
                    ));
                }
                let (id, id_ty) = Runtime::expr(emitter_ref, argument)?;
                if id_ty.base == Base::Bytes
                    || id_ty.bytes
                    || Runtime::carries_bytes(emitter_ref, argument)
                {
                    return Err(Error::at(
                        argument.span(),
                        "Bytes cannot be placed in json!; convert to Utf8Text first",
                    ));
                }
                emitter_ref.uses_callback_dispatch = true;
                Ok((strict::closure(strict::CALLBACK_DISPATCH, &id), Ty::VALUE))
            }
            "call" => {
                if !emitter_ref.has_action {
                    return Err(Error::at(
                        span,
                        "ui::call needs an action branch in strict mode",
                    ));
                }
                if let Some(name) = literal_string(argument) {
                    emitter_ref.actions.insert(name.clone());
                    let global = strict::action_global(&name);
                    return Ok((format!("\"{global}\""), Ty::VALUE));
                }
                let (name, name_ty) = Runtime::expr(emitter_ref, argument)?;
                if name_ty.base == Base::Bytes
                    || name_ty.bytes
                    || Runtime::carries_bytes(emitter_ref, argument)
                {
                    return Err(Error::at(
                        argument.span(),
                        "Bytes cannot be placed in json!; convert to Utf8Text first",
                    ));
                }
                emitter_ref.uses_action_dispatch = true;
                Ok((strict::closure(strict::ACTION_DISPATCH, &name), Ty::VALUE))
            }
            _ => Err(Error::at(span, "unknown ui marker")),
        }
    }

    pub(crate) fn ui_node_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        kind: &str,
    ) -> Result<(String, Ty), Error> {
        let args = call.args.iter().collect::<Vec<_>>();
        let props = match args.first() {
            Some(expr) => Runtime::props_arg(emitter_ref, expr)?,
            None => ("{}".to_owned(), Ty::TABLE),
        };
        let props = if Runtime::strict(emitter_ref) {
            Runtime::hold_props(emitter_ref, props)
        } else {
            props
        };
        let children = match args.get(1) {
            Some(expr) => {
                let expr = strip_reference(expr);
                if let Expr::Call(vec) = expr
                    && is_vec_new(vec)
                {
                    "{}".to_owned()
                } else if let Expr::Macro(mac) = expr
                    && macro_name(mac) == "vec"
                {
                    let items = parse_vec(mac)?;
                    Runtime::list(emitter_ref, &items)?.0
                } else {
                    Runtime::expr(emitter_ref, expr)?.0
                }
            }
            None => "{}".to_owned(),
        };
        Runtime::ui_node_call(emitter_ref, kind, props, children, call.span())
    }
}

pub(super) fn ui_constructor(name: &str, strict: bool) -> Option<&'static str> {
    let variant = qualified_variant(name, "ui")?;
    if strict {
        return strict::node_member(variant);
    }
    // Auto and off keep the constructors the bridge already lowered, so a
    // crate helper that shares a node name is not captured by this table.
    match variant {
        "column" => Some("column"),
        "row" => Some("row"),
        "scroll" => Some("scroll"),
        "label" => Some("label"),
        "button" => Some("button"),
        "input" => Some("input"),
        "progress" => Some("progress"),
        _ => None,
    }
}

/// The marker key for `ui::call` and `ui::callback`.
fn ui_marker(variant: &str) -> Option<&'static str> {
    match variant {
        "call" => Some("__call"),
        "callback" => Some("__host_callback"),
        _ => None,
    }
}

/// A string literal, optionally behind a reference.
pub(super) fn literal_string(expr: &Expr) -> Option<String> {
    let expr = strip_reference(expr);
    let Expr::Lit(ExprLit {
        lit: Lit::Str(value),
        ..
    }) = expr
    else {
        return None;
    };
    Some(value.value())
}

impl Runtime {
    /// A `unwrap_or_else` fallback, which may be `Default::default` itself.
    pub(crate) fn fallback_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        ty: Ty,
    ) -> Result<(String, Ty), Error> {
        if is_default_path(expr) {
            let ty = Ty::new(ty.base);
            let literal = ty
                .default_literal()
                .ok_or_else(|| bare_default_error(expr.span()))?;
            return Ok((literal.to_owned(), ty));
        }
        Runtime::invoke_arg(emitter_ref, expr, &[])
    }

    /// Inlines a crate function used as a callback value, such as
    /// `map(lua_text)` or `unwrap_or_else(default_snapshot)`.
    pub(crate) fn function_reference_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        values: &[String],
    ) -> Result<OptionalValue, Error> {
        if let Some(value) =
            Runtime::default_reference_rt(emitter_ref, expr, values)?
        {
            return Ok(Some(value));
        }
        let Expr::Path(path) = strip_reference(expr) else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        let Some(resolved) =
            emitter_ref.program.resolve(&emitter_ref.module, &segments)
        else {
            return Ok(None);
        };
        let helper = Helper {
            module: resolved.module.clone(),
            name: segments.join("::"),
            function: resolved.function.clone(),
            class: None,
        };
        let local = Runtime::local_helper_name(emitter_ref, &helper);
        let params = typed_args(&helper.function);
        if params.len() != values.len() {
            return Err(Error::at(
                expr.span(),
                format!(
                    "`{}` takes {} arguments but {} were passed",
                    helper.name,
                    params.len(),
                    values.len()
                ),
            ));
        }
        if let Some(name) = local {
            let ty = match return_kind(&helper.function)? {
                Returns::Value(ty) => ty,
                Returns::VecOps | Returns::Ops | Returns::Unit => Ty::VALUE,
            };
            if ty.base == Base::Value
                && emitter_ref
                    .helper_null
                    .contains(&format!("{}::{}", helper.module, helper.name))
            {
                return Err(Error::at(
                    expr.span(),
                    "a helper that can return json null cannot be passed to an `Option` callback: the value would become `nil` and read as `None`; guard the value with `is_null()` before the callback",
                ));
            }
            return Ok(Some((format!("{name}({})", values.join(", ")), ty)));
        }
        let mut bindings = Vec::new();
        for ((pattern, _), value) in params.iter().zip(values) {
            let Pat::Ident(pattern) = pattern else {
                return Err(Error::at(
                    expr.span(),
                    "helper parameters must be plain identifiers",
                ));
            };
            bindings.push(Binding::Local {
                width: None,
                name: pattern.ident.to_string(),
                text: value.clone(),
                ty: Ty::VALUE,
                container: StaticKind::Value,
                place: false,
                silent: false,
            });
        }
        Runtime::inline_resolved(
            emitter_ref,
            helper,
            Inline::Value,
            expr.span(),
            bindings,
        )
    }

    pub(crate) fn call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
    ) -> Result<(String, Ty), Error> {
        if let Some(id) = typed_handle_call(
            call,
            TypedHandle::Callback,
            emitter_ref.program,
            &emitter_ref.module,
        ) {
            let quoted = crate::quote(&id);
            if Runtime::strict(emitter_ref) {
                if !emitter_ref.has_host_callback {
                    return Err(Error::at(
                        call.span(),
                        "a typed callback needs a host_callback branch in strict mode",
                    ));
                }
                emitter_ref.uses_callback_dispatch = true;
                return Ok((
                    strict::closure(strict::CALLBACK_DISPATCH, &quoted),
                    Ty::VALUE,
                ));
            }
            return Ok((
                format!("{{ __host_callback = {quoted} }}"),
                Ty::VALUE,
            ));
        }
        if let Some(name) = typed_handle_call(
            call,
            TypedHandle::Action,
            emitter_ref.program,
            &emitter_ref.module,
        ) {
            let quoted = crate::quote(&name);
            if Runtime::strict(emitter_ref) {
                if !emitter_ref.has_action {
                    return Err(Error::at(
                        call.span(),
                        "a typed action needs an action branch in strict mode",
                    ));
                }
                let global = strict::action_global(&name);
                emitter_ref.actions.insert(name);
                return Ok((format!("\"{global}\""), Ty::VALUE));
            }
            return Ok((format!("{{ __call = {quoted} }}"), Ty::VALUE));
        }
        let args = call.args.iter().collect::<Vec<_>>();
        if let Some(value) = Runtime::config_from_ctx(emitter_ref, call, &args)?
        {
            return Ok(value);
        }
        if let Some(name) = path_last_name(&call.func) {
            if !name.contains("::")
                && Runtime::lookup(emitter_ref, &name).is_some()
                && !Runtime::is_ctx_expr(emitter_ref, &call.func)
            {
                let mut values = Vec::new();
                for argument in &args {
                    // A by-value or `&mut` argument aliases the caller's
                    // table inside the callee. A shared reference stays live.
                    let shared = is_shared_reference(argument);
                    if !shared
                        && let Some(source) =
                            path_ident(strip_reference(argument))
                    {
                        Runtime::invalidate_literal_json_props(
                            emitter_ref,
                            &source,
                        );
                    }
                    values.push(Runtime::expr(emitter_ref, argument)?.0);
                }
                return Ok((
                    format!("{name}({})", values.join(", ")),
                    Ty::VALUE,
                ));
            }
            if emitter_ref
                .program
                .tuple_struct_len(&emitter_ref.module, &name)
                == Some(args.len())
            {
                let mut values = Vec::new();
                let mut shapes = Vec::new();
                let mut all_bytes = true;
                let mut any_bytes = false;
                for argument in &args {
                    let (text, ty) = Runtime::expr(emitter_ref, argument)?;
                    all_bytes = all_bytes && ty.base == Base::Bytes;
                    any_bytes = any_bytes || ty.base == Base::Bytes || ty.bytes;
                    shapes.push(TupleShape::Leaf(ty));
                    values.push(text);
                }
                let text = format!("{{ {} }}", values.join(", "));
                emitter_ref.tuple_expr_shapes.insert(text.clone(), shapes);
                let ty = Ty {
                    element: all_bytes.then_some(Base::Bytes),
                    bytes: any_bytes,
                    ..Ty::VALUE
                };
                return Ok((text, ty));
            }
            if Runtime::strict(emitter_ref)
                && args.len() == 1
                && (name.ends_with("::ByteBuf::new")
                    || name.ends_with("::ByteBuf::from"))
            {
                return Runtime::byte_text_arg_rt(
                    emitter_ref,
                    arg(&args, 0, call)?,
                );
            }
            if Runtime::strict(emitter_ref)
                && args.len() == 1
                && (name.ends_with("::Bytes::new")
                    || name.ends_with("::Bytes::from"))
            {
                return Runtime::byte_text_arg_rt(
                    emitter_ref,
                    arg(&args, 0, call)?,
                );
            }
            if let Some(value) =
                Runtime::mem_place_call_rt(emitter_ref, call, &name, &args)?
            {
                return Ok(value);
            }
            match name.as_str() {
                name @ ("Some" | "Option::Some")
                    if name == "Some" || Runtime::strict(emitter_ref) =>
                {
                    let (text, mut ty) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    if Runtime::strict(emitter_ref) {
                        ty.optional = true;
                        ty.absent = false;
                    }
                    return Ok((text, ty));
                }
                "drop" => {
                    let _ = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    return Ok((String::new(), Ty::VOID));
                }
                "String::new" => return Ok(("\"\"".to_owned(), Ty::STR)),
                "Default::default" => {
                    return Err(bare_default_error(call.span()));
                }
                "Vec::new" | "VecDeque::new" => {
                    return Ok((empty_array(), Ty::LIST));
                }
                "Vec::with_capacity" | "VecDeque::with_capacity" => {
                    return Ok(("{}".to_owned(), Ty::LIST));
                }
                "String::with_capacity" => {
                    return Ok(("\"\"".to_owned(), Ty::STR));
                }
                "std::cmp::max" | "cmp::max" => {
                    let left =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                    let right =
                        Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                    return Ok((
                        format!("math.max({left}, {right})"),
                        Ty::VALUE,
                    ));
                }
                "std::cmp::min" | "cmp::min" => {
                    let left =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                    let right =
                        Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                    return Ok((
                        format!("math.min({left}, {right})"),
                        Ty::VALUE,
                    ));
                }
                "SystemTime::now" => {
                    return Ok(("noctalia.nowMs()".to_owned(), Ty::INT));
                }
                "ByteBuf::new" | "ByteBuf::from"
                    if Runtime::strict(emitter_ref) && args.len() == 1 =>
                {
                    return Runtime::byte_string(
                        emitter_ref,
                        arg(&args, 0, call)?,
                    );
                }
                "Bytes::new" | "Bytes::from" if args.len() == 1 => {
                    return Runtime::byte_string(
                        emitter_ref,
                        arg(&args, 0, call)?,
                    );
                }
                "Utf8Text::new" | "Utf8Text::from" if args.len() == 1 => {
                    return Runtime::utf8_text_rt(
                        emitter_ref,
                        arg(&args, 0, call)?,
                        call,
                        false,
                    );
                }
                "Utf8Text::from_bytes" | "Utf8Text::try_from"
                    if args.len() == 1 =>
                {
                    return Runtime::utf8_text_rt(
                        emitter_ref,
                        arg(&args, 0, call)?,
                        call,
                        true,
                    );
                }
                kind if matches!(
                    kind.rsplit("::").nth(1),
                    Some(
                        "AtomicBool"
                            | "AtomicI8"
                            | "AtomicI16"
                            | "AtomicI32"
                            | "AtomicI64"
                            | "AtomicIsize"
                            | "AtomicU8"
                            | "AtomicU16"
                            | "AtomicU32"
                            | "AtomicU64"
                            | "AtomicUsize"
                    )
                ) && kind.ends_with("::new")
                    && args.len() == 1 =>
                {
                    return Runtime::expr(emitter_ref, arg(&args, 0, call)?);
                }
                kind if kind.rsplit("::").nth(1) == Some("char")
                    && kind.ends_with("::from_u32")
                    && args.len() == 1 =>
                {
                    let (text, _) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    return Ok((
                        format!(
                            "(function(__cp) if __cp == nil or __cp ~= math.floor(__cp) or __cp < 0 or __cp > 1114111 or (__cp >= 55296 and __cp <= 57343) then return nil end return utf8.char(__cp) end)({text})"
                        ),
                        Ty::opt(Base::Str),
                    ));
                }
                kind if kind.rsplit("::").nth(1) == Some("char")
                    && kind.ends_with("::from_digit")
                    && args.len() == 2 =>
                {
                    let (digit, _) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    let (radix, _) =
                        Runtime::expr(emitter_ref, arg(&args, 1, call)?)?;
                    return Ok((
                        format!(
                            "(function(__digit, __radix) if __digit == nil or __radix == nil or __digit ~= math.floor(__digit) or __radix ~= math.floor(__radix) or __radix < 2 or __radix > 36 or __digit < 0 or __digit >= __radix then return nil end if __digit < 10 then return string.char(48 + __digit) end return string.char(87 + __digit) end)({digit}, {radix})"
                        ),
                        Ty::opt(Base::Str),
                    ));
                }
                kind if kind.rsplit("::").nth(1) == Some("String")
                    && kind.ends_with("::from_utf8")
                    && args.len() == 1 =>
                {
                    let text = Runtime::byte_string(
                        emitter_ref,
                        arg(&args, 0, call)?,
                    )?
                    .0;
                    emitter_ref.uses_utf8_check = true;
                    return Ok((
                        format!("__check_utf8({text})"),
                        Ty::result(Base::Str),
                    ));
                }
                "Err" => {
                    return Err(Error::at(
                        call.span(),
                        "`Err` outside a return or tail position is not supported by the Luau compiler",
                    ));
                }
                kind if (kind == "std::process::id"
                    || kind == "process::id")
                    && !Runtime::resolves_crate_function_rt(
                        emitter_ref,
                        call,
                    ) =>
                {
                    return Err(Error::at(
                        call.span(),
                        "`std::process::id` has no API 57 member; the host does not expose a process id",
                    ));
                }
                _ => {}
            }
            if args.len() == 1
                && let Some(name) = path_last_name(&call.func)
                && emitter_ref.program.is_newtype(&emitter_ref.module, &name)
            {
                let value = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                emitter_ref.pending_class = Some(name.to_owned());
                return Ok((value, Ty::VALUE));
            }
            if let Some(value) =
                Runtime::fs_call_rt(emitter_ref, call, &name, &args)?
            {
                return Ok(value);
            }
            let identity = name.ends_with("::try_from")
                || name.ends_with("::from_utf8_lossy")
                || name.ends_with("::from")
                || name.ends_with("::Borrowed")
                || name.ends_with("::uninit")
                || name == "serde_json::from_value"
                || name.ends_with("Value::Object")
                || name.ends_with("Value::Array")
                || name.ends_with("Value::String")
                || name.ends_with("Value::Bool")
                || name.ends_with("Value::Number")
                || name == "Arc::new";
            if identity && args.len() == 1 {
                let text = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                return Ok((text, Ty::VALUE));
            }
            if name == "env::var" || name == "std::env::var" {
                let key = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                return Ok((format!("noctalia.getenv({key})"), Ty::OPT_STR));
            }
            if (name == "env::args" || name == "std::env::args")
                && !Runtime::resolves_crate_function_rt(emitter_ref, call)
            {
                if !args.is_empty() {
                    return Err(Error::at(
                        call.span(),
                        "`std::env::args` takes no arguments",
                    ));
                }
                return Ok((empty_array(), Ty::STRING_LIST));
            }
            if (name == "env::args_os" || name == "std::env::args_os")
                && !Runtime::resolves_crate_function_rt(emitter_ref, call)
            {
                return Err(Error::at(
                    call.span(),
                    "`std::env::args_os` yields OsString values with no Luau equivalent; use `std::env::args`",
                ));
            }
            if name == "var_os"
                && !Runtime::resolves_crate_function_rt(emitter_ref, call)
            {
                if args.len() != 1 {
                    return Err(Error::at(
                        call.span(),
                        "`std::env::var_os` takes one argument",
                    ));
                }
                let key = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                return Ok((format!("noctalia.getenv({key})"), Ty::OPT_PATH));
            }
            if name.ends_with("Number::from_f64") && args.len() == 1 {
                let value = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                return Ok((
                    format!(
                        "(function() local __value = {value}; if __value == __value and __value ~= math.huge and __value ~= -math.huge then return __value end end)()"
                    ),
                    Ty::OPT_FLOAT,
                ));
            }
            if Runtime::strict(emitter_ref)
                && crate::pure::call(&name).is_some()
                && !Runtime::resolves_crate_function_rt(emitter_ref, call)
            {
                return Runtime::pure_call_rt(emitter_ref, call, &name, &args);
            }
            if let Some(class) = name.strip_suffix("::default")
                && class != "Default"
            {
                let class = if class == "Self" {
                    emitter_ref
                        .self_class
                        .clone()
                        .unwrap_or_else(|| class.to_owned())
                } else {
                    class.to_owned()
                };
                let ty: Type = syn::parse_str(&class).map_err(|error| {
                    Error::at(
                        call.span(),
                        format!("invalid default type: {error}"),
                    )
                })?;
                if let Some((module, function)) = emitter_ref
                    .program
                    .resolve_method(&emitter_ref.module, &class, "default")
                {
                    let helper = Helper {
                        module,
                        name: format!("{class}::default"),
                        function: function.clone(),
                        class: Some(class.to_owned()),
                    };
                    let value = Runtime::inline_resolved(
                        emitter_ref,
                        helper,
                        Inline::Value,
                        call.span(),
                        Vec::new(),
                    )?;
                    return value.ok_or_else(|| {
                        Error::at(call.span(), "helper did not produce a value")
                    });
                }
                return Ok((
                    Runtime::default_value(emitter_ref, &ty, call.span())?,
                    Ty::VALUE,
                ));
            }
            if name == "from_str" || name == "serde_json::from_str" {
                let text = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let base = json_parse_base(call)?;
                if matches!(base, Base::Bytes | Base::Text) {
                    return Ok((
                        format!(
                            "(function(__value) if type(__value) ~= \"string\" then return nil, \"expected a JSON string\" end return __value end)(json.decode({text}))"
                        ),
                        Ty::result(base),
                    ));
                }
                return Ok((format!("json.decode({text})"), Ty::result(base)));
            }
            if name == "serde_json::to_string" {
                let argument = arg(&args, 0, call)?;
                let (text, value_ty) = Runtime::expr(emitter_ref, argument)?;
                if Runtime::strict(emitter_ref)
                    && (value_ty.base == Base::Bytes
                        || value_ty.bytes
                        || Runtime::carries_bytes(emitter_ref, argument))
                {
                    return Err(Error::at(
                        call.span(),
                        "Bytes cannot be JSON encoded without UTF-8 validation; convert to Utf8Text first",
                    ));
                }
                return Ok((format!("(json.encode({text}))"), Ty::STR));
            }
            if matches!(name.rsplit("::").next(), Some("from_iter"))
                && args.len() == 1
            {
                let list = arg(&args, 0, call)?;
                let Expr::Array(items) = strip_reference(list) else {
                    return Err(Error::at(
                        call.span(),
                        "from_iter() needs an array literal of pairs",
                    ));
                };
                if items
                    .elems
                    .iter()
                    .any(|item| !matches!(item, Expr::Tuple(tuple) if tuple.elems.len() == 2))
                {
                    return Err(Error::at(
                        call.span(),
                        "from_iter() needs an array literal of pairs",
                    ));
                }
                let list = Runtime::expr(emitter_ref, list)?.0;
                return Ok((
                    format!(
                        "(function() local __map = {{}} for _, __pair in ipairs({list}) do __map[__pair[1]] = __pair[2] end return __map end)()"
                    ),
                    Ty::TABLE,
                ));
            }
            if name.ends_with("::from_str_radix") {
                let text = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let radix = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                return Ok((
                    format!("tonumber({text}, {radix})"),
                    Ty::result(Base::Int),
                ));
            }
            if let Some(variant) = qualified_variant(&name, "ui")
                && let Some(builder) = ui_marker(variant)
            {
                let argument = arg(&args, 0, call)?;
                if Runtime::strict(emitter_ref) {
                    return Runtime::strict_ui_marker_rt(
                        emitter_ref,
                        variant,
                        argument,
                        call.span(),
                    );
                }
                let value = Runtime::expr(emitter_ref, argument)?.0;
                return Ok((format!("{{ {builder} = {value} }}"), Ty::VALUE));
            }
            let variant_segments = match &*call.func {
                Expr::Path(path) => path_segments(&path.path),
                _ => None,
            };
            if let Some(segments) = variant_segments
                && let Some((variant, arity)) = emitter_ref
                    .program
                    .tuple_variant(&emitter_ref.module, &segments)
                && arity == args.len()
            {
                let mut values = vec![quote(&variant)];
                for argument in &args {
                    values.push(Runtime::expr(emitter_ref, argument)?.0);
                }
                return Ok((format!("{{ {} }}", values.join(", ")), Ty::VALUE));
            }
            if let Some(value) =
                Runtime::std_constructor(emitter_ref, call, &args)?
            {
                return Ok(value);
            }
            if let Some(kind) =
                ui_constructor(&name, Runtime::strict(emitter_ref))
            {
                return Runtime::ui_node_rt(emitter_ref, call, kind);
            }
            if Runtime::is_library_props_new(emitter_ref, &name)
                && args.is_empty()
            {
                return Runtime::props_new(emitter_ref);
            }
            if name == "Props::new"
                && emitter_ref
                    .program
                    .binds_renamed_type(&emitter_ref.module, "Props")
            {
                return Err(Error::at(
                    call.span(),
                    "a crate type imported as `Props` cannot be called as Props::new; use its own name",
                ));
            }
            if let Some(value) =
                Runtime::self_associated_call_rt(emitter_ref, call, &args)?
            {
                return Ok(value);
            }
            if let Some(value) =
                Runtime::associated_call(emitter_ref, call, &args)?
            {
                return Ok(value);
            }
            if name == "Props::new" {
                return Err(Error::at(
                    call.span(),
                    "Props::new needs `use noctalia_rs::Props` or a crate `Props` in scope; the binding could not be resolved",
                ));
            }
            if let Some(op) = op_constructor(&name) {
                Runtime::op_call(emitter_ref, call, &op)?;
                return Ok((String::new(), Ty::VOID));
            }
            if name == "Op::query" && Runtime::strict(emitter_ref) {
                return Err(Error::at(
                    call.span(),
                    "strict op `query` can only be pushed or returned as an Op",
                ));
            }
            if let Some(op) = unsupported_op(&name) {
                return Err(Error::at(call.span(), op));
            }
        }
        if let Some(value) =
            Runtime::inline_call(emitter_ref, call, Inline::Value)?
        {
            return Ok(value);
        }
        let label = path_last_name(&call.func).unwrap_or_default();
        if Runtime::strict(emitter_ref) && crate::pure::allowlisted(&label) {
            return Err(Error::at(
                call.span(),
                format!(
                    "call to `{label}` is not in the strict pure-crate allowlist; only calls with an exact Luau lowering can run without a helper"
                ),
            ));
        }
        Err(Error::at(
            call.span(),
            format!(
                "call to `{label}` is not supported by the Luau compiler: no function in the crate matches, and only ops, ui constructors and a small set of std calls are supported"
            ),
        ))
    }

    /// A byte string for a strict `ByteBuf`.
    ///
    /// A byte array becomes `string.char(...)` so it stays a Lua string. Any
    /// other expression (a `String`, `&str`, or a value already carrying
    /// bytes) is used as is. Literal elements outside `0..=255` fail here
    /// Whether an expression can carry raw bytes into a JSON encoder.
    ///
    /// Only aggregates are inspected, plus a direct byte constructor. A call,
    /// method result or arithmetic expression is judged by its own emitted
    /// type at the boundary, so `Bytes::new(..).len()` stays a number.
    pub(crate) fn carries_bytes_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match strip_reference(expr) {
            Expr::Call(call) => matches!(
                path_last_name(&call.func).as_deref(),
                Some(
                    "Bytes::new"
                        | "Bytes::from"
                        | "ByteBuf::new"
                        | "ByteBuf::from"
                )
            ),
            Expr::Macro(mac) => {
                macro_name(mac) == "vec"
                    && parse_vec(mac).is_ok_and(|items| {
                        items.iter().any(|item| {
                            Runtime::carries_bytes(emitter_ref, item)
                        })
                    })
            }
            Expr::Array(array) => array
                .elems
                .iter()
                .any(|item| Runtime::carries_bytes(emitter_ref, item)),
            Expr::Tuple(tuple) => tuple
                .elems
                .iter()
                .any(|item| Runtime::carries_bytes(emitter_ref, item)),
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|name| {
                    Runtime::lookup(emitter_ref, &name.to_string())
                })
                .is_some_and(|ty| {
                    ty.base == Base::Bytes
                        || ty.bytes
                        || ty.element == Some(Base::Bytes)
                }),
            Expr::Try(item) => Runtime::carries_bytes(emitter_ref, &item.expr),
            Expr::Cast(cast) => Runtime::carries_bytes(emitter_ref, &cast.expr),
            Expr::Paren(paren) => {
                Runtime::carries_bytes(emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::carries_bytes(emitter_ref, &group.expr)
            }
            Expr::Struct(item) => item
                .fields
                .iter()
                .any(|field| Runtime::carries_bytes(emitter_ref, &field.expr)),
            _ => false,
        }
    }

    /// instead of producing an invalid Luau string.
    pub(crate) fn byte_string_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        let inner = strip_reference(expr);
        let items = match inner {
            Expr::Macro(mac) if macro_name(mac) == "vec" => parse_vec(mac)?,
            Expr::Array(array) => {
                array.elems.iter().cloned().collect::<Vec<_>>()
            }
            _ => {
                let (text, ty) = Runtime::expr(emitter_ref, expr)?;
                if !matches!(ty.base, Base::Str | Base::Text | Base::Bytes) {
                    return Err(Error::at(
                        expr.span(),
                        "byte values must be a byte array literal or a Luau string; a byte vector has no exact representation",
                    ));
                }
                return Ok((
                    text,
                    Ty {
                        bytes: true,
                        ..Ty::BYTES
                    },
                ));
            }
        };
        let mut values = Vec::new();
        for item in &items {
            let Expr::Lit(ExprLit {
                lit: Lit::Int(value),
                ..
            }) = strip_reference(item)
            else {
                return Err(Error::at(
                    item.span(),
                    "byte array elements must be integer literals in 0..=255 for an exact Luau string",
                ));
            };
            let byte = value.base10_parse::<u32>()?;
            if byte > u32::from(u8::MAX) {
                return Err(Error::at(
                    item.span(),
                    format!("byte literal {byte} is outside 0..=255"),
                ));
            }
            values.push(byte.to_string());
        }
        Ok((
            format!("string.char({})", values.join(", ")),
            Ty {
                bytes: true,
                ..Ty::BYTES
            },
        ))
    }

    /// Whether a call path is the library `Props::new` rather than a crate
    /// type that happens to share the name.
    ///
    /// A path rooted at `noctalia_rs` is always the library. A bare
    /// `Props::new` is the library only when this crate does not define its
    /// own `Props`.
    pub(crate) fn is_library_props_new_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        match name {
            "noctalia_rs::Props::new" => true,
            "Props::new" => emitter_ref
                .program
                .binds_library_type(&emitter_ref.module, "Props"),
            _ => false,
        }
    }
}
