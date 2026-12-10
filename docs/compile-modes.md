# Compile modes

`compile` selects how Rust handlers become Luau entries. It defaults to `auto`:

```toml
compile = "auto"
```

| Mode | What ships |
| :-- | :-- |
| `strict` | Standalone API 57 Luau for every translated entry. No `lib/bridge.luau`, helper binary, host-callback markers, `onHostCallback`, or native stubs, and no bridge response-file plumbing. A strict `Op::query` still writes its response envelope with the API 57 `writeFile` member. An entry that cannot be translated fails the build with `file:line:column`. Entries without a handler are rejected. `#[native]` is ignored; `#[luau]` still requires Luau. |
| `auto` (default) | Compiles each handler it can, splits functions it cannot translate into native calls through the helper, and keeps the whole-entry bridge for the rest. |
| `off` | Skips the compiler and bridges every entry. |

`auto` and `off` keep the full bridge machinery. `bridge.luau` turns callback and
action markers into real API 57 functions before the host sees them. Native
stubs cross the helper boundary as JSON requests over the spool, and
`Op::Query` responses use response files. `crates/luau` enforces the API 57
contract per path: a strict script that uses a marker or defines
`onHostCallback` fails a test, while an auto script still passes through the
bridge.

In `auto`, the build prints one `cargo:warning` per function that crossed the
helper boundary and one per entry that kept the bridge stub, each with the entry
id and the reason. Strict stops on the first failure, and `off` skips the
compiler.

The handler signature is `fn handler(ctx: &Context) -> Result<Vec<Op>>`. The
build walks the module tree from `src/main.rs` or `src/lib.rs`, follows `mod`
declarations and `#[path]`, and finds the function named by `handler`. No extra
manifest key is needed:

```toml
[[widget]]
id = "widget"
entry = "widget.luau"
handler = "widget"
```

Use `luau` only when the function lives in a file outside that module tree:

```toml
luau = "src/widget_handler.rs"
```

`NOCTALIA_RS_COMPILE` overrides the manifest so CI can gate a whole workspace:

```sh
NOCTALIA_RS_COMPILE=strict cargo build --release
```

Valid values are `strict`, `auto`, and `off`. An invalid value stops the build.

The compiler reads the whole crate. It resolves calls through `crate::`,
`self::`, `super::`, plain module paths, and simple `use` aliases. Helpers it
can translate are inlined: a `&Context` and `&mut Vec<Op>` helper at statement
position, a value helper in an expression, and a handler that delegates to
another module. Helpers with early `return`s or `?` run inside a Luau function
so those operators return from the helper, including inside nested loops.
`Option` `?` skips on nil. `Err(...)` raises `error(...)` at the point it is
constructed, so `?` on a `Result` needs no extra check.

Closures become Luau functions, including `map`, `and_then`, `filter`,
`is_some_and`, `unwrap_or_else`, `get_or_init`, and `call_once`. `Once`,
`OnceLock`, `LazyLock`, `Mutex`, `RwLock`, and atomics map to Lua locals. Those
locals live for one compiled script, not for the process, so a static shared by
several Rust entries becomes one value per entry. Simple structs, impl methods,
tuple bindings, `if let`, `let-else`, `matches!`, and pattern matches over
`Option` and `Value` also compile. Event checks are folded at compile time,
and the compiler covers config, payload, state, settings, `tr`, host reads,
common ops, and constants. Errors name the module when they sit in an inlined
helper.

A config read with a string literal key declared in `noctalia.toml` reads the
generated `CONFIG` table in `strict`, refreshed on config change. An undeclared
literal key, and any dynamic key such as a let-bound string or a call result,
falls back to a direct `noctalia.getConfig` host read in `strict`, `config.get`,
`config_str`, `config_bool`, and config indexing alike. That is the same
fallback `auto` uses, so a dynamic key no longer fails a strict build.
`#[derive(Config)]` fields keep literal manifest keys and keep the `CONFIG`
table path.

Each entry kind has a typed event enum in `noctalia_rs::events`: `ServiceEvent`,
`WidgetEvent`, `ShortcutEvent`, `LauncherEvent`, `PanelEvent`, `LayerEvent`, and
`DesktopWidgetEvent`. Read it with the matching `Context` method, such as
`ctx.widget_event()`, and match its variants instead of comparing
`ctx.event.as_str()` to strings. A variant with a payload binds the decoded
payload table, so `WidgetEvent::Scroll(scroll)` gives access to the same fields
`ctx.payload_str("axis")` reads. The compiler folds the match into the existing
per-event Luau branches in `strict` and `auto`; `off` decodes it in the native
handler. Unknown host events stay
in the `Unknown(String)` variant. A typed match without an arm for a delivered
event, an unrecognized variant, or a guard fails the build with
`file:line:column`.

JSON parsing and `serde_json::Value`, nested assignments, common iterators,
string and numeric methods, format specifiers, character-set trimming, string
slices, blocks and loops are translated. Match guards read their pattern
bindings, nested `or` patterns and constant patterns compare directly, and a
crate function passed as a callback value, such as `map(lua_text)`, is inlined
at the call.

In strict, a null in a `json!` object slot omits the key. A literal `null` leaves the key out at compile time. A computed value that may be null is evaluated once and inserted only when it is not nil, so a proven null and an absent `Option` leave the key out at runtime as well. A null or a missing value in a `json!` array slot still fails the build with `file:line:column`, because a Luau array has no empty slot to hold it. `auto` and `off` keep their existing behavior.

