//! Typed UI props and handlers.
//!
//! A strict entry builds node props with `Props::new()` and its typed methods,
//! or with a literal `json!({...})` map at the node call. The emitter validates
//! a literal map and writes a plain Luau table for it, the same table the typed
//! builder produces, and passes it to the API 57 `ui.<kind>` constructor, so no
//! generic `json!` map held in a variable and no bridge marker reaches the host.
//! Auto and off keep their existing marker tables.

use super::*;

type PropValue = Option<(String, Ty)>;

/// Which handler a `Props` builder method stores.
#[derive(Clone, Copy)]
enum HandlerCtor {
    /// A typed `Action<T>` handle.
    Action,
    /// A typed `Callback<T>` handle.
    Callback,
    /// A literal action name passed to `Props::call`.
    Name,
}

impl<'a> Emitter<'a> {
    /// Starts a typed property list. Each `Props` value owns its table, so a
    /// binding keeps its identity when a node reuses it.
    pub(super) fn props_new(&mut self) -> Result<(String, Ty), Error> {
        let props = self.temp();
        self.line(&format!("local {props} = {{}}"));
        Ok((props, Ty::PROPS))
    }

    /// Lowers one `Props` builder method, if the receiver is a typed prop list.
    pub(super) fn props_method(
        &mut self,
        call: &ExprMethodCall,
    ) -> Result<PropValue, Error> {
        if !self.is_props_expr(&call.receiver) {
            return Ok(None);
        }

        if call.method == "clone" {
            let (props, _) = self.expr(&call.receiver)?;
            let copy = self.temp();
            self.line(&format!("local {copy} = {{}}"));
            self.line(&format!(
                "for __key, __value in pairs({props}) do {copy}[__key] = __value end"
            ));
            return Ok(Some((copy, Ty::PROPS)));
        }
        let method = call.method.to_string();
        let kind = match method.as_str() {
            "text" => PropKind::Text,
            "int" | "num" => PropKind::Number,
            "bool" => PropKind::Bool,
            "call" => PropKind::Handler(HandlerCtor::Name),
            "action" => PropKind::Handler(HandlerCtor::Action),
            "callback" => PropKind::Handler(HandlerCtor::Callback),
            "json" => PropKind::Json,
            _ => {
                return Err(Error::at(
                    call.method.span(),
                    format!("method `{method}` is not supported on Props"),
                ));
            }
        };

        let args = call.args.iter().collect::<Vec<_>>();
        let key_expr = arg(&args, 0, call)?;
        let Some(key) = literal_string(key_expr) else {
            return Err(Error::at(
                key_expr.span(),
                "a Props key must be a string literal",
            ));
        };
        let value_expr = arg(&args, 1, call)?;

        let (receiver, ty) = self.expr(&call.receiver)?;
        if ty.base != Base::Props {
            return Err(Error::at(
                call.receiver.span(),
                "a Props method needs a Props receiver",
            ));
        }
        let props = self.temp();
        self.line(&format!("local {props} = {receiver}"));

        let value = match kind {
            PropKind::Text => self.prop_value(
                value_expr,
                &[Base::Str, Base::Path],
                "a text prop",
            )?,
            PropKind::Number => {
                let value = self.prop_value(
                    value_expr,
                    &[Base::Int, Base::Float],
                    "a numeric prop",
                )?;
                self.exact_int_prop(value_expr)?;
                value
            }
            PropKind::Bool => {
                self.prop_value(value_expr, &[Base::Bool], "a boolean prop")?
            }
            PropKind::Json
                if self.strict() && !self.is_prop_marker(value_expr) =>
            {
                return Err(Error::at(
                    value_expr.span(),
                    "json values in props are not supported in strict mode: use text, int, num, bool or a typed handler",
                ));
            }
            PropKind::Json => self.expr(value_expr)?.0,
            PropKind::Handler(ctor) => {
                self.handler_value(value_expr, ctor, call.span())?
            }
        };

        self.line(&format!("{} = {value}", lua_member(&props, &key)));
        Ok(Some((props, Ty::PROPS)))
    }

