use super::*;

#[test]
fn inlines_a_module_handler() {
    let main = r#"
mod widget;
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    widget::handle(ctx)
}
"#;
    let widget = r#"
use noctalia_rs::{Context, Op, Result};

pub fn handle(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    ops.push(Op::BarText { text: ctx.config_str("message").unwrap_or_default().into_owned() });
    Ok(ops)
}
"#;
    let modules = [Module {
        path: "widget",
        source: widget,
    }];
    let compiled = compile(
        &source(main),
        &module_options("widget", EntryKind::Widget, &modules),
    )
    .expect("compiles");
    assert_all(
        &compiled.source,
        &["barWidget.setText(", "noctalia.getConfig(\"message\")"],
    );
    assert!(compiled.source.contains("or \"\""));
    assert!(!compiled.source.contains("widget::handle"));
    assert!(compiled.source.contains("do\n"));
}

#[test]
fn inlines_a_mut_ops_helper() {
    let handler = r#"
fn ensure(ctx: &Context, ops: &mut Vec<Op>) {
    if ctx.event == "render" {
        ops.push(Op::BarText { text: "top".to_owned() });
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    ensure(ctx, &mut ops);
    ops.push(Op::log("done"));
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(&compiled.source, &["do\n", "barWidget.setText(\"top\")"]);
    assert!(compiled.source.contains("noctalia.log(\"done\")"));
}

#[test]
fn inlines_a_value_helper() {
    let handler = r#"
fn label(ctx: &Context) -> String {
    match ctx.event.as_str() {
        "render" => format!("shown {}", ctx.now_ms),
        _ => "hidden".to_owned(),
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::BarText { text: label(ctx) }])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &["local __t1", "__t1 = \"shown \" .. noctalia.nowMs()"],
    );
    assert!(compiled.source.contains("barWidget.setText(__t1)"));
}

#[test]
fn resolves_crate_self_and_super_paths() {
    let main = r#"
mod common;
mod widget;
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(common::label(ctx))])
}
"#;
    let common = r#"
use noctalia_rs::Context;

pub fn label(ctx: &Context) -> String {
    format!("{}", util::value(ctx))
}

pub fn suffix(_ctx: &Context) -> String {
    "!".to_owned()
}
"#;
    let util = r#"
use noctalia_rs::Context;

pub fn value(ctx: &Context) -> String {
    super::suffix(ctx)
}
"#;
    let modules = [
        Module {
            path: "common",
            source: common,
        },
        Module {
            path: "common::util",
            source: util,
        },
    ];
    let compiled = compile(
        &source(main),
        &module_options("widget", EntryKind::Widget, &modules),
    )
    .expect("compiles");
    assert_all(&compiled.source, &["noctalia.log(", "\"!\""]);
}

#[test]
fn resolves_use_aliases_and_crate_paths() {
    let main = r#"
mod panel;
use crate::panel::handle as panel_handler;
"#;
    let panel = r#"
use noctalia_rs::{Context, Op, Result};

pub fn handle(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(ctx.event.as_str())])
}
"#;
    let modules = [Module {
        path: "panel",
        source: panel,
    }];
    let compiled = compile(
        &source(main),
        &module_options("panel_handler", EntryKind::Panel, &modules),
    )
    .expect("compiles");
    assert!(compiled.source.contains("noctalia.log(\"render\")"));
}

