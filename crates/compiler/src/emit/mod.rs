//! Luau emission, split by concern.
//!
//! `mod.rs` holds `Emitter`, `Body` and the output buffer. `statements.rs`
//! lowers statements and patterns, `expressions.rs` expressions,
//! `methods` method calls, split there by receiver class, `calls.rs` call
//! forms, `macros.rs` macro lowering, `ops.rs` `Op` construction, `native.rs`
//! the native boundary, `inline.rs` helper inlining, `constants.rs` constants
//! and statics, and `types.rs` the type model.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::strict;
use std::fmt::Write as _;

use syn::parse::{Parse, ParseStream};
use syn::punctuated::Punctuated;
use syn::spanned::Spanned;
use syn::{
    BinOp, Expr, ExprBinary, ExprCall, ExprLit, ExprMacro, ExprMethodCall,
    ItemFn, Lit, Member, Pat, PathArguments, Stmt, Token, Type, UnOp,
};

use crate::events;
use crate::program::{Program, typed_args};
use crate::{
    Error, NativeFn, NativeMode, NativeParam, NativeParamKind, NativePass,
    StrictOptions, is_context, is_identifier, is_luau_keyword, quote,
    quote_bytes, sanitize,
};

mod batch;
mod calls;
mod core;
mod expressions;
mod handles;
mod inline;
mod local;
mod methods;
mod native;
mod ops;
mod props;
mod statements;
pub(super) mod support;
pub(super) mod types;
pub(crate) use support::timers;

pub(crate) use core::*;
use methods::number::{Width, WidthScope};

pub(crate) struct Runtime;

#[allow(unused_imports)]
use {
    batch::*, calls::*, expressions::*, inline::*, local::*, methods::*,
    native::*, ops::*, props::*, statements::*, support::*, types::*,
};

