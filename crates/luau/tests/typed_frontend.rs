//! Runtime proof for the typed HIR frontend.

use noctalia_rs::{Context, Op};
use serde_json::{Value, json};

pub mod common;
use common::{CONFIG, ContextBuilder, OptionsBuilder, rust_ops};

fn context(entry: &str, event: &str, payload: Value) -> Context {
    ContextBuilder::new(entry, event)
        .payload(payload)
        .data_dir("/tmp/noctalia-typed-frontend")
        .build()
}

fn compile_handler(handler: &str, strict: bool) -> String {
    OptionsBuilder::new("typed")
        .state_key("typed.state")
        .strict_if(strict, CONFIG)
        .compile_typed(handler)
}

#[test]
fn expanded_macros_and_resolved_traits_run_in_the_runtime() {
    let script = compile_handler(
        r#"
trait Label { fn label(&self) -> &'static str; }
struct A { name: &'static str }
impl Label for A { fn label(&self) -> &'static str { "first" } }
macro_rules! emit { ($value:expr) => { Op::log($value) }; }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let item = A { name: "unused" };
    Ok(vec![emit!(item.label())])
}
"#,
        false,
    );
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch(&ctx, &[("typed", &script)])
        .expect("dispatch");
    assert_eq!(
        rust_ops(actual),
        rust_ops(vec![
            Op::log("first".to_owned()),
            Op::log("first".to_owned())
        ])
    );
}

#[test]
fn strict_typed_script_parses_and_drives_the_api() {
    let script = compile_handler(
        r#"
const LIMIT: u8 = 200 + 55;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(format!("{}", LIMIT))])
}
"#,
        true,
    );
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(
        rust_ops(actual),
        rust_ops(vec![Op::log("255".to_owned()), Op::log("255".to_owned())])
    );
}

#[test]
fn closure_capture_and_shadowed_initializer_run_correctly() {
    let script = compile_handler(
        r#"
fn tag(value: &str) -> &'static str {
    if value == "outer" { "seen: outer" } else { "seen: other" }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = "outer";
    let label = tag(label);
    let show = || label.clone();
    Ok(vec![Op::log(show())])
}
"#,
        false,
    );
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch(&ctx, &[("typed", &script)])
        .expect("dispatch");
    assert_eq!(
        rust_ops(actual),
        rust_ops(vec![
            Op::log("seen: outer".to_owned()),
            Op::log("seen: outer".to_owned())
        ])
    );
}

#[test]
fn strict_env_args_is_an_empty_vec_at_runtime() {
    let script = compile_handler(
        r#"
use std::env;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let count = env::args().count();
    Ok(vec![Op::log(format!("{count}"))])
}
"#,
        true,
    );
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(
        rust_ops(actual),
        rust_ops(vec![Op::log("0".to_owned()), Op::log("0".to_owned())])
    );
}

#[test]
fn strict_self_assoc_result_fn_value_runs_at_runtime() {
    let script = compile_handler(
        r#"
struct Widget;
impl Widget {
    fn inner() -> Result<i64, String> {
        return Err("boom".to_owned());
    }
    fn make() -> Result<i64, String> {
        let value = Self::inner()?;
        Ok(value + 1)
    }
    fn via() -> i64 {
        let f = Self::make;
        match f() {
            Ok(value) => value,
            Err(_) => 0,
        }
    }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(format!("{}", Widget::via()))])
}
"#,
        true,
    );
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(
        rust_ops(actual),
        rust_ops(vec![Op::log("0".to_owned()), Op::log("0".to_owned())])
    );
}