#[test]
fn rejects_recursive_and_cyclic_helpers() {
    let handler = r#"
fn first(ctx: &Context, ops: &mut Vec<Op>) {
    second(ctx, ops);
}
fn second(ctx: &Context, ops: &mut Vec<Op>) {
    first(ctx, ops);
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    first(ctx, &mut ops);
    Ok(ops)
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("cycle");
    assert!(
        error.message.contains("recursive helper"),
        "{}",
        error.message
    );
}

#[test]
fn supports_early_return_and_question_mark_in_helpers() {
    for helper in [
        "fn helper(ctx: &Context, ops: &mut Vec<Op>) { if ctx.now_ms > 0 { return; } ops.push(Op::log(\"x\")); }",
        "fn helper(ctx: &Context, ops: &mut Vec<Op>) { let value = ctx.config_str(\"message\")?; ops.push(Op::log(value)); }",
    ] {
        let handler = format!(
            "{helper}\nfn widget(ctx: &Context) -> Result<Vec<Op>> {{\n    let mut ops = Vec::new();\n    if ctx.event == \"render\" {{ helper(ctx, &mut ops); }}\n    Ok(ops)\n}}\n"
        );
        let compiled =
            compile(&source(&handler), &options("widget", EntryKind::Widget))
                .expect("compiles");
        assert_all(&compiled.source, &["(function()", "end)()"]);
    }
}

#[test]
fn compiles_closures_in_helpers() {
    let helper = "fn helper(ctx: &Context, ops: &mut Vec<Op>) { let find = |a: i64| a; let _ = find(1); }";
    let handler = format!(
        "{helper}\nfn widget(ctx: &Context) -> Result<Vec<Op>> {{\n    let mut ops = Vec::new();\n    if ctx.event == \"render\" {{ helper(ctx, &mut ops); ops.push(Op::log(\"x\")); }}\n    Ok(ops)\n}}\n"
    );
    let compiled =
        compile(&source(&handler), &options("widget", EntryKind::Widget))
            .expect("compiles");
    assert!(compiled.source.contains("function(a)"));
}

#[test]
fn copies_back_mut_string_borrows() {
    let handler = r#"
fn helper(word: &mut String) {
    word.push('x');
    word.push_str("y");
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut word = String::new();
    helper(&mut word);
    Ok(vec![Op::log(word)])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(&compiled.source, &[" .. (\"x\")", " .. (\"y\")"]);
    assert!(compiled.source.contains("noctalia.log(word)"));
}

#[test]
fn copies_back_mut_value_reassignment() {
    let handler = r#"
fn apply(value: &mut serde_json::Value, ok: bool) {
    if !ok {
        return;
    }
    *value = json!({ "ready": true });
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut value = json!({});
    apply(&mut value, ctx.event == "render");
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(&compiled.source, &["= { ready = true }", "do\n"]);
}

#[test]
fn copies_back_mut_scalars_after_early_returns() {
    let handler = r#"
fn mark(flag: &mut bool, count: &mut i64, early: bool) {
    if early {
        *flag = true;
        *count = 1;
        return;
    }
    *flag = false;
    *count = 0;
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut flag = false;
    let mut count = 0;
    mark(&mut flag, &mut count, ctx.event == "render");
    Ok(vec![Op::log(flag.to_string()), Op::log(count.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(&compiled.source, &["= true", "= 1"]);
    assert!(compiled.source.matches("flag = ").count() > 2);
    assert!(compiled.source.matches("count = ").count() > 2);
}

#[test]
fn rejects_mut_borrows_that_cannot_be_inlined() {
    let handler = r#"
fn helper(word: &mut &mut String) {
    **word = "x".to_owned();
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut word = String::new();
    let mut reference = &mut word;
    helper(&mut reference);
    Ok(vec![Op::log(word)])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(error.message.contains("&mut"), "{}", error.message);
}

#[test]
fn rejects_unresolved_module_calls() {
    let handler = r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    missing::handle(ctx)
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("call to `missing::handle`"),
        "{}",
        error.message
    );
}

#[test]
fn reports_positions_from_the_helper_module() {
    let main = r#"
mod widget;
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    widget::handle(ctx)
}
"#;
    let widget = r#"
use noctalia_rs::{Context, Op, Result};

pub fn handle(_ctx: &Context) -> Result<Vec<Op>> {
    let bad = std::process::id();
    let _ = bad;
    Ok(Vec::new())
}
"#;
    let modules = [Module {
        path: "widget",
        source: widget,
    }];
    let error = compile(
        &source(main),
        &module_options("widget", EntryKind::Widget, &modules),
    )
    .expect_err("bail");
    assert_eq!(
        error.render("main.rs"),
        format!("widget:{}:{}: {}", error.line, error.column, error.message)
    );
    assert!(error.line > 0);
}

#[test]
fn rejects_inline_signature_mismatches() {
    for handler in [
        r#"
fn helper(ctx: &Context) {}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    helper(ctx, ctx);
    Ok(Vec::new())
}
"#,
        r#"
fn helper(other: &Context) { let _ = other; }
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    helper(missing);
    Ok(Vec::new())
}
"#,
        r#"
fn helper(ops: &mut Vec<Op>) {}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    helper(&mut Vec::new());
    Ok(Vec::new())
}
"#,
        r#"
fn helper(ctx: &Context) -> Result<String> { Ok(String::new()) }
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    helper(ctx)
}
"#,
        r#"
fn helper(ctx: &Context) -> Vec<Op> { Vec::new() }
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    helper(ctx)
}
"#,
        r#"
fn helper(ctx: &Context) -> Result<Vec<Op>> { Ok(Vec::new()) }
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let value = helper(ctx);
    Ok(value)
}
"#,
        r#"
        r#"
fn helper(ctx: &Context) -> String { let _ = ctx; }
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let value = helper(ctx);
    Ok(vec![Op::log(value)])
}
"#,
    ] {
        assert!(
            compile(&source(handler), &options("widget", EntryKind::Widget))
                .is_err(),
            "should bail: {handler}"
        );
    }
}

