//! Luau emission, split by concern.
//!
//! `mod.rs` holds `Emitter`, `Body` and the output buffer. `statements.rs`
//! lowers statements and patterns, `expressions.rs` expressions,
//! `methods` method calls, split there by receiver class, `calls.rs` call
//! forms, `macros.rs` macro lowering, `ops.rs` `Op` construction, `native.rs`
//! the native boundary, `inline.rs` helper inlining, `constants.rs` constants
//! and statics, and `types.rs` the type model.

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
mod config;
mod constants;
mod expressions;
mod handles;
mod inline;
mod local;
mod macros;
mod methods;
mod native;
mod ops;
mod props;
mod state;
mod statements;
pub(super) mod timers;
mod types;

#[allow(unused_imports)]
use {
    batch::*, calls::*, config::*, expressions::*, inline::*, local::*,
    macros::*, methods::*, native::*, ops::*, props::*, state::*,
    statements::*, types::*,
};

pub(crate) use handles::runtime as handles_runtime;
pub(crate) use inline::Helper;
pub(crate) use native::{forced_native, native_runtime, stub_source};

/// Whether a declared type proves a byte slice: `&[u8]`, `[u8; N]`, or a
/// `Box`/`Rc`/`Arc`/`Cow`/`Vec` wrapping one of those.
pub(super) fn declared_byte_slice_type(ty: &Type) -> bool {
    fn is_u8(ty: &Type) -> bool {
        match ty {
            Type::Reference(reference) => is_u8(&reference.elem),
            Type::Paren(paren) => is_u8(&paren.elem),
            Type::Group(group) => is_u8(&group.elem),
            Type::Path(path) => path
                .path
                .segments
                .last()
                .is_some_and(|segment| segment.ident == "u8"),
            _ => false,
        }
    }
    match ty {
        Type::Reference(reference) => declared_byte_slice_type(&reference.elem),
        Type::Paren(paren) => declared_byte_slice_type(&paren.elem),
        Type::Group(group) => declared_byte_slice_type(&group.elem),
        Type::Slice(slice) => is_u8(&slice.elem),
        Type::Array(array) => is_u8(&array.elem),
        Type::Path(path) => {
            let Some(segment) = path.path.segments.last() else {
                return false;
            };
            if !matches!(
                segment.ident.to_string().as_str(),
                "Box" | "Rc" | "Arc" | "Cow" | "Vec"
            ) {
                return false;
            }
            let syn::PathArguments::AngleBracketed(args) = &segment.arguments
            else {
                return false;
            };
            let Some(syn::GenericArgument::Type(inner)) = args.args.first()
            else {
                return false;
            };
            declared_byte_slice_type(inner)
        }
        _ => false,
    }
}
impl<'a> Emitter<'a> {
    pub(crate) fn new(
        ctx: &syn::Ident,
        bound_event: Option<String>,
        strings: &[&str],
        settings: &[&str],
        payload_params: &'static [PayloadParam],
        program: &'a Program,
        module: &str,
        native_mode: NativeMode,
        known_native: &'a BTreeMap<String, NativeFn>,
        strict: Option<StrictOptions<'a>>,
        has_action: bool,
        has_host_callback: bool,
    ) -> Self {
        let emitter = Self {
            ctx: ctx.to_string(),
            out: String::new(),
            indent: 1,
            scopes: vec![HashMap::new()],
            callback_ids: vec![HashMap::new()],
            action_ids: vec![HashMap::new()],
            literal_json_props: vec![HashMap::new()],
            live_literal_json_props: 0,
            pending_action_id: None,
            events: BTreeSet::new(),
            negative_events: BTreeSet::new(),
            uses_event: false,
            bound_event,
            payload_params,
            params: Vec::new(),
            strings: strings.iter().map(|key| (*key).to_owned()).collect(),
            settings: settings.iter().map(|key| (*key).to_owned()).collect(),
            constants: HashMap::new(),
            constant_scopes: Vec::new(),
            program,
            module: module.to_owned(),
            home: module.to_owned(),
            inline_stack: Vec::new(),
            inline_budget: MAX_INLINE_CALLS,
            local_helpers: BTreeMap::new(),
            helper_null: BTreeSet::new(),
            deref_places: vec![HashMap::new()],
            let_scope_saves: Vec::new(),
            local_defs: String::new(),
            helper_result: false,
            helper_pair: false,
            statics: BTreeMap::new(),
            local_statics: Vec::new(),
            classes: HashMap::new(),
            self_class: None,
            pending_class: None,
            binding_classes: Vec::new(),
            pending_null_fields: None,
            null_fields: HashMap::new(),
            tuple_types: HashMap::new(),
            tuple_expr_shapes: HashMap::new(),
            tuple_expr_text: HashMap::new(),
            last_tuple_shape: None,
            unknown_value_tuple: false,
            null_texts: std::collections::BTreeSet::new(),
            last_value_ty: None,
            newtype_types: HashMap::new(),
            value_helper: false,
            in_statement: false,
            value_needed: false,
            containers: HashMap::new(),
            tail_target: None,
            tail_return_exits: false,
            uses_state: false,
            uses_payload: false,
            payload_escapes: false,
            uses_entry: false,
            uses_irem: false,
            uses_unwrap: false,
            uses_host_call: false,
            uses_query: false,
            uses_timers: false,
            uses_join: false,
            uses_bool_or: false,
            uses_replace: false,
            uses_source: false,
            uses_deep_clone: false,
            uses_array_shape: false,
            uses_count_keys: false,
            emitted: false,
            temp: 0,
            kw_scopes: vec![HashMap::new()],
            char_scopes: vec![HashMap::new()],
            present_scopes: vec![HashMap::new()],
            byte_slice_scopes: vec![HashMap::new()],
            present_aliases: vec![HashMap::new()],
            present_marked: false,
            condition_depth: 0,
            condition_mutated_roots: BTreeSet::new(),
            native_mode,
            known_native,
            native_found: BTreeMap::new(),
            native_calls: 0,
            uses_native: false,
            uses_native_context: false,
            deferred: 0,
            staged_args: 0,
            allocated_temps: BTreeSet::new(),
            inline_mut_params: Vec::new(),
            block_action_ids: HashMap::new(),
            block_callback_ids: HashMap::new(),
            iter_guards: Vec::new(),
            strict,
            values: HashMap::new(),
            actions: BTreeSet::new(),
            notify_actions: BTreeSet::new(),
            uses_config_table: false,
            uses_translations_table: false,
            uses_unpack: false,
            uses_utf8_check: false,
            uses_pcall: false,
            uses_pure: BTreeSet::new(),
            uses_action_dispatch: false,
            uses_callback_dispatch: false,
            uses_run_handle: false,
            uses_http_handle: false,
            uses_stream_handle: false,
            uses_watch_handle: false,
            has_action,
            has_host_callback,
        };
        methods::reset_iter_done();
        emitter
    }

