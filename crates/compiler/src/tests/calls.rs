use super::*;

#[test]
fn lazy_fallback_closures_stay_inside_the_nil_branch() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.state_value::<String>("value").map_or_else(
        || "fallback".to_owned(),
        |text| text,
    );
    let _ = ctx.state_value::<String>("other").ok_or_else(|| "missing");
    Ok(vec![Op::log(value)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &[
            "local __t1 = plugin_state[\"value\"]",
            "if __t1 == nil then",
        ],
    );
    assert!(compiled.source.contains("if __t3 == nil then"));
    assert!(
        !compiled
            .source
            .contains("local __t4 = error(tostring(\"missing\"))")
    );
}

#[test]
fn rejects_duplicate_globs_of_different_functions() {
    let handler = r#"
use crate::a::*;
use crate::b::*;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = shared();
    Ok(vec![Op::log(text)])
}
"#;
    let modules = [
        Module {
            path: "a",
            source: "pub fn shared() -> String { \"a\".to_owned() }",
        },
        Module {
            path: "b",
            source: "pub fn shared() -> String { \"b\".to_owned() }",
        },
    ];
    let error = compile(
        &source(handler),
        &module_options("handler", EntryKind::Service, &modules),
    )
    .expect_err("ambiguous");
    assert!(
        error.message.contains("no function in the crate matches"),
        "{}",
        error.message
    );
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn mem_take_replace_and_swap_lower_to_place_writes() {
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
        "{}:{}:{}:{}:{}", taken.len(), row.len(), old, x, y
    ))])
}
"#;
    let output = compile_strict(handler).expect("mem calls compile");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(!output.contains("mem::"), "{output}");
}

#[test]
fn atomic_char_and_utf8_constructors_lower() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let flag = std::sync::atomic::AtomicBool::new(true);
    let letter = char::from_u32(65).unwrap_or('?');
    let digit = std::char::from_digit(15, 16).unwrap_or('0');
    let text = String::from_utf8(vec![104, 105]).ok().unwrap_or_default();
    Ok(vec![Op::log(format!("{flag}:{letter}:{digit}:{text}"))])
}
"#;
    let output = compile_strict(handler).expect("constructors compile");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("__check_utf8"), "{output}");
    assert!(output.contains("utf8.char"), "{output}");
}

#[test]
fn qualified_bytebuf_new_lowers_in_strict() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let content = "hi".to_owned();
    Ok(vec![Op::copy_bytes(
        noctalia_rs::ByteBuf::new(content.as_bytes().to_vec()),
        "text/plain;charset=utf-8",
    )])
}
"#;
    let output = compile_strict(handler).expect("qualified ByteBuf compiles");
    assert!(output.contains("noctalia.copyToClipboard("), "{output}");
}

#[test]
fn err_tail_in_a_result_helper_lowers_to_the_error_pair() {
    let handler = r#"
fn decode(flag: bool) -> Result<String, String> {
    match flag {
        true => Ok("yes".to_owned()),
        false => Err("no".to_owned()),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = decode(false).ok().unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict(handler).expect("Err tail compiles");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
}

#[test]
fn err_outside_tail_position_stays_rejected() {
    let bound = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let result = Err("no".to_owned());
    Ok(vec![Op::log(result.is_err().to_string())])
}
"#;
    let error = compile_strict(bound).expect_err("bound Err bails in strict");
    assert!(error.contains("`Err` outside"), "{error}");
    let error =
        compile(&source(bound), &options("handler", EntryKind::Service))
            .expect_err("bound Err bails in auto");
    assert!(error.message.contains("`Err` outside"), "{}", error.message);

    let matched = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    match Err::<String, String>("no".to_owned()) {
        Ok(text) => Ok(vec![Op::log(text)]),
        Err(error) => Ok(vec![Op::log(error)]),
    }
}
"#;
    let error =
        compile_strict(matched).expect_err("matched Err bails in strict");
    assert!(error.contains("`Err` outside"), "{error}");
}

