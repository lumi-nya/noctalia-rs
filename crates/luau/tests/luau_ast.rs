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

fn try_strict_source(
    handler: &str,
) -> Result<String, noctalia_rs_compiler::Error> {
    OptionsBuilder::new("strict")
        .state_key("strict.state")
        .kind(EntryKind::Service)
        .strict(CONFIG)
        .try_compile(handler)
        .map(|compiled| compiled.source)
}

#[test]
fn strict_mut_method_on_same_name_forwarded_receiver_runs_and_mutates() {
    let handler = r#"
struct Scan<'a> { name: Option<&'a str>, first: bool, level: usize }
impl<'a> Scan<'a> {
    fn new(name: Option<&'a str>) -> Self {
        Self { name, first: true, level: 0 }
    }
    fn line_bytes(&mut self, raw: &str) -> usize {
        if self.first {
            self.first = false;
            self.level = 7;
        }
        raw.len()
    }
}
fn feed_line(scan: &mut Scan<'_>, raw: &str) -> usize {
    scan.line_bytes(raw)
}
fn process(scan: &mut Scan<'_>, raw: &str) -> usize {
    let out = feed_line(scan, raw);
    out + 1
}
fn handle(scan: &mut Scan<'_>, raw: &str) -> usize {
    let out = process(scan, raw);
    out + 1
}
fn scan_bytes(raw: &str) -> String {
    let mut scan = Scan::new(Some("x"));
    let value = handle(&mut scan, raw);
    format!("{value}:{}:{}", scan.first, scan.level)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = scan_bytes("abc");
    Ok(vec![Op::log(value)])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    let values = message(&ops(&source, "update", json!({})));
    assert!(
        !values.is_empty() && values.iter().all(|value| value == "5:false:7"),
        "{values:?}"
    );
}

#[test]
fn strict_mut_method_tail_on_same_name_receiver_runs_and_mutates() {
    let handler = r#"
struct Counter { n: usize }
impl Counter {
    fn bump(&mut self, x: usize) -> usize {
        self.n += x;
        self.n
    }
}
fn feed(counter: &mut Counter, x: usize) -> usize {
    counter.bump(x)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut counter = Counter { n: 1 };
    let value = feed(&mut counter, 2);
    Ok(vec![Op::log(format!("{value}:{}", counter.n))])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    let values = message(&ops(&source, "update", json!({})));
    assert!(
        !values.is_empty() && values.iter().all(|value| value == "3:3"),
        "{values:?}"
    );
}

#[test]
fn strict_method_on_unproven_receiver_still_fails_closed() {
    let handler = r#"
struct Counter { n: usize }
impl Counter {
    fn bump(&mut self) -> usize {
        self.n
    }
}
fn make() -> Counter {
    Counter { n: 1 }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = make().bump();
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error = try_strict_source(handler).expect_err("compile must fail");
    assert!(
        error.message.contains("method `bump` is not supported"),
        "{error:?}"
    );
}

#[test]
fn strict_unknown_method_on_proven_receiver_still_fails_closed() {
    let handler = r#"
struct Counter { n: usize }
impl Counter {
    fn bump(&mut self) -> usize {
        self.n
    }
}
fn feed(counter: &mut Counter) -> usize {
    counter.nope()
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut counter = Counter { n: 1 };
    let value = feed(&mut counter);
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error = try_strict_source(handler).expect_err("compile must fail");
    assert!(
        error.message.contains("method `nope` is not supported"),
        "{error:?}"
    );
}

#[test]
fn strict_mut_method_byte_slice_param_get_range_unwrap_or_runs() {
    let handler = r#"
struct Scan { first: bool }
impl Scan {
    fn line_bytes(&mut self, raw: &[u8], ascii: bool) -> String {
        let line = match raw.last() {
            Some(b'\r') => raw.get(..raw.len().saturating_sub(1)).unwrap_or(&[]),
            _ => raw,
        };
        if ascii {
            self.first = false;
        }
        format!("{}:{}:{}", line.len(), line.first().copied().unwrap_or(0), line.last().copied().unwrap_or(0))
    }
}
fn feed_line(scan: &mut Scan, line: &[u8]) -> String {
    scan.line_bytes(line, true)
}
fn scan_bytes(bytes: &[u8]) -> String {
    let mut scan = Scan { first: true };
    feed_line(&mut scan, bytes)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let cr_hit = scan_bytes("abc\r".as_bytes());
    let plain = scan_bytes("abc".as_bytes());
    let saturating_zero = scan_bytes("\r".as_bytes());
    let empty = scan_bytes("".as_bytes());
    let one = scan_bytes("a\r".as_bytes());
    Ok(vec![Op::log(format!("{cr_hit}|{plain}|{saturating_zero}|{empty}|{one}"))])
}
"#;
    let source = strict_source(handler, EntryKind::Service);
    luau_parses(&source);
    let values = message(&ops(&source, "update", json!({})));
    assert!(
        !values.is_empty()
            && values
                .iter()
                .all(|value| value == "3:97:99|3:97:99|0:0:0|0:0:0|1:97:97"),
        "{values:?}"
    );
}

#[test]
fn strict_method_unproven_value_param_slice_get_still_fails_closed() {
    let handler = r#"
struct Scan { first: bool }
impl Scan {
    fn head_len(&mut self, text: Box<str>) -> usize {
        text.get(..1).unwrap_or("").len()
    }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut scan = Scan { first: true };
    let value = scan.head_len(Box::new("aéx".to_owned()));
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error = try_strict_source(handler).expect_err("compile must fail");
    assert!(
        error.line > 0 && error.message.contains("unsupported expression"),
        "{error:?}"
    );
}
