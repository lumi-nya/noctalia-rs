//! Contract checks for the strict Luau emitter.
//!
//! Strict emit has no bridge and no helper, so it must pass real closures
//! where plugin API 57 takes a function, must not define `onHostCallback`, and
//! must resolve host members against the plugin API table.

use std::path::PathBuf;

use noctalia_rs::Context;
use noctalia_rs::compat::Parts;
use noctalia_rs_compiler::strict::groups;
use noctalia_rs_compiler::{
    EntryKind, NativeMode, Options, StrictOptions, compile,
};
use serde_json::{Value, json};

const CONFIG: &str = "local CONFIG = {}\n";
const TRANSLATIONS: &str = "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n";

fn contract_options<'a>(
    kind: EntryKind,
    strict: bool,
    assets: &'a [(&'a str, u32)],
) -> Options<'a> {
    Options {
        handler: "handler",
        entry: "strict",
        state_key: "strict.state",
        kind,
        strings: &[],
        settings: &[],
        module: "main",
        modules: &[],
        native: if strict {
            NativeMode::Deny
        } else {
            NativeMode::Allow
        },
        strict: strict.then_some(StrictOptions {
            config: CONFIG,
            translations: TRANSLATIONS,
            assets,
        }),
    }
}

fn compile_contract(
    handler: &str,
    kind: EntryKind,
    strict: bool,
) -> noctalia_rs_compiler::Compiled {
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::{{Value, json}};\n\n{handler}\n"
    );
    let assets: Vec<(&str, u32)> = Vec::new();
    compile(&source, &contract_options(kind, strict, &assets)).expect("compile")
}

fn strict_source(handler: &str, kind: EntryKind) -> String {
    compile_contract(handler, kind, true).source
}

fn assert_strict_contract(source: &str) {
    for forbidden in [
        "__host_callback",
        "__call =",
        "onHostCallback",
        "bridge.luau",
        "lib/bridge",
        "__noctalia_rs",
    ] {
        assert!(
            !source.contains(forbidden),
            "strict emit contains `{forbidden}`:\n{source}"
        );
    }
}

fn context(event: &str, payload: Value) -> Context {
    Context::new(
        Parts {
            entry: "strict".to_owned(),
            event: event.to_owned(),
            payload,
            config: json!({}),
            state: json!({}),
            host: json!({}),
            data_dir: PathBuf::from("/tmp/noctalia-strict-contract"),
        },
        json!({}),
    )
}

fn ops(source: &str, event: &str, payload: Value) -> Vec<Value> {
    noctalia_rs_luau::dispatch_strict(
        &context(event, payload),
        &[("strict", source)],
    )
    .expect("strict dispatch")
    .iter()
    .map(|op| serde_json::to_value(op).expect("serialize"))
    .collect()
}

#[test]
fn strict_callback_reaches_the_host_callback_branch() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        ctx.http_start(json!({ "url": "https://example.invalid/" }), "row-1");
    }
    if ctx.event == "host_callback" {
        let id = ctx.payload_str("id").unwrap_or_default();
        let value = ctx.payload_arg(0).and_then(Value::as_str).unwrap_or_default();
        return Ok(vec![Op::log(format!("{id} {value}"))]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    let update = ops(&source, "update", json!({}));
    let http = update
        .iter()
        .find(|op| op["path"] == json!(["http"]))
        .expect("http op");
    let id = http["args"][1]["__host_callback"]
        .as_str()
        .expect("callback id")
        .to_owned();
    let callbacks = ops(
        &source,
        "host_callback",
        json!({ "id": id, "args": ["later"] }),
    );
    let log = callbacks
        .iter()
        .find(|op| op["op"] == json!("log"))
        .expect("log op");
    assert_eq!(log["message"], "row-1 later");
}

#[test]
fn strict_api_table_matches_the_plugin_api() {
    let mut expected = std::collections::BTreeMap::new();
    for member in noctalia_rs::api::members() {
        expected.insert(
            (member.root.to_owned(), member.name.to_owned()),
            kind_label(member.kind),
        );
    }
    let mut actual = std::collections::BTreeMap::new();
    for (root, members) in groups() {
        for (name, kind) in members {
            actual.insert(
                (root.to_owned(), (*name).to_owned()),
                kind_label(*kind),
            );
        }
    }
    assert_eq!(actual, expected);
}

fn kind_label(kind: impl std::fmt::Debug) -> String {
    format!("{kind:?}").to_lowercase()
}

const CROSS: &str = r#"
use noctalia_rs::{Action, Props};
struct Hovered;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let table = "shadow".to_owned();
        let id = "first".to_owned();
        let first = ui::button(
            Props::new().json("onClick", ui::callback(&id)),
        );
        let id = "second".to_owned();
        let second = ui::button(
            Props::new().json("onClick", ui::callback(&id)),
        );
        let focused = ctx.query_value("noctalia", &["focusedOutputName"], Vec::new());
        let _ = (table, focused);
        let props = Props::new().action("onHover", &Action::<Hovered>::new());
        let tree = ui::row(props, vec![first, second]);
        return Ok(vec![Op::BarRender { tree }]);
    }
    if ctx.event == "action" {
        let name = ctx.payload_str("name").unwrap_or_default();
        return Ok(vec![Op::log(name)]);
    }
    if ctx.event == "host_callback" {
        let id = ctx.payload_str("id").unwrap_or_default();
        return Ok(vec![Op::log(id)]);
    }
    Ok(Vec::new())
}
"#;

fn compile_mode(handler: &str, strict: bool) -> String {
    let compiled = compile_contract(handler, EntryKind::Widget, strict);
    assert!(
        compiled.native.is_empty(),
        "the cross-mode fixture must compile without the helper"
    );
    compiled.source
}

fn compile_config_handler(source: &str, keys: &[&str], config: &str) -> String {
    let assets: Vec<(&str, u32)> = Vec::new();
    compile(
        source,
        &Options {
            handler: "handler",
            entry: "strict",
            state_key: "strict.state",
            kind: EntryKind::Widget,
            strings: keys,
            settings: keys,
            module: "main",
            modules: &[],
            native: NativeMode::Deny,
            strict: Some(StrictOptions {
                config,
                translations: TRANSLATIONS,
                assets: &assets,
            }),
        },
    )
    .expect("compile")
    .source
}

#[test]
fn strict_and_auto_dispatch_the_same_ops() {
    let auto = compile_mode(CROSS, false);
    let strict = compile_mode(CROSS, true);
    let auto_ops = normalized(&render_ops(&auto, false));
    let strict_ops = normalized(&render_ops(&strict, true));
    assert_eq!(strict_ops, auto_ops);
}

#[test]
fn strict_and_auto_capture_a_reassigned_callback_id() {
    for (source, strict) in [
        (compile_mode(CROSS, false), false),
        (compile_mode(CROSS, true), true),
    ] {
        let ops = render_ops(&source, strict);
        let watch = ops
            .first()
            .and_then(|op| op["args"][1]["__host_callback"].as_str())
            .unwrap_or_default()
            .to_owned();
        let ids = callback_ids(&ops)
            .into_iter()
            .filter(|id| id != &watch)
            .take(2)
            .collect::<Vec<_>>();
        assert_eq!(ids.len(), 2, "{ops:?}");
        let mut logged = Vec::new();
        for id in ids {
            let values = if strict {
                noctalia_rs_luau::dispatch_strict(
                    &context("host_callback", json!({ "id": id, "args": [] })),
                    &[("strict", &source)],
                )
                .expect("strict host callback")
            } else {
                noctalia_rs_luau::dispatch(
                    &context("host_callback", json!({ "id": id, "args": [] })),
                    &[("strict", &source)],
                )
                .expect("auto host callback")
            };
            let value = values
                .iter()
                .map(|op| serde_json::to_value(op).expect("serialize"))
                .find(|op| op["op"] == json!("log"))
                .expect("log op");
            logged
                .push(value["message"].as_str().unwrap_or_default().to_owned());
        }
        assert_eq!(logged, ["first", "second"]);
    }
}

