//! Execution proof for emitter call and Op constructor lowering.
//!
//! Each handler compiles in strict mode, the emitted Luau runs through
//! the strict dispatcher, and the resulting ops must match the ops the
//! native Rust handler would produce, serialized exactly.

use noctalia_rs::{Context, Op};
use serde_json::{Value, json};

pub mod common;
use common::{ContextBuilder, OptionsBuilder, dispatch_strict_ops, rust_ops};

fn strict_ops(handler: &str) -> Vec<Value> {
    let source = OptionsBuilder::new("call_lowering")
        .kind(noctalia_rs_compiler::EntryKind::Widget)
        .strict(common::CONFIG)
        .compile(handler);
    let ctx: Context = ContextBuilder::new("call_lowering", "update").build();
    // The strict script runs the handler at load and again on update.
    // Drop the state.watch registration the load pass emits, then each
    // test expects its native ops twice, once per run.
    dispatch_strict_ops("call_lowering", &source, &ctx)
        .into_iter()
        .filter(|op| op["path"] != json!(["state", "watch"]))
        .collect()
}

fn twice(mut ops: Vec<Value>) -> Vec<Value> {
    let mut both = ops.clone();
    both.append(&mut ops);
    both
}

fn exact(ops: Vec<Op>) -> Vec<Value> {
    // No HostCall filtering here. The new Op constructors serialize as
    // host calls, and both sides must agree on the full envelope.
    ops.iter()
        .map(|op| serde_json::to_value(op).expect("serialize op"))
        .collect()
}

#[test]
fn osd_wallpaper_reveal_and_terminal_ops_match_native() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![
        Op::osd("music", "value", None),
        Op::osd("music", "value", Some(json!({ "timeout": 3 }))),
        Op::set_wallpaper("/wall.png"),
        Op::set_wallpaper_on("DP-1", "/wall.png"),
        Op::reveal_path("/file"),
        Op::run_in_terminal("htop"),
    ])
}
"#;
    let expected = exact(vec![
        Op::osd("music", "value", None),
        Op::osd("music", "value", Some(json!({ "timeout": 3 }))),
        Op::set_wallpaper("/wall.png"),
        Op::set_wallpaper_on("DP-1", "/wall.png"),
        Op::reveal_path("/file"),
        Op::run_in_terminal("htop"),
    ]);
    assert_eq!(strict_ops(handler), twice(expected));
}

#[test]
fn mem_take_replace_swap_match_native() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut row = vec!["a".to_owned(), "b".to_owned()];
    let taken = std::mem::take(&mut row);
    let mut text = taken.join(",");
    let old = std::mem::replace(&mut text, "z".to_owned());
    let mut x = 1;
    let mut y = 2;
    std::mem::swap(&mut x, &mut y);
    Ok(vec![Op::log(format!(
        "{}:{}:{}:{}:{}",
        taken.len(),
        row.len(),
        old,
        x,
        y
    ))])
}
"#;
    let mut row = vec!["a".to_owned(), "b".to_owned()];
    let taken = std::mem::take(&mut row);
    let mut text = taken.join(",");
    let old = std::mem::replace(&mut text, "z".to_owned());
    let (mut x, mut y) = (1, 2);
    std::mem::swap(&mut x, &mut y);
    let expected = rust_ops(vec![Op::log(format!(
        "{}:{}:{}:{}:{}",
        taken.len(),
        row.len(),
        old,
        x,
        y
    ))]);
    assert_eq!(strict_ops(handler), twice(expected));
}

#[test]
fn atomic_char_and_utf8_match_native() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let letter = char::from_u32(65).unwrap_or('?');
    let missing = char::from_u32(0xD800).unwrap_or('?');
    let digit = std::char::from_digit(15, 16).unwrap_or('0');
    let bad_digit = std::char::from_digit(9, 8).unwrap_or('0');
    let text = String::from_utf8(vec![104, 105]).ok().unwrap_or_default();
    let bad_text = String::from_utf8(vec![255]).ok().unwrap_or_default();
    Ok(vec![Op::log(format!(
        "{flag}:{letter}:{missing}:{digit}:{bad_digit}:{text}:{bad_text}"
    ))])
}
"#;
    let flag = std::sync::atomic::AtomicBool::new(true);
    let letter = char::from_u32(65).unwrap_or('?');
    let missing = char::from_u32(0xD800).unwrap_or('?');
    let digit = std::char::from_digit(15, 16).unwrap_or('0');
    let bad_digit = std::char::from_digit(9, 8).unwrap_or('0');
    let text = String::from_utf8(vec![104u8, 105]).ok().unwrap_or_default();
    let bad_text = String::from_utf8(vec![255u8]).ok().unwrap_or_default();
    let expected = rust_ops(vec![Op::log(format!(
        "{}:{letter}:{missing}:{digit}:{bad_digit}:{text}:{bad_text}",
        flag.load(std::sync::atomic::Ordering::SeqCst)
    ))]);
    assert_eq!(strict_ops(handler), twice(expected));
}

#[test]
fn qualified_bytebuf_matches_native() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let content = "hi".to_owned();
    Ok(vec![Op::copy_bytes(
        noctalia_rs::ByteBuf::new(content.as_bytes().to_vec()),
        "text/plain;charset=utf-8",
    )])
}
"#;
    // Strict mode sends the Luau byte string itself, so valid UTF-8
    // bytes arrive as the same host call copy_with_mime makes.
    let expected =
        exact(vec![Op::copy_with_mime("hi", "text/plain;charset=utf-8")]);
    let actual = strict_ops(handler);
    assert_eq!(actual, twice(expected), "{actual:?}");
}

#[test]
fn err_tail_helper_matches_native() {
    let handler = r#"
fn decode(flag: bool) -> Result<String, String> {
    match flag {
        true => Ok("yes".to_owned()),
        false => Err("no".to_owned()),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = decode(false).ok().unwrap_or_default();
    let kept = decode(true).ok().unwrap_or_default();
    Ok(vec![Op::log(format!("{text}:{kept}"))])
}
"#;
    let expected = rust_ops(vec![Op::log(":yes".to_owned())]);
    assert_eq!(strict_ops(handler), twice(expected));
}

#[test]
fn self_associated_call_matches_native() {
    let handler = r#"
struct Coarse;

impl Coarse {
    fn days(total: i64) -> String {
        format!("d{total}")
    }
    fn of(total: i64) -> String {
        Self::days(total)
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(Coarse::of(3)), Op::log(json!(1).to_string())])
}
"#;
    let expected = rust_ops(vec![
        Op::log("d3".to_owned()),
        Op::log(json!(1).to_string()),
    ]);
    assert_eq!(strict_ops(handler), twice(expected));
}