    /// Whether the entry is emitted as a standalone strict script.
    pub(super) fn strict(&self) -> bool {
        self.strict.is_some()
    }

    pub(super) fn statement_block(
        &mut self,
        block: &syn::Block,
    ) -> Result<(), Error> {
        self.push_scope();
        self.local_statics.push(HashMap::new());
        let result = self.block_inner(block, false);
        self.local_statics.pop();
        self.pop_scope();
        result
    }

    pub(crate) fn block(&mut self, block: &syn::Block) -> Result<(), Error> {
        self.push_scope();
        self.local_statics.push(HashMap::new());
        let result = self.block_inner(block, true);
        self.local_statics.pop();
        self.pop_scope();
        result
    }

    pub(super) fn block_inner(
        &mut self,
        block: &syn::Block,
        tail: bool,
    ) -> Result<(), Error> {
        let Some((last, rest)) = block.stmts.split_last() else {
            return Ok(());
        };
        let mut index = 0;
        while index < rest.len() {
            let batched = self.native_batch(&rest[index..])?;
            if batched > 0 {
                index = index.saturating_add(batched);
                continue;
            }
            self.stmt(&rest[index])?;
            index = index.saturating_add(1);
        }
        if tail {
            self.tail_stmt(last)
        } else {
            self.stmt(last)
        }
    }

    pub(crate) fn finish(self) -> Body {
        let mut source = String::new();
        if self.uses_state {
            source.push_str(
                "  local plugin_state = state.get(STATE_KEY) or {}\n",
            );
        }
        if self.uses_entry {
            source.push_str("  local entry = ENTRY\n");
        }
        if self.uses_array_shape {
            source.push_str(&format!(
                concat!(
                    "  local function is_array(value)\n",
                    "    if type(value) ~= \"table\" then return false end\n",
                    "    local meta = getmetatable(value)\n",
                    "    if type(meta) == \"table\" and meta.{ARRAY_MARKER} then return true end\n",
                    "    local length = #value\n",
                    "    if length == 0 then return false end\n",
                    "    local count = 0\n",
                    "    for key in pairs(value) do\n",
                    "      if type(key) ~= \"number\" or key % 1 ~= 0 or key < 1 or key > length then return false end\n",
                    "      count = count + 1\n",
                    "    end\n",
                    "    return count == length\n",
                    "  end\n",
                ),
                ARRAY_MARKER = ARRAY_MARKER,
            ));
        }
        if self.uses_count_keys {
            source.push_str(concat!(
                "  local function count_keys(value)\n",
                "    local count = 0\n",
                "    for _ in pairs(value) do count = count + 1 end\n",
                "    return count\n",
                "  end\n",
            ));
        }
        if self.uses_deep_clone {
            source.push_str(concat!(
                "  local function deep_clone(value)\n",
                "    if type(value) ~= \"table\" then return value end\n",
                "    local copy = setmetatable({}, getmetatable(value))\n",
                "    for key, item in pairs(value) do copy[key] = deep_clone(item) end\n",
                "    return copy\n",
                "  end\n",
            ));
        }
        if self.uses_utf8_check {
            source.push_str(concat!(
                "  local function __check_utf8(value)\n",
                "    local ok, length = pcall(utf8.len, value)\n",
                "    if not ok or length == nil then return nil, \"invalid UTF-8\" end\n",
                "    return value\n",
                "  end\n",
            ));
        }
        source.push_str(&self.local_defs);
        source.push_str(&self.out);
        Body {
            source,
            events: self.events,
            negative_events: self.negative_events,
            uses_event: self.uses_event,
            uses_state: self.uses_state,
            uses_entry: self.uses_entry,
            uses_payload: self.uses_payload,
            payload_escapes: self.payload_escapes,
            uses_irem: self.uses_irem,
            uses_unwrap: self.uses_unwrap,
            uses_host_call: self.uses_host_call,
            uses_query: self.uses_query,
            uses_timers: self.uses_timers,
            uses_join: self.uses_join,
            uses_bool_or: self.uses_bool_or,
            uses_replace: self.uses_replace,
            uses_source: self.uses_source,
            params: self
                .payload_params
                .iter()
                .filter(|(_, body_param, _)| self.params.contains(body_param))
                .map(|(_, body_param, _)| *body_param)
                .collect(),
            is_empty: !self.emitted,
            uses_native: self.uses_native,
            native_calls: self.native_calls,
            uses_native_context: self.uses_native_context,
            native: self.native_found.into_values().collect(),
            statics: self
                .statics
                .values()
                .map(|def| (def.name.clone(), def.init.clone()))
                .collect(),
            actions: self.actions,
            notify_actions: self.notify_actions,
            uses_action_dispatch: self.uses_action_dispatch,
            uses_config_table: self.uses_config_table,
            uses_translations_table: self.uses_translations_table,
            uses_unpack: self.uses_unpack,
            uses_pcall: self.uses_pcall,
            uses_run_handle: self.uses_run_handle,
            uses_http_handle: self.uses_http_handle,
            uses_stream_handle: self.uses_stream_handle,
            uses_watch_handle: self.uses_watch_handle,
            uses_pure: self.uses_pure,
        }
    }