#[test]
fn err_in_handler_tail_positions_lowers_by_throwing() {
    for handler in [
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        return Ok(vec![Op::log("up")]);
    }
    Err("no".to_owned())
}
"#,
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        Ok(vec![Op::log("up")])
    } else {
        Err("no".to_owned())
    }
}
"#,
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "update" => Ok(vec![Op::log("up")]),
        _ => Err("no".to_owned()),
    }
}
"#,
    ] {
        let compiled = compile_ok(handler, "handler", EntryKind::Service);
        let parsed =
            crate::luau_ast::parse_script(&compiled.source, "generated.luau");
        assert!(
            !parsed.opaque,
            "generated script did not parse:\n{}",
            compiled.source
        );
        assert!(compiled.source.contains("error("), "{}", compiled.source);
    }
}

#[test]
fn err_in_return_if_lowers_in_handler_and_result_helper() {
    let handler_form = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    return if ctx.event == "update" {
        Ok(vec![Op::log("up")])
    } else {
        Err("no".to_owned())
    };
}
"#;
    let compiled = compile_ok(handler_form, "handler", EntryKind::Service);
    let parsed =
        crate::luau_ast::parse_script(&compiled.source, "generated.luau");
    assert!(
        !parsed.opaque,
        "generated script did not parse:\n{}",
        compiled.source
    );
    assert!(compiled.source.contains("error("), "{}", compiled.source);

    let helper_form = r#"
fn decode(flag: bool) -> Result<String, String> {
    return if flag {
        Ok("yes".to_owned())
    } else {
        Err("no".to_owned())
    };
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = decode(false).ok().unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let output =
        compile_strict(helper_form).expect("return if Err helper compiles");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("return nil, "), "{output}");

    let paren_forms = [
        r#"
fn decode(flag: bool) -> Result<String, String> {
    return (if flag { Ok("yes".to_owned()) } else { Err("no".to_owned()) });
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = decode(false).ok().unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#,
        r#"
fn decode(flag: bool) -> Result<String, String> {
    if flag { return Ok("yes".to_owned()); }
    return (Err("no".to_owned()));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = decode(false).ok().unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#,
    ];
    for form in paren_forms {
        let output = compile_strict(form).expect("paren return Err compiles");
        let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
        assert!(!parsed.opaque, "generated script did not parse:\n{output}");
        assert!(output.contains("return nil, "), "{output}");
    }
}

#[test]
fn self_associated_call_uses_the_impl_class() {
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
    Ok(vec![Op::log(Coarse::of(3))])
}
"#;
    let output = compile_strict(handler).expect("Self call compiles");
    assert!(output.contains("\"d\""), "{output}");
}

#[test]
fn mem_take_on_guard_field_lowers_in_auto() {
    let handler = r#"
struct ServiceState {
    pending: Vec<String>,
}

static SERVICE: std::sync::OnceLock<std::sync::Mutex<ServiceState>> = std::sync::OnceLock::new();

fn service_lock() -> std::sync::MutexGuard<'static, ServiceState> {
    SERVICE
        .get_or_init(|| std::sync::Mutex::new(ServiceState { pending: Vec::new() }))
        .lock()
        .unwrap()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pending = std::mem::take(&mut service_lock().pending);
    Ok(vec![Op::log(pending.len().to_string())])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let parsed =
        crate::luau_ast::parse_script(&compiled.source, "generated.luau");
    assert!(!parsed.opaque, "auto parse failed:\n{}", compiled.source);
}

#[test]
fn mem_take_on_annotated_row_lowers_in_strict() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut row: Vec<noctalia_rs::ui::UiNode> = Vec::new();
    row.push(ui::button(json!({ "text": "x" })));
    let taken = std::mem::take(&mut row);
    Ok(vec![Op::log(taken.len().to_string())])
}
"#;
    let output = compile_strict(handler).expect("annotated row take compiles");
    assert!(output.contains("row"), "{output}");
}