    /// The value for a typed action prop.
    ///
    /// The id comes from the `Action<T>` handle: `new()` reads the type name
    /// and `named(...)` reads a literal. Strict gives the id its own generated
    /// global, which the action branch dispatches.
    fn action_value(
        &mut self,
        expr: &Expr,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        reject_effectful_handle(expr)?;
        let name = self.typed_action_id(expr).ok_or_else(|| {
            Error::at(
                span,
                "a Props action needs a typed Action handle such as Action::<T>::new()",
            )
        })?;
        if name == UNRESOLVED_ACTION_ID {
            return Err(Error::at(
                span,
                "an action handle must resolve to one name at compile time",
            ));
        }
        if self.strict() {
            if !self.has_action {
                return Err(Error::at(
                    span,
                    "a Props action needs an action branch in strict mode",
                ));
            }
            let global = strict::action_global(&name);
            self.actions.insert(name);
            return Ok(quote(&global));
        }
        Ok(format!("{{ __call = {} }}", quote(&name)))
    }

    /// The value for a typed host callback prop.
    fn typed_callback_value(
        &mut self,
        expr: &Expr,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        reject_effectful_handle(expr)?;
        let id = self.typed_callback_id(expr).or_else(|| {
            typed_handle_expr(
                expr,
                TypedHandle::Callback,
                self.program,
                &self.module,
            )
        })
        .ok_or_else(|| {
            Error::at(
                span,
                "a Props callback needs a typed Callback handle such as Callback::<T>::new()",
            )
        })?;
        if self.strict() {
            return self.strict_callback_local_id(&quote(&id), span);
        }
        Ok(format!("{{ __host_callback = {} }}", quote(&id)))
    }

    /// The props argument at a node call site.
    ///
    /// In strict mode a literal `json!({...})` map is validated and lowered
    /// through the same `json_node` path as any other map, then tagged
    /// `Props` so the node call emits the plain table. The lowered table is
    /// held in a fresh local at this point, so a child block cannot change
    /// the values it reads. A map held in a
    /// variable keeps its generic type and the node call rejects it, because
    /// its keys and values cannot be validated at the call.
    pub(super) fn props_arg(
        &mut self,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        if !self.strict() {
            return self.expr(expr);
        }
        let Expr::Macro(mac) = strip_reference(expr) else {
            return self.expr(expr);
        };
        if macro_name(mac) != "json" {
            return self.expr(expr);
        }
        let node: JsonNode = syn::parse2(mac.mac.tokens.clone())?;
        let JsonNode::Object(entries) = &node else {
            return self.expr(expr);
        };
        if entries.len() == 1
            && matches!(entries[0].0.as_str(), "__call" | "__host_callback")
        {
            return self.expr(expr);
        }
        let node = convert_json_markers(node)?;
        self.validate_json_prop_ints(&node)?;
        let (text, _) = self.json_node(&node)?;
        let held = self.temp();
        self.line(&format!("local {held} = {text}"));
        Ok((held, Ty::PROPS))
    }

    /// Rejects oversized integer literals anywhere in a literal prop map.
    /// Byte values are left to `json_node`, which rejects them in strict.
    fn validate_json_prop_ints(&self, node: &JsonNode) -> Result<(), Error> {
        match node {
            JsonNode::Object(entries) => {
                for (_, value) in entries {
                    self.validate_json_prop_ints(value)?;
                }
                Ok(())
            }
            JsonNode::Array(values) => {
                for value in values {
                    self.validate_json_prop_ints(value)?;
                }
                Ok(())
            }
            JsonNode::Expr(expr) => self.exact_int_prop(expr),
        }
    }

    /// Holds a props table in a fresh local when the text is a plain binding.
    ///
    /// Rust evaluates the props argument before the children. Without this a
    /// child that reinitializes the binding would hand the constructor the
    /// replacement table.
    pub(super) fn hold_props(&mut self, props: (String, Ty)) -> (String, Ty) {
        let (text, ty) = props;
        if ty.base != Base::Props || !crate::is_identifier(&text) {
            return (text, ty);
        }
        let held = self.temp();
        self.line(&format!("local {held} = {text}"));
        (held, ty)
    }