    pub(super) fn line(&mut self, text: &str) {
        self.invalidate_literal_json_props_written(text);
        for _ in 0..self.indent {
            self.out.push_str("  ");
        }
        self.out.push_str(text);
        self.out.push('\n');
    }

    pub(super) fn push(&mut self, name: &str, ty: Ty) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_owned(), ty);
        }
        // Only a binding that shadows a proven byte slice needs a false
        // entry. Unproven names already read as unproven by default, so
        // skipping the insert keeps this off the codegen hot path.
        if self.byte_slice_scopes.iter().any(|scope| !scope.is_empty())
            && self.byte_slice_binding(name)
            && let Some(scope) = self.byte_slice_scopes.last_mut()
        {
            scope.insert(name.to_owned(), false);
        }
        if self.present_marked
            && let Some(scope) = self.present_scopes.last_mut()
        {
            scope.insert(name.to_owned(), false);
        }
        if let Some(scope) = self.present_aliases.last_mut() {
            scope.remove(name);
        }
        // A binding shadows any live outer provenance for the same name.
        // Only the literal-map arm of `local()` marks a binding live, and
        // it does so after this push. With nothing live, skip the entry
        // and the lookup, and let lookup default the name to dead.
        if self.live_literal_json_props > 0
            && self.has_literal_json_props(name)
            && let Some(scope) = self.literal_json_props.last_mut()
            && scope.insert(name.to_owned(), false) == Some(true)
        {
            self.live_literal_json_props -= 1;
        }
    }

    pub(super) fn lookup(&self, name: &str) -> Option<Ty> {
        self.scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// Records whether a binding declared with `declared` is proven to hold
    /// a byte slice (`&[u8]`, `[u8; N]`, or a smart pointer to one). Bindings
    /// without a mark stay unproven, so value-typed text holders such as
    /// `Box<str>` parameters never pass as byte slices.
    pub(super) fn mark_byte_slice(&mut self, name: &str, declared: &Type) {
        self.mark_byte_slice_proven(name, declared_byte_slice_type(declared));
    }

    pub(super) fn mark_byte_slice_proven(&mut self, name: &str, proven: bool) {
        // Only proven bindings get an entry. Unproven names read as
        // unproven by default, and `push` inserts the false shadow entry
        // when a proven name is rebound.
        if proven && let Some(scope) = self.byte_slice_scopes.last_mut() {
            scope.insert(name.to_owned(), true);
        }
    }

    pub(super) fn byte_slice_binding(&self, name: &str) -> bool {
        self.byte_slice_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(false)
    }
    /// Names the generated scaffolding and prelude own. A user binding with one
    /// of these names would shadow the generated local or function, so
    /// `bind_name` renames it like a keyword.
    const RESERVED_NAMES: &[&str] = &[
        "ENTRY",
        "STATE_KEY",
        "ROOTS",
        "CONFIG",
        "CONFIG_KEYS",
        "LANGUAGES",
        "TRANSLATIONS",
        "entry",
        "payload",
        "event",
        "source",
        "plugin_state",
        "irem",
        "idiv",
        "unwrap",
        "bool_or",
        "replace_all",
        "deep_clone",
        "host_call",
        "host_query",
        "resolve_root",
        "join",
    ];

    pub(super) fn bind_name(&mut self, name: &str) -> String {
        let reserved = self
            .kw_scopes
            .iter()
            .flat_map(|scope| scope.values().cloned())
            .collect::<std::collections::BTreeSet<_>>();
        let mut suffix = 1;
        if !is_luau_keyword(name) {
            if !reserved.contains(name)
                && !self.allocated_temps.contains(name)
                && !Self::RESERVED_NAMES.contains(&name)
            {
                return name.to_owned();
            }
            let mut candidate = format!("{name}_{suffix}");
            while self
                .scopes
                .iter()
                .any(|scope| scope.contains_key(&candidate))
                || reserved.contains(&candidate)
            {
                suffix += 1;
                candidate = format!("{name}_{suffix}");
            }
            self.kw_scopes
                .last_mut()
                .expect("a scope always exists")
                .insert(name.to_owned(), candidate.clone());
            return candidate;
        }
        if let Some(existing) = self
            .kw_scopes
            .last()
            .and_then(|scope| scope.get(name))
            .cloned()
        {
            return existing;
        }
        let mut candidate = format!("__kw_{name}");
        while self
            .scopes
            .iter()
            .any(|scope| scope.contains_key(&candidate))
            || reserved.contains(&candidate)
        {
            candidate = format!("__kw_{name}_{suffix}");
            suffix += 1;
        }
        self.kw_scopes
            .last_mut()
            .expect("a scope always exists")
            .insert(name.to_owned(), candidate.clone());
        candidate
    }

    pub(super) fn local_name(&self, name: &str) -> String {
        if let Some(existing) = self
            .kw_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name))
        {
            return existing.clone();
        }
        if is_luau_keyword(name) {
            format!("__kw_{name}")
        } else {
            name.to_owned()
        }
    }
    pub(super) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
        self.byte_slice_scopes.push(HashMap::new());
        self.callback_ids.push(HashMap::new());
        self.action_ids.push(HashMap::new());
        self.literal_json_props.push(HashMap::new());
        self.kw_scopes.push(HashMap::new());
        self.constant_scopes.push(HashMap::new());
        self.char_scopes.push(HashMap::new());
        self.present_scopes.push(HashMap::new());
        self.present_aliases.push(HashMap::new());
        self.deref_places.push(HashMap::new());
    }

    pub(super) fn pop_scope(&mut self) {
        self.scopes.pop();
        self.byte_slice_scopes.pop();
        self.callback_ids.pop();
        self.action_ids.pop();
        if let Some(popped) = self.literal_json_props.pop() {
            self.live_literal_json_props = self
                .live_literal_json_props
                .saturating_sub(popped.values().filter(|live| **live).count());
        }
        self.kw_scopes.pop();
        self.constant_scopes.pop();
        self.char_scopes.pop();
        self.deref_places.pop();
        self.present_scopes.pop();
        self.present_aliases.pop();
    }

    pub(super) fn present_lookup(&self, place: &str) -> bool {
        for scope in self.present_scopes.iter().rev() {
            if let Some(value) = scope.get(place) {
                return *value;
            }
            if scope.contains_key(PRESENT_BARRIER) {
                break;
            }
        }
        false
    }

    pub(super) fn push_present_frame(&mut self) {
        self.present_scopes.push(HashMap::new());
        self.present_aliases.push(HashMap::new());
    }

    pub(super) fn pop_present_frame(&mut self) {
        self.present_scopes.pop();
        self.present_aliases.pop();
    }

    pub(super) fn push_present_barrier(&mut self) {
        let mut scope = HashMap::new();
        scope.insert(PRESENT_BARRIER.to_owned(), false);
        self.present_scopes.push(scope);
        self.present_aliases.push(HashMap::new());
    }

    pub(super) fn mark_present(&mut self, place: &str) {
        self.present_marked = true;
        if let Some(scope) = self.present_scopes.last_mut() {
            scope.insert(place.to_owned(), true);
        }
    }

    pub(super) fn mark_present_expr(&mut self, expr: &Expr) {
        if let Some(place) = place_key(expr) {
            self.mark_present(&place);
        }
    }

    pub(super) fn seeded_aliases(&self) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for scope in &self.deref_places {
            for (name, place) in scope.iter().filter_map(|(name, place)| {
                place.as_ref().map(|place| (name, place))
            }) {
                if place
                    .text
                    .chars()
                    .all(|c| c.is_alphanumeric() || c == '_' || c == '.')
                {
                    out.insert(name.clone(), place.text.clone());
                }
            }
        }
        for scope in &self.present_aliases {
            for (name, target) in scope {
                out.insert(name.clone(), target.clone());
            }
        }
        out
    }

    fn record_condition_root(&mut self, root: &str) {
        if self.condition_depth == 0 {
            return;
        }
        self.condition_mutated_roots.insert(root.to_owned());
        if let Some(resolved) = self.alias_resolved(root)
            && let Some(backing) = resolved.split('.').next()
        {
            self.condition_mutated_roots.insert(backing.to_owned());
        }
        for scope in &self.deref_places {
            for (name, place) in scope.iter().filter_map(|(name, place)| {
                place.as_ref().map(|place| (name, place))
            }) {
                if place.text == root
                    || place.text.starts_with(&format!("{root}."))
                {
                    self.condition_mutated_roots.insert(name.clone());
                }
            }
        }
        for scope in &self.present_aliases {
            for (name, target) in scope {
                if target == root || target.starts_with(&format!("{root}.")) {
                    self.condition_mutated_roots.insert(name.clone());
                }
            }
        }
    }

    pub(super) fn clear_present_root(&mut self, root: &str) {
        self.record_condition_root(root);
        if !self.present_marked {
            return;
        }
        let mut roots: Vec<String> = vec![root.to_owned()];
        for scope in &self.deref_places {
            for (name, place) in scope.iter().filter_map(|(name, place)| {
                place.as_ref().map(|place| (name, place))
            }) {
                if place.text == root
                    || place.text.starts_with(&format!("{root}."))
                {
                    roots.push(name.clone());
                }
                if name == root
                    && let Some(backing) = place.text.split('.').next()
                {
                    roots.push(backing.to_owned());
                }
            }
        }
        for scope in &self.present_aliases {
            for (name, target) in scope {
                if target == root || target.starts_with(&format!("{root}.")) {
                    roots.push(name.clone());
                }
                if name == root
                    && let Some(backing) = target.split('.').next()
                {
                    roots.push(backing.to_owned());
                }
            }
        }
        for root in roots {
            let prefix = format!("{root}.");
            for scope in self.present_scopes.iter_mut() {
                let keys: Vec<String> = scope
                    .keys()
                    .filter(|key| {
                        key.as_str() == root || key.starts_with(&prefix)
                    })
                    .cloned()
                    .collect();
                for key in keys {
                    scope.insert(key, false);
                }
            }
        }
    }

    fn alias_resolved(&self, place: &str) -> Option<String> {
        let root = place.split('.').next()?;
        for scope in self.present_aliases.iter().rev() {
            if let Some(backing) = scope.get(root) {
                return Some(format!("{}{}", backing, &place[root.len()..]));
            }
        }
        let alias = self.place_alias(root)?;
        Some(format!("{}{}", alias.text, &place[root.len()..]))
    }

    pub(super) fn clear_present_place(&mut self, place: &str) {
        if let Some(root) = place.split('.').next() {
            let root = root.to_owned();
            self.record_condition_root(&root);
        }
        if !self.present_marked {
            return;
        }
        let mut effective: Vec<String> = vec![place.to_owned()];
        if let Some(resolved) = self.alias_resolved(place) {
            effective.push(resolved);
        }
        let resolved_keys: Vec<(String, Option<String>)> = {
            let mut keys: Vec<String> = Vec::new();
            for scope in &self.present_scopes {
                for key in scope.keys() {
                    if !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
            }
            keys.into_iter()
                .map(|key| {
                    let resolved = self.alias_resolved(&key);
                    (key, resolved)
                })
                .collect()
        };
        let matched: Vec<String> = resolved_keys
            .iter()
            .filter(|(key, resolved)| {
                effective.iter().any(|target| {
                    key.as_str() == target
                        || key.starts_with(&format!("{target}."))
                        || target.starts_with(&format!("{key}."))
                        || resolved.as_deref().is_some_and(|resolved| {
                            resolved == target
                                || resolved.starts_with(&format!("{target}."))
                                || target.starts_with(&format!("{resolved}."))
                        })
                })
            })
            .map(|(key, _)| key.clone())
            .collect();
        for scope in self.present_scopes.iter_mut() {
            for key in &matched {
                if scope.contains_key(key) {
                    scope.insert(key.clone(), false);
                }
            }
        }
    }

    pub(super) fn clear_present_target(&mut self, target: &Expr) {
        if let Some(place) = target_place(target) {
            self.clear_present_place(&place);
        } else if let Some(root) = place_root(target) {
            self.clear_present_root(&root);
        }
    }

    pub(super) fn mark_present_cond(&mut self, place: &str) {
        let root = place.split('.').next().unwrap_or(place);
        if !self.condition_mutated_roots.contains(root) {
            self.mark_present(place);
        }
    }

    pub(super) fn proven_present(&self, expr: &Expr) -> bool {
        match strip_reference(expr) {
            Expr::Call(call)
                if matches!(
                    path_last_name(&call.func).as_deref(),
                    Some("Some" | "Ok")
                ) && call.args.len() == 1
                    && matches!(
                        strip_reference(&call.args[0]),
                        Expr::Struct(_)
                            | Expr::Array(_)
                            | Expr::Tuple(_)
                            | Expr::Lit(_)
                    ) =>
            {
                true
            }
            _ if !self.present_marked => false,
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "clone" | "to_owned" | "as_ref" | "as_deref" | "copied"
                ) =>
            {
                self.proven_present(&call.receiver)
            }
            Expr::Macro(mac) if macro_name(mac) == "json" => {
                let Ok(node) = syn::parse2::<JsonNode>(mac.mac.tokens.clone())
                else {
                    return false;
                };
                match node {
                    JsonNode::Expr(inner) => self.proven_present(&inner),
                    _ => false,
                }
            }
            other => place_key(other)
                .is_some_and(|place| self.present_lookup(&place)),
        }
    }

    pub(super) fn note_call_effects(&mut self, expr: &Expr) {
        if !self.present_marked && self.condition_depth == 0 {
            return;
        }
        match strip_reference(expr) {
            Expr::Call(call) => {
                for arg in &call.args {
                    self.note_mut_arg(arg);
                }
            }
            Expr::MethodCall(call) => {
                for arg in &call.args {
                    self.note_mut_arg(arg);
                }
                let method = call.method.to_string();
                if !NON_MUTATING_METHODS.contains(&method.as_str())
                    && !matches!(
                        method.as_str(),
                        "is_some" | "is_none" | "is_ok" | "is_err"
                    )
                    && let Some(place) = place_key(&call.receiver)
                {
                    self.clear_present_place(&place);
                }
            }
            _ => {}
        }
    }

    fn note_mut_arg(&mut self, arg: &Expr) {
        match arg {
            Expr::Reference(reference) if reference.mutability.is_some() => {
                if let Some(place) = place_key(&reference.expr) {
                    self.clear_present_place(&place);
                }
            }
            Expr::Reference(_) => {}
            Expr::Paren(paren) => self.note_mut_arg(&paren.expr),
            Expr::Group(group) => self.note_mut_arg(&group.expr),
            _ => {
                if let Some(place) = place_key(arg)
                    && self.alias_resolved(&place).is_some()
                {
                    self.clear_present_place(&place);
                }
            }
        }
    }

    pub(super) fn unmark_chars(&mut self, name: &str) {
        if let Some(scope) = self.char_scopes.last_mut() {
            scope.insert(name.to_owned(), false);
        }
    }

    pub(super) fn mark_chars(&mut self, name: &str) {
        if let Some(scope) = self.char_scopes.last_mut() {
            scope.insert(name.to_owned(), true);
        }
    }

    pub(super) fn is_chars(&self, name: &str) -> bool {
        self.char_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(false)
    }

    pub(super) fn temp(&mut self) -> String {
        loop {
            self.temp = self.temp.saturating_add(1);
            let candidate = format!("__t{}", self.temp);
            if !self.declared(&candidate) {
                self.allocated_temps.insert(candidate.clone());
                return candidate;
            }
        }
    }

    /// Whether a source binding already owns this name in an open scope.
    fn declared(&self, name: &str) -> bool {
        self.scopes.iter().any(|scope| scope.contains_key(name))
            || self.allocated_temps.contains(name)
            || self
                .kw_scopes
                .iter()
                .any(|scope| scope.values().any(|value| value == name))
    }

    /// Number of helper arguments materialized so far, so a loop condition can
    /// tell that staging would hoist an evaluation out of the loop.
    pub(super) fn staged(&self) -> usize {
        self.staged_args
    }
}

