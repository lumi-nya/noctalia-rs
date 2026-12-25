use super::*;

/// Marker for a typed callback whose id differs by branch or was overwritten.
pub(crate) const UNRESOLVED_CALLBACK_ID: &str = "__unresolved_callback_id";

/// Marks an action binding whose id a reassignment or a branch left unknown.
pub(crate) const UNRESOLVED_ACTION_ID: &str = "__unresolved_action_id";

/// The value inside a `Some(...)` argument, or `None` for a `None` argument.
fn option_inner(argument: &Expr) -> Result<Option<&Expr>, Error> {
    let argument = strip_reference(argument);
    if let Expr::Path(path) = argument
        && path
            .path
            .segments
            .last()
            .is_some_and(|segment| segment.ident == "None")
    {
        return Ok(None);
    }
    match argument {
        Expr::Call(inner)
            if path_last_name(&inner.func).as_deref() == Some("Some") =>
        {
            Ok(Some(arg(&inner.args.iter().collect::<Vec<_>>(), 0, inner)?))
        }
        other => Ok(Some(other)),
    }
}
impl Runtime {
    /// Emits an `if` whose branches build ops, such as an op chosen per value.
    pub(crate) fn op_if_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprIf,
    ) -> Result<(), Error> {
        let let_frame = condition_contains_let(&item.cond);
        if let_frame {
            Runtime::push_let_frame(emitter_ref);
        }
        let condition = match *item.cond.clone() {
            Expr::Let(condition) => {
                match Runtime::let_condition(emitter_ref, &condition) {
                    Ok(text) => text,
                    Err(error) => {
                        if let_frame {
                            Runtime::pop_let_frame(emitter_ref);
                        }
                        return Err(error);
                    }
                }
            }
            other => Runtime::expr(emitter_ref, &other)?.0,
        };
        Runtime::line(emitter_ref, &format!("if {condition} then"));
        emitter_ref.indent = emitter_ref.indent.saturating_add(1);
        let block_result =
            Runtime::statement_block(emitter_ref, &item.then_branch);
        if let_frame {
            Runtime::pop_let_frame(emitter_ref);
        }
        block_result?;
        emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        if let Some((_, branch)) = &item.else_branch {
            Runtime::line(emitter_ref, "else");
            emitter_ref.indent = emitter_ref.indent.saturating_add(1);
            match &**branch {
                Expr::Block(block) => {
                    Runtime::statement_block(emitter_ref, &block.block)?
                }
                Expr::If(inner) => Runtime::op_if_rt(emitter_ref, inner)?,
                other => Runtime::op_expr(emitter_ref, other)?,
            }
            emitter_ref.indent = emitter_ref.indent.saturating_sub(1);
        }
        Runtime::line(emitter_ref, "end");
        Ok(())
    }

    pub(crate) fn op_struct_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        item: &syn::ExprStruct,
    ) -> Result<(), Error> {
        let mut fields = HashMap::new();
        for field in &item.fields {
            let Member::Named(member) = &field.member else {
                return Err(Error::at(
                    field.member.span(),
                    "unsupported op field",
                ));
            };
            fields.insert(member.to_string(), &field.expr);
        }
        let field = |name: &str| -> Result<&Expr, Error> {
            fields.get(name).copied().ok_or_else(|| {
                Error::at(
                    item.span(),
                    format!("op `{name}` is missing its `{name}` field"),
                )
            })
        };
        match name {
            "Log" => {
                let message = Runtime::expr(emitter_ref, field("message")?)?.0;
                Runtime::line(emitter_ref, &format!("noctalia.log({message})"));
            }
            "Notify" | "NotifyError" => {
                let title = Runtime::expr(emitter_ref, field("title")?)?.0;
                let body = Runtime::expr(emitter_ref, field("body")?)?.0;
                let options = match fields.get("options") {
                    Some(expr) => Runtime::expr(emitter_ref, expr)?.0,
                    None => "nil".to_owned(),
                };
                let function = if name == "Notify" {
                    "noctalia.notify"
                } else {
                    "noctalia.notifyError"
                };
                Runtime::line(
                    emitter_ref,
                    &format!("{function}({title}, {body}, {options})"),
                );
            }
            "SetInterval" => {
                let ms = Runtime::expr(emitter_ref, field("ms")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("__noctalia_timer_base_call({ms})"),
                );
            }
            "StateSet" => {
                let key = Runtime::expr(emitter_ref, field("key")?)?.0;
                let value = Runtime::expr(emitter_ref, field("value")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("state.set({key}, {value})"),
                );
            }
            "TogglePanel" => {
                let id = Runtime::expr(emitter_ref, field("id")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.togglePanel({id})"),
                );
            }
            "OpenSettings" => {
                Runtime::line(emitter_ref, "noctalia.openSettings()")
            }
            "BarText" => {
                let text = Runtime::expr(emitter_ref, field("text")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("barWidget.setText({text})"),
                );
            }
            "BarColor" => {
                let role = Runtime::expr(emitter_ref, field("role")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("barWidget.setColor({role})"),
                );
            }
            "BarVisible" => {
                let visible = Runtime::expr(emitter_ref, field("visible")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("barWidget.setVisible({visible})"),
                );
            }
            "BarTooltip" => {
                let value = Runtime::expr(emitter_ref, field("value")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("barWidget.setTooltip({value})"),
                );
            }
            "BarImage" => {
                let path = Runtime::expr(emitter_ref, field("path")?)?.0;
                let preserve =
                    Runtime::expr(emitter_ref, field("preserve")?)?.0;
                let width = Runtime::expr(emitter_ref, field("width")?)?.0;
                let height = Runtime::expr(emitter_ref, field("height")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "barWidget.setImage({path}, {preserve}, {width}, {height})"
                    ),
                );
            }
            "BarRender" => {
                let tree = Runtime::expr(emitter_ref, field("tree")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("barWidget.render({tree})"),
                );
            }
            "PanelRender" => {
                let tree = Runtime::expr(emitter_ref, field("tree")?)?.0;
                Runtime::line(emitter_ref, &format!("panel.render({tree})"));
            }
            "DesktopWidgetRender" => {
                let tree = Runtime::expr(emitter_ref, field("tree")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("desktopWidget.render({tree})"),
                );
            }
            "LayerShow" => {
                let id = Runtime::expr(emitter_ref, field("id")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.layer.show({id})"),
                );
            }
            "LayerHide" => {
                let id = Runtime::expr(emitter_ref, field("id")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.layer.hide({id})"),
                );
            }
            "LayerRender" => {
                let tree = Runtime::expr(emitter_ref, field("tree")?)?.0;
                Runtime::line(emitter_ref, &format!("layer.render({tree})"));
            }
            "LayerConfigure" => {
                let id = Runtime::expr(emitter_ref, field("id")?)?.0;
                let props = Runtime::expr(emitter_ref, field("props")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.layer.configure({id}, {props})"),
                );
            }
            "LauncherResults" => {
                let text = Runtime::expr(emitter_ref, field("text")?)?.0;
                let rows = Runtime::expr(emitter_ref, field("rows")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("launcher.setResults({text}, {rows})"),
                );
            }
            "RemoveFile" => {
                let path = Runtime::expr(emitter_ref, field("path")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.removeFile({path})"),
                );
            }
            "HostCall" => {
                emitter_ref.uses_host_call = true;
                let root = Runtime::expr(emitter_ref, field("root")?)?.0;
                let path = Runtime::expr(emitter_ref, field("path")?)?.0;
                let args = Runtime::expr(emitter_ref, field("args")?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("host_call({root}, {path}, {args})"),
                );
            }
            other => {
                return Err(Error::at(
                    item.span(),
                    format!(
                        "op `{other}` is not supported by the Luau compiler"
                    ),
                ));
            }
        }
        Ok(())
    }

    /// Records a notify action global that the host will call by name.
    pub(crate) fn notify_action_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        options: &Expr,
    ) -> Result<(), Error> {
        let Some(name) = json_action_name(options) else {
            return Ok(());
        };
        if !emitter_ref.has_action {
            return Err(Error::at(
                options.span(),
                "a notify action needs an action branch in strict mode",
            ));
        }
        if !is_identifier(&name) || is_luau_keyword(&name) {
            return Err(Error::at(
                options.span(),
                format!(
                    "notify action `{name}` is not a valid Luau global name"
                ),
            ));
        }
        let reserved = name == "update"
            || name == "onHostCallback"
            || name.starts_with("__strict_")
            || crate::CALLBACKS
                .iter()
                .any(|callback| callback.function == name);
        if reserved {
            return Err(Error::at(
                options.span(),
                format!(
                    "notify action `{name}` collides with a generated handler global"
                ),
            ));
        }
        emitter_ref.notify_actions.insert(name);
        Ok(())
    }
}

