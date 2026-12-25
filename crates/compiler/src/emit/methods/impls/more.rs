use super::*;

impl Runtime {
    pub(crate) fn method_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        receiver: &str,
        class: &str,
    ) -> Result<OptionalValue, Error> {
        let Some((module, function)) = emitter_ref.program.resolve_method(
            &emitter_ref.module,
            class,
            &call.method.to_string(),
        ) else {
            return Ok(None);
        };
        let function = function.clone();
        let helper = Helper {
            module,
            name: format!("{class}::{}", call.method),
            function,
            class: Some(class.to_owned()),
        };
        let returns = return_kind(&helper.function)?;
        let mode = match returns {
            Returns::Value(_) => Inline::Value,
            Returns::Unit => Inline::Statement,
            Returns::Ops | Returns::VecOps => {
                return Err(Error::at(
                    call.span(),
                    "methods returning ops are not supported in expression position",
                ));
            }
        };
        let mut bindings = vec![Binding::Local {
            width: None,
            name: "self".to_owned(),
            text: receiver.to_owned(),
            ty: Ty::VALUE,
            container: StaticKind::Value,
            place: false,
            silent: false,
        }];
        let args = call.args.iter().collect::<Vec<_>>();
        let params = typed_args(&helper.function);
        if params.len() != args.len() {
            return Err(Error::at(
                call.span(),
                format!(
                    "`{class}::{}` takes {} arguments but {} were passed",
                    call.method,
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
            mode,
            call.span(),
            bindings,
        );
        emitter_ref.self_class = None;
        result
    }

    /// `map.entry(key).or_insert(value)` reads and writes the slot under one
    /// evaluation of the map and the key.
    pub(crate) fn entry_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        if !matches!(method, "or_insert" | "or_insert_with" | "or_default") {
            return Ok(None);
        }
        let mut modify = None;
        let mut node = strip_reference(&call.receiver);
        if let Expr::MethodCall(inner) = node
            && inner.method == "and_modify"
        {
            let inner_args = inner.args.iter().collect::<Vec<_>>();
            modify = Some(arg(&inner_args, 0, inner)?);
            node = strip_reference(&inner.receiver);
        }
        let Expr::MethodCall(entry) = node else {
            return Ok(None);
        };
        if entry.method != "entry" {
            return Ok(None);
        }
        let entry_args = entry.args.iter().collect::<Vec<_>>();
        let key = arg(&entry_args, 0, entry)?;
        let (receiver, _) = Runtime::expr(emitter_ref, &entry.receiver)?;
        let (key, _) = Runtime::expr(emitter_ref, key)?;
        let map = Runtime::temp(emitter_ref);
        let slot = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {map} = {receiver}"));
        Runtime::line(emitter_ref, &format!("local {slot} = {key}"));
        let value = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {value} = {map}[{slot}]"));
        if let Some(modify) = modify {
            Runtime::line(emitter_ref, &format!("if {value} ~= nil then"));
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let (text, _) = Runtime::invoke_arg(
                emitter_ref,
                modify,
                std::slice::from_ref(&value),
            )?;
            Runtime::line(emitter_ref, &format!("{value} = {text}"));
            Runtime::line(emitter_ref, &format!("{map}[{slot}] = {value}"));
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
        }
        let (default, ty) = match method {
            "or_insert" => Runtime::expr(emitter_ref, arg(args, 0, call)?)?,
            "or_insert_with" => {
                Runtime::invoke_arg(emitter_ref, arg(args, 0, call)?, &[])?
            }
            _ => {
                return Err(Error::at(
                    call.method.span(),
                    "entry().or_default() needs the default of the map value, which the Luau model cannot derive; insert the default explicitly",
                ));
            }
        };
        Runtime::line(emitter_ref, &format!("if {value} == nil then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::line(emitter_ref, &format!("{value} = {default}"));
        Runtime::line(emitter_ref, &format!("{map}[{slot}] = {value}"));
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        Ok(Some((
            value,
            Ty {
                optional: false,
                ..ty
            },
        )))
    }

    pub(crate) fn context_method_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
    ) -> Result<(String, Ty), Error> {
        if args.is_empty() && events::TYPED_EVENT_METHODS.contains(&method) {
            return Ok(match &emitter_ref.bound_event {
                Some(event) => (quote(event), Ty::STR),
                None => {
                    emitter_ref.uses_event = true;
                    ("event".to_owned(), Ty::STR)
                }
            });
        }
        match method {
            "config_str" => {
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let raw = literal_config_key(arg(args, 0, call)?);
                let known_string = raw
                    .as_deref()
                    .is_some_and(|item| emitter_ref.strings.iter().any(|known| item == *known));
                if Runtime::strict(emitter_ref, )
                    && raw
                        .as_deref()
                        .is_some_and(|item| Runtime::declares_config_key(emitter_ref, item))
                {
                    emitter_ref.uses_config_table = true;
                    let source = format!("CONFIG[{key}]");
                    if known_string {
                        return Ok((source, Ty::OPT_STR));
                    }
                    return Ok((
                        Runtime::coerced_string(emitter_ref, source, true),
                        Ty::OPT_STR,
                    ));
                }
                if known_string {
                    return Ok((
                        format!("noctalia.getConfig({key})"),
                        Ty::OPT_STR,
                    ));
                }
                Ok((
                    Runtime::coerced_string(emitter_ref,
                        format!("noctalia.getConfig({key})"),
                        true,
                    ),
                    Ty::OPT_STR,
                ))
            }
            "config_bool" => {
                emitter_ref.uses_bool_or = true;
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let declared =
                    Runtime::strict(emitter_ref, ) && Runtime::is_declared_config_key(emitter_ref, arg(args, 0, call)?);
                if declared {
                    emitter_ref.uses_config_table = true;
                }
                let (default, _) = Runtime::expr(emitter_ref, arg(args, 1, call)?)?;
                Ok((
                    format!(
                        "bool_or({}, {default})",
                        if declared {
                            format!("CONFIG[{key}]")
                        } else {
                            format!("noctalia.getConfig({key})")
                        }
                    ),
                    Ty::BOOL,
                ))
            }
            "payload_str" => {
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let raw = key.trim_matches('"');
                if let Some((_, body_param, _)) = emitter_ref
                    .payload_params
                    .iter()
                    .find(|(payload_key, _, _)| *payload_key == raw)
                {
                    if !emitter_ref.params.contains(body_param) {
                        emitter_ref.params.push(body_param);
                    }
                    return Ok(((*body_param).to_owned(), Ty::OPT_STR));
                }
                emitter_ref.uses_payload = true;
                Ok((
                    Runtime::coerced_string(emitter_ref, format!("payload[{key}]"), false),
                    Ty::OPT_STR,
                ))
            }
            "payload_arg" => {
                emitter_ref.uses_payload = true;
                let (index, _) = Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                Ok((
                    format!("payload.args[({index}) + 1]"),
                    Ty::OPT_VALUE,
                ))
            }
            "state_value" => {
                emitter_ref.uses_state = true;
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let ty = turbofish_type(call.turbofish.as_ref());
                Ok((format!("plugin_state[{key}]"), ty))
            }
            "setting" | "setting_value" => {
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((
                    format!("noctalia.getSetting({key})"),
                    Ty::OPT_VALUE,
                ))
            }
            "color" => {
                let role = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.getColor({role})"), Ty::OPT_VALUE))
            }
            "host" => {
                if Runtime::strict(emitter_ref, ) {
                    let argument = arg(args, 0, call)?;
                    let Some(path) = literal_string(argument) else {
                        return Err(Error::at(
                            argument.span(),
                            "strict host resolution needs a literal path",
                        ));
                    };
                    return Ok((
                        host_path(&path)?.to_owned(),
                        Ty::OPT_VALUE,
                    ));
                }
                let path = Runtime::string_literal_arg_rt(emitter_ref, args, 0, call)?;
                Ok((host_path(&unquote(&path))?.to_owned(), Ty::OPT_VALUE))
            }
            "translations" if Runtime::strict(emitter_ref, ) => {
                emitter_ref.uses_translations_table = true;
                Ok(("TRANSLATIONS".to_owned(), Ty::VALUE))
            }
            "clipboard" => Ok((
                "noctalia.clipboardText()".to_owned(),
                Ty::OPT_VALUE,
            )),
            "calendar" => Ok((
                "noctalia.calendarEvents()".to_owned(),
                Ty::OPT_VALUE,
            )),
            "media" => {
                Ok(("noctalia.mediaPlayer()".to_owned(), Ty::OPT_VALUE))
            }
            "stats" => {
                Ok(("noctalia.systemStats()".to_owned(), Ty::OPT_VALUE))
            }
            "nightlight" => Ok((
                "noctalia.nightlight.state".to_owned(),
                Ty::OPT_VALUE,
            )),
            "compositor" => Ok((
                "{ name = noctalia.compositor.name }".to_owned(),
                Ty::VALUE,
            )),
            "bar" => Ok((
                "{ vertical = barWidget.isVertical(), output_name = barWidget.outputName() }"
                    .to_owned(),
                Ty::VALUE,
            )),
            "bar_vertical" => {
                Ok(("barWidget.isVertical()".to_owned(), Ty::BOOL))
            }
            "bar_output_name" => Ok((
                "barWidget.outputName()".to_owned(),
                Ty::OPT_STR,
            )),
            "dark_mode" => {
                Ok(("noctalia.isDarkMode()".to_owned(), Ty::BOOL))
            }
            "plugin_dir" => {
                Ok(("noctalia.pluginDir()".to_owned(), Ty::PATH))
            }
            "plugin_data_dir" => Ok((
                "noctalia.pluginDataDir()".to_owned(),
                Ty::OPT_PATH,
            )),
            "time_format" => Ok((
                "noctalia.getSetting(\"shell.time_format\")".to_owned(),
                Ty::OPT_STR,
            )),
            "date_format" => Ok((
                "noctalia.getSetting(\"shell.date_format\")".to_owned(),
                Ty::OPT_STR,
            )),
            "tr" => {
                let key = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let params = arg(args, 1, call)?;
                let params = strip_reference(params);
                let table = Runtime::tr_params_rt(emitter_ref, params)?;
                Ok((format!("noctalia.tr({key}, {table})"), Ty::STR))
            }
            "file_exists" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.fileExists({path})"), Ty::BOOL))
            }
            "command_exists" => {
                let name = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.commandExists({name})"), Ty::BOOL))
            }
            "read_file" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((
                    format!("noctalia.readFile({path})"),
                    Ty::result(Base::Str),
                ))
            }
            "write_file" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let contents = Runtime::path_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::VOID,
                ))
            }
            "env" => {
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.getenv({key})"), Ty::OPT_STR))
            }
            "expand_path" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.expandPath({path})"), Ty::PATH))
            }
            "list_dir" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("(noctalia.listDir({path}))"), Ty::LIST))
            }
            "mkdir_all" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.mkdirAll({path})"), Ty::VOID))
            }
            "remove_file" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.removeFile({path})"), Ty::VOID))
            }
            "format_time" => {
                let format = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.formatTime({format})"), Ty::STR))
            }
            "format_time_at" => {
                let format = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let seconds = match args.get(1) {
                    Some(argument) => {
                        let (text, _) = Runtime::expr(emitter_ref, argument)?;
                        format!("({text})")
                    }
                    None => "nil".to_owned(),
                };
                let timezone = match args.get(2) {
                    Some(argument) => {
                        let (text, _) = Runtime::expr(emitter_ref, argument)?;
                        format!("({text})")
                    }
                    None => "nil".to_owned(),
                };
                Ok((
                    format!(
                        "noctalia.formatTime({format}, {seconds}, {timezone})"
                    ),
                    Ty::STR,
                ))
            }
            "plugin_data_dir_result" => Ok((
                "noctalia.pluginDataDir()".to_owned(),
                Ty::OPT_PATH,
            )),
            "plugin_dir_result" => {
                Ok(("noctalia.pluginDir()".to_owned(), Ty::OPT_PATH))
            }
            "os_clock" => Ok(("os.clock()".to_owned(), Ty::FLOAT)),
            "os_time" => Ok(("os.time()".to_owned(), Ty::INT)),
            "math_random" => Ok(("math.random()".to_owned(), Ty::FLOAT)),
            "global_state" => {
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((
                    format!("state.get({key})"),
                    Ty::OPT_VALUE,
                ))
            }
            "render_source" => {
                emitter_ref.uses_source = true;
                Ok(("source".to_owned(), Ty::STR))
            }
            "is_load_event" => {
                let text = match emitter_ref.bound_event.as_deref() {
                    Some("load") => "true",
                    Some(_) => {
                        emitter_ref.uses_source = true;
                        "(source == \"load\")"
                    }
                    None => {
                        emitter_ref.uses_source = true;
                        "(event == \"load\" or source == \"load\")"
                    }
                };
                Ok((text.to_owned(), Ty::BOOL))
            }
            "read_file_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.readFile({path})"), Ty::VALUE))
            }
            "list_dir_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.listDir({path})"), Ty::VALUE))
            }
            "load_font_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.loadFont({path})"), Ty::VALUE))
            }
            "file_info_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.fileInfo({path})"), Ty::VALUE))
            }
            "mkdir_all_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.mkdirAll({path})"), Ty::VALUE))
            }
            "remove_file_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.removeFile({path})"), Ty::VALUE))
            }
            "write_file_result" if !Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let contents = Runtime::path_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::VALUE,
                ))
            }
            "write_file_bytes_result" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let contents = Runtime::path_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::VALUE,
                ))
            }
            "rename_file_result" if !Runtime::strict(emitter_ref, ) => {
                let from = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let to = Runtime::path_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.renameFile({from}, {to})"),
                    Ty::VALUE,
                ))
            }
            "read_file_bytes_result" if !Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.readFile({path})"), Ty::VALUE))
            }
            "math_randomseed" => {
                let seed = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((format!("math.randomseed({seed})"), Ty::VOID))
            }
            "math_random_below" => {
                let upper = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __upper = {upper}; if __upper <= 0 then return nil end; return math.random(__upper) end)()"
                    ),
                    Ty::OPT_INT,
                ))
            }
            "math_random_range" => {
                let min = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let max = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                Ok((
                    format!(
                        "(function() local __low, __high = {min}, {max}; if __low > __high then return nil end; return math.random(__low, __high) end)()"
                    ),
                    Ty::OPT_INT,
                ))
            }
            "trp" => {
                let key = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let count = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                let params = arg(args, 2, call)?;
                let table = Runtime::tr_params_rt(emitter_ref, strip_reference(params))?;
                Ok((
                    format!("noctalia.trp({key}, {count}, {table})"),
                    Ty::STR,
                ))
            }
            "query_value" | "query_bool"
                if Runtime::strict(emitter_ref, ) =>
            {
                Runtime::strict_query_rt(emitter_ref, method, args, call)
            }
            "query_pair" | "query_response" if Runtime::strict(emitter_ref, ) => {
                Runtime::strict_query_rt(emitter_ref, method, args, call)
            }
            "query_value" | "query_bool" => {
                let root = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let path = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                let values = Runtime::expr(emitter_ref, arg(args, 2, call)?)?.0;
                emitter_ref.uses_query = true;
                let text = format!("host_query({root}, {path}, {values})");
                if method == "query_bool" {
                    return Ok((format!("({text} == true)"), Ty::BOOL));
                }
                Ok((text, Ty::VALUE))
            }
            "fuzzy_score" => {
                let pattern = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                let text = Runtime::string_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.fuzzyScore({pattern}, {text})"),
                    Ty::OPT_FLOAT,
                ))
            }
            "file_info" => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.fileInfo({path})"), Ty::INFO))
            }
            "run" | "http" | "http_stream" | "state_watch" => {
                if !Runtime::strict(emitter_ref, ) {
                    return Err(Error::at(
                        call.method.span(),
                        format!("context method `{method}` needs strict mode"),
                    ));
                }
                let (helper, class) = match method {
                    "run" => ("__strict_run_handle", handles::RUN),
                    "http" => ("__strict_http_handle", handles::HTTP),
                    "http_stream" => {
                        ("__strict_http_stream_handle", handles::STREAM)
                    }
                    _ => ("__strict_state_watch_handle", handles::WATCH),
                };
                let request = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let arguments = match method {
                    "run" => {
                        emitter_ref.uses_run_handle = true;
                        let callback = Runtime::strict_callback_id(emitter_ref, args, 1)?
                            .unwrap_or_else(|| "nil".to_owned());
                        let timeout = match args.get(2) {
                            Some(timeout) => Runtime::option_value(emitter_ref, timeout)?,
                            None => "nil".to_owned(),
                        };
                        format!("{request}, {callback}, {timeout}")
                    }
                    "http" => {
                        emitter_ref.uses_http_handle = true;
                        let callback = Runtime::strict_callback_id(emitter_ref, args, 1)?.ok_or_else(|| {
                            Error::at(call.span(), "op `http` needs a callback id")
                        })?;
                        format!("{request}, {callback}")
                    }
                    "http_stream" => {
                        emitter_ref.uses_stream_handle = true;
                        let line = Runtime::strict_callback_id(emitter_ref, args, 1)?.ok_or_else(|| {
                            Error::at(call.span(), "op `http_stream` needs a line callback id")
                        })?;
                        let close = Runtime::strict_callback_id(emitter_ref, args, 2)?.ok_or_else(|| {
                            Error::at(call.span(), "op `http_stream` needs a close callback id")
                        })?;
                        format!("{request}, {line}, {close}")
                    }
                    _ => {
                        emitter_ref.uses_watch_handle = true;
                        let callback = Runtime::strict_callback_id(emitter_ref, args, 1)?.ok_or_else(|| {
                            Error::at(call.span(), "op `state_watch` needs a callback id")
                        })?;
                        format!("{request}, {callback}")
                    }
                };
                let value = Runtime::temp(emitter_ref, );
                Runtime::line(emitter_ref, &format!(
                    "local {value} = {helper}({arguments})"
                ));
                emitter_ref.emitted = true;
                emitter_ref.pending_class = Some(class.to_owned());
                Ok((format!("({value})"), Ty::HANDLE))
            }
            "run_async_start" | "run_stream_start" | "http_start"
                if Runtime::strict(emitter_ref, ) =>
            {
                let (request, _) = Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let callback = arg(args, 1, call)?;
                let callback =
                    Runtime::strict_callback(emitter_ref, callback, callback.span())?;
                let head = match method {
                    "run_async_start" => "noctalia.runAsync",
                    "run_stream_start" => "noctalia.runStream",
                    _ => "noctalia.http",
                };
                let line = if method == "run_async_start" {
                    let timeout = match args.get(2) {
                        Some(timeout) => Runtime::option_value(emitter_ref, timeout)?,
                        None => "nil".to_owned(),
                    };
                    format!("{head}({request}, {callback}, {timeout})")
                } else {
                    format!("{head}({request}, {callback})")
                };
                let value = Runtime::temp(emitter_ref, );
                Runtime::line(emitter_ref, &format!("local {value} = {line}"));
                emitter_ref.emitted = true;
                Ok((format!("({value})"), Ty::BOOL))
            }
            "run_async_start" | "run_stream_start" | "http_start" => {
                if !emitter_ref.in_statement || (emitter_ref.condition_depth > 0 && !emitter_ref.value_needed) {
                    return Err(Error::at(
                        call.method.span(),
                        format!(
                            "context method `{method}` blocks in Rust to report acceptance; compiled Luau starts the call and returns true, so its result must be discarded"
                        ),
                    ));
                }
                let (request, _) = Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                let callback = Runtime::callback_marker(emitter_ref, args, 1)?
                    .unwrap_or_else(|| "nil".to_owned());
                let head = match method {
                    "run_async_start" => "noctalia.runAsync",
                    "run_stream_start" => "noctalia.runStream",
                    _ => "noctalia.http",
                };
                let line = if method == "run_async_start" {
                    let timeout = match args.get(2) {
                        Some(timeout) => Runtime::option_value(emitter_ref, timeout)?,
                        None => "nil".to_owned(),
                    };
                    format!("{head}({request}, {callback}, {timeout})")
                } else {
                    format!("{head}({request}, {callback})")
                };
                if emitter_ref.value_needed {
                    return Ok((line, Ty::BOOL));
                }
                Runtime::line(emitter_ref, &line);
                Ok((String::new(), Ty::VOID))
            }
            "write_file_result" if Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let contents = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                Ok((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::VOID,
                ))
            }
            "rename_file_result" if Runtime::strict(emitter_ref, ) => {
                let from = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let to = Runtime::path_arg_rt(emitter_ref, args, 1, call)?;
                Ok((
                    format!("noctalia.renameFile({from}, {to})"),
                    Ty::VOID,
                ))
            }
            "copy_bytes" if Runtime::strict(emitter_ref, ) => {
                let bytes = Runtime::expr(emitter_ref, arg(args, 0, call)?)?.0;
                let mime = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                Ok((
                    format!("noctalia.copyToClipboard({bytes}, {mime})"),
                    Ty::BOOL,
                ))
            }
            "write_file_bytes" if Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                let bytes = Runtime::expr(emitter_ref, arg(args, 1, call)?)?.0;
                Ok((
                    format!("noctalia.writeFile({path}, {bytes})"),
                    Ty::VOID,
                ))
            }
            "read_file_bytes" if Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((
                    format!("noctalia.readFile({path})"),
                    Ty::result(Base::Str),
                ))
            }
            "read_file_bytes_result" if Runtime::strict(emitter_ref, ) => {
                let path = Runtime::path_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("noctalia.readFile({path})"), Ty::VALUE))
            }
            "payload_bytes" if Runtime::strict(emitter_ref, ) => {
                emitter_ref.uses_payload = true;
                let key = Runtime::string_arg_rt(emitter_ref, args, 0, call)?;
                Ok((format!("payload[{key}]"), Ty::VALUE))
            }
            "set_timeout" | "set_interval" => {
                let repeat = method == "set_interval";
                let start = call.method.span().start();
                let at = quote(&format!(
                    "{}:{}:{}",
                    emitter_ref.module,
                    start.line,
                    start.column.saturating_add(1)
                ));
                let delay_expr = arg(args, 0, call)?;
                if let Expr::Lit(ExprLit {
                    lit: Lit::Int(value),
                    ..
                }) = strip_reference(delay_expr)
                {
                    let parsed = value.base10_parse::<u64>().map_err(|error| {
                        Error::at(delay_expr.span(), error.to_string())
                    })?;
                    if parsed > 9_007_199_254_740_992u64 {
                        return Err(Error::at(
                            delay_expr.span(),
                            format!(
                                "timer delay `{parsed}` exceeds the exact Luau integer range"
                            ),
                        ));
                    }
                    if repeat && parsed == 0 {
                        return Err(Error::at(
                            delay_expr.span(),
                            "an interval period must be greater than zero",
                        ));
                    }
                }
                let (delay, _) = Runtime::expr(emitter_ref, delay_expr)?;
                let delay_local = Runtime::temp(emitter_ref, );
                Runtime::line(emitter_ref, &format!("local {delay_local} = {delay}"));

                let callback_expr = arg(args, 1, call)?;
                if is_ui_marker_call(callback_expr, "callback") {
                    return Err(Error::at(
                        callback_expr.span(),
                        "pass the callback id string to `set_timeout`, not `ui::callback`",
                    ));
                }
                let (id, _) = Runtime::expr(emitter_ref, callback_expr)?;
                let id_local = Runtime::temp(emitter_ref, );
                Runtime::line(emitter_ref, &format!("local {id_local} = {id}"));
                let callback = if Runtime::strict(emitter_ref, ) {
                    Runtime::strict_callback_local_id(emitter_ref, &id_local, callback_expr.span())?
                } else {
                    if !emitter_ref.has_host_callback {
                        return Err(Error::at(
                            callback_expr.span(),
                            "a timer callback needs a host_callback branch",
                        ));
                    }
                    id_local.clone()
                };
                let handle = Runtime::temp(emitter_ref, );
                Runtime::line(emitter_ref, &format!(
                    "local {handle} = __noctalia_timer_start({delay_local}, {callback}, {repeat}, {at})"
                ));
                emitter_ref.uses_timers = true;
                emitter_ref.emitted = true;
                Ok((handle, Ty::INT))
            }
            "cancel_timeout" | "cancel_interval" => {
                let (handle, _) = Runtime::expr(emitter_ref, arg(args, 0, call)?)?;
                Runtime::line(emitter_ref, &format!("__noctalia_timer_cancel({handle})"));
                emitter_ref.uses_timers = true;
                emitter_ref.emitted = true;
                Ok((String::new(), Ty::VOID))
            }
            other => Err(Error::at(
                call.method.span(),
                format!(
                    "context method `{other}` is not supported by the Luau compiler"
                ),
            )),
        }
    }

    /// A strict host query: the direct member call, resolved at build time.
    pub(crate) fn strict_query_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        method: &str,
        args: &[&Expr],
        call: &ExprMethodCall,
    ) -> Result<(String, Ty), Error> {
        let root_expr = arg(args, 0, call)?;
        let Some(root) = literal_string(root_expr) else {
            return Err(Error::at(
                root_expr.span(),
                "strict host resolution needs a literal root",
            ));
        };
        let path_expr = arg(args, 1, call)?;
        let path = literal_path(path_expr)?;
        let values = Runtime::expr(emitter_ref, arg(args, 2, call)?)?.0;
        let full = strict::member_path(&root, &path);
        let Some(kind) = strict::member(&root, &path) else {
            return Err(Error::at(
                path_expr.span(),
                format!("unknown host member `{full}`"),
            ));
        };
        if matches!(
            kind,
            strict::MemberKind::Namespace
                | strict::MemberKind::Node
                | strict::MemberKind::Void
        ) {
            return Err(Error::at(
                path_expr.span(),
                format!("`{full}` cannot answer a query"),
            ));
        }
        emitter_ref.uses_unpack = true;
        let text = format!("{full}(__unpack({values}))");
        match method {
            "query_bool" => Ok((format!("({text} == true)"), Ty::BOOL)),
            "query_value" => Ok((text, Ty::VALUE)),
            "query_pair" => Ok((text, Ty::VALUE)),
            _ => {
                let value = Runtime::temp(emitter_ref);
                let error = Runtime::temp(emitter_ref);
                Ok((
                    format!(
                        "(function() local {value}, {error} = {text}; return {{ ok = true, value = {value}, error = {error} }} end)()"
                    ),
                    Ty::VALUE,
                ))
            }
        }
    }

    pub(crate) fn tr_params_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<String, Error> {
        let Expr::Array(array) = expr else {
            return Err(Error::at(
                expr.span(),
                "ctx.tr params must be an array of tuples",
            ));
        };
        let mut parts = Vec::new();
        for element in &array.elems {
            let Expr::Tuple(tuple) = element else {
                return Err(Error::at(
                    element.span(),
                    "ctx.tr params must be (name, value) tuples",
                ));
            };
            let mut values = tuple.elems.iter();
            let name = values.next().ok_or_else(|| {
                Error::at(element.span(), "missing parameter name")
            })?;
            let value = values.next().ok_or_else(|| {
                Error::at(element.span(), "missing parameter value")
            })?;
            let name = expr_string(name)?;
            let (value, _) = Runtime::expr(emitter_ref, value)?;
            parts.push(format!("{} = {value}", lua_key(&name)));
        }
        Ok(format!("{{ {} }}", parts.join(", ")))
    }

    pub(crate) fn class_name_of_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        if let Some(class) = Runtime::class_of_receiver(emitter_ref, expr) {
            return Some(class);
        }
        let Expr::Call(call) = strip_reference(expr) else {
            return None;
        };
        let Expr::Path(path) = &*call.func else {
            return None;
        };
        let segments = path_segments(&path.path)?;
        let resolved = emitter_ref
            .program
            .resolve(&emitter_ref.module, &segments)?;
        match &resolved.function.sig.output {
            syn::ReturnType::Type(_, ty) => Some(type_text(ty)),
            syn::ReturnType::Default => None,
        }
        .filter(|name| !name.is_empty())
    }

    pub(crate) fn known_string_ty_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<Ty> {
        let expr = strip_reference(expr);
        match expr {
            Expr::Field(field) => {
                let Member::Named(member) = &field.member else {
                    return None;
                };
                let class =
                    Runtime::class_name_of_rt(emitter_ref, &field.base)?;
                let def = emitter_ref
                    .program
                    .struct_def(&emitter_ref.module, &class)?;
                let (_, ty) = def
                    .fields
                    .iter()
                    .find(|(name, _)| name == &member.to_string())?;
                (type_hint(ty).base == Base::Str).then_some(Ty::STR)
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
                    syn::ReturnType::Type(_, ty) => {
                        (type_hint(ty).base == Base::Str).then_some(Ty::STR)
                    }
                    syn::ReturnType::Default => None,
                }
            }
            _ => None,
        }
    }

    pub(crate) fn string_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
        call: &ExprMethodCall,
    ) -> Result<String, Error> {
        let value = arg(args, index, call)?;
        let (text, ty) = Runtime::expr(emitter_ref, value)?;
        if ty.base != Base::Str
            && Runtime::known_string_ty_rt(emitter_ref, value).is_none()
        {
            return Err(Error::at(
                value.span(),
                "expected a string argument with a known type",
            ));
        }
        Ok(text)
    }

    pub(crate) fn string_literal_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
        call: &ExprMethodCall,
    ) -> Result<String, Error> {
        let value = arg(args, index, call)?;
        let text = Runtime::string_arg_rt(emitter_ref, args, index, call)?;
        if !text.starts_with('"') {
            return Err(Error::at(
                value.span(),
                "expected a string literal argument",
            ));
        }
        Ok(text)
    }

    /// The Lua character class for a Rust character set, such as a literal, a
    /// `&[char]` constant, or a predicate over one character.
    pub(crate) fn char_class_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        call: &ExprMethodCall,
    ) -> Result<String, Error> {
        let chars =
            Runtime::char_set_rt(emitter_ref, expr)?.ok_or_else(|| {
                Error::at(
                    call.method.span(),
                    "expected a string or char literal argument",
                )
            })?;
        let class = chars
            .chars()
            .map(|character| match character {
                ']' | '-' | '^' | '%' => format!("%{character}"),
                other => other.to_string(),
            })
            .collect::<String>();
        Ok(format!("[{class}]"))
    }
}