/// The Luau expression for an empty JSON array.
///
/// An empty table is the one container shape Luau cannot tell from an empty
/// object, so arrays carry a metatable marker that `noctalia.json.encode` and
/// `json.decode` honor. `crates/luau` keeps the same field name and asserts
/// the pair in `tests`.
pub(crate) const ARRAY_MARKER: &str = "__noctalia_array";

/// Where a list iterator keeps its position, in the table's metatable so the
/// elements stay a clean sequence.
pub(crate) const CURSOR_MARKER: &str = "__noctalia_cursor";

pub(crate) fn empty_array() -> String {
    format!("setmetatable({{}}, {{ {ARRAY_MARKER} = true }})")
}

/// The shape of a tuple value, kept so nested destructuring can carry the
/// nullness of an inner element through each step.
#[derive(Clone, PartialEq)]
pub(crate) enum TupleShape {
    Leaf(Ty),
    Tuple(Vec<TupleShape>),
}

impl TupleShape {
    pub(crate) fn any_null(&self) -> bool {
        match self {
            Self::Leaf(ty) => ty.null,
            Self::Tuple(shapes) => shapes.iter().any(Self::any_null),
        }
    }
}

pub(crate) type PayloadParam = (&'static str, &'static str, &'static str);

pub(crate) type Constant = (String, Ty);

pub(crate) type Constants = HashMap<String, Constant>;

#[derive(Clone)]
pub(crate) struct LocalStatic {
    pub(crate) name: String,
    pub(crate) kind: StaticKind,
    pub(crate) guard: bool,
}

/// Proven storage behind a bound `&mut` local or lock guard. `kind` is the
/// backing static kind for guards, so a lazy or once slot stays rejected.
#[derive(Clone)]
pub(crate) struct DerefPlace {
    pub(crate) text: String,
    pub(crate) kind: Option<StaticKind>,
}
pub(crate) type LocalStatics = Vec<HashMap<String, LocalStatic>>;

pub(crate) type LetScopeSave = (String, Option<Ty>, Option<usize>);
pub(crate) type LetScopeSaves = Vec<Vec<LetScopeSave>>;

pub(crate) type PatternBindings = Vec<(String, String)>;

pub(crate) type OptionalValue = Option<(String, Ty)>;

pub(crate) type OptionalStatic = Option<(String, StaticKind)>;

pub(crate) type Inlined = Option<(String, Ty)>;

/// Payload keys that map directly to a callback parameter, so the generated
/// body can take the argument instead of building and reading a payload table.
pub(crate) fn payload_params(event: &str) -> &'static [PayloadParam] {
    match event {
        "activate" => &[("id", "arg_id", "id")],
        "search" | "search_change" | "query" => &[("text", "arg_text", "text")],
        "ipc" => &[
            ("event", "arg_event", "event"),
            ("payload", "arg_payload", "payload"),
        ],
        "scroll" => &[("axis", "arg_axis", "axis")],
        "key" => &[("chord", "arg_chord", "chord")],
        "open" => &[("context", "arg_context", "context")],
        "audio_spectrum" => &[
            ("values_csv", "arg_values_csv", "valuesCsv"),
            ("state_csv", "arg_state_csv", "stateCsv"),
        ],
        _ => &[],
    }
}

