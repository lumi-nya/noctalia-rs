use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::callback::{callback_args, callback_for_event};
use crate::dispatch;
use crate::dispatch_strict;
use crate::host::Host;
use noctalia_rs::compat::Parts;
use noctalia_rs::{Context, api};
use serde_json::{Value, json};

struct Fixture<'a> {
    event: &'a str,
    payload: Value,
    config: Value,
    state: Value,
    host: Value,
}

fn context(fixture: Fixture<'_>) -> Context {
    Context::new(
        Parts {
            entry: "entry".to_owned(),
            event: fixture.event.to_owned(),
            payload: fixture.payload,
            config: fixture.config,
            state: fixture.state,
            host: fixture.host,
            data_dir: PathBuf::from("/tmp/noctalia"),
        },
        json!({
            "greet": { "label": "Hello {name}" }
        }),
    )
}

fn empty_fixture(event: &str) -> Fixture<'_> {
    Fixture {
        event,
        payload: json!({}),
        config: json!({}),
        state: json!({}),
        host: json!({}),
    }
}

fn run(source: &str) -> Vec<Value> {
    let ctx = context(empty_fixture("update"));
    let ops = dispatch(&ctx, &[("entry", source)]).expect("dispatch");
    ops.iter()
        .map(|op| serde_json::to_value(op).expect("serialize op"))
        .collect()
}

fn find<'a>(values: &'a [Value], name: &str) -> &'a Value {
    values
        .iter()
        .find(|value| value.get("op").and_then(Value::as_str) == Some(name))
        .unwrap_or_else(|| panic!("missing op {name}"))
}

#[test]
fn missing_state_keys_query_the_global_state_service() {
    let dir = QueryDir::new();
    dir.respond("noctalia_rs_luau_1", json!({ "shared": [1, 2] }));
    let ctx = context_in(empty_fixture("update"), dir.path());
    let source = r#"
local value = state.get("shared.key")
assert(type(value) == "table")
assert(value.shared[2] == 2)
"#;
    let values = dispatch(&ctx, &[("entry", source)])
        .expect("dispatch")
        .into_iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect::<Vec<_>>();
    let query = find(&values, "query");
    assert_eq!(query["path"], json!(["state", "get"]));
    assert_eq!(query["args"][0], "shared.key");
}

#[test]
fn query_results_decode_byte_markers() {
    let dir = QueryDir::new();
    dir.respond(
        "noctalia_rs_luau_1",
        json!({ "__noctalia_rs_bytes": "89504e470d0a1a0a" }),
    );
    let ctx = context_in(empty_fixture("update"), dir.path());
    let source = r#"
local bytes = noctalia.appIconPath("app")
assert(string.byte(bytes, 1) == 137)
assert(string.byte(bytes, 2) == 80)
"#;
    assert!(dispatch(&ctx, &[("entry", source)]).is_ok());
}

#[test]
fn seeded_rng_matches_embedded_luau_vm() {
    use mlua::Lua;
    use noctalia_rs::LuauRng;

    let lua = Lua::new();
    let floating: Vec<f64> = lua
        .load(
            "math.randomseed(42); local t = {} \
             for i = 1, 8 do t[i] = math.random() end return t",
        )
        .eval()
        .expect("luau floats");
    let integers: Vec<i64> = lua
        .load(
            "math.randomseed(42); local t = {} \
             for i = 1, 8 do t[i] = math.random(10) end return t",
        )
        .eval()
        .expect("luau integers");
    let ranges: Vec<i64> = lua
        .load(
            "math.randomseed(7); local t = {} \
             for i = 1, 8 do t[i] = math.random(-3, 3) end return t",
        )
        .eval()
        .expect("luau ranges");

    let mut rng = LuauRng::seed(42);
    let ported_floats: Vec<f64> = (0..8).map(|_| rng.next_f64()).collect();
    let mut rng = LuauRng::seed(42);
    let ported_integers: Vec<i64> = (0..8)
        .map(|_| rng.below(10).expect("integer range"))
        .collect();
    let mut rng = LuauRng::seed(7);
    let ported_ranges: Vec<i64> = (0..8)
        .map(|_| rng.range(-3, 3).expect("inclusive range"))
        .collect();

    assert_eq!(ported_floats, floating);
    assert_eq!(ported_integers, integers);
    assert_eq!(ported_ranges, ranges);
}
#[test]
fn registered_member_kinds_drive_luau_dispatch() {
    let dir = QueryDir::new();
    dir.respond("noctalia_rs_luau_1", json!("icon.png"));
    let ctx = context_in(empty_fixture("update"), dir.path());
    let source = r#"
assert(noctalia["appIconPath"]("app") == "icon.png")
assert(noctalia["setWallpaperEnabled"]("DP-1", true) == nil)
"#;
    let values = dispatch(&ctx, &[("entry", source)])
        .expect("dispatch")
        .into_iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect::<Vec<_>>();
    assert!(
        values.iter().any(|value| value["op"] == "query"
            && value["path"] == json!(["appIconPath"])),
        "value member did not query the host: {values:?}"
    );
    let calls = values
        .iter()
        .filter(|value| {
            value["op"] == "host_call"
                && value["path"] == json!(["setWallpaperEnabled"])
        })
        .count();
    assert_eq!(calls, 1, "void member did not emit one host call");
}