#[test]
fn rejects_inline_depth_and_unsupported_ops() {
    let mut handler = String::new();
    for index in 0..10 {
        handler.push_str(&format!(
            "fn helper{index}(ctx: &Context, ops: &mut Vec<Op>) {{\n    helper{}(ctx, ops);\n}}\n",
            index + 1
        ));
    }
    handler.push_str("fn helper10(_ctx: &Context, _ops: &mut Vec<Op>) {}\n");
    handler.push_str(
        "fn widget(ctx: &Context) -> Result<Vec<Op>> {\n    let mut ops = Vec::new();\n    helper0(ctx, &mut ops);\n    Ok(ops)\n}\n",
    );
    let error =
        compile(&source(&handler), &options("widget", EntryKind::Widget))
            .expect_err("depth");
    assert!(error.message.contains("depth limit"), "{}", error.message);

    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::query("id", "noctalia", &["nowMs"], vec![], "out.json")])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("query");
    assert!(error.message.contains("response path"), "{}", error.message);
}

#[test]
fn rejects_a_void_helper_in_value_position() {
    let handler = r#"
fn helper() {}
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let value = helper();
    let _ = value;
    Ok(vec![])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("void helper");
    assert!(
        error.message.contains("returns no value"),
        "{}",
        error.message
    );
}

#[test]
fn unit_helpers_compile_inside_closures() {
    let handler = r#"
fn refresh(_ctx: &Context, ops: &mut Vec<Op>) {
    ops.push(Op::log("tick"));
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    static INIT: Once = Once::new();
    INIT.call_once(|| refresh(ctx, &mut ops));
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("noctalia.log(\"tick\")"),
        "{}",
        compiled.source
    );
}

#[test]
fn rejects_index_operands_that_are_mutated_in_the_same_call() {
    let handler = r#"
fn bump(value: &mut i64, index: &mut i64) {
    *value = 5;
    *index = 1;
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut nums: Vec<i64> = vec![0, 0, 0];
    let mut index = 0;
    bump(&mut nums[index], &mut index);
    Ok(vec![Op::log(nums[0].to_string())])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("cannot preserve `&mut` aliasing"),
        "{}",
        error.message
    );
}