#[derive(Default)]
pub(crate) struct Body {
    pub source: String,
    pub events: BTreeSet<String>,
    pub negative_events: BTreeSet<String>,
    pub uses_event: bool,
    pub uses_state: bool,
    pub uses_entry: bool,
    pub uses_payload: bool,
    pub payload_escapes: bool,
    pub uses_irem: bool,
    pub uses_unwrap: bool,
    pub uses_host_call: bool,
    pub uses_query: bool,
    pub uses_timers: bool,
    pub uses_join: bool,
    pub uses_bool_or: bool,
    pub uses_replace: bool,
    pub uses_source: bool,
    pub params: Vec<&'static str>,
    pub is_empty: bool,
    /// Native helper call sites in this body.
    pub native_calls: usize,
    pub uses_native: bool,
    pub uses_native_context: bool,
    pub native: Vec<NativeFn>,
    pub statics: Vec<(String, String)>,
    pub actions: BTreeSet<String>,
    pub notify_actions: BTreeSet<String>,
    pub uses_action_dispatch: bool,
    pub uses_config_table: bool,
    pub uses_translations_table: bool,
    pub uses_unpack: bool,
    pub uses_pcall: bool,
    pub uses_run_handle: bool,
    pub uses_http_handle: bool,
    pub uses_stream_handle: bool,
    pub uses_watch_handle: bool,
    pub uses_pure: BTreeSet<crate::pure::Helper>,
}

