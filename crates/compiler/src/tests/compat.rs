//! Strict-mode rejection of helper-era APIs.

use crate::EntryKind;
use crate::compile;

use super::{compile_source_strict, native_options};

#[test]
fn strict_rejects_compat_imports_with_a_source_position() {
    let source = r#"use noctalia_rs::compat::Parts;
use noctalia_rs::{Context, Op, Result};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("ok")])
}
"#;
    let error = compile_source_strict(source).expect_err("compat import");
    assert!(error.contains("widget.rs:1:"), "{error}");
    assert!(error.contains("noctalia_rs::compat"), "{error}");

    let auto = compile(source, &native_options("handler", EntryKind::Widget));
    assert!(auto.is_ok(), "{:?}", auto.err());
}

#[test]
fn strict_rejects_helper_op_sink_methods() {
    let source = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(ctx.take_pending_ops())
}
"#;
    let error = compile_source_strict(source).expect_err("compat method");
    assert!(error.contains("take_pending_ops"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_rejects_coroutine_yields() {
    let source = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    use noctalia_rs::compat::yield_now;
    yield_now();
    Ok(Vec::new())
}
"#;
    let error = compile_source_strict(source).expect_err("yield");
    assert!(error.contains("yield_now"), "{error}");
    assert!(error.contains("helper runtime"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_rejects_raw_pointer_stashes() {
    let source = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pointer: *const u8 = core::ptr::null();
    let _ = pointer;
    Ok(Vec::new())
}
"#;
    let error = compile_source_strict(source).expect_err("raw pointer");
    assert!(error.contains("raw pointer"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_allows_a_local_helper_named_yield_now() {
    let source = r#"use noctalia_rs::{Context, Op, Result};

fn yield_now(value: i64) -> i64 {
    value + 1
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = yield_now(1);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_source_strict(source).expect("local helper");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_ignores_test_only_compat_imports() {
    let source = r#"use noctalia_rs::{Context, Op, Result};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("ok")])
}

#[cfg(test)]
mod tests {
    use noctalia_rs::compat::Parts;

    fn helper() -> Option<Parts> {
        None
    }
}
"#;
    let output = compile_source_strict(source).expect("test-only import");
    assert!(output.contains("noctalia.log"), "{output}");
}
