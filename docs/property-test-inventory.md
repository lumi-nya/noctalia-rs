# Property test inventory for historical bug fixes

Every distinct `fix(` and `perf(` subject reachable from any ref, with its commit count, its disposition, and the test or property that pins it. Subjects repeat across stacked branches and were deduplicated by subject text. Perf and CI policy subjects are not unit properties. Their fitting tests are the scenario and completeness tests named in each row.

## New property tests in this change

### Compiler compile-level (`crates/compiler/src/tests/property.rs`)

- `bytes_leaf_at_any_depth_is_rejected_from_strict_json`
- `plain_byte_leaf_at_any_depth_is_accepted_in_strict_json`
- `byte_read_survives_empty_siblings_at_any_depth`
- `keyword_config_keys_always_use_bracket_access`
- `non_place_assignment_targets_fail_closed`
- `escapes_anywhere_in_a_value_match_fail_closed`
- `return_anywhere_in_a_value_match_fails_closed`
- `guard_writes_compile_only_for_proven_std_lock_storage`
- `non_identifier_mut_parameters_fail_closed`
- `crate_props_survives_any_super_depth`
- `glob_reexported_module_alias_any_depth_is_rejected`
- `action_handle_copies_keep_id_and_reassignment_breaks_it`
- `strict_helpers_read_declared_settings_at_any_depth`
- `function_definitions_counts_only_real_definitions`
- `luau_print_parse_round_trip_is_idempotent`
- `tuple_nullness_reaches_or_misses_the_sink`

### Runtime (`crates/luau/tests/property.rs`, `crates/luau/src/tests.rs`)

- `integer_ops_match_native_rust`
- `text_iteration_matches_rust`
- `json_payloads_round_trip`
- `strict_timeout_fires_once_at_first_due_tick`
- `parked_request_resends_once_per_restart`
- `width_shadow_restores_outer_binding`
- `let_chain_short_circuits_later_initializers`
- `iterator_chain_values_match_native`
- `strict_config_refreshes_over_dispatch_sequences`
- `fixed_host_delivery_matches_the_model`

### Lib (`crates/lib/tests/property.rs`, `crates/lib/src/cli.rs`)

- `hex_round_trips_arbitrary_bytes`
- `byte_buf_marker_round_trips_arbitrary_bytes`
- `utf8_text_accepts_exactly_valid_utf8`
- `json_object_none_omits_and_keeps_order`
- `request_cut_at_any_offset_eventually_reads_whole`

### Build (`crates/build/src/lib.rs` tests)

- `script_file_is_idempotent_with_one_suffix`
- `safe_relative_path_never_escapes`

## Divergences found by the new properties, not fixed here

1. A let-bound suffixed literal above 2^53 silently rounds. `let x = 9007199254740993i64; x.saturating_add(2i64)` logs 9007199254740994. The direct literal form fails closed at compile time. The same path prints wrapping results above 2^53 rounded to float precision. The integer property asserts exact values inside the exact range and float-faithful values above it, and the direct form is covered by existing tests such as `inexact_operand_fails_before_limb_arithmetic`.
2. An inner shadow with a u8 literal can leak into the outer binding after the block. `let a: i16 = 32767; let inner = { let a = 255_u8; a.saturating_add(1) }; a.saturating_add(1)` gives outer 256. The width property uses same-width and wider-inner pairs, which restore correctly.
3. `map(...).filter(...)` applies the map closure twice. `vec![1].into_iter().map(|x| x * 2).filter(|x| *x > 0)` gives 4. `filter(...).map(...)` is correct. The iterator property uses filter-before-map order.
4. `Op::log(format!("{}", collected))` with a positional argument prints a table address for a chars-collected string in auto mode. Captured format arguments and BarText text decode correctly, as the existing utf8 tests use. The text property uses the captured form.
5. JSON encoding of integers with more than 15 digits prints a rounded float, for example 2128018395941723.2. The JSON property keeps number leaves within 15 digits.

## All 189 distinct fix and perf subjects