#[derive(Clone)]
pub(crate) struct Emitter<'a> {
    ctx: String,
    out: String,
    indent: usize,
    scopes: Vec<HashMap<String, Ty>>,
    callback_ids: Vec<HashMap<String, String>>,
    action_ids: Vec<HashMap<String, String>>,
    literal_json_props: Vec<HashMap<String, bool>>,
    live_literal_json_props: usize,
    pending_action_id: Option<String>,
    events: BTreeSet<String>,
    negative_events: BTreeSet<String>,
    uses_event: bool,
    bound_event: Option<String>,
    payload_params: &'static [PayloadParam],
    params: Vec<&'static str>,
    strings: Vec<String>,
    settings: Vec<String>,
    constants: Constants,
    constant_scopes: Vec<Constants>,
    program: &'a Program,
    module: String,
    home: String,
    inline_stack: Vec<String>,
    inline_budget: usize,
    local_helpers: BTreeMap<String, String>,
    helper_null: BTreeSet<String>,
    deref_places: Vec<HashMap<String, Option<DerefPlace>>>,
    let_scope_saves: LetScopeSaves,
    local_defs: String,
    helper_result: bool,
    helper_pair: bool,
    statics: BTreeMap<String, StaticDef>,
    local_statics: LocalStatics,
    classes: HashMap<String, String>,
    /// Per-binding classes collected while lowering call arguments, aligned
    /// with the bindings of the next inlined call. Drained by `inline`.
    binding_classes: Vec<Option<String>>,
    self_class: Option<String>,
    pending_class: Option<String>,
    pending_null_fields: Option<BTreeSet<String>>,
    null_fields: HashMap<String, BTreeSet<String>>,
    tuple_types: HashMap<String, Vec<TupleShape>>,
    tuple_expr_shapes: HashMap<String, Vec<TupleShape>>,
    tuple_expr_text: HashMap<String, String>,
    last_tuple_shape: Option<Vec<TupleShape>>,
    unknown_value_tuple: bool,
    null_texts: std::collections::BTreeSet<String>,
    last_value_ty: Option<Ty>,
    newtype_types: HashMap<String, Ty>,
    value_helper: bool,
    in_statement: bool,
    value_needed: bool,
    containers: HashMap<String, StaticKind>,
    tail_target: Option<String>,
    tail_return_exits: bool,
    uses_state: bool,
    uses_payload: bool,
    payload_escapes: bool,
    uses_entry: bool,
    uses_irem: bool,
    uses_unwrap: bool,
    uses_host_call: bool,
    uses_query: bool,
    uses_timers: bool,
    uses_join: bool,
    uses_bool_or: bool,
    uses_replace: bool,
    uses_source: bool,
    uses_deep_clone: bool,
    uses_array_shape: bool,
    uses_count_keys: bool,
    emitted: bool,
    temp: usize,
    kw_scopes: Vec<HashMap<String, String>>,
    char_scopes: Vec<HashMap<String, bool>>,
    present_scopes: Vec<HashMap<String, bool>>,
    byte_slice_scopes: Vec<HashMap<String, bool>>,
    present_aliases: Vec<HashMap<String, String>>,
    present_marked: bool,
    condition_depth: usize,
    condition_mutated_roots: BTreeSet<String>,
    native_mode: NativeMode,
    known_native: &'a BTreeMap<String, NativeFn>,
    native_found: BTreeMap<String, NativeFn>,
    native_calls: usize,
    uses_native: bool,
    uses_native_context: bool,
    deferred: usize,
    staged_args: usize,
    allocated_temps: BTreeSet<String>,
    inline_mut_params: Vec<BTreeSet<String>>,
    block_action_ids: HashMap<(String, usize, usize), String>,
    block_callback_ids: HashMap<(String, usize, usize), String>,
    iter_guards: Vec<String>,
    strict: Option<StrictOptions<'a>>,
    values: HashMap<String, String>,
    actions: BTreeSet<String>,
    notify_actions: BTreeSet<String>,
    uses_config_table: bool,
    uses_translations_table: bool,
    uses_unpack: bool,
    uses_utf8_check: bool,
    uses_pcall: bool,
    uses_pure: BTreeSet<crate::pure::Helper>,
    uses_action_dispatch: bool,
    uses_callback_dispatch: bool,
    uses_run_handle: bool,
    uses_http_handle: bool,
    uses_stream_handle: bool,
    uses_watch_handle: bool,
    has_action: bool,
    has_host_callback: bool,
}