#[test]
fn binary_lua_strings_cross_as_byte_markers() {
    let values =
        run(r#"noctalia.copyToClipboard(string.char(255, 254), "image/png")"#);
    let call = values
        .iter()
        .find(|value| value["op"] == "host_call")
        .expect("host call");
    assert_eq!(call["args"][0], json!({ "__noctalia_rs_bytes": "fffe" }));
}

#[test]
fn ordinary_tables_that_carry_the_marker_key_stay_tables() {
    let values = run(
        r#"noctalia.log(json.encode({ __noctalia_rs_bytes = "zz", other = 1 }))"#,
    );
    let log = find(&values, "log");
    let message = log["message"].as_str().expect("message");
    assert!(message.contains("other"), "{message}");
}

#[test]
fn tables_with_other_fields_survive_marker_encoding() {
    let values =
        run(r#"noctalia.log(json.encode({ __call = "x", payload = 1 }))"#);
    let log = find(&values, "log");
    let message = log["message"].as_str().expect("message");
    assert!(message.contains("payload"), "{message}");
    assert!(message.contains("__call"), "{message}");
}

#[test]
fn json_encode_and_decode_round_trip() {
    let source = r#"
local encoded = json.encode({ a = 1, b = { "x", "y" }, c = true })
assert(encoded == "{\"a\":1,\"b\":[\"x\",\"y\"],\"c\":true}", encoded)
local value = json.decode(encoded)
assert(value.a == 1)
assert(value.b[2] == "y")
assert(value.c == true)
local ok, err = noctalia.json.decode("{")
assert(ok == nil and type(err) == "string")
"#;
    assert!(run(source).is_empty());
}

#[test]
fn config_and_state_reads_use_context_snapshot() {
    let mut fixture = empty_fixture("update");
    fixture.config = json!({ "name": "Hello", "enabled": true, "count": 3 });
    fixture.state = json!({ "timers": [1, 2, 3], "label": "ready" });
    fixture.host = json!({
        "colors": { "primary": "#fff" },
        "setting": { "shell.font": "sans" }
    });
    let ctx = context(fixture);
    let source = r##"
assert(noctalia.getConfig("name") == "Hello")
assert(noctalia.getConfig("enabled") == true)
assert(noctalia.getConfig("count") == 3)
assert(noctalia.getConfig("missing") == nil)
assert(state.get("label") == "ready")
assert(state.get("timers")[3] == 3)
assert(state.get("missing") == nil)
assert(noctalia.getColor("primary") == "#fff")
assert(noctalia.getSetting("shell.font") == "sans")
assert(noctalia.getSetting("missing") == nil)
assert(noctalia.getColor("missing") == nil)
assert(noctalia.tr("greet.label", { name = "Ada" }) == "Hello Ada")
"##;
    let ops = dispatch(&ctx, &[("entry", source)]).expect("dispatch");
    assert!(ops.is_empty());
}

#[test]
fn setting_and_color_snapshot_hits_skip_the_query() {
    let dir = QueryDir::new();
    let mut fixture = empty_fixture("update");
    fixture.host = json!({
        "colors": {
            "primary": "#abc",
            "on_primary": { "__noctalia_rs_bytes": "0102" }
        },
        "setting": {
            "shell.font": "mono",
            "shell.binary": { "__noctalia_rs_bytes": "ff00" }
        }
    });
    let ctx = context_in(fixture, dir.path());
    let source = r##"
assert(noctalia.getSetting("shell.font") == "mono")
assert(noctalia.getColor("primary") == "#abc")
local setting_bytes = noctalia.getSetting("shell.binary")
assert(string.byte(setting_bytes, 1) == 255)
assert(string.byte(setting_bytes, 2) == 0)
local color_bytes = noctalia.getColor("on_primary")
assert(string.byte(color_bytes, 1) == 1)
assert(string.byte(color_bytes, 2) == 2)
"##;
    let ops = dispatch(&ctx, &[("entry", source)]).expect("dispatch");
    let values = ops
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize op"))
        .collect::<Vec<_>>();
    assert!(
        !values.iter().any(|value| value["op"] == "query"),
        "snapshot hits emitted a query: {values:?}"
    );
}

#[test]
fn actions_emit_typed_ops_and_generic_host_calls() {
    let values = run(r#"
noctalia.log("hello")
noctalia.notify("Title", "Body")
noctalia.setUpdateInterval(1000)
state.set("answer", { value = 42 })
noctalia.futureApi({ mode = "fast" }, 7)
noctalia.layer.show("badge")
assert(type(layer.render) == "function")
assert(layer.show == nil)
"#);
    assert_eq!(find(&values, "log")["message"], "hello");
    assert_eq!(find(&values, "notify")["title"], "Title");
    assert_eq!(find(&values, "set_interval")["ms"], 1000);
    assert_eq!(find(&values, "state_set")["value"]["value"], 42);
    assert_eq!(find(&values, "host_call")["path"], json!(["futureApi"]));
    assert_eq!(find(&values, "host_call")["args"][0]["mode"], "fast");
    assert_eq!(find(&values, "layer_show")["id"], "badge");
}

#[test]
fn require_loads_registered_local_sources() {
    let ctx = context(empty_fixture("update"));
    let sources = [
        (
            "entry",
            r#"
local util = require("./lib/util.luau")
assert(util.answer == 42)
noctalia.log(util.echo("ok"))
"#,
        ),
        (
            "lib/util.luau",
            "return { answer = 42, echo = function(v) return v end }",
        ),
    ];
    let ops = dispatch(&ctx, &sources).expect("dispatch");
    assert_eq!(ops.len(), 1);
    assert_eq!(
        serde_json::to_value(&ops[0]).expect("serialize")["message"],
        "ok"
    );
}

#[test]
fn callback_receives_payload_arguments() {
    let mut fixture = empty_fixture("scroll");
    fixture.payload =
        json!({ "axis": "y", "steps": 3, "starts_gesture": false });
    let ctx = context(fixture);
    let source = r#"
function onScroll(axis, steps, startsGesture)
    noctalia.log(axis .. ":" .. steps .. ":" .. tostring(startsGesture))
end
"#;
    let ops = dispatch(&ctx, &[("entry", source)]).expect("dispatch");
    assert_eq!(ops.len(), 1);
    assert_eq!(
        serde_json::to_value(&ops[0]).expect("serialize")["message"],
        "y:3:false"
    );
}

#[test]
fn ui_tree_render_serializes_kind_props_and_children() {
    let values = run(r#"
local tree = ui.column({ gap = 4, onClick = function() end }, {
    ui.label({ text = "hello" }),
    ui.row({ align = "center" }, {
        ui.glyph({ name = "sparkles" })
    })
})
panel.render(tree)
"#);
    let tree = &find(&values, "panel_render")["tree"];
    assert_eq!(tree["kind"], "column");
    assert_eq!(tree["props"]["gap"], 4);
    assert!(tree["props"]["onClick"]["__call"].is_string());
    assert_eq!(tree["children"][0]["kind"], "label");
    assert_eq!(tree["children"][0]["props"]["text"], "hello");
    assert_eq!(tree["children"][1]["kind"], "row");
    assert_eq!(tree["children"][1]["children"][0]["kind"], "glyph");
    assert_eq!(
        tree["children"][1]["children"][0]["props"]["name"],
        "sparkles"
    );
}

#[test]
fn typed_actions_cover_widgets_and_host_helpers() {
    let values = run(r#"
barWidget.setText("42")
barWidget.setTooltip({ { key = "k", value = "v" } })
barWidget.render(ui.label({ text = "bar" }))
desktopWidget.render(ui.label({ text = "desk" }))
launcher.setResults("q", { { id = "one" } })
noctalia.layer.configure("osk", { output = "all" })
noctalia.copyToClipboard("clip")
noctalia.runAsync({ "echo", "hi" }, function(result) noctalia.log(result.stdout) end)
"#);
    assert_eq!(find(&values, "bar_text")["text"], "42");
    assert_eq!(find(&values, "bar_tooltip")["value"][0]["key"], "k");
    assert_eq!(find(&values, "bar_render")["tree"]["kind"], "label");
    assert_eq!(
        find(&values, "desktop_widget_render")["tree"]["kind"],
        "label"
    );
    assert_eq!(find(&values, "launcher_results")["rows"][0]["id"], "one");
    assert_eq!(find(&values, "layer_configure")["props"]["output"], "all");
    assert_eq!(
        find(&values, "host_call")["path"],
        json!(["copyToClipboard"])
    );
    let run = values
        .iter()
        .find(|value| value.get("path") == Some(&json!(["runAsync"])))
        .expect("run op");
    assert!(run["args"][1]["__host_callback"].is_string());
}

#[test]
fn unknown_globals_emit_host_calls_with_full_path() {
    let values = run(r#"
noctalia.unknownFutureApi({ mode = "fast" }, 7)
noctalia.osd.show("bell", "done", { progress = 0.5 })
shortcut.setActive("main", true)
"#);
    let unknown = find(&values, "host_call");
    assert_eq!(unknown["root"], "noctalia");
    assert_eq!(unknown["path"], json!(["unknownFutureApi"]));
    let shortcut = values
        .iter()
        .find(|value| {
            value.get("root").and_then(Value::as_str) == Some("shortcut")
        })
        .expect("shortcut op");
    assert_eq!(shortcut["path"], json!(["setActive"]));
    let osd = values
        .iter()
        .find(|value| value.get("path") == Some(&json!(["osd", "show"])))
        .expect("osd op");
    assert_eq!(osd["args"][2]["progress"], 0.5);
}

#[test]
fn top_local_state_survives_repeated_dispatch() {
    const SOURCES: &[(&str, &str)] = &[(
        "entry",
        r#"
local count = 0

function update()
    count = count + 1
    noctalia.log("count=" .. count)
end
"#,
    )];
    let ctx = context(empty_fixture("update"));
    let first = dispatch(&ctx, SOURCES).expect("first dispatch");
    let second = dispatch(&ctx, SOURCES).expect("second dispatch");

    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(
        serde_json::to_value(&first[0]).expect("serialize")["message"],
        "count=1"
    );
    assert_eq!(
        serde_json::to_value(&second[0]).expect("serialize")["message"],
        "count=2"
    );
}

#[test]
fn required_module_state_survives_repeated_dispatch() {
    let sources = [
        (
            "entry",
            r#"
local counter = require("./lib/counter.luau")

function update()
    counter.bump()
    noctalia.log("value=" .. counter.value())
end
"#,
        ),
        (
            "lib/counter.luau",
            r#"
local value = 0

return {
    bump = function() value = value + 1 end,
    value = function() return value end
}
"#,
        ),
    ];
    let ctx = context(empty_fixture("update"));
    let first = dispatch(&ctx, &sources).expect("first dispatch");
    let second = dispatch(&ctx, &sources).expect("second dispatch");

    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(
        serde_json::to_value(&first[0]).expect("serialize")["message"],
        "value=1"
    );
    assert_eq!(
        serde_json::to_value(&second[0]).expect("serialize")["message"],
        "value=2"
    );
}

#[test]
fn dispatch_uses_current_snapshot_and_returns_only_request_ops() {
    let source = r#"
function onConfigChanged(key, value)
    noctalia.log(noctalia.getConfig("name") .. ":" .. key .. ":" .. tostring(value))
end
"#;
    let mut first_fixture = empty_fixture("config_changed");
    first_fixture.config = json!({ "name": "first" });
    first_fixture.payload = json!({ "key": "name", "value": "one" });
    let first_ctx = context(first_fixture);

    let mut second_fixture = empty_fixture("config_changed");
    second_fixture.config = json!({ "name": "second" });
    second_fixture.payload = json!({ "key": "name", "value": "two" });
    let second_ctx = context(second_fixture);

    let first =
        dispatch(&first_ctx, &[("entry", source)]).expect("first dispatch");
    let second =
        dispatch(&second_ctx, &[("entry", source)]).expect("second dispatch");

    assert_eq!(first.len(), 1);
    assert_eq!(second.len(), 1);
    assert_eq!(
        serde_json::to_value(&first[0]).expect("serialize")["message"],
        "first:name:one"
    );
    assert_eq!(
        serde_json::to_value(&second[0]).expect("serialize")["message"],
        "second:name:two"
    );
}

#[test]
fn callback_mapping_covers_host_events() {
    assert_eq!(callback_for_event("unknown"), None);

    let host = Host::new(
        &context(Fixture {
            event: "update",
            payload: json!({ "args": [1, 2] }),
            config: json!({}),
            state: json!({}),
            host: json!({}),
        }),
        &[],
    );
    assert_eq!(
        host.snapshot
            .with_payload(|payload| callback_args(payload, "onClick")
                .iter()
                .map(|value| (*value).clone())
                .collect::<Vec<_>>()),
        vec![json!(1), json!(2)]
    );
    host.snapshot.update(&context(Fixture {
        event: "update",
        payload: json!({ "key": "name", "value": "Rust" }),
        config: json!({}),
        state: json!({}),
        host: json!({}),
    }));
    assert_eq!(
        host.snapshot.with_payload(|payload| callback_args(
            payload,
            "onConfigChanged"
        )
        .iter()
        .map(|value| (*value).clone())
        .collect::<Vec<_>>()),
        vec![json!("name"), json!("Rust")]
    );
    host.snapshot.update(&context(Fixture {
        event: "update",
        payload: json!({ "text": "query" }),
        config: json!({}),
        state: json!({}),
        host: json!({}),
    }));
    assert_eq!(
        host.snapshot
            .with_payload(|payload| callback_args(payload, "onQuery")
                .iter()
                .map(|value| (*value).clone())
                .collect::<Vec<_>>()),
        vec![json!("query")]
    );
}

#[test]
fn file_and_path_members_answer_with_the_fixture_shapes() {
    let dir = QueryDir::new();
    dir.queue(vec![
        json!(["/tmp/a.txt", "/tmp/b"]),
        json!({ "size": 3, "mtime": 10, "isDir": false }),
        json!("hello"),
        json!(true),
        json!(true),
    ]);
    let ctx = context_in(empty_fixture("update"), dir.path());
    let source = r#"
local entries, list_error = noctalia.listDir("/tmp")
assert(list_error == nil and entries[1] == "/tmp/a.txt")
local info, info_error = noctalia.fileInfo("/tmp/a.txt")
assert(info_error == nil and info.size == 3 and info.mtime == 10)
assert(info.isDir == false)
local text, read_error = noctalia.readFile("/tmp/a.txt")
assert(read_error == nil and text == "hello")
local written, write_error = noctalia.writeFile("/tmp/b.txt", text .. "!")
assert(written == true and write_error == nil)
assert(noctalia.fileExists("/tmp/a.txt") == true)
assert(type(noctalia.mkdirAll) == "function")
assert(type(noctalia.removeFile) == "function")
assert(type(noctalia.renameFile) == "function")
"#;
    let values = dispatch(&ctx, &[("entry", source)])
        .expect("dispatch")
        .into_iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect::<Vec<_>>();
    let query = |path: Value| {
        values
            .iter()
            .find(|value| value["op"] == "query" && value["path"] == path)
            .unwrap_or_else(|| panic!("missing query {path}: {values:?}"))
    };
    assert_eq!(query(json!(["listDir"]))["args"][0], "/tmp");
    assert_eq!(query(json!(["fileInfo"]))["args"][0], "/tmp/a.txt");
    assert_eq!(query(json!(["readFile"]))["args"][0], "/tmp/a.txt");
    assert_eq!(
        query(json!(["writeFile"]))["args"],
        json!(["/tmp/b.txt", "hello!"])
    );
    assert_eq!(query(json!(["fileExists"]))["args"][0], "/tmp/a.txt");
}

const BRIDGE_STUBS: &str = r#"
local on_line_sink = nil
local fail_next_write = false
noctalia.mkdirAll = function() return true end
noctalia.runStream = function(_, on_line)
  on_line_sink = on_line
  on_line('{"control":"ready","boot":"test","spool":"/spool"}')
  return true
end
noctalia.writeFile = function(_, contents)
  if fail_next_write then
    fail_next_write = false
    return false, "bridge down"
  end
  noctalia.log(contents)
  return true
end
noctalia.renameFile = function() return true end
"#;

fn bridge_requests_from(body: &str) -> Vec<Value> {
    let bridge = noctalia_rs::bridge::SOURCE
        .replace("{{HELPER}}", "helper")
        .replace("{{PREFIX}}", "prefix");
    let source = format!(
        "{BRIDGE_STUBS}\nlocal bridge = (function()\n{bridge}\nend)()\n\
         bridge.setup(\"service\", {{\"name\"}})\n\
         function update()\n{body}end\n"
    );
    let ctx = context(Fixture {
        event: "update",
        payload: json!({}),
        config: json!({ "name": "bench" }),
        state: json!({}),
        host: json!({
            "now_ms": 1_700_000_000_i64,
            "setting": { "shell.time_format": "time" },
            "colors": { "primary": "#fff" },
        }),
    });
    let ops = dispatch(&ctx, &[("entry", source.as_str())]).expect("dispatch");
    let values = ops
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize op"))
        .collect::<Vec<_>>();
    values
        .iter()
        .filter(|value| value.get("op").and_then(Value::as_str) == Some("log"))
        .filter_map(|value| value.get("message").and_then(Value::as_str))
        .filter_map(|message| serde_json::from_str::<Value>(message).ok())
        .collect()
}

fn bridge_requests(events: &[&str]) -> Vec<Value> {
    let body = events
        .iter()
        .map(|event| format!("  bridge.call(\"{event}\", {{}})\n"))
        .collect::<String>();
    bridge_requests_from(&body)
}

#[test]
fn bridge_timers_fire_materialized_callbacks_on_the_next_event() {
    let bridge = noctalia_rs::bridge::SOURCE
        .replace("{{HELPER}}", "helper")
        .replace("{{PREFIX}}", "prefix");
    let source = format!(
        "{BRIDGE_STUBS}\n\
         local clock = 1000\n\
         noctalia.nowMs = function() return clock end\n\
         local bridge = (function()\n{bridge}\nend)()\n\
         bridge.setup(\"service\", {{\"name\"}})\n\
         on_line_sink('{{\"op\":\"timer_start\",\"handle\":1,\"ms\":500,\"callback\":{{\"__host_callback\":\"late\"}},\"recurring\":false}}')\n\
         clock = 2000\n\
         bridge.call(\"update\", {{}})\n"
    );
    let ctx = context(Fixture {
        event: "update",
        payload: json!({}),
        config: json!({ "name": "bench" }),
        state: json!({}),
        host: json!({
            "now_ms": 1_700_000_000_i64,
            "setting": { "shell.time_format": "time" },
            "colors": { "primary": "#fff" },
        }),
    });
    let values = dispatch(&ctx, &[("entry", source.as_str())])
        .expect("bridge timer dispatch")
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize op"))
        .collect::<Vec<_>>();
    let requests = values
        .iter()
        .filter(|value| value.get("op").and_then(Value::as_str) == Some("log"))
        .filter_map(|value| value.get("message").and_then(Value::as_str))
        .filter_map(|message| serde_json::from_str::<Value>(message).ok())
        .collect::<Vec<Value>>();
    let callback = requests
        .iter()
        .find(|request| request["event"] == json!("host_callback"))
        .expect("timer callback request");
    assert_eq!(callback["payload"]["id"], json!("late"));
}

#[test]
fn bridge_cancellation_uses_the_handle_from_the_native_op() {
    let requests = bridge_requests_from(
        "  local clock = 1000\n\
         noctalia.nowMs = function() return clock end\n\
         on_line_sink('{\"op\":\"timer_start\",\"handle\":11,\"ms\":0,\"callback\":{\"__host_callback\":\"one\"},\"recurring\":false}')\n\
         on_line_sink('{\"op\":\"timer_start\",\"handle\":21,\"ms\":500,\"callback\":{\"__host_callback\":\"two\"},\"recurring\":false}')\n\
         on_line_sink('{\"op\":\"timer_cancel\",\"handle\":11}')\n\
         clock = 2000\n\
         bridge.call(\"update\", {})\n",
    );
    let ids = requests
        .iter()
        .filter(|request| request["event"] == json!("host_callback"))
        .map(|request| request["payload"]["id"].clone())
        .collect::<Vec<_>>();
    assert_eq!(ids, [json!("two")], "{requests:?}");
}

#[test]
fn bridge_skips_a_later_due_timer_cancelled_by_an_earlier_callback() {
    let requests = bridge_requests_from(
        "  local clock = 1000\n\
         noctalia.nowMs = function() return clock end\n\
         local original_write = noctalia.writeFile\n\
         noctalia.writeFile = function(path, contents)\n\
           on_line_sink('{\"op\":\"timer_cancel\",\"handle\":2}')\n\
           return original_write(path, contents)\n\
         end\n\
         on_line_sink('{\"op\":\"timer_start\",\"handle\":1,\"ms\":0,\"callback\":{\"__host_callback\":\"one\"},\"recurring\":false}')\n\
         on_line_sink('{\"op\":\"timer_start\",\"handle\":2,\"ms\":0,\"callback\":{\"__host_callback\":\"two\"},\"recurring\":false}')\n\
         clock = 2000\n\
         bridge.call(\"update\", {})\n",
    );
    let ids = requests
        .iter()
        .filter(|request| request["event"] == json!("host_callback"))
        .map(|request| request["payload"]["id"].clone())
        .collect::<Vec<_>>();
    assert_eq!(ids, [json!("one")], "{requests:?}");
}

#[test]
fn bridge_drops_timers_when_the_helper_reboots() {
    let requests = bridge_requests_from(
        "  local clock = 1000\n\
         noctalia.nowMs = function() return clock end\n\
         on_line_sink('{\"op\":\"timer_start\",\"handle\":1,\"ms\":500,\"callback\":{\"__host_callback\":\"stale\"},\"recurring\":false}')\n\
         on_line_sink('{\"control\":\"ready\",\"boot\":\"second\",\"spool\":\"/spool\"}')\n\
         clock = 2000\n\
         bridge.call(\"update\", {})\n",
    );
    let ids = requests
        .iter()
        .filter(|request| request["event"] == json!("host_callback"))
        .map(|request| request["payload"]["id"].clone())
        .collect::<Vec<_>>();
    assert!(ids.is_empty(), "{requests:?}");
}

#[test]
fn bridged_requests_resend_the_fixed_host_only_when_it_changes() {
    let requests = bridge_requests(&["render", "render"]);
    assert_eq!(requests.len(), 2, "{requests:?}");

    let first = &requests[0];
    let second = &requests[1];
    assert_eq!(first["event"], json!("render"));
    assert_eq!(
        first["host_fixed"]["setting"]["shell.time_format"],
        json!("time")
    );
    assert_eq!(first["host_fixed"]["colors"]["primary"], json!("#fff"));
    assert_eq!(first["host"]["now_ms"], json!(1_700_000_000_i64));

    assert_eq!(second["event"], json!("render"));
    assert!(second.get("host_fixed").is_none(), "{second}");
    assert_eq!(second["host"]["now_ms"], json!(1_700_000_000_i64));
    assert!(second["host"].get("setting").is_none());
}

#[test]
fn bridged_requests_resend_the_fixed_host_after_a_failed_write() {
    let requests = bridge_requests_from(
        "  fail_next_write = true\n\
         bridge.call(\"render\", {})\n\
         bridge.call(\"render\", {})\n",
    );
    assert_eq!(requests.len(), 1, "{requests:?}");
    assert!(
        requests[0].get("host_fixed").is_some(),
        "a request whose write failed never reached the helper: {}",
        requests[0]
    );
}

#[test]
fn bridged_requests_resend_the_fixed_host_after_a_rejected_request() {
    let requests = bridge_requests_from(
        "  bridge.call(\"render\", {})\n\
         on_line_sink('{\"control\":\"error\",\"message\":\"rejected\"}')\n\
         bridge.call(\"render\", {})\n",
    );
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert!(requests[0].get("host_fixed").is_some());
    assert!(
        requests[1].get("host_fixed").is_some(),
        "a rejected request must send the fixed host again: {}",
        requests[1]
    );
}

const OFFICIAL_CALLBACKS: &str =
    include_str!("../../lib/tests/fixtures/callbacks.txt");

struct QueryDir(PathBuf);

impl QueryDir {
    fn new() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("time")
            .as_nanos();
        let root = std::env::temp_dir().join(format!("noctalia-query-{nanos}"));
        fs::create_dir_all(root.join(".noctalia-rs/spool")).expect("spool");
        fs::create_dir_all(root.join(".noctalia-rs/query")).expect("query");
        Self(root)
    }

    fn path(&self) -> &PathBuf {
        &self.0
    }

    fn respond(&self, id: &str, value: Value) {
        let body = json!({ "ok": true, "value": value });
        let path = self.0.join(".noctalia-rs/query").join(format!("{id}.json"));
        fs::write(path, body.to_string()).expect("response");
    }

    /// Answers the first queries in order, for a script that calls more than
    /// one host member.
    fn queue(&self, values: Vec<Value>) {
        for (index, value) in values.into_iter().enumerate() {
            self.respond(&format!("noctalia_rs_luau_{}", index + 1), value);
        }
    }
}

impl Drop for QueryDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn context_in(fixture: Fixture<'_>, dir: &Path) -> Context {
    let mut ctx = context(fixture);
    ctx.data_dir = dir.to_path_buf();
    ctx
}

#[test]
fn registry_members_are_reachable_in_the_embedded_runtime() {
    use std::fmt::Write as _;
    let mut source = String::new();
    for member in api::members() {
        let mut path = member.root.to_owned();
        for part in member.name.split('.') {
            path.push_str("[\"");
            path.push_str(part);
            path.push_str("\"]");
        }
        let kind = match member.kind {
            api::MemberKind::Namespace => "table",
            _ => "function",
        };
        let label = format!("{}.{}", member.root, member.name);
        let _ =
            writeln!(source, "assert(type({path}) == \"{kind}\", \"{label}\")");
    }
    let ctx = context(empty_fixture("update"));
    dispatch(&ctx, &[("entry", source.as_str())]).expect("dispatch");
}

#[test]
fn official_callbacks_have_runtime_mappings() {
    for line in OFFICIAL_CALLBACKS
        .lines()
        .filter(|line| !line.starts_with('#'))
    {
        let parts: Vec<_> = line.split_whitespace().collect();
        let (event, function, arity) = (parts[0], parts[1], parts[2]);
        assert_eq!(
            callback_for_event(event),
            Some(function),
            "{event} has no runtime mapping"
        );
        assert!(arity.parse::<usize>().expect("arity") <= 3);
    }

    let host = Host::new(
        &context(Fixture {
            event: "key",
            payload: json!({
                "chord": "space",
                "pressed": true,
                "repeated": true
            }),
            config: json!({}),
            state: json!({}),
            host: json!({}),
        }),
        &[],
    );
    assert_eq!(
        host.snapshot
            .with_payload(|payload| callback_args(payload, "onKey")
                .iter()
                .map(|value| (*value).clone())
                .collect::<Vec<_>>()),
        vec![json!("space"), json!(true), json!(true)]
    );

    let host = Host::new(
        &context(Fixture {
            event: "audio_spectrum",
            payload: json!({ "values_csv": "1,2", "state_csv": "ok" }),
            config: json!({}),
            state: json!({}),
            host: json!({}),
        }),
        &[],
    );
    assert_eq!(
        host.snapshot.with_payload(|payload| callback_args(
            payload,
            "onAudioSpectrum"
        )
        .iter()
        .map(|value| (*value).clone())
        .collect::<Vec<_>>()),
        vec![json!("1,2"), json!("ok")]
    );
}

#[test]
fn http_stream_handle_forwards_stop() {
    let dir = QueryDir::new();
    for id in 1..=5 {
        dir.respond(&format!("noctalia_rs_luau_{id}"), json!("stream-1"));
    }
    let ctx = context_in(empty_fixture("update"), dir.path());
    let source = r#"
local handle = noctalia.httpStream({}, function() end, function() end)
assert(type(handle) == "table")
assert(type(handle.stop) == "function")
handle.stop()
"#;
    let values = dispatch(&ctx, &[("entry", source)])
        .expect("dispatch")
        .into_iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect::<Vec<_>>();
    let query = find(&values, "query");
    assert_eq!(query["path"], json!(["httpStream"]));
    let stop = find(&values, "host_call");
    assert_eq!(stop["root"], "__noctalia_rs");
    assert_eq!(stop["path"], json!(["httpStreamStop"]));
    assert_eq!(stop["args"][0], "stream-1");
}

#[test]
fn typed_wrappers_keep_every_argument() {
    let values = run(r#"
noctalia.notify("T", "B", {
  actions = { { id = "open", label = "Open" } },
  onAction = "onAction",
  context = "file",
})
noctalia.notifyError("E", nil, { onAction = "onError" })
noctalia.copyToClipboard("uri", "text/uri-list")
noctalia.runAsync({ "echo", "hi" }, function() end, 250)
noctalia.setWallpaper("DP-1", "/wall.png")
noctalia.revealPath("/file")
noctalia.runInTerminal("htop")
"#);
    let notice = find(&values, "notify");
    assert_eq!(notice["options"]["actions"][0]["id"], "open");
    assert_eq!(notice["options"]["onAction"], "onAction");
    assert_eq!(notice["options"]["context"], "file");
    assert_eq!(
        find(&values, "notify_error")["options"]["onAction"],
        "onError"
    );
    let copy = values
        .iter()
        .find(|value| value["path"] == json!(["copyToClipboard"]))
        .expect("copy op");
    assert_eq!(copy["args"][1], "text/uri-list");
    let run = values
        .iter()
        .find(|value| value["path"] == json!(["runAsync"]))
        .expect("run op");
    assert_eq!(run["args"][2].as_f64(), Some(250.0));
    let wallpaper = values
        .iter()
        .find(|value| value["path"] == json!(["setWallpaper"]))
        .expect("wallpaper op");
    assert_eq!(wallpaper["args"], json!(["DP-1", "/wall.png"]));
    assert!(
        values
            .iter()
            .any(|value| value["path"] == json!(["revealPath"]))
    );
    assert!(
        values
            .iter()
            .any(|value| value["path"] == json!(["runInTerminal"]))
    );
}

#[test]
fn host_callback_invokes_the_registered_function() {
    const SOURCE: &str = r#"
noctalia.http({ url = "https://example.invalid/" }, function(response)
    noctalia.log(response.body)
end)
"#;
    let ctx = context(empty_fixture("update"));
    let ops = dispatch(&ctx, &[("entry", SOURCE)]).expect("first dispatch");
    let value = serde_json::to_value(&ops[0]).expect("serialize");
    let id = value["args"][1]["__host_callback"]
        .as_str()
        .expect("callback id");

    let mut callback = empty_fixture("host_callback");
    callback.payload = json!({ "id": id, "args": [{ "body": "ok" }] });
    let ctx = context(callback);
    let ops = dispatch(&ctx, &[("entry", SOURCE)]).expect("callback dispatch");
    assert_eq!(ops.len(), 1);
    assert_eq!(
        serde_json::to_value(&ops[0]).expect("serialize")["message"],
        "ok"
    );
}

#[test]
fn named_host_callbacks_reach_the_script_handler() {
    const SOURCE: &str = r#"
function update()
  noctalia.runStream({ "tail", "-f" }, { __host_callback = "watch" })
end
function onHostCallback(payload)
  if payload.id == "watch" then
    noctalia.log(payload.args[1])
  end
end
"#;
    let ctx = context(empty_fixture("update"));
    let ops = dispatch(&ctx, &[("entry", SOURCE)]).expect("first dispatch");
    let value = serde_json::to_value(&ops[0]).expect("serialize");
    assert_eq!(value["path"], json!(["runStream"]));
    assert_eq!(value["args"][1]["__host_callback"], "watch");

    let mut callback = empty_fixture("host_callback");
    callback.payload = json!({ "id": "watch", "args": ["line"] });
    let ctx = context(callback);
    let ops = dispatch(&ctx, &[("entry", SOURCE)]).expect("callback dispatch");
    let log = serde_json::to_value(&ops[0]).expect("serialize");
    assert_eq!(log["op"], "log");
    assert_eq!(log["message"], "line");
}

fn strict_error(source: &str) -> String {
    let ctx = context(empty_fixture("update"));
    dispatch_strict(&ctx, &[("entry", source)])
        .expect_err("strict dispatch fails")
        .to_string()
}

#[test]
fn strict_emit_rejects_a_marker_table_where_a_function_is_required() {
    let error = strict_error(
        r#"
noctalia.http({ url = "https://example.invalid/" }, { __host_callback = "onResponse" })
"#,
    );
    assert!(error.contains("API 57 takes a function"), "{error}");
}

#[test]
fn strict_emit_rejects_a_marker_table_on_a_generic_member() {
    let error = strict_error(
        r#"
noctalia.idle.watch("idle", { __host_callback = "onIdle" })
"#,
    );
    assert!(error.contains("marker table"), "{error}");
}

#[test]
fn strict_emit_rejects_on_host_callback() {
    let error = strict_error(
        r#"
function onHostCallback(payload)
  noctalia.log(payload.id)
end
"#,
    );
    assert!(error.contains("onHostCallback"), "{error}");
}

#[test]
fn auto_keeps_accepting_marker_tables() {
    let values = run(r#"
noctalia.runStream({ "tail", "-f" }, { __host_callback = "watch" })
"#);
    let stream = find(&values, "host_call");
    assert_eq!(stream["args"][1]["__host_callback"], "watch");
}

#[test]
fn strict_accepts_a_real_closure_and_the_later_event_reaches_it() {
    const SOURCE: &str = r#"
noctalia.http({ url = "https://example.invalid/" }, function(response)
    noctalia.log(response.body)
end)
"#;
    let ctx = context(empty_fixture("update"));
    let ops =
        dispatch_strict(&ctx, &[("entry", SOURCE)]).expect("strict dispatch");
    let value = serde_json::to_value(&ops[0]).expect("serialize");
    let id = value["args"][1]["__host_callback"]
        .as_str()
        .expect("callback id")
        .to_owned();

    let mut callback = empty_fixture("host_callback");
    callback.payload = json!({ "id": id, "args": [{ "body": "later" }] });
    let ctx = context(callback);
    let ops =
        dispatch_strict(&ctx, &[("entry", SOURCE)]).expect("callback dispatch");
    let log = serde_json::to_value(&ops[0]).expect("serialize");
    assert_eq!(log["op"], "log");
    assert_eq!(log["message"], "later");
}

#[test]
fn strict_response_registry_serves_read_and_remove() {
    const SOURCE: &str = r#"
local path = "/data/entry/reply.json"
assert(noctalia.writeFile(path, "{\"ok\":true}"))
local text = noctalia.readFile(path)
assert(text == "{\"ok\":true}", tostring(text))
assert(noctalia.removeFile(path))
assert(noctalia.readFile(path) == nil)
"#;
    let ctx = context(empty_fixture("update"));
    dispatch_strict(&ctx, &[("entry", SOURCE)]).expect("strict dispatch");
}

#[test]
fn auto_does_not_use_the_strict_response_registry() {
    const SOURCE: &str = r#"
local path = "/data/entry/reply.json"
local ok = noctalia.writeFile(path, "body")
assert(ok == nil, tostring(ok))
assert(noctalia.readFile(path) == nil)
"#;
    let ctx = context(empty_fixture("update"));
    dispatch(&ctx, &[("entry", SOURCE)]).expect("auto dispatch");
}

#[test]
fn http_reports_offline_mode_and_emits_no_request() {
    let mut fixture = empty_fixture("update");
    fixture.host = json!({ "setting": { "shell.offline_mode": true } });
    let ctx = context(fixture);
    let ops = dispatch_strict(
        &ctx,
        &[(
            "entry",
            r#"assert(noctalia.http({ url = "https://example.invalid/" }, function() end) == false)"#,
        )],
    )
    .expect("strict dispatch");
    assert!(ops.is_empty(), "{ops:?}");
}

#[test]
fn run_start_rejects_a_command_it_cannot_describe() {
    let ctx = context(empty_fixture("update"));
    let ops = dispatch_strict(
        &ctx,
        &[(
            "entry",
            r#"
assert(noctalia.runAsync({}) == false)
assert(noctalia.runAsync({ "echo", 3 }) == false)
assert(noctalia.runStream("", function() end) == false)
"#,
        )],
    )
    .expect("strict dispatch");
    assert!(ops.is_empty(), "{ops:?}");
}

#[test]
fn strict_response_registry_handles_rename_and_file_exists() {
    const SOURCE: &str = r#"
local from = "/data/entry/a.json"
local to = "/data/entry/b.json"
assert(noctalia.writeFile(from, "body"))
assert(noctalia.fileExists(to) == nil)
assert(noctalia.renameFile(from, to))
assert(noctalia.fileExists(to) == true)
assert(noctalia.readFile(from) == nil)
assert(noctalia.readFile(to) == "body")
"#;
    let ctx = context(empty_fixture("update"));
    dispatch_strict(&ctx, &[("entry", SOURCE)]).expect("strict dispatch");
}

#[test]
fn auto_keeps_http_and_run_calls_unchanged() {
    let mut fixture = empty_fixture("update");
    fixture.host = json!({ "setting": { "shell.offline_mode": true } });
    let ctx = context(fixture);
    let ops = dispatch(
        &ctx,
        &[(
            "entry",
            r#"
assert(noctalia.http({ url = "https://example.invalid/" }, function() end) == true)
assert(noctalia.runAsync({}) == true)
assert(noctalia.runStream("", function() end) == true)
"#,
        )],
    )
    .expect("dispatch");
    assert_eq!(ops.len(), 3, "{ops:?}");
}

#[test]
fn strict_write_file_forwards_when_a_host_is_attached() {
    let dir = QueryDir::new();
    dir.respond("noctalia_rs_luau_1", json!(true));
    let ctx = context_in(empty_fixture("update"), dir.path());
    let ops = dispatch_strict(
        &ctx,
        &[(
            "entry",
            r#"
assert(noctalia.writeFile("/sys/led", "1") == true)
assert(noctalia.readFile("/sys/led") == nil)
"#,
        )],
    )
    .expect("strict dispatch");
    let values = ops
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect::<Vec<_>>();
    let query = values
        .iter()
        .find(|value| value["op"] == json!("query"))
        .expect("write query");
    assert_eq!(query["path"], json!(["writeFile"]));
}

// The fixed host snapshot travels with a request exactly when it has not
// been delivered successfully since the last rejection. Failed writes and
// helper error lines reset delivery. Verified over arbitrary step
// sequences against a model of the bridge state machine.
proptest::proptest! {
    #![proptest_config(proptest::test_runner::Config::with_cases(64))]

    #[test]
    fn fixed_host_delivery_matches_the_model(
        steps in proptest::collection::vec(
            proptest::sample::select(vec!["call", "fail", "error"]),
            1..9,
        ),
    ) {
        let mut body = String::new();
        for step in &steps {
            match *step {
                "call" => body.push_str("  bridge.call(\"render\", {})\n"),
                "fail" => body.push_str("  fail_next_write = true\n"),
                _ => body.push_str("  on_line_sink('{\"control\":\"error\",\"message\":\"rejected\"}')\n"),
            }
        }
        // Dispatch caches runtimes by entry, data dir, and source identity,
        // and other tests run in parallel against the same defaults. Each
        // case gets its own entry and data dir so no runtime is shared.
        static CASE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let case = CASE.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let requests = {
            let bridge = noctalia_rs::bridge::SOURCE
                .replace("{{HELPER}}", "helper")
                .replace("{{PREFIX}}", "prefix");
            let source = format!(
                "{BRIDGE_STUBS}\nlocal bridge = (function()\n{bridge}\nend)()\n\
                 bridge.setup(\"service\", {{\"name\"}})\n\
                 function update()\n{body}end\n"
            );
            let entry = format!("entry{case}");
            let ctx = Context::new(
                Parts {
                    entry: entry.clone(),
                    event: "update".to_owned(),
                    payload: json!({}),
                    config: json!({ "name": "bench" }),
                    state: json!({}),
                    host: json!({
                        "now_ms": 1_700_000_000_i64,
                        "setting": { "shell.time_format": "time" },
                        "colors": { "primary": "#fff" },
                    }),
                    data_dir: PathBuf::from(format!("/tmp/noctalia-prop-{case}")),
                },
                json!({}),
            );
            let ops = dispatch(&ctx, &[(&entry, source.as_str())]).expect("dispatch");
            ops.iter()
                .map(|op| serde_json::to_value(op).expect("serialize op"))
                .collect::<Vec<_>>()
                .iter()
                .filter(|value| value.get("op").and_then(Value::as_str) == Some("log"))
                .filter_map(|value| value.get("message").and_then(Value::as_str))
                .filter_map(|message| serde_json::from_str::<Value>(message).ok())
                .collect::<Vec<_>>()
        };
                // Model the bridge: a successful write that carried the fixed host
        // marks it delivered. A failed write never marks it. An error line
        // from the helper marks it undelivered again.
        let mut delivered = false;
        let mut fail_armed = false;
        let mut expected: Vec<bool> = Vec::new();
        for step in &steps {
            match *step {
                "call" => {
                    if fail_armed {
                        fail_armed = false;
                    } else {
                        expected.push(!delivered);
                        delivered = true;
                    }
                }
                "fail" => fail_armed = true,
                _ => delivered = false,
            }
        }
        let actual: Vec<bool> = requests
            .iter()
            .map(|request| request.get("host_fixed").is_some())
            .collect();
        assert_eq!(actual, expected, "steps: {steps:?}");
    }
}

#[test]
fn generated_json_pretty_helper_matches_serde_json_pretty() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&json!({ "a": 1 }))?;
    Ok(vec![Op::log(text)])
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    let compiled = noctalia_rs_compiler::compile(
        &source,
        &noctalia_rs_compiler::Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: noctalia_rs_compiler::EntryKind::Widget,
            strings: &[],
            settings: &[],
            module: "main",
            modules: &[],
            native: noctalia_rs_compiler::NativeMode::Deny,
            strict: Some(noctalia_rs_compiler::StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            }),
        },
    )
    .expect("strict compile");
    let generated = &compiled.source;
    let start = generated
        .find("local function __pure_json_pretty_render")
        .expect("generated pretty helper");
    let wrapper = start
        + generated[start..]
            .find("local function __pure_json_pretty(")
            .expect("generated pretty wrapper");
    let end = wrapper
        + generated[wrapper..]
            .find("\nend\n")
            .expect("generated pretty helper end")
        + 5;
    let helper = &generated[start..end];

    let script = format!(
        r#"{helper}
local function show(__label, __value)
  local __text, __err = __pure_json_pretty(__value)
  noctalia.log(__label .. "=" .. tostring(__text) .. "|" .. tostring(__err))
end
show("nested", {{ b = {{ 1, 2.5, true }}, a = "x" }})
show("emptyobj", {{}})
show("emptyarr", setmetatable({{}}, {{ __noctalia_array = true }}))
show("empties", {{ arr = setmetatable({{}}, {{ __noctalia_array = true }}), obj = {{}}, s = "" }})
show("escapes", {{ s = "quote \" backslash \\ newline \n tab \t ctrl \1" }})
show("unicode", "héllo → 😀")
show("floats", {{ 1.5, -0.25, 0.1, 1e100, 123456789.25 }})
show("scalarstr", "plain")
show("scalenum", 42)
show("null", nil)
local __hole_text, __hole_err = __pure_json_pretty({{ [1] = "a", [3] = "c" }})
noctalia.log("hole=" .. tostring(__hole_text) .. "|" .. tostring(__hole_err))
"#
    );
    let values = run(&script);
    let mut cases: std::collections::BTreeMap<&str, &str> =
        std::collections::BTreeMap::new();
    for value in &values {
        if value["op"] == "log" {
            let message = value["message"].as_str().expect("log message");
            let (label, rest) = message.split_once('=').expect("case label");
            let (text, err) = rest.rsplit_once('|').expect("case result");
            if label == "hole" {
                assert_eq!(text, "nil", "{message}");
                assert_ne!(err, "nil", "{message}");
                continue;
            }
            assert_eq!(err, "nil", "{label} failed: {message}");
            cases.insert(label, text);
        }
    }
    let pretty =
        |value: &Value| serde_json::to_string_pretty(value).expect("pretty");
    assert_eq!(
        cases["nested"],
        pretty(&json!({ "a": "x", "b": [1, 2.5, true] }))
    );
    assert_eq!(cases["emptyobj"], pretty(&json!({})));
    assert_eq!(cases["emptyarr"], pretty(&json!([])));
    assert_eq!(
        cases["empties"],
        pretty(&json!({ "arr": [], "obj": {}, "s": "" }))
    );
    assert_eq!(
        cases["escapes"],
        pretty(
            &json!({ "s": "quote \" backslash \\ newline \n tab \t ctrl \u{1}" })
        )
    );
    assert_eq!(cases["unicode"], pretty(&json!("héllo → 😀")));
    assert_eq!(
        cases["floats"],
        pretty(&json!([1.5, -0.25, 0.1, 1e100, 123456789.25]))
    );
    assert_eq!(cases["scalarstr"], pretty(&json!("plain")));
    assert_eq!(cases["scalenum"], pretty(&json!(42)));
    assert_eq!(cases["null"], pretty(&Value::Null));
}

#[test]
fn strict_guarded_option_stores_encode_like_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut ops = Vec::new();
    if maybe.is_some() {
        let list = vec![json!(maybe)];
        ops.push(Op::log(serde_json::to_string(&list)?));
        let arr = json!([maybe]);
        ops.push(Op::log(serde_json::to_string(&arr)?));
        let mut pushed = Vec::new();
        pushed.push(json!(maybe));
        ops.push(Op::log(serde_json::to_string(&pushed)?));
        let mut map = serde_json::Map::new();
        map.insert("k".to_owned(), json!(maybe));
        ops.push(Op::log(serde_json::to_string(&map)?));
        let mut idx = json!({});
        idx["k"] = json!(maybe);
        ops.push(Op::log(serde_json::to_string(&idx)?));
    }
    Ok(ops)
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    let compiled = noctalia_rs_compiler::compile(
        &source,
        &noctalia_rs_compiler::Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: noctalia_rs_compiler::EntryKind::Widget,
            strings: &[],
            settings: &[],
            module: "main",
            modules: &[],
            native: noctalia_rs_compiler::NativeMode::Deny,
            strict: Some(noctalia_rs_compiler::StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            }),
        },
    )
    .expect("strict compile");
    let ctx = context(empty_fixture("update"));
    let ops = dispatch_strict(&ctx, &[("entry", &compiled.source)])
        .expect("strict dispatch");
    let messages: Vec<String> = ops
        .iter()
        .filter_map(|op| {
            let value = serde_json::to_value(op).expect("serialize op");
            (value["op"] == "log").then(|| {
                value["message"].as_str().expect("log message").to_owned()
            })
        })
        .collect();
    let messages: Vec<String> = messages.into_iter().take(5).collect();
    let array = serde_json::to_string(&json!(["a"])).expect("rust json");
    let object = serde_json::to_string(&json!({"k": "a"})).expect("rust json");
    assert_eq!(
        messages,
        vec![array.clone(), array.clone(), array, object.clone(), object],
        "generated:\n{}",
        compiled.source
    );
}