#[test]
fn strict_runtime_reuses_an_acceptance_result_and_handles_bytes_and_queries() {
    let handler = r#"
fn start(ctx: &Context) -> bool {
    ctx.run_stream_start(json!(["tail", "-f"]), "stream")
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let streaming = start(ctx);
        let response = format!("{}/q.json", ctx.data_dir.to_string_lossy());
        let mut ops = Vec::new();
        ops.push(Op::query("q", "noctalia", &["flatpakAppInstalled"], vec![json!("app")], response.clone()));
        if let Ok(raw) = ctx.read_file(&response) {
            ops.push(Op::log(raw));
        }
        let _ = ctx.write_file(&response, "written");
        if let Ok(raw) = ctx.read_file(&response) {
            ops.push(Op::log(raw));
        }
        let _ = ctx.copy_bytes(ByteBuf::new(vec![0u8, 255u8]), "application/octet-stream");
        ops.push(Op::log(streaming.to_string()));
        return Ok(ops);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    let values = ops(&source, "update", json!({}));
    let messages = values
        .iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(
        messages
            .iter()
            .any(|message| message.starts_with("{\"ok\":")),
        "{messages:?}"
    );
    assert!(messages.contains(&"written"), "{messages:?}");
    assert!(messages.contains(&"true"), "{messages:?}");
}

#[test]
fn strict_render_only_handler_refreshes_between_dispatches() {
    let handler = r#"
#[derive(noctalia_rs::Config)]
struct Settings {
    #[config(key = "message", default = "fallback")]
    message: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.widget_event() {
        WidgetEvent::Render(_) => {
            let settings = Settings::from_ctx(ctx);
            Ok(vec![Op::log(settings.message)])
        }
        _ => Ok(Vec::new()),
    }
}
"#;
    let source =
        format!("use noctalia_rs::{{Context, Op, Result}};\n{handler}\n");
    let compiled = compile_config_handler(
        &source,
        &["message"],
        "local CONFIG = { [\"message\"] = noctalia.getConfig(\"message\") }\n",
    );
    assert!(!compiled.contains("body_events"), "{compiled}");

    let log = |event: &str, message: &str| {
        let mut ctx = context(event, json!({}));
        ctx.config = json!({ "message": message });
        noctalia_rs_luau::dispatch_strict(&ctx, &[("strict", &compiled)])
            .expect("strict dispatch")
            .iter()
            .filter_map(|op| serde_json::to_value(op).ok())
            .find(|op| op["op"] == "log")
            .and_then(|op| op["message"].as_str().map(ToOwned::to_owned))
            .unwrap_or_default()
    };

    let first = log("render", "one");
    assert!(first.contains("one"), "{first}");
    let changed = log("config_changed", "two");
    assert!(changed.is_empty(), "config_changed logged {changed}");
    let second = log("render", "two");
    assert!(second.contains("two"), "{second}");
}

#[test]
fn strict_undeclared_config_keys_read_the_host() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let declared = ctx.config_str("message").unwrap_or_default();
    let external = ctx.config_str("external").unwrap_or_default();
    Ok(vec![Op::log(format!("{declared}:{external}"))])
}
"#;
    let source =
        format!("use noctalia_rs::{{Context, Op, Result}};\n{handler}\n");
    let compiled = compile_config_handler(
        &source,
        &["message"],
        "local CONFIG = { [\"message\"] = noctalia.getConfig(\"message\") }\n",
    );

    let mut ctx = context("render", json!({}));
    ctx.config = json!({ "message": "declared", "external": "host" });
    let messages: Vec<Value> =
        noctalia_rs_luau::dispatch_strict(&ctx, &[("strict", &compiled)])
            .expect("strict dispatch")
            .iter()
            .filter_map(|op| serde_json::to_value(op).ok())
            .collect();
    let log = messages
        .iter()
        .find(|op| op["op"] == "log")
        .expect("log op");
    let message = log["message"].as_str().expect("message");
    assert!(message.contains("declared"), "{message}");
    assert!(message.contains("host"), "{message}");
}

#[test]
fn strict_config_scalars_match_the_native_accessors() {
    let handler = r#"
#[derive(noctalia_rs::Config)]
struct Settings {
    #[config(key = "message", default = "fallback")]
    message: String,
    #[config(key = "count", default = 3)]
    count: u32,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    let half = settings.count / 2;
    Ok(vec![Op::log(format!("{}:{}", settings.message, half))])
}
"#;
    let run = |config: &'static str| {
        let source =
            format!("use noctalia_rs::{{Context, Op, Result}};\n{handler}\n");
        let compiled =
            compile_config_handler(&source, &["message", "count"], config);
        let messages = ops(&compiled, "render", json!({}));
        let log = messages
            .iter()
            .find(|op| op["op"] == "log")
            .expect("log op");
        log["message"].as_str().expect("message").to_owned()
    };

    // A decimal string is not an integer to Rust's parser, so the default holds.
    let decimal = run(
        "local CONFIG = { [\"message\"] = \"ok\", [\"count\"] = \"4.0\" }\n",
    );
    assert!(decimal.contains("ok:1"), "{decimal}");

    let digits =
        run("local CONFIG = { [\"message\"] = \"ok\", [\"count\"] = \"5\" }\n");
    assert!(digits.contains("ok:2"), "{digits}");

    // A table is not a string, so the declared default holds.
    let table =
        run("local CONFIG = { [\"message\"] = { a = 1 }, [\"count\"] = 9 }\n");
    assert!(table.contains("fallback:4"), "{table}");
}

#[test]
fn strict_config_field_named_after_a_luau_keyword_parses() {
    let handler = r#"
#[derive(noctalia_rs::Config)]
struct Settings {
    #[config(key = "repeat", default = "x")]
    repeat: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.repeat)])
}
"#;
    let source =
        format!("use noctalia_rs::{{Context, Op, Result}};\n{handler}\n");
    let compiled = compile_config_handler(
        &source,
        &["repeat"],
        "local CONFIG = { [\"repeat\"] = \"from host\" }\n",
    );

    let messages = ops(&compiled, "render", json!({}));
    let log = messages
        .iter()
        .find(|op| op["op"] == "log")
        .expect("log op");
    let message = log["message"].as_str().expect("message");
    assert!(message.contains("from host"), "{message}");
}

#[test]
fn strict_utf8_text_conversion_validates_at_runtime() {
    let handler = |bytes: &str| {
        format!(
            r#"
use noctalia_rs::{{Bytes, Utf8Text}};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {{
    let text = Utf8Text::from_bytes(Bytes::new(vec![{bytes}]))?;
    Ok(vec![Op::log(text.as_str())])
}}
"#
        )
    };
    let valid = strict_source(&handler("104u8"), EntryKind::Service);
    assert_strict_contract(&valid);
    mlua::Lua::new()
        .load(&valid)
        .into_function()
        .expect("generated script parses");
    let values = ops(&valid, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty() && messages.iter().all(|item| item == "h"),
        "{messages:?}"
    );

    let invalid = strict_source(&handler("255u8"), EntryKind::Service);
    let error = noctalia_rs_luau::dispatch_strict(
        &context("update", json!({})),
        &[("strict", &invalid)],
    )
    .expect_err("invalid UTF-8");
    assert!(error.to_string().contains("invalid UTF-8"), "{error}");
}

#[test]
fn strict_rsplit_keeps_overlapping_separators_on_the_right() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parts: Vec<&str> = "aaa".rsplit("aa").collect();
    Ok(vec![Op::log(format!("[{}]", parts.join("|")))])
}
"#,
        EntryKind::Service,
    );
    let values = ops(&source, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(messages.iter().any(|item| item == "[|a]"), "{messages:?}");
}

#[test]
fn strict_byte_index_out_of_range_errors() {
    let source = strict_source(
        r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("h");
    let first = text.as_bytes()[5];
    Ok(vec![Op::log(first.to_string())])
}
"#,
        EntryKind::Service,
    );
    let error = noctalia_rs_luau::dispatch_strict(
        &context("update", json!({})),
        &[("strict", &source)],
    )
    .expect_err("out of range");
    assert!(
        error.to_string().contains("byte index out of bounds"),
        "{error}"
    );
}

#[test]
fn strict_rejects_a_marker_nested_beyond_the_scan_limit() {
    let source = r#"
local value = { __noctalia_rs_bytes = "ff00" }
for _ = 1, 70 do value = { value } end
noctalia.writeFile("/tmp/x", value)
"#;
    let error = noctalia_rs_luau::dispatch_strict(
        &context("update", json!({})),
        &[("strict", source)],
    )
    .expect_err("deep marker");
    assert!(error.to_string().contains("nested deeper than"), "{error}");
}

