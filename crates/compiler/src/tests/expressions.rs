use super::*;

#[test]
fn compiles_a_hello_bar_handler() {
    let handler = r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" || ctx.event == "click" {
        let message = ctx.config_str("message")
            .unwrap_or_default()
            .into_owned();
        Ok(vec![Op::BarText { text: message }])
    } else {
        Ok(Vec::new())
    }
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);

    assert_all(
        &compiled.source,
        &["local function body_", "function update() body_"],
    );
    assert_all(
        &compiled.source,
        &["noctalia.getConfig(\"message\")", "or \"\""],
    );
    assert_all(
        &compiled.source,
        &["barWidget.setText(message)", "function onClick() body_"],
    );
    assert!(!compiled.source.contains("require("));
    assert!(!compiled.source.contains("bridge."));
    assert_eq!(compiled.events, vec!["click", "render"]);
    assert!(
        compiled.source.len() < 3_000,
        "hello world should stay small: {} bytes",
        compiled.source.len()
    );
}

#[test]
fn keeps_source_indentation_and_escapes() {
    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![
        Op::BarText { text: "quote \" and \\ slash".to_owned() },
        Op::log("line\nbreak"),
    ])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(
        compiled
            .source
            .contains(r#"barWidget.setText("quote \" and \\ slash")"#)
    );
    assert!(compiled.source.contains(r#"noctalia.log("line\nbreak")"#));
}

#[test]
fn escapes_control_characters_as_padded_decimal_bytes() {
    let handler = r##"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("\u{1}5")])
}
"##;
    let compiled =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect("compiles");
    assert!(
        compiled.source.contains(r#""\0015""#),
        "{}",
        compiled.source
    );
}

#[test]
fn compiles_ranges_remainders_and_unwrap() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let rows = ctx.payload_arg(0).unwrap();
    let mut total = 0;
    for index in 0..3 {
        total += index % 2;
    }
    for index in 0..=3 {
        total += rows.get(index).as_i64().unwrap_or(0);
    }
    let text = format!("{total:x}");
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("format spec is rejected");
    assert!(
        error.message.contains("format specifier"),
        "{}",
        error.message
    );

    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let rows = ctx.payload_arg(0).unwrap();
    let mut total = 0;
    for index in 0..3 {
        total += index % 2;
    }
    for index in 0..=3 {
        total += rows.get(index).as_i64().unwrap_or(0);
    }
    Ok(vec![Op::log(format!("done {}", total))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &["for index = 0, (3) - 1 do", "for index = 0, 3 do"],
    );
    assert_all(
        &compiled.source,
        &["irem(index, 2)", "local function irem(a, b)"],
    );
    assert_all(
        &compiled.source,
        &[
            "unwrap(payload.args[(0) + 1])",
            "local function unwrap(value)",
        ],
    );
}

#[test]
fn lowers_question_mark_on_options_and_results() {
    let handler = r#"
fn option(ctx: &Context, ops: &mut Vec<Op>) {
    let value = ctx.config_str("message")?;
    ops.push(Op::log(value));
}
fn result(ctx: &Context) -> Result<i64> { Ok(ctx.now_ms) }
fn value(ctx: &Context, ops: &mut Vec<Op>) {
    let now = result(ctx)?;
    ops.push(Op::log(format!("{}", now)));
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    option(ctx, &mut ops);
    value(ctx, &mut ops);
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert!(compiled.source.contains("== nil then return end"));
}

#[test]
fn emits_closures_as_lua_functions() {
    let handler = r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let double = |value: i64| value * 2;
    let add = |left: i64, right: i64| { left + right };
    let first = double(2);
    let second = add(1, 2);
    let ignored = |_value: i64| 0;
    let third = ignored(1);
    Ok(vec![Op::log(ctx.tr("key", &[("first", json!(first)), ("second", json!(second)), ("third", json!(third))]))])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &["function(value)", "function(left, right)"],
    );
    assert!(compiled.source.contains("double(2)"));
}

#[test]
fn bails_on_array_initializers_and_comparators_with_positions() {
    {
        let handler = "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let values = std::array::from_fn(|_| 1); Ok(vec![]) }";
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bail");
        assert!(error.line > 0 && error.column > 0, "{error:?}");
        assert!(
            error.render("main.rs").starts_with(&format!(
                "main.rs:{}:{}:",
                error.line, error.column
            )),
            "{error:?}"
        );
        assert!(error.message.contains("from_fn"), "{}", error.message);
    }
}

#[test]
fn compiles_byte_literals() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let marker = b'#';
    let label = b"ready";
    Ok(vec![Op::log(format!("{marker}{label}"))])
}
"#;
    let compiled =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect("byte literals");
    assert!(
        compiled.source.contains("local marker = 35"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("local label = \"ready\""),
        "{}",
        compiled.source
    );
}

#[test]
fn rejects_let_chain_binding_shadowing() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let outer = 10;
    let value = if let Some(outer) = Some(5) && let Some(extra) = Some(1) {
        outer
    } else {
        outer
    };
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("shadowing");
    assert!(error.message.contains("cannot shadow"), "{}", error.message);
}

#[test]
fn void_if_branches_do_not_emit_empty_assignments() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let flag = ctx.event == "never";
    let _picked = if flag {
        Op::log("a")
    } else {
        Op::log("b")
    };
    Ok(vec![])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Widget);
    assert!(
        !compiled.source.lines().any(|line| {
            let line = line.trim();
            line.starts_with("__t") && line.ends_with('=')
        }),
        "{}",
        compiled.source
    );
}

#[test]
fn control_characters_escape_as_padded_bytes() {
    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let s = "\u{1}2";
    Ok(vec![Op::log(s)])
}
"#;
    let compiled =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect("compiles");
    assert!(
        compiled.source.contains(r#""\0012""#),
        "{}",
        compiled.source
    );
}

#[test]
fn user_binding_named_like_the_prelude_is_renamed() {
    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let irem = 5i64;
    let r = 10i64 % 3;
    Ok(vec![Op::log(format!("{irem},{r}"))])
}
"#;
    let compiled =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect("compiles");
    assert!(
        compiled.source.contains("local irem_1 = 5"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("irem(10, 3)"),
        "{}",
        compiled.source
    );
}

#[test]
fn helper_parameter_named_like_a_temp_does_not_steal_the_result_temp() {
    let handler = r#"
fn pick(__t1: i64, m: &mut i64) -> i64 {
    *m += __t1;
    __t1 + *m
}
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 1i64;
    let value = pick(41, &mut n);
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let compiled = compile(
        &source(handler),
        &super::strict_options(
            "widget",
            EntryKind::Widget,
            crate::StrictOptions {
                config: "local CONFIG = {}\n",
                translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
                assets: &[],
            },
        ),
    )
    .expect("compiles");
    assert!(
        !compiled.source.contains("local __t1 = 41"),
        "{}",
        compiled.source
    );
}
