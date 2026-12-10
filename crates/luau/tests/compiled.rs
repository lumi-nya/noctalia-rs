use noctalia_rs::{Context, Op};
use noctalia_rs_compiler::EntryKind;
use serde_json::{Value, json};

pub mod common;
use common::{ContextBuilder, OptionsBuilder, dispatch_ops, rust_ops};

#[expect(
    clippy::too_many_arguments,
    reason = "matches the shared test context shape"
)]
fn context(entry: &str, event: &str, payload: Value, state: Value) -> Context {
    ContextBuilder::new(entry, event)
        .payload(payload)
        .config(json!({ "message": "Hello" }))
        .state(state)
        .data_dir("/tmp/noctalia-compiled")
        .translations(json!({ "greet": { "label": "Hello {name}" } }))
        .build()
}

fn compiled_source(entry: &str, handler: &str, kind: EntryKind) -> String {
    OptionsBuilder::new(entry)
        .state_key("hello.state")
        .kind(kind)
        .keys(&["message"])
        .compile(handler)
}

fn ops(entry: &str, source: &str, ctx: &Context) -> Vec<Value> {
    dispatch_ops(entry, source, ctx)
}

#[test]
fn hello_widget_matches_the_native_handler() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" || ctx.event == "click" {
        let message = ctx.config_str("message").unwrap_or_default().into_owned();
        Ok(vec![Op::BarText { text: message }])
    } else {
        Ok(Vec::new())
    }
}
"#;
    let source = compiled_source("hello_widget", handler, EntryKind::Widget);
    let state = json!({});

    let load = context(
        "hello_widget",
        "render",
        json!({ "source": "load" }),
        state.clone(),
    );
    let update = context(
        "hello_widget",
        "render",
        json!({ "source": "update" }),
        state.clone(),
    );
    let expected = {
        let mut ops = native_hello(&load);
        ops.extend(native_hello(&update));
        rust_ops(ops)
    };
    let actual = ops(
        "hello_widget",
        &source,
        &context("hello_widget", "update", json!({}), state),
    );
    assert_eq!(actual, expected);
}

fn native_hello(ctx: &Context) -> Vec<Op> {
    if ctx.event == "render" || ctx.event == "click" {
        let message =
            ctx.config_str("message").unwrap_or_default().into_owned();
        vec![Op::BarText { text: message }]
    } else {
        Vec::new()
    }
}

#[test]
fn activate_payload_matches_the_native_handler() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "activate" => {
            let id = ctx.payload_str("id").unwrap_or_default();
            let prefix = ctx.config_str("message").unwrap_or_default();
            let status = format!("{}:{}", prefix, id);
            Ok(vec![Op::log(status), Op::state("service.status", json!({ "id": id }))])
        }
        _ => Ok(Vec::new()),
    }
}
"#;
    let source =
        compiled_source("activate_payload", handler, EntryKind::Service);
    let payload = json!({ "id": "timer-1" });
    let expected = rust_ops(native_activate(&context(
        "activate_payload",
        "activate",
        payload.clone(),
        json!({}),
    )));
    let actual = ops(
        "activate_payload",
        &source,
        &context("activate_payload", "activate", payload, json!({})),
    );
    assert_eq!(actual, expected);
}

fn native_activate(ctx: &Context) -> Vec<Op> {
    match ctx.event.as_str() {
        "activate" => {
            let id = ctx.payload_str("id").unwrap_or_default();
            let prefix = ctx.config_str("message").unwrap_or_default();
            let status = format!("{}:{}", prefix, id);
            vec![
                Op::log(status),
                Op::state("service.status", json!({ "id": id })),
            ]
        }
        _ => Vec::new(),
    }
}

#[test]
fn ui_tree_matches_the_native_handler() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let label = ctx.state_value::<String>("label").unwrap_or_default();
    let tree = ui::column(
        json!({ "id": "root", "gap": 4 }),
        vec![
            ui::label(json!({ "id": "title", "text": label })),
            ui::button(json!({ "id": "save", "label": "Save" })),
        ],
    );
    Ok(vec![Op::PanelRender { tree }])
}
"#;
    let source = compiled_source("ui_tree", handler, EntryKind::Panel);
    let state = json!({
        "label": "ready",
        "hello.state": { "label": "ready" }
    });

    let expected = {
        let load = context(
            "ui_tree",
            "render",
            json!({ "source": "load" }),
            state.clone(),
        );
        let update = context("ui_tree", "render", json!({}), state.clone());
        let mut ops = native_panel(&load);
        ops.extend(native_panel(&update));
        rust_ops(ops)
    };
    let actual = ops(
        "ui_tree",
        &source,
        &context("ui_tree", "update", json!({}), state),
    );
    assert_eq!(actual, expected);
}

fn native_panel(ctx: &Context) -> Vec<Op> {
    let label = ctx.state_value::<String>("label").unwrap_or_default();
    let tree = noctalia_rs::ui::column(
        json!({ "id": "root", "gap": 4 }),
        vec![
            noctalia_rs::ui::label(json!({ "id": "title", "text": label })),
            noctalia_rs::ui::button(json!({ "id": "save", "label": "Save" })),
        ],
    );
    vec![Op::PanelRender { tree }]
}

#[test]
fn early_return_compiles_and_runs() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event != "update" {
        return Ok(Vec::new());
    }
    Ok(vec![Op::log("tick".to_owned())])
}
"#;
    let source = compiled_source("early_return", handler, EntryKind::Service);
    let update = context("early_return", "update", json!({}), json!({}));
    let expected = rust_ops(native_early(&update));
    let actual = ops("early_return", &source, &update);
    assert_eq!(actual, expected);
}

fn native_early(ctx: &Context) -> Vec<Op> {
    if ctx.event != "update" {
        Vec::new()
    } else {
        vec![Op::log("tick")]
    }
}

#[test]
fn launcher_with_a_payload_default_arm_starts() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            Ok(vec![Op::LauncherResults { text, rows: vec![] }])
        }
        _ => {
            let source = ctx.payload_str("source").unwrap_or_default();
            Ok(vec![Op::log(source)])
        }
    }
}
"#;
    let source =
        compiled_source("launcher_payload", handler, EntryKind::Launcher);
    let update = context(
        "launcher_payload",
        "update",
        json!({ "source": "update" }),
        json!({}),
    );
    let expected = rust_ops(native_launcher(&update));
    let actual = ops("launcher_payload", &source, &update);
    assert_eq!(actual, expected);
}

fn native_launcher(ctx: &Context) -> Vec<Op> {
    match ctx.event.as_str() {
        "query" => {
            let text = ctx.payload_str("text").unwrap_or_default();
            vec![Op::LauncherResults {
                text,
                rows: Vec::new(),
            }]
        }
        _ => {
            let source = ctx.payload_str("source").unwrap_or_default();
            vec![Op::log(source)]
        }
    }
}

#[test]
fn inlined_module_helpers_match_the_native_handler() {
    let source = r#"
mod widget;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    widget::handle(ctx)
}
"#;
    let widget = r#"
use noctalia_rs::{Context, Op, Result};

fn ensure(ctx: &Context, ops: &mut Vec<Op>) {
    if ctx.event == "render" {
        ops.push(Op::BarText { text: ctx.config_str("message").unwrap_or_default().into_owned() });
    }
}

fn label(ctx: &Context) -> String {
    format!("event={}", ctx.event)
}

pub fn handle(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    ensure(ctx, &mut ops);
    ops.push(Op::log(label(ctx)));
    Ok(ops)
}
"#;
    let modules = [noctalia_rs_compiler::Module {
        path: "widget",
        source: widget,
    }];
    let compiled = noctalia_rs_compiler::compile(
        source,
        &OptionsBuilder::new("inlined")
            .state_key("hello.state")
            .keys(&["message"])
            .modules(&modules)
            .build(),
    )
    .expect("compile")
    .source;
    let ctx = context("inlined", "render", json!({}), json!({}));
    let mut expected = rust_ops(vec![
        Op::BarText {
            text: "Hello".to_owned(),
        },
        Op::log("event=render"),
    ]);
    expected.extend(expected.clone());
    assert_eq!(ops("inlined", &compiled, &ctx), expected);
}

