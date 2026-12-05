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
  "bar": { "name": "default", "center": ["timed_indicator"], "start": [], "end": [] },
  "settings": { "show_text": true, "show_progress": true },
  "plugin_settings": { "always_available": true },
  "steps": [
    { "send": { "entry": "service", "event": "load", "target": "all" } },
    { "send": { "entry": "service", "event": "start", "target": "all", "payload": "5m tea" } },
    { "send": { "entry": "timed_indicator", "event": "render", "target": "all" } },
    { "wait": 500 },
    { "shot": "bar" },
    { "panel_open": "dontblameme/timed:panel" },
    { "wait": 800 },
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

The run writes `trace.json` with every command, exit status, stdout, stderr, and
screenshot. It exits nonzero on any failed step, missing plugin, or missing bar.

## Seeded files and time

`files` writes files into the plugin data directory before the shell starts. It is useful for persisted state, expired timers, and other edges:

```json
"files": {
  "timers.json": "{\"timers\":[{\"id\":\"running\",\"endsAt\":{{now+600000}}}]}"
}
```

`{{now_ms}}`, `{{now+600000}}`, and `{{now-1000}}` expand to the shell clock, so a seeded timer is relative to the run instead of a fixed date. The plugin data directory is `$XDG_STATE_HOME/noctalia/plugins/data/<plugin-id>`.

## CI

A plugin test can be a normal Rust integration test that shells out to the
harness. The timed and banki repositories keep their scenario in `scenarios/` and
run it in an opt-in parity job. The job needs the four host commands above on
`PATH`.

Example test:

```rust
#[test]
#[ignore = "needs the real host and noctalia-harness"]
fn parity_smoke() {
    let status = std::process::Command::new("noctalia-harness")
        .args(["parity", "scenarios/plugin.json", "--out", "target/parity/shots"])
        .status()
        .expect("noctalia-harness");
    assert!(status.success());
}
```
