use super::*;

impl<'a> Emitter<'a> {
    /// A `unwrap_or_else` fallback, which may be `Default::default` itself.
    pub(super) fn fallback(
        &mut self,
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
        self.invoke_arg(expr, &[])
    }

    /// `Type::default` used as a callback value, such as
    /// `get_or_insert_with(WidgetState::default)`.
    fn default_reference(
        &mut self,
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
        if let Some((module, function)) =
            self.program.resolve_method(&self.module, &class, "default")
        {
            let function = function.clone();
            let helper = Helper {
                module,
                name: format!("{class}::default"),
                function,
                class: Some(class.clone()),
            };
            let value = self.inline_resolved(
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
        let text = default_value(self, &ty, expr.span())?;
        Ok(Some((text, type_hint(&ty))))
    }

    /// Inlines a crate function used as a callback value, such as
    /// `map(lua_text)` or `unwrap_or_else(default_snapshot)`.
    pub(super) fn function_reference(
        &mut self,
        expr: &Expr,
        values: &[String],
    ) -> Result<OptionalValue, Error> {
        if let Some(value) = self.default_reference(expr, values)? {
            return Ok(Some(value));
        }
        let Expr::Path(path) = strip_reference(expr) else {
            return Ok(None);
        };
        let Some(segments) = path_segments(&path.path) else {
            return Ok(None);
        };
        let Some(resolved) = self.program.resolve(&self.module, &segments)
        else {
            return Ok(None);
        };
        let helper = Helper {
            module: resolved.module.clone(),
            name: segments.join("::"),
            function: resolved.function.clone(),
            class: None,
        };
        let local = self.local_helper_name(&helper);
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
                && self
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
        self.inline_resolved(helper, Inline::Value, expr.span(), bindings)
    }

    pub(super) fn call(
        &mut self,
        call: &ExprCall,
    ) -> Result<(String, Ty), Error> {
        if let Some(id) = typed_handle_call(
            call,
            TypedHandle::Callback,
            self.program,
            &self.module,
        ) {
            let quoted = crate::quote(&id);
            if self.strict() {
                if !self.has_host_callback {
                    return Err(Error::at(
                        call.span(),
                        "a typed callback needs a host_callback branch in strict mode",
                    ));
                }
                self.uses_callback_dispatch = true;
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
            self.program,
            &self.module,
        ) {
            let quoted = crate::quote(&name);
            if self.strict() {
                if !self.has_action {
                    return Err(Error::at(
                        call.span(),
                        "a typed action needs an action branch in strict mode",
                    ));
                }
                let global = strict::action_global(&name);
                self.actions.insert(name);
                return Ok((format!("\"{global}\""), Ty::VALUE));
            }
            return Ok((format!("{{ __call = {quoted} }}"), Ty::VALUE));
        }
        let args = call.args.iter().collect::<Vec<_>>();
        if let Some(value) = self.config_from_ctx(call, &args)? {
            return Ok(value);
        }
        if let Some(name) = path_last_name(&call.func) {
            if !name.contains("::")
                && self.lookup(&name).is_some()
                && !self.is_ctx_expr(&call.func)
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
                        self.invalidate_literal_json_props(&source);
                    }
                    values.push(self.expr(argument)?.0);
                }
                return Ok((
                    format!("{name}({})", values.join(", ")),
                    Ty::VALUE,
                ));
            }
            if self.program.tuple_struct_len(&self.module, &name)
                == Some(args.len())
            {
                let mut values = Vec::new();
                let mut shapes = Vec::new();
                let mut all_bytes = true;
                let mut any_bytes = false;
                for argument in &args {
                    let (text, ty) = self.expr(argument)?;
                    all_bytes = all_bytes && ty.base == Base::Bytes;
                    any_bytes = any_bytes || ty.base == Base::Bytes || ty.bytes;
                    shapes.push(TupleShape::Leaf(ty));
                    values.push(text);
                }
                let text = format!("{{ {} }}", values.join(", "));
                self.tuple_expr_shapes.insert(text.clone(), shapes);
                let ty = Ty {
                    element: all_bytes.then_some(Base::Bytes),
                    bytes: any_bytes,
                    ..Ty::VALUE
                };
                return Ok((text, ty));
            }
            if self.strict()
                && args.len() == 1
                && (name.ends_with("::ByteBuf::new")
                    || name.ends_with("::ByteBuf::from"))
            {
                return self.byte_text_arg(arg(&args, 0, call)?);
            }
            if self.strict()
                && args.len() == 1
                && (name.ends_with("::Bytes::new")
                    || name.ends_with("::Bytes::from"))
            {
                return self.byte_text_arg(arg(&args, 0, call)?);
            }
            if let Some(value) = self.mem_place_call(call, &name, &args)? {
                return Ok(value);
            }
            match name.as_str() {
                name @ ("Some" | "Option::Some")
                    if name == "Some" || self.strict() =>
                {
                    let (text, mut ty) = self.expr(arg(&args, 0, call)?)?;
                    if self.strict() {
                        ty.optional = true;
                        ty.absent = false;
                    }
                    return Ok((text, ty));
                }
                "drop" => {
                    let _ = self.expr(arg(&args, 0, call)?)?;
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
                    let left = self.expr(arg(&args, 0, call)?)?.0;
                    let right = self.expr(arg(&args, 1, call)?)?.0;
                    return Ok((
                        format!("math.max({left}, {right})"),
                        Ty::VALUE,
                    ));
                }
                "std::cmp::min" | "cmp::min" => {
                    let left = self.expr(arg(&args, 0, call)?)?.0;
                    let right = self.expr(arg(&args, 1, call)?)?.0;
                    return Ok((
                        format!("math.min({left}, {right})"),
                        Ty::VALUE,
                    ));
                }
                "SystemTime::now" => {
                    return Ok(("noctalia.nowMs()".to_owned(), Ty::INT));
                }
                "ByteBuf::new" | "ByteBuf::from"
                    if self.strict() && args.len() == 1 =>
                {
                    return self.byte_string(arg(&args, 0, call)?);
                }
                "Bytes::new" | "Bytes::from" if args.len() == 1 => {
                    return self.byte_string(arg(&args, 0, call)?);
                }
                "Utf8Text::new" | "Utf8Text::from" if args.len() == 1 => {
                    return self.utf8_text(arg(&args, 0, call)?, call, false);
                }
                "Utf8Text::from_bytes" | "Utf8Text::try_from"
                    if args.len() == 1 =>
                {
                    return self.utf8_text(arg(&args, 0, call)?, call, true);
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
                    return self.expr(arg(&args, 0, call)?);
                }
                kind if kind.rsplit("::").nth(1) == Some("char")
                    && kind.ends_with("::from_u32")
                    && args.len() == 1 =>
                {
                    let (text, _) = self.expr(arg(&args, 0, call)?)?;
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
                    let (digit, _) = self.expr(arg(&args, 0, call)?)?;
                    let (radix, _) = self.expr(arg(&args, 1, call)?)?;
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
                    let text = self.byte_string(arg(&args, 0, call)?)?.0;
                    self.uses_utf8_check = true;
                    return Ok((
                        format!("__check_utf8({text})"),
                        Ty::result(Base::Str),
                    ));
                }
                "Err" => {
                    let (text, _) = self.expr(arg(&args, 0, call)?)?;
                    if self.helper_pair
                        || self.value_helper
                        || self.helper_result
                    {
                        return Ok((
                            format!("(function() return nil, {text} end)()"),
                            Ty::result(Base::Value),
                        ));
                    }
                    return Ok((
                        format!("(function() error({text}) end)()"),
                        Ty::result(Base::Value),
                    ));
                }
                kind if (kind == "std::process::id"
                    || kind == "process::id")
                    && !self.resolves_crate_function(call) =>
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
                && self.program.is_newtype(&self.module, &name)
            {
                let value = self.expr(arg(&args, 0, call)?)?.0;
                self.pending_class = Some(name.to_owned());
                return Ok((value, Ty::VALUE));
            }
            if let Some(value) = self.fs_call(call, &name, &args)? {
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
                let text = self.expr(arg(&args, 0, call)?)?.0;
                return Ok((text, Ty::VALUE));
            }
            if name == "env::var" || name == "std::env::var" {
                let key = self.expr(arg(&args, 0, call)?)?.0;
                return Ok((format!("noctalia.getenv({key})"), Ty::OPT_STR));
            }
            if (name == "env::args" || name == "std::env::args")
                && !self.resolves_crate_function(call)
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
                && !self.resolves_crate_function(call)
            {
                return Err(Error::at(
                    call.span(),
                    "`std::env::args_os` yields OsString values with no Luau equivalent; use `std::env::args`",
                ));
            }
            if name == "var_os" && !self.resolves_crate_function(call) {
                if args.len() != 1 {
                    return Err(Error::at(
                        call.span(),
                        "`std::env::var_os` takes one argument",
                    ));
                }
                let key = self.expr(arg(&args, 0, call)?)?.0;
                return Ok((format!("noctalia.getenv({key})"), Ty::OPT_PATH));
            }
            if name.ends_with("Number::from_f64") && args.len() == 1 {
                let value = self.expr(arg(&args, 0, call)?)?.0;
                return Ok((
                    format!(
                        "(function() local __value = {value}; if __value == __value and __value ~= math.huge and __value ~= -math.huge then return __value end end)()"
                    ),
                    Ty::OPT_FLOAT,
                ));
            }
            if self.strict()
                && crate::pure::call(&name).is_some()
                && !self.resolves_crate_function(call)
            {
                return self.pure_call(call, &name, &args);
            }
            if let Some(class) = name.strip_suffix("::default")
                && class != "Default"
            {
                let class = if class == "Self" {
                    self.self_class.clone().unwrap_or_else(|| class.to_owned())
                } else {
                    class.to_owned()
                };
                let ty: Type = syn::parse_str(&class).map_err(|error| {
                    Error::at(
                        call.span(),
                        format!("invalid default type: {error}"),
                    )
                })?;
                if let Some((module, function)) =
                    self.program.resolve_method(&self.module, &class, "default")
                {
                    let helper = Helper {
                        module,
                        name: format!("{class}::default"),
                        function: function.clone(),
                        class: Some(class.to_owned()),
                    };
                    let value = self.inline_resolved(
                        helper,
                        Inline::Value,
                        call.span(),
                        Vec::new(),
                    )?;
                    return value.ok_or_else(|| {
                        Error::at(call.span(), "helper did not produce a value")
                    });
                }
                return Ok((default_value(self, &ty, call.span())?, Ty::VALUE));
            }
            if name == "from_str" || name == "serde_json::from_str" {
                let text = self.expr(arg(&args, 0, call)?)?.0;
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
                let (text, value_ty) = self.expr(argument)?;
                if self.strict()
                    && (value_ty.base == Base::Bytes
                        || value_ty.bytes
                        || self.carries_bytes(argument))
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
                let list = self.expr(list)?.0;
                return Ok((
                    format!(
                        "(function() local __map = {{}} for _, __pair in ipairs({list}) do __map[__pair[1]] = __pair[2] end return __map end)()"
                    ),
                    Ty::TABLE,
                ));
            }
            if name.ends_with("::from_str_radix") {
                let text = self.expr(arg(&args, 0, call)?)?.0;
                let radix = self.expr(arg(&args, 1, call)?)?.0;
                return Ok((
                    format!("tonumber({text}, {radix})"),
                    Ty::result(Base::Int),
                ));
            }
            if let Some(variant) = qualified_variant(&name, "ui")
                && let Some(builder) = ui_marker(variant)
            {
                let argument = arg(&args, 0, call)?;
                if self.strict() {
                    return self.strict_ui_marker(
                        variant,
                        argument,
                        call.span(),
                    );
                }
                let value = self.expr(argument)?.0;
                return Ok((format!("{{ {builder} = {value} }}"), Ty::VALUE));
            }
            let variant_segments = match &*call.func {
                Expr::Path(path) => path_segments(&path.path),
                _ => None,
            };
            if let Some(segments) = variant_segments
                && let Some((variant, arity)) =
                    self.program.tuple_variant(&self.module, &segments)
                && arity == args.len()
            {
                let mut values = vec![quote(&variant)];
                for argument in &args {
                    values.push(self.expr(argument)?.0);
                }
                return Ok((format!("{{ {} }}", values.join(", ")), Ty::VALUE));
            }
            if let Some(value) = self.std_constructor(call, &args)? {
                return Ok(value);
            }
            if let Some(kind) = ui_constructor(&name, self.strict()) {
                return self.ui_node(call, kind);
            }
            if self.is_library_props_new(&name) && args.is_empty() {
                return self.props_new();
            }
            if name == "Props::new"
                && self.program.binds_renamed_type(&self.module, "Props")
            {
                return Err(Error::at(
                    call.span(),
                    "a crate type imported as `Props` cannot be called as Props::new; use its own name",
                ));
            }
            if let Some(value) = self.self_associated_call(call, &args)? {
                return Ok(value);
            }
            if let Some(value) = self.associated_call(call, &args)? {
                return Ok(value);
            }
            if name == "Props::new" {
                return Err(Error::at(
                    call.span(),
                    "Props::new needs `use noctalia_rs::Props` or a crate `Props` in scope; the binding could not be resolved",
                ));
            }
            if let Some(op) = op_constructor(&name) {
                self.op_call(call, &op)?;
                return Ok((String::new(), Ty::VOID));
            }
            if name == "Op::query" && self.strict() {
                return Err(Error::at(
                    call.span(),
                    "strict op `query` can only be pushed or returned as an Op",
                ));
            }
            if let Some(op) = unsupported_op(&name) {
                return Err(Error::at(call.span(), op));
            }
        }
        if let Some(value) = self.inline_call(call, Inline::Value)? {
            return Ok(value);
        }
        let label = path_last_name(&call.func).unwrap_or_default();
        if self.strict() && crate::pure::allowlisted(&label) {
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

    /// `std::fs`, `std::path` and the path calls of `std::env`. Every host
    /// mapping goes through the API 57 members the fixture declares.
    fn fs_call(
        &mut self,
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
                let text = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((text, Ty::PATH)));
            }
            ("PathBuf", "new")
            | ("OsString", "new")
            | ("PathBuf", "default")
            | ("OsString", "default") => {
                return Ok(Some(("\"\"".to_owned(), Ty::PATH)));
            }
            ("fs", "read_to_string") | ("fs", "read") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.readFile({path})"),
                    Ty::result(Base::Str),
                )));
            }
            ("fs", "write") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                let contents = self.expr(arg(args, 1, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.writeFile({path}, {contents})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "create_dir_all") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.mkdirAll({path})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "remove_file") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.removeFile({path})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "rename") => {
                let from = self.expr(arg(args, 0, call)?)?.0;
                let to = self.expr(arg(args, 1, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.renameFile({from}, {to})"),
                    Ty::result(Base::Void),
                )));
            }
            ("fs", "read_dir") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.listDir({path})"),
                    Ty::result(Base::List),
                )));
            }
            ("fs", "metadata") => {
                let path = self.expr(arg(args, 0, call)?)?.0;
                return Ok(Some((
                    format!("noctalia.fileInfo({path})"),
                    Ty::result(Base::Info),
                )));
            }
            ("env", "var_os") => {
                let key = self.expr(arg(args, 0, call)?)?.0;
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
    pub(super) fn carries_bytes(&self, expr: &Expr) -> bool {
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
                        items.iter().any(|item| self.carries_bytes(item))
                    })
            }
            Expr::Array(array) => {
                array.elems.iter().any(|item| self.carries_bytes(item))
            }
            Expr::Tuple(tuple) => {
                tuple.elems.iter().any(|item| self.carries_bytes(item))
            }
            Expr::Path(path) => path
                .path
                .get_ident()
                .and_then(|name| self.lookup(&name.to_string()))
                .is_some_and(|ty| {
                    ty.base == Base::Bytes
                        || ty.bytes
                        || ty.element == Some(Base::Bytes)
                }),
            Expr::Try(item) => self.carries_bytes(&item.expr),
            Expr::Cast(cast) => self.carries_bytes(&cast.expr),
            Expr::Paren(paren) => self.carries_bytes(&paren.expr),
            Expr::Group(group) => self.carries_bytes(&group.expr),
            Expr::Struct(item) => item
                .fields
                .iter()
                .any(|field| self.carries_bytes(&field.expr)),
            _ => false,
        }
    }
    /// A byte constructor argument through `as_bytes()` / `to_vec()`
    /// layers, which are identity on the Luau string.
    fn byte_text_arg(&mut self, expr: &Expr) -> Result<(String, Ty), Error> {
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
        self.byte_string(inner)
    }

    /// instead of producing an invalid Luau string.
    pub(super) fn byte_string(
        &mut self,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        let inner = strip_reference(expr);
        let items = match inner {
            Expr::Macro(mac) if macro_name(mac) == "vec" => parse_vec(mac)?,
            Expr::Array(array) => {
                array.elems.iter().cloned().collect::<Vec<_>>()
            }
            _ => {
                let (text, ty) = self.expr(expr)?;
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

    /// Emits `Utf8Text` as a Luau string. A value already known to be text is
    /// used as is. Bytes are checked by a generated local function that
    /// returns `(text, error)` for Rust's `Result` lowering.
    fn utf8_text(
        &mut self,
        expr: &Expr,
        call: &ExprCall,
        result: bool,
    ) -> Result<(String, Ty), Error> {
        let inner = strip_reference(expr);
        let (text, ty) = if matches!(inner, Expr::Array(_))
            || matches!(inner, Expr::Macro(mac) if macro_name(mac) == "vec")
        {
            self.byte_string(expr)?
        } else {
            self.expr(expr)?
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
        self.uses_utf8_check = true;
        Ok((format!("__check_utf8({text})"), Ty::result(Base::Text)))
    }

    /// Whether the crate itself defines this exact path.
    ///
    /// A crate function wins over the pure-crate table, so a plugin module that
    /// happens to share a name is never rewritten into an API 57 call.
    fn resolves_crate_function(&self, call: &ExprCall) -> bool {
        let Expr::Path(path) = &*call.func else {
            return false;
        };
        let Some(segments) = path_segments(&path.path) else {
            return false;
        };
        if self.program.resolve(&self.module, &segments).is_some() {
            return true;
        }
        let Some((method, owner)) = segments.split_last() else {
            return false;
        };
        let Some(class) = owner.last() else {
            return false;
        };
        self.program
            .resolve_method(&self.module, class, method)
            .is_some()
    }
    /// `std::mem::take`, `replace`, and `swap` on a place. The old value
    /// is staged in a temp, then the place is written through
    /// `assign_target`, so field and index places keep working.
    fn mem_place_call(
        &mut self,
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
                let (text, ty) = self.expr(place)?;
                let default = Self::mem_default(ty, call.span())?;
                let taken = self.temp();
                self.line(&format!("local {taken} = {text}"));
                self.write_mem_place(place, &default)?;
                Ok(Some((taken, ty)))
            }
            "replace" => {
                let place = strip_reference(arg(args, 0, call)?);
                let (new_text, _) = self.expr(arg(args, 1, call)?)?;
                let (text, ty) = self.expr(place)?;
                let old = self.temp();
                self.line(&format!("local {old} = {text}"));
                self.write_mem_place(place, &new_text)?;
                Ok(Some((old, ty)))
            }
            "swap" => {
                let first = strip_reference(arg(args, 0, call)?);
                let second = strip_reference(arg(args, 1, call)?);
                let (first_text, _) = self.expr(first)?;
                let (second_text, _) = self.expr(second)?;
                let first_temp = self.temp();
                self.line(&format!("local {first_temp} = {first_text}"));
                let second_temp = self.temp();
                self.line(&format!("local {second_temp} = {second_text}"));
                self.write_mem_place(first, &second_temp)?;
                self.write_mem_place(second, &first_temp)?;
                Ok(Some((String::new(), Ty::VOID)))
            }
            _ => Ok(None),
        }
    }

    fn write_mem_place(
        &mut self,
        place: &Expr,
        value: &str,
    ) -> Result<(), Error> {
        let mut is_local = false;
        let target = self.assign_target(place, &mut is_local)?;
        self.line(&format!("{target} = {value}"));
        self.clear_present_target(place);
        if let Some(root) = place_root(place) {
            self.invalidate_literal_json_props(&root);
        }
        Ok(())
    }

    fn mem_default(ty: Ty, span: proc_macro2::Span) -> Result<String, Error> {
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
    fn self_associated_call(
        &mut self,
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
        let Some(class) = self.self_class.clone() else {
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
        self.associated_call(&synthetic, args)
    }
    /// Whether an expression builds a struct value anywhere inside it. A
    /// struct literal has no provable field order in a Luau table, so the
    /// pretty printer rejects it instead of sorting its keys.
    fn contains_struct_literal(&self, expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Struct(_) => true,
            Expr::Array(array) => array
                .elems
                .iter()
                .any(|item| self.contains_struct_literal(item)),
            Expr::Tuple(tuple) => tuple
                .elems
                .iter()
                .any(|item| self.contains_struct_literal(item)),
            Expr::Macro(mac) => {
                macro_name(mac) == "vec"
                    && parse_vec(mac).is_ok_and(|items| {
                        items
                            .iter()
                            .any(|item| self.contains_struct_literal(item))
                    })
            }
            Expr::Call(call) => call
                .args
                .iter()
                .any(|item| self.contains_struct_literal(item)),
            Expr::MethodCall(call) => {
                self.contains_struct_literal(&call.receiver)
                    || call
                        .args
                        .iter()
                        .any(|item| self.contains_struct_literal(item))
            }
            Expr::Try(item) => self.contains_struct_literal(&item.expr),
            Expr::Cast(cast) => self.contains_struct_literal(&cast.expr),
            Expr::Paren(paren) => self.contains_struct_literal(&paren.expr),
            Expr::Group(group) => self.contains_struct_literal(&group.expr),
            Expr::If(run) => {
                self.contains_struct_literal(&run.cond)
                    || self.contains_struct_literal_in_block(&run.then_branch)
                    || run.else_branch.as_ref().is_some_and(|(_, branch)| {
                        self.contains_struct_literal(branch)
                    })
            }
            Expr::Match(run) => {
                self.contains_struct_literal(&run.expr)
                    || run
                        .arms
                        .iter()
                        .any(|arm| self.contains_struct_literal(&arm.body))
            }
            Expr::Block(block) => {
                self.contains_struct_literal_in_block(&block.block)
            }
            Expr::Loop(run) => self.contains_struct_literal_in_block(&run.body),
            Expr::While(run) => {
                self.contains_struct_literal(&run.cond)
                    || self.contains_struct_literal_in_block(&run.body)
            }
            Expr::ForLoop(run) => {
                self.contains_struct_literal(&run.expr)
                    || self.contains_struct_literal_in_block(&run.body)
            }
            Expr::Assign(assign) => {
                self.contains_struct_literal(&assign.left)
                    || self.contains_struct_literal(&assign.right)
            }
            Expr::Binary(binary) => {
                self.contains_struct_literal(&binary.left)
                    || self.contains_struct_literal(&binary.right)
            }
            Expr::Unary(unary) => self.contains_struct_literal(&unary.expr),
            Expr::Index(index) => {
                self.contains_struct_literal(&index.expr)
                    || self.contains_struct_literal(&index.index)
            }
            Expr::Field(field) => self.contains_struct_literal(&field.base),
            Expr::Range(range) => {
                range
                    .start
                    .as_ref()
                    .is_some_and(|start| self.contains_struct_literal(start))
                    || range
                        .end
                        .as_ref()
                        .is_some_and(|end| self.contains_struct_literal(end))
            }
            Expr::Repeat(repeat) => self.contains_struct_literal(&repeat.expr),
            Expr::Return(run) => run
                .expr
                .as_ref()
                .is_some_and(|value| self.contains_struct_literal(value)),
            Expr::Break(run) => run
                .expr
                .as_ref()
                .is_some_and(|value| self.contains_struct_literal(value)),
            Expr::Let(run) => self.contains_struct_literal(&run.expr),
            Expr::Closure(closure) => {
                self.contains_struct_literal(&closure.body)
            }
            Expr::Await(run) => self.contains_struct_literal(&run.base),
            Expr::Async(run) => {
                self.contains_struct_literal_in_block(&run.block)
            }
            _ => false,
        }
    }

    fn contains_struct_literal_in_block(&self, block: &syn::Block) -> bool {
        block.stmts.iter().any(|stmt| match stmt {
            Stmt::Local(local) => local
                .init
                .as_ref()
                .is_some_and(|init| self.contains_struct_literal(&init.expr)),
            Stmt::Expr(expr, _) => self.contains_struct_literal(expr),
            Stmt::Item(_) | Stmt::Macro(_) => false,
        })
    }

    /// Lowers one allowlisted pure crate call into the strict script.
    fn pure_call(
        &mut self,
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
                let (value, value_ty) = self.expr(argument)?;
                if value_ty.result {
                    return Err(Error::at(
                        call.span(),
                        format!(
                            "`{name}` needs a finished value, and a `Result` still carries its error branch; unwrap it first"
                        ),
                    ));
                }
                if self.strict()
                    && (value_ty.base == Base::Bytes
                        || value_ty.bytes
                        || self.carries_bytes(argument))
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
                let text = self.byte_string(args[0])?.0;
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
                let (text, ty) = self.expr(args[0])?;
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
                self.uses_pure.insert(helper);
                match helper {
                    crate::pure::Helper::HexEncode => {
                        let bytes = self.byte_string(args[0])?.0;
                        Ok((format!("{}({bytes})", helper.name()), Ty::STR))
                    }
                    crate::pure::Helper::HexDecode => {
                        let text = self.expr(args[0])?.0;
                        Ok((format!("{}({text})", helper.name()), Ty::BYTES))
                    }
                    crate::pure::Helper::JsonPretty => {
                        let argument = args[0];
                        let (value, value_ty) = self.expr(argument)?;
                        if value_ty.result {
                            return Err(Error::at(
                                call.span(),
                                format!(
                                    "`{name}` needs a finished value, and a `Result` still carries its error branch; unwrap it first"
                                ),
                            ));
                        }
                        if self.strict()
                            && (value_ty.base == Base::Bytes
                                || value_ty.bytes
                                || self.carries_bytes(argument))
                        {
                            return Err(Error::at(
                                call.span(),
                                "Bytes cannot be JSON encoded without UTF-8 validation; convert to Utf8Text first",
                            ));
                        }
                        if self.contains_struct_literal(argument) {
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
                        let (needle, needle_ty) = self.expr(args[0])?;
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
                                _ => self.byte_string(args[1])?.0,
                            },
                            _ => self.byte_string(args[1])?.0,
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
    fn strict_ui_marker(
        &mut self,
        variant: &str,
        argument: &Expr,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        match variant {
            "callback" => {
                if !self.has_host_callback {
                    return Err(Error::at(
                        span,
                        "ui::callback needs a host_callback branch in strict mode",
                    ));
                }
                let (id, id_ty) = self.expr(argument)?;
                if id_ty.base == Base::Bytes
                    || id_ty.bytes
                    || self.carries_bytes(argument)
                {
                    return Err(Error::at(
                        argument.span(),
                        "Bytes cannot be placed in json!; convert to Utf8Text first",
                    ));
                }
                self.uses_callback_dispatch = true;
                Ok((strict::closure(strict::CALLBACK_DISPATCH, &id), Ty::VALUE))
            }
            "call" => {
                if !self.has_action {
                    return Err(Error::at(
                        span,
                        "ui::call needs an action branch in strict mode",
                    ));
                }
                if let Some(name) = literal_string(argument) {
                    self.actions.insert(name.clone());
                    let global = strict::action_global(&name);
                    return Ok((format!("\"{global}\""), Ty::VALUE));
                }
                let (name, name_ty) = self.expr(argument)?;
                if name_ty.base == Base::Bytes
                    || name_ty.bytes
                    || self.carries_bytes(argument)
                {
                    return Err(Error::at(
                        argument.span(),
                        "Bytes cannot be placed in json!; convert to Utf8Text first",
                    ));
                }
                self.uses_action_dispatch = true;
                Ok((strict::closure(strict::ACTION_DISPATCH, &name), Ty::VALUE))
            }
            _ => Err(Error::at(span, "unknown ui marker")),
        }
    }

    fn ui_node(
        &mut self,
        call: &ExprCall,
        kind: &str,
    ) -> Result<(String, Ty), Error> {
        let args = call.args.iter().collect::<Vec<_>>();
        let props = match args.first() {
            Some(expr) => self.props_arg(expr)?,
            None => ("{}".to_owned(), Ty::TABLE),
        };
        let props = if self.strict() {
            self.hold_props(props)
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
                    self.list(&items)?.0
                } else {
                    self.expr(expr)?.0
                }
            }
            None => "{}".to_owned(),
        };
        self.ui_node_call(kind, props, children, call.span())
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

/// Whether a call path is the library `Props::new`.
impl Emitter<'_> {
    /// Whether a call path is the library `Props::new` rather than a crate
    /// type that happens to share the name.
    ///
    /// A path rooted at `noctalia_rs` is always the library. A bare
    /// `Props::new` is the library only when this crate does not define its
    /// own `Props`.
    pub(super) fn is_library_props_new(&self, name: &str) -> bool {
        match name {
            "noctalia_rs::Props::new" => true,
            "Props::new" => {
                self.program.binds_library_type(&self.module, "Props")
            }
            _ => false,
        }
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
