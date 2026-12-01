//! Strict-mode rejection of helper-era APIs.

use crate::{EntryKind, StrictOptions, compile};

use super::{native_options, strict_options};

fn strict_source(source: &str) -> Result<String, String> {
    compile(
        source,
        &strict_options(
            "handler",
            EntryKind::Widget,
            StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            },
        ),
    )
    .map(|compiled| compiled.source)
    .map_err(|error| error.render("widget.rs"))
}

#[test]
fn strict_rejects_compat_imports_with_a_source_position() {
    let source = r#"use noctalia_rs::compat::Parts;
use noctalia_rs::{Context, Op, Result};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("ok")])
}
"#;
    let error = strict_source(source).expect_err("compat import");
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
    let error = strict_source(source).expect_err("compat method");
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
    let error = strict_source(source).expect_err("yield");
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
    let error = strict_source(source).expect_err("raw pointer");
    assert!(error.contains("raw pointer"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_rejects_compat_aliases_and_old_module_paths() {
    let cases = [
        "use noctalia_rs::compat as c;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _ = c::Parts; Ok(vec![Op::log(\"ok\")]) }\n",
        "use noctalia_rs as rs;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _ = rs::compat::Parts; Ok(vec![Op::log(\"ok\")]) }\n",
        "use noctalia_rs::context::Parts;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _: Option<Parts> = None; Ok(vec![Op::log(\"ok\")]) }\n",
        "use noctalia_rs::clock::ClockBudget;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _: Option<ClockBudget> = None; Ok(vec![Op::log(\"ok\")]) }\n",
        "use noctalia_rs::CoroutinePoll;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { let _: Option<CoroutinePoll> = None; Ok(vec![Op::log(\"ok\")]) }\n",
        "use noctalia_rs::yield_now;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { yield_now(); Ok(vec![Op::log(\"ok\")]) }\n",
        "use std::thread as t;\nuse noctalia_rs::{Context, Op, Result};\nfn handler(_ctx: &Context) -> Result<Vec<Op>> { t::yield_now(); Ok(vec![Op::log(\"ok\")]) }\n",
    ];
    for case in cases {
        let error = strict_source(case).expect_err("compat alias or old path");
        assert!(error.contains("helper runtime"), "{case}\n{error}");
    }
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
    let output = strict_source(source).expect("local helper");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_rejects_a_grouped_self_alias() {
    let source = r#"use noctalia_rs::{self as rs};
use noctalia_rs::{Context, Op, Result};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _ = rs::compat::Parts;
    Ok(vec![Op::log("ok")])
}
"#;
    let error = strict_source(source).expect_err("grouped alias");
    assert!(error.contains("helper runtime"), "{error}");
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
    let output = strict_source(source).expect("test-only import");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_ignores_nested_test_only_conditions() {
    let source = r#"use noctalia_rs::{Context, Op, Result};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("ok")])
}

#[cfg(all(test, unix))]
mod tests {
    use noctalia_rs::compat::Parts;

    fn helper() -> Option<Parts> {
        None
    }
}
"#;
    let output = strict_source(source).expect("nested cfg(test)");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_ignores_test_only_impl_methods() {
    let source = r#"use noctalia_rs::{Context, Op, Result};

struct Counter {
    value: i64,
}

impl Counter {
    #[cfg(test)]
    fn parts(&self) -> Option<noctalia_rs::compat::Parts> {
        None
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(Counter { value: 1 }.value.to_string())])
}
"#;
    let output = strict_source(source).expect("cfg(test) impl method");
    assert!(output.contains("noctalia.log"), "{output}");
}