pub(super) fn qualified_variant<'a>(
    name: &'a str,
    root: &str,
) -> Option<&'a str> {
    let mut parts = name.rsplit("::");
    let variant = parts.next()?;
    (parts.next()? == root).then_some(variant)
}

pub(super) fn unsupported_op(name: &str) -> Option<String> {
    let variant = qualified_variant(name, "Op")?;
    let message = match variant {
        "http_bytes" => {
            "op `http_bytes` sends a raw byte body, which compiled Luau cannot build"
        }
        "query" => {
            "op `query` needs a response path, which compiled Luau cannot allocate"
        }
        _ => return None,
    };
    Some(message.to_owned())
}

pub(super) fn op_constructor(name: &str) -> Option<String> {
    let variant = qualified_variant(name, "Op")?;
    let supported = [
        "log",
        "log_static",
        "state",
        "state_watch",
        "set_interval",
        "host_call",
        "notify",
        "notify_with_options",
        "notify_error",
        "notify_error_with_options",
        "copy",
        "copy_with_mime",
        "open_path",
        "run",
        "run_with_timeout",
        "run_stream",
        "http",
        "copy_bytes",
        "write_file_bytes",
        "http_bytes",
        "query",
        "state_watch_callback",
        "run_callback",
        "run_callback_with_timeout",
        "run_stream_callback",
        "http_callback",
        "osd",
        "set_wallpaper",
        "set_wallpaper_on",
        "reveal_path",
        "run_in_terminal",
    ];
    supported.contains(&variant).then(|| variant.to_owned())
}

