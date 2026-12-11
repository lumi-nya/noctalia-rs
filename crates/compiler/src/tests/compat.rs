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

#[test]
fn strict_allows_readonly_parts_literal_into_context_new() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::Parts;
use serde_json::{Value, json};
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
    Ok(vec![Op::log(built.entry)])
}
"#;
    let output = compile_source_strict(source).expect("readonly Parts literal");
    assert!(output.contains("lit-entry"), "{output}");
}

#[test]
fn strict_rejects_parts_result_with_op_sink() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::Parts;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut built = Context::new(
        Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: Value::Null,
            config: Value::Null,
            state: Value::Null,
            host: Value::Null,
            data_dir: PathBuf::new(),
        },
        Value::Null,
    );
    built.set_op_sink(Arc::new(|_| {}));
    Ok(vec![Op::log(built.entry)])
}
"#;
    let error =
        compile_source_strict(source).expect_err("op sink on Parts result");
    assert!(error.contains("set_op_sink"), "{error}");
}

#[test]
fn strict_rejects_parts_field_mutation() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::Parts;
use serde_json::{Value, json};
use std::path::PathBuf;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut built = Context::new(
        Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: Value::Null,
            config: Value::Null,
            state: Value::Null,
            host: Value::Null,
            data_dir: PathBuf::new(),
        },
        Value::Null,
    );
    built.host = json!({"now_ms": 1});
    Ok(vec![Op::log(built.entry)])
}
"#;
    let error = compile_source_strict(source).expect_err("field mutation");
    assert!(error.contains("Parts"), "{error}");
}

#[test]
fn strict_allows_clock_budget_deadline_methods() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::ClockBudget;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let budget = ClockBudget::new(1.5);
    let expired = budget.expired();
    let remaining = budget.remaining();
    Ok(vec![Op::log(format!("{expired} {remaining}"))])
}
"#;
    let output = compile_source_strict(source).expect("ClockBudget deadline");
    assert!(output.contains("os.clock()"), "{output}");
    assert!(output.contains("1.5"), "{output}");
}

#[test]
fn strict_still_rejects_run_budgeted() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::ClockBudget;
use noctalia_rs::compat::run_budgeted;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _budget = ClockBudget::new(1.0);
    let _value = run_budgeted(1, 0.0);
    Ok(vec![Op::log("ok")])
}
"#;
    let error = compile_source_strict(source).expect_err("run_budgeted");
    assert!(error.contains("run_budgeted"), "{error}");
}

#[test]
fn strict_allows_qualified_parts_and_clock_budget_forms() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use serde_json::Value;
use std::path::PathBuf;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let built = noctalia_rs::Context::new(
        noctalia_rs::compat::Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: Value::Null,
            config: Value::Null,
            state: Value::Null,
            host: Value::Null,
            data_dir: PathBuf::new(),
        },
        Value::Null,
    );
    let budget: noctalia_rs::compat::ClockBudget = noctalia_rs::compat::ClockBudget::new(2.0);
    // Corpus plugins spell the deadline type through the clock module.
    let _ = budget.remaining();
    let corpus_spelled = noctalia_rs::clock::ClockBudget::new(3.0);
    let _ = corpus_spelled.expired();
    Ok(vec![Op::log(built.entry)])
}
"#;
    let output =
        compile_source_strict(source).expect("qualified carve-out forms");
    assert!(output.contains("lit-entry"), "{output}");
    assert!(output.contains("os.clock()"), "{output}");
}

#[test]
fn strict_clock_budget_alias_keeps_deadline_methods() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::ClockBudget;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let budget = ClockBudget::new(1.0);
    let alias = budget;
    Ok(vec![Op::log(format!("{}", alias.expired()))])
}
"#;
    let output = compile_source_strict(source).expect("budget alias");
    assert!(output.contains("os.clock()"), "{output}");
}

#[test]
fn strict_rejects_clock_budget_param_type() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::ClockBudget;

fn probe(budget: ClockBudget) -> bool {
    budget.expired()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let budget = ClockBudget::new(1.0);
    Ok(vec![Op::log(format!("{}", probe(budget)))])
}
"#;
    let error = compile_source_strict(source).expect_err("budget param type");
    assert!(error.contains("ClockBudget"), "{error}");
}

#[test]
fn strict_rejects_now_ms_on_parts_context() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::Parts;
use serde_json::Value;
use std::path::PathBuf;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let built = Context::new(
        Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: Value::Null,
            config: Value::Null,
            state: Value::Null,
            host: Value::Null,
            data_dir: PathBuf::new(),
        },
        Value::Null,
    );
    Ok(vec![Op::log(built.now_ms.to_string())])
}
"#;
    let error =
        compile_source_strict(source).expect_err("now_ms on Parts context");
    assert!(error.contains("now_ms"), "{error}");
}

#[test]
fn strict_allows_annotated_budget_let_inside_closure_body() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::ClockBudget;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let probe = |value: i64| -> bool {
        let budget: ClockBudget = ClockBudget::new(1.0);
        budget.expired() || value > 0
    };
    Ok(vec![Op::log(format!("{}", probe(0)))])
}
"#;
    let output =
        compile_source_strict(source).expect("closure body budget let");
    assert!(output.contains("os.clock()"), "{output}");
}

#[test]
fn strict_rejects_chained_now_ms_on_parts_context() {
    let source = r#"use noctalia_rs::{Context, Op, Result};
use noctalia_rs::compat::Parts;
use serde_json::Value;
use std::path::PathBuf;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let now_ms = Context::new(
        Parts {
            entry: "lit-entry".to_owned(),
            event: "lit-event".to_owned(),
            payload: Value::Null,
            config: Value::Null,
            state: Value::Null,
            host: Value::Null,
            data_dir: PathBuf::new(),
        },
        Value::Null,
    )
    .now_ms;
    Ok(vec![Op::log(now_ms.to_string())])
}
"#;
    let error = compile_source_strict(source)
        .expect_err("chained now_ms on Parts context");
    assert!(error.contains("now_ms"), "{error}");
}