#[test]
fn strict_inkbit_shaped_note_resolve_runs_at_runtime() {
    let script = compile_handler(
        r#"
use std::env::var_os;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

enum Target {
    None,
    Path(PathBuf),
    NotAbsolute(String),
}

enum TargetRef<'a> {
    None,
    Path(&'a Path),
    Owned(PathBuf),
    NotAbsolute(&'a str),
}

fn usable_home(home: Option<OsString>) -> Option<OsString> {
    home.filter(|value| Path::new(value).is_absolute())
}

fn resolve_ref(raw: &str) -> TargetRef<'_> {
    let trimmed = raw;
    if trimmed.is_empty() {
        return TargetRef::None;
    }
    if trimmed == "~" || trimmed.starts_with("~/") {
        let rest = trimmed.strip_prefix("~/").unwrap_or("");
        return usable_home(var_os("HOME")).map_or(
            TargetRef::NotAbsolute(trimmed),
            |home| {
                TargetRef::Owned(if trimmed == "~" {
                    PathBuf::from(home)
                } else {
                    Path::new(&home).join(rest)
                })
            },
        );
    }
    let path = Path::new(trimmed);
    if path.is_absolute() {
        TargetRef::Path(path)
    } else {
        TargetRef::NotAbsolute(trimmed)
    }
}

fn resolve(raw: &str) -> Target {
    match resolve_ref(raw) {
        TargetRef::None => Target::None,
        TargetRef::Path(path) => Target::Path(path.to_path_buf()),
        TargetRef::Owned(path) => Target::Path(path),
        TargetRef::NotAbsolute(value) => Target::NotAbsolute(value.to_owned()),
    }
}

fn label(raw: &str) -> String {
    match resolve(raw) {
        Target::None => "none".to_owned(),
        Target::Path(path) => format!("path:{}", path.to_string_lossy()),
        Target::NotAbsolute(value) => format!("relative:{}", value.as_str()),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![
        Op::log(label("/tmp/note.md")),
        Op::log(label("notes.md")),
        Op::log(label("")),
        Op::log(label("~/note.md")),
    ])
}
"#,
        true,
    );
    // The strict test host answers getenv with nil, so HOME is unset here
    // and the `~` input takes the NotAbsolute arm.
    let home = "relative:~/note.md".to_owned();
    let expected = vec![
        Op::log("path:/tmp/note.md".to_owned()),
        Op::log("relative:notes.md".to_owned()),
        Op::log("none".to_owned()),
        Op::log(home),
    ];
    let mut doubled = expected.clone();
    doubled.extend(expected);
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(doubled));
}