#[test]
fn strict_pure_hex_calls_match_the_library() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = ByteBuf::new(vec![0u8, 16, 127, 255]);
    let text = noctalia_rs::bytes::encode_hex(&bytes);
    let back = noctalia_rs::bytes::decode_hex(&text);
    let odd = noctalia_rs::bytes::decode_hex("0g1F2");
    let first = noctalia_rs::bytes::decode_hex("41")[0];
    Ok(vec![
        Op::log(format!("{text}:{}", back.len())),
        Op::log(noctalia_rs::bytes::encode_hex(&odd)),
        Op::log(first.to_string()),
    ])
}
"#,
        EntryKind::Widget,
    );
    let messages = ops(&source, "update", json!({}))
        .iter()
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .filter(|message| !message.is_empty())
        .collect::<Vec<_>>();
    assert!(!messages.is_empty());
    assert!(messages.iter().all(|message| {
        message == "00107fff:4" || message == "1f" || message == "65"
    }));
    assert!(messages.contains(&"00107fff:4".to_owned()));
    assert!(messages.contains(&"1f".to_owned()));
    assert!(messages.contains(&"65".to_owned()));
}

#[test]
fn strict_json_model_omits_absent_keys_at_runtime() {
    let source = strict_source(
        r#"
use noctalia_rs::json::{Array, Object};
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let maybe: Option<i64> = None;
        let from_macro = json!({ "present": Some(7), "missing": None, "maybe": maybe });
        let mut object = Object::new();
        object.insert("present", Some(8));
        object.insert("missing", None::<i64>);
        let mut array = Array::new();
        array.push(9);
        let text = format!(
            "{}|{}|{}",
            serde_json::to_string(&from_macro)?,
            serde_json::to_string(&object)?,
            serde_json::to_string(&array)?
        );
        return Ok(vec![Op::log(text)]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Widget,
    );
    assert_strict_contract(&source);
    let values = ops(&source, "render", json!({}));
    let messages = values
        .iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default())
        .collect::<Vec<_>>();
    assert!(!messages.is_empty(), "{source}");
    assert!(
        messages
            .iter()
            .all(|message| *message == r#"{"present":7}|{"present":8}|[9]"#),
        "{messages:?}\n{source}"
    );
}

#[test]
fn strict_derived_state_script_parses_and_writes_state() {
    let handler = r#"
#[derive(State)]
#[state(key = "strict.counter")]
struct Counter {
    #[state(default = 5)]
    count: i64,
    #[state(default = false)]
    enabled: bool,
    label: Option<String>,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let mut state = Counter::load(ctx);
        state.count += 1;
        let mut ops = Vec::new();
        state.save(&mut ops);
        return Ok(ops);
    }
    Ok(Vec::new())
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    assert_strict_contract(&source);
    assert!(
        source.contains("noctalia.state.get(\"strict.counter\")"),
        "{source}"
    );
    let values = ops(&source, "update", json!({}));
    let written = values
        .iter()
        .find(|value| value["op"] == json!("state_set"))
        .expect("state_set op");
    assert_eq!(written["key"], json!("strict.counter"));
    assert_eq!(written["value"]["count"], json!(6));
    assert_eq!(written["value"]["enabled"], json!(false));
    assert!(written["value"].get("label").is_none());
}

#[test]
fn strict_local_helpers_run_recursion_and_ops_in_expression_position() {
    let handler = r#"
fn fib(n: i64) -> i64 {
    if n <= 1 { n } else { fib(n - 1) + fib(n - 2) }
}

fn build(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(ctx.event.as_str())])
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = fib(8);
    let ops = build(ctx)?;
    let _ = ops;
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let source = strict_source(handler, EntryKind::Widget);
    let produced = ops(&source, "render", json!({}));
    let messages = produced
        .iter()
        .filter_map(|op| op.get("message").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    assert!(messages.starts_with(&["render", "21"]), "{produced:?}");
}

const CROSS_ACCEPT: &str = r#"
fn subscribe(ctx: &Context, ops: &mut Vec<Op>) {
    let streaming = ctx.run_stream_start(json!(["tail", "-f"]), "lines");
    if !streaming {
        ops.push(Op::log("failed"));
    }
}

fn load(ctx: &Context, ops: &mut Vec<Op>) {
    subscribe(ctx, ops);
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let mut ops = Vec::new();
        let flag: Option<u8> = None;
        flag.unwrap_or_else(|| {
            load(ctx, &mut ops);
            1
        });
        ops.push(Op::log("subscribed"));
        return Ok(ops);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;

const CROSS_OPS_IF: &str = r#"
use noctalia_rs::Props;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let vertical = ctx.bar_vertical();
        let mut ops = vec![if vertical {
            Op::BarRender { tree: ui::column(Props::new(), Vec::new()) }
        } else {
            Op::BarRender { tree: ui::row(Props::new(), Vec::new()) }
        }];
        ops.push(Op::BarTooltip { value: json!("tip") });
        return Ok(ops);
    }
    Ok(Vec::new())
}
"#;

#[test]
fn strict_and_auto_agree_on_an_inlined_acceptance_value() {
    let auto = compile_mode(CROSS_ACCEPT, false);
    let strict = compile_mode(CROSS_ACCEPT, true);
    let auto_ops = normalized(&render_ops(&auto, false));
    let strict_ops = normalized(&render_ops(&strict, true));
    assert_eq!(strict_ops, auto_ops);
}

#[test]
fn strict_and_auto_agree_on_a_vec_of_ops_from_an_if() {
    let auto = compile_mode(CROSS_OPS_IF, false);
    let strict = compile_mode(CROSS_OPS_IF, true);
    let auto_ops = normalized(&render_ops(&auto, false));
    let strict_ops = normalized(&render_ops(&strict, true));
    assert_eq!(strict_ops, auto_ops);
}

fn render_ops(source: &str, strict: bool) -> Vec<Value> {
    let ctx = context("render", json!({}));
    let ops = if strict {
        noctalia_rs_luau::dispatch_strict(&ctx, &[("strict", source)])
    } else {
        noctalia_rs_luau::dispatch(&ctx, &[("strict", source)])
    }
    .expect("dispatch");
    ops.iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

fn normalized(ops: &[Value]) -> Vec<Value> {
    ops.iter().map(normalize).collect()
}

fn callback_ids(ops: &[Value]) -> Vec<String> {
    let mut result = Vec::new();
    for op in ops {
        collect_callbacks(op, &mut result);
    }
    result
}

fn collect_callbacks(value: &Value, result: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::String(id)) = map.get("__host_callback")
                && !result.contains(id)
            {
                result.push(id.clone());
            }
            for (_, item) in map {
                collect_callbacks(item, result);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_callbacks(item, result);
            }
        }
        _ => {}
    }
}

/// Removes the values that legitimately differ between modes.
fn normalize(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            if map.len() == 1
                && let Some(Value::String(_)) = map.get("__call")
            {
                return Value::String("<action>".to_owned());
            }
            let mut out = serde_json::Map::new();
            for (key, item) in map {
                let item = match (key.as_str(), item) {
                    ("__host_callback", Value::String(_)) => {
                        Value::String("<callback>".to_owned())
                    }
                    ("__call", Value::String(_)) => {
                        Value::String("<action>".to_owned())
                    }
                    ("id" | "response", _)
                        if map.get("op") == Some(&json!("query")) =>
                    {
                        Value::String("<query>".to_owned())
                    }
                    _ => normalize(item),
                };
                out.insert(key.clone(), item);
            }
            Value::Object(out)
        }
        Value::Array(items) => {
            Value::Array(items.iter().map(normalize).collect())
        }
        Value::String(text) if text.starts_with("__strict_action_") => {
            Value::String("<action>".to_owned())
        }
        other => other.clone(),
    }
}

fn position_handler(method: &str, position: usize) -> String {
    let call = match method {
        "run_async_start" => "ctx.run_async_start(\"x\", \"cb\", None)",
        "run_stream_start" => "ctx.run_stream_start(\"x\", \"cb\")",
        _ => "ctx.http_start(\"x\", \"cb\")",
    };
    let body = match position {
        1 => format!(
            "if !{call} {{ return Ok(Vec::new()); }}\n        return Ok(Vec::new());"
        ),
        2 => format!("return Ok(vec![Op::log({call}.to_string())]);"),
        3 => format!(
            "let name = if {call} {{ \"on\" }} else {{ \"off\" }};\n        return Ok(vec![Op::log(name)]);"
        ),
        4 => format!(
            "let name = match {call} {{ true => \"on\", false => \"off\" }};\n        return Ok(vec![Op::log(name)]);"
        ),
        _ => format!("{call};\n        return Ok(Vec::new());"),
    };
    format!(
        "fn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    if ctx.event == \"render\" {{\n        {body}\n    }}\n    if ctx.event == \"host_callback\" {{\n        return Ok(vec![Op::log(\"callback\")]);\n    }}\n    Ok(Vec::new())\n}}\n"
    )
}