    /// Emits one node. Strict calls the API 57 constructor directly with the
    /// typed prop table; other modes keep the internal `{ kind, props, ... }`
    /// table the bridge and runtime converter already read.
    pub(super) fn ui_node_call(
        &mut self,
        kind: &str,
        props: (String, Ty),
        children: String,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        let (props, ty) = props;
        if !self.strict() {
            return Ok((
                format!(
                    "{{ kind = {}, props = {props}, children = {children} }}",
                    quote(kind)
                ),
                Ty::NODE,
            ));
        }
        if strict::node_member(kind).is_none() {
            return Err(Error::at(
                span,
                format!("unknown strict UI node kind `{kind}`"),
            ));
        }
        if ty.base != Base::Props {
            return Err(Error::at(
                span,
                "strict UI props must come from Props::new() or a literal json!({...}) map at the node call; a variable-held json map has no literal shape to validate",
            ));
        }
        if !ui_children(kind) && children != "{}" && children != empty_array() {
            return Err(Error::at(
                span,
                format!("strict UI node `{kind}` cannot take children"),
            ));
        }
        let arguments = if ui_children(kind) {
            format!("{props}, {children}")
        } else {
            props
        };
        Ok((format!("ui.{kind}({arguments})"), Ty::NODE))
    }

    /// Emits a node whose kind is computed, which strict cannot prove against the
    /// API 57 constructor table.
    pub(super) fn dynamic_ui_node(
        &mut self,
        kind_expr: &Expr,
        kind: String,
        props: (String, Ty),
        children: String,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        if let Some(literal) = literal_string(kind_expr) {
            return self.ui_node_call(&literal, props, children, span);
        }
        if !self.strict() {
            let (props, _) = props;
            return Ok((
                format!(
                    "{{ kind = {kind}, props = {props}, children = {children} }}"
                ),
                Ty::NODE,
            ));
        }
        Err(Error::at(
            kind_expr.span(),
            "strict UI node kinds must be a literal API 57 constructor name",
        ))
    }

    fn is_props_expr(&self, expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Call(call) => path_last_name(&call.func)
                .is_some_and(|name| self.is_library_props_new(&name)),
            Expr::MethodCall(call) => {
                matches!(
                    call.method.to_string().as_str(),
                    "text"
                        | "int"
                        | "num"
                        | "bool"
                        | "call"
                        | "action"
                        | "callback"
                        | "json"
                        | "clone"
                ) && self.is_props_expr(&call.receiver)
            }
            Expr::Path(path) if !self.is_optional_props(path) => path
                .path
                .get_ident()
                .and_then(|name| self.lookup(&name.to_string()))
                .is_some_and(|ty| ty.base == Base::Props),
            _ => false,
        }
    }

    /// A prop value the strict emitter already turns into an action global or
    /// a callback closure: `ui::call`, `ui::callback`, or their imported forms.
    fn is_prop_marker(&self, expr: &Expr) -> bool {
        if is_ui_marker_call(expr, "call")
            || is_ui_marker_call(expr, "callback")
        {
            return true;
        }
        let Expr::Call(call) = strip_reference(expr) else {
            return false;
        };
        let Some(name) = path_last_name(&call.func) else {
            return false;
        };
        // An imported marker is a bare `call`/`callback`. A local or a crate
        // function of that name is a plugin function, not a handler marker.
        if name != "call" && name != "callback" {
            return false;
        }
        self.lookup(&name).is_none()
            && self
                .program
                .resolve(&self.module, std::slice::from_ref(&name))
                .is_none()
    }

    /// A Luau number is a double, so an integer literal above 2^53 would be
    /// rounded silently. Strict rejects that literal. A computed `int` keeps
    /// the compiler's general integer handling, which the host reads as the
    /// same number elsewhere in the API.
    fn exact_int_prop(&self, expr: &Expr) -> Result<(), Error> {
        if !self.strict() {
            return Ok(());
        }
        let mut expr = strip_reference(expr);
        if let Expr::Unary(unary) = expr
            && matches!(unary.op, syn::UnOp::Neg(_))
        {
            expr = strip_reference(&unary.expr);
        }
        let Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Int(value),
            ..
        }) = expr
        else {
            return Ok(());
        };
        let parsed = value.base10_parse::<i128>()?;
        if parsed.abs() > 9_007_199_254_740_992 {
            return Err(Error::at(
                expr.span(),
                "integer props above 2^53 have no exact Luau number",
            ));
        }
        Ok(())
    }

    /// An `Option<Props>` binding keeps the Props base and must not claim a
    /// builder method, which would skip the option combinators.
    fn is_optional_props(&self, path: &syn::ExprPath) -> bool {
        path.path
            .get_ident()
            .and_then(|name| self.lookup(&name.to_string()))
            .is_some_and(|ty| ty.base == Base::Props && ty.optional)
    }

    fn prop_value(
        &mut self,
        expr: &Expr,
        allowed: &[Base],
        role: &str,
    ) -> Result<String, Error> {
        let (value, ty) = self.expr(expr)?;
        if ty.base != Base::Value && !allowed.contains(&ty.base) {
            return Err(Error::at(
                expr.span(),
                format!("{role} has the wrong value type"),
            ));
        }
        reject_null(&value, ty, expr.span(), role, self.strict())?;
        Ok(value)
    }

    fn handler_value(
        &mut self,
        expr: &Expr,
        ctor: HandlerCtor,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        match ctor {
            HandlerCtor::Action => self.action_value(expr, span),
            HandlerCtor::Callback => self.typed_callback_value(expr, span),
            HandlerCtor::Name => {
                let name = literal_string(expr).ok_or_else(|| {
                    Error::at(
                        span,
                        "a Props call needs a literal action name; use action() with an Action handle for a typed one",
                    )
                })?;
                if self.strict() {
                    if !self.has_action {
                        return Err(Error::at(
                            span,
                            "a Props call needs an action branch in strict mode",
                        ));
                    }
                    let global = strict::action_global(&name);
                    self.actions.insert(name);
                    return Ok(quote(&global));
                }
                Ok(format!("{{ __call = {} }}", quote(&name)))
            }
        }
    }
}