#[test]
fn unconditional_handler_dispatches_the_real_event() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(ctx.event.to_owned())])
}
"#;
    let source = compiled_source("runtime_event", handler, EntryKind::Widget);
    let update = context("runtime_event", "render", json!({}), json!({}));
    let click = context("runtime_event", "click", json!({}), json!({}));
    noctalia_rs_luau::dispatch(&update, &[("runtime_event", &source)])
        .expect("warm vm");
    assert_eq!(
        ops("runtime_event", &source, &update),
        rust_ops(vec![Op::log("render")])
    );
    assert_eq!(
        ops("runtime_event", &source, &click),
        rust_ops(vec![Op::log("click")])
    );
}

#[test]
fn default_branches_log_for_non_matching_events() {
    for (name, condition) in [
        ("positive_default", "ctx.event == \"click\""),
        ("negative_default", "ctx.event != \"click\""),
    ] {
        let handler = format!(
            "fn handler(ctx: &Context) -> Result<Vec<Op>> {{\n    if {condition} {{\n        Ok(vec![Op::log(\"A\")])\n    }} else {{\n        Ok(vec![Op::log(\"B\")])\n    }}\n}}\n"
        );
        let source = compiled_source(name, &handler, EntryKind::Widget);
        let click_ctx = context(name, "click", json!({}), json!({}));
        noctalia_rs_luau::dispatch(&click_ctx, &[(name, &source)])
            .expect("warm vm");
        let hover_ctx = context(name, "hover", json!({}), json!({}));
        let hover = ops(name, &source, &hover_ctx);
        let click = ops(name, &source, &click_ctx);
        let first = if condition.contains("!=") { "A" } else { "B" };
        assert_eq!(hover, rust_ops(vec![Op::log(first)]), "{name} hover");
        assert_eq!(
            click,
            rust_ops(vec![Op::log(if first == "A" { "B" } else { "A" })]),
            "{name} click"
        );
    }
}

fn every_op(ops: &[Op]) -> Vec<Value> {
    ops.iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

fn all_ops(entry: &str, source: &str, ctx: &Context) -> Vec<Value> {
    noctalia_rs_luau::dispatch(ctx, &[(entry, source)])
        .expect("dispatch")
        .iter()
        .map(|op| serde_json::to_value(op).expect("serialize"))
        .collect()
}

#[test]
fn stream_callback_ops_match_the_native_handler() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    if ctx.event == "load" {
        ops.push(Op::run_stream(json!(["tail", "-f"]), "stream"));
        ops.push(Op::state_watch("key", "watch"));
    }
    if ctx.event == "host_callback" && ctx.payload_str("id").as_deref() == Some("stream") {
        let line = ctx.payload_arg(0).and_then(Value::as_str).unwrap_or_default();
        ops.push(Op::state("line", json!(line)));
    }
    Ok(ops)
}
"#;
    let source =
        compiled_source("stream_callback", handler, EntryKind::Service);
    let load = context(
        "stream_callback",
        "load",
        json!({ "source": "load" }),
        json!({}),
    );
    let expected = every_op(&native_stream(&load));
    let actual = all_ops("stream_callback", &source, &load);
    assert_eq!(actual, expected);
    assert_eq!(actual[0]["path"], json!(["runStream"]));

    let callback = context(
        "stream_callback",
        "host_callback",
        json!({ "id": "stream", "args": ["hello"] }),
        json!({}),
    );
    let expected = every_op(&native_stream(&callback));
    let actual = all_ops("stream_callback", &source, &callback);
    assert_eq!(actual, expected);
    assert_eq!(actual[0]["value"], "hello");
}

fn native_stream(ctx: &Context) -> Vec<Op> {
    let mut ops = Vec::new();
    if ctx.event == "load" {
        ops.push(Op::run_stream(json!(["tail", "-f"]), "stream"));
        ops.push(Op::state_watch("key", "watch"));
    }
    if ctx.event == "host_callback"
        && ctx.payload_str("id").as_deref() == Some("stream")
    {
        let line = ctx
            .payload_arg(0)
            .and_then(Value::as_str)
            .unwrap_or_default();
        ops.push(Op::state("line", json!(line)));
    }
    ops
}

#[test]
fn json_value_breadth_matches_the_native_handler() {
    let handler = r#"
use serde_json::Map;

fn describe(value: Value) -> String {
    let kind = if value.is_null() {
        "null"
    } else if value.is_string() {
        "string"
    } else if value.is_number() {
        "number"
    } else if value.is_boolean() {
        "boolean"
    } else if value.is_array() {
        "array"
    } else {
        "other"
    };
    format!("{kind}:{}", value.to_string())
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let mut props = Map::new();
    props.insert("text".to_owned(), json!("hi"));
    props.insert("count".to_owned(), json!(2));
    props.insert("flag".to_owned(), json!(true));
    if !props.contains_key("color") {
        props.insert("color".to_owned(), json!("red"));
    }
    let mut object = Value::Object(props);
    object["extra"] = json!([1, 2]);
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let count = object["count"].as_i64().unwrap_or_default();
    let ratio = object["count"].as_f64().unwrap_or(0.5);
    let missing = object.get("missing");
    let absent = missing.is_none() && json!(null).is_null();
    let flag = object["flag"].as_bool().unwrap_or(false);
    let array = object["extra"].as_array().map(|items| items.len()).unwrap_or(0);
    let object_keys = object.as_object().map(|map| map.len()).unwrap_or(0);
    let decoded = serde_json::from_str::<Value>(&object.to_string()).unwrap_or(Value::Null);
    let round = decoded["extra"].as_array().map(|items| items.len()).unwrap_or(0);
    let mut store = Map::new();
    store.entry("hits".to_owned()).or_insert(json!(0));
    store.entry("hits".to_owned()).or_insert(json!(9));
    let hits = store.get("hits").and_then(Value::as_i64).unwrap_or_default();
    let mut cloned = store.clone();
    cloned.insert("extra".to_owned(), json!("kept"));
    let original = store.len();
    let mut taken = Some(json!(4));
    let removed = taken.take().unwrap_or(Value::Null);
    let removed_number = removed.as_u64().unwrap_or_default();
    ops.push(Op::log(format!(
        "{text}|{count}|{ratio}|{absent}|{flag}|{array}|{object_keys}|{round}|{hits}|{original}|{removed_number}"
    )));
    ops.push(Op::log(describe(json!(null))));
    ops.push(Op::log(describe(json!("s"))));
    ops.push(Op::log(describe(json!(7))));
    ops.push(Op::log(describe(json!([1]))));
    ops.push(Op::log(describe(json!({ "a": 1 }))));
    Ok(ops)
}
"#;
    let source = compiled_source("json_breadth", handler, EntryKind::Service);
    let state = json!({});
    let ctx = context("json_breadth", "load", json!({}), state);
    assert_eq!(
        ops("json_breadth", &source, &ctx),
        rust_ops(native_json(&ctx))
    );
}

