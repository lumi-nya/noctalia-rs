use super::*;

/// Names the generated scaffolding and prelude own. A user binding with one
/// of these names would shadow the generated local or function, so
/// `bind_name` renames it like a keyword.
pub(crate) const RESERVED_NAMES: &[&str] = &[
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
impl Runtime {
    pub(crate) fn new_rt<'emitter>(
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
        let emitter = Emitter {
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
        reset_iter_done();
        emitter
    }

    /// Whether the entry is emitted as a standalone strict script.
    pub(crate) fn strict_rt<'emitter>(emitter_ref: &Emitter<'emitter>) -> bool {
        emitter_ref.strict.is_some()
    }

    pub(crate) fn statement_block_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        let result = Runtime::block_inner(emitter_ref, block, false);
        emitter_ref.local_statics.pop();
        Runtime::pop_scope(emitter_ref);
        result
    }

    pub(crate) fn block_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
    ) -> Result<(), Error> {
        Runtime::push_scope(emitter_ref);
        emitter_ref.local_statics.push(HashMap::new());
        let result = Runtime::block_inner(emitter_ref, block, true);
        emitter_ref.local_statics.pop();
        Runtime::pop_scope(emitter_ref);
        result
    }

    pub(crate) fn block_inner_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        block: &syn::Block,
        tail: bool,
    ) -> Result<(), Error> {
        let Some((last, rest)) = block.stmts.split_last() else {
            return Ok(());
        };
        let mut index = 0;
        while index < rest.len() {
            let batched = Runtime::native_batch(emitter_ref, &rest[index..])?;
            if batched > 0 {
                index = index.saturating_add(batched);
                continue;
            }
            Runtime::stmt(emitter_ref, &rest[index])?;
            index = index.saturating_add(1);
        }
        if tail {
            Runtime::tail_stmt(emitter_ref, last)
        } else {
            Runtime::stmt(emitter_ref, last)
        }
    }

    pub(crate) fn finish_rt<'emitter>(emitter_ref: Emitter<'emitter>) -> Body {
        let mut source = String::new();
        if emitter_ref.uses_state {
            source.push_str(
                "  local plugin_state = state.get(STATE_KEY) or {}\n",
            );
        }
        if emitter_ref.uses_entry {
            source.push_str("  local entry = ENTRY\n");
        }
        if emitter_ref.uses_array_shape {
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
        if emitter_ref.uses_count_keys {
            source.push_str(concat!(
                "  local function count_keys(value)\n",
                "    local count = 0\n",
                "    for _ in pairs(value) do count = count + 1 end\n",
                "    return count\n",
                "  end\n",
            ));
        }
        if emitter_ref.uses_deep_clone {
            source.push_str(concat!(
                "  local function deep_clone(value)\n",
                "    if type(value) ~= \"table\" then return value end\n",
                "    local copy = setmetatable({}, getmetatable(value))\n",
                "    for key, item in pairs(value) do copy[key] = deep_clone(item) end\n",
                "    return copy\n",
                "  end\n",
            ));
        }
        if emitter_ref.uses_utf8_check {
            source.push_str(concat!(
                "  local function __check_utf8(value)\n",
                "    local ok, length = pcall(utf8.len, value)\n",
                "    if not ok or length == nil then return nil, \"invalid UTF-8\" end\n",
                "    return value\n",
                "  end\n",
            ));
        }
        source.push_str(&emitter_ref.local_defs);
        source.push_str(&emitter_ref.out);
        Body {
            source,
            events: emitter_ref.events,
            negative_events: emitter_ref.negative_events,
            uses_event: emitter_ref.uses_event,
            uses_state: emitter_ref.uses_state,
            uses_entry: emitter_ref.uses_entry,
            uses_payload: emitter_ref.uses_payload,
            payload_escapes: emitter_ref.payload_escapes,
            uses_irem: emitter_ref.uses_irem,
            uses_unwrap: emitter_ref.uses_unwrap,
            uses_host_call: emitter_ref.uses_host_call,
            uses_query: emitter_ref.uses_query,
            uses_timers: emitter_ref.uses_timers,
            uses_join: emitter_ref.uses_join,
            uses_bool_or: emitter_ref.uses_bool_or,
            uses_replace: emitter_ref.uses_replace,
            uses_source: emitter_ref.uses_source,
            params: emitter_ref
                .payload_params
                .iter()
                .filter(|(_, body_param, _)| {
                    emitter_ref.params.contains(body_param)
                })
                .map(|(_, body_param, _)| *body_param)
                .collect(),
            is_empty: !emitter_ref.emitted,
            uses_native: emitter_ref.uses_native,
            native_calls: emitter_ref.native_calls,
            uses_native_context: emitter_ref.uses_native_context,
            native: emitter_ref.native_found.into_values().collect(),
            statics: emitter_ref
                .statics
                .values()
                .map(|def| (def.name.clone(), def.init.clone()))
                .collect(),
            actions: emitter_ref.actions,
            notify_actions: emitter_ref.notify_actions,
            uses_action_dispatch: emitter_ref.uses_action_dispatch,
            uses_config_table: emitter_ref.uses_config_table,
            uses_translations_table: emitter_ref.uses_translations_table,
            uses_unpack: emitter_ref.uses_unpack,
            uses_pcall: emitter_ref.uses_pcall,
            uses_run_handle: emitter_ref.uses_run_handle,
            uses_http_handle: emitter_ref.uses_http_handle,
            uses_stream_handle: emitter_ref.uses_stream_handle,
            uses_watch_handle: emitter_ref.uses_watch_handle,
            uses_pure: emitter_ref.uses_pure,
        }
    }

    pub(crate) fn line_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        text: &str,
    ) {
        Runtime::invalidate_literal_json_props_written(emitter_ref, text);
        for _ in 0..emitter_ref.indent {
            emitter_ref.out.push_str("  ");
        }
        emitter_ref.out.push_str(text);
        emitter_ref.out.push('\n');
    }

    pub(crate) fn push_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        ty: Ty,
    ) {
        if let Some(scope) = emitter_ref.scopes.last_mut() {
            scope.insert(name.to_owned(), ty);
        }
        // Only a binding that shadows a proven byte slice needs a false
        // entry. Unproven names already read as unproven by default, so
        // skipping the insert keeps this off the codegen hot path.
        if emitter_ref
            .byte_slice_scopes
            .iter()
            .any(|scope| !scope.is_empty())
            && Runtime::byte_slice_binding(emitter_ref, name)
            && let Some(scope) = emitter_ref.byte_slice_scopes.last_mut()
        {
            scope.insert(name.to_owned(), false);
        }
        if emitter_ref.present_marked
            && let Some(scope) = emitter_ref.present_scopes.last_mut()
        {
            scope.insert(name.to_owned(), false);
        }
        if let Some(scope) = emitter_ref.present_aliases.last_mut() {
            scope.remove(name);
        }
        // A binding shadows any live outer provenance for the same name.
        // Only the literal-map arm of `local()` marks a binding live, and
        // it does so after this push. With nothing live, skip the entry
        // and the lookup, and let lookup default the name to dead.
        if emitter_ref.live_literal_json_props > 0
            && Runtime::has_literal_json_props(emitter_ref, name)
            && let Some(scope) = emitter_ref.literal_json_props.last_mut()
            && scope.insert(name.to_owned(), false) == Some(true)
        {
            emitter_ref.live_literal_json_props -= 1;
        }
    }

    pub(crate) fn lookup_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> Option<Ty> {
        emitter_ref
            .scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
    }

    /// Records whether a binding declared with `declared` is proven to hold
    /// a byte slice (`&[u8]`, `[u8; N]`, or a smart pointer to one). Bindings
    /// without a mark stay unproven, so value-typed text holders such as
    /// `Box<str>` parameters never pass as byte slices.
    pub(crate) fn mark_byte_slice_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        declared: &Type,
    ) {
        Runtime::mark_byte_slice_proven(
            emitter_ref,
            name,
            declared_byte_slice_type(declared),
        );
    }

    pub(crate) fn mark_byte_slice_proven_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
        proven: bool,
    ) {
        // Only proven bindings get an entry. Unproven names read as
        // unproven by default, and `push` inserts the false shadow entry
        // when a proven name is rebound.
        if proven && let Some(scope) = emitter_ref.byte_slice_scopes.last_mut()
        {
            scope.insert(name.to_owned(), true);
        }
    }

    pub(crate) fn byte_slice_binding_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        emitter_ref
            .byte_slice_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(false)
    }

    pub(crate) fn bind_name_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) -> String {
        let reserved = emitter_ref
            .kw_scopes
            .iter()
            .flat_map(|scope| scope.values().cloned())
            .collect::<std::collections::BTreeSet<_>>();
        let mut suffix = 1;
        if !is_luau_keyword(name) {
            if !reserved.contains(name)
                && !emitter_ref.allocated_temps.contains(name)
                && !RESERVED_NAMES.contains(&name)
            {
                return name.to_owned();
            }
            let mut candidate = format!("{name}_{suffix}");
            while emitter_ref
                .scopes
                .iter()
                .any(|scope| scope.contains_key(&candidate))
                || reserved.contains(&candidate)
            {
                suffix += 1;
                candidate = format!("{name}_{suffix}");
            }
            emitter_ref
                .kw_scopes
                .last_mut()
                .expect("a scope always exists")
                .insert(name.to_owned(), candidate.clone());
            return candidate;
        }
        if let Some(existing) = emitter_ref
            .kw_scopes
            .last()
            .and_then(|scope| scope.get(name))
            .cloned()
        {
            return existing;
        }
        let mut candidate = format!("__kw_{name}");
        while emitter_ref
            .scopes
            .iter()
            .any(|scope| scope.contains_key(&candidate))
            || reserved.contains(&candidate)
        {
            candidate = format!("__kw_{name}_{suffix}");
            suffix += 1;
        }
        emitter_ref
            .kw_scopes
            .last_mut()
            .expect("a scope always exists")
            .insert(name.to_owned(), candidate.clone());
        candidate
    }

    pub(crate) fn local_name_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> String {
        if let Some(existing) = emitter_ref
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

    pub(crate) fn push_scope_rt<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        emitter_ref.scopes.push(HashMap::new());
        emitter_ref.byte_slice_scopes.push(HashMap::new());
        emitter_ref.callback_ids.push(HashMap::new());
        emitter_ref.action_ids.push(HashMap::new());
        emitter_ref.literal_json_props.push(HashMap::new());
        emitter_ref.kw_scopes.push(HashMap::new());
        emitter_ref.constant_scopes.push(HashMap::new());
        emitter_ref.char_scopes.push(HashMap::new());
        emitter_ref.present_scopes.push(HashMap::new());
        emitter_ref.present_aliases.push(HashMap::new());
        emitter_ref.deref_places.push(HashMap::new());
    }

    pub(crate) fn pop_scope_rt<'emitter>(emitter_ref: &mut Emitter<'emitter>) {
        emitter_ref.scopes.pop();
        emitter_ref.byte_slice_scopes.pop();
        emitter_ref.callback_ids.pop();
        emitter_ref.action_ids.pop();
        if let Some(popped) = emitter_ref.literal_json_props.pop() {
            emitter_ref.live_literal_json_props = emitter_ref
                .live_literal_json_props
                .saturating_sub(popped.values().filter(|live| **live).count());
        }
        emitter_ref.kw_scopes.pop();
        emitter_ref.constant_scopes.pop();
        emitter_ref.char_scopes.pop();
        emitter_ref.deref_places.pop();
        emitter_ref.present_scopes.pop();
        emitter_ref.present_aliases.pop();
    }

    pub(crate) fn present_lookup_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        place: &str,
    ) -> bool {
        for scope in emitter_ref.present_scopes.iter().rev() {
            if let Some(value) = scope.get(place) {
                return *value;
            }
            if scope.contains_key(PRESENT_BARRIER) {
                break;
            }
        }
        false
    }

    pub(crate) fn push_present_frame_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        emitter_ref.present_scopes.push(HashMap::new());
        emitter_ref.present_aliases.push(HashMap::new());
    }

    pub(crate) fn pop_present_frame_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        emitter_ref.present_scopes.pop();
        emitter_ref.present_aliases.pop();
    }

    pub(crate) fn push_present_barrier_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) {
        let mut scope = HashMap::new();
        scope.insert(PRESENT_BARRIER.to_owned(), false);
        emitter_ref.present_scopes.push(scope);
        emitter_ref.present_aliases.push(HashMap::new());
    }

    pub(crate) fn mark_present_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        emitter_ref.present_marked = true;
        if let Some(scope) = emitter_ref.present_scopes.last_mut() {
            scope.insert(place.to_owned(), true);
        }
    }

    pub(crate) fn mark_present_expr_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) {
        if let Some(place) = place_key(expr) {
            Runtime::mark_present(emitter_ref, &place);
        }
    }

    pub(crate) fn seeded_aliases_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
    ) -> HashMap<String, String> {
        let mut out = HashMap::new();
        for scope in &emitter_ref.deref_places {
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
        for scope in &emitter_ref.present_aliases {
            for (name, target) in scope {
                out.insert(name.clone(), target.clone());
            }
        }
        out
    }

    pub(crate) fn record_condition_root_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        root: &str,
    ) {
        if emitter_ref.condition_depth == 0 {
            return;
        }
        emitter_ref.condition_mutated_roots.insert(root.to_owned());
        if let Some(resolved) = Runtime::alias_resolved(emitter_ref, root)
            && let Some(backing) = resolved.split('.').next()
        {
            emitter_ref
                .condition_mutated_roots
                .insert(backing.to_owned());
        }
        for scope in &emitter_ref.deref_places {
            for (name, place) in scope.iter().filter_map(|(name, place)| {
                place.as_ref().map(|place| (name, place))
            }) {
                if place.text == root
                    || place.text.starts_with(&format!("{root}."))
                {
                    emitter_ref.condition_mutated_roots.insert(name.clone());
                }
            }
        }
        for scope in &emitter_ref.present_aliases {
            for (name, target) in scope {
                if target == root || target.starts_with(&format!("{root}.")) {
                    emitter_ref.condition_mutated_roots.insert(name.clone());
                }
            }
        }
    }

    pub(crate) fn clear_present_root_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        root: &str,
    ) {
        Runtime::record_condition_root_rt(emitter_ref, root);
        if !emitter_ref.present_marked {
            return;
        }
        let mut roots: Vec<String> = vec![root.to_owned()];
        for scope in &emitter_ref.deref_places {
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
        for scope in &emitter_ref.present_aliases {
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
            for scope in emitter_ref.present_scopes.iter_mut() {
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

    pub(crate) fn alias_resolved_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        place: &str,
    ) -> Option<String> {
        let root = place.split('.').next()?;
        for scope in emitter_ref.present_aliases.iter().rev() {
            if let Some(backing) = scope.get(root) {
                return Some(format!("{}{}", backing, &place[root.len()..]));
            }
        }
        let alias = Runtime::place_alias(emitter_ref, root)?;
        Some(format!("{}{}", alias.text, &place[root.len()..]))
    }

    pub(crate) fn clear_present_place_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        if let Some(root) = place.split('.').next() {
            let root = root.to_owned();
            Runtime::record_condition_root_rt(emitter_ref, &root);
        }
        if !emitter_ref.present_marked {
            return;
        }
        let mut effective: Vec<String> = vec![place.to_owned()];
        if let Some(resolved) = Runtime::alias_resolved(emitter_ref, place) {
            effective.push(resolved);
        }
        let resolved_keys: Vec<(String, Option<String>)> = {
            let mut keys: Vec<String> = Vec::new();
            for scope in &emitter_ref.present_scopes {
                for key in scope.keys() {
                    if !keys.contains(key) {
                        keys.push(key.clone());
                    }
                }
            }
            keys.into_iter()
                .map(|key| {
                    let resolved = Runtime::alias_resolved(emitter_ref, &key);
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
        for scope in emitter_ref.present_scopes.iter_mut() {
            for key in &matched {
                if scope.contains_key(key) {
                    scope.insert(key.clone(), false);
                }
            }
        }
    }

    pub(crate) fn clear_present_target_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        target: &Expr,
    ) {
        if let Some(place) = target_place(target) {
            Runtime::clear_present_place(emitter_ref, &place);
        } else if let Some(root) = place_root(target) {
            Runtime::clear_present_root_rt(emitter_ref, &root);
        }
    }

    pub(crate) fn mark_present_cond_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        place: &str,
    ) {
        let root = place.split('.').next().unwrap_or(place);
        if !emitter_ref.condition_mutated_roots.contains(root) {
            Runtime::mark_present(emitter_ref, place);
        }
    }

    pub(crate) fn proven_present_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        expr: &Expr,
    ) -> bool {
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
            _ if !emitter_ref.present_marked => false,
            Expr::MethodCall(call)
                if matches!(
                    call.method.to_string().as_str(),
                    "clone" | "to_owned" | "as_ref" | "as_deref" | "copied"
                ) =>
            {
                Runtime::proven_present(emitter_ref, &call.receiver)
            }
            Expr::Macro(mac) if macro_name(mac) == "json" => {
                let Ok(node) = syn::parse2::<JsonNode>(mac.mac.tokens.clone())
                else {
                    return false;
                };
                match node {
                    JsonNode::Expr(inner) => {
                        Runtime::proven_present(emitter_ref, &inner)
                    }
                    _ => false,
                }
            }
            other => place_key(other).is_some_and(|place| {
                Runtime::present_lookup_rt(emitter_ref, &place)
            }),
        }
    }

    pub(crate) fn note_call_effects_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        expr: &Expr,
    ) {
        if !emitter_ref.present_marked && emitter_ref.condition_depth == 0 {
            return;
        }
        match strip_reference(expr) {
            Expr::Call(call) => {
                for arg in &call.args {
                    Runtime::note_mut_arg_rt(emitter_ref, arg);
                }
            }
            Expr::MethodCall(call) => {
                for arg in &call.args {
                    Runtime::note_mut_arg_rt(emitter_ref, arg);
                }
                let method = call.method.to_string();
                if !NON_MUTATING_METHODS.contains(&method.as_str())
                    && !matches!(
                        method.as_str(),
                        "is_some" | "is_none" | "is_ok" | "is_err"
                    )
                    && let Some(place) = place_key(&call.receiver)
                {
                    Runtime::clear_present_place(emitter_ref, &place);
                }
            }
            _ => {}
        }
    }

    pub(crate) fn note_mut_arg_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        arg: &Expr,
    ) {
        match arg {
            Expr::Reference(reference) if reference.mutability.is_some() => {
                if let Some(place) = place_key(&reference.expr) {
                    Runtime::clear_present_place(emitter_ref, &place);
                }
            }
            Expr::Reference(_) => {}
            Expr::Paren(paren) => {
                Runtime::note_mut_arg_rt(emitter_ref, &paren.expr)
            }
            Expr::Group(group) => {
                Runtime::note_mut_arg_rt(emitter_ref, &group.expr)
            }
            _ => {
                if let Some(place) = place_key(arg)
                    && Runtime::alias_resolved(emitter_ref, &place).is_some()
                {
                    Runtime::clear_present_place(emitter_ref, &place);
                }
            }
        }
    }

    pub(crate) fn unmark_chars_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        if let Some(scope) = emitter_ref.char_scopes.last_mut() {
            scope.insert(name.to_owned(), false);
        }
    }

    pub(crate) fn mark_chars_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
        name: &str,
    ) {
        if let Some(scope) = emitter_ref.char_scopes.last_mut() {
            scope.insert(name.to_owned(), true);
        }
    }

    pub(crate) fn is_chars_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        emitter_ref
            .char_scopes
            .iter()
            .rev()
            .find_map(|scope| scope.get(name).copied())
            .unwrap_or(false)
    }

    pub(crate) fn temp_rt<'emitter>(
        emitter_ref: &mut Emitter<'emitter>,
    ) -> String {
        loop {
            emitter_ref.temp = emitter_ref.temp.saturating_add(1);
            let candidate = format!("__t{}", emitter_ref.temp);
            if !Runtime::declared(emitter_ref, &candidate) {
                emitter_ref.allocated_temps.insert(candidate.clone());
                return candidate;
            }
        }
    }

    /// Whether a source binding already owns this name in an open scope.
    pub(crate) fn declared_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
        name: &str,
    ) -> bool {
        emitter_ref
            .scopes
            .iter()
            .any(|scope| scope.contains_key(name))
            || emitter_ref.allocated_temps.contains(name)
            || emitter_ref
                .kw_scopes
                .iter()
                .any(|scope| scope.values().any(|value| value == name))
    }

    /// Number of helper arguments materialized so far, so a loop condition can
    /// tell that staging would hoist an evaluation out of the loop.
    pub(crate) fn staged_rt<'emitter>(
        emitter_ref: &Emitter<'emitter>,
    ) -> usize {
        emitter_ref.staged_args
    }
}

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

