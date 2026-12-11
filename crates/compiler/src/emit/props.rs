//! Typed UI props and handlers.
//!
//! A strict entry builds node props with `Props::new()` and its typed methods,
//! or with a literal `json!({...})` map at the node call or held in a variable
//! bound to one literal map. The emitter validates a literal map and writes a
//! plain Luau table for it, the same table the typed builder produces, and
//! passes it to the API 57 `ui.<kind>` constructor, so no generic `json!` map
//! held in an unproven variable and no bridge marker reaches the host.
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
    /// The validated literal prop map in an expression, with marker objects
    /// converted and integer literals checked. `None` for anything that is
    /// not a `json!({...})` object map, and for a sole marker object, which
    /// is a handler value rather than a prop map. Byte values are left to
    /// `json_node`, which rejects them in strict mode.
    pub(super) fn validated_literal_json_props(
        &self,
        expr: &Expr,
        lenient: bool,
    ) -> Result<Option<JsonNode>, Error> {
        let Expr::Macro(mac) = strip_reference(expr) else {
            return Ok(None);
        };
        if macro_name(mac) != "json" {
            return Ok(None);
        }
        let node: JsonNode = syn::parse2(mac.mac.tokens.clone())?;
        let JsonNode::Object(entries) = &node else {
            return Ok(None);
        };
        if entries.len() == 1
            && matches!(entries[0].0.as_str(), "__call" | "__host_callback")
        {
            return Ok(None);
        }
        // At a `let` the binding may turn out to be ordinary data. A bad
        // marker object or an inexact integer then only forfeits
        // provenance, and the generic lowering runs instead. At the node
        // call the same shapes are errors.
        let node = if lenient {
            let Some(node) = convert_json_markers_inner(node, false)? else {
                return Ok(None);
            };
            node
        } else {
            convert_json_markers(node)?
        };
        if lenient && self.validate_json_prop_ints(&node).is_err() {
            return Ok(None);
        }
        self.validate_json_prop_ints(&node)?;
        Ok(Some(node))
    }

    /// Records that the binding in the current scope holds the validated
    /// literal map from `validated_literal_json_props`.
    pub(super) fn mark_literal_json_props(&mut self, name: &str) {
        if let Some(scope) = self.literal_json_props.last_mut()
            && scope.insert(name.to_owned(), true) != Some(true)
        {
            self.live_literal_json_props += 1;
        }
    }

    /// Opens a provenance-only scope for a branch that lowering emits
    /// without a full scope. Branch-local bindings then cannot mark the
    /// enclosing binding live, while writes to an outer binding still
    /// invalidate it in its owning scope.
    pub(super) fn push_literal_json_scope(&mut self) {
        self.literal_json_props.push(HashMap::new());
        self.kw_scopes.push(HashMap::new());
    }

    pub(super) fn pop_literal_json_scope(&mut self) {
        if let Some(popped) = self.literal_json_props.pop() {
            self.live_literal_json_props = self
                .live_literal_json_props
                .saturating_sub(popped.values().filter(|live| **live).count());
        }
        self.kw_scopes.pop();
    }

    /// Whether the innermost binding for a name is a live validated literal
    /// map. A `false` entry is a shadowing binding and blocks outer scopes.
    pub(super) fn has_literal_json_props(&self, name: &str) -> bool {
        self.literal_json_props
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(false)
    }

    /// Clears live provenance in the scope that owns the binding. Writes
    /// from an inner block still clear the outer binding they mutate.
    pub(super) fn invalidate_literal_json_props(&mut self, name: &str) {
        for scope in self.literal_json_props.iter_mut().rev() {
            if scope.contains_key(name) {
                if scope.insert(name.to_owned(), false) == Some(true) {
                    self.live_literal_json_props =
                        self.live_literal_json_props.saturating_sub(1);
                }
                return;
            }
        }
    }

    /// Clears provenance for a binding that an emitted line writes to. Every
    /// binding form goes through `push`, which already clears provenance for
    /// the new binding. A plain assignment, an index or field assignment,
    /// and a compound assignment reach `line` without a push, so they are
    /// caught here, including writes inside a closure body, which lowers
    /// through the same emitter.
    pub(super) fn invalidate_literal_json_props_written(&mut self, text: &str) {
        if self.live_literal_json_props == 0 {
            return;
        }
        let mut names: Vec<String> = Vec::new();
        for scope in &self.literal_json_props {
            for (name, live) in scope {
                if *live
                    && self.has_literal_json_props(name)
                    && !names.contains(name)
                {
                    names.push(name.clone());
                }
            }
        }
        let written: Vec<String> = names
            .into_iter()
            .filter(|name| self.has_literal_json_props(name))
            .filter(|name| {
                let lua = self.local_name(name);
                text.contains(&lua) && line_writes_to(text, &lua)
            })
            .collect();
        for name in written {
            self.invalidate_literal_json_props(&name);
        }
    }

    /// The props argument at a node call site.
    ///
    /// In strict mode a literal `json!({...})` map is validated and lowered
    /// through the same `json_node` path as any other map, then tagged
    /// `Props` so the node call emits the plain table. The lowered table is
    /// held in a fresh local at this point, so a child block cannot change
    /// the values it reads. A plain identifier bound to one literal map by
    /// an immutable `let` retags the same way while its provenance is live.
    /// Any other map held in a variable keeps its generic type and the node
    /// call rejects it, because its keys and values cannot be validated at
    /// the call.
    pub(super) fn props_arg(
        &mut self,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        if !self.strict() {
            return self.expr(expr);
        }
        if !matches!(strip_reference(expr), Expr::Macro(_)) {
            let plain = path_ident(strip_reference(expr));
            // A deferred closure body can run after a later write.
            if self.deferred == 0
                && !is_mut_reference(expr)
                && plain
                    .as_deref()
                    .is_some_and(|name| self.has_literal_json_props(name))
            {
                let (text, _) = self.expr(expr)?;
                return Ok((text, Ty::PROPS));
            }
            return self.expr(expr);
        }
        let Some(node) = self.validated_literal_json_props(expr, false)? else {
            return self.expr(expr);
        };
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
            JsonNode::Expr(expr) => {
                // A nested `json!` leaf hides its literals from the check
                // above, so walk it as its own node when it parses.
                if let Expr::Macro(mac) = strip_reference(expr)
                    && macro_name(mac) == "json"
                    && let Ok(inner) =
                        syn::parse2::<JsonNode>(mac.mac.tokens.clone())
                {
                    return self.validate_json_prop_ints(&inner);
                }
                self.exact_int_prop(expr)
            }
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
                "strict UI props must come from Props::new(), a literal json!({...}) map at the node call, or a variable bound to one literal map and not written since; any other variable-held json map has no literal shape to validate",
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
        reject_null(&value, ty, expr.span(), role, self.strict(), false)?;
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
    Ok(convert_json_markers_inner(node, true)?
        .expect("strict conversion reports bad markers as errors"))
}

