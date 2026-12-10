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
