# Implicit invariant audit

This ledger records every implicit invariant found in the audit at base
`5d9b6c9`. Six shard audits covered the frontend and IR, the emitter, the
native lib runtime, the build crate and macros, and the Luau runtime. Each
candidate invariant got one of three verdicts. Proven means the code carries
a proof by construction and the text cites it. Fixed means a runnable
counterexample produced a wrong value, a wrong build, or a silent drop on
the base commit, the code now rejects or correctly handles that input, and
a regression test fails on the base commit and passes now. Stands means the
counterexample is real and the behavior is unchanged, with the reason
recorded. Unproven means the mechanism is visible in code but no execution
settled whether it fires.

## Compiler emitter

| \# | Invariant | Verdict |
| --- | --- | --- |
| 1 | Integer remainder follows Rust truncated semantics for all sign pairs | Fixed. The prelude corrected floored Luau remainder with `r + b` instead of `r - b` under a sign test, so `-5 % 3` gave 4. Remainder and division by zero now error in Luau instead of yielding NaN or infinity. |
| 2 | String escaping is injective | Fixed. Control characters were written as an unpadded decimal escape, so byte 1 followed by `2` became byte 12. Escapes are now three digit byte escapes. |
| 3 | A return inside a value match leaves the handler | Fixed. It returned from the generated function instead. The escape guard now runs for every value match. |
| 4 | Loop conditions evaluate on every iteration | Fixed. Conditions built from if or block expressions were hoisted before the loop. Statement emitting conditions now fail closed. |
| 5 | Block expression locals stay inside the block | Fixed when a block binding shadows an outer local. The block now lowers through a scoped temp. Fresh staging names keep the direct lowering. |
| 6 | Plain assignment evaluates the right side before the place and snapshots a reread value | Fixed. The tuple path already did this and the single target path now matches it. When the target chain contains an index and the right side is a place read or a call text, the value is staged before target components run. |
| 7 | Dereference assignment reaches the pointee | Fixed fail closed for plain local references. Inlined mutable parameters keep the writeback path that already worked. |
| 8 | Short circuiting protects the right operand | Fixed. Statement emitting right sides now replay under a condition instead of running unconditionally. |
| 9 | Inline helper arguments evaluate in source order | Fixed. Earlier argument texts are snapshotted before a later argument can emit statements, mirroring the local function path. |
| 10 | Inline result temps cannot collide with helper parameters | Fixed. Allocated temp names are reserved during binding. |
| 11 | Generated scaffolding names cannot be shadowed by user bindings | Fixed. Prelude and scaffolding names such as `irem`, `entry`, `CONFIG`, and `TRANSLATIONS` are reserved and user bindings with those names are renamed. |
| 12 | Static Luau names are unique per module and name | Fixed. The sanitize mapping now doubles underscores, so module `a::b` name `C` and module `a` name `b__C` no longer collide. |
| 13 | A `return` cannot hide inside a conditional helper call argument without staging | Fixed by the same staging and capture paths as items 8 and 9. |
| 14 | Text only evaluation order matches Rust | Proven. Both sides lower left before right and operators are fully parenthesized. Recorded by runtime order probes in the audit. |
| 15 | Strict local helpers stage arguments in source order | Proven. The local path snapshots places before later effectful arguments. The inline path was the buggy sibling and is item 9. |
| 16 | Tuple assignment from a call is sound | Proven. The right side is snapshotted and each slot is deep cloned before writes. |
| 17 | Break and continue target the right loop | Proven in statement position. Value position breaks fail closed. |
| 18 | Match guard effects stay inside the pattern block | Proven by probe. Guards run only when the pattern matches and in arm order. |
| 19 | Range loop bounds evaluate once | Proven. Bounds lower before the loop header. |
| 20 | Bare integer literals beyond 2^53 keep their value | Stands. The string emitter writes big literals as Luau numbers, which round. Typed operations on suffixed values have exact limb paths in tested shapes, and the typed frontend now rejects oversized const folds, but a plain `let x = 9007199254740993i64` still rounds. A full fix needs a pair representation for bare big values. |
| 21 | Casts preserve Rust truncation and float conversion | Stands in the string emitter. Casts retag the operand text, so `300i64 as u8` stays 300 and a float to int cast stays fractional. Equal width casts in the corpus paths are unaffected in tested shapes. The typed frontend const evaluator now wraps casts correctly. |
| 22 | Float literals keep their Rust value | Stands. Literals pass through verbatim, so an out of range literal such as `1e400` becomes infinity in Luau and f32 values are not rounded to f32 precision. |
| 23 | List indexing panics out of range | Stands. Out of range reads yield nil in Luau where Rust panics. The bytes path does check bounds. |
| 24 | Closure captures behave as Rust captures | Unproven. Closures emit as Luau functions, which should give upvalue capture, but a direct closure call probe was rejected by the compiler before capture could be observed. |
| 25 | A result pair call in last position never expands | Unproven. The staging path used by `unwrap_or` is proven, but a bare result helper call as the last table element was not constructed. |
| 26 | Handler level `?` equals returning the error | Unproven from emit alone. It becomes a Luau error throw. Host equivalence sits outside the emitter. |

