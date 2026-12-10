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