#[test]
fn keeps_immutable_index_operands() {
    let handler = r#"
fn bump(value: &mut i64, index: i64) {
    *value = 5;
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut nums: Vec<i64> = vec![0, 0, 0];
    let index = 0;
    bump(&mut nums[index], index);
    Ok(vec![Op::log(nums[0].to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(compiled.source.contains("nums[(index) + 1] = value"));
}

#[test]
fn rejects_unsupported_string_mutators() {
    let handler = r#"
fn replace(text: &mut String) {
    text.insert(1, 'x');
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = String::new();
    replace(&mut text);
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("String::insert"),
        "{}",
        error.message
    );
}

#[test]
fn keeps_nested_helper_copy_backs_in_their_own_frame() {
    let handler = r#"
fn inner(n: &mut i64) -> i64 {
    *n = 9;
    *n
}
fn outer(n: &mut i64, p: &mut i64) -> i64 {
    let mut local = *p;
    *n = inner(&mut local);
    *n
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut total = 0;
    let mut source = 1;
    let value = outer(&mut total, &mut source);
    Ok(vec![Op::log(value.to_string()), Op::log(total.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(compiled.source.contains("(function()"));
    assert_eq!(compiled.source.matches("total = n").count(), 2);
}

#[test]
fn rejects_shadowed_mut_parameters() {
    let handler = r#"
fn helper(n: &mut i64) -> i64 {
    *n = 1;
    let n = 2;
    n + 3
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let value = helper(&mut n);
    Ok(vec![Op::log(value.to_string()), Op::log(n.to_string())])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(error.message.contains("shadowed"), "{}", error.message);
}

#[test]
fn rejects_aliased_mut_string_reborrows() {
    let handler = r#"
fn helper(text: &mut String) {
    let alias = &mut *text;
    alias.push_str("x");
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = String::new();
    helper(&mut text);
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("mutable reborrows"),
        "{}",
        error.message
    );
}

#[test]
fn keeps_non_shadowing_mut_parameters() {
    let handler = r#"
fn helper(n: &mut i64) -> i64 {
    *n = 1;
    let extra = 2;
    *n + extra + 2
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut total = 0;
    let value = helper(&mut total);
    Ok(vec![Op::log(value.to_string()), Op::log(total.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(compiled.source.contains("((n + extra) + 2)"));
}

#[test]
fn covers_alias_checks_in_nested_blocks() {
    let shadow = r#"
fn helper(n: &mut i64) -> i64 {
    if *n > 0 {
        let n = 2;
        *n = 3;
    }
    *n = 1;
    *n
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let value = helper(&mut n);
    Ok(vec![Op::log(value.to_string()), Op::log(n.to_string())])
}
"#;
    let error = compile(&source(shadow), &options("widget", EntryKind::Widget))
        .expect_err("bail");
    assert!(error.message.contains("shadowed"), "{}", error.message);

    let reborrow = r#"
fn helper(text: &mut String) {
    if true {
        let alias = &mut *text;
        alias.push_str("x");
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = String::new();
    helper(&mut text);
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(reborrow), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("mutable reborrows"),
        "{}",
        error.message
    );

    let mutator = r#"
fn helper(text: &mut String) {
    if true {
        text.remove(0);
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = String::new();
    helper(&mut text);
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(mutator), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("String::remove"),
        "{}",
        error.message
    );
}

#[test]
fn rejects_computed_index_destinations() {
    let handler = r#"
fn bump(value: &mut i64, keys: &[usize]) {
    *value = 5;
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut nums: Vec<i64> = vec![0, 0, 0];
    let keys = [0usize];
    bump(&mut nums[keys[0]], &keys);
    Ok(vec![Op::log(nums[0].to_string())])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("computed index"),
        "{}",
        error.message
    );
}

#[test]
fn rejects_reborrows_passed_to_nested_helpers() {
    let handler = r#"
fn inner(n: &mut i64) {
    *n = 5;
}
fn helper(n: &mut i64) {
    inner(&mut *n);
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    helper(&mut n);
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(error.message.contains("nested calls"), "{}", error.message);
}

#[test]
fn forwarded_mut_bool_cannot_silently_demote_in_auto_mode() {
    let handler = r#"
fn inner(flag: &mut bool) -> String {
    let text = std::fs::read_link("/tmp/x")
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_default();
    *flag = true;
    text
}
fn outer(flag: &mut bool) -> String {
    inner(flag)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut flag = false;
    let text = outer(&mut flag);
    Ok(vec![Op::log(format!("{text}:{flag}"))])
}
"#;
    let error = compile(
        &source(handler),
        &native_options("handler", EntryKind::Widget),
    )
    .expect_err("a demoted inner would silently drop the mutation");
    assert!(
        error.message.contains("&mut") || error.message.contains("native"),
        "{}",
        error.message
    );
}

#[test]
fn compiles_forwarded_mut_bool_chains_in_auto_mode() {
    let handler = r#"
fn inner(flag: &mut bool) {
    *flag = true;
}
fn outer(flag: &mut bool) {
    inner(flag);
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut flag = false;
    outer(&mut flag);
    Ok(vec![Op::log(flag.to_string())])
}
"#;
    let compiled = compile(
        &source(handler),
        &native_options("handler", EntryKind::Widget),
    )
    .expect("fully inlinable forwarded chain compiles");
    assert!(
        compiled.source.contains("flag = true"),
        "{}",
        compiled.source
    );
}

#[test]
fn copies_back_tuple_assignments() {
    let handler = r#"
fn helper(a: &mut Value, b: &mut Value) {
    (*a, *b) = (json!(1), json!(2));
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut left = json!(0);
    let mut right = json!(0);
    helper(&mut left, &mut right);
    Ok(vec![Op::log(left.to_string()), Op::log(right.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(compiled.source.contains("left = a"), "{}", compiled.source);
    assert!(compiled.source.contains("right = b"), "{}", compiled.source);
}

#[test]
fn rejects_implicit_format_captures_of_mut_parameters() {
    let handler = r#"
fn helper(n: &mut i64) -> String {
    *n = 5;
    format!("{n}")
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let text = helper(&mut n);
    Ok(vec![Op::log(text), Op::log(n.to_string())])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(
        error.message.contains("implicit format captures"),
        "{}",
        error.message
    );
}

#[test]
fn keeps_json_field_keys_when_renaming_values() {
    let handler = r#"
fn helper(n: &mut i64) -> Value {
    *n = 5;
    json!({ n: *n })
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let value = helper(&mut n);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(
        compiled.source.contains("{ n = __t2 }"),
        "{}",
        compiled.source
    );
}

#[test]
fn nested_vec_inserts_are_not_rewritten_as_string_appends() {
    let handler = r#"
fn collect(s: &mut Vec<String>, value: &str) {
    s.push(value.to_owned());
}
fn outer(s: &mut String, rows: &mut Vec<String>) {
    s.push_str("x");
    collect(rows, s);
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = String::new();
    let mut rows: Vec<String> = Vec::new();
    outer(&mut text, &mut rows);
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(
        compiled.source.contains("table.insert(s, value)"),
        "{}",
        compiled.source
    );
}