## Iterator and method lowering

| \# | Invariant | Verdict |
| --- | --- | --- |
| 27 | `take` stops upstream adaptor closures from running and still collects its full count | Fixed. Map, filter, filter\_map, flat\_map, and take\_while bodies check the take guards that were active when the adaptor was entered, before evaluating their closures. Downstream takes are included and upstream takes are not, so `.take(2).map(f)` still collects two items. Flat map and while adaptors also honor downstream done breaks. |
| 28 | `nth` evaluates its argument once | Fixed. The wanted index is staged into a temp before the loop. |
| 29 | `Vec::insert` inserts at a computed index | Fixed. Non literal indexes now use `table.insert` instead of assignment. |
| 30 | `div_euclid`, `rem_euclid`, and `fract` match Rust for negative operands | Fixed with inline function helpers that branch on divisor sign and use truncation for `fract`. |
| 31 | `str::bytes` yields byte numbers and `chars` yields characters | Fixed. Bytes build a table of byte values and chars builds one string per Unicode scalar through utf8 codes. `next` also stages its receiver once instead of re-evaluating the split text per splice. |
| 32 | `split("")` keeps the empty edge parts | Fixed for literal empty separators in both method and iterator paths. Parts are built per character through utf8 codes, not per byte. |
| 33 | `to_uppercase` handles non ASCII text | Fixed fail closed, matching `to_lowercase`. Literal non ASCII input is a compile error and other input errors at runtime on bytes at or above 128. |
| 34 | Method arguments evaluate once | Fixed for `rfind`, `strip_prefix`, `strip_suffix`, `starts_with`, and `ends_with`. Receiver and needle texts are staged before splicing. |
| 35 | `zip` evaluates receiver before the right iterator | Stands. The right side materializes first in emitted order. Both sides effectful was not executed, so this stays a code reading verdict. |
| 36 | The Luau AST printer round trips every tree it can parse | Proven. A fuzz pass over 206,766 depth two expressions over the Luau operator set printed, reparsed, and printed again with zero failures. |
| 37 | Bitwise operator precedence in the printer | Proven unreachable. The repo parser has no bitwise operators and the string emitter rejects bitwise Rust operators, so no parsed tree contains them. The lumped printer levels would misprint constructed trees and stay a latent trap if bitwise support is ever added. |
| 38 | Constant folding never folds inexact arithmetic | Proven. Only checked integer plus, minus, and multiply inside the exact range, comparisons, string concat, and boolean literals fold. Division, remainder, and float arithmetic never fold. |
| 39 | Dead code removal never drops effectful code | Proven by inspection. Effect-free classification excludes calls, binary and unary ops, indexing, and raw statements, and locals are removed only when the name is unused script wide. |
| 40 | Native and batch marshalling preserve arity and order | Proven by inspection for the shapes accepted. Batching accepts only literal and path arguments. |
| 41 | Double iteration of a one shot iterator fails closed | Proven for the `by_ref` form, which the compiler rejects. Other one shot forms were not shown reachable. |

## Typed frontend, IR, and effects