pub(crate) const MAX_INLINE_CALLS: usize = 300;

const PRESENT_BARRIER: &str = "\u{0}present-barrier";

const NON_MUTATING_METHODS: &[&str] = &[
    "clone",
    "to_owned",
    "as_ref",
    "as_deref",
    "copied",
    "unwrap",
    "expect",
    "len",
    "is_empty",
    "contains",
    "contains_key",
    "get",
    "as_bytes",
    "as_str",
    "as_object",
    "as_array",
    "as_i64",
    "as_u64",
    "as_f64",
    "as_bool",
    "to_string",
    "to_str",
    "chars",
    "bytes",
    "iter",
    "keys",
    "values",
    "to_vec",
];

/// The dotted name of a plain local or field place, for presence proofs.
/// Dereferences are transparent because guards and stores write them alike.
pub(crate) fn place_key(expr: &Expr) -> Option<String> {
    match strip_reference(expr) {
        Expr::Path(path) => {
            path.path.get_ident().map(|ident| ident.to_string())
        }
        Expr::Field(field) => {
            let base = place_key(&field.base)?;
            match &field.member {
                Member::Named(member) => Some(format!("{base}.{member}")),
                Member::Unnamed(member) => {
                    Some(format!("{base}.{}", member.index))
                }
            }
        }
        Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
            place_key(&unary.expr)
        }
        _ => None,
    }
}

