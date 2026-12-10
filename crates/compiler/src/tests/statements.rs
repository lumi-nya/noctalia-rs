use super::*;

#[test]
fn rejects_constructs_outside_the_subset() {
    for handler in [
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let x = ctx.calendar_events(\"a\"); Ok(vec![]) }",
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { match ctx.event.as_str() { other => { let _ = other; Ok(Vec::new()) } } }",
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let x = std::process::id(); Ok(vec![]) }",
    ] {
        assert!(
            compile(&source(handler), &options("handler", EntryKind::Widget))
                .is_err(),
            "should reject: {handler}"
        );
    }
}

#[test]
fn wraps_early_returns_in_an_iife_inside_nested_loops() {
    let handler = r#"
fn helper(ops: &mut Vec<Op>) {
    for index in 0..3 {
        if index == 1 {
            return;
        }
        ops.push(Op::log(format!("{}", index)));
    }
}
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    helper(&mut ops);
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(&compiled.source, &["(function()", "end)()"]);
    assert!(compiled.source.contains("for index = 0, (3) - 1 do"));
}

#[test]
fn compiles_if_let_matches_and_tuple_bindings() {
    let handler = r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let (first, second) = ("a", "b");
    if let Some(value) = ctx.config_str("message") {
        if matches!(value.as_str(), Some(_)) {
            return Ok(vec![Op::log(format!("{}{}", first, second))]);
        }
    }
    let Some(fallback) = ctx.config_str("message") else {
        return Ok(vec![Op::log("fallback")]);
    };
    Ok(vec![Op::log(fallback)])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &["local first, second =", "local value = __t"],
    );
    assert!(!compiled.source.contains("if __static"));
    assert!(compiled.source.contains("if (((value ~= nil)))"));
    assert!(!compiled.source.contains("if __static"));
}

#[test]
fn bails_on_constructs_without_a_safe_translation() {
    for handler in [
        "fn widget(_ctx: &Context) -> Result<Vec<Op>> { Ok(vec![Op::http_bytes(json!({}), 1)]) }",
        "fn widget(_ctx: &Context) -> Result<Vec<Op>> { other = 1; Ok(vec![]) }",
    ] {
        let error =
            compile(&source(handler), &options("widget", EntryKind::Widget))
                .expect_err("bail");
        assert!(error.line > 0 && error.column > 0);
        assert!(!error.message.is_empty());
    }
}

#[test]
fn compiles_nested_table_assignment() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut state = ctx.state;
    state.inner.value = 1;
    state.rows[0] = json!({ "ok": true });
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &["state.inner.value = 1", "state.rows[(0) + 1] ="],
    );
}