fn native_json(_ctx: &Context) -> Vec<Op> {
    use serde_json::Map;

    fn describe(value: Value) -> String {
        let kind = if value.is_null() {
            "null"
        } else if value.is_string() {
            "string"
        } else if value.is_number() {
            "number"
        } else if value.is_boolean() {
            "boolean"
        } else if value.is_array() {
            "array"
        } else {
            "other"
        };
        format!("{kind}:{value}")
    }

    let mut ops = Vec::new();
    let mut props = Map::new();
    props.insert("text".to_owned(), json!("hi"));
    props.insert("count".to_owned(), json!(2));
    props.insert("flag".to_owned(), json!(true));
    if !props.contains_key("color") {
        props.insert("color".to_owned(), json!("red"));
    }
    let mut object = Value::Object(props);
    object["extra"] = json!([1, 2]);
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let count = object["count"].as_i64().unwrap_or_default();
    let ratio = object["count"].as_f64().unwrap_or(0.5);
    let missing = object.get("missing");
    let absent = missing.is_none() && json!(null).is_null();
    let flag = object["flag"].as_bool().unwrap_or(false);
    let array = object["extra"]
        .as_array()
        .map(|items| items.len())
        .unwrap_or(0);
    let object_keys = object.as_object().map(|map| map.len()).unwrap_or(0);
    let decoded = serde_json::from_str::<Value>(&object.to_string())
        .unwrap_or(Value::Null);
    let round = decoded["extra"]
        .as_array()
        .map(|items| items.len())
        .unwrap_or(0);
    let mut store = Map::new();
    store.entry("hits".to_owned()).or_insert(json!(0));
    store.entry("hits".to_owned()).or_insert(json!(9));
    let hits = store
        .get("hits")
        .and_then(Value::as_i64)
        .unwrap_or_default();
    let mut cloned = store.clone();
    cloned.insert("extra".to_owned(), json!("kept"));
    let original = store.len();
    let mut taken = Some(json!(4));
    let removed = taken.take().unwrap_or(Value::Null);
    let removed_number = removed.as_u64().unwrap_or_default();
    ops.push(Op::log(format!(
        "{text}|{count}|{ratio}|{absent}|{flag}|{array}|{object_keys}|{round}|{hits}|{original}|{removed_number}"
    )));
    ops.push(Op::log(describe(json!(null))));
    ops.push(Op::log(describe(json!("s"))));
    ops.push(Op::log(describe(json!(7))));
    ops.push(Op::log(describe(json!([1]))));
    ops.push(Op::log(describe(json!({ "a": 1 }))));
    ops
}

#[test]
fn json_null_flags_and_map_chains_match_the_native_handler() {
    let handler = r#"
use serde_json::Map;

fn put(map: &mut Map, value: Value) {
    map.insert("v".to_owned(), value);
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let mut map = Map::new();
    map.insert("b".to_owned(), json!(2));
    map.insert("a".to_owned(), json!(1));
    let keys: Vec<String> = map.keys().cloned().collect();
    let pair_keys: Vec<String> = map.iter().map(|(key, _)| key.clone()).collect();
    let vals: Vec<Value> = map.values().take(1).cloned().collect();
    let filtered: Vec<String> = map
        .iter()
        .filter(|(_, value)| value.as_i64().unwrap_or(0) > 1)
        .map(|(key, _)| key.clone())
        .collect();
    let skipped: Vec<String> = map.keys().skip(1).cloned().collect();
    let mut plain = Vec::new();
    for (key, value) in &map {
        plain.push(format!("{key}={value}"));
    }
    let one: Vec<String> = map.keys().cloned().collect();
    let flag = json!(false).as_bool().unwrap_or(true);
    ops.push(Op::log(format!(
        "{}|{}|{}|{}|{}|{}|{}|{flag}",
        keys.join(","),
        pair_keys.join(","),
        vals.len(),
        filtered.join(","),
        skipped.join(","),
        plain.join(","),
        one.join(",")
    )));
    Ok(ops)
}
"#;
    let source = compiled_source("json_chains", handler, EntryKind::Service);
    assert!(source.contains(noctalia_rs_luau::ARRAY_MARKER));
    let state = json!({});
    let ctx = context("json_chains", "load", json!({}), state);
    assert_eq!(
        ops("json_chains", &source, &ctx),
        rust_ops(native_json_chains(&ctx))
    );
}

fn native_json_chains(_ctx: &Context) -> Vec<Op> {
    use serde_json::Map;

    let mut ops = Vec::new();
    let mut map = Map::new();
    map.insert("b".to_owned(), json!(2));
    map.insert("a".to_owned(), json!(1));
    let keys: Vec<String> = map.keys().cloned().collect();
    let pair_keys: Vec<String> =
        map.iter().map(|(key, _)| key.clone()).collect();
    let vals: Vec<Value> = map.values().take(1).cloned().collect();
    let filtered: Vec<String> = map
        .iter()
        .filter(|(_, value)| value.as_i64().unwrap_or(0) > 1)
        .map(|(key, _)| key.clone())
        .collect();
    let skipped: Vec<String> = map.keys().skip(1).cloned().collect();
    let mut plain = Vec::new();
    for (key, value) in &map {
        plain.push(format!("{key}={value}"));
    }
    let one: Vec<String> = map.keys().cloned().collect();
    let flag = json!(false).as_bool().unwrap_or(true);
    ops.push(Op::log(format!(
        "{}|{}|{}|{}|{}|{}|{}|{flag}",
        keys.join(","),
        pair_keys.join(","),
        vals.len(),
        filtered.join(","),
        skipped.join(","),
        plain.join(","),
        one.join(",")
    )));
    ops
}

#[test]
fn newtype_and_nested_values_reach_the_host_when_non_null() {
    let handler = r#"
struct Holder(Value);

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let nested = ((json!("a"), json!(2)), json!(3));
    let (inner, _) = nested;
    let (_, name) = inner;
    let holder = Holder(name);
    let mut map = serde_json::Map::new();
    map.insert("k".to_owned(), holder.0);
    let value = ctx.setting("flag").unwrap_or(Value::Null);
    ops_push(value.is_null());
    Ok(vec![Op::state("seen", json!(map))])
}

fn ops_push(_flag: bool) {}
"#;
    let source = compiled_source("newtype_chain", handler, EntryKind::Service);
    let state = json!({});
    let ctx = context("newtype_chain", "load", json!({}), state);
    assert_eq!(
        ops("newtype_chain", &source, &ctx),
        rust_ops(native_newtype_chain(&ctx))
    );
}

fn native_newtype_chain(_ctx: &Context) -> Vec<Op> {
    use serde_json::Map;

    let nested = ((json!("a"), json!(2)), json!(3));
    let (inner, _) = nested;
    let (_, name) = inner;
    let mut map = Map::new();
    map.insert("k".to_owned(), name);
    vec![Op::state("seen", json!(map))]
}

#[test]
fn tuple_fields_helpers_and_newtypes_reach_the_host_when_non_null() {
    let handler = r#"
struct Holder { pair: (Value, Value) }
struct Inner(Value);
struct Outer(Inner);

fn make() -> (Value, Value) { (json!("a"), json!(2)) }

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder { pair: (json!("field"), json!(1)) };
    let (_, from_field) = holder.pair;
    let (_, from_helper) = make();
    let outer = Outer(Inner(json!("newtype")));
    let value = ctx.setting("flag").unwrap_or(Value::Null);
    let _ = value;
    Ok(vec![Op::state("field", json!(from_field)),
            Op::state("helper", json!(from_helper)),
            Op::state("newtype", json!(outer.0.0))])
}
"#;
    let source = compiled_source("tuple_paths", handler, EntryKind::Service);
    let state = json!({});
    let ctx = context("tuple_paths", "load", json!({}), state);
    assert_eq!(
        ops("tuple_paths", &source, &ctx),
        rust_ops(native_tuple_paths(&ctx))
    );
}

fn native_tuple_paths(_ctx: &Context) -> Vec<Op> {
    vec![
        Op::state("field", json!(1)),
        Op::state("helper", json!(2)),
        Op::state("newtype", json!("newtype")),
    ]
}

#[test]
fn round_nine_chains_reach_the_host_when_non_null() {
    let handler = r#"
struct Holder { pair: (Value, Value) }
fn make() -> (Value, Value) { (json!(1), json!("a")) }
fn passthrough(t: (Value, Value)) -> (Value, Value) { t }
static PAIR: (Value, Value) = (json!(2), json!("s"));

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let t = make();
    let (_, from_local) = t;
    let (_, from_helper) = passthrough(make());
    let mut holder = Holder { pair: make() };
    holder = Holder { pair: (json!(3), json!(4)) };
    let (_, from_field) = holder.pair;
    let (_, from_static) = PAIR;
    Ok(vec![Op::state("local", json!(from_local)),
            Op::state("helper", json!(from_helper)),
            Op::state("field", json!(from_field)),
            Op::state("static", json!(from_static))])
}
"#;
    let source = compiled_source("chain9", handler, EntryKind::Service);
    let ctx = context("chain9", "load", json!({}), json!({}));
    assert_eq!(ops("chain9", &source, &ctx), rust_ops(native_chain9(&ctx)));
}

