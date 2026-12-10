//! Proof for the strict Luau AST pipeline and its semantic passes.

use noctalia_rs::Context;
use noctalia_rs_compiler::EntryKind;
use serde_json::{Value, json};

pub mod common;
use common::{
    CONFIG, ContextBuilder, OptionsBuilder, dispatch_strict_ops, log_messages,
};

fn strict_source(handler: &str, kind: EntryKind) -> String {
    OptionsBuilder::new("strict")
        .state_key("strict.state")
        .kind(kind)
        .strict(CONFIG)
        .compile(handler)
}

fn auto_source(handler: &str, kind: EntryKind) -> String {
    OptionsBuilder::new("strict")
        .state_key("strict.state")
        .kind(kind)
        .native(noctalia_rs_compiler::NativeMode::Allow)
        .compile(handler)
}

fn luau_parses(source: &str) {
    mlua::Lua::new()
        .load(source)
        .set_name("generated.luau")
        .into_function()
        .expect("generated strict script parses");
}

fn context(event: &str, payload: Value) -> Context {
    ContextBuilder::new("strict", event)
        .payload(payload)
        .data_dir("/tmp/noctalia-luau-ast")
        .build()
}

fn ops(source: &str, event: &str, payload: Value) -> Vec<Value> {
    dispatch_strict_ops("strict", source, &context(event, payload))
}

fn message(values: &[Value]) -> Vec<String> {
    log_messages(values)
}

#[test]
fn constant_folding_emits_an_exact_literal() {
    let handler = r#"
const STEP: i64 = 20;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = STEP + 22;
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    assert!(source.contains("local value = 42"), "{source}");
    assert!(!source.contains("20 + 22"), "{source}");
    let values = message(&ops(&source, "update", json!({})));
    assert!(
        !values.is_empty() && values.iter().all(|value| value == "42"),
        "{values:?}"
    );

    let auto = auto_source(handler, EntryKind::Service);
    let auto_values = message(&ops(&auto, "update", json!({})));
    assert!(
        !auto_values.is_empty()
            && auto_values.iter().all(|value| value == "42"),
        "{auto_values:?}"
    );
}

#[test]
fn dead_code_removal_drops_a_false_branch() {
    let handler = r#"
const LIMIT: i64 = 2;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    if LIMIT == 3 {
        return Ok(vec![Op::log("never")]);
    }
    Ok(vec![Op::log("live")])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    assert!(!source.contains("never"), "{source}");
    let values = message(&ops(&source, "update", json!({})));
    assert!(
        !values.is_empty() && values.iter().all(|value| value == "live"),
        "{values:?}"
    );
}

#[test]
fn callback_pruning_drops_an_unreachable_dispatch_global() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    assert!(!source.contains("function __strict_callback("), "{source}");
    assert!(ops(&source, "host_callback", json!({})).is_empty());
}

#[test]
fn empty_array_literals_keep_the_marker() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty = json!([]);
    let text = empty.to_string();
    Ok(vec![Op::log(text)])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    assert!(source.contains(noctalia_rs_luau::ARRAY_MARKER), "{source}");
    let values = message(&ops(&source, "update", json!({})));
    assert!(values.iter().any(|value| value == "[]"), "{values:?}");
}

#[test]
fn strict_ast_output_parses_nested_scripts() {
    let handler = r#"
use noctalia_rs::{Action, Callback, Props};

struct RowClicked;
struct Hovered;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let props = Props::new()
            .callback("onClick", &Callback::<RowClicked>::new())
            .action("onHover", &Action::<Hovered>::new());
        let tree = ui::row(props, Vec::new());
        return Ok(vec![Op::BarRender { tree }]);
    }
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;
    let source = strict_source(handler, EntryKind::Widget);
    luau_parses(&source);
    assert!(!source.contains("onHostCallback"), "{source}");
    assert!(!source.contains("__host_callback"), "{source}");
}