fn compile_auto(handler: &str) -> Result<String, String> {
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::{{Value, json}};\n\n{handler}\n"
    );
    compile(&source, &contract_options(EntryKind::Widget, false, &[]))
        .map(|compiled| compiled.source)
        .map_err(|error| error.render("strict.rs"))
}

#[test]
fn strict_start_positions_emit_or_error_at_the_span() {
    for method in ["run_async_start", "run_stream_start", "http_start"] {
        let host_call = match method {
            "run_async_start" => "noctalia.runAsync",
            "run_stream_start" => "noctalia.runStream",
            _ => "noctalia.http",
        };
        for position in 1..=5 {
            let handler = position_handler(method, position);
            let strict = compile_mode(&handler, true);
            assert!(
                strict.contains(host_call),
                "{method} position {position} has no {host_call}:\n{strict}"
            );
            let strict_ops = noctalia_rs_luau::dispatch_strict(
                &context("render", json!({})),
                &[("strict", &strict)],
            )
            .unwrap_or_else(|error| {
                panic!("{method} position {position} strict dispatch: {error}")
            });
            let strict_ops = normalized(
                &strict_ops
                    .iter()
                    .map(|op| serde_json::to_value(op).expect("serialize"))
                    .collect::<Vec<_>>(),
            );
            let auto = match compile_auto(&handler) {
                Ok(source) => source,
                Err(error) => {
                    assert!(
                        error.contains("must be discarded"),
                        "{method} position {position} auto failed for another reason: {error}"
                    );
                    assert!(
                        error.contains("strict.rs:"),
                        "{method} position {position} auto has no position: {error}"
                    );
                    continue;
                }
            };
            let auto_ops = noctalia_rs_luau::dispatch(
                &context("render", json!({})),
                &[("strict", &auto)],
            )
            .unwrap_or_else(|error| {
                panic!("{method} position {position} auto dispatch: {error}")
            });
            let auto_ops = normalized(
                &auto_ops
                    .iter()
                    .map(|op| serde_json::to_value(op).expect("serialize"))
                    .collect::<Vec<_>>(),
            );
            assert_eq!(
                strict_ops, auto_ops,
                "{method} position {position} ops differ\nstrict:\n{strict}\nauto:\n{auto}"
            );
        }
    }
}

#[test]
fn strict_typed_handles_dispatch_without_a_helper_luau_file() {
    let source = strict_source(
        r#"
use noctalia_rs::{Action, Callback, Props};

struct RowClicked;
struct Refresh;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let callback = Callback::<RowClicked>::new();
        let props = Props::new().action("onClick", &Action::<Refresh>::new());
        let tree = ui::button(props);
        return Ok(vec![
            Op::http_callback(json!({"url": "x"}), &callback),
            Op::BarRender { tree },
        ]);
    }
    if ctx.event == "host_callback" {
        let value = ctx.payload_arg(0).and_then(Value::as_str).unwrap_or_default();
        return Ok(vec![Op::log(value)]);
    }
    if ctx.event == "action" {
        let value = ctx.payload_arg(0).and_then(Value::as_str).unwrap_or_default();
        return Ok(vec![Op::log(value)]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Widget,
    );
    assert_strict_contract(&source);
    assert!(!source.contains("require("), "{source}");

    let render = ops(&source, "render", json!({}));
    let http = render
        .iter()
        .find(|op| op["path"] == json!(["http"]))
        .expect("http op");
    let id = http["args"][1]["__host_callback"]
        .as_str()
        .expect("callback id")
        .to_owned();
    let callbacks = ops(
        &source,
        "host_callback",
        json!({ "id": id, "args": ["later"] }),
    );
    assert!(callbacks.iter().any(|op| op["message"] == json!("later")));
    let action = render
        .iter()
        .find(|op| op["op"] == json!("bar_render"))
        .and_then(|op| op["tree"]["props"]["onClick"].as_str())
        .unwrap_or_else(|| panic!("action global in {render:?}"))
        .to_owned();
    assert!(action.starts_with("__strict_action_"), "{action}");
    let actions = ops(
        &source,
        "action",
        json!({
            "name": action,
            "args": [{ "__noctalia_rs_bytes": "4142" }],
        }),
    );
    assert!(actions.iter().any(|op| op["message"] == json!("AB")));
}

#[test]
fn strict_stop_suppresses_only_the_named_handle_callback() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let stopped = ctx.run(json!(["echo"]), Some("stopped"), None);
        let live = ctx.run(json!(["echo"]), Some("live"), None);
        stopped.stop();
    }
    if ctx.event == "host_callback" {
        let id = ctx.payload_str("id").unwrap_or_default();
        return Ok(vec![Op::log(id)]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    assert_strict_contract(&source);
    let update = ops(&source, "update", json!({}));
    let runs = update
        .iter()
        .filter(|op| op["path"] == json!(["runAsync"]))
        .collect::<Vec<_>>();
    assert_eq!(runs.len(), 2);
    let stopped = runs[0]["args"][1]["__host_callback"]
        .as_str()
        .expect("stopped id")
        .to_owned();
    let live = runs[1]["args"][1]["__host_callback"]
        .as_str()
        .expect("live id")
        .to_owned();
    let suppressed = ops(
        &source,
        "host_callback",
        json!({ "id": stopped, "args": [] }),
    );
    assert!(
        suppressed.iter().all(|op| op["op"] != json!("log")),
        "{suppressed:?}"
    );
    let delivered =
        ops(&source, "host_callback", json!({ "id": live, "args": [] }));
    assert!(
        delivered
            .iter()
            .any(|op| op["op"] == json!("log") && op["message"] == "live"),
        "{delivered:?}"
    );
}

#[test]
fn strict_stream_stop_sends_no_internal_host_call() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let stream = ctx.http_stream(json!({ "url": "x" }), "line", "close");
        stream.stop();
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    assert_strict_contract(&source);
    let update = ops(&source, "update", json!({}));
    assert!(
        update.iter().all(|op| op["root"] != json!("__noctalia_rs")),
        "{update:?}"
    );
}

#[test]
fn strict_run_without_a_callback_sends_nil() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let handle = ctx.run(json!(["echo"]), None, None);
        handle.stop();
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    assert!(!source.contains("function __strict_callback"), "{source}");
    let update = ops(&source, "update", json!({}));
    let run = update
        .iter()
        .find(|op| op["path"] == json!(["runAsync"]))
        .expect("run op");
    assert_eq!(run["args"][1], serde_json::Value::Null);
}

#[test]
fn strict_handle_keyword_binding_parses() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let end = ctx.run(json!(["echo"]), Some("done"), None);
        end.stop();
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    assert_strict_contract(&source);
    assert!(source.contains("__kw_end.stop()"), "{source}");
    let update = ops(&source, "update", json!({}));
    assert!(update.iter().any(|op| op["path"] == json!(["runAsync"])));
}

#[test]
fn strict_watch_handle_started_checks_registration_arguments() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let empty_key = ctx.state_watch("", "cb");
        let empty_callback = ctx.state_watch("key", "");
        let started = empty_key.started() || empty_callback.started();
        return Ok(vec![Op::log(started.to_string())]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Service,
    );
    assert_strict_contract(&source);
    let update = ops(&source, "update", json!({}));
    let log = update
        .iter()
        .find(|op| op["op"] == json!("log"))
        .expect("log op");
    assert_eq!(log["message"], "false");
}