| \# | Invariant | Verdict |
| --- | --- | --- |
| 42 | A local const shadows the global const in compound expressions | Fixed. The folder now refuses to fold any expression that mentions a shadowed local const or a const parameter. |
| 43 | Macro template bindings cannot capture caller fragments | Fixed fail closed. Binding collection stays in pattern mode until the `=` or `;` at the same level, through nested groups, fragments, and literals, and collects every destructured name, tags metavariable bindings with their source metavariable, and skips that source in the collision check. Colliding templates are rejected instead of miscompiled. |
| 44 | Folded const integers fit a Luau number exactly | Fixed fail closed. Magnitudes above 2^53 are a positioned error in the typed frontend. See item 20 for the string emitter residual. |
| 45 | Range endpoints carry inclusivity | Fixed. The IR has a dedicated range node with an inclusive flag instead of a tuple of bounds. |
| 46 | Assignment targets are places in the IR | Fixed. Non place targets are a positioned error, matching the emitter rule from the earlier assignment fix. |
| 47 | Logical not on an integer yields an integer | Fixed. The IR type now depends on the operand type. |
| 48 | `usize` and `isize` suffixes mean the 64 bit unsigned and signed types | Fixed. The parser maps them to width 64, matching the 64 bit targets this project builds for. |
| 49 | `i128` consts evaluate at width 128 | Fixed. The const evaluator gained an i128 type. Values above the i128 range in u128 consts stay unsupported because values are stored in i128. |
| 50 | Const casts truncate like Rust `as` | Fixed. Const casts now wrap modulo the target width. A cast to u128 of a negative value still fails closed. |
| 51 | `ref` and `@` pattern bindings are declared by name resolution | Fixed. The resolver no longer skips `by_ref` and subpattern bindings. |
| 52 | Const arithmetic checks width at the declared type | Proven. Overflow, division by zero, shift range, and signed remainder overflow are positioned errors. |
| 53 | IR binding ids are unique in a program | Proven. One monotonic counter serves the whole lowering. Saturation needs more bindings than any source file can contain. |
| 54 | Effect sets iterate in one canonical order | Proven. Effects wrap a BTreeSet with a derived order. |
| 55 | Trait dispatch preserves evaluation order | Proven. Receiver first, arguments staged left to right, fresh slot names avoid collisions with body tokens. |
| 56 | Recursion in resolution fails closed | Proven. Depth past 32 returns no resolution and const evaluation errors past depth 32. |
| 57 | Mapped API 57 effects verify against the member table | Proven. Both the scanner and the IR check the member table and record a finding when a member is absent. |
| 58 | Hash map iteration never leaks into output order | Proven in the audited paths. Lookups are keyed and handler selection errors on more than one candidate. |
| 59 | The effects classifier sees every native call position | Fixed for the proven holes. Turbofish calls resolve by segment name ignoring type arguments. Match guards are scanned. Bindings are scoped by block, arm, loop, and closure, and a nested function item starts from empty bindings plus its parameters, so an outer shadow cannot hide a call inside it and a nested shadow cannot hide a later crate call. Nested function bodies are scanned. |
| 60 | The effects classifier sees calls inside macro tokens | Stands. Macro token contents are not scanned. The emitter rejects the known unsupported shapes, so the failure stays closed at a later stage with a different message. |
| 61 | Match guards need no frontend rewriting | Stands as a frontend local gap. The emitter re-resolves guard names itself, so end to end output was correct in probes. Correctness depends on that downstream pass. |
| 62 | Trait dispatch bodies contain only lowercase `self` paths | Stands fail closed. An associated const path in a dispatched body passes the frontend and fails in the emitter. |
| 63 | Local macros expand in every expression position | Stands fail closed. A local macro inside a format argument reaches the emitter unsupported error. |
| 64 | Spans survive the frontend token stream round trip | Stands. Files are serialized to token strings before emission, so emitter errors after the transform report against line 1. Frontend own errors keep positions. |
| 65 | Closure creation does not execute the closure body | Stands in the safe direction. The IR assigns body effects to the closure expression, so an uncalled closure with a sleep body is rejected. |
| 66 | Runtime `None` inside containers is rejected | Unproven. Static null checks reject typed nulls and `json!(null)`. An `Option` holding `None` at runtime was not dispatched through generated code in the audit. |
| 67 | Unresolved external calls are pure | Unproven. The classifier fallthrough is pure and safety rests on program resolution finding every local helper. |
| 68 | Duplicate definitions are caught where values are consumed | Unproven per layer. Duplicate consts and inherent associated consts overwrite silently in the frontend but the input is invalid Rust that rustc rejects. |