pub(crate) use handles::runtime as handles_runtime;
pub(crate) use native::{native_runtime, stub_source};
impl Runtime {
    /// Emits a maximal run of adjacent native calls as one helper request.
    ///
    /// Returns the number of statements consumed. A call qualifies only when
    /// the binding is a plain local and every argument is a literal or an
    /// existing local, so argument evaluation stays ahead of the request in
    /// exactly the same order as the unbatched calls. Calls run in order on
    /// the helper, so a call that uses an earlier result splits the batch.
    pub(crate) fn native_batch<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmts: &[Stmt],
    ) -> Result<usize, Error> {
        Runtime::native_batch_rt(emitter_ref, stmts)
    }

    /// A `unwrap_or_else` fallback, which may be `Default::default` itself.
    pub(crate) fn fallback<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        ty: Ty,
    ) -> Result<(String, Ty), Error> {
        Runtime::fallback_rt(emitter_ref, expr, ty)
    }

    /// Inlines a crate function used as a callback value, such as
    /// `map(lua_text)` or `unwrap_or_else(default_snapshot)`.
    pub(crate) fn function_reference<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        values: &[String],
    ) -> Result<OptionalValue, Error> {
        Runtime::function_reference_rt(emitter_ref, expr, values)
    }

    pub(crate) fn call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
    ) -> Result<(String, Ty), Error> {
        Runtime::call_rt(emitter_ref, call)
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
    pub(crate) fn carries_bytes<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::carries_bytes_rt(emitter_ref, expr)
    }

    /// instead of producing an invalid Luau string.
    pub(crate) fn byte_string<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        Runtime::byte_string_rt(emitter_ref, expr)
    }

    /// Whether a call path is the library `Props::new` rather than a crate
    /// type that happens to share the name.
    ///
    /// A path rooted at `noctalia_rs` is always the library. A bare
    /// `Props::new` is the library only when this crate does not define its
    /// own `Props`.
    pub(crate) fn is_library_props_new<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        Runtime::is_library_props_new_rt(emitter_ref, name)
    }

    /// Whether the entry's generated table carries this key.
    pub(crate) fn declares_config_key<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        key: &str,
    ) -> bool {
        Runtime::declares_config_key_rt(emitter_ref, key)
    }

    /// Whether this key expression is a string literal naming a declared key.
    /// A dynamic expression never qualifies, even when its emitted Lua text
    /// coincides with a declared key name.
    pub(crate) fn is_declared_config_key<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::is_declared_config_key_rt(emitter_ref, expr)
    }

    pub(crate) fn config_from_ctx<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        Runtime::config_from_ctx_rt(emitter_ref, call, args)
    }

    pub(crate) fn register_static<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        module: &str,
        name: &str,
    ) -> Result<StaticDef, Error> {
        Runtime::register_static_rt(emitter_ref, module, name)
    }

    pub(crate) fn static_value<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<String, Error> {
        Runtime::static_value_rt(emitter_ref, expr)
    }

    pub(crate) fn constant<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<Constant> {
        Runtime::constant_rt(emitter_ref, name)
    }

    pub(crate) fn module_constants<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        module: &str,
    ) -> Constants {
        Runtime::module_constants_rt(emitter_ref, module)
    }

    pub(crate) fn local_static<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ItemStatic,
    ) -> Result<(), Error> {
        Runtime::local_static_rt(emitter_ref, item)
    }

    pub(crate) fn list<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        items: &[Expr],
    ) -> Result<(String, Ty), Error> {
        Runtime::list_rt(emitter_ref, items)
    }

    pub(crate) fn expr<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        Runtime::expr_rt(emitter_ref, expr)
    }

    /// The struct class a declared type proves for field access. Lock
    /// guards and deref wrappers (`Box`, `Rc`, `Arc`) pass through to the
    /// wrapped struct in their first type argument. Lock values, options,
    /// results, containers, and undeclared names prove nothing and return
    /// `None`, so callers keep the unknown field type and fail closed.
    pub(crate) fn declared_class<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
    ) -> Option<String> {
        Runtime::declared_class_rt(emitter_ref, ty)
    }

    pub(crate) fn statementisable_match<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        item: &syn::ExprMatch,
        result_hint: bool,
    ) -> bool {
        Runtime::statementisable_match_rt(emitter_ref, item, result_hint)
    }

    pub(crate) fn statement_match<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprMatch,
    ) -> Result<(String, Ty), Error> {
        Runtime::statement_match_rt(emitter_ref, item)
    }

    pub(crate) fn closure_value<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        closure: &syn::ExprClosure,
        args: &[String],
    ) -> Result<(String, Ty), Error> {
        Runtime::closure_value_rt(emitter_ref, closure, args)
    }

    pub(crate) fn closure_value_typed<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        closure: &syn::ExprClosure,
        args: &[String],
        types: &[Option<Ty>],
        pair_types: Option<(Ty, Ty)>,
    ) -> Result<(String, Ty), Error> {
        Runtime::closure_value_typed_rt(
            emitter_ref,
            closure,
            args,
            types,
            pair_types,
        )
    }

    pub(crate) fn default_value<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        Runtime::default_value_rt(emitter_ref, ty, span)
    }

    pub(crate) fn helper<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        call: &ExprCall,
    ) -> Option<Helper> {
        Runtime::helper_rt(emitter_ref, call)
    }

    pub(crate) fn bindings<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        call: &ExprCall,
    ) -> Result<Vec<Binding>, Error> {
        Runtime::bindings_rt(emitter_ref, helper, call)
    }

    pub(crate) fn binding<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        pattern: &Pat,
        ty: &Type,
        argument: &Expr,
    ) -> Result<Binding, Error> {
        Runtime::binding_rt(emitter_ref, pattern, ty, argument)
    }

    pub(crate) fn inline_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        mode: Inline,
    ) -> Result<Inlined, Error> {
        Runtime::inline_call_rt(emitter_ref, call, mode)
    }

    pub(crate) fn inline_resolved<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: Helper,
        mode: Inline,
        span: proc_macro2::Span,
        bindings: Vec<Binding>,
    ) -> Result<Inlined, Error> {
        Runtime::inline_resolved_rt(emitter_ref, helper, mode, span, bindings)
    }

    pub(crate) fn ops_body<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        Runtime::ops_body_rt(emitter_ref, block)
    }

    pub(crate) fn inline_block<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::inline_block_rt(emitter_ref, block, tail)
    }

    pub(crate) fn inline_arm<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        body: &Expr,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::inline_arm_rt(emitter_ref, body, tail)
    }

    pub(crate) fn arm_body<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        body: &Expr,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::arm_body_rt(emitter_ref, body, tail)
    }

    /// A place whose lowering emits no statements and whose index keys are also
    /// statement-free. Nothing after it can change what it reads. A path to a
    /// static that is not registered yet emits its initializer statements on
    /// first use, so it is not statement-free until registration.
    pub(crate) fn statement_free_place<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::statement_free_place_rt(emitter_ref, expr)
    }

    /// Calls a local helper, lowering each argument in source order before the
    /// next one runs, so side effects keep their Rust order.
    pub(crate) fn local_invoke<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        call: &ExprCall,
        mode: Inline,
    ) -> Result<Inlined, Error> {
        Runtime::local_invoke_rt(emitter_ref, helper, call, mode)
    }

    pub(crate) fn local_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        mode: Inline,
        span: proc_macro2::Span,
        bindings: Vec<Binding>,
    ) -> Result<Inlined, Error> {
        Runtime::local_call_rt(emitter_ref, helper, mode, span, bindings)
    }

    pub(crate) fn local_helper_name<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        helper: &Helper,
    ) -> Option<String> {
        Runtime::local_helper_name_rt(emitter_ref, helper)
    }

    pub(crate) fn macro_expr<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
    ) -> Result<(String, Ty), Error> {
        Runtime::macro_expr_rt(emitter_ref, mac)
    }

    /// The `format!` body, shared with `write!` and `writeln!`.
    pub(crate) fn format_text<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
        parsed: &FormatArgs,
    ) -> Result<String, Error> {
        Runtime::format_text_rt(emitter_ref, mac, parsed)
    }

    pub(crate) fn json_node<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        node: &JsonNode,
    ) -> Result<(String, Ty), Error> {
        Runtime::json_node_rt(emitter_ref, node)
    }

    pub(crate) fn write_macro<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        mac: &ExprMacro,
        newline: bool,
    ) -> Result<(String, Ty), Error> {
        Runtime::write_macro_rt(emitter_ref, mac, newline)
    }

    pub(crate) fn invoke_arg<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arg: &Expr,
        values: &[String],
    ) -> Result<(String, Ty), Error> {
        Runtime::invoke_arg_rt(emitter_ref, arg, values)
    }

    pub(crate) fn adaptor_has_callback(expr: &Expr) -> bool {
        Runtime::adaptor_has_callback_rt(expr)
    }

    pub(crate) fn class_of_receiver<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        Runtime::class_of_receiver_rt(emitter_ref, expr)
    }

    pub(crate) fn method<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<(String, Ty), Error> {
        Runtime::method_rt(emitter_ref, call)
    }

    pub(crate) fn coerced_string<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        value: String,
        allow_bool: bool,
    ) -> String {
        Runtime::coerced_string_rt(emitter_ref, value, allow_bool)
    }

    pub(crate) fn std_constructor<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        Runtime::std_constructor_rt(emitter_ref, call, args)
    }

    pub(crate) fn associated_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        Runtime::associated_call_rt(emitter_ref, call, args)
    }

    pub(crate) fn string_method<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
        method: &str,
        args: &[&Expr],
        receiver: &str,
        ty: Ty,
    ) -> Result<OptionalValue, Error> {
        Runtime::string_method_rt(emitter_ref, call, method, args, receiver, ty)
    }

    /// Records `helper` as a native function and validates that its signature
    /// can cross the JSON boundary.
    pub(crate) fn register_native<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        helper: &Helper,
        cache_ms: u64,
        forced: bool,
        reason: &str,
        _span: proc_macro2::Span,
    ) -> Result<NativeFn, Error> {
        Runtime::register_native_rt(
            emitter_ref,
            helper,
            cache_ms,
            forced,
            reason,
            _span,
        )
    }

    pub(crate) fn native_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &NativeFn,
        value_ty: Ty,
        mode: Inline,
        span: proc_macro2::Span,
        bindings: &[Binding],
    ) -> Result<Inlined, Error> {
        Runtime::native_call_rt(
            emitter_ref,
            item,
            value_ty,
            mode,
            span,
            bindings,
        )
    }

    pub(crate) fn record_pattern_events<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        pattern: &Pat,
    ) {
        Runtime::record_pattern_events_rt(emitter_ref, expr, pattern)
    }

    pub(crate) fn record_event<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        event: &Expr,
        literal: &Expr,
        negated: bool,
    ) {
        Runtime::record_event_rt(emitter_ref, event, literal, negated)
    }

    pub(crate) fn is_ctx_expr<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::is_ctx_expr_rt(emitter_ref, expr)
    }

    pub(crate) fn is_event_expr<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::is_event_expr_rt(emitter_ref, expr)
    }

    pub(crate) fn typed_event_method<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<&'static str> {
        Runtime::typed_event_method_rt(emitter_ref, expr)
    }

    pub(crate) fn typed_variant_label<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<&'static str> {
        Runtime::typed_variant_label_rt(emitter_ref, expr)
    }

    pub(crate) fn op_expr<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        Runtime::op_expr_rt(emitter_ref, expr)
    }

    /// The host-callback marker for a callback-id argument, or `None` when the
    /// argument is `None`. Compiled Luau names its callbacks, so the runtime
    /// hands the payload back to the entry's `onHostCallback`.
    pub(crate) fn callback_marker<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
    ) -> Result<Option<String>, Error> {
        Runtime::callback_marker_rt(emitter_ref, args, index)
    }

    /// The raw callback id for a strict handle helper, or `None` when the
    /// argument is `None`. The helper captures the id once and wraps it in a
    /// closure, so the host still sees a real API 57 function.
    pub(crate) fn strict_callback_id<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        args: &[&Expr],
        index: usize,
    ) -> Result<Option<String>, Error> {
        Runtime::strict_callback_id_rt(emitter_ref, args, index)
    }

    /// The strict callback value: a real closure for a callback id.
    pub(crate) fn strict_callback<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        inner: &Expr,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        Runtime::strict_callback_rt(emitter_ref, inner, span)
    }

    /// The strict callback closure for an id already held in a local.
    pub(crate) fn strict_callback_local_id<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        id: &str,
        span: proc_macro2::Span,
    ) -> Result<String, Error> {
        Runtime::strict_callback_local_id_rt(emitter_ref, id, span)
    }

    /// The stable id of a typed callback, at the call site or in a local.
    pub(crate) fn typed_callback_id<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        Runtime::typed_callback_id_rt(emitter_ref, expr)
    }

    /// The stable id of a typed action handle, at the call site or in a local.
    ///
    /// The unresolved marker comes back as-is; a caller that emits a handler
    /// must reject it.
    pub(crate) fn typed_action_id<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<String> {
        Runtime::typed_action_id_rt(emitter_ref, expr)
    }

    /// Updates the scope that owns an action binding.
    pub(crate) fn set_action_id<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        id: Option<String>,
    ) {
        Runtime::set_action_id_rt(emitter_ref, name, id)
    }

    /// Updates the scope that owns a callback binding.
    ///
    /// A reassignment cannot keep a compile-time id, because a later branch
    /// may take a different path through the assignment.
    pub(crate) fn set_callback_id<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        id: Option<String>,
    ) {
        Runtime::set_callback_id_rt(emitter_ref, name, id)
    }

    /// The value inside a `Some(...)` argument, or `nil` for `None`.
    pub(crate) fn option_value<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        argument: &Expr,
    ) -> Result<String, Error> {
        Runtime::option_value_rt(emitter_ref, argument)
    }

    pub(crate) fn op_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        name: &str,
    ) -> Result<(), Error> {
        Runtime::op_call_rt(emitter_ref, call, name)
    }

    /// Starts a typed property list. Each `Props` value owns its table, so a
    /// binding keeps its identity when a node reuses it.
    pub(crate) fn props_new<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) -> Result<(String, Ty), Error> {
        Runtime::props_new_rt(emitter_ref)
    }

    /// Lowers one `Props` builder method, if the receiver is a typed prop list.
    pub(crate) fn props_method<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<PropValue, Error> {
        Runtime::props_method_rt(emitter_ref, call)
    }

    /// The props argument at a node call site.
    /// The validated literal prop map in an expression, with marker objects
    /// converted and integer literals checked. `None` for anything that is
    /// not a `json!({...})` object map, and for a sole marker object, which
    /// is a handler value rather than a prop map. Byte values are left to
    /// `json_node`, which rejects them in strict mode.
    pub(crate) fn validated_literal_json_props<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
        lenient: bool,
    ) -> Result<Option<JsonNode>, Error> {
        Runtime::validated_literal_json_props_rt(emitter_ref, expr, lenient)
    }

    /// Records that the binding in the current scope holds the validated
    /// literal map from `validated_literal_json_props`.
    pub(crate) fn mark_literal_json_props<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::mark_literal_json_props_rt(emitter_ref, name)
    }

    /// Opens a provenance-only scope for a branch that lowering emits
    /// without a full scope. Branch-local bindings then cannot mark the
    /// enclosing binding live, while writes to an outer binding still
    /// invalidate it in its owning scope.
    pub(crate) fn push_literal_json_scope<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::push_literal_json_scope_rt(emitter_ref)
    }

    pub(crate) fn pop_literal_json_scope<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::pop_literal_json_scope_rt(emitter_ref)
    }

    /// Whether the innermost binding for a name is a live validated literal
    /// map. A `false` entry is a shadowing binding and blocks outer scopes.
    pub(crate) fn has_literal_json_props<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        Runtime::has_literal_json_props_rt(emitter_ref, name)
    }

    /// Clears live provenance in the scope that owns the binding. Writes
    /// from an inner block still clear the outer binding they mutate.
    pub(crate) fn invalidate_literal_json_props<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::invalidate_literal_json_props_rt(emitter_ref, name)
    }

    /// Clears provenance for a binding that an emitted line writes to. Every
    /// binding form goes through `push`, which already clears provenance for
    /// the new binding. A plain assignment, an index or field assignment,
    /// and a compound assignment reach `line` without a push, so they are
    /// caught here, including writes inside a closure body, which lowers
    /// through the same emitter.
    pub(crate) fn invalidate_literal_json_props_written<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        text: &str,
    ) {
        Runtime::invalidate_literal_json_props_written_rt(emitter_ref, text)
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
    pub(crate) fn props_arg<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(String, Ty), Error> {
        Runtime::props_arg_rt(emitter_ref, expr)
    }

    /// Holds a props table in a fresh local when the text is a plain binding.
    ///
    /// Rust evaluates the props argument before the children. Without this a
    /// child that reinitializes the binding would hand the constructor the
    /// replacement table.
    pub(crate) fn hold_props<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        props: (String, Ty),
    ) -> (String, Ty) {
        Runtime::hold_props_rt(emitter_ref, props)
    }

    /// Emits one node. Strict calls the API 57 constructor directly with the
    /// typed prop table; other modes keep the internal `{ kind, props, ... }`
    /// table the bridge and runtime converter already read.
    pub(crate) fn ui_node_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        kind: &str,
        props: (String, Ty),
        children: String,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        Runtime::ui_node_call_rt(emitter_ref, kind, props, children, span)
    }

    /// Emits a node whose kind is computed, which strict cannot prove against the
    /// API 57 constructor table.
    pub(crate) fn dynamic_ui_node<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        kind_expr: &Expr,
        kind: String,
        props: (String, Ty),
        children: String,
        span: proc_macro2::Span,
    ) -> Result<(String, Ty), Error> {
        Runtime::dynamic_ui_node_rt(
            emitter_ref,
            kind_expr,
            kind,
            props,
            children,
            span,
        )
    }

    /// Associated calls such as `Counter::load(&ctx)`.
    pub(crate) fn derived_state_call<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprCall,
        args: &[&Expr],
    ) -> Result<OptionalValue, Error> {
        Runtime::derived_state_call_rt(emitter_ref, call, args)
    }

    /// Instance calls such as `counter.save(&mut ops)`.
    pub(crate) fn derived_state_method<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        call: &ExprMethodCall,
    ) -> Result<OptionalValue, Error> {
        Runtime::derived_state_method_rt(emitter_ref, call)
    }

    pub(crate) fn stmt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmt: &Stmt,
    ) -> Result<(), Error> {
        Runtime::stmt_rt(emitter_ref, stmt)
    }

    pub(crate) fn tail_stmt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        stmt: &Stmt,
    ) -> Result<(), Error> {
        Runtime::tail_stmt_rt(emitter_ref, stmt)
    }

    pub(crate) fn tail_expr<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        Runtime::tail_expr_rt(emitter_ref, expr)
    }

    pub(crate) fn expr_stmt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) -> Result<(), Error> {
        Runtime::expr_stmt_rt(emitter_ref, expr)
    }

    pub(crate) fn let_condition_pair<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprLet,
    ) -> Result<(String, PatternBindings, Ty), Error> {
        Runtime::let_condition_pair_rt(emitter_ref, item)
    }

    pub(crate) fn push_let_frame<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::push_let_frame_rt(emitter_ref)
    }

    pub(crate) fn record_let_save<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::record_let_save_rt(emitter_ref, name)
    }

    pub(crate) fn pop_let_frame<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        Runtime::pop_let_frame_rt(emitter_ref)
    }

    pub(crate) fn let_condition<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprLet,
    ) -> Result<String, Error> {
        Runtime::let_condition_rt(emitter_ref, item)
    }

    pub(crate) fn const_bool<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> Option<bool> {
        Runtime::const_bool_rt(emitter_ref, expr)
    }

    pub(crate) fn match_stmt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        item: &syn::ExprMatch,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::match_stmt_rt(emitter_ref, item, tail)
    }

    pub(crate) fn pattern_match<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        value: &str,
        pattern: &Pat,
        error: Option<&str>,
    ) -> Result<(String, PatternBindings), Error> {
        Runtime::pattern_match_rt(emitter_ref, value, pattern, error)
    }

    /// The static type a pattern binds, so `Value::String(text)` reads as a
    /// string and `Some(items)` keeps the scrutee's array shape.
    pub(crate) fn binding_ty<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        pattern: &Pat,
        name: &str,
        outer: Ty,
    ) -> Ty {
        Runtime::binding_ty_rt(emitter_ref, pattern, name, outer)
    }

    pub(crate) fn tuple_shapes<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        items: &[Expr],
    ) -> Result<Vec<TupleShape>, Error> {
        Runtime::tuple_shapes_rt(emitter_ref, items)
    }

    pub(crate) fn assign<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        left: &Expr,
        right: &Expr,
        op: &str,
    ) -> Result<(), Error> {
        Runtime::assign_rt(emitter_ref, left, right, op)
    }

    /// The storage behind a guard chain such as `MUTEX.lock().unwrap()`, so
    /// `*guard = value` and `guard.field = value` write the static instead of
    /// the guard copy. Only a static is proven storage, and only the writable wrappers
    /// whose Luau mapping returns it are stripped.
    /// A lock static is storage a guard can alias, and only a std lock is
    /// proven. A crate type that happens to be named `Mutex` is not.
    pub(crate) fn guard_storage<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        ty: &Type,
        module: &str,
    ) -> bool {
        Runtime::guard_storage_rt(emitter_ref, ty, module)
    }

    pub(crate) fn place_alias<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<DerefPlace> {
        Runtime::place_alias_rt(emitter_ref, name)
    }

    pub(crate) fn clear_place_alias<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::clear_place_alias_rt(emitter_ref, name)
    }

    pub(crate) fn assign_target<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
        is_local: &mut bool,
    ) -> Result<String, Error> {
        Runtime::assign_target_rt(emitter_ref, expr, is_local)
    }
}