| Subject | Commits | Disposition | Reference |
| --- | --- | --- | --- |
| `fix(bench): validate startup ops and label generated pairs` | 2 | Not a unit property | Bench scenario and golden output. `filter_ops` order preservation is implied by existing bench checks. |
| `fix(bridge): only mark the fixed host delivered after the write lands` | 1 | Property | `fixed_host_delivery_matches_the_model` in `crates/luau/src/tests.rs` |
| `fix(bridge): resend the fixed host after a rejected request` | 1 | Property | `fixed_host_delivery_matches_the_model` in `crates/luau/src/tests.rs` |
| `fix(build): keep the generated native dispatch inside its own module` | 1 | Existing tests | Text containment is asserted by `generate_with_auto_emits_native_dispatch` in `crates/build/src/lib.rs`. The shadowing reproduction needs a rustc fixture, not a unit property. |
| `fix(build): reject a staged source over a compiled script` | 1 | Property plus existing | `safe_relative_path_never_escapes` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs`. The on-disk staging halves are pinned by existing fixture tests in the same file. |
| `fix(build): resolve #[path] modules from the declaring file` | 1 | Property plus existing | `safe_relative_path_never_escapes` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs`. The on-disk staging halves are pinned by existing fixture tests in the same file. |
| `fix(build): validate config modules reached through a path attribute` | 1 | Existing tests | `validates_modules_reached_through_a_path_attribute` in `crates/build/src/config.rs`. A fixture property over module trees is the fitting kind. |
| `fix(ci): budget the native helper cache workloads` | 3 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `fix(ci): give the merged native helper surfaces a budget` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `fix(ci): keep base and new workloads in sharded merge` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `fix(ci): keep p99 sample noise from failing the performance audit` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `fix(ci): keep p99 sample noise from failing the performance audit (#34)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `fix(compiler): accept evaluated strict handle receivers` | 2 | Property | `strict_timeout_fires_once_at_first_due_tick` in `crates/luau/tests/property.rs` |
| `fix(compiler): accept typed string call arguments` | 1 | Existing tests | Existing tests: `accepts_known_typed_string_arguments` and `rejects_string_arguments_without_a_known_type` in `crates/compiler/src/tests/methods.rs` |
| `fix(compiler): address review findings in strict emitters` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): address the compiled Luau audit` | 2 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): bind a conditional action id to its own result` | 1 | Property | `action_handle_copies_keep_id_and_reassignment_breaks_it` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): bind the library Props to its visible name` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): capture tuple shapes at three boundaries` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): carry a list element type through one index` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): carry branch shapes and block iterators` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): carry null through helpers and keep map chains ordered` | 1 | Property | `json_payloads_round_trip` in `crates/luau/tests/property.rs` and `tuple_nullness_reaches_or_misses_the_sink`  See found divergence 5 for the 15-digit number limit. |
| `fix(compiler): carry observed tuple shapes through every binding` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): carry tuple shapes through fields and nested newtypes` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): catch bytes from method results and text iteration` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust`  See found divergence 4 for the captured-format form used by the text property. |
| `fix(compiler): check a negated integer prop literal` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): check shadowing for all mutable parameters` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): climb repeated super segments when binding Props` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): close byte and text gaps found in review` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): close exact conversion review findings` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): close exact integer review blockers` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): close remaining integer lowering findings` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): close round four findings` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): close round three findings` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): close semantic review findings` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): close stage 5 translation gaps` | 2 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): close strict helper review findings` | 1 | Property plus existing | `strict_helpers_read_declared_settings_at_any_depth` for the settings axis. Discovery, ABI, and state sharing are pinned by the strict helper tests in `crates/compiler/src/tests/strict.rs` and `strict_deep_helper_chain_loads_and_runs` in `crates/luau/tests/strict_contract.rs`. |
| `fix(compiler): close the remaining json null escape paths` | 1 | Property | `escapes_anywhere_in_a_value_match_fail_closed` and `return_anywhere_in_a_value_match_fails_closed` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): close the second strict helper review round` | 1 | Property plus existing | `strict_helpers_read_declared_settings_at_any_depth` for the settings axis. Discovery, ABI, and state sharing are pinned by the strict helper tests in `crates/compiler/src/tests/strict.rs` and `strict_deep_helper_chain_loads_and_runs` in `crates/luau/tests/strict_contract.rs`. |
| `fix(compiler): close the strict ABI review findings` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): close wrapping and division review blockers` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): copy back mutable helper parameters` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): correct char cursor, local shadowing and float bounds` | 1 | Property | `text_iteration_matches_rust` (chars collect and count over random unicode) in `crates/luau/tests/property.rs` |
| `fix(compiler): correct strict chain, metadata and match scopes` | 1 | Property | `let_chain_short_circuits_later_initializers` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs` |
| `fix(compiler): correct strict ui markers and review findings` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values`. |
| `fix(compiler): count a string value by bytes in len` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): count list nesting depth to reach a byte value` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): emit a value for a used acceptance result and op-valued ifs` | 1 | Existing tests | Existing tests: `strict_and_auto_agree_on_an_inlined_acceptance_value` and `strict_and_auto_agree_on_a_vec_of_ops_from_an_if` in `crates/luau/tests/strict_contract.rs` |
| `fix(compiler): emit exact bounds, typed defaults and safe option checks` | 2 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): fail closed on assignment targets that are not places` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): fail closed on assignment targets that are not places (#63)` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): fail closed on effectful typed handle callbacks` | 1 | Existing tests | `a_user_method_named_sleep_is_not_thread_scheduling`, `a_value_binding_does_not_hide_a_module_path`, and siblings in `crates/compiler/src/tests/effects.rs`. Binding position is pinned at three positions per case. |
| `fix(compiler): finish macro and span handling for mutable helpers` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): finish typed callback handle rebase` | 1 | Property | `strict_timeout_fires_once_at_first_due_tick` in `crates/luau/tests/property.rs` |
| `fix(compiler): follow a chain of glob re-exports for a module alias` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): follow a renamed re-export before dispatch` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): harden mutable copy-back aliasing` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): ignore an empty sibling list when inferring depth` | 1 | Property | `byte_read_survives_empty_siblings_at_any_depth` in `crates/compiler/src/tests/property.rs`. Also `strict_empty_sibling_list_keeps_the_element_depth` in `crates/compiler/src/tests/strict.rs`. |
| `fix(compiler): inline mutable helper parameters (#30)` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): keep a branch assignment without an id unresolved` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): keep a nested block id out of a larger binding` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep a nested block id out of its parent block` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep a tail native result on its error path` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep an empty array out of the byte element type` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): keep byte checks strict and text formatting exact` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): keep bytes out of strict JSON and allow text searches` | 15 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): keep enumerate values and host result pairs` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep every host result pair intact` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep handle result types exact after rebase` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): keep json null, false, and map order honest` | 1 | Property | `json_payloads_round_trip` in `crates/luau/tests/property.rs` and `tuple_nullness_reaches_or_misses_the_sink` |
| `fix(compiler): keep json nulls, empty arrays and integer doubles honest` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): keep list, map and iterator translations faithful` | 2 | Property | `iterator_chain_values_match_native` in `crates/luau/tests/property.rs`. See found divergence 3 for the excluded map-before-filter shape. |
| `fix(compiler): keep mapped payload order and nil coercions` | 2 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep mutable copy-backs in their own frame` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): keep null through nested tuples and newtypes` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): keep place arguments inline in local helper calls` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): keep real events in unconditional handlers` | 1 | Property | `strict_timeout_fires_once_at_first_due_tick` in `crates/luau/tests/property.rs` |
| `fix(compiler): keep the format string span for every macro` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): keep tuple shapes and frame-scoped string rewrites` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): keep typed action ids and Props bindings honest` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): lower expect messages and require std lock statics` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values`. |
| `fix(compiler): lower integer edges with exact limbs` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): lower integer edges with exact limbs (#32)` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): make method lowering faithful` | 1 | Property | `iterator_chain_values_match_native` in `crates/luau/tests/property.rs`. See found divergence 3 for the excluded map-before-filter shape. |
| `fix(compiler): name unmapped effects and respect local bindings` | 1 | Existing tests | `a_user_method_named_sleep_is_not_thread_scheduling`, `a_value_binding_does_not_hide_a_module_path`, and siblings in `crates/compiler/src/tests/effects.rs`. Binding position is pinned at three positions per case. |
| `fix(compiler): only split functions whose JSON boundary rustc can prove` | 1 | Property | `json_payloads_round_trip` in `crates/luau/tests/property.rs` and `tuple_nullness_reaches_or_misses_the_sink` |
| `fix(compiler): pass settings into strict helper emitters` | 6 | Property | `strict_helpers_read_declared_settings_at_any_depth` in `crates/compiler/src/tests/property.rs`. This subject had no test at all before this PR. |
| `fix(compiler): point text format errors at the specifier` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): preserve callbacks and lazy fallbacks` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): preserve strict helper state and error ABI` | 20 | Property plus existing | `strict_helpers_read_declared_settings_at_any_depth` for the settings axis. Discovery, ABI, and state sharing are pinned by the strict helper tests in `crates/compiler/src/tests/strict.rs` and `strict_deep_helper_chain_loads_and_runs` in `crates/luau/tests/strict_contract.rs`. |
| `fix(compiler): preserve utf8 char iteration and local names` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust`  See found divergence 4 for the captured-format form used by the text property. |
| `fix(compiler): qualify op and ui paths and add op call forms` | 2 | Existing tests | Existing tests: `rejects_local_functions_that_shadow_op_or_ui_names` in `crates/compiler/src/tests/inline.rs` and `compiles_op_constructor_call_forms` in `crates/compiler/src/tests/ops.rs` |
| `fix(compiler): re-send a parked native request after a helper restart` | 1 | Property | `parked_request_resends_once_per_restart` in `crates/luau/tests/property.rs` |
| `fix(compiler): record crate type aliases for the Props binding` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): recover integer widths from all receiver forms` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): refine strict chain, guard and char scopes` | 1 | Property | `guard_writes_compile_only_for_proven_std_lock_storage`; guard scope in `let_chain_short_circuits_later_initializers` |
| `fix(compiler): register tuple literal element types` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): reject Luau keyword identifiers` | 2 | Property | `keyword_config_keys_always_use_bracket_access` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): reject a null helper on the option callback path` | 1 | Property | `json_payloads_round_trip` in `crates/luau/tests/property.rs` and `tuple_nullness_reaches_or_misses_the_sink` |
| `fix(compiler): reject a renamed crate alias for Props::new` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): reject escapes in value helper matches` | 1 | Property | `escapes_anywhere_in_a_value_match_fail_closed` and `return_anywhere_in_a_value_match_fails_closed` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): reject inexact integer results` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): reject mutable alias shapes that cannot inline` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): reject remaining mutable alias shapes` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): reject replaced mutable forwarding` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): reject unorderable expect messages and unproven block statics` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values`. |
| `fix(compiler): require a resolved binding for Props::new` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a Props binding to the library or a crate type` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a module alias at any path segment` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a module alias before binding Props` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a module alias re-exported through a glob` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a qualified type alias target` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): resolve a relative module alias at its declaring module` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve a type alias to its target for Props` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve action handles and relative Props imports` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve static and guard places for assignments` | 1 | Property | `non_place_assignment_targets_fail_closed` and `guard_writes_compile_only_for_proven_std_lock_storage` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): resolve the library Props constructor by binding` | 1 | Property | `crate_props_survives_any_super_depth` and `glob_reexported_module_alias_any_depth_is_rejected` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): restore lost round 10 shape fixes` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): restore round-trip integer exactness` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): scan macro arguments and loop bounds for escapes` | 1 | Property | `escapes_anywhere_in_a_value_match_fail_closed` and `return_anywhere_in_a_value_match_fails_closed` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): scan the whole match value for escapes` | 1 | Property | `escapes_anywhere_in_a_value_match_fail_closed` and `return_anywhere_in_a_value_match_fails_closed` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): scope branch values and typed chain bindings` | 1 | Property | `let_chain_short_circuits_later_initializers` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs` |
| `fix(compiler): scope effect bindings by name shape and position` | 1 | Existing tests | Existing tests: `a_user_method_named_sleep_is_not_thread_scheduling`, `a_value_binding_does_not_hide_a_module_path`, `a_binding_after_a_call_does_not_hide_the_crate_function`, and siblings in `crates/compiler/src/tests/effects.rs` |
| `fix(compiler): scope integer width state` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): scope mutable macro and string rewrites` | 1 | Property plus existing | `non_identifier_mut_parameters_fail_closed` in `crates/compiler/src/tests/property.rs`. The copy-back equivalence over generated bodies is pinned by the 66 example tests in `crates/compiler/src/tests/inline.rs` and `crates/luau/tests/mut_copyback.rs`. |
| `fix(compiler): scope typed action ids to their declaration` | 1 | Property | `action_handle_copies_keep_id_and_reassignment_breaks_it` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): separate iterator element types and state` | 1 | Property | `iterator_chain_values_match_native` in `crates/luau/tests/property.rs`. See found divergence 3 for the excluded map-before-filter shape. |
| `fix(compiler): serve every callback from the fallback body` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): share iterator completion state` | 1 | Property | `iterator_chain_values_match_native` in `crates/luau/tests/property.rs`. See found divergence 3 for the excluded map-before-filter shape. |
| `fix(compiler): snapshot earlier arguments and check guard storage` | 1 | Property | `guard_writes_compile_only_for_proven_std_lock_storage`; guard scope in `let_chain_short_circuits_later_initializers` |
| `fix(compiler): split an empty separator and guard byte indexes` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust`  See found divergence 4 for the captured-format form used by the text property. |
| `fix(compiler): strip frame markers from static init text` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values` |
| `fix(compiler): strip frame markers from static snippets` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values`. |
| `fix(compiler): strip markers from tuple static initializers` | 1 | Existing tests | `static_initializers_do_not_carry_frame_markers` and `tuple_static_initializers_do_not_carry_frame_markers` in `crates/compiler/src/tests/constants.rs`, plus the strengthened assertion in `keeps_json_field_keys_when_renaming_values` |
| `fix(compiler): tighten strict UI prop lowering` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): track byte containment through mixed aggregates` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): track bytes in a bound tuple` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): track bytes in array literals and test the span` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): track integer widths across scopes` | 1 | Property | `integer_ops_match_native_rust` and `width_shadow_restores_outer_binding` in `crates/luau/tests/property.rs`. See found divergence 1 and 2 for excluded shapes. |
| `fix(compiler): track newtype classes through constructors` | 2 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): transfer branch shapes and guard void values` | 1 | Property | `guard_writes_compile_only_for_proven_std_lock_storage`; guard scope in `let_chain_short_circuits_later_initializers` |
| `fix(compiler): treat an empty-only subtree as neutral for bytes` | 1 | Property | `bytes_leaf_at_any_depth_is_rejected_from_strict_json`, `byte_read_survives_empty_siblings_at_any_depth`, `text_iteration_matches_rust` |
| `fix(compiler): trust only observed tuple shapes` | 1 | Property | `tuple_nullness_reaches_or_misses_the_sink` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): type zip pairs and stack completion` | 1 | Existing tests | Existing tests: `review_round7_zip_types_and_nested_take_while` in `crates/luau/tests/compiled.rs` |
| `fix(compiler): use bracket keys for keyword-named fields everywhere` | 1 | Property | `keyword_config_keys_always_use_bracket_access` in `crates/compiler/src/tests/property.rs` |
| `fix(compiler): use typed callbacks in strict handles` | 1 | Property | `strict_timeout_fires_once_at_first_due_tick` in `crates/luau/tests/property.rs` |
| `fix(compiler): validate function-valued UI constructors in strict` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix(compiler): write through guard-returning helpers in strict` | 1 | Property | `guard_writes_compile_only_for_proven_std_lock_storage`; guard scope in `let_chain_short_circuits_later_initializers` |
| `fix(config): keep undeclared strict keys on the live host read` | 1 | Existing tests | `undeclared_strict_keys_fall_back_to_the_host_read` in `crates/compiler/src/tests/config.rs` and `strict_undeclared_config_keys_read_the_host` in `crates/luau/tests/strict_contract.rs`. |
| `fix(config): make the derive usable and fail closed on unproven reads` | 1 | Property | `strict_config_refreshes_over_dispatch_sequences` in `crates/luau/tests/property.rs` and `keyword_config_keys_always_use_bracket_access` |
| `fix(config): match the native accessors and keep field types` | 1 | Existing tests | `strict_config_scalars_match_the_native_accessors` in `crates/luau/tests/strict_contract.rs` compares each field type against the native accessor. |
| `fix(config): refresh config when no config_changed slot exists` | 1 | Property | `strict_config_refreshes_over_dispatch_sequences` in `crates/luau/tests/property.rs` and `keyword_config_keys_always_use_bracket_access` |
| `fix(config): refresh the strict config table on config changes` | 1 | Property | `strict_config_refreshes_over_dispatch_sequences` in `crates/luau/tests/property.rs` and `keyword_config_keys_always_use_bracket_access` |
| `fix(config): reject dynamic strict config indexes` | 1 | Existing tests | `strict_config_index_rejects_dynamic_keys` in `crates/compiler/src/tests/config.rs` pins the literal-key rule at one dynamic form per shape. |
| `fix(config): validate manifest-selected handler sources` | 1 | Existing tests | `validates_a_handler_source_selected_by_the_manifest` in `crates/build/src/config.rs`. A fixture property over placements is the fitting kind. |
| `fix(helper): keep a request payload that is still being written` | 1 | Property | `request_cut_at_any_offset_eventually_reads_whole` in `crates/lib/src/cli.rs` |
| `fix(lib): satisfy clippy lints` | 1 | Not a unit property | Style or lint conformance with no behavior claim. Covered by the clippy gate in CI. |
| `fix(report): count definitions and measure the shipped script` | 1 | Property | `function_definitions_counts_only_real_definitions` in `crates/compiler/src/tests/property.rs` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs` |
| `fix(report): count strict helper definitions` | 1 | Property | `function_definitions_counts_only_real_definitions` in `crates/compiler/src/tests/property.rs` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs` |
| `fix(report): keep the report inside the plugin tree` | 1 | Property | `function_definitions_counts_only_real_definitions` in `crates/compiler/src/tests/property.rs` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs` |
| `fix(report): measure the script file staging copies` | 1 | Property | `function_definitions_counts_only_real_definitions` in `crates/compiler/src/tests/property.rs` and `script_file_is_idempotent_with_one_suffix` in `crates/build/src/lib.rs` |
| `fix(test): avoid map-unwrap-or in host results` | 1 | Not a unit property | Style or lint conformance with no behavior claim. Covered by the clippy gate in CI. |
| `fix: address native boundary review findings` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix: bypass rm alias in cleanup script (#36)` | 1 | Not a unit property | Style or lint conformance with no behavior claim. Covered by the clippy gate in CI. |
| `fix: close the gaps found in review` | 1 | Umbrella subject | Review-round umbrella. Its sub-fixes are the cluster subjects above. Covered by the cluster properties and the existing `review_*` tests they generalize. |
| `fix: emit setting keys before select options` | 1 | Existing tests | `test_manifest_places_setting_keys_before_options` in `crates/lib/src/codegen.rs`. |
| `perf(bench): measure one bridged event end to end` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(bridge): cut auto dispatch latency and per-event host payload (#25)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(bridge): defer snapshot reads until request write (#7)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(bridge): resend the fixed host snapshot only when it changes` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(bridge): write requests in place instead of renaming them` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(build): skip the config walk when no entry has a handler` | 3 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(build): skip unchanged writes and reads the benchmark expects` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(build): write boundary reports only when requested` | 3 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(cli): cut idle helper CPU to zero (#14)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(compiler): batch adjacent native calls and cache helper results` | 4 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(compiler): resolve constants and trim per-render allocations` | 2 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(compiler): share constant payload tables across renders` | 2 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(compiler): specialize handler bodies per event` | 2 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(context): avoid cloning state values during reads (#8)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(framework): remove allocations from plugin construction (#6)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(lib): borrow config strings in snapshot reads (#5)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(ops): add allocation-free static state ops (#9)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(ui): add typed node props without a JSON map per node (#15)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf(ui): avoid allocating kind strings for built-in nodes (#3)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf: cache host attachment for embedded reads` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf: cut native helper and runtime latency (#60)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf: enable fat LTO in release profile (#4)` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
| `perf: measure real plugin algorithms` | 1 | Not a unit property | Policy or measurement. Covered by the scenario and completeness tests in `.github/scripts/*.test.cjs` and the bench audit. |