## Native lib runtime

| \# | Invariant | Verdict |
| --- | --- | --- |
| 69 | Ops emitted through a context reach the host in one shot mode | Fixed. One shot execution now drains buffered ops before the returned ops. |
| 70 | Ops emitted inside a native function reach the host | Fixed. Serve drains the rebuilt native context after dispatch and writes the ops before the native result. On the base commit this test scenario hangs the capture harness because the op never arrives. |
| 71 | A stale query response is never accepted as a fresh answer | Fixed. The response file is removed before the query emits. |
| 72 | Codegen quoting produces valid TOML and valid Luau | Fixed. TOML strings escape controls as unicode escapes and Luau strings as padded byte escapes, and the empty check in config writing no longer emits duplicate keys. |
| 73 | Action map keys survive as flat TOML keys | Fixed. Keys now go through the existing TOML key helper. |
| 74 | Mutually exclusive config fields emit one TOML key | Fixed. The text form wins for `keyboard_focus` and the list form wins for `capture_keys`. |
| 75 | Number settings render as valid TOML numbers | Fixed. Validation rejects non finite values and fractional values for int settings before any file is written. |
| 76 | Entry ids are unique | Fixed in the library emit path. Duplicate ids are an error before any file is written. See also item 113 for the build path. |
| 77 | Emit validates before it writes | Fixed for script paths, asset paths, translation languages, duplicate ids, and numbers. A re emit into a compiled only plugin also removes a stale bridge file. Stale assets and entries from earlier emits are not pruned. |
| 78 | Timer handles are unique in one helper process | Proven. One atomic counter starting at 1 serves timeouts and intervals. |
| 79 | Query ids are unique in one process | Proven. Ids combine pid and an atomic sequence. Uniqueness across pid reuse is item 71, now handled by clearing. |
| 80 | The op sink cannot deadlock on reentry | Proven. The guard is dropped before the writer runs. |
| 81 | Op wire shapes match the bridge handlers | Proven by cross reading every serde tag against the Luau handler table. |
| 82 | Asset and script paths cannot escape the emit directory textually | Proven. Only normal path components are accepted. |
| 83 | Ops streamed before a handler error roll back | Stands. Serve writes each op as it emits, so a later handler error leaves earlier ops live. Streaming is the design and no cancel is sent. |
| 84 | `http_bytes` attaches the body to any request shape | Stands. The body is inserted only for object requests and is silently dropped otherwise. The constructor returns an `Op` instead of a result, so failing closed needs an API change. |
| 85 | Invalid static JSON text errors | Stands. The static parse helper defaults to null, so a typo in a `state_json!` literal ships as a null state write. |
| 86 | Translation keys never conflict by prefix | Stands. Registering `a` and then `a.b` drops one key silently in both orders. |
| 87 | Callback and action ids are unique per type | Stands. Ids use only the outer type name, so same named types in different modules and every `Option` payload collide. Plugin authors must keep outer names unique. |
| 88 | Oversized and zero period timers are scheduled | Stands. The bridge rejects recurring zero and delays above 2^53 after Rust already returned a live looking handle. |
| 89 | A non finite run timeout reaches the host | Stands. It converts to null, which the host reads as its default. |
| 90 | File paths stay inside the plugin directory | Stands as a parity note. Relative `..` segments and absolute paths pass through to the helper, which runs with user privileges. |
| 91 | Spool requests survive a bridge reload without overwrite | Unproven. Sequence numbers restart per bridge instance and file names could recycle if the sanitized directory suffix repeats. No probability was measured. |
| 92 | Future mtime spool files are never treated as abandoned | Unproven. The elapsed check maps clock skew to abandoned, but no clock step scenario was reproduced. |

## Luau runtime