fn native_chain9(_ctx: &Context) -> Vec<Op> {
    vec![
        Op::state("local", json!("a")),
        Op::state("helper", json!("a")),
        Op::state("field", json!(4)),
        Op::state("static", json!("s")),
    ]
}

fn duplicated(ops: Vec<Op>) -> Vec<Value> {
    let values = rust_ops(ops);
    [values.clone(), values].concat()
}

#[test]
fn chars_iterator_keeps_utf8_boundaries() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let multibyte = "éab";
    let mut chars = multibyte.chars();
    let first = format!("{}{}", chars.next().unwrap_or(' '), chars.as_str());
    let rest = multibyte.chars().skip(1).as_str();
    let taken = multibyte.chars().take(2).collect::<String>();
    let full = multibyte.chars().collect::<String>();
    let empty = "".chars().collect::<String>();
    let ascii = "abc";
    let ascii_rest = ascii.chars().skip(1).as_str();
    Ok(vec![
        Op::BarText { text: format!("{first}|{rest}|{taken}|{full}|{empty}") },
        Op::BarText { text: format!("{ascii_rest}") },
    ])
}
"#;
    let source = compiled_source("chars", handler, EntryKind::Widget);
    let actual = ops(
        "chars",
        &source,
        &context("chars", "update", json!({}), json!({})),
    );
    let expected = duplicated(vec![
        Op::BarText {
            text: "éab|ab|éa|éab|".to_owned(),
        },
        Op::BarText {
            text: "bc".to_owned(),
        },
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn keyword_and_plain_bindings_do_not_share_lua_names() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let end = 1;
    let __kw_end = 2;
    let first = format!("{end}|{__kw_end}");
    let nested = {
        let __kw_end = 4;
        let end = 3;
        format!("{end}|{__kw_end}")
    };
    let reversed = {
        let other_end = 5;
        let end = 6;
        format!("{end}|{other_end}")
    };
    Ok(vec![
        Op::BarText { text: first },
        Op::BarText { text: nested },
        Op::BarText { text: reversed },
    ])
}
"#;
    let source = compiled_source("names", handler, EntryKind::Widget);
    let actual = ops(
        "names",
        &source,
        &context("names", "update", json!({}), json!({})),
    );
    let expected = duplicated(vec![
        Op::BarText {
            text: "1|2".to_owned(),
        },
        Op::BarText {
            text: "3|4".to_owned(),
        },
        Op::BarText {
            text: "6|5".to_owned(),
        },
    ]);
    assert_eq!(actual, expected);
}

#[test]
fn local_names_shadow_ui_helpers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let callback = |value: &str| value.to_owned();
    let call = |value: &str| value.to_owned();
    let node = |value: &str| value.to_owned();
    let button = |value: &str| value.to_owned();
    Ok(vec![Op::BarText { text: format!(
        "{}|{}|{}|{}",
        callback("callback"), call("call"), node("node"), button("button")
    ) }])
}
"#;
    let source = compiled_source("locals", handler, EntryKind::Widget);
    let actual = ops(
        "locals",
        &source,
        &context("locals", "update", json!({}), json!({})),
    );
    let expected = duplicated(vec![Op::BarText {
        text: "\"callback\"|\"call\"|\"node\"|\"button\"".to_owned(),
    }]);
    assert_eq!(actual, expected);
}

#[test]
fn float_max_and_min_ignore_nan_like_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let larger = f64::max(f64::NAN, 2.0);
    let smaller = f64::min(f64::NAN, 2.0);
    let integer = i64::max(3, 4);
    Ok(vec![Op::BarText { text: format!("{larger}|{smaller}|{integer}") }])
}
"#;
    let source = compiled_source("nan", handler, EntryKind::Widget);
    let actual = ops(
        "nan",
        &source,
        &context("nan", "update", json!({}), json!({})),
    );
    assert_eq!(
        actual,
        duplicated(vec![Op::BarText {
            text: "2|2|4".to_owned()
        }])
    );
}

#[test]
fn review_z_match_guards_and_slices() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let numbers = [1, 2, 3];
    let slice = match numbers {
        [first, .., last] => format!("{first}{last}"),
        _ => String::new(),
    };
    let guarded = match 2 {
        value if value == 1 => "one".to_owned(),
        value if value == 2 => "two".to_owned(),
        _ => "other".to_owned(),
    };
    let empty: Option<i64> = None;
    let none = match empty {
        Some(value) => format!("{value}"),
        None => "none".to_owned(),
    };
    Ok(vec![Op::BarText { text: format!("{slice}|{guarded}|{none}") }])
}
"#;
    let source = compiled_source("zguard", handler, EntryKind::Widget);
    let actual = ops(
        "zguard",
        &source,
        &context("zguard", "update", json!({}), json!({})),
    );
    assert_eq!(
        actual,
        duplicated(vec![Op::BarText {
            text: "13|two|none".to_owned()
        }])
    );
}

#[test]
fn review_gg_short_circuit_scopes_and_match_fallbacks() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 7;
    let mut total = 0;
    let hit = if let Some(a) = Some(1) && let Some(b) = Some(2) {
        total = total + 100;
        format!("{a}{b}")
    } else {
        "miss".to_owned()
    };
    let miss = if let Some(_) = None && let Some(c) = { total = total + 1; Some(b2()) } {
        format!("{c}")
    } else {
        format!("{n}|{total}")
    };
    let later = if let Some(x) = Some(3) && let Some(y) = Some(x + 1) {
        y
    } else {
        0
    };
    let iter = "éx".chars();
    {
        let iter = "block".to_owned();
        let _ = iter;
    }
    let first = iter.next();
    let rest = iter.as_str();
    let empty: Option<(i64,)> = None;
    let indexed = if let Some((value,)) = empty {
        format!("{value}")
    } else {
        "indexed-else".to_owned()
    };
    let outer = 9;
    let guard = match 2 {
        value if false => format!("{value}"),
        _ => format!("{outer}"),
    };
    let fallback = match 2 {
        1 if false => "one".to_owned(),
        _ => "fallback".to_owned(),
    };
    Ok(vec![Op::BarText { text: format!("{hit}|{miss}|{later}|{first}{rest}|{indexed}|{guard}|{fallback}") }])
}

fn b2() -> i64 {
    2
}
"#;
    let source = compiled_source("gg", handler, EntryKind::Widget);
    let actual = ops(
        "gg",
        &source,
        &context("gg", "update", json!({}), json!({})),
    );
    assert_eq!(
        actual,
        duplicated(vec![Op::BarText {
            text: "12|7|100|4|éx|indexed-else|9|fallback".to_owned()
        }])
    );
}

#[test]
fn review_qq_void_if_branches_stay_parseable() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let flag = ctx.event == "never";
    let _picked = if flag {
        Op::log("a")
    } else {
        Op::log("b")
    };
    Ok(vec![Op::log("done")])
}
"#;
    let source = compiled_source("qq", handler, EntryKind::Widget);
    let actual = ops(
        "qq",
        &source,
        &context("qq", "update", json!({}), json!({})),
    );
    assert_eq!(
        actual,
        duplicated(vec![Op::log("b".to_owned()), Op::log("done".to_owned())])
    );
}