#[test]
fn strict_deep_helper_chain_loads_and_runs() {
    let mut handler = String::new();
    for index in 0..12 {
        handler.push_str(&format!(
            "fn h{index}(ctx: &Context) -> i64 {{ h{}(ctx) }}\n",
            index + 1
        ));
    }
    handler.push_str("fn h12(_ctx: &Context) -> i64 { 1 }\n");
    handler.push_str(
        "fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let value = h0(ctx);\n",
    );
    for _ in 0..120 {
        handler.push_str("    let _ = h12(ctx);\n");
    }
    handler.push_str("    Ok(vec![Op::log(value.to_string())])\n}\n");
    let source = strict_source(&handler, EntryKind::Widget);
    let produced = ops(&source, "render", json!({}));
    let messages = produced
        .iter()
        .filter_map(|op| op.get("message").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(messages.first().copied(), Some("1"), "{produced:?}");
}

#[test]
fn strict_local_helper_arguments_keep_source_order() {
    let handler = r#"
fn first(ctx: &Context) -> i64 {
    ctx.http_start(json!({ "url": "https://example.invalid/a" }), "a");
    1
}

fn second(ctx: &Context) -> i64 {
    ctx.http_start(json!({ "url": "https://example.invalid/b" }), "b");
    2
}

fn sum(left: i64, right: i64) -> i64 { left + right }

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log(ctx.payload_str("id").unwrap_or_default())]);
    }
    Ok(vec![Op::log(sum(first(ctx), second(ctx)).to_string())])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    let produced = ops(&source, "render", json!({}));
    let urls = produced
        .iter()
        .filter(|op| op["path"] == json!(["http"]))
        .map(|op| op["args"][0]["url"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        urls.starts_with(&[
            "https://example.invalid/a".to_owned(),
            "https://example.invalid/b".to_owned()
        ]),
        "{produced:?}"
    );
    let messages = produced
        .iter()
        .filter_map(|op| op.get("message").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(messages.first().copied(), Some("3"), "{produced:?}");
}

#[test]
fn strict_helper_argument_temporaries_do_not_shadow_source_bindings() {
    let handler = r#"
fn pair(left: i64, right: i64) -> String { format!("{left} {right}") }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let __t1 = 9;
    Ok(vec![Op::log(pair(1, __t1))])
}
"#;
    let source = strict_source(handler, EntryKind::Widget);
    let produced = ops(&source, "render", json!({}));
    let messages = produced
        .iter()
        .filter_map(|op| op.get("message").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(messages.first().copied(), Some("1 9"), "{produced:?}");
}

#[test]
fn strict_inline_frame_keeps_running_after_a_tail_helper_call() {
    let handler = r#"
fn one() -> i64 { 1 }

fn wrapper(n: &mut i64) -> i64 {
    *n += 5;
    one()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let value = wrapper(&mut n);
    Ok(vec![Op::log(format!("{n} {value}"))])
}
"#;
    let source = strict_source(handler, EntryKind::Widget);
    let produced = ops(&source, "render", json!({}));
    let messages = produced
        .iter()
        .filter_map(|op| op.get("message").and_then(serde_json::Value::as_str))
        .collect::<Vec<_>>();
    assert_eq!(messages.first().copied(), Some("5 1"), "{produced:?}");
}

/// Keyword and non-identifier prop keys generate a script that parses and
/// reaches the host with the keys intact.
#[test]
fn strict_prop_keys_parse_and_reach_the_host() {
    let source = strict_source(
        r#"
use noctalia_rs::Props;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let props = Props::new().text("end", "x").text("data-id", "row");
        let tree = ui::label(props);
        return Ok(vec![Op::BarRender { tree }]);
    }
    Ok(Vec::new())
}
"#,
        EntryKind::Widget,
    );

    assert!(source.contains("[\"end\"] = \"x\""), "{source}");
    assert!(source.contains("[\"data-id\"] = \"row\""), "{source}");
    mlua::Lua::new()
        .load(&source)
        .into_function()
        .expect("generated strict script parses");

    let rendered = ops(&source, "render", json!({}));
    let tree = rendered
        .iter()
        .find(|op| op["op"] == "bar_render")
        .expect("bar render op")["tree"]
        .clone();
    assert_eq!(tree["props"]["end"], "x", "{tree}");
    assert_eq!(tree["props"]["data-id"], "row", "{tree}");
}

#[test]
fn strict_match_escape_in_a_binding_keeps_result_and_option_early_exits() {
    let source = strict_source(
        r#"
fn pick(value: Option<i64>) -> Result<i64, String> {
    let n = match value {
        Some(v) => v,
        None => return Err("missing".to_owned()),
    };
    Ok(n * 2)
}

fn deref(value: Option<Option<i64>>) -> Option<i64> {
    let n = match value {
        Some(inner) => inner?,
        None => return None,
    };
    Some(n)
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = pick(Some(3))?;
    let missing = match pick(None) {
        Ok(v) => v.to_string(),
        Err(e) => e,
    };
    let inner = deref(Some(Some(7))).map_or("none".to_owned(), |v| v.to_string());
    let empty = deref(Some(None)).map_or("none".to_owned(), |v| v.to_string());
    let absent = deref(None).map_or("none".to_owned(), |v| v.to_string());
    Ok(vec![Op::log(format!("{n}:{missing}:{inner}:{empty}:{absent}"))])
}
"#,
        EntryKind::Service,
    );
    mlua::Lua::new()
        .load(&source)
        .into_function()
        .expect("generated strict script parses");

    let values = ops(&source, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty()
            && messages
                .iter()
                .all(|message| message == "6:\"missing\":7:none:none"),
        "{messages:?}\n{source}"
    );
}

#[test]
fn strict_range_index_and_inclusive_string_use_one_based_bounds() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let middle = vec!["a", "b", "c", "d"][1..3].join(",");
    let head = ["a", "b", "c"][..=1].join(",");
    let collected = "x,y,z".split(",").collect::<Vec<&str>>()[2..].join(",");
    let text = "abcd"[..=1].to_owned();
    let inside = (1..=3).contains(&3);
    let outside = (1..=3).contains(&4);
    let digits = vec![49u8, 50].iter().all(u8::is_ascii_digit);
    let label = Ordering::Less.to_string();
    Ok(vec![Op::log(format!(
        "{middle}|{head}|{collected}|{text}|{inside}|{outside}|{digits}|{label}"
    ))])
}
"#,
        EntryKind::Service,
    );
    mlua::Lua::new()
        .load(&source)
        .into_function()
        .expect("generated strict script parses");

    let values = ops(&source, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty()
            && messages
                .iter()
                .all(|message| message == "b,c|a,b|z|ab|true|false|true|Less"),
        "{messages:?}\n{source}"
    );
}

#[test]
fn strict_assignment_match_assigns_or_returns() {
    let assigned = strict_source(
        r#"
fn label(flag: bool) -> String {
    let mut text = "unset".to_owned();
    text = match flag {
        true => "yes".to_owned(),
        false => return "fallback".to_owned(),
    };
    text
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(label(true))])
}
"#,
        EntryKind::Service,
    );
    let values = ops(&assigned, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty() && messages.iter().all(|message| message == "yes"),
        "{messages:?}\n{assigned}"
    );

    let returned = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut text = "unset".to_owned();
    text = match false {
        true => "yes".to_owned(),
        false => return Ok(vec![Op::log("fallback")]),
    };
    Ok(vec![Op::log(text)])
}
"#,
        EntryKind::Service,
    );
    let values = ops(&returned, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty()
            && messages.iter().all(|message| message == "fallback"),
        "{messages:?}\n{returned}"
    );
}

#[test]
fn strict_from_utf8_and_forwarded_mut_bool_execute() {
    let source = strict_source(
        r#"
use noctalia_rs::Bytes;
use std::str::from_utf8;

fn check(flag: &mut bool, bytes: &[u8]) -> String {
    match from_utf8(bytes) {
        Ok(text) => {
            *flag = true;
            text.to_owned()
        }
        Err(_) => {
            *flag = false;
            "bad".to_owned()
        }
    }
}

fn middle(flag: &mut bool, bytes: &[u8]) -> String {
    check(flag, bytes)
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut flag = false;
    let a = middle(&mut flag, "hi".as_bytes());
    let after_a = flag;
    let b = middle(&mut flag, Bytes::new(vec![104u8, 0xff]).as_bytes());
    let after_b = flag;
    let c = middle(&mut flag, Bytes::new(vec![104u8, 0xc3]).as_bytes());
    let d = middle(&mut flag, Bytes::new(vec![104u8, 0xc3, 0xa9]).as_bytes());
    let e = match std::str::from_utf8("ok".as_bytes()) {
        Ok(text) => text.to_owned(),
        Err(_) => "bad".to_owned(),
    };
    Ok(vec![Op::log(format!(
        "{a}|{b}|{c}|{d}|{e}|{after_a}|{after_b}|{flag}"
    ))])
}
"#,
        EntryKind::Widget,
    );
    let values = ops(&source, "update", json!({}));
    let messages = values
        .into_iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    assert!(
        !messages.is_empty()
            && messages
                .iter()
                .all(|message| message == "hi|bad|bad|hé|ok|true|false|true"),
        "{messages:?}\n{source}"
    );
}