| \# | Invariant | Verdict |
| --- | --- | --- |
| 93 | `noctalia.nowMs()` returns the context clock | Fixed. The mlua integer in this build is 32 bit and the fallback saturated to its maximum. Values outside the integer range now cross as numbers, exact below 2^53, so epoch milliseconds and generated timers work. |
| 94 | Marker tables encode as markers | Fixed on the encode side. Only sole key tables convert now, so a table carrying `__call` plus payload fields keeps every field. The bridge materialize step got the same sole key rule. |
| 95 | JSON integers survive ingress exactly | Stands in part. Values above the 32 bit boundary become Luau numbers. That is exact up to 2^53 and lossy beyond it. Generated constant code has limb handling. Runtime ingress has none. |
| 96 | Non finite floats and negative zero roundtrip through JSON | Stands. Encoding emits null for non finite values and 0 for negative zero, which flips the reciprocal sign after a roundtrip. |
| 97 | JSON arrays keep length and null elements | Stands. A null element becomes a hole in Luau and re-encodes truncated. The generated strict model disallows null array slots at compile time, so the loss is at the host data boundary. |
| 98 | Tables encode with the shape the author wrote | Stands. A hole or a mixed table flips between array and object encoding by sequence detection. Non string keys coerce through display text and can collide. |
| 99 | Deep and cyclic values encode fully or error | Stands for `json.encode`, which substitutes null past depth 64 and ellipsis labels in UI nodes. Strict host arguments error past depth 64 instead. |
| 100 | The empty array marker survives copying | Stands. Copying a decoded empty array into a fresh table loses the metatable and encodes as an object. Non empty arrays survive by sequence detection. |
| 101 | One JSON value has one Luau type across accessors | Stands. The byte marker shape decodes to a byte string on the query path and stays a table through `getConfig`. |
| 102 | Strings are opaque bytes inside Luau | Proven. Valid UTF-8 including embedded NUL encodes as a JSON string and other bytes encode as the marker object. |
| 103 | String, bool, and integer host parameters reject wrong types | Stands in auto mode. Non string values coerce through debug text, non boolean values read as true, and bad integers read as 0. Strict generated code passes correct types. |
| 104 | An unregistrable callback argument is an error | Stands in auto mode. Non function callbacks drop silently and a watch with no callback allocates an id that never fires. Strict mode rejects non functions. |
| 105 | Callback ids are unique and released | Unique is proven by a monotonic counter and single storage. Release stands open. There is no removal path, so one shot callbacks stay registered for the runtime lifetime. |
| 106 | Luau errors never become silent defaults | Stands by design in part. A script that defines only some handlers must not error on the rest, so missing or non function event globals dispatch as no work. A ghost host callback id and a payload with no id also return success. Entry load and registered callback errors do propagate. |
| 107 | Host member reachability matches the API table | Proven by the registry tests against the mirrored API table. Return shape divergences stand in item 103 and in `copyToClipboard` always returning true. |
| 108 | The clock is frozen within one dispatch | Proven. The snapshot is replaced only at dispatch start. Item 93 was the corruption of that frozen value. |
| 109 | Unknown ops are visible | Fixed in the bridge. Unknown op tags now print a drop line instead of vanishing. |
| 110 | API 57 void and pair result arity | Unproven from this repo alone. The mirrored kind table does not settle return counts. A failed query returning one nil instead of a pair is observed. |

## Build crate and macros