#[test]
fn review_rr_runtime_if_shapes_and_block_iterators() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let flag = ctx.event == "never";
    let (a, b) = if flag {
        (5, 2)
    } else {
        (7, 3)
    };
    let ratio = a / b;
    let rest = {
        let mut iter = "ab".chars();
        iter.next();
        iter
    }.collect::<String>();
    Ok(vec![Op::BarText { text: format!("{ratio}|{rest}") }])
}
"#;
    let source = compiled_source("rr", handler, EntryKind::Widget);
    let actual = ops(
        "rr",
        &source,
        &context("rr", "update", json!({}), json!({})),
    );
    assert_eq!(
        actual,
        duplicated(vec![Op::BarText {
            text: "2|b".to_owned()
        }])
    );
}

#[test]
fn review_l1_stable_sort_matches_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut items = vec![
        (0_i64, 11_i64), (0, 10), (0, 9), (0, 8), (0, 7), (0, 6),
        (0, 5), (0, 4), (0, 3), (0, 2), (0, 1), (0, 0),
    ];
    items.sort_by_key(|item| item.0);
    let mut ops = Vec::new();
    for (_, id) in items {
        ops.push(Op::log(id.to_string()));
    }
    Ok(ops)
}
"#;
    let source = compiled_source("review_l1", handler, EntryKind::Service);
    let ctx = context("review_l1", "render", json!({}), json!({}));
    let luau = ops("review_l1", &source, &ctx);
    let native =
        duplicated((0..12).rev().map(|id| Op::log(id.to_string())).collect());
    assert_eq!(luau, native);
}

#[test]
fn review_l2_retain_matches_rust() {
    let handler = r#"
static LAST: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut numbers = vec![1_i64, 2, 3, 4];
    numbers.retain(|number| {
        LAST.store(*number, std::sync::atomic::Ordering::Relaxed);
        *number % 2 == 0
    });
    let mut ops = Vec::new();
    for number in numbers {
        ops.push(Op::log(number.to_string()));
    }
    ops.push(Op::log(LAST.load(std::sync::atomic::Ordering::Relaxed).to_string()));
    Ok(ops)
}
"#;
    let source = compiled_source("review_l2", handler, EntryKind::Service);
    let ctx = context("review_l2", "render", json!({}), json!({}));
    let luau = ops("review_l2", &source, &ctx);
    let native = duplicated(vec![
        Op::log("2".to_owned()),
        Op::log("4".to_owned()),
        Op::log("4".to_owned()),
    ]);
    assert_eq!(luau, native);
}