#[test]
fn strict_local_some_tuple_variant_binds_its_payload() {
    let script = compile_handler(
        r#"
enum Choice {
    Some(String),
    None,
}

fn label(choice: Choice) -> String {
    match choice {
        Choice::Some(value) => value,
        Choice::None => "no".to_owned(),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![
        Op::log(label(Choice::Some("yes".to_owned()))),
        Op::log(label(Choice::None)),
    ])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("yes".to_owned()),
        Op::log("no".to_owned()),
        Op::log("yes".to_owned()),
        Op::log("no".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}

#[test]
fn strict_memchr_byte_search_runs_at_runtime() {
    let script = compile_handler(
        r#"
use memchr::memchr;
use noctalia_rs::bytes::ByteBuf;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let newline = ByteBuf::new(vec![97u8, 10, 98]);
    let at_zero = ByteBuf::new(vec![10u8, 98]);
    let missing = ByteBuf::new(vec![97u8, 98]);
    let dot = ByteBuf::new(vec![97u8, 46, 98]);
    let percent = ByteBuf::new(vec![97u8, 37, 98]);
    Ok(vec![
        Op::log(format!("{}", memchr(b'\n', &newline).unwrap_or(99))),
        Op::log(format!("{}", memchr(b'\n', &at_zero).unwrap_or(99))),
        Op::log(format!("{}", memchr(b'\n', &missing).unwrap_or(99))),
        Op::log(format!("{}", memchr(b'.', &dot).unwrap_or(99))),
        Op::log(format!("{}", memchr(b'%', &percent).unwrap_or(99))),
        Op::log(format!("{}", memchr(b'\n', b"a\nb").unwrap_or(99))),
        Op::log(format!("{}", memchr(b'\xff', b"\xffa").unwrap_or(99))),
        Op::log(format!("{}", memchr(b'a', b"\xffa").unwrap_or(99))),
    ])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("1".to_owned()),
        Op::log("0".to_owned()),
        Op::log("99".to_owned()),
        Op::log("1".to_owned()),
        Op::log("1".to_owned()),
        Op::log("1".to_owned()),
        Op::log("0".to_owned()),
        Op::log("1".to_owned()),
        Op::log("1".to_owned()),
        Op::log("0".to_owned()),
        Op::log("99".to_owned()),
        Op::log("1".to_owned()),
        Op::log("1".to_owned()),
        Op::log("1".to_owned()),
        Op::log("0".to_owned()),
        Op::log("1".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}

#[test]
fn strict_str_method_values_run_at_runtime() {
    let script = compile_handler(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let section = Some("  x  ");
    let trimmed = section.map(str::trim).filter(|value| !value.is_empty());
    let started = Some("  y  ").map(str::trim_start);
    let ended = Some("  z  ").map(str::trim_end);
    let lowered = Some("AbC").map(str::to_ascii_lowercase);
    let owned = Some("  w  ".to_owned()).map(String::trim);
    Ok(vec![
        Op::log(trimmed.unwrap_or("none").to_owned()),
        Op::log(started.unwrap_or("none").to_owned()),
        Op::log(ended.unwrap_or("none").to_owned()),
        Op::log(lowered.unwrap_or("none").to_owned()),
        Op::log(owned.unwrap_or("none".to_owned())),
    ])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("x".to_owned()),
        Op::log("y  ".to_owned()),
        Op::log("  z".to_owned()),
        Op::log("abc".to_owned()),
        Op::log("w".to_owned()),
        Op::log("x".to_owned()),
        Op::log("y  ".to_owned()),
        Op::log("  z".to_owned()),
        Op::log("abc".to_owned()),
        Op::log("w".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}

#[test]
fn strict_rposition_runs_at_runtime() {
    let script = compile_handler(
        r#"
fn is_ws(byte: u8) -> bool { byte == 32 }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = vec![97u8, 10, 98, 10, 99];
    let found = bytes.iter().rposition(|byte| *byte == b'\n').unwrap_or(99);
    let missing = bytes.iter().rposition(|byte| *byte == b'z').unwrap_or(99);
    let last_non_ws = bytes.iter().rposition(|byte| !is_ws(*byte)).unwrap_or(99);
    let text_bytes = "a.b.".bytes().rposition(|byte| *byte == b'.').unwrap_or(99);
    let chars = "aéxbé".chars().rposition(|c| c == 'é').unwrap_or(99);
    let overlap = "aaaa".bytes().rposition(|byte| *byte == b'a').unwrap_or(99);
    let slice = "a\nb\n".as_bytes().iter().rposition(|byte| *byte == b'\n').unwrap_or(99);
    let trimmed = vec![32u8, 97, 32].iter().rposition(|byte| !is_ws(*byte)).unwrap_or(99);
    let pattern = "aéaa".rfind("aa").unwrap_or(99);
    let rev = vec![10u8, 98, 10, 99].iter().rev().rposition(|byte| *byte == 10).unwrap_or(99);
    let range = (0..7).rposition(|value| value < 2).unwrap_or(99);
    Ok(vec![Op::log(format!(
        "{found}:{missing}:{last_non_ws}:{text_bytes}:{chars}:{overlap}:{slice}:{trimmed}:{pattern}:{rev}:{range}"
    ))])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("3:99:4:3:4:3:3:1:3:3:1".to_owned()),
        Op::log("3:99:4:3:4:3:3:1:3:3:1".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}

#[test]
fn strict_slice_get_unwrap_or_empty_runs_at_runtime() {
    let script = compile_handler(
        r#"
fn tail_info(chunk: &[u8], index: usize) -> String {
    let rest = chunk.get(index.saturating_add(1)..).unwrap_or(&[]);
    format!("{}:{}:{}", rest.len(), rest.first().copied().unwrap_or(0), rest.last().copied().unwrap_or(0))
}
fn vec_tail_len(values: &Vec<u8>, start: usize) -> usize {
    let mut partial: Vec<u8> = Vec::new();
    let rest = values.get(start..).unwrap_or(&[]);
    partial.extend_from_slice(rest);
    partial.len()
}
fn str_tail_len(text: &str, start: usize) -> usize {
    text.get(start..).unwrap_or("").len()
}
fn range_info(chunk: &[u8]) -> String {
    let half = chunk.get(1..3).unwrap_or(&[]);
    let inclusive = chunk.get(1..=3).unwrap_or(&[]);
    let inverted = chunk.get(3..1).unwrap_or(&[]);
    let past_end = chunk.get(1..99).unwrap_or(&[]);
    let to_max = chunk.get(1..=usize::MAX).unwrap_or(&[]);
    format!("{}:{}:{}|{}:{}:{}|{}|{}|{}:{}:{}", half.len(), half.first().copied().unwrap_or(0), half.last().copied().unwrap_or(0), inclusive.len(), inclusive.first().copied().unwrap_or(0), inclusive.last().copied().unwrap_or(0), inverted.len(), past_end.len(), to_max.len(), to_max.first().copied().unwrap_or(0), to_max.last().copied().unwrap_or(0))
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let hit = tail_info("a\nxyz".as_bytes(), 1);
    let miss = tail_info("a\nxyz".as_bytes(), 99);
    let at_end = tail_info("ab".as_bytes(), 1);
    let one = tail_info("ab".as_bytes(), 0);
    let values = vec![97u8, 10, 98, 99];
    let vec_hit = vec_tail_len(&values, 2);
    let vec_miss = vec_tail_len(&values, 99);
    let vec_end = vec_tail_len(&values, 4);
    let str_hit = str_tail_len("aéx", 3);
    let str_mid_char = str_tail_len("aéx", 2);
    let str_end = str_tail_len("aéx", 4);
    let str_miss = str_tail_len("aéx", 5);
    let bytes_mid_char = tail_info("aéx".as_bytes(), 1);
    let ranges = range_info("aéx".as_bytes());
    Ok(vec![Op::log(format!(
        "{hit}|{miss}|{at_end}|{one}|{vec_hit}:{vec_miss}:{vec_end}|{str_hit}:{str_mid_char}:{str_end}:{str_miss}|{bytes_mid_char}|{ranges}"
    ))])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("3:120:122|0:0:0|0:0:0|1:98:98|2:0:0|1:0:0:0|2:169:120|2:195:169|3:195:120|0|0|3:195:120".to_owned()),
        Op::log("3:120:122|0:0:0|0:0:0|1:98:98|2:0:0|1:0:0:0|2:169:120|2:195:169|3:195:120|0|0|3:195:120".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}

#[test]
fn strict_plain_slice_get_range_runs_at_runtime() {
    let script = compile_handler(
        r#"
fn byte_range(chunk: &[u8], start: usize, end: usize) -> String {
    let Some(line) = chunk.get(start..end) else { return "none".to_owned(); };
    format!("some:{}:{}:{}", line.len(), line.first().copied().unwrap_or(0), line.last().copied().unwrap_or(0))
}
fn byte_closed(chunk: &[u8], start: usize, end: usize) -> String {
    let Some(rest) = chunk.get(start..=end) else { return "none".to_owned(); };
    format!("some:{}:{}:{}", rest.len(), rest.first().copied().unwrap_or(0), rest.last().copied().unwrap_or(0))
}
fn byte_to_max(chunk: &[u8]) -> String {
    let Some(rest) = chunk.get(1..=usize::MAX) else { return "none".to_owned(); };
    format!("some:{}:{}:{}", rest.len(), rest.first().copied().unwrap_or(0), rest.last().copied().unwrap_or(0))
}
fn text_range(text: &str, start: usize, end: usize) -> String {
    let Some(part) = text.get(start..end) else { return "none".to_owned(); };
    format!("some:{}:{}", part.len(), part)
}
fn list_range(values: &Vec<u8>, start: usize) -> usize {
    if let Some(rest) = values.get(start..) { rest.len() } else { 999 }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = "abcde".as_bytes();
    let hit = byte_range(bytes, 1, 4);
    let miss = byte_range(bytes, 1, 99);
    let inverted = byte_range(bytes, 4, 2);
    let empty_end = byte_range(bytes, 5, 5);
    let empty_mid = byte_range(bytes, 2, 2);
    let to_max = byte_to_max("aéx".as_bytes());
    let closed_hit = byte_closed(bytes, 1, 3);
    let closed_miss = byte_closed(bytes, 3, 99);
    let text_hit = text_range("aéx", 1, 3);
    let text_mid_start = text_range("aéx", 2, 3);
    let text_mid_end = text_range("aéx", 1, 2);
    let text_past_end = text_range("aéx", 0, 99);
    let text_empty_end = text_range("aéx", 4, 4);
    let values = vec![97u8, 98, 99];
    let list_hit = list_range(&values, 1);
    let list_miss = list_range(&values, 99);
    let list_empty_end = list_range(&values, 3);
    Ok(vec![Op::log(format!(
        "{hit}|{miss}|{inverted}|{empty_end}|{empty_mid}|{to_max}|{closed_hit}|{closed_miss}|{text_hit}|{text_mid_start}|{text_mid_end}|{text_past_end}|{text_empty_end}|{list_hit}:{list_miss}:{list_empty_end}"
    ))])
}
"#,
        true,
    );
    let expected = vec![
        Op::log("some:3:98:100|none|none|some:0:0:0|some:0:0:0|some:3:195:120|some:3:98:100|none|some:2:é|none|none|none|some:0:|2:999:0".to_owned()),
        Op::log("some:3:98:100|none|none|some:0:0:0|some:0:0:0|some:3:195:120|some:3:98:100|none|some:2:é|none|none|none|some:0:|2:999:0".to_owned()),
    ];
    let ctx = context("typed", "render", json!({ "source": "update" }));
    let actual = noctalia_rs_luau::dispatch_strict(&ctx, &[("typed", &script)])
        .expect("dispatch strict");
    assert_eq!(rust_ops(actual), rust_ops(expected));
}