| \# | Invariant | Verdict |
| --- | --- | --- |
| 111 | A staged script cannot overwrite a compiled script | Fixed. Script registry keys normalize away dot segments, so `./widget` and `widget` collide loudly. Two compiled entries writing one file are also an error now instead of the second silently winning. |
| 112 | Unknown entry kinds are rejected | Fixed. Array of tables roots that are not known kinds or `setting` are an error in every mode. |
| 113 | Entry ids are unique in generated code | Fixed. Duplicate ids are a build error. |
| 114 | Discovery compiles the handler rustc would resolve | Fixed in part. Simple cfg predicates evaluate against the host (`unix`, `windows`, `target_os`, `target_arch`, `any`, `all`, `not`, `false`, `test`), so a unix and windows pair counts once on this host. Duplicate same name handlers that are both enabled on the host are an error. Exotic predicates still count as enabled. |
| 115 | Inline modules in submodules keep their full module path | Fixed. The root flag now follows the file module instead of assuming every file is the root. |
| 116 | A handler in `src/lib.rs` is found when `src/main.rs` exists | Fixed for the absent from main tree case. The lib tree is searched when the main tree has no handler. If both trees define the handler name, the main tree still wins. |
| 117 | An invalid compile mode override always fails closed | Fixed. A non UTF-8 `NOCTALIA_RS_COMPILE` is now an error instead of a silent fall back to the manifest mode. |
| 118 | Staging trees reflect only the current build | Fixed when the output directory differs from the source root, which is the cargo case. The comparison canonicalizes both paths when they exist, so a differently spelled or symlinked source root is still recognized and never pruned. Pruning runs after writing and deletes only files outside the expected set, so unchanged outputs keep their copy fast path. Local release timing for the generate workload went from 186 µs median before to 94 µs after. |
| 119 | Translation files map to one language each | Fixed in strict mode. Files differing only in extension case are a duplicate language error, entries are sorted, and non UTF-8 names error. The non strict copy path still skips non UTF-8 names silently. |
| 120 | String literal contents are never rewritten by type qualification | Fixed. The scanner now tracks line and block comments with nesting, so a quote inside a comment no longer flips string state. |
| 121 | Double settings keep exact values or fail | Fixed. Non finite defaults and integers above 2^53 in double positions are errors. Below that bound the f64 value is exact. |
| 122 | `include_str!` resolution follows Rust tokenization | Fixed. The scanner skips comments and strings, tolerates whitespace before the parenthesis, and no longer fires inside comments. Raw string paths are not handled. |
| 123 | Asset paths cannot escape through symlinks | Stands. Textual checks pass and the copy follows symlinks. Inputs are author controlled, so severity is low. |
| 124 | The entry macro accepts the manifest kind vocabulary | Fixed. `launcher_provider` is accepted as the same kind as the previous `launcher` spelling. |
| 125 | Duplicate macro arguments are errors | Fixed for entry `kind` and `id` and for duplicate State `key` attributes. A duplicate field level `default` in the State derive still resolves last wins. |
| 126 | A raw identifier field persists under its plain name | Fixed. The `r#` prefix is stripped from persisted keys. |
| 127 | The entry macro rejects bad handler signatures itself | Stands. It defers to rustc, which fails the build loudly. The invariant that accepted macro input expands to compiling code was false and no silent wrong build resulted. |
| 128 | Mode parsing fails closed for ordinary invalid values | Proven. Only `auto`, `strict`, and `off` pass, from env or manifest. |
| 129 | Strict mode rejects handlerless and untranslatable entries | Proven for declared kinds. Item 112 bounds the set of kinds considered. |
| 130 | Off mode never reaches the compiler | Proven. Auto mode keeps the native handler and warns on non fatal failures. |
| 131 | A stale native dispatch file is removed on a clean build | Proven. The exact name staged collision was already rejected and stays rejected under item 111 keys. |
| 132 | Module walking and entry emission are deterministic | Proven. Sources sort by path, modules follow declaration order, and entries follow the fixed kind order. Translation emission in strict mode is item 119. |
| 133 | Native dispatch keeps the first signature for a repeated name | Unproven. No fixture produced the same native name with different signatures from two entries. |
| 134 | Raw control bytes in build quoted strings compile | Unproven. The build crate quote helper still passes controls other than newline, carriage return, and tab through raw. The library codegen quote now escapes them. |

## Proof method

Every Fixed row has a regression test that fails on the base commit
`5d9b6c9` and passes now. Verification overlaid the new tests onto a clean
base worktree and ran them there. Compiler emitter tests failed 15,
Luau runtime tests failed 15 plus the timers and typed frontend sets,
build tests failed 11, lib tests failed 6 plus a hang in the native
pending ops scenario because the op never arrives on the base code,
macro tests failed 4, and const, IR, and frontend tests failed 6 of 7
with the seventh, the usize suffix case, passing on base only in the
narrow form first probed and failing in the wide literal form recorded
in the shard. Full workspace tests, clippy with warnings denied, and
formatting pass on the fixed tree.
