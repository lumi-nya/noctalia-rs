# Noctalia parity harness

`noctalia-harness` runs the real Noctalia shell on a private headless Umbriel
compositor, installs the plugin under test, drives it through the real
`noctalia msg` IPC, and captures `grim` screenshots of the real output. There is
no fake host and no reimplemented renderer.

## Requirements

- `umbriel` (wlroots, supports `WLR_BACKENDS=headless`)
- `noctalia` 5.6 or newer
- `grim`
- `dbus-run-session`

The harness creates a private `XDG_RUNTIME_DIR`, config, data, cache, state, and
home. It never touches the running desktop, never posts a real notification, and
removes everything unless `--keep` is passed.

## Build

```sh
cargo build --release --manifest-path harness/Cargo.toml
```

The crate is a separate workspace and is excluded from the root workspace. It is
not a dependency of `noctalia-rs`, the template, or any generated plugin.

## Test a plugin

The plugin directory must be an emitted Noctalia plugin, with `plugin.toml` and
the helper the manifest names.

```sh
noctalia-harness init ./dist
# edit scenario.json to add the events you care about
noctalia-harness parity scenario.json --out shots/ --trace trace.json
```

`init` reads `plugin.toml`, picks the service, widget, panel, and launcher
entries, and writes a starter scenario.

```json
{
  "plugin": "./dist",
  "plugin_id": "dontblameme/timed",
  "bounds": { "timeout_ms": 30000, "max_wait_ms": 15000 },
  "bar": { "name": "default", "center": ["timed_indicator"], "start": [], "end": [] },
  "settings": { "show_text": true, "show_progress": true },
  "plugin_settings": { "always_available": true },
  "steps": [
    { "send": { "entry": "service", "event": "load", "target": "all" } },
    { "send": { "entry": "service", "event": "start", "target": "all", "payload": "5m tea" } },
    { "send": { "entry": "timed_indicator", "event": "render", "target": "all" } },
    { "wait": 500 },
    { "expect": { "file": "timers.json", "json": { "timers": [ { "label": "5m", "message": "tea" } ] } } },
    { "shot": "bar" },
    { "panel_open": "dontblameme/timed:panel" },
    { "wait": 800 },
    { "expect": { "run": "noctalia msg status", "json": { "activePanelId": "dontblameme/timed:panel" } } },
    { "shot": "panel" },
    { "panel_open": "launcher", "panel_open_context": "timer" },
    { "wait": 800 },
    { "shot": "launcher" }
  ]
}
```

Every send is a real `noctalia msg plugin <id:entry> <target> <event> [payload]`
call. `target` is an output selector, so `all` reaches every instance. `init`
sets `all` for every entry.

A step is one of:

- `send`: entry, event, target, payload.
- `shot`: `grim -o HEADLESS-1` into the output directory.
- `panel_open`: real panel id, with an optional `panel_open_context` query.
- `panel_close`: real panel id, or empty for the active panel.
- `settle`: wait for `umbriel settle`.
- `wait`: milliseconds.
- `expect`: check raw data, described below.

A step runs exactly one action, so a wait is its own step.

The run writes `trace.json` with every command, exit status, stdout, stderr, and
screenshot. It exits nonzero on any failed step, missing plugin, missing bar, an
`expect` that does not match, or steps that exceed a bound.

## Bounds and end goals

Every scenario declares its bounds. `timeout_ms` limits the wall clock of the
steps, and `max_wait_ms` limits their total `wait`. A step that crosses either
bound fails the run and stops it there. A command that never returns is bounded
only by whoever runs the harness, so wrap a run in `timeout`.

Every scenario also checks at least one end goal with `expect`. An expectation
reads raw data and compares it. `run` executes a command in the sandbox
environment and reads its stdout, such as `noctalia msg status` or
`noctalia msg plugins list`. `file` reads a file, relative to the plugin data
directory or absolute. A missing file reads as empty, so a check can assert
that nothing was written. A run without any `expect` step is rejected when the
scenario loads.

```json
{ "expect": { "run": "noctalia msg status", "json": { "panelOpen": true } } },
{ "expect": { "file": "timers.json", "json": { "timers": [] } } },
{ "expect": { "file": "timers.json", "contains": "\"label\":\"5m\"" } },
{ "expect": { "run": "noctalia msg plugins list", "equals": "dontblameme/timed" } }
```

The comparison is one of `equals` (text after trimming), `contains` (a
substring), or `json`. A JSON check parses the raw data and requires the given
value to be contained: objects match a subset of their keys, arrays match by
length and element, and every other value matches by equality. So a timer entry
can assert its label without pinning `endsAt`.

Screenshots stay useful for a human reading the run, but they are artifacts.
The `expect` steps decide whether the run passed.

## Seeded files and time

`files` writes files into the plugin data directory before the shell starts. It is useful for persisted state, expired timers, and other edges:

```json
"files": {
  "timers.json": "{\"timers\":[{\"id\":\"running\",\"endsAt\":{{now+600000}}}]}"
}
```

`{{now_ms}}`, `{{now+600000}}`, and `{{now-1000}}` expand to the shell clock, so a seeded timer is relative to the run instead of a fixed date. The plugin data directory is `$XDG_STATE_HOME/noctalia/plugins/data/<plugin-id>`.