/// The root binding of a place expression, through fields and indexes.
pub(crate) fn place_root(expr: &Expr) -> Option<String> {
    match strip_reference(expr) {
        Expr::Path(path) => {
            path.path.get_ident().map(|ident| ident.to_string())
        }
        Expr::Field(field) => place_root(&field.base),
        Expr::Index(index) => place_root(&index.expr),
        Expr::Unary(unary) if matches!(unary.op, UnOp::Deref(_)) => {
            place_root(&unary.expr)
        }
        _ => None,
    }
}

/// The place an assignment writes: the place itself, or the container place
/// for an index write whose key is not a plain field.
pub(crate) fn target_place(expr: &Expr) -> Option<String> {
    match strip_reference(expr) {
        Expr::Index(index) => place_key(&index.expr),
        other => place_key(other),
    }
}

pub(crate) fn pattern_is_some(pat: &Pat) -> bool {
    match pat {
        Pat::TupleStruct(item) => {
            item.path.segments.last().is_some_and(|segment| {
                matches!(segment.ident.to_string().as_str(), "Some" | "Ok")
            })
        }
        Pat::Paren(paren) => pattern_is_some(&paren.pat),
        Pat::Reference(reference) => pattern_is_some(&reference.pat),
        _ => false,
    }
}

fn pattern_last_name(pat: &Pat) -> Option<String> {
    match pat {
        Pat::TupleStruct(item) => item
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        Pat::Path(path) => path
            .path
            .segments
            .last()
            .map(|segment| segment.ident.to_string()),
        Pat::Paren(paren) => pattern_last_name(&paren.pat),
        Pat::Reference(reference) => pattern_last_name(&reference.pat),
        _ => None,
    }
}

fn matches_place(mac: &ExprMacro, wanted: &str) -> Option<String> {
    if macro_name(mac) != "matches" {
        return None;
    }
    let parsed: MatchesArgs = syn::parse2(mac.mac.tokens.clone()).ok()?;
    if parsed.guard.is_some() {
        return None;
    }
    if pattern_last_name(&parsed.pat).as_deref() != Some(wanted) {
        return None;
    }
    place_key(&parsed.expr)
}

/// Places proven present when the condition holds.
pub(crate) fn positive_present_places(cond: &Expr) -> Vec<String> {
    match strip_reference(cond) {
        Expr::MethodCall(call) if call.method == "is_some" => {
            place_key(&call.receiver).into_iter().collect()
        }
        Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_)) => {
            negative_present_places(&unary.expr)
        }
        Expr::Binary(binary) if matches!(binary.op, BinOp::And(_)) => {
            let mut places = positive_present_places(&binary.left);
            places.extend(positive_present_places(&binary.right));
            places
        }
        Expr::Macro(mac) => matches_place(mac, "Some").into_iter().collect(),
        Expr::Let(item) if pattern_is_some(&item.pat) => {
            place_key(&item.expr).into_iter().collect()
        }
        _ => Vec::new(),
    }
}

/// Places proven present when the condition fails.
pub(crate) fn negative_present_places(cond: &Expr) -> Vec<String> {
    match strip_reference(cond) {
        Expr::MethodCall(call) if call.method == "is_none" => {
            place_key(&call.receiver).into_iter().collect()
        }
        Expr::Unary(unary) if matches!(unary.op, UnOp::Not(_)) => {
            positive_present_places(&unary.expr)
        }
        Expr::Binary(binary) if matches!(binary.op, BinOp::Or(_)) => {
            let mut places = negative_present_places(&binary.left);
            places.extend(negative_present_places(&binary.right));
            places
        }
        Expr::Macro(mac) => matches_place(mac, "None").into_iter().collect(),
        _ => Vec::new(),
    }
}

pub(crate) fn expr_diverges(expr: &Expr) -> bool {
    match strip_reference(expr) {
        Expr::Return(_) | Expr::Break(_) | Expr::Continue(_) => true,
        Expr::Call(call) => is_ok_call(call),
        Expr::Macro(mac) => {
            matches!(macro_name(mac).as_str(), "panic" | "unreachable")
        }
        Expr::Block(block) => block_diverges(&block.block),
        Expr::If(item) => {
            let (links, else_branch) = if_chain(item);
            else_branch.is_some_and(|branch| expr_diverges(branch))
                && links.iter().all(|(_, block)| block_diverges(block))
        }
        _ => false,
    }
}

pub(crate) fn block_diverges(block: &syn::Block) -> bool {
    match block.stmts.last() {
        Some(Stmt::Expr(expr, _)) => expr_diverges(expr),
        Some(Stmt::Local(_)) => false,
        _ => false,
    }
}

/// Places proven present after an if chain whose taken exits all diverge:
/// with no else, every condition failed. With one condition and a diverging
/// else, that condition held.
pub(crate) fn if_chain_after_places(
    chain: &[(&Expr, &syn::Block)],
    else_branch: Option<&Expr>,
) -> Vec<String> {
    match else_branch {
        None if chain.iter().all(|(_, block)| block_diverges(block)) => chain
            .iter()
            .flat_map(|(condition, _)| negative_present_places(condition))
            .collect(),
        Some(branch) if chain.len() == 1 && expr_diverges(branch) => {
            positive_present_places(chain[0].0)
        }
        _ => Vec::new(),
    }
}