pub(super) fn is_ops_push(emitter: &Emitter<'_>, call: &ExprCall) -> bool {
    let Expr::MethodCall(method) = &*call.func else {
        return false;
    };
    if method.method != "push" || call.args.len() != 1 {
        return false;
    }
    call.args.first().is_some_and(is_op_expr)
        && path_ident(&method.receiver)
            .and_then(|name| Runtime::lookup(emitter, &name))
            .is_some_and(|ty| ty.base == Base::Ops)
}

pub(super) fn is_op_expr(expr: &Expr) -> bool {
    match expr {
        Expr::Struct(item) => {
            let segments = item.path.segments.iter().collect::<Vec<_>>();
            segments.len() >= 2
                && segments
                    .get(segments.len().saturating_sub(2))
                    .is_some_and(|segment| segment.ident == "Op")
        }
        Expr::Call(call) => path_last_name(&call.func)
            .is_some_and(|name| op_constructor(&name).is_some()),
        Expr::Path(path) => path_last_name(&Expr::Path(path.clone()))
            .is_some_and(|name| name == "Op::OpenSettings"),
        Expr::If(item) => {
            block_tail_is_op(&item.then_branch)
                || item.else_branch.as_ref().is_some_and(|(_, branch)| {
                    match &**branch {
                        Expr::Block(block) => block_tail_is_op(&block.block),
                        other => is_op_expr(other),
                    }
                })
        }
        _ => false,
    }
}

fn block_tail_is_op(block: &syn::Block) -> bool {
    matches!(block.stmts.last(), Some(Stmt::Expr(expr, _)) if is_op_expr(expr))
}

/// Whether `expr` is a `ui::<variant>(...)` call.
pub(super) fn is_ui_marker_call(expr: &Expr, variant: &str) -> bool {
    let Expr::Call(call) = strip_reference(expr) else {
        return false;
    };
    path_last_name(&call.func).is_some_and(|name| {
        qualified_variant(&name, "ui").is_some_and(|found| found == variant)
    })
}

/// A host path made only of string literals.
pub(super) fn literal_path(expr: &Expr) -> Result<Vec<String>, Error> {
    let expr = strip_reference(expr);
    let Expr::Array(array) = expr else {
        return Err(Error::at(
            expr.span(),
            "strict host resolution needs a literal path",
        ));
    };
    let mut result = Vec::new();
    for element in &array.elems {
        let Some(value) = literal_string(element) else {
            return Err(Error::at(
                element.span(),
                "strict host resolution needs a literal path",
            ));
        };
        result.push(value);
    }
    Ok(result)
}

/// Which typed handle a constructor builds.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum TypedHandle {
    Callback,
    Action,
}

/// The id of a typed handle constructor.
///
/// `Callback::<Row>::new()`, `callback::<Row>()`, `Callback::named("row")`
/// and their `Action` counterparts are recognized. The id comes from the
/// outer type name, which is the same spelling the library reads with
/// `type_name::<T>()`.
pub(super) fn typed_handle_call(
    call: &syn::ExprCall,
    kind: TypedHandle,
    program: &Program,
    module: &str,
) -> Option<String> {
    let Expr::Path(path) = &*call.func else {
        return None;
    };
    let segments = path.path.segments.iter().collect::<Vec<_>>();
    let last = segments.last()?.ident.to_string();
    let root = if kind == TypedHandle::Callback {
        "Callback"
    } else {
        "Action"
    };
    if last == "named" {
        if segments.get(segments.len().saturating_sub(2))?.ident != root {
            return None;
        }
        let argument =
            arg(&call.args.iter().collect::<Vec<_>>(), 0, call).ok()?;
        let Expr::Lit(ExprLit {
            lit: Lit::Str(value),
            ..
        }) = strip_reference(argument)
        else {
            return None;
        };
        return Some(value.value());
    }
    let (name, segment) = if last == "new" {
        let name = segments.get(segments.len().saturating_sub(2))?;
        (name, name)
    } else {
        (segments.last()?, segments.last()?)
    };
    let matches = name.ident == root
        || (kind == TypedHandle::Callback && name.ident == "callback")
        || (kind == TypedHandle::Action && name.ident == "action");
    if !matches {
        return None;
    }
    let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
        return None;
    };
    let syn::GenericArgument::Type(ty) = arguments.args.first()? else {
        return None;
    };
    let id = type_ident(ty)?;
    if !is_known_id(&id) && !program.has_type(module, &id) {
        return None;
    }
    Some(id)
}

/// The id of a typed handle expression.
pub(super) fn typed_handle_expr(
    expr: &Expr,
    kind: TypedHandle,
    program: &Program,
    module: &str,
) -> Option<String> {
    let Expr::Call(call) = strip_reference(expr) else {
        return None;
    };
    typed_handle_call(call, kind, program, module)
}