#[test]
fn strict_parts_literal_fields_read_back_in_luau() {
    let source = strict_source(
        r#"
use noctalia_rs::compat::Parts;
use std::path::PathBuf;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let built = Context::new(
        Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: json!({"k": 7}),
            config: Value::Null,
            state: json!({"s": 2}),
            host: Value::Null,
            data_dir: PathBuf::from("/tmp/lit-dir"),
        },
        Value::Null,
    );
    let k = built.payload.get("k").and_then(Value::as_i64).unwrap_or_default();
    let s = built.state.get("s").and_then(Value::as_i64).unwrap_or_default();
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {}",
        built.entry.as_str().unwrap_or_default(),
        built.event.as_str().unwrap_or_default(),
        built.data_dir.to_string_lossy(),
        k,
        s,
        built.config.is_null()
    ))])
}
"#,
        EntryKind::Service,
    );
    let produced = ops(&source, "update", json!({}));
    let log = produced
        .iter()
        .find(|op| op["op"] == json!("log"))
        .expect("log op");
    assert_eq!(
        log["message"], "lit-entry lit-event /tmp/lit-dir 7 2 true",
        "{produced:?}\n{source}"
    );
}

#[test]
fn strict_clock_budget_deadline_uses_os_clock() {
    let generated = strict_source(
        r#"
use noctalia_rs::compat::ClockBudget;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let spent = ClockBudget::new(-1.0);
    let fresh = ClockBudget::new(0.5);
    Ok(vec![Op::log(format!(
        "{} {} {} {}",
        spent.expired(),
        spent.remaining(),
        fresh.expired(),
        fresh.remaining()
    ))])
}
"#,
        EntryKind::Service,
    );
    let stubbed =
        format!("os.clock = function() return 100.0 end\n{generated}");
    let produced = ops(&stubbed, "update", json!({}));
    let log = produced
        .iter()
        .find(|op| op["op"] == json!("log"))
        .expect("log op");
    assert_eq!(
        log["message"], "true 0 false 0.5",
        "{produced:?}\n{generated}"
    );
}

fn log_message(source: &str) -> String {
    let produced = ops(source, "update", json!({}));
    produced
        .iter()
        .find(|op| op["op"] == json!("log"))
        .expect("log op")["message"]
        .as_str()
        .expect("log message")
        .to_owned()
}

#[test]
fn strict_char_predicates_and_to_digit_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = 10u8;
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        '5'.to_digit(10).unwrap_or(99),
        'a'.to_digit(16).unwrap_or(99),
        'A'.to_digit(16).unwrap_or(99),
        'g'.to_digit(16).unwrap_or(99),
        'Z'.to_digit(36).unwrap_or(99),
        'z'.to_digit(36).unwrap_or(99),
        '!'.is_ascii_punctuation(),
        ' '.is_ascii_punctuation(),
        '_'.is_ascii_punctuation(),
        '\n'.is_ascii_control(),
        'a'.is_ascii_control(),
        '\u{7f}'.is_ascii_control(),
        'a'.is_ascii(),
        '\u{85}'.is_ascii(),
        '\u{85}'.is_control(),
        byte.is_ascii_control()
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(
        log_message(&source),
        "5 10 10 99 35 35 true false true true false true true false true true",
        "{source}"
    );
}

#[test]
fn strict_number_methods_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let small: u64 = 5;
    let wide: u8 = 200;
    let neg: i64 = -5;
    let rad_ok = (180.0_f64.to_radians() - 3.141592653589793).abs() < 0.000000001;
    let pow_ok = 2.0_f64.powf(10.0) == 1024.0;
    let atan_ok = (1.0_f64.atan2(1.0) * 4.0 - 3.141592653589793).abs() < 0.000000001;
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {} {} {} {} {} {}",
        rad_ok,
        pow_ok,
        atan_ok,
        (-0.0_f64).is_sign_negative(),
        (0.0_f64).is_sign_negative(),
        (-1.5_f64).is_sign_negative(),
        small.checked_sub(3).unwrap_or(99),
        small.checked_sub(10).is_none(),
        neg.checked_mul(3).unwrap_or(0),
        wide.wrapping_mul(33),
        wide.checked_mul(33).is_none()
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(
        log_message(&source),
        "true true true true false true 2 true -15 200 true",
        "{source}"
    );
}