thread_local! {
    static ITER_DONE: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

thread_local! {
    static PARAM_WIDTHS: std::cell::RefCell<Vec<WidthScope>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

impl Runtime {
    pub(crate) fn new_emitter<'emitter>(
        ctx: &syn::Ident,
        bound_event: Option<String>,
        strings: &[&str],
        settings: &[&str],
        payload_params: &'static [PayloadParam],
        program: &'emitter Program,
        module: &str,
        native_mode: NativeMode,
        known_native: &'emitter BTreeMap<String, NativeFn>,
        strict: Option<StrictOptions<'emitter>>,
        has_action: bool,
        has_host_callback: bool,
    ) -> Emitter<'emitter> {
        Runtime::new_rt(
            ctx,
            bound_event,
            strings,
            settings,
            payload_params,
            program,
            module,
            native_mode,
            known_native,
            strict,
            has_action,
            has_host_callback,
        )
    }

    /// Whether the entry is emitted as a standalone strict script.
    pub(crate) fn strict<'emitter>(emitter_ref: &Emitter<'emitter>) -> bool {
        Runtime::strict_rt(emitter_ref)
    }

    pub(crate) fn statement_block<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        Runtime::statement_block_rt(emitter_ref, block)
    }

    pub(crate) fn block<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        Runtime::block_rt(emitter_ref, block)
    }

    pub(crate) fn block_inner<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
        tail: bool,
    ) -> Result<(), Error> {
        Runtime::block_inner_rt(emitter_ref, block, tail)
    }

    pub(crate) fn finish<'emitter>(emitter_ref: Emitter<'emitter>) -> Body {
        Runtime::finish_rt(emitter_ref)
    }

    pub(crate) fn line<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        text: &str,
    ) {
        Runtime::line_rt(emitter_ref, text)
    }

    pub(crate) fn push<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        ty: Ty,
    ) {
        Runtime::push_rt(emitter_ref, name, ty)
    }

    pub(crate) fn lookup<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<Ty> {
        Runtime::lookup_rt(emitter_ref, name)
    }

    /// Records whether a binding declared with `declared` is proven to hold
    /// a byte slice (`&[u8]`, `[u8; N]`, or a smart pointer to one). Bindings
    /// without a mark stay unproven, so value-typed text holders such as
    /// `Box<str>` parameters never pass as byte slices.
    pub(crate) fn mark_byte_slice<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        declared: &Type,
    ) {
        Runtime::mark_byte_slice_rt(emitter_ref, name, declared)
    }

    pub(crate) fn mark_byte_slice_proven<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        proven: bool,
    ) {
        Runtime::mark_byte_slice_proven_rt(emitter_ref, name, proven)
    }

    pub(crate) fn byte_slice_binding<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        Runtime::byte_slice_binding_rt(emitter_ref, name)
    }

    pub(crate) fn bind_name<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) -> String {
        Runtime::bind_name_rt(emitter_ref, name)
    }

    pub(crate) fn local_name<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> String {
        Runtime::local_name_rt(emitter_ref, name)
    }

    pub(crate) fn push_scope<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        Runtime::push_scope_rt(emitter_ref)
    }

    pub(crate) fn pop_scope<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        Runtime::pop_scope_rt(emitter_ref)
    }

    pub(crate) fn push_present_frame<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::push_present_frame_rt(emitter_ref)
    }

    pub(crate) fn pop_present_frame<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::pop_present_frame_rt(emitter_ref)
    }

    pub(crate) fn push_present_barrier<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        Runtime::push_present_barrier_rt(emitter_ref)
    }

    pub(crate) fn mark_present<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        Runtime::mark_present_rt(emitter_ref, place)
    }

    pub(crate) fn mark_present_expr<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) {
        Runtime::mark_present_expr_rt(emitter_ref, expr)
    }

    pub(crate) fn seeded_aliases<'emitter>(
        emitter_ref: &Emitter<'emitter>,
    ) -> HashMap<String, String> {
        Runtime::seeded_aliases_rt(emitter_ref)
    }

    pub(crate) fn alias_resolved<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        place: &str,
    ) -> Option<String> {
        Runtime::alias_resolved_rt(emitter_ref, place)
    }

    pub(crate) fn clear_present_place<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        Runtime::clear_present_place_rt(emitter_ref, place)
    }

    pub(crate) fn clear_present_target<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        target: &Expr,
    ) {
        Runtime::clear_present_target_rt(emitter_ref, target)
    }

    pub(crate) fn mark_present_cond<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        Runtime::mark_present_cond_rt(emitter_ref, place)
    }

    pub(crate) fn proven_present<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
        Runtime::proven_present_rt(emitter_ref, expr)
    }

    pub(crate) fn note_call_effects<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) {
        Runtime::note_call_effects_rt(emitter_ref, expr)
    }

    pub(crate) fn unmark_chars<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::unmark_chars_rt(emitter_ref, name)
    }

    pub(crate) fn mark_chars<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        Runtime::mark_chars_rt(emitter_ref, name)
    }

    pub(crate) fn is_chars<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        Runtime::is_chars_rt(emitter_ref, name)
    }

    pub(crate) fn temp<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) -> String {
        Runtime::temp_rt(emitter_ref)
    }

    /// Whether a source binding already owns this name in an open scope.
    pub(crate) fn declared<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        Runtime::declared_rt(emitter_ref, name)
    }

    /// Number of helper arguments materialized so far, so a loop condition can
    /// tell that staging would hoist an evaluation out of the loop.
    pub(crate) fn staged<'emitter>(emitter_ref: &Emitter<'emitter>) -> usize {
        Runtime::staged_rt(emitter_ref)
    }
}