#[derive(Clone, Copy)]
enum PropKind {
    Text,
    Number,
    Bool,
    Json,
    Handler(HandlerCtor),
}

/// A block or conditional argument is lowered for its side effects, so its
/// handle id cannot be proven without changing what runs. Reject it here.
fn reject_effectful_handle(expr: &Expr) -> Result<(), Error> {
    let expr = strip_reference(expr);
    if matches!(expr, Expr::Block(_) | Expr::If(_) | Expr::Match(_)) {
        return Err(Error::at(
            expr.span(),
            "a typed handle argument cannot be a block or conditional; bind it to a local first",
        ));
    }
    Ok(())
}

/// Only these API 57 constructors take a child list, as `noctalia.d.luau`
/// states: "Only column, row, scroll, dragSource and dropZone host children;
/// the rest are leaves."
fn ui_children(kind: &str) -> bool {
    matches!(
        kind,
        "column" | "row" | "scroll" | "dragSource" | "dropZone"
    )
}

/// Rewrites sole-key `__call` and `__host_callback` objects inside a literal
/// prop map to the matching `ui::call` or `ui::callback` expression, so the
/// strict lowering emits the action global or the callback closure instead
/// of a marker table. Marker calls already written as expressions pass
/// through unchanged and take the same path in `json_node`.
fn convert_json_markers(node: JsonNode) -> Result<JsonNode, Error> {
    match node {
        JsonNode::Object(entries) => {
            if entries.len() == 1
                && matches!(entries[0].0.as_str(), "__call" | "__host_callback")
            {
                let (key, value) =
                    entries.into_iter().next().expect("one entry");
                let span = value.span();
                let JsonNode::Expr(inner) = value else {
                    return Err(Error::at(
                        span,
                        "a __call or __host_callback marker object needs a name value",
                    ));
                };
                let expr: Expr = if key == "__call" {
                    syn::parse_quote!(ui::call(#inner))
                } else {
                    syn::parse_quote!(ui::callback(#inner))
                };
                return Ok(JsonNode::Expr(Box::new(expr)));
            }
            let mut converted = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                converted.push((key, convert_json_markers(value)?));
            }
            Ok(JsonNode::Object(converted))
        }
        JsonNode::Array(values) => {
            let mut converted = Vec::with_capacity(values.len());
            for value in values {
                converted.push(convert_json_markers(value)?);
            }
            Ok(JsonNode::Array(converted))
        }
        JsonNode::Expr(expr) => Ok(JsonNode::Expr(expr)),
    }
}