#[test]
fn compiles_nested_matches_with_enum_and_value_patterns() {
    let handler = r#"
enum Mode { Fast, Slow }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mode = Mode::Fast;
    let value = serde_json::from_str::<Value>("{}").ok();
    let fast = matches!(mode, Mode::Fast);
    let text = matches!(value, Some(Value::String(_)));
    let typed = matches!(value, Some(Value::Number(_)) | Some(Value::Bool(_)));
    let object = matches!(value, Some(Value::Object(_)));
    let none = matches!(value, None);
    Ok(vec![Op::log(format!("{}{}{}{}{}", fast, text, typed, object, none))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(&compiled.source, &["type(", " or "]);
    assert!(compiled.source.contains(" == nil"));
}

#[test]
fn covers_nested_match_pattern_branches() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = serde_json::from_str::<Value>("{}").ok();
    let literal = matches!(value, Some(Value::String("x")));
    let reference = matches!(value, Some(&Some(_)));
    let paren = matches!(value, Some((_)));
    let path = matches!(value, Some(None));
    let inner = matches!(value, Some(Some(_)));
    let number = matches!(value, Some(Value::Number(_)));
    let array = matches!(value, Some(Value::Array(_)));
    let boolean = matches!(value, Some(Value::Bool(_)));
    let object = matches!(value, Some(Value::Object(_)));
    Ok(vec![Op::log(format!("{}{}{}{}{}{}{}{}{}", literal, reference, paren, path, inner, number, array, boolean, object))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(&compiled.source, &["type(", "~= nil"]);

    for pattern in [
        "crate::Other",
        "Some(crate::Other)",
        "Some(crate::Other(_))",
    ] {
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let value = serde_json::from_str::<Value>(\"{{}}\").ok(); let flag = matches!(value, {pattern}); Ok(vec![Op::log(format!(\"{{}}\", flag))]) }}"
        );
        let error =
            compile(&source(&handler), &options("handler", EntryKind::Service))
                .expect_err("unsupported pattern");
        assert!(
            error.message.contains("pattern"),
            "{pattern}: {}",
            error.message
        );
    }
    for pattern in [
        "Some(crate::Other { value: _ })",
        "crate::Other { value: _ }",
    ] {
        let handler = format!(
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> {{ let value = serde_json::from_str::<Value>(\"{{}}\").ok(); let flag = matches!(value, {pattern}); Ok(vec![Op::log(format!(\"{{}}\", flag))]) }}"
        );
        compile(&source(&handler), &options("handler", EntryKind::Service))
            .unwrap_or_else(|error| panic!("{pattern}: {error}"));
    }
}

#[test]
fn keeps_bodies_with_only_void_method_statements() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut values = vec![1];
    values.clear();
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("table.clear(values)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("local function body_update()"),
        "{}",
        compiled.source
    );
}

#[test]
fn match_guards_read_pattern_bindings() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = match ctx.config.get("host").and_then(Value::as_str) {
        Some(value) if !value.is_empty() => value.to_owned(),
        _ => "127.0.0.1".to_owned(),
    };
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(source.contains("local value = __t"), "{source}");
    assert!(source.contains("if (not (#value == 0)) then"), "{source}");
}

#[test]
fn compiles_nested_or_patterns() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.config.get("x").cloned().unwrap_or(Value::Null);
    let kind = match &value {
        Some(Value::Array(_) | Value::Object(_)) => "table",
        _ => "other",
    };
    let table = matches!(value, None | Some(Value::Null | Value::Bool(false)));
    Ok(vec![Op::log(format!("{kind} {table}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(compiled.source.contains("\"table\""), "{}", compiled.source);
}

#[test]
fn compiles_result_patterns_and_err_arms() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let Ok(count) = serde_json::from_str::<i64>("1") else {
        return Ok(Vec::new());
    };
    if let Ok(Value::Object(value)) = serde_json::from_str::<Value>("{}") {
        let _ = value;
    }
    Ok(vec![Op::log(format!("{count}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(compiled.source.contains("if not ("), "{}", compiled.source);
}

#[test]
fn guards_tuple_loops_over_json_null() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = serde_json::Value::Null;
    let mut total = 0;
    for (key, value) in rows {
        total += value.as_i64().unwrap_or(0) + key.len();
    }
    Ok(vec![Op::log(format!("{total}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(
        generated.contains("in pairs(type(__t1) == \"table\" and __t1 or {})"),
        "{generated}"
    );
}

#[test]
fn renames_luau_keywords_in_loop_and_tuple_bindings() {
    for handler in [
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows: Vec<i64> = vec![1];
    let mut ops = Vec::new();
    for end in rows {
        ops.push(Op::log(format!("{end}")));
    }
    Ok(ops)
}
"#,
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pair = (1, 2);
    let (end, value) = pair;
    Ok(vec![Op::log(format!("{}{}", end, value))])
}
"#,
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.state.get("value");
    let Some(end) = value else {
        return Ok(vec![]);
    };
    Ok(vec![Op::log(format!("{end}"))])
}
"#,
    ] {
        let compiled = compile_ok(handler, "handler", EntryKind::Service);
        assert!(compiled.source.contains("__kw_end"), "{}", compiled.source);
    }
}

#[test]
fn binds_nested_tuple_patterns() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pair = (Some(3), "x");
    if let (Some(number), text) = pair {
        Ok(vec![Op::log(format!("{number}{text}"))])
    } else {
        Ok(vec![])
    }
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("local number"),
        "{}",
        compiled.source
    );
}

#[test]
fn covers_range_and_slice_patterns() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = 4;
    let digits = [1, 2];
    let text = match value {
        0..=9 => {
            match digits {
                [first, second] => format!("{first}{second}"),
                _ => String::new(),
            }
        }
        _ => String::new(),
    };
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(compiled.source.contains(" >= "), "{}", compiled.source);
    assert!(
        compiled.source.contains("local first"),
        "{}",
        compiled.source
    );
}

#[test]
fn covers_at_bindings() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Some(Some(2));
    let text = match value {
        whole @ Some(Some(number)) => format!("{number}"),
        _ => String::new(),
    };
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("local whole"),
        "{}",
        compiled.source
    );
}
#[test]
fn covers_local_consts_and_tuple_assignment() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    const LIMIT: i64 = 3;
    let (left, right) = (1, 2);
    (left, right) = (right, LIMIT);
    Ok(vec![Op::log(format!("{left}{right}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("local left, right"),
        "{}",
        compiled.source
    );
}

#[test]
fn writes_a_field_and_index_through_a_call_result_temp() {
    let handler = r#"
fn make() -> Value {
    json!({ "field": 0 })
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    make().field = json!(2);
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict(handler).expect("field through call");
    let lines: Vec<&str> = output.lines().collect();
    let staged = lines
        .iter()
        .position(|line| {
            line.contains("local __t")
                && line.contains("__noctalia_helper_main__make_")
        })
        .expect("base staged into a temp");
    assert!(
        lines[staged + 1].contains(".field = "),
        "write must land on the temp: {}",
        lines[staged + 1]
    );
    assert!(
        !lines[staged + 1].contains("__noctalia_helper"),
        "base call must run exactly once: {}",
        lines[staged + 1]
    );
    let index_handler = r#"
fn make() -> Value {
    json!([0])
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    make()[0] = json!(2);
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict(index_handler).expect("index through call");
    let lines: Vec<&str> = output.lines().collect();
    let staged = lines
        .iter()
        .position(|line| {
            line.contains("local __t")
                && line.contains("__noctalia_helper_main__make_")
        })
        .expect("index base staged into a temp");
    assert!(
        lines[staged + 1].contains("[") && lines[staged + 1].contains("] = "),
        "index write must land on the temp: {}",
        lines[staged + 1]
    );
}

#[test]
fn writes_through_bound_guard_and_mut_locals() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut guard = LOCK.lock().unwrap();
    *guard = Status { ready: true };
    guard.ready = false;
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict(handler).expect("bound guard");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
        "{output}"
    );
    assert!(
        output.contains("__static_main__LOCK.ready = false"),
        "{output}"
    );
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let r = &mut n;
    *r = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let output = compile_strict(handler).expect("mut local");
    assert!(output.contains("n = 5"), "{output}");
}

#[test]
fn rejects_deref_through_an_escaped_or_reassigned_ref() {
    let escaped = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let r = &mut n;
    let copy = r;
    *r = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict(escaped).expect_err("escaped ref");
    assert!(error.contains("dereference"), "{error}");
    let reassigned = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let mut m = 1;
    let mut r = &mut n;
    r = &mut m;
    *r = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict(reassigned).expect_err("reassigned ref");
    assert!(error.contains("dereference"), "{error}");
}

#[test]
fn statementises_a_helper_call_in_a_loop_condition() {
    let handler = r#"
fn below(n: i64) -> bool { n < 2 }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    while below(n + 1) {
        n += 1;
    }
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let output = compile_strict(handler).expect("loop condition helper");
    let lines: Vec<&str> = output.lines().collect();
    let while_at = lines
        .iter()
        .position(|line| line.trim() == "while true do")
        .expect("while true");
    let staged_at = (while_at + 1..)
        .find(|&at| lines[at].contains("local __t"))
        .expect("staged argument inside the loop");
    let break_at = (staged_at + 1..)
        .find(|&at| {
            lines[at].contains("if not (")
                && lines[at].contains("then break end")
        })
        .expect("break when false");
    let body_at = (break_at + 1..)
        .find(|&at| lines[at].contains("n += "))
        .expect("body after the check");
    assert!(
        while_at < staged_at && staged_at < break_at && break_at < body_at,
        "{output}"
    );
    assert!(
        lines[break_at].contains("__noctalia_helper_main__below_"),
        "{output}"
    );
}

#[test]
fn scopes_while_let_bindings_over_the_body() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut current = Some(3);
    let mut total = 0;
    while let Some(n) = current {
        total += n;
        if n <= 1 {
            current = None;
        } else {
            current = Some(n - 1);
        }
    }
    Ok(vec![Op::log(total.to_string())])
}
"#;
    let output = compile_strict(handler).expect("while let");
    let lines: Vec<&str> = output.lines().collect();
    let while_at = lines
        .iter()
        .position(|line| line.trim() == "while true do")
        .expect("while true");
    let binding_at = (while_at + 1..)
        .find(|&at| lines[at].contains("local n = "))
        .expect("binding inside the loop");
    let body_at = (binding_at + 1..)
        .find(|&at| lines[at].contains("total +="))
        .expect("body after the binding");
    let break_at = (binding_at + 1..)
        .find(|&at| lines[at].contains("then break end"))
        .expect("break check after the binding");
    assert!(binding_at < break_at && break_at < body_at, "{output}");
}

#[test]
fn rejects_break_inside_a_loop_condition() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    while {
        if n < 2 {
            n += 1;
            true
        } else {
            break
        }
    } {
        n += 1;
    }
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("break in condition");
    assert!(error.contains("break"), "{error}");
}

#[test]
fn loops_over_byte_and_char_producers() {
    for (producer, needle, tail) in [
        ("text.as_bytes()", "string.byte(__s, __i)", "total += byte;"),
        ("text.bytes()", "string.byte(__s, __i)", "total += byte;"),
    ] {
        let handler = format!(
            r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {{
    let text = ctx.config_str("message").unwrap_or_default();
    let mut total = 0;
    for byte in {producer} {{
        {tail}
    }}
    Ok(vec![Op::log(total.to_string())])
}}
"#
        );
        let output = compile_strict(&handler).expect("byte loop");
        assert!(output.contains(needle), "{output}");
        assert!(output.contains("for __t"), "{output}");
    }
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.config_str("message").unwrap_or_default();
    let mut seen = String::new();
    for ch in text.chars() {
        seen.push_str(&ch);
    }
    Ok(vec![Op::log(seen)])
}
"#;
    let output = compile_strict(handler).expect("chars loop");
    assert!(output.contains("utf8.codes(__s)"), "{output}");
}

#[test]
fn loops_tuple_bindings_over_a_range() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut total = 0;
    for (index, value) in (0..3).enumerate() {
        total += index + value;
    }
    Ok(vec![Op::log(total.to_string())])
}
"#;
    let output = compile_strict(handler).expect("tuple range loop");
    assert!(output.contains("for index = 0, (3) - 1 do"), "{output}");
    assert!(output.contains("local value = index"), "{output}");
}

#[test]
fn rejects_deref_after_reassignment_inside_a_loop_body() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let mut m = 1;
    let mut r = &mut n;
    while n < 1 {
        r = &mut m;
        n += 1;
    }
    *r = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("loop reassignment");
    assert!(error.contains("dereference"), "{error}");
}

#[test]
fn writes_through_a_reborrow_stably() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let r = &mut n;
    let s = &mut *r;
    *s = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let output = compile_strict(handler).expect("reborrow");
    assert!(output.contains("n = 5"), "{output}");
}

#[test]
fn rejects_deref_through_an_unstable_index_place() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut values = vec![0, 0];
    let mut index = 0;
    let r = &mut values[index];
    index += 1;
    *r = 5;
    Ok(vec![Op::log(values[0].to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("unstable index");
    assert!(error.contains("dereference"), "{error}");
}

#[test]
fn rejects_deref_through_a_map_loop_binding_shadowing_a_ref() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let r = &mut n;
    let rows = json!({ "a": 1 });
    for (r, value) in rows {
        *r = json!(5);
        let _ = value;
    }
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict(handler).expect_err("shadowed ref in map loop");
    assert!(error.contains("dereference"), "{error}");
}