#[test]
fn strict_lock_guard_field_stores_encode_like_rust() {
    let handler = r#"
use std::sync::Mutex;
struct Inner { active: bool }
struct S { name: String, inner: Inner, count: i64 }
static LOCK: Mutex<S> = Mutex::new(S {
    name: "a".to_owned(),
    inner: Inner { active: true },
    count: 7,
});
fn render(state: &S, ops: &mut Vec<Op>) {
    let inner = &state.inner;
    let mut pushed = Vec::new();
    pushed.push(state.count);
    ops.push(Op::log(serde_json::to_string(&pushed).unwrap_or_default()));
    let arr = json!([state.name.clone()]);
    ops.push(Op::log(serde_json::to_string(&arr).unwrap_or_default()));
    let mut map = serde_json::Map::new();
    map.insert("k".to_owned(), json!(inner.active));
    ops.push(Op::log(serde_json::to_string(&map).unwrap_or_default()));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let list = vec![json!(guard.name.clone())];
    let mut ops = Vec::new();
    ops.push(Op::log(serde_json::to_string(&list)?));
    render(&guard, &mut ops);
    let mut idx = json!({});
    idx["k"] = json!(LOCK.lock().unwrap().name.clone());
    ops.push(Op::log(serde_json::to_string(&idx)?));
    Ok(ops)
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    let compiled = noctalia_rs_compiler::compile(
        &source,
        &noctalia_rs_compiler::Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: noctalia_rs_compiler::EntryKind::Widget,
            strings: &[],
            settings: &[],
            module: "main",
            modules: &[],
            native: noctalia_rs_compiler::NativeMode::Deny,
            strict: Some(noctalia_rs_compiler::StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            }),
        },
    )
    .expect("strict compile");
    let ctx = context(empty_fixture("update"));
    let ops = dispatch_strict(&ctx, &[("entry", &compiled.source)])
        .expect("strict dispatch");
    let messages: Vec<String> = ops
        .iter()
        .filter_map(|op| {
            let value = serde_json::to_value(op).expect("serialize op");
            (value["op"] == "log").then(|| {
                value["message"].as_str().expect("log message").to_owned()
            })
        })
        .collect();
    let messages: Vec<String> = messages.into_iter().take(5).collect();
    let array = serde_json::to_string(&json!(["a"])).expect("rust json");
    let counts = serde_json::to_string(&json!([7])).expect("rust json");
    let flag = serde_json::to_string(&json!({"k": true})).expect("rust json");
    let object = serde_json::to_string(&json!({"k": "a"})).expect("rust json");
    assert_eq!(
        messages,
        vec![array.clone(), counts, array, flag, object],
        "generated:\n{}",
        compiled.source
    );
}