#[test]
fn review_l6_wrapping_add_matches_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = i64::MAX.wrapping_add(1);
    Ok(vec![Op::log(if value == i64::MIN { "wrapped" } else { "wrong" })])
}
"#;
    let source = compiled_source("review_l6", handler, EntryKind::Service);
    let ctx = context("review_l6", "render", json!({}), json!({}));
    let luau = ops("review_l6", &source, &ctx);
    let native = duplicated(vec![Op::log("wrapped".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn review_l7_direct_static_cell_matches_rust() {
    let handler = r#"
static CELL: OnceLock<i64> = OnceLock::new();
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = *CELL.get_or_init(|| 3);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let source = compiled_source("review_l7", handler, EntryKind::Service);
    let ctx = context("review_l7", "render", json!({}), json!({}));
    let luau = ops("review_l7", &source, &ctx);
    let native = duplicated(vec![Op::log("3".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn review_l10_parse_and_fallback_match_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let good = "42".parse::<i64>().unwrap_or(0);
    let bad = "abc".parse::<i64>().unwrap_or(7);
    Ok(vec![Op::log(format!("{}:{}", good, bad))])
}
"#;
    let source = compiled_source("review_l10", handler, EntryKind::Service);
    let ctx = context("review_l10", "render", json!({}), json!({}));
    let luau = ops("review_l10", &source, &ctx);
    let native = duplicated(vec![Op::log("42:7".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn runtime_integer_edges_match_rust() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let a = ctx.config_str("message").unwrap_or_default().len() as i64;
    let b = a + 1;
    let product = a.saturating_mul(86400);
    let wrapped = b.wrapping_sub(3);
    let clamped = a.saturating_sub(2);
    Ok(vec![Op::log(format!("{} {} {}", product, wrapped, clamped))])
}
"#;
    let source = compiled_source("runtime_edges", handler, EntryKind::Service);
    let ctx = ContextBuilder::new("runtime_edges", "render")
        .config(json!({ "message": "Hello" }))
        .host(json!({ "now_ms": 1500 }))
        .data_dir("/tmp/noctalia-compiled")
        .build();
    let luau = ops("runtime_edges", &source, &ctx);
    let native = duplicated(vec![Op::log("432000 3 3".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn parse_boundaries_take_rust_error_paths() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let exact = "9007199254740992".parse::<i64>().unwrap_or(0);
    let uexact = "9007199254740992".parse::<u64>().unwrap_or(0);
    let over = "9223372036854775808".parse::<i64>().unwrap_or(7);
    let under = "-9223372036854775809".parse::<i64>().unwrap_or(7);
    let uover = "18446744073709551616".parse::<u64>().unwrap_or(7);
    let narrow = "256".parse::<u8>().unwrap_or(7);
    let leading = "0000000000000000042".parse::<i64>().unwrap_or(0);
    let exponent = "1e2".parse::<i64>().unwrap_or(7);
    let zero = "-0".parse::<i64>().unwrap_or(1);
    let ok = exact == 9007199254740992 && uexact == 9007199254740992;
    let bad = over == 7 && under == 7 && uover == 7 && narrow == 7 && exponent == 7;
    Ok(vec![Op::log(format!("{} {} {} {}", ok, bad, leading, zero))])
}
"#;
    let source = compiled_source("parse_bounds", handler, EntryKind::Service);
    let ctx = context("parse_bounds", "render", json!({}), json!({}));
    let luau = ops("parse_bounds", &source, &ctx);
    let native = duplicated(vec![Op::log("true true 42 0".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn nonexact_parse_result_fails_with_its_span() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = "9223372036854775807".parse::<i64>().unwrap_or(0);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("parse_nonexact", handler, EntryKind::Service);
    let ctx = context("parse_nonexact", "render", json!({}), json!({}));
    let error =
        noctalia_rs_luau::dispatch(&ctx, &[("parse_nonexact", &source)])
            .expect_err("nonexact parse result must fail")
            .to_string();
    assert!(error.contains("main.rs:"), "{error}");
    assert!(error.contains("parse::<i64>"), "{error}");
    assert!(error.contains("1 construct"), "{error}");
}

#[test]
fn nonexact_runtime_product_fails_instead_of_rounding() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let count = ctx.config_str("message").unwrap_or_default().len() as i64;
    let value = count.saturating_mul(9007199254740991);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("exact_guard", handler, EntryKind::Service);
    let ctx = context("exact_guard", "render", json!({}), json!({}));
    let error = noctalia_rs_luau::dispatch(&ctx, &[("exact_guard", &source)])
        .expect_err("rounded product must fail")
        .to_string();
    assert!(error.contains("main.rs:"), "{error}");
    assert!(error.contains("saturating_mul"), "{error}");
    assert!(error.contains("1 construct"), "{error}");
}

#[test]
fn receiver_is_snapshotted_before_argument_effects() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut a = 5_i64;
    let value = a.saturating_add({ a = 9; 1 });
    Ok(vec![Op::log(format!("{} {}", value, a))])
}
"#;
    let source =
        compiled_source("receiver_snapshot", handler, EntryKind::Service);
    let ctx = context("receiver_snapshot", "render", json!({}), json!({}));
    let luau = ops("receiver_snapshot", &source, &ctx);
    let native = duplicated(vec![Op::log("6 9".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn rounded_receiver_expression_fails_at_span() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let count = ctx.config_str("message").unwrap_or_default().len() as i64;
    let value = (9007199254740992 + count).saturating_sub(9007199254740992);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let error = OptionsBuilder::new("rounded_receiver")
        .state_key("hello.state")
        .kind(EntryKind::Service)
        .keys(&["message"])
        .try_compile(handler)
        .expect_err("rounded receiver must fail");
    assert!(
        error.message.contains("not exactly representable"),
        "{}",
        error.message
    );
}

#[test]
fn nested_shadowing_and_scope_restore_match_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a: u8 = 255;
    let inner = { let a = 255_i64; a.saturating_add(1) };
    let outer = a.saturating_add(1);
    Ok(vec![Op::log(format!("{} {}", inner, outer))])
}
"#;
    let source = compiled_source("nested_shape", handler, EntryKind::Service);
    let ctx = context("nested_shape", "render", json!({}), json!({}));
    let luau = ops("nested_shape", &source, &ctx);
    let native = duplicated(vec![Op::log("256 255".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn inlined_usize_parameter_matches_rust() {
    let handler = r#"
fn clean(max: usize) -> usize { max.saturating_sub(1) }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = clean(0);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("param_shape", handler, EntryKind::Service);
    let ctx = context("param_shape", "render", json!({}), json!({}));
    let luau = ops("param_shape", &source, &ctx);
    let native = duplicated(vec![Op::log("0".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn receiver_width_survives_annotations_casts_and_shadows() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a: u8 = 255;
    let step = 1_u8;
    let annotated = a.wrapping_add(step);
    let x = 255_i64;
    let casted = (x as u8).wrapping_add(step);
    let shadowed = 255_i64;
    let shadowed = 255_u8;
    let shadow = shadowed.wrapping_add(step);
    let ok = annotated == 0 && casted == 0 && shadow == 0;
    Ok(vec![Op::log(format!("{}", ok))])
}
"#;
    let source =
        compiled_source("receiver_shapes", handler, EntryKind::Service);
    let ctx = context("receiver_shapes", "render", json!({}), json!({}));
    let luau = ops("receiver_shapes", &source, &ctx);
    let native = duplicated(vec![Op::log("true".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn unary_suffixed_receiver_keeps_signed_width() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a = -128_i8;
    let b = 1_i8;
    let value = a.wrapping_sub(b);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("unary_shape", handler, EntryKind::Service);
    let ctx = context("unary_shape", "render", json!({}), json!({}));
    let luau = ops("unary_shape", &source, &ctx);
    let native = duplicated(vec![Op::log("127".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn wrapping_underflow_reduces_modulo_width() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a = 0_u32.wrapping_sub(1);
    let d = 4096_u64;
    let b = 0_u64.wrapping_sub(d);
    let c = i32::MIN.wrapping_sub(1);
    let ok = a == 4294967295_u32 && b > 9223372036854775808_u64 && c == 2147483647_i32;
    Ok(vec![Op::log(format!("{}", ok))])
}
"#;
    let source = compiled_source("wrap_under", handler, EntryKind::Service);
    let ctx = context("wrap_under", "render", json!({}), json!({}));
    let luau = ops("wrap_under", &source, &ctx);
    let native = duplicated(vec![Op::log("true".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn runtime_min_divided_by_negative_one_overflows() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let d = -1_i64;
    let value = i64::MIN.div_ceil(d);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("div_overflow", handler, EntryKind::Service);
    let ctx = context("div_overflow", "render", json!({}), json!({}));
    let error = noctalia_rs_luau::dispatch(&ctx, &[("div_overflow", &source)])
        .expect_err("runtime division overflow must fail")
        .to_string();
    assert!(error.contains("main.rs:"), "{error}");
    assert!(error.contains("div_ceil overflows"), "{error}");
    assert!(error.contains("1 construct"), "{error}");
}

#[test]
fn div_ceil_uses_exact_limb_quotient() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = 18014398509481984_i64.div_ceil(3);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("div_limb", handler, EntryKind::Service);
    let ctx = context("div_limb", "render", json!({}), json!({}));
    let luau = ops("div_limb", &source, &ctx);
    let native = duplicated(vec![Op::log("6004799503160662".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn div_ceil_rejects_rounded_large_quotients() {
    for (entry, handler) in [
        (
            "div_i64_min",
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = (-9223372036854775808_i64).div_ceil(3); Ok(vec![Op::log(format!(\"{}\", v))]) }",
        ),
        (
            "div_two_63",
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = 9223372036854775808_u64.div_ceil(3); Ok(vec![Op::log(format!(\"{}\", v))]) }",
        ),
    ] {
        let source = compiled_source(entry, handler, EntryKind::Service);
        let ctx = context(entry, "render", json!({}), json!({}));
        let error = noctalia_rs_luau::dispatch(&ctx, &[(entry, &source)])
            .expect_err("rounded quotient must fail")
            .to_string();
        assert!(error.contains("main.rs:"), "{error}");
        assert!(error.contains("div_ceil result"), "{error}");
        assert!(error.contains("1 construct"), "{error}");
    }
}

#[test]
fn saturation_clamps_limbs_before_guard() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let b = 4294967295_u32;
    let value = 4294967295_u32.saturating_mul(b);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("sat_exact", handler, EntryKind::Service);
    let ctx = context("sat_exact", "render", json!({}), json!({}));
    let luau = ops("sat_exact", &source, &ctx);
    let native = duplicated(vec![Op::log("4294967295".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn inexact_saturation_bound_fails_with_span() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let b = 4294967296_i64;
    let value = 4294967296_i64.saturating_mul(b);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let source = compiled_source("sat_inexact", handler, EntryKind::Service);
    let ctx = context("sat_inexact", "render", json!({}), json!({}));
    let error = noctalia_rs_luau::dispatch(&ctx, &[("sat_inexact", &source)])
        .expect_err("rounded saturation bound must fail")
        .to_string();
    assert!(error.contains("main.rs:"), "{error}");
    assert!(error.contains("saturating_mul"), "{error}");
    assert!(error.contains("1 construct"), "{error}");
}

#[test]
fn inexact_operand_fails_before_limb_arithmetic() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let count = ctx.config_str("message").unwrap_or_default().len() as i64;
    let value = (9007199254740993 + count).saturating_sub(9007199254740992);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let error = OptionsBuilder::new("operand_guard")
        .state_key("hello.state")
        .kind(EntryKind::Service)
        .keys(&["message"])
        .try_compile(handler)
        .expect_err("pre-rounded literal operand must fail");
    assert!(
        error.message.contains("not exactly representable"),
        "{}",
        error.message
    );
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_round4_dispatch_checks() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a = "42".parse::<f64>().unwrap_or(7.0);
    let b = "1.5e2".parse::<f64>().unwrap_or(0.0);
    let c = 20_u8.saturating_mul(20);
    let found = vec![vec![10_i64], vec![20]].into_iter().flatten().find(|x| **x == 10);
    let nth = vec![vec![10_i64], vec![20]].into_iter().flatten().nth(0);
    let taken = vec![1_i64, 2, 3].into_iter().take_while(|x| **x < 3).collect::<Vec<_>>();
    let reversed = vec![2_i64, 3, 4].into_iter().rev().collect::<Vec<_>>();
    Ok(vec![Op::log(format!("{} {} {} {} {} {} {}", a, b, c, found.unwrap_or(0), nth.unwrap_or(0), taken.len(), reversed[0]))])
}
"#;
    let source = compiled_source("review_round4", handler, EntryKind::Service);
    let ctx = context("review_round4", "render", json!({}), json!({}));
    let luau = ops("review_round4", &source, &ctx);
    let native = duplicated(vec![Op::log("42 150 255 10 10 2 4".to_owned())]);
    assert_eq!(luau, native);
}

#[test]
fn review_round6_enumerate_and_nested_take_while() {
    let handler = r#"
static SEEN: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    SEEN.store(0, std::sync::atomic::Ordering::Relaxed);
    let ratio = [1.5_f64].into_iter().enumerate().map(|(_, x)| x / (x + x)).collect::<Vec<_>>();
    let values = vec![1_i64, 2, 3, 4].into_iter().filter(|x| {
        SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        *x < 4
    }).take_while(|x| **x < 4).collect::<Vec<_>>();
    Ok(vec![Op::log(format!("{} {} {}", ratio[0], values.len(), SEEN.load(std::sync::atomic::Ordering::Relaxed)))])
}
"#;
    let source = compiled_source("review_round6", handler, EntryKind::Service);
    let ctx = context("review_round6", "render", json!({}), json!({}));
    let luau = ops("review_round6", &source, &ctx);
    let native = duplicated(vec![Op::log("0.5 3 4".to_owned())]);
    assert_eq!(luau, native);
}

fn typed_widget_handler(ctx: &Context) -> noctalia_rs::Result<Vec<Op>> {
    use noctalia_rs::WidgetEvent;
    match ctx.widget_event() {
        WidgetEvent::Click => Ok(vec![Op::log("clicked".to_owned())]),
        WidgetEvent::Scroll(scroll) => {
            let axis = scroll.axis.unwrap_or_default();
            let steps = scroll.steps.unwrap_or_default();
            let gesture = scroll.starts_gesture.unwrap_or_default();
            Ok(vec![Op::log(format!("{axis}|{steps}|{gesture}"))])
        }
        _ => Ok(Vec::new()),
    }
}

#[test]
fn typed_events_match_the_native_handler() {
    let handler = r#"
use noctalia_rs::{Context, Op, Result, WidgetEvent};
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.widget_event() {
        WidgetEvent::Click => Ok(vec![Op::log("clicked".to_owned())]),
        WidgetEvent::Scroll(scroll) => {
            let axis = scroll.axis.unwrap_or_default();
            let steps = scroll.steps.unwrap_or_default();
            let gesture = scroll.starts_gesture.unwrap_or_default();
            Ok(vec![Op::log(format!("{axis}|{steps}|{gesture}"))])
        }
        _ => Ok(Vec::new()),
    }
}
"#;
    let source = compiled_source("typed_events", handler, EntryKind::Widget);
    for (event, payload) in [
        ("render", json!({ "source": "update" })),
        ("click", json!({})),
        (
            "scroll",
            json!({ "axis": "y", "steps": -3, "starts_gesture": true }),
        ),
        ("scroll", json!({ "axis": null, "steps": 1 })),
    ] {
        let ctx = context("typed_events", event, payload, json!({}));
        assert_eq!(
            ops("typed_events", &source, &ctx),
            rust_ops(typed_widget_handler(&ctx).expect("native ops")),
            "event {event}"
        );
    }
}

fn typed_callback_handler(ctx: &Context) -> noctalia_rs::Result<Vec<Op>> {
    use noctalia_rs::ServiceEvent;
    match ctx.service_event() {
        ServiceEvent::HostCallback(callback) => {
            let id = callback.id.unwrap_or_default();
            let count = callback.args.len();
            Ok(vec![Op::log(format!("{id}:{count}"))])
        }
        _ => Ok(Vec::new()),
    }
}

#[test]
fn typed_callback_payload_defaults_missing_args_to_an_empty_list() {
    let handler = r#"
use noctalia_rs::{Context, Op, Result, ServiceEvent};
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.service_event() {
        ServiceEvent::HostCallback(callback) => {
            let id = callback.id.unwrap_or_default();
            let count = callback.args.len();
            Ok(vec![Op::log(format!("{id}:{count}"))])
        }
        _ => Ok(Vec::new()),
    }
}
"#;
    let source =
        compiled_source("typed_callbacks", handler, EntryKind::Service);
    for payload in [
        json!({ "id": "cb" }),
        json!({ "id": "cb", "args": [1, 2, 3] }),
    ] {
        let ctx =
            context("typed_callbacks", "host_callback", payload, json!({}));
        assert_eq!(
            ops("typed_callbacks", &source, &ctx),
            rust_ops(typed_callback_handler(&ctx).expect("native ops")),
            "payload {:?}",
            ctx.payload
        );
    }
}

fn log_messages(entry: &str, handler: &str) -> Vec<String> {
    let source = compiled_source(entry, handler, EntryKind::Widget);
    let ctx =
        context(entry, "render", json!({ "source": "update" }), json!({}));
    let mut messages = ops(entry, &source, &ctx)
        .iter()
        .filter(|op| op["op"] == json!("log"))
        .map(|op| op["message"].as_str().unwrap_or_default().to_owned())
        .collect::<Vec<_>>();
    messages.dedup();
    messages
}

fn compile_err(entry: &str, handler: &str) -> String {
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    );
    noctalia_rs_compiler::compile(
        &source,
        &noctalia_rs_compiler::Options {
            handler: "handler",
            entry,
            state_key: "hello.state",
            kind: EntryKind::Widget,
            strings: &["message"],
            settings: &["message"],
            module: "main",
            modules: &[],
            native: noctalia_rs_compiler::NativeMode::Deny,
            strict: None,
        },
    )
    .expect_err("compile must fail")
    .render("widget.rs")
}

#[test]
fn integer_remainder_uses_rust_signs() {
    let messages = log_messages(
        "rem_signs",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let r1 = -5i64 % 3;
    let r2 = 5i64 % -3;
    Ok(vec![Op::log(format!("{r1},{r2}"))])
}
"#,
    );
    assert_eq!(messages, ["-2,2"], "{messages:?}");
}

#[test]
fn integer_division_by_zero_is_a_runtime_error() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let x = 5i64 / 0i64;
    Ok(vec![Op::log(format!("{x}"))])
}
"#;
    let source = compiled_source("div_zero", handler, EntryKind::Widget);
    let ctx = context(
        "div_zero",
        "render",
        json!({ "source": "update" }),
        json!({}),
    );
    let error = noctalia_rs_luau::dispatch(&ctx, &[("div_zero", &source)])
        .expect_err("divide by zero");
    assert!(error.to_string().contains("divide by zero"), "{error}");
}

#[test]
fn short_circuit_skips_a_statement_emitting_right_side() {
    let messages = log_messages(
        "short_circuit",
        r#"
fn set_flag(x: &mut bool) -> bool {
    *x = true;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut flag = false;
    let a = false && set_flag(&mut flag);
    Ok(vec![Op::log(format!("{a},{flag}"))])
}
"#,
    );
    assert_eq!(messages, ["false,false"], "{messages:?}");
}

#[test]
fn inline_arguments_evaluate_in_source_order() {
    let messages = log_messages(
        "inline_order",
        r#"
fn reset(x: &mut i64) -> i64 {
    *x = 99;
    99
}
fn pick(a: i64, b: i64, m: &mut i64) -> i64 {
    a * 10 + b + *m
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 1i64;
    let v = pick(n, reset(&mut n), &mut n);
    Ok(vec![Op::log(format!("{v},{n}"))])
}
"#,
    );
    assert_eq!(messages, ["208,99"], "{messages:?}");
}

#[test]
fn index_assignment_evaluates_the_right_side_first() {
    let messages = log_messages(
        "index_order",
        r#"
fn idx(x: &mut i64) -> usize {
    *x = 100;
    0
}
fn rhs(x: &mut i64) -> i64 {
    *x = 200;
    7
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0i64;
    let mut v = vec![0i64];
    v[idx(&mut n)] = rhs(&mut n);
    Ok(vec![Op::log(format!("{},{}", v[0], n))])
}
"#,
    );
    assert_eq!(messages, ["7,100"], "{messages:?}");
}

#[test]
fn index_assignment_snapshots_a_place_right_side() {
    let messages = log_messages(
        "index_place_rhs",
        r#"
fn idx(x: &mut i64) -> usize {
    *x = 100;
    0
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut m = 1i64;
    let mut w = vec![0i64];
    w[idx(&mut m)] = m;
    Ok(vec![Op::log(format!("{},{}", w[0], m))])
}
"#,
    );
    assert_eq!(messages, ["1,100"], "{messages:?}");
}

#[test]
fn block_locals_do_not_shadow_the_outer_scope() {
    let messages = log_messages(
        "block_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let y = 1i64;
    let x = { let y = 2i64; y };
    Ok(vec![Op::log(format!("{x},{y}"))])
}
"#,
    );
    assert_eq!(messages, ["2,1"], "{messages:?}");
}

#[test]
fn take_after_map_does_not_run_the_map_closure_extra_times() {
    let messages = log_messages(
        "take_map",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut calls: Vec<i64> = Vec::new();
    let v: Vec<i64> = vec![1i64, 2, 3, 4]
        .into_iter()
        .map(|x| { calls.push(x); x * 10 })
        .take(2)
        .collect();
    Ok(vec![Op::log(format!("{}:{}:{}", calls.len(), v.len(), v[0] + v[1]))])
}
"#,
    );
    assert_eq!(messages, ["2:2:30"], "{messages:?}");
}

#[test]
fn take_before_map_collects_the_full_take_count() {
    let messages = log_messages(
        "take_then_map",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v: Vec<i64> = vec![1i64, 2, 3, 4]
        .into_iter()
        .take(2)
        .map(|x| x * 10)
        .collect();
    Ok(vec![Op::log(format!("{}:{}", v.len(), v[0] + v[1]))])
}
"#,
    );
    assert_eq!(messages, ["2:30"], "{messages:?}");
}

#[test]
fn flat_map_take_does_not_run_the_closure_past_the_limit() {
    let messages = log_messages(
        "flat_map_take",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut calls: Vec<i64> = Vec::new();
    let v: Vec<i64> = vec![1i64, 2, 3, 4]
        .into_iter()
        .flat_map(|x| { calls.push(x); vec![x * 10] })
        .take(2)
        .collect();
    Ok(vec![Op::log(format!("{}:{}:{}", calls.len(), v.len(), v[0] + v[1]))])
}
"#,
    );
    assert_eq!(messages, ["2:2:30"], "{messages:?}");
}

#[test]
fn take_while_take_does_not_run_the_predicate_past_the_limit() {
    let messages = log_messages(
        "take_while_take",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut calls: Vec<i64> = Vec::new();
    let v: Vec<i64> = vec![1i64, 2, 3, 1]
        .into_iter()
        .take_while(|x| { calls.push(x); x < 3 })
        .take(2)
        .collect();
    Ok(vec![Op::log(format!("{}:{}:{}", calls.len(), v.len(), v[0] + v[1]))])
}
"#,
    );
    assert_eq!(messages, ["2:2:3"], "{messages:?}");
}

#[test]
fn flat_map_stops_when_a_downstream_take_while_fails() {
    let messages = log_messages(
        "flat_map_take_while",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut calls: Vec<i64> = Vec::new();
    let v: Vec<i64> = vec![1i64, 2, 3, 4]
        .into_iter()
        .flat_map(|x| { calls.push(x); vec![x] })
        .take_while(|y| y < 3)
        .collect();
    Ok(vec![Op::log(format!("{}:{}:{}", calls.len(), v.len(), v[0] + v[1]))])
}
"#,
    );
    assert_eq!(messages, ["3:2:3"], "{messages:?}");
}

#[test]
fn nth_evaluates_its_argument_once() {
    let messages = log_messages(
        "nth_once",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut c = 0i64;
    let f = || { c += 1; c };
    let v = vec![10i64, 20, 30].into_iter().nth(f() as usize);
    Ok(vec![Op::log(format!("{},{}", v.unwrap_or(-1), c))])
}
"#,
    );
    assert_eq!(messages, ["20,1"], "{messages:?}");
}

#[test]
fn euclid_methods_match_rust_for_negative_operands() {
    let messages = log_messages(
        "euclid",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a = 7i64.div_euclid(-2);
    let b = 7i64.rem_euclid(-2);
    let c = (-1.5f64).fract();
    Ok(vec![Op::log(format!("{a},{b},{c}"))])
}
"#,
    );
    assert_eq!(messages, ["-3,1,-0.5"], "{messages:?}");
}

#[test]
fn bytes_next_yields_byte_numbers() {
    let messages = log_messages(
        "bytes_next",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let first = "ab".bytes().next().unwrap_or(0);
    Ok(vec![Op::log(format!("{first}"))])
}
"#,
    );
    assert_eq!(messages, ["97"], "{messages:?}");
}

#[test]
fn split_with_empty_separator_keeps_the_edge_parts() {
    let messages = log_messages(
        "split_empty",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parts: Vec<&str> = "ab".split("").collect();
    Ok(vec![Op::log(format!("{}", parts.len()))])
}
"#,
    );
    assert_eq!(messages, ["4"], "{messages:?}");
}

#[test]
fn value_match_return_runs_in_the_current_function() {
    let messages = log_messages(
        "match_return",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 1i64;
    let y = match n {
        _ => {
            return Ok(vec![Op::log("early")]);
        }
    };
    Ok(vec![Op::log(format!("{y}"))])
}
"#,
    );
    assert_eq!(messages, ["early"], "{messages:?}");
}

#[test]
fn while_condition_emitting_statements_fails_closed() {
    let error = compile_err(
        "while_cond",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0i64;
    while if n < 3 { true } else { false } {
        n += 1;
    }
    Ok(vec![Op::log(format!("{n}"))])
}
"#,
    );
    assert!(error.contains("loop condition"), "{error}");
}

#[test]
fn deref_assignment_through_a_plain_local_writes_the_place() {
    let messages = log_messages(
        "deref_assign",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 1i64;
    let p = &mut n;
    *p = 42;
    Ok(vec![Op::log(format!("{n}"))])
}
"#,
    );
    assert_eq!(messages, ["42"], "{messages:?}");
}

#[test]
fn while_let_binding_shadows_the_outer_local() {
    let messages = log_messages(
        "while_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 100i64;
    let mut current = Some(3i64);
    while let Some(n) = current {
        if n <= 1 {
            current = None;
        } else {
            current = Some(n - 1);
        }
    }
    Ok(vec![Op::log(n.to_string())])
}
"#,
    );
    assert_eq!(messages, ["100"], "{messages:?}");
}

#[test]
fn if_let_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "if_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let mut seen = 0i64;
    if let Some(n) = Some(3i64) {
        seen = n;
    } else {
        seen = n;
    }
    let mut other = 0i64;
    if let Some(n) = None::<i64> {
        other = n;
    } else {
        other = n;
    }
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn value_if_let_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "value_if_let_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let seen = if let Some(n) = Some(3i64) { n } else { n };
    let other = if let Some(n) = None::<i64> { n } else { n };
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn let_chain_binding_shadows_without_clobbering_the_outer_local() {
    let messages = log_messages(
        "let_chain_shadow",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let n = 100i64;
    let seen = if let Some(n) = Some(3i64) && n > 0 { n } else { n };
    let other = if let Some(n) = None::<i64> && n > 0 { n } else { n };
    Ok(vec![Op::log(format!("{seen} {other}"))])
}
"#,
    );
    assert_eq!(messages, ["3 100"], "{messages:?}");
}

#[test]
fn sequential_multi_let_chains_reuse_binding_names() {
    let messages = log_messages(
        "multi_let_reuse",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut seen = 0i64;
    if let Some(n) = Some(3i64) && let Some(m) = Some(4i64) {
        seen = n + m;
    }
    if let Some(n) = Some(5i64) && let Some(m) = Some(6i64) {
        seen += n + m;
    }
    Ok(vec![Op::log(seen.to_string())])
}
"#,
    );
    assert_eq!(messages, ["18"], "{messages:?}");
}

#[test]
fn rfind_evaluates_its_needle_once() {
    let messages = log_messages(
        "rfind_once",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut c = 0i64;
    let needle = || { c += 1; "b" };
    let at = "abcb".rfind(&needle());
    Ok(vec![Op::log(format!("{},{}", at.unwrap_or(99), c))])
}
"#,
    );
    assert_eq!(messages, ["3,1"], "{messages:?}");
}

#[test]
fn uppercase_of_a_non_ascii_literal_fails_closed() {
    let error = compile_err(
        "upper_non_ascii",
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let up = "é".to_uppercase();
    Ok(vec![Op::log(up)])
}
"#,
    );
    assert!(error.contains("to_uppercase"), "{error}");
}