#[test]
fn strict_result_err_and_ok_execute() {
    let source = strict_source(
        r#"
fn bad() -> Result<i64, String> {
    return Err("boom".to_owned())
}
fn good() -> Result<i64, String> {
    return Ok(41)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(format!(
        "{} {} {} {}",
        bad().err().unwrap_or_default(),
        bad().ok().unwrap_or(7),
        good().err().unwrap_or_default(),
        good().ok().unwrap_or(7)
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "boom 7  41", "{source}");
}

#[test]
fn strict_iterator_sum_count_and_collect_string_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let nums = vec![1, 2, 3, 4];
    let total: i64 = nums.iter().sum();
    let floats = vec![1.5, 2.5];
    let ftotal: f64 = floats.iter().sum();
    let prefix = "abc123".chars().take_while(|c| c.is_ascii_alphabetic()).collect::<String>();
    let digits = "123abc".bytes().take_while(|b| b.is_ascii_digit()).count();
    let picked = "a1b2".chars().filter(|c| c.is_ascii_digit()).collect::<String>();
    let ftotal_ok = ftotal == 4.0;
    Ok(vec![Op::log(format!(
        "{} {} {} {} {}",
        total,
        ftotal_ok,
        prefix,
        digits,
        picked
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "10 true abc 3 12", "{source}");
}

#[test]
fn strict_find_map_and_rposition_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec![0, 5, 0, 7];
    let found = values.iter().find_map(|v| if *v > 0 { Some(*v) } else { None }).unwrap_or(99);
    let last = values.iter().rposition(|v| *v == 0).unwrap_or(99);
    let missing = values.iter().find_map(|v| if *v > 100 { Some(*v) } else { None::<i64> }).unwrap_or(42);
    let sliced = "a.b.".as_bytes().iter().rposition(|b| *b == b'.').unwrap_or(99);
    let reversed = values.iter().rev().rposition(|v| *v == 5).unwrap_or(99);
    Ok(vec![Op::log(format!("{} {} {} {} {}", found, last, missing, sliced, reversed))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "5 2 42 3 2", "{source}");
}

#[test]
fn strict_iterator_adaptors_as_values_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let left = vec![1, 2, 3];
    let right = vec![10, 20];
    let mut total = 0;
    for (a, b) in left.iter().zip(right.iter()) {
        total += a + b;
    }
    let mut taken = 0;
    for v in vec![1, 2, 3, 4].into_iter().take(2) {
        taken += v;
    }
    let mut chained = 0;
    for v in left.iter().chain(right.iter()) {
        chained += v;
    }
    let filtered: i64 = left
        .iter()
        .filter_map(|v| if *v > 1 { Some(*v * 10) } else { None })
        .sum();
    let nested = vec![vec![1, 2], vec![3]];
    let mut flat = 0;
    for v in nested.iter().flatten() {
        flat += v;
    }
    Ok(vec![Op::log(format!("{} {} {} {} {}", total, taken, chained, filtered, flat))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "33 3 36 50 6", "{source}");
}

#[test]
fn strict_math_random_below_executes() {
    let source = strict_source(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    ctx.math_randomseed(42);
    let first = ctx.math_random_below(10).unwrap_or(0);
    let none = ctx.math_random_below(0).is_none();
    Ok(vec![Op::log(format!("{} {}", first >= 1 && first <= 10, none))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "true true", "{source}");
}

#[test]
fn strict_is_char_boundary_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = "aébc";
    let empty = "";
    let mut end = 2;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {} {}",
        text.is_char_boundary(0),
        text.is_char_boundary(1),
        text.is_char_boundary(2),
        text.is_char_boundary(3),
        text.is_char_boundary(5),
        empty.is_char_boundary(0),
        end
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(
        log_message(&source),
        "true true false true true true 1",
        "{source}"
    );
}

#[test]
fn strict_is_char_boundary_in_inlined_helper_execute() {
    let source = strict_source(
        r#"
fn short_name(name: &str, max_length: usize) -> String {
    if name.len() > max_length {
        let mut end = max_length - 1;
        while end > 0 && !name.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &name[..end])
    } else {
        name.to_owned()
    }
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = "aébcdb";
    let shown = short_name(&text, 3);
    Ok(vec![Op::log(shown)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a…", "{source}");
}

#[test]
fn strict_find_on_a_strip_prefix_rest_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let found = "xxaé".strip_prefix("xx").and_then(|rest| rest.find('é')).unwrap_or(99);
    let missing = "xxab".strip_prefix("xx").and_then(|rest| rest.find('z')).unwrap_or(99);
    let empty = "".strip_prefix("").and_then(|rest| rest.find('a')).unwrap_or(99);
    Ok(vec![Op::log(format!("{} {} {}", found, missing, empty))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "1 99 99", "{source}");
}

#[test]
fn strict_byte_string_literals_execute_exact_bytes() {
    let source = strict_source(
        r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty: &[u8] = b"";
    let plain: &[u8] = b"hello";
    let bom: &[u8] = b"\xef\xbb\xbf";
    let high: &[u8] = b"\xff\x80\x00a";
    let quoted: &[u8] = b"\"\\";
    let escaped: &[u8] = b"a\nb\r\t\0\x41\'";
    let bom_ok = bom == Bytes::new(vec![239u8, 187, 191]).as_bytes();
    let high_ok = high == Bytes::new(vec![255u8, 128, 0, 97]).as_bytes();
    let quoted_ok = quoted == Bytes::new(vec![34u8, 92]).as_bytes();
    let escaped_ok = escaped == Bytes::new(vec![97u8, 10, 98, 13, 9, 0, 65, 39]).as_bytes();
    let mut line: &[u8] = b"\xef\xbb\xbfhi";
    line = line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line);
    let plain_line: &[u8] = b"hi";
    let kept = plain_line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(plain_line);
    let direct = b"\xff\x80\x00a";
    let mut total = 0u32;
    for byte in direct.iter() {
        total += u32::from(*byte);
    }
    let rest = b"\xef\xbb\xbfhi".strip_prefix(b"\xef\xbb\xbf").unwrap_or(b"");
    let mut rest_total = 0u32;
    for byte in rest.iter() {
        rest_total += u32::from(*byte);
    }
    Ok(vec![Op::log(format!(
        "{} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {} {}",
        empty.len(),
        plain.len(),
        bom.len(),
        high.len(),
        quoted.len(),
        escaped.len(),
        bom_ok,
        high_ok,
        quoted_ok,
        escaped_ok,
        line.len(),
        kept.len(),
        direct[0],
        direct[2],
        total,
        rest[0],
        rest_total
    ))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(
        log_message(&source),
        "0 5 3 4 2 8 true true true true 2 2 255 0 480 104 209",
        "{source}"
    );
}

#[test]
fn strict_raw_byte_string_literals_execute_exact_bytes() {
    let source = strict_source(
        r###"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw: &[u8] = br#"a"\b"#;
    let hashed: &[u8] = br##"x"#y"##;
    let raw_ok = raw == Bytes::new(vec![97u8, 34, 92, 98]).as_bytes();
    let hashed_ok = hashed == Bytes::new(vec![120u8, 34, 35, 121]).as_bytes();
    Ok(vec![Op::log(format!(
        "{} {} {} {}",
        raw.len(),
        hashed.len(),
        raw_ok,
        hashed_ok
    ))])
}
"###,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "4 4 true true", "{source}");
}

#[test]
fn strict_rfind_on_a_strip_prefix_rest_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let found = "xxabcb".strip_prefix("xx").and_then(|rest| rest.rfind('b')).unwrap_or(99);
    let missing = "xxab".strip_prefix("xx").and_then(|rest| rest.rfind('z')).unwrap_or(99);
    let empty = "".strip_prefix("").and_then(|rest| rest.rfind('a')).unwrap_or(99);
    let multi = "xxaé".strip_prefix("xx").and_then(|rest| rest.rfind('é')).unwrap_or(99);
    Ok(vec![Op::log(format!("{} {} {} {}", found, missing, empty, multi))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "3 99 99 1", "{source}");
}

#[test]
fn strict_split_once_on_a_strip_prefix_rest_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let hit_parsed = "k=v=x".strip_prefix("k").and_then(|rest| rest.split_once('='));
    let hit = if let Some((a, b)) = hit_parsed { format!("{a}|{b}") } else { String::new() };
    let miss_parsed = "kabc".strip_prefix("k").and_then(|rest| rest.split_once('='));
    let miss = if let Some((a, b)) = miss_parsed { format!("{a}|{b}") } else { String::new() };
    let empty_parsed = "".strip_prefix("").and_then(|rest| rest.split_once('x'));
    let empty = if let Some((a, b)) = empty_parsed { format!("{a}|{b}") } else { String::new() };
    let sep_parsed = "xxab".strip_prefix("xx").and_then(|rest| rest.split_once(""));
    let empty_sep = if let Some((a, b)) = sep_parsed { format!("{a}|{b}") } else { String::new() };
    Ok(vec![Op::log(format!("{hit};{miss};{empty};{empty_sep}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "|v=x;;;|ab", "{source}");
}

#[test]
fn strict_rsplit_next_on_a_split_piece_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let hit_path = "c.txt?x".split('?').next().unwrap_or("");
    let hit = hit_path.rsplit('.').next().unwrap_or("");
    let miss_path = "abc?x".split('?').next().unwrap_or("");
    let miss = miss_path.rsplit('.').next().unwrap_or("");
    let empty_path = "".split('?').next().unwrap_or("");
    let empty = empty_path.rsplit('.').next().unwrap_or("");
    let multi_path = "aébéx?y".split('?').next().unwrap_or("");
    let multi = multi_path.rsplit('é').next().unwrap_or("");
    let mut out = String::new();
    out.push_str(hit);
    out.push_str(";");
    out.push_str(miss);
    out.push_str(";");
    out.push_str(empty);
    out.push_str(";");
    out.push_str(multi);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "txt;abc;;x", "{source}");
}

#[test]
fn strict_split_next_twice_then_collect_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut parts = "a.b.c.d".split('.');
    let first = parts.next().unwrap_or("");
    let second = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    let mut out = String::new();
    out.push_str(first);
    out.push_str(";");
    out.push_str(second);
    out.push_str(";");
    out.push_str(&rest.join("|"));
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a;b;c|d", "{source}");
}

#[test]
fn strict_iter_next_does_not_consume_the_vec_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec![10, 20, 30];
    let mut it = values.iter();
    let first = it.next().copied().unwrap_or(0);
    let mut total = 0;
    for v in &values {
        total += *v;
    }
    let second = it.next().copied().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{}", first, second, total))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "10;20;60", "{source}");
}

#[test]
fn strict_value_array_still_recognized_after_iter_next_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!([1, 2, 3]);
    let mut it = value.as_array().unwrap().iter();
    let first_ready = it.next().is_some();
    let second_ready = it.next().is_some();
    let rest: Vec<Value> = it.collect();
    let len = value.as_array().map(|a| a.len()).unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{};{}", first_ready, second_ready, len, rest.len()))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "true;true;3;1", "{source}");
}

#[test]
fn strict_bytes_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut it = "aé".bytes();
    let first = it.next().unwrap_or(0);
    let second = it.next().unwrap_or(0);
    let third = it.next().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{}", first, second, third))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "97;195;169", "{source}");
}

#[test]
fn strict_empty_split_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut parts = "ab".split("");
    let first = parts.next().unwrap_or("z");
    let second = parts.next().unwrap_or("z");
    let mut out = String::new();
    out.push_str(first);
    out.push_str(";");
    out.push_str(second);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), ";a", "{source}");
}

#[test]
fn strict_rev_and_bytes_iter_next_twice_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    use noctalia_rs::Utf8Text;
    let text = Utf8Text::new("aé");
    let mut reversed = vec![10, 20, 30].iter().rev();
    let r1 = reversed.next().copied().unwrap_or(0);
    let r2 = reversed.next().copied().unwrap_or(0);
    let mut bytes = text.as_bytes().iter();
    let b1 = bytes.next().copied().unwrap_or(0);
    let b2 = bytes.next().copied().unwrap_or(0);
    Ok(vec![Op::log(format!("{};{};{};{}", r1, r2, b1, b2))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "30;20;97;195", "{source}");
}

#[test]
fn strict_value_object_pair_loop_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({"a": 1, "b": 2});
    let mut count = 0;
    let mut sum = 0;
    for (k, v) in value.as_object().unwrap().iter() {
        let _ = k;
        count += 1;
        sum += v.as_i64().unwrap_or(0);
    }
    Ok(vec![Op::log(format!("{};{}", count, sum))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "2;3", "{source}");
}

#[test]
fn strict_map_values_and_iter_next_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = HashMap::new();
    map.insert("b".to_owned(), 2);
    map.insert("a".to_owned(), 1);
    let mut values = map.values();
    let v1 = values.next().copied().unwrap_or(0);
    let v2 = values.next().copied().unwrap_or(0);
    let mut pairs = map.iter();
    let first_pair = pairs.next().is_some();
    let second_pair = pairs.next().is_some();
    Ok(vec![Op::log(format!("{};{};{};{}", v1, v2, first_pair, second_pair))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "1;2;true;true", "{source}");
}

#[test]
fn strict_empty_value_object_pair_loop_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({});
    let mut count = 0;
    for (k, v) in value.as_object().unwrap().iter() {
        let _ = k;
        let _ = v;
        count += 1;
    }
    Ok(vec![Op::log(format!("{}", count))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "0", "{source}");
}

#[test]
fn strict_map_iter_enumerate_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = HashMap::new();
    map.insert("b".to_owned(), 2);
    map.insert("a".to_owned(), 1);
    let mut index_sum = 0;
    let mut seen = String::new();
    for (index, pair) in map.iter().enumerate() {
        let (k, v) = pair;
        index_sum += index;
        seen.push_str(k);
        seen.push_str(&v.to_string());
    }
    Ok(vec![Op::log(format!("{};{}", index_sum, seen))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "1;a1b2", "{source}");
}

#[test]
fn strict_split_at_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (a, b) = "aébc".split_at(3);
    let (c, d) = "".split_at(0);
    let (e, f) = "éx".split_at(2);
    let mut out = String::new();
    out.push_str(a);
    out.push_str("|");
    out.push_str(b);
    out.push_str("|");
    out.push_str(c);
    out.push_str("|");
    out.push_str(d);
    out.push_str("|");
    out.push_str(e);
    out.push_str("|");
    out.push_str(f);
    Ok(vec![Op::log(out)])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "aé|bc|||é|x", "{source}");
}

#[test]
fn strict_split_inclusive_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut out = String::new();
    for part in "a\nbé\nc".split_inclusive('\n') {
        out.push_str(part);
        out.push_str("|");
    }
    let mut empty_parts = String::new();
    for part in "".split_inclusive('\n') {
        empty_parts.push_str(part);
        empty_parts.push_str("|");
    }
    let mut whole = String::new();
    for part in "éx".split_inclusive('\n') {
        whole.push_str(part);
        whole.push_str("|");
    }
    let mut empty_sep = String::new();
    for part in "abé".split_inclusive("") {
        empty_sep.push_str(part);
        empty_sep.push_str("|");
    }
    Ok(vec![Op::log(format!("{out};{empty_parts};{whole};{empty_sep}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a\n|bé\n|c|;;éx|;|a|b|é|", "{source}");
}

#[test]
fn strict_trim_matches_char_is_whitespace_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let both = " \t\u{a0}éxé\u{2003}\n ".trim_matches(char::is_whitespace);
    let head = "é\u{a0}x ".trim_start_matches(char::is_whitespace);
    let tail = " é\u{a0}".trim_end_matches(char::is_whitespace);
    let empty = "".trim_matches(char::is_whitespace);
    let all = " \u{3000}\t".trim_matches(char::is_whitespace);
    Ok(vec![Op::log(format!("{both};{head};{tail};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "éxé;é\u{a0}x ; é;;", "{source}");
}

#[test]
fn strict_trim_matches_contains_const_closure_execute() {
    let source = strict_source(
        r#"
const LUA_WS: [char; 6] = [' ', '\t', '\n', '\u{b}', '\u{c}', '\r'];
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let both = " \t\x0bex\u{b} ".trim_matches(|c: char| LUA_WS.contains(&c));
    let head = "\n\u{c}é ".trim_start_matches(|c: char| LUA_WS.contains(&c));
    let tail = " é\r\n".trim_end_matches(|c: char| LUA_WS.contains(&c));
    let empty = "".trim_matches(|c: char| LUA_WS.contains(&c));
    let all = " \t\n".trim_matches(|c: char| LUA_WS.contains(&c));
    Ok(vec![Op::log(format!("{both};{head};{tail};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "ex;é ; é;;", "{source}");
}

#[test]
fn strict_trim_matches_contains_multibyte_const_execute() {
    let source = strict_source(
        r#"
const EDGE: [char; 3] = ['é', ' ', '\t'];
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = "ééxé ".trim_matches(|c: char| EDGE.contains(&c));
    let sliced = "ééxé ".trim_matches(|c: char| EDGE[..].contains(&c));
    Ok(vec![Op::log(format!("{v};{sliced}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "x;x", "{source}");
}

#[test]
fn strict_trim_matches_whitespace_and_newline_closure_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let head = " \t\u{a0}x\n y".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let stopped = "\n\u{a0}x".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let empty = "".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    let all = " \u{2003}".trim_start_matches(|ch: char| ch.is_whitespace() && ch != '\n');
    Ok(vec![Op::log(format!("{head};{stopped};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "x\n y;\n\u{a0}x;;", "{source}");
}

#[test]
fn strict_trim_matches_equality_chain_closure_execute() {
    let source = strict_source(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = " \t\né12 \r\x0c".trim_matches(|c: char| c == ' ' || c == '\t' || c == '\n' || c == '\r' || c == '\x0b' || c == '\x0c');
    let empty = "".trim_matches(|c: char| c == ' ');
    let all = "   ".trim_matches(|c: char| c == ' ');
    let long = "aaabzrr".trim_matches(|c: char| c == 'a' || c == 'b' || c == 'c' || c == 'd' || c == 'e' || c == 'f' || c == 'g' || c == 'h' || c == 'i' || c == 'j' || c == 'k' || c == 'l' || c == 'm' || c == 'n' || c == 'o' || c == 'p' || c == 'q' || c == 'r');
    Ok(vec![Op::log(format!("{v};{empty};{all};{long}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "é12;;;z", "{source}");
}

#[test]
fn strict_trim_matches_named_predicates_execute() {
    let source = strict_source(
        r#"
fn is_lua_space(character: char) -> bool {
    matches!(character, ' ' | '\t' | '\n' | '\u{000b}' | '\u{000c}' | '\r')
}
fn is_space(c: char) -> bool {
    c.is_ascii_whitespace()
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let named = " \téx\t ".trim_matches(is_lua_space);
    let named_closure = " \n\tx ".trim_start_matches(|character: char| is_lua_space(character) && character != '\n');
    let space_named = "  é  ".trim_matches(is_space);
    let space_or_punct = ",.;éx! ".trim_start_matches(|c: char| is_space(c) || matches!(c, ',' | ';' | ':' | '.' | '!' | '?'));
    let empty = "".trim_matches(is_lua_space);
    let all = " \t".trim_matches(is_space);
    Ok(vec![Op::log(format!("{named};{named_closure};{space_named};{space_or_punct};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "éx;\n\tx ;é;éx! ;;", "{source}");
}

#[test]
fn strict_trim_matches_negated_named_call_execute() {
    let source = strict_source(
        r#"
fn email_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '%' | '+' | '-')
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = "!!a@bé!!".trim_matches(|c: char| !email_char(c) && c != '@');
    let empty = "".trim_matches(|c: char| !email_char(c) && c != '@');
    let all = "!!".trim_matches(|c: char| !email_char(c) && c != '@');
    Ok(vec![Op::log(format!("{v};{empty};{all}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "a@b;;", "{source}");
}

#[test]
fn strict_trim_matches_named_predicate_ignores_call_site_shadow() {
    let source = strict_source(
        r#"
const EDGE: [char; 2] = [' ', '\t'];
fn is_edge(c: char) -> bool {
    EDGE.contains(&c)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let EDGE = "shadow";
    let v = " é ".trim_matches(is_edge);
    let digits = "121a212".trim_matches(|c: char| c.is_digit(10));
    Ok(vec![Op::log(format!("{v};{digits};{EDGE}"))])
}
"#,
        EntryKind::Service,
    );
    assert_eq!(log_message(&source), "é;a;shadow", "{source}");
}