fn type_ident(ty: &syn::Type) -> Option<String> {
    match ty {
        syn::Type::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        syn::Type::Reference(reference) => {
            type_ident(&reference.elem).map(|id| format!("&{id}"))
        }
        syn::Type::Paren(paren) => type_ident(&paren.elem),
        syn::Type::Group(group) => type_ident(&group.elem),
        syn::Type::Tuple(_) => None,
        _ => None,
    }
}

/// Type names whose `type_name` tail is the same as their source spelling.
fn is_known_id(id: &str) -> bool {
    matches!(
        id,
        "Value"
            | "String"
            | "str"
            | "&str"
            | "bool"
            | "char"
            | "i8"
            | "i16"
            | "i32"
            | "i64"
            | "i128"
            | "isize"
            | "u8"
            | "u16"
            | "u32"
            | "u64"
            | "u128"
            | "usize"
            | "f32"
            | "f64"
            | "Option"
            | "Result"
            | "Vec"
            | "Box"
            | "Cow"
    )
}

impl Runtime {
    pub(crate) fn record_pattern_events_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        pattern: &Pat,
    ) {
        if let Some(method) = Runtime::typed_event_method(emitter_ref, expr) {
            if let Ok(cases) = typed_patterns(pattern) {
                let unknown = cases.iter().any(|case| case.unknown);
                for case in cases {
                    if let Some(label) = case.label() {
                        emitter_ref.events.insert(label.to_owned());
                    }
                }
                if unknown {
                    for label in events::known_labels(method) {
                        emitter_ref.events.insert((*label).to_owned());
                    }
                }
            }
            return;
        }
        match pattern {
            Pat::Lit(literal) => Runtime::record_event(
                emitter_ref,
                expr,
                &Expr::Lit(literal.clone()),
                false,
            ),
            Pat::Or(or) => {
                for case in &or.cases {
                    Runtime::record_pattern_events(emitter_ref, expr, case);
                }
            }
            Pat::Paren(paren) => {
                Runtime::record_pattern_events(emitter_ref, expr, &paren.pat)
            }
            _ => {}
        }
    }

    pub(crate) fn record_event_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        event: &Expr,
        literal: &Expr,
        negated: bool,
    ) {
        if !Runtime::is_event_expr(emitter_ref, event) {
            return;
        }
        let label = match literal {
            Expr::Lit(ExprLit {
                lit: Lit::Str(value),
                ..
            }) => Some(value.value()),
            other => Runtime::typed_variant_label(emitter_ref, other)
                .map(str::to_owned),
        };
        if let Some(label) = label {
            if negated {
                emitter_ref.negative_events.insert(label);
            } else {
                emitter_ref.events.insert(label);
            }
        }
    }

    pub(crate) fn is_ctx_expr_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        let Expr::Path(path) = expr else {
            return false;
        };
        path.path.get_ident().is_some_and(|ident| {
            let name = ident.to_string();
            name == emitter_ref.ctx
                || Runtime::lookup(emitter_ref, &name) == Some(Ty::CONTEXT)
        })
    }

    pub(crate) fn is_event_expr_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        match expr {
            Expr::Field(field) => {
                Runtime::is_ctx_expr(emitter_ref, &field.base)
                    && matches!(&field.member, Member::Named(name) if name == "event")
            }
            Expr::MethodCall(call) => {
                (Runtime::is_event_expr(emitter_ref, &call.receiver)
                    && call.method == "as_str")
                    || Runtime::typed_event_method(emitter_ref, expr).is_some()
            }
            Expr::Paren(paren) => {
                Runtime::is_event_expr(emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::is_event_expr(emitter_ref, &group.expr)
            }
            _ => false,
        }
    }

    pub(crate) fn typed_event_method_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<&'static str> {
        let Expr::MethodCall(call) = expr else {
            return None;
        };
        if !Runtime::is_ctx_expr(emitter_ref, &call.receiver)
            || !call.args.is_empty()
        {
            return None;
        }
        events::TYPED_EVENT_METHODS
            .iter()
            .copied()
            .find(|name| call.method == *name)
    }

    pub(crate) fn typed_variant_label_rt<'emitter>(
        _emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<&'static str> {
        let Expr::Path(path) = expr else {
            return None;
        };
        let name = path.path.segments.last()?.ident.to_string();
        events::variant_label(&name)
    }

    pub(crate) fn op_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        emitter_ref.emitted = true;
        match expr {
            Expr::Struct(item) => {
                let segments = item
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                if segments.len() < 2
                    || segments.get(segments.len().saturating_sub(2))
                        != Some(&"Op".to_owned())
                {
                    return Err(Error::at(
                        item.span(),
                        "expected an Op constructor",
                    ));
                }
                let name = segments.last().cloned().unwrap_or_default();
                Runtime::op_struct_rt(emitter_ref, &name, item)
            }
            Expr::Call(call) => {
                let name = path_last_name(&call.func).ok_or_else(|| {
                    Error::at(call.span(), "unsupported op expression")
                })?;
                let variant =
                    name.rsplit("::").next().unwrap_or(&name).to_owned();
                if op_constructor(&name).is_some() {
                    return Runtime::op_call(emitter_ref, call, &variant);
                }
                if variant == "query" && Runtime::strict(emitter_ref) {
                    return Runtime::op_query_rt(emitter_ref, call);
                }
                if let Some(message) = unsupported_op(&name) {
                    return Err(Error::at(call.span(), message));
                }
                Err(Error::at(call.span(), "expected an Op constructor"))
            }
            Expr::If(item) => Runtime::op_if_rt(emitter_ref, item),
            Expr::Paren(paren) => Runtime::op_expr(emitter_ref, &paren.expr),
            Expr::Group(group) => Runtime::op_expr(emitter_ref, &group.expr),
            Expr::Path(path) => {
                let segments = path
                    .path
                    .segments
                    .iter()
                    .map(|segment| segment.ident.to_string())
                    .collect::<Vec<_>>();
                let name = if segments.len() >= 2
                    && segments.get(segments.len().saturating_sub(2))
                        == Some(&"Op".to_owned())
                {
                    segments.last().cloned().unwrap_or_default()
                } else {
                    String::new()
                };
                if name == "OpenSettings" {
                    Runtime::line(emitter_ref, "noctalia.openSettings()");
                    Ok(())
                } else {
                    Err(Error::at(
                        expr.span(),
                        format!("op `{name}` is not supported"),
                    ))
                }
            }
            other => Err(Error::at(other.span(), "expected an Op constructor")),
        }
    }

    /// The host-callback marker for a callback-id argument, or `None` when the
    /// argument is `None`. Compiled Luau names its callbacks, so the runtime
    /// hands the payload back to the entry's `onHostCallback`.
    pub(crate) fn callback_marker_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
    ) -> Result<Option<String>, Error> {
        let Some(argument) = args.get(index) else {
            return Ok(None);
        };
        let Some(inner) = option_inner(argument)? else {
            return Ok(None);
        };
        if Runtime::strict(emitter_ref) {
            return Ok(Some(Runtime::strict_callback(
                emitter_ref,
                inner,
                inner.span(),
            )?));
        }
        let text = if let Some(id) = Runtime::typed_callback_id_checked_rt(
            emitter_ref,
            inner,
            inner.span(),
        )? {
            crate::quote(&id)
        } else {
            Runtime::expr(emitter_ref, inner)?.0
        };
        Ok(Some(format!("{{ __host_callback = {text} }}")))
    }

    /// The raw callback id for a strict handle helper, or `None` when the
    /// argument is `None`. The helper captures the id once and wraps it in a
    /// closure, so the host still sees a real API 57 function.
    pub(crate) fn strict_callback_id_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
    ) -> Result<Option<String>, Error> {
        let Some(argument) = args.get(index) else {
            return Ok(None);
        };
        let Some(inner) = option_inner(argument)? else {
            return Ok(None);
        };
        if !emitter_ref.has_host_callback {
            return Err(Error::at(
                inner.span(),
                "a handle callback needs a host_callback branch in strict mode",
            ));
        }
        let text = if let Some(id) = Runtime::typed_callback_id_checked_rt(
            emitter_ref,
            inner,
            inner.span(),
        )? {
            if !matches!(inner, Expr::Call(_) | Expr::Path(_)) {
                return Err(Error::at(
                    inner.span(),
                    "a typed callback expression with effects is not supported by strict handles",
                ));
            }
            crate::quote(&id)
        } else {
            Runtime::expr(emitter_ref, inner)?.0
        };
        Ok(Some(text))
    }

    /// The strict callback value: a real closure for a callback id.
    pub(crate) fn strict_callback_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        inner: &Expr,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        if !emitter_ref.has_host_callback {
            return Err(Error::at(
                span,
                "a callback needs a host_callback branch in strict mode",
            ));
        }
        if is_ui_marker_call(inner, "callback") {
            return Ok(Runtime::expr(emitter_ref, inner)?.0);
        }
        let id = if let Some(id) = Runtime::typed_callback_id_checked_rt(
            emitter_ref,
            inner,
            inner.span(),
        )? {
            crate::quote(&id)
        } else {
            Runtime::expr(emitter_ref, inner)?.0
        };
        emitter_ref.uses_callback_dispatch = true;
        Ok(strict::closure(strict::CALLBACK_DISPATCH, &id))
    }

    /// The strict callback closure for an id already held in a local.
    pub(crate) fn strict_callback_local_id_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        id: &str,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        if !emitter_ref.has_host_callback {
            return Err(Error::at(
                span,
                "a callback needs a host_callback branch in strict mode",
            ));
        }
        emitter_ref.uses_callback_dispatch = true;
        Ok(strict::closure(strict::CALLBACK_DISPATCH, id))
    }

    /// The stable id of a typed callback, at the call site or in a local.
    pub(crate) fn typed_callback_id_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let expr = strip_reference(expr);
        if let Some(id) = typed_handle_expr(
            expr,
            TypedHandle::Callback,
            emitter_ref.program,
            &emitter_ref.module,
        ) {
            return Some(id);
        }
        match expr {
            Expr::Path(path) => {
                let start = path.span().start();
                let key =
                    (emitter_ref.module.clone(), start.line, start.column);
                if let Some(id) = emitter_ref.block_callback_ids.get(&key) {
                    return Some(id.clone());
                }
                let name = path.path.get_ident()?.to_string();
                emitter_ref
                    .callback_ids
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(&name).cloned())
            }
            Expr::Block(block) => {
                if let Some(Stmt::Expr(tail, _)) = block.block.stmts.last() {
                    let start = tail.span().start();
                    let key =
                        (emitter_ref.module.clone(), start.line, start.column);
                    if let Some(id) = emitter_ref.block_callback_ids.get(&key) {
                        return Some(id.clone());
                    }
                }
                block
                    .block
                    .stmts
                    .last()
                    .and_then(|statement| match statement {
                        Stmt::Expr(expr, _) => {
                            Runtime::typed_callback_id(emitter_ref, expr)
                        }
                        _ => None,
                    })
            }
            Expr::If(item) => {
                let then =
                    item.then_branch.stmts.last().and_then(|statement| {
                        match statement {
                            Stmt::Expr(expr, _) => {
                                Runtime::typed_callback_id(emitter_ref, expr)
                            }
                            _ => None,
                        }
                    });
                let otherwise =
                    item.else_branch.as_ref().and_then(|(_, branch)| {
                        match &**branch {
                            Expr::Block(block) => {
                                block.block.stmts.last().and_then(|statement| {
                                    match statement {
                                        Stmt::Expr(expr, _) => {
                                            Runtime::typed_callback_id(
                                                emitter_ref,
                                                expr,
                                            )
                                        }
                                        _ => None,
                                    }
                                })
                            }
                            other => {
                                Runtime::typed_callback_id(emitter_ref, other)
                            }
                        }
                    });
                match (then, otherwise) {
                    (Some(left), Some(right)) if left == right => Some(left),
                    _ => Some(UNRESOLVED_CALLBACK_ID.to_owned()),
                }
            }
            _ => None,
        }
    }

    /// The stable id of a typed action handle, at the call site or in a local.
    ///
    /// The unresolved marker comes back as-is; a caller that emits a handler
    /// must reject it.
    pub(crate) fn typed_action_id_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        let expr = strip_reference(expr);
        if let Some(id) = typed_handle_expr(
            expr,
            TypedHandle::Action,
            emitter_ref.program,
            &emitter_ref.module,
        ) {
            return Some(id);
        }
        match expr {
            Expr::Path(path) => {
                let start = path.span().start();
                let key =
                    (emitter_ref.module.clone(), start.line, start.column);
                if let Some(id) = emitter_ref.block_action_ids.get(&key) {
                    return Some(id.clone());
                }
                let name = path.path.get_ident()?.to_string();
                emitter_ref
                    .action_ids
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(&name).cloned())
            }
            Expr::Block(block) => {
                if let Some(Stmt::Expr(tail, _)) = block.block.stmts.last() {
                    let start = tail.span().start();
                    let key =
                        (emitter_ref.module.clone(), start.line, start.column);
                    if let Some(id) = emitter_ref.block_action_ids.get(&key) {
                        return Some(id.clone());
                    }
                }
                block
                    .block
                    .stmts
                    .last()
                    .and_then(|statement| match statement {
                        Stmt::Expr(expr, _) => {
                            Runtime::typed_action_id(emitter_ref, expr)
                        }
                        _ => None,
                    })
            }
            Expr::If(item) => {
                let then =
                    item.then_branch.stmts.last().and_then(|statement| {
                        match statement {
                            Stmt::Expr(expr, _) => {
                                Runtime::typed_action_id(emitter_ref, expr)
                            }
                            _ => None,
                        }
                    });
                let otherwise =
                    item.else_branch.as_ref().and_then(|(_, branch)| {
                        match &**branch {
                            Expr::Block(block) => {
                                block.block.stmts.last().and_then(|statement| {
                                    match statement {
                                        Stmt::Expr(expr, _) => {
                                            Runtime::typed_action_id(
                                                emitter_ref,
                                                expr,
                                            )
                                        }
                                        _ => None,
                                    }
                                })
                            }
                            other => {
                                Runtime::typed_action_id(emitter_ref, other)
                            }
                        }
                    });
                match (then, otherwise) {
                    (Some(left), Some(right)) if left == right => Some(left),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    /// Updates the scope that owns an action binding.
    pub(crate) fn set_action_id_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        id: Option<String>,
    ) {
        for scope in emitter_ref.action_ids.iter_mut().rev() {
            if scope.contains_key(name) {
                match id {
                    Some(id) => {
                        scope.insert(name.to_owned(), id);
                    }
                    None => {
                        scope.remove(name);
                    }
                }
                return;
            }
        }
        if let (Some(id), Some(scope)) = (id, emitter_ref.action_ids.last_mut())
        {
            scope.insert(name.to_owned(), id);
        }
    }

    /// Updates the scope that owns a callback binding.
    ///
    /// A reassignment cannot keep a compile-time id, because a later branch
    /// may take a different path through the assignment.
    pub(crate) fn set_callback_id_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        id: Option<String>,
    ) {
        for scope in emitter_ref.callback_ids.iter_mut().rev() {
            if scope.contains_key(name) {
                match id {
                    Some(id) => {
                        scope.insert(name.to_owned(), id);
                    }
                    None => {
                        scope.remove(name);
                    }
                }
                return;
            }
        }
        if let (Some(id), Some(scope)) =
            (id, emitter_ref.callback_ids.last_mut())
        {
            scope.insert(name.to_owned(), id);
        }
    }

    /// Reads a typed callback id, failing closed when one branch or a later
    /// assignment left it unknown.
    pub(crate) fn typed_callback_id_checked_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
        span: proc_macro2::Span,
    ) -> Result<Option<String>, Error> {
        let Some(id) = Runtime::typed_callback_id(emitter_ref, expr) else {
            return Ok(None);
        };
        if id == UNRESOLVED_CALLBACK_ID {
            return Err(Error::at(
                span,
                "a typed callback id must resolve to one id at compile time",
            ));
        }
        Ok(Some(id))
    }

    /// A strict `Op::query`: the direct member call plus the response envelope.
    pub(crate) fn op_query_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
    ) -> Result<(), Error> {
        let args = call.args.iter().collect::<Vec<_>>();
        let root_expr = arg(&args, 1, call)?;
        let Some(root) = literal_string(root_expr) else {
            return Err(Error::at(
                root_expr.span(),
                "strict host resolution needs a literal root",
            ));
        };
        let path_expr = arg(&args, 2, call)?;
        let path = literal_path(path_expr)?;
        let values = Runtime::expr(emitter_ref, arg(&args, 3, call)?)?.0;
        let response = Runtime::expr(emitter_ref, arg(&args, 4, call)?)?.0;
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
        let ok = Runtime::temp(emitter_ref);
        let value = Runtime::temp(emitter_ref);
        let error = Runtime::temp(emitter_ref);
        let envelope = Runtime::temp(emitter_ref);
        emitter_ref.uses_unpack = true;
        emitter_ref.uses_pcall = true;
        Runtime::line(
            emitter_ref,
            &format!(
                "local {ok}, {value}, {error} = __pcall(function() return {full}(__unpack({values})) end)"
            ),
        );
        Runtime::line(emitter_ref, &format!("local {envelope}"));
        Runtime::line(
            emitter_ref,
            &format!(
                "if {ok} then {envelope} = {{ ok = true, value = {value}, error = {error} }} else {envelope} = {{ ok = false, error = tostring({value}) }} end"
            ),
        );
        Runtime::line(
            emitter_ref,
            &format!(
                "noctalia.writeFile({response}, noctalia.json.encode({envelope}))"
            ),
        );
        Ok(())
    }

    /// The value inside a `Some(...)` argument, or `nil` for `None`.
    pub(crate) fn option_value_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        argument: &Expr,
    ) -> Result<String, Error> {
        let Some(inner) = option_inner(argument)? else {
            return Ok("nil".to_owned());
        };
        Ok(Runtime::expr(emitter_ref, inner)?.0)
    }

    pub(crate) fn op_call_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        name: &str,
    ) -> Result<(), Error> {
        let args = call.args.iter().collect::<Vec<_>>();
        match name {
            "log" | "log_static" => {
                let message =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(emitter_ref, &format!("noctalia.log({message})"));
            }
            "state" => {
                let key = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let value = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("state.set({key}, {value})"),
                );
            }
            "state_watch" | "state_watch_callback" => {
                let key = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let id_expr = arg(&args, 1, call)?;
                if Runtime::strict(emitter_ref) {
                    let callback = Runtime::strict_callback(
                        emitter_ref,
                        id_expr,
                        id_expr.span(),
                    )?;
                    Runtime::line(
                        emitter_ref,
                        &format!("state.watch({key}, {callback})"),
                    );
                } else {
                    let id = if let Some(id) =
                        Runtime::typed_callback_id_checked_rt(
                            emitter_ref,
                            id_expr,
                            id_expr.span(),
                        )? {
                        crate::quote(&id)
                    } else {
                        Runtime::expr(emitter_ref, id_expr)?.0
                    };
                    Runtime::line(
                        emitter_ref,
                        &format!(
                            "state.watch({key}, {{ __host_callback = {id} }})"
                        ),
                    );
                }
            }
            "run" | "run_callback" => {
                let command =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let callback = Runtime::callback_marker(emitter_ref, &args, 1)?;
                let line = match callback {
                    Some(marker) => {
                        format!("noctalia.runAsync({command}, {marker})")
                    }
                    None => format!("noctalia.runAsync({command})"),
                };
                Runtime::line(emitter_ref, &line);
            }
            "run_with_timeout" | "run_callback_with_timeout" => {
                let command =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let callback = Runtime::callback_marker(emitter_ref, &args, 1)?
                    .unwrap_or_else(|| "nil".to_owned());
                let timeout = match args.get(2) {
                    Some(timeout) => {
                        Runtime::expr(emitter_ref, strip_reference(timeout))?.0
                    }
                    None => "nil".to_owned(),
                };
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "noctalia.runAsync({command}, {callback}, {timeout})"
                    ),
                );
            }
            "run_stream" | "run_stream_callback" => {
                let command =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let callback = Runtime::callback_marker(emitter_ref, &args, 1)?
                    .ok_or_else(|| {
                        Error::at(
                            call.span(),
                            "op `run_stream` needs a callback id",
                        )
                    })?;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.runStream({command}, {callback})"),
                );
            }
            "http" | "http_callback" => {
                let request =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let callback = Runtime::callback_marker(emitter_ref, &args, 1)?;
                let line = match callback {
                    Some(marker) => {
                        format!("noctalia.http({request}, {marker})")
                    }
                    None => format!("noctalia.http({request})"),
                };
                Runtime::line(emitter_ref, &line);
            }
            "set_interval" => {
                let ms = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("__noctalia_timer_base_call({ms})"),
                );
            }
            "host_call" => {
                emitter_ref.uses_host_call = true;
                let root = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let path = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                let value = Runtime::expr(emitter_ref, arg(&args, 2, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("host_call({root}, {path}, {value})"),
                );
            }
            "notify" | "notify_with_options" => {
                let title = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let body = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                let options = if name == "notify_with_options" {
                    let option_expr = arg(&args, 2, call)?;
                    if Runtime::strict(emitter_ref) {
                        Runtime::notify_action_rt(emitter_ref, option_expr)?;
                    }
                    Runtime::expr(emitter_ref, option_expr)?.0
                } else {
                    "nil".to_owned()
                };
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.notify({title}, {body}, {options})"),
                );
            }
            "notify_error" | "notify_error_with_options" => {
                let title = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let body = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                let options = if name == "notify_error_with_options" {
                    let option_expr = arg(&args, 2, call)?;
                    if Runtime::strict(emitter_ref) {
                        Runtime::notify_action_rt(emitter_ref, option_expr)?;
                    }
                    Runtime::expr(emitter_ref, option_expr)?.0
                } else {
                    "nil".to_owned()
                };
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "noctalia.notifyError({title}, {body}, {options})"
                    ),
                );
            }
            "copy" => {
                let text = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.copyToClipboard({text})"),
                );
            }
            "copy_with_mime" => {
                let text = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let mime = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.copyToClipboard({text}, {mime})"),
                );
            }
            "open_path" => {
                let path = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.openPath({path})"),
                );
            }
            "reveal_path" => {
                let path = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.revealPath({path})"),
                );
            }
            "osd" => {
                let icon = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let value = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                let extra =
                    Runtime::option_value(emitter_ref, arg(&args, 2, call)?)?;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.osd.show({icon}, {value}, {extra})"),
                );
            }
            "set_wallpaper" => {
                let path = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.setWallpaper({path})"),
                );
            }
            "set_wallpaper_on" => {
                let connector =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let path = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.setWallpaper({connector}, {path})"),
                );
            }
            "run_in_terminal" => {
                let command =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.runInTerminal({command})"),
                );
            }
            "query" => {
                if Runtime::strict(emitter_ref) {
                    Runtime::op_query_rt(emitter_ref, call)?;
                } else {
                    return Err(Error::at(
                        call.span(),
                        "op `query` needs a response path, which compiled Luau cannot allocate",
                    ));
                }
            }
            "copy_bytes" if Runtime::strict(emitter_ref) => {
                let bytes = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let mime = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.copyToClipboard({bytes}, {mime})"),
                );
            }
            "write_file_bytes" if Runtime::strict(emitter_ref) => {
                let path = Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let bytes = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                Runtime::line(
                    emitter_ref,
                    &format!("noctalia.writeFile({path}, {bytes})"),
                );
            }
            "http_bytes" if Runtime::strict(emitter_ref) => {
                let request =
                    Runtime::expr(emitter_ref, arg(&args, 0, call)?)?.0;
                let bytes = Runtime::expr(emitter_ref, arg(&args, 1, call)?)?.0;
                let callback = match args.get(2) {
                    Some(callback) => Runtime::strict_callback(
                        emitter_ref,
                        callback,
                        callback.span(),
                    )?,
                    None => "nil".to_owned(),
                };
                Runtime::line(
                    emitter_ref,
                    &format!(
                        "noctalia.http((function(__r) __r.body = {bytes}; return __r end)({request}), {callback})"
                    ),
                );
            }
            other => {
                return Err(Error::at(
                    call.span(),
                    format!("op constructor `{other}` is not supported"),
                ));
            }
        }
        Ok(())
    }
}