impl Runtime {
    #[expect(
        clippy::type_complexity,
        reason = "the iterator callback is local to this module"
    )]
    pub(crate) fn emit_iter_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        pair: bool,
        body: &dyn Fn(&mut Emitter, &str) -> Result<(), Error>,
    ) -> Result<(), Error> {
        match strip_reference(expr) {
            Expr::Paren(paren) => {
                return Runtime::emit_iter_rt(
                    emitter_ref,
                    &paren.expr,
                    pair,
                    body,
                );
            }
            Expr::Group(group) => {
                return Runtime::emit_iter_rt(
                    emitter_ref,
                    &group.expr,
                    pair,
                    body,
                );
            }
            Expr::MethodCall(call) => match call.method.to_string().as_str() {
                "map" | "filter_map" => {
                    let pair =
                        Runtime::pair_source_rt(emitter_ref, &call.receiver);
                    let (key_ty, value_ty) =
                        Runtime::pair_types_rt(emitter_ref, &call.receiver);
                    let skip_nil = call.method == "filter_map";
                    let closure =
                        arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?;
                    let guards = emitter_ref.iter_guards.clone();
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::emit_done_break_rt(emitter);
                        Runtime::emit_guard_breaks_rt(emitter, &guards);
                        let (text, _) = if pair {
                            Runtime::invoke_pair_arg_rt(
                                emitter, closure, value, key_ty, value_ty,
                            )?
                        } else {
                            Runtime::invoke_arg(
                                emitter,
                                closure,
                                std::slice::from_ref(&value.to_owned()),
                            )?
                        };
                        if text.is_empty() {
                            return Ok(());
                        }
                        if !skip_nil {
                            return body(emitter, &format!("({text})"));
                        }
                        let mapped = Runtime::temp(emitter);
                        Runtime::line(
                            emitter,
                            &format!("local {mapped} = ({text})"),
                        );
                        Runtime::line(
                            emitter,
                            &format!("if {mapped} ~= nil then"),
                        );
                        emitter.indent = emitter.indent.saturating_add(1);
                        body(emitter, &mapped)?;
                        emitter.indent = emitter.indent.saturating_sub(1);
                        Runtime::line(emitter, "end");
                        Ok(())
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "filter" => {
                    let pair =
                        Runtime::pair_source_rt(emitter_ref, &call.receiver);
                    let (key_ty, value_ty) =
                        Runtime::pair_types_rt(emitter_ref, &call.receiver);
                    let closure =
                        arg(&call.args.iter().collect::<Vec<_>>(), 0, call)?;
                    let guards = emitter_ref.iter_guards.clone();
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::emit_done_break_rt(emitter);
                        Runtime::emit_guard_breaks_rt(emitter, &guards);
                        let (condition, _) = if pair {
                            Runtime::invoke_pair_arg_rt(
                                emitter, closure, value, key_ty, value_ty,
                            )?
                        } else {
                            Runtime::invoke_arg(
                                emitter,
                                closure,
                                std::slice::from_ref(&value.to_owned()),
                            )?
                        };
                        Runtime::line(emitter, &format!("if {condition} then"));
                        emitter.indent = emitter.indent.saturating_add(1);
                        body(emitter, value)?;
                        emitter.indent = emitter.indent.saturating_sub(1);
                        Runtime::line(emitter, "end");
                        Ok(())
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "splitn" | "match_indices" | "split_inclusive" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (text, ty) =
                        Runtime::expr(emitter_ref, &call.receiver)?;
                    let (list, _) = Runtime::string_method(
                        emitter_ref,
                        call,
                        &call.method.to_string(),
                        &args,
                        &text,
                        ty,
                    )?
                    .ok_or_else(|| {
                        Error::at(
                            call.method.span(),
                            "iterator method is not supported",
                        )
                    })?;
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &list,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "split" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    let separator =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                    let list = if separator == "\"\"" {
                        super::methods::string::empty_split(&text)
                    } else {
                        format!("string.split({text}, {separator})")
                    };
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &list,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "split_whitespace" => {
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    let words =
                        Runtime::whitespace_split_rt(emitter_ref, &text);
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &words,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "char_indices" => {
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    let pairs = format!(
                        "(function() local __out = {{}}; for __offset, __code in utf8.codes({text}) do __out[#__out + 1] = {{ __offset - 1, utf8.char(__code) }} end; __out.__next = 1; return __out end)()"
                    );
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &pairs,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "bytes" => {
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &super::methods::string::byte_table(&text),
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "chars" => {
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &super::methods::string::char_table(&text),
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "lines" => {
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    let lines = Runtime::split_lines_rt(emitter_ref, &text);
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &lines,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "iter" | "into_iter" | "values" => {
                    let (source, ty) =
                        Runtime::expr(emitter_ref, &call.receiver)?;
                    let map = ty.base == Base::Table
                        || Runtime::json_object_receiver_rt(
                            emitter_ref,
                            &call.receiver,
                        );
                    let _ = pair;
                    let bytes_source = ty.base == Base::Bytes
                        || matches!(
                            strip_reference(&call.receiver),
                            Expr::MethodCall(inner)
                                if matches!(
                                    inner.method.to_string().as_str(),
                                    "as_bytes" | "into_bytes"
                                )
                        );
                    let source = if bytes_source && call.method != "values" {
                        super::methods::string::byte_table(&source)
                    } else {
                        source
                    };
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &source,
                        false,
                        map,
                        Some(
                            call.method.to_string().as_str() == "iter"
                                || call.method == "into_iter",
                        ),
                        body,
                    );
                }
                "copied" | "cloned" => {
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        body,
                    );
                }
                "keys" => {
                    let (source, ty) =
                        Runtime::expr(emitter_ref, &call.receiver)?;
                    let map = ty.base == Base::Table
                        || Runtime::json_object_receiver_rt(
                            emitter_ref,
                            &call.receiver,
                        );
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &source,
                        true,
                        map,
                        Some(false),
                        body,
                    );
                }
                "skip" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (count, _) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    let remaining = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {remaining} = {count}"),
                    );
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::line(
                            emitter,
                            &format!("if {remaining} > 0 then"),
                        );
                        emitter.indent = emitter.indent.saturating_add(1);
                        Runtime::line(
                            emitter,
                            &format!("{remaining} = {remaining} - 1"),
                        );
                        emitter.indent = emitter.indent.saturating_sub(1);
                        Runtime::line(emitter, "else");
                        emitter.indent = emitter.indent.saturating_add(1);
                        body(emitter, value)?;
                        emitter.indent = emitter.indent.saturating_sub(1);
                        Runtime::line(emitter, "end");
                        Ok(())
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "take" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (count, _) =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?;
                    let left = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {left} = {count}"),
                    );
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::line(
                            emitter,
                            &format!("if {left} <= 0 then break end"),
                        );
                        Runtime::line(emitter, &format!("{left} = {left} - 1"));
                        body(emitter, value)
                    };
                    emitter_ref.iter_guards.push(format!("{left} > 0"));
                    let result = Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                    emitter_ref.iter_guards.pop();
                    return result;
                }
                "rev" => {
                    if Runtime::has_deferred_callback_rt(&call.receiver) {
                        return Err(Error::at(
                            call.method.span(),
                            "rev() after a callback adaptor has no faithful Luau execution order",
                        ));
                    }
                    let source = Runtime::materialize_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        false,
                    )?;
                    let table = &source;
                    let index = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("for {index} = #{table}, 1, -1 do"),
                    );
                    emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                    Runtime::emit_done_break_rt(emitter_ref);
                    let result =
                        body(emitter_ref, &format!("{table}[{index}]"));
                    emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                    Runtime::line(emitter_ref, "end");
                    return result;
                }
                "enumerate" => {
                    let index = Runtime::temp(emitter_ref);
                    Runtime::line(emitter_ref, &format!("local {index} = 0"));
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        body(emitter, &format!("{{ {index}, {value} }}"))?;
                        Runtime::line(
                            emitter,
                            &format!("{index} = {index} + 1"),
                        );
                        Ok(())
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "chain" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let right = arg(&args, 0, call)?;
                    if Runtime::has_deferred_callback_rt(&call.receiver)
                        || Runtime::has_deferred_callback_rt(right)
                    {
                        return Err(Error::at(
                            call.method.span(),
                            "chain() after a callback adaptor has no faithful Luau execution order",
                        ));
                    }
                    let combined = Runtime::materialize_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                    )?;
                    let other =
                        Runtime::materialize_iter_rt(emitter_ref, right, pair)?;
                    let index = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "for {index} = 1, #{other} do {combined}[#{combined} + 1] = {other}[{index}] end"
                        ),
                    );
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &combined,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                "zip" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let right = arg(&args, 0, call)?;
                    if Runtime::has_deferred_callback_rt(right) {
                        return Err(Error::at(
                            call.method.span(),
                            "zip() needs a plain right-hand iterator",
                        ));
                    }
                    let other = Runtime::materialize_iter_rt(
                        emitter_ref,
                        right,
                        false,
                    )?;
                    let index = Runtime::temp(emitter_ref);
                    Runtime::line(emitter_ref, &format!("local {index} = 1"));
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::line(
                            emitter,
                            &format!(
                                "if {value} == nil or {other}[{index}] == nil then break end"
                            ),
                        );
                        body(
                            emitter,
                            &format!("{{ {value}, {other}[{index}] }}"),
                        )?;
                        Runtime::line(
                            emitter,
                            &format!("{index} = {index} + 1"),
                        );
                        Ok(())
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "take_while" | "skip_while" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let closure = arg(&args, 0, call)?;
                    let guards = emitter_ref.iter_guards.clone();
                    let active = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {active} = true"),
                    );
                    let taking = call.method == "take_while";
                    let done = Runtime::temp(emitter_ref);
                    Runtime::line(
                        emitter_ref,
                        &format!("local {done} = false"),
                    );
                    let done_for_iter = taking.then(|| done.clone());
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::line(emitter, &format!("if {active} then"));
                        emitter.indent = emitter.indent.saturating_add(1);
                        Runtime::emit_done_break_rt(emitter);
                        Runtime::emit_guard_breaks_rt(emitter, &guards);
                        let (condition, _) = Runtime::invoke_arg(
                            emitter,
                            closure,
                            std::slice::from_ref(&value.to_owned()),
                        )?;
                        if taking {
                            Runtime::line(
                                emitter,
                                &format!(
                                    "if not ({condition}) then {active} = false; {done} = true end"
                                ),
                            );
                            Runtime::line(
                                emitter,
                                &format!("if {active} then"),
                            );
                            emitter.indent = emitter.indent.saturating_add(1);
                            body(emitter, value)?;
                            emitter.indent = emitter.indent.saturating_sub(1);
                            Runtime::line(emitter, "end");
                        } else {
                            Runtime::line(
                                emitter,
                                &format!(
                                    "if not ({condition}) then {active} = false end"
                                ),
                            );
                            Runtime::line(
                                emitter,
                                &format!("if not {active} then"),
                            );
                            emitter.indent = emitter.indent.saturating_add(1);
                            body(emitter, value)?;
                            emitter.indent = emitter.indent.saturating_sub(1);
                            Runtime::line(emitter, "end");
                        }
                        emitter.indent = emitter.indent.saturating_sub(1);
                        Runtime::line(emitter, "end");
                        Ok(())
                    };
                    Runtime::with_done_rt(
                        emitter_ref,
                        done_for_iter,
                        |emitter| {
                            Runtime::emit_iter_rt(
                                emitter,
                                &call.receiver,
                                pair,
                                &inner,
                            )
                        },
                    )?;
                    return Ok(());
                }
                "flat_map" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let closure = arg(&args, 0, call)?;
                    let guards = emitter_ref.iter_guards.clone();
                    let inner = |emitter: &mut Emitter,
                                 value: &str|
                     -> Result<(), Error> {
                        Runtime::emit_done_break_rt(emitter);
                        Runtime::emit_guard_breaks_rt(emitter, &guards);
                        let (text, _) = Runtime::invoke_arg(
                            emitter,
                            closure,
                            std::slice::from_ref(&value.to_owned()),
                        )?;
                        if text.is_empty() {
                            return Ok(());
                        }
                        Runtime::emit_table_rt(
                            emitter,
                            &format!("({text})"),
                            false,
                            false,
                            None,
                            body,
                        )
                    };
                    return Runtime::emit_iter_rt(
                        emitter_ref,
                        &call.receiver,
                        pair,
                        &inner,
                    );
                }
                "flatten" => {
                    let (source, ty) =
                        Runtime::expr(emitter_ref, &call.receiver)?;
                    if ty.optional {
                        return Runtime::emit_table_rt(
                            emitter_ref,
                            &format!("({source} or {{}})"),
                            false,
                            false,
                            None,
                            body,
                        );
                    }
                    if matches!(ty.base, Base::List | Base::Value | Base::Ops) {
                        let inner =
                            |emitter: &mut Emitter,
                             value: &str|
                             -> Result<(), Error> {
                                Runtime::emit_table_rt(
                                    emitter, value, false, false, None, body,
                                )
                            };
                        return Runtime::emit_iter_rt(
                            emitter_ref,
                            &call.receiver,
                            pair,
                            &inner,
                        );
                    }
                }
                "rsplit" => {
                    let args = call.args.iter().collect::<Vec<_>>();
                    let (text, _) = Runtime::expr(emitter_ref, &call.receiver)?;
                    let separator =
                        Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                    let parts = Runtime::reverse_split_rt(&text, &separator);
                    return Runtime::emit_table_rt(
                        emitter_ref,
                        &parts,
                        false,
                        false,
                        None,
                        body,
                    );
                }
                _ => {}
            },
            Expr::Range(range) => {
                let start_expr = range.start.as_ref().ok_or_else(|| {
                    Error::at(
                        range.span(),
                        "range iterators need an explicit start",
                    )
                })?;
                let end_expr = range.end.as_ref().ok_or_else(|| {
                    Error::at(
                        range.span(),
                        "range iterators need an explicit end",
                    )
                })?;
                let start = Runtime::expr(emitter_ref, start_expr)?.0;
                let end = Runtime::expr(emitter_ref, end_expr)?.0;
                let stop = match range.limits {
                    syn::RangeLimits::HalfOpen(_) => format!("(({end}) - 1)"),
                    syn::RangeLimits::Closed(_) => format!("({end})"),
                };
                let index = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("for {index} = ({start}), {stop} do"),
                );
                emitter_ref.indent = emitter_ref.indent.saturating_add(1);
                Runtime::emit_done_break_rt(emitter_ref);
                let result = body(emitter_ref, &index);
                emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
                Runtime::line(emitter_ref, "end");
                return result;
            }
            other => {
                let (source, _) = Runtime::expr(emitter_ref, other)?;
                return Runtime::emit_table_rt(
                    emitter_ref,
                    &source,
                    false,
                    false,
                    None,
                    body,
                );
            }
        }
        Err(Error::at(
            expr.span(),
            "iterator is not supported by the Luau compiler",
        ))
    }

    #[expect(
        clippy::type_complexity,
        reason = "the iterator callback is local to this module"
    )]
    pub(crate) fn emit_table_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        source: &str,
        keys: bool,
        map: bool,
        pairs: Option<bool>,
        body: &dyn Fn(&mut Emitter, &str) -> Result<(), Error>,
    ) -> Result<(), Error> {
        if map {
            let order = Runtime::temp(emitter_ref);
            let index = Runtime::temp(emitter_ref);
            Runtime::line(emitter_ref, &format!("local {order} = {{}}"));
            Runtime::line(
                emitter_ref,
                &format!(
                    "for __key in pairs({source}) do {order}[#({order}) + 1] = __key end"
                ),
            );
            Runtime::line(
                emitter_ref,
                &format!(
                    "table.sort({order}, function(a, b) return tostring(a) < tostring(b) end)"
                ),
            );
            Runtime::line(
                emitter_ref,
                &format!("for {index} = 1, #{order} do"),
            );
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            let result = if keys {
                body(emitter_ref, &format!("{order}[{index}]"))
            } else if pairs == Some(true) {
                // `iter`/`into_iter` yield a (key, value) pair, so a closure
                // tuple binding reads `[1]` and `[2]` as Rust expects.
                let key = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {key} = {order}[{index}]"),
                );
                let pair = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {pair} = {{ {key}, {source}[{key}] }}"),
                );
                let saved_pair = Runtime::lookup(emitter_ref, &key);
                Runtime::push(emitter_ref, &key, Ty::STR);
                let result = body(emitter_ref, &pair);
                if let Some(ty) = saved_pair {
                    Runtime::push(emitter_ref, &key, ty);
                }
                result
            } else {
                let key = Runtime::temp(emitter_ref);
                Runtime::line(
                    emitter_ref,
                    &format!("local {key} = {order}[{index}]"),
                );
                body(emitter_ref, &format!("{source}[{key}]"))
            };
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
            Runtime::line(emitter_ref, "end");
            return result;
        }
        let table = Runtime::temp(emitter_ref);
        let index = Runtime::temp(emitter_ref);
        Runtime::line(emitter_ref, &format!("local {table} = {source}"));
        Runtime::line(
            emitter_ref,
            &format!("for {index} = {table}.__next or 1, #{table} do"),
        );
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        Runtime::emit_done_break_rt(emitter_ref);
        let result = body(emitter_ref, &format!("{table}[{index}]"));
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        Runtime::line(emitter_ref, "end");
        result
    }

    pub(crate) fn whitespace_split_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        text: &str,
    ) -> String {
        format!(
            "(function() local __words = {{}}; for __word in string.gmatch({text}, \"%S+\") do __words[#__words + 1] = __word end; __words.__next = 1; return __words end)()"
        )
    }

    /// Splits from the right, the way `rsplit` does.
    ///
    /// Reversing a forward split puts overlapping separators in the wrong
    /// place: `"aaa".rsplit("aa")` must yield `["", "a"]`, not `["a", ""]`.
    /// An empty separator splits at character boundaries, so `"ab"` yields
    /// `["", "b", "a", ""]`.
    pub(crate) fn reverse_split_rt(text: &str, separator: &str) -> String {
        format!(
            "(function() local __s, __sep = {text}, {separator}; local __out = {{}}; local __size = #__sep; local __end = #__s; if __size == 0 then __out[1] = \"\"; local __chars = {{}}; for __pos, __code in utf8.codes(__s) do __chars[#__chars + 1] = utf8.char(__code) end; for __i = #__chars, 1, -1 do __out[#__out + 1] = __chars[__i] end; __out[#__out + 1] = \"\"; __out.__next = 1; return __out end; while true do local __at = nil; local __i = __end - __size + 1; while __i >= 1 do if string.sub(__s, __i, __i + __size - 1) == __sep then __at = __i break end __i = __i - 1 end; if __at == nil then break end; __out[#__out + 1] = string.sub(__s, __at + __size, __end); __end = __at - 1 end; __out[#__out + 1] = string.sub(__s, 1, __end); __out.__next = 1; return __out end)()"
        )
    }

    pub(crate) fn split_lines_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        text: &str,
    ) -> String {
        format!(
            "(function() local __text = string.gsub({text}, \"\\r\\n\", \"\\n\"); if #__text == 0 then return {{}} end; local __lines = string.split(__text, \"\\n\"); if string.sub(__text, -1) == \"\\n\" then table.remove(__lines) end; __lines.__next = 1; return __lines end)()"
        )
    }

    /// The JSON model class behind a call that returns its own receiver, so
    /// `object.insert(a, b).insert(c, d)` keeps the same strict rules.
    pub(crate) fn chained_json_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let Expr::MethodCall(call) = strip_reference(expr) else {
            return None;
        };
        let expected = match call.method.to_string().as_str() {
            "insert" => "Object",
            "push" => "Array",
            _ => return None,
        };
        let class = Runtime::class_of_receiver(emitter_ref, &call.receiver)
            .or_else(|| {
                Runtime::chained_json_class_rt(emitter_ref, &call.receiver)
            })
            .or_else(|| {
                Runtime::json_constructor_class_rt(emitter_ref, &call.receiver)
            })?;
        (class == expected && Runtime::json_model_class_rt(emitter_ref, &class))
            .then_some(class)
    }

    /// The strict JSON class behind a zero-argument constructor call.
    pub(crate) fn json_constructor_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let Expr::Call(call) = strip_reference(expr) else {
            return None;
        };
        if !call.args.is_empty() {
            return None;
        }
        match path_last_name(&call.func)?.as_str() {
            "Object::new"
                if Runtime::json_model_class_rt(emitter_ref, "Object") =>
            {
                Some("Object".to_owned())
            }
            "Array::new"
                if Runtime::json_model_class_rt(emitter_ref, "Array") =>
            {
                Some("Array".to_owned())
            }
            _ => None,
        }
    }

    /// Whether the class name is the strict JSON model, not a user struct that
    /// happens to share its name.
    pub(crate) fn json_model_class_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        class: &str,
    ) -> bool {
        matches!(class, "Object" | "Array")
            && emitter_ref
                .program
                .struct_def(&emitter_ref.module, class)
                .is_none()
    }

    /// Whether the receiver is the strict JSON object model, whose Luau value
    /// is a string-keyed table rather than a list.
    pub(crate) fn json_object_receiver_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::strict(emitter_ref)
            && matches!(
                Runtime::class_of_receiver(emitter_ref, expr)
                    .or_else(|| Runtime::chained_json_class_rt(
                        emitter_ref,
                        expr
                    ))
                    .or_else(|| Runtime::json_constructor_class_rt(
                        emitter_ref,
                        expr
                    ))
                    .as_deref(),
                Some("Object")
            )
    }
}