`#[derive(State)]` names a typed host state table. `Counter::load(ctx)` reads
`noctalia.state.get` and merges missing fields from the derived default table;
`counter.save(&mut ops)` writes the whole table, and `Counter::watch(&mut ops, "changed")` registers a state watch. `#[state(default = ...)]` sets one field
default and `#[state(skip)]` omits a field. `Option::None` is absent, so no JSON
null reaches a container. Strict emits the API 57 state calls directly, while
`auto` and `off` keep the bridge callback marker. A default whose Luau value
cannot be proven fails the build with `file:line:column`.

Host callbacks use stable names. In `auto` and `off`, `Op::run`, `Op::run_stream`,
`Op::http`, and `Op::state_watch` emit `{ __host_callback = "name" }`, and the
runtime delivers that name to the entry's `onHostCallback(payload)` global, so a
compiled `host_callback` branch sees the same payload the Rust handler does. In
`strict`, those ops emit real closures and named plugin globals. The script
contains no marker table and no `onHostCallback` global.

`Callback<T>` and `Action<T>` carry the payload type instead of a hand-written
id. `Callback::<T>::new()` and `Action::<T>::new()` derive the id from the outer
name of `T`; `named("id")` keeps a fixed name. In auto and off they serialize to
the same bridge markers. In strict, a callback becomes a closure over the
generated id and an action becomes a plugin global with a stable hashed name.
The `*_callback` variants of `Op::http`, `Op::run`, `Op::run_stream`, and
`Op::state_watch` accept these handles directly. A typed callback needs a
`host_callback` branch and a typed action needs an `action` branch; the compiler
fails at the handle's source position otherwise. All helpers, including these
dispatch functions, live in the one generated entry script. Authors do not add
a helper Luau file, and strict does not read `luau_sources`.

`ctx.set_timeout` and `ctx.set_interval` return handles that can be passed to
`ctx.cancel_timeout` or `ctx.cancel_interval`. Plugin API 57 has no one-shot
timer member, so both modes build timers from `noctalia.nowMs()` and
`setUpdateInterval`. A pending timer shortens the update interval while it is
active; an `Op::set_interval` records the base rate that is restored when no
timer is pending. Callbacks use the same `host_callback` branch as other host
work. In `strict` the timer stores a real Luau closure; in `auto` and `off` it
stores the callback name.

`ctx.run_async_start`, `ctx.run_stream_start`, and `ctx.http_start` compile in
`auto` when their acceptance result is dropped, because compiled Luau starts the
call without blocking. In `strict` the real boolean result can be used in any
expression position.

Arbitrary trait iterators, dynamic dispatch, and trait methods without a Luau
equivalent are never approximated. In `auto`, a function whose signature can
cross JSON runs as a native call in the helper and the rest of the handler still
compiles. A function whose signature cannot cross JSON, or a handler body that
cannot be split, keeps the whole-entry bridge. In `strict`, those constructs
fail the build with `file:line:column`.

In `strict`, a `ui.*` node takes typed props or a literal `json!({...})` map at
the node call. Build typed props with `Props`, for example
`Props::new().text("text", "Hello").int("fontSize", 12)`, or pass the map
inline, as in `ui::label(json!({ "text": "Hello", "fontSize": 12 }))`. The
compiler validates a literal map the same way it validates typed props.
Integer literals above 2^53 and byte values fail with `file:line:column`. A
`ui::call` or `ui::callback` value, and a sole-key `__call` or
`__host_callback` object, become the strict action global or callback closure
with no marker table. It emits the API 57 constructor call with the plain
props table either way. A map held in a variable fails the build, because
strict cannot check it at the call. `Props::json("onClick", ui::call(name))`
is still accepted, so a computed action name or callback id keeps working.
`auto` and `off` keep the `json!` form.

A plugin that writes `json!({ "gap": 4 })` inline at the node can keep it. A
variable-held map must become typed `Props` or an inline literal map, and a
plugin whose config default is not a literal must move the default into the
setting declaration in `noctalia.toml`.
A plugin that imports a helper-only API now imports it from `noctalia_rs::compat`.
The eight corpus plugins that still use the old paths are `bangumi-progress`,
`github-kanban`, `keymap`, `mullvad`, `pixel-shift`, `settings-to-nix`,
`terminal-widgets`, and `wallpaper-deck`. `github-prs` fails with `E0283` for a
pre-existing reason unrelated to this move.

In `strict`, `Op::query` is resolved statically. A literal host root and path
become a direct API 57 call, and the handler's response path receives the result
envelope through `noctalia.writeFile`. A dynamic root, a dynamic path, or an
unknown member fails the build with `file:line:column`. `auto` rejects a compiled
`Op::query`, so that function stays native or the entry keeps its bridge. `off`
skips the compiler.

Strict adoption of the unmodified 1,067-entry community corpus is lower than
0.4.0. The strict-first API stack requires typed props, the
option-based JSON model, and the other typed APIs, so source that still uses the
0.4.0 forms fails with `file:line:column`. At `62621fd`, the last main before
0.5.0, the corpus has 129 working strict entries: 129 scripts generate and all
129 parse. That is 10 down from the 139 at the landed strict-first head,
because \#73 fails closed on 10 entries that previously generated scripts with
the wrong assignment target or inexpressible control flow. At `bf14331` the
scan generated 163 strict scripts, but 18 of those wrote a temporary instead
of the static and 6 emitted `helper() = value`, which Luau cannot parse, so
163 was not 163 working entries. The pre-stack head `c9ad4a5` measured 316
strict entries with 316 / 316 scripts valid. At `62621fd`, `auto` compiles 254
scripts, all parsing, and bridges the rest, so auto and off still work on
1,067 / 1,067 entries. At the landed strict-first head auto emitted 270
scripts, all parsing, because an entry whose assignment place cannot be named
keeps the bridge instead of writing a temporary. `off` emits no compiler
scripts. [BASELINE.md](../BASELINE.md) records the per-layer attribution of the
drop, the performance table, and the source-change classes that still need a
plugin edit.