/// With `fail` set, a marker object without a name value is an error. With
/// it clear, the result is `None`, so a `let` binding holding ordinary data
/// keeps the generic lowering instead.
fn convert_json_markers_inner(
    node: JsonNode,
    fail: bool,
) -> Result<Option<JsonNode>, Error> {
    match node {
        JsonNode::Object(entries) => {
            if entries.len() == 1
                && matches!(entries[0].0.as_str(), "__call" | "__host_callback")
            {
                let (key, value) =
                    entries.into_iter().next().expect("one entry");
                let span = value.span();
                let JsonNode::Expr(inner) = value else {
                    if fail {
                        return Err(Error::at(
                            span,
                            "a __call or __host_callback marker object needs a name value",
                        ));
                    }
                    return Ok(None);
                };
                let expr: Expr = if key == "__call" {
                    syn::parse_quote!(ui::call(#inner))
                } else {
                    syn::parse_quote!(ui::callback(#inner))
                };
                return Ok(Some(JsonNode::Expr(Box::new(expr))));
            }
            let mut converted = Vec::with_capacity(entries.len());
            for (key, value) in entries {
                let Some(value) = convert_json_markers_inner(value, fail)?
                else {
                    return Ok(None);
                };
                converted.push((key, value));
            }
            Ok(Some(JsonNode::Object(converted)))
        }
        JsonNode::Array(values) => {
            let mut converted = Vec::with_capacity(values.len());
            for value in values {
                let Some(value) = convert_json_markers_inner(value, fail)?
                else {
                    return Ok(None);
                };
                converted.push(value);
            }
            Ok(Some(JsonNode::Array(converted)))
        }
        JsonNode::Expr(expr) => Ok(Some(JsonNode::Expr(expr))),
    }
}

/// Whether an expression is a mutable reference at any nesting level through
/// parentheses or groups. A shared reference to a provenanced binding is
/// read only, so it may still retag at the node call.
fn is_mut_reference(expr: &Expr) -> bool {
    match expr {
        Expr::Reference(reference) => reference.mutability.is_some(),
        Expr::Paren(paren) => is_mut_reference(&paren.expr),
        Expr::Group(group) => is_mut_reference(&group.expr),
        _ => false,
    }
}

/// Whether an expression is a shared reference at any nesting level through
/// parentheses or groups.
pub(super) fn is_shared_reference(expr: &Expr) -> bool {
    match expr {
        Expr::Reference(reference) => reference.mutability.is_none(),
        Expr::Paren(paren) => is_shared_reference(&paren.expr),
        Expr::Group(group) => is_shared_reference(&group.expr),
        _ => false,
    }
}

/// Whether an emitted line writes to `name` or to a field or index of it,
/// together with the table mutations that take it as their table. A write
/// can sit anywhere in the line, after `then` or `do` or as a `table.*`
/// argument, so every use of the name outside a string is checked. The one
/// exception is the name itself as a `local` declaration target, which the
/// binding push that follows already handles.
fn line_writes_to(text: &str, name: &str) -> bool {
    let mut in_string = false;
    let mut escaped = false;
    let mut brace_depth = 0usize;
    let Some(first) = name.chars().next() else {
        return false;
    };
    for (index, c) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            continue;
        }
        match c {
            '{' => brace_depth += 1,
            '}' => brace_depth = brace_depth.saturating_sub(1),
            _ => {}
        }
        if c != first || !text[index..].starts_with(name) {
            continue;
        }
        let before = text[..index].chars().last();
        if before
            .is_some_and(|p| p.is_ascii_alphanumeric() || p == '_' || p == '.')
        {
            continue;
        }
        let mut rest = &text[index + name.len()..];
        if rest
            .chars()
            .next()
            .is_some_and(|next| next.is_ascii_alphanumeric() || next == '_')
        {
            continue;
        }
        let prefix = text[..index].trim_end();
        if ["table.clear(", "table.insert(", "table.remove("]
            .iter()
            .any(|mutation| prefix.ends_with(mutation))
        {
            return true;
        }
        let plain_name = rest.is_empty()
            || rest.starts_with(|next: char| {
                !(next == '['
                    || next == '.'
                    || next.is_ascii_alphanumeric()
                    || next == '_')
            });
        if plain_name && prefix.ends_with("local") {
            continue;
        }
        loop {
            if let Some(after) = rest.strip_prefix('[') {
                let Some(end) = matching_bracket(after) else {
                    break;
                };
                rest = &after[end..];
            } else if let Some(after) = rest.strip_prefix('.') {
                rest = after.trim_start_matches(|field: char| {
                    field.is_ascii_alphanumeric() || field == '_'
                });
            } else {
                break;
            }
        }
        let rest = rest.trim_start();
        // A field inside a table constructor is a new table entry, and a
        // name read there is not a write to the binding.
        if brace_depth == 0
            && (rest
                .strip_prefix('=')
                .is_some_and(|after| !after.starts_with('='))
                || ["+=", "-=", "*=", "/=", "%=", "^=", "..="]
                    .iter()
                    .any(|op| rest.starts_with(op)))
        {
            return true;
        }
    }
    false
}

/// The byte index just past the bracket matching an opening bracket at the
/// start of `text`. String literals inside the index are skipped.
fn matching_bracket(text: &str) -> Option<usize> {
    let mut depth = 1usize;
    let mut in_string = false;
    let mut escaped = false;
    for (index, c) in text.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index + c.len_utf8());
                }
            }
            _ => {}
        }
    }
    None
}