pub(crate) fn pattern_last_name(pat: &Pat) -> Option<String> {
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

pub(crate) fn matches_place(mac: &ExprMacro, wanted: &str) -> Option<String> {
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

/// Whether a declared type proves a byte slice: `&[u8]`, `[u8; N]`, or a
/// `Box`/`Rc`/`Arc`/`Cow`/`Vec` wrapping one of those.
pub(super) fn declared_byte_slice_type(ty: &Type) -> bool {
    pub(crate) fn is_u8(ty: &Type) -> bool {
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
    pub(crate) ctx: String,
    pub(crate) out: String,
    pub(crate) indent: usize,
    pub(crate) scopes: Vec<HashMap<String, Ty>>,
    pub(crate) callback_ids: Vec<HashMap<String, String>>,
    pub(crate) action_ids: Vec<HashMap<String, String>>,
    pub(crate) literal_json_props: Vec<HashMap<String, bool>>,
    pub(crate) live_literal_json_props: usize,
    pub(crate) pending_action_id: Option<String>,
    pub(crate) events: BTreeSet<String>,
    pub(crate) negative_events: BTreeSet<String>,
    pub(crate) uses_event: bool,
    pub(crate) bound_event: Option<String>,
    pub(crate) payload_params: &'static [PayloadParam],
    pub(crate) params: Vec<&'static str>,
    pub(crate) strings: Vec<String>,
    pub(crate) settings: Vec<String>,
    pub(crate) constants: Constants,
    pub(crate) constant_scopes: Vec<Constants>,
    pub(crate) program: &'a Program,
    pub(crate) module: String,
    pub(crate) home: String,
    pub(crate) inline_stack: Vec<String>,
    pub(crate) inline_budget: usize,
    pub(crate) local_helpers: BTreeMap<String, String>,
    pub(crate) helper_null: BTreeSet<String>,
    pub(crate) deref_places: Vec<HashMap<String, Option<DerefPlace>>>,
    pub(crate) let_scope_saves: LetScopeSaves,
    pub(crate) local_defs: String,
    pub(crate) helper_result: bool,
    pub(crate) helper_pair: bool,
    pub(crate) statics: BTreeMap<String, StaticDef>,
    pub(crate) local_statics: LocalStatics,
    pub(crate) classes: HashMap<String, String>,
    /// Per-binding classes collected while lowering call arguments, aligned
    /// with the bindings of the next inlined call. Drained by `inline`.
    pub(crate) binding_classes: Vec<Option<String>>,
    pub(crate) self_class: Option<String>,
    pub(crate) pending_class: Option<String>,
    pub(crate) pending_null_fields: Option<BTreeSet<String>>,
    pub(crate) null_fields: HashMap<String, BTreeSet<String>>,
    pub(crate) tuple_types: HashMap<String, Vec<TupleShape>>,
    pub(crate) tuple_expr_shapes: HashMap<String, Vec<TupleShape>>,
    pub(crate) tuple_expr_text: HashMap<String, String>,
    pub(crate) last_tuple_shape: Option<Vec<TupleShape>>,
    pub(crate) unknown_value_tuple: bool,
    pub(crate) null_texts: std::collections::BTreeSet<String>,
    pub(crate) last_value_ty: Option<Ty>,
    pub(crate) newtype_types: HashMap<String, Ty>,
    pub(crate) value_helper: bool,
    pub(crate) in_statement: bool,
    pub(crate) value_needed: bool,
    pub(crate) containers: HashMap<String, StaticKind>,
    pub(crate) tail_target: Option<String>,
    pub(crate) tail_return_exits: bool,
    pub(crate) uses_state: bool,
    pub(crate) uses_payload: bool,
    pub(crate) payload_escapes: bool,
    pub(crate) uses_entry: bool,
    pub(crate) uses_irem: bool,
    pub(crate) uses_unwrap: bool,
    pub(crate) uses_host_call: bool,
    pub(crate) uses_query: bool,
    pub(crate) uses_timers: bool,
    pub(crate) uses_join: bool,
    pub(crate) uses_bool_or: bool,
    pub(crate) uses_replace: bool,
    pub(crate) uses_source: bool,
    pub(crate) uses_deep_clone: bool,
    pub(crate) uses_array_shape: bool,
    pub(crate) uses_count_keys: bool,
    pub(crate) emitted: bool,
    pub(crate) temp: usize,
    pub(crate) kw_scopes: Vec<HashMap<String, String>>,
    pub(crate) char_scopes: Vec<HashMap<String, bool>>,
    pub(crate) present_scopes: Vec<HashMap<String, bool>>,
    pub(crate) byte_slice_scopes: Vec<HashMap<String, bool>>,
    pub(crate) present_aliases: Vec<HashMap<String, String>>,
    pub(crate) present_marked: bool,
    pub(crate) condition_depth: usize,
    pub(crate) condition_mutated_roots: BTreeSet<String>,
    pub(crate) native_mode: NativeMode,
    pub(crate) known_native: &'a BTreeMap<String, NativeFn>,
    pub(crate) native_found: BTreeMap<String, NativeFn>,
    pub(crate) native_calls: usize,
    pub(crate) uses_native: bool,
    pub(crate) uses_native_context: bool,
    pub(crate) deferred: usize,
    pub(crate) staged_args: usize,
    pub(crate) allocated_temps: BTreeSet<String>,
    pub(crate) inline_mut_params: Vec<BTreeSet<String>>,
    pub(crate) block_action_ids: HashMap<(String, usize, usize), String>,
    pub(crate) block_callback_ids: HashMap<(String, usize, usize), String>,
    pub(crate) iter_guards: Vec<String>,
    pub(crate) strict: Option<StrictOptions<'a>>,
    pub(crate) values: HashMap<String, String>,
    pub(crate) actions: BTreeSet<String>,
    pub(crate) notify_actions: BTreeSet<String>,
    pub(crate) uses_config_table: bool,
    pub(crate) uses_translations_table: bool,
    pub(crate) uses_unpack: bool,
    pub(crate) uses_utf8_check: bool,
    pub(crate) uses_pcall: bool,
    pub(crate) uses_pure: BTreeSet<crate::pure::Helper>,
    pub(crate) uses_action_dispatch: bool,
    pub(crate) uses_callback_dispatch: bool,
    pub(crate) uses_run_handle: bool,
    pub(crate) uses_http_handle: bool,
    pub(crate) uses_stream_handle: bool,
    pub(crate) uses_watch_handle: bool,
    pub(crate) has_action: bool,
    pub(crate) has_host_callback: bool,
}

pub(crate) const MAX_INLINE_CALLS: usize = 300;

pub(crate) const PRESENT_BARRIER: &str = "\u{0}present-barrier";

pub(crate) const NON_MUTATING_METHODS: &[&str] = &[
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

#[derive(Clone)]
pub(crate) struct Helper {
    pub(crate) module: String,
    pub(crate) function: ItemFn,
    pub(crate) name: String,
    pub(crate) class: Option<String>,
}

/// Parses `#[native]` and `#[native(cache_ms = 30_000)]`.
pub(crate) fn forced_native(function: &ItemFn) -> Result<Option<u64>, Error> {
    for attr in &function.attrs {
        if !attr.path().is_ident("native") {
            continue;
        }
        return match &attr.meta {
            syn::Meta::Path(_) => Ok(Some(0)),
            syn::Meta::List(list) => {
                let mut cache_ms = 0u64;
                list.parse_nested_meta(|meta| {
                    if meta.path.is_ident("cache_ms") {
                        let value: syn::LitInt = meta.value()?.parse()?;
                        cache_ms = value.base10_parse::<u64>()?;
                        return Ok(());
                    }
                    Err(meta.error("unknown `#[native]` option"))
                })
                .map_err(|error| Error::at(error.span(), error.to_string()))?;
                Ok(Some(cache_ms))
            }
            syn::Meta::NameValue(_) => Err(Error::at(
                attr.span(),
                "`#[native]` takes `cache_ms` in parentheses",
            )),
        };
    }
    Ok(None)
}

pub(crate) fn reset_iter_done() {
    ITER_DONE.with(|slot| slot.borrow_mut().clear());
}

pub(crate) fn push_param_width_scope() {
    PARAM_WIDTHS.with(|slot| slot.borrow_mut().push(Vec::new()));
}

pub(crate) fn pop_param_width_scope() {
    PARAM_WIDTHS.with(|slot| {
        slot.borrow_mut().pop();
    });
}

pub(crate) fn add_param_width(name: &str, width: Width) {
    PARAM_WIDTHS.with(|slot| {
        if let Some(scope) = slot.borrow_mut().last_mut() {
            scope.push((name.to_owned(), width));
        }
    });
}

pub(crate) fn param_width(name: &str) -> Option<Width> {
    PARAM_WIDTHS.with(|slot| {
        slot.borrow().iter().rev().find_map(|scope| {
            scope
                .iter()
                .rev()
                .find(|(candidate, _)| candidate == name)
                .map(|(_, width)| *width)
        })
    })
}

pub(crate) fn shape_from_type(ty: &syn::Type) -> Option<(usize, bool)> {
    match type_text(ty).as_str() {
        "i8" => Some((8, true)),
        "u8" => Some((8, false)),
        "i16" => Some((16, true)),
        "u16" => Some((16, false)),
        "i32" => Some((32, true)),
        "u32" => Some((32, false)),
        "i64" | "isize" => Some((64, true)),
        "u64" | "usize" => Some((64, false)),
        _ => None,
    }
}
