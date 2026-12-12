use crate::EntryKind;
use crate::compile;

use super::{compile_strict_assets, options, source};

#[test]
fn strict_query_emits_a_direct_call_and_the_response_envelope() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let response = format!("{}/q.json", ctx.data_dir.to_string_lossy());
    ops.push(Op::query("q", "noctalia", &["flatpakAppInstalled"], vec![json!("app")], response));
    Ok(ops)
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("noctalia.flatpakAppInstalled(__unpack({ \"app\" }))")
    );
    assert!(
        output.contains("noctalia.writeFile(response, noctalia.json.encode(")
    );
    assert!(!output.contains("Op::query"));
}

#[test]
fn strict_query_rejects_a_dynamic_path() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let path = vec!["flatpakAppInstalled"];
    let mut ops = Vec::new();
    ops.push(Op::query("q", "noctalia", &path, Vec::new(), String::new()));
    Ok(ops)
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("dynamic path");
    assert!(error.contains("literal path"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_rejects_a_byte_string_with_an_unmappable_escape() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes: &[u8] = b"\u{61}";
    Ok(vec![Op::log(format!("{}", bytes.len()))])
}
"#;
    let error = compile_strict_assets(handler, &[])
        .expect_err("unicode escape in byte string");
    assert!(error.contains("main:6:"), "{error}");
    assert!(
        error.contains("cannot parse string into token stream"),
        "{error}"
    );
}

#[test]
fn strict_whole_config_and_translations_use_the_build_tables() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let config = ctx.config.clone();
    let translations = ctx.translations().clone();
    let _ = config;
    let _ = translations;
    Ok(vec![Op::log("ok")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("deep_clone(CONFIG)"), "{output}");
    assert!(output.contains("deep_clone(TRANSLATIONS)"), "{output}");
}

#[test]
fn strict_folds_a_chmod_on_a_declared_executable_asset() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let path = format!("/plugins/tools/tool");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&path) {
            let mut permissions = metadata.permissions();
            if permissions.mode() & 0o111 == 0 {
                permissions.set_mode(0o755);
                let _ = fs::set_permissions(&path, permissions);
            }
        }
    }
    Ok(vec![Op::log(path)])
}
"#;
    let output = compile_strict_assets(handler, &[("tools/tool", 0o755)])
        .expect("compile");
    assert!(!output.contains("set_permissions"), "{output}");
    assert!(!output.contains("metadata"), "{output}");
    assert!(output.contains("noctalia.log(path)"), "{output}");
}

#[test]
fn strict_rejects_a_chmod_on_a_path_that_is_not_a_declared_asset() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let path = format!("/plugins/tools/other");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(&path) {
            let mut permissions = metadata.permissions();
            if permissions.mode() & 0o111 == 0 {
                permissions.set_mode(0o755);
                let _ = fs::set_permissions(&path, permissions);
            }
        }
    }
    Ok(vec![Op::log(path)])
}
"#;
    let error = compile_strict_assets(handler, &[("tools/tool", 0o755)])
        .expect_err("non-asset path");
    assert!(error.contains("not a declared asset"), "{error}");
}

#[test]
fn strict_notify_action_defines_the_named_global() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        return Ok(vec![Op::notify_with_options(
            "T",
            "B",
            json!({ "actions": [{ "id": "open", "label": "Open" }], "onAction": "onChoice" }),
        )]);
    }
    if ctx.event == "action" {
        let name = ctx.payload_str("name").unwrap_or_default();
        return Ok(vec![Op::log(name)]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("function onChoice(id, context)"),
        "{output}"
    );
}

#[test]
fn strict_bytes_and_utf8_text_are_raw_luau_strings() {
    let handler = r#"
use noctalia_rs::{Bytes, Utf8Text};

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let raw = Bytes::new(vec![0u8, 255u8]);
    let text = Utf8Text::from_bytes(Bytes::new(vec![104u8]))?;
    let mut ops = Vec::new();
    ops.push(Op::copy_bytes(raw, "application/octet-stream"));
    ops.push(Op::log(text.as_str()));
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(ops)
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.char(0, 255)"), "{output}");
    assert!(output.contains("string.char(104)"), "{output}");
    assert!(output.contains("__check_utf8("), "{output}");
    assert!(
        output.contains("local function __check_utf8(value)"),
        "{output}"
    );
    assert!(
        !output.contains("__noctalia_rs_bytes"),
        "a marker crossed the strict ABI: {output}"
    );
}

#[test]
fn strict_rejects_an_out_of_range_byte_literal_at_its_span() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw = Bytes::new(vec![256u8]);
    Ok(vec![Op::log(raw.len().to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("range");
    let span = error.strip_prefix("widget.rs:").expect("file:line:column");
    let mut numbers = span.split(':');
    let line = numbers
        .next()
        .expect("line")
        .parse::<usize>()
        .expect("number");
    let column = numbers
        .next()
        .expect("column")
        .parse::<usize>()
        .expect("number");
    assert!(line > 0 && column > 0, "{error}");
    assert!(error.contains("outside 0..=255"), "{error}");
    assert!(!error.contains("string.char(256)"), "{error}");
}

#[test]
fn strict_bytes_reject_json_encoding_and_validate_as_str() {
    let encode = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw = Bytes::new(vec![255u8]);
    Ok(vec![Op::log(serde_json::to_string(&raw)?)])
}
"#;
    let error = compile_strict_assets(encode, &[]).expect_err("no byte JSON");
    assert!(
        error.contains("UTF-8 validation"),
        "missing file:line:column: {error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(!error.contains("__noctalia_rs_bytes"), "{error}");

    let checked = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw = Bytes::new(vec![255u8]);
    Ok(vec![Op::log(raw.as_str().unwrap_or("fallback"))])
}
"#;
    let output = compile_strict_assets(checked, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
    assert!(
        output.contains("if __error ~= nil then return nil end"),
        "{output}"
    );
}

#[test]
fn strict_json_macro_rejects_nested_bytes() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "body": Bytes::new(vec![255u8]) });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("nested bytes");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("cannot be placed in json!"), "{error}");
    assert!(!error.contains("__noctalia_rs_bytes"), "{error}");
}

#[test]
fn strict_json_rejects_bytes_inside_containers() {
    let vectored = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = vec![Bytes::new(vec![255u8])];
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let error =
        compile_strict_assets(vectored, &[]).expect_err("vectored bytes");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("UTF-8 validation"), "{error}");

    let tupled = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "payload": (Bytes::new(vec![255u8]),) });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(tupled, &[]).expect_err("tupled bytes");
    assert!(error.contains("cannot be placed in json!"), "{error}");
}

#[test]
fn strict_rejects_a_byte_vector_without_a_literal() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let raw = Bytes::new(Vec::with_capacity(1));
    Ok(vec![Op::log(raw.len().to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("byte vector");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("byte array literal"), "{error}");
}

#[test]
fn strict_text_try_from_text_returns_two_values() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::try_from("hi")?;
    Ok(vec![Op::log(text.as_str())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains(
            "local __t1, __t2 = (function() return \"hi\", nil end)()"
        ),
        "{output}"
    );
    assert!(
        !output.contains("= (\"hi\", nil)"),
        "a parenthesized list cannot parse: {output}"
    );
}

#[test]
fn strict_text_formatting_rejects_byte_counted_width_and_precision() {
    let aligned = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("h");
    Ok(vec![Op::log(format!("[{:4}]", text))])
}
"#;
    let error = compile_strict_assets(aligned, &[]).expect_err("width");
    assert!(
        error.starts_with(&format!(
            "widget.rs:{}:{}:",
            format_line(aligned),
            format_column(aligned)
        )),
        "the diagnostic should point at the format string: {error}"
    );
    assert!(error.contains("counts bytes"), "{error}");

    let precise = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("é");
    Ok(vec![Op::log(format!("{:.1}", text))])
}
"#;
    let error = compile_strict_assets(precise, &[]).expect_err("precision");
    assert!(
        error.starts_with(&format!(
            "widget.rs:{}:{}:",
            format_line(precise),
            format_column(precise)
        )),
        "the diagnostic should point at the format string: {error}"
    );
    assert!(error.contains("counts bytes"), "{error}");
}

/// The line a handler's `format!` call lands on once the test harness
/// prepends its `use` lines.
fn format_line(handler: &str) -> usize {
    handler
        .lines()
        .position(|line| line.contains("format!("))
        .map_or(1, |index| index + 4)
}

/// The column of the format string literal, counted from one.
fn format_column(handler: &str) -> usize {
    let line = handler
        .lines()
        .find(|line| line.contains("format!("))
        .unwrap_or_default();
    let start = line
        .find("format!(")
        .map_or(0, |index| index + "format!(".len());
    let quote = line[start..].find('"').map_or(0, |index| index + start);
    quote.saturating_add(1)
}

#[test]
fn strict_json_allows_a_byte_length_and_plain_text_formatting() {
    let handler = r#"
use noctalia_rs::{Bytes, Utf8Text};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let size = Bytes::new(vec![255u8]).len();
    let text = Utf8Text::new("h");
    let value = json!({ "size": size, "text": text.as_str() });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("(json.encode(value))"), "{output}");
}

#[test]
fn strict_json_allows_an_inline_utf8_conversion() {
    let handler = r#"
use noctalia_rs::{Bytes, Utf8Text};

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "payload": (Utf8Text::from_bytes(Bytes::new(vec![104u8]))?,) });
    let _ = value;
    Ok(vec![Op::log("ok")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
}

#[test]
fn strict_nested_byte_lists_keep_their_list_type() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = vec![vec![Bytes::new(vec![65u8])]];
    let sizes = rows.iter().map(|row| row[0].len()).collect::<Vec<_>>();
    Ok(vec![Op::log(sizes.len().to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        !output.contains("string.byte("),
        "a nested list was read as bytes: {output}"
    );
    assert!(
        output.contains("count_keys("),
        "row stayed unknown: {output}"
    );
}

#[test]
fn strict_json_allows_an_empty_array() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let payload: [u8; 0] = [];
    let value = json!({ "payload": payload });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("(json.encode(value))"), "{output}");
}

#[test]
fn strict_empty_array_is_not_a_byte_list() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty: [u8; 0] = [];
    let first = empty[0];
    Ok(vec![Op::log(first.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        !output.contains("string.byte("),
        "an empty array was read as bytes: {output}"
    );
}

#[test]
fn strict_rsplit_splits_an_empty_separator_at_characters() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parts: Vec<&str> = "ab".rsplit("").collect();
    Ok(vec![Op::log(parts.len().to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("utf8.codes("), "{output}");
    assert!(
        !output.contains("__out[1] = __s"),
        "an empty separator still returns the whole string: {output}"
    );
}

#[test]
fn strict_byte_index_reads_one_byte() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("h");
    let first = text.as_bytes()[0];
    Ok(vec![Op::log(first.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte("), "{output}");
    assert!(output.contains("byte index out of bounds"), "{output}");
}

#[test]
fn strict_acceptance_methods_report_booleans() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.run_stream_start(json!(["tail", "-f"]), "lines") {
        return Ok(vec![Op::log("started")]);
    }
    let timeout = Some(250i64);
    if ctx.run_async_start(json!(["echo", "hi"]), "done", timeout) {
        return Ok(Vec::new());
    }
    let http = ctx.http_start(json!({ "url": "x" }), "response");
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(vec![Op::log(http.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("local __t"), "{output}");
    assert!(output.contains("= noctalia.runStream("), "{output}");
    assert!(output.contains("= noctalia.runAsync("), "{output}");
    assert!(output.contains("= noctalia.http("), "{output}");
}

#[test]
fn strict_dynamic_ui_values_become_closures() {
    let handler = r#"
use noctalia_rs::Props;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let name = ctx.payload_str("action").unwrap_or_default();
        let id = format!("row-{name}");
        let props = Props::new()
            .json("onHover", ui::call(&name))
            .json("onClick", ui::callback(&id));
        let tree = ui::row(props, Vec::new());
        return Ok(vec![Op::BarRender { tree }]);
    }
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__strict_action(__captured, ...)"),
        "{output}"
    );
    assert!(
        output.contains("__strict_callback(__captured, ...)"),
        "{output}"
    );
    assert!(
        output.contains("function __strict_action(name, ...)"),
        "{output}"
    );
}

#[test]
fn strict_rejects_a_notify_action_that_collides_with_a_handler() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        return Ok(vec![Op::notify_with_options("T", "B", json!({ "onAction": "update" }))]);
    }
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    Ok(Vec::new())
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("collision");
    assert!(
        error.contains("collides with a generated handler"),
        "{error}"
    );
}

#[test]
fn strict_typed_callback_emits_a_stable_closure() {
    let handler = r#"
use noctalia_rs::Callback;

struct RowClicked;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "render" {
        let callback = Callback::<RowClicked>::new();
        return Ok(vec![Op::http_callback(json!({"url": "x"}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("(function(__captured) return function(...) __strict_callback(__captured, ...) end end)(\"RowClicked\")"),
        "{output}"
    );
    assert!(
        output.contains("function __strict_callback(id, ...)"),
        "{output}"
    );
    assert!(!output.contains("__host_callback"), "{output}");
}

#[test]
fn strict_typed_action_emits_a_named_plugin_global() {
    let handler = r#"
use noctalia_rs::{Action, Props};

struct Refresh;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "render" {
        let props = Props::new().action("onClick", &Action::<Refresh>::new());
        let tree = ui::button(props);
        return Ok(vec![Op::BarRender { tree }]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let global =
        format!("onClick = \"{}\"", crate::strict::action_global("Refresh"));
    assert!(output.contains(&global), "{output}");
    assert!(
        output.contains(&format!(
            "function {}(...)",
            crate::strict::action_global("Refresh")
        )),
        "{output}"
    );
    assert!(!output.contains("__call ="), "{output}");
}

#[test]
fn strict_typed_callback_without_a_branch_fails_at_its_span() {
    let handler = r#"
use noctalia_rs::Callback;

struct RowClicked;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "render" {
        let _ = Callback::<RowClicked>::new();
    }
    Ok(Vec::new())
}
"#;
    let error = compile_strict_assets(handler, &[])
        .expect_err("no host_callback branch");
    assert!(
        error.contains("typed callback needs a host_callback branch"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_typed_callback_reassignment_fails_closed() {
    let handler = r#"
use noctalia_rs::Callback;

struct First;
struct Second;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "render" {
        let mut callback = Callback::<First>::new();
        callback = Callback::<Second>::new();
        return Ok(vec![Op::http_callback(json!({}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("reassigned id");
    assert!(
        error.contains("typed callback id must resolve to one id"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_typed_callback_rejects_an_unproven_type_alias() {
    let handler = r#"
use noctalia_rs::Callback;

struct RowClicked;
type Clicked = RowClicked;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "render" {
        let callback = Callback::<Clicked>::new();
        return Ok(vec![Op::http_callback(json!({}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("alias");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("Callback"), "{error}");
}

fn compile_auto(handler: &str) -> Result<String, String> {
    compile(&source(handler), &options("handler", EntryKind::Widget))
        .map(|compiled| compiled.source)
        .map_err(|error| error.render("widget.rs"))
}

#[test]
fn strict_run_handle_uses_api57_and_stops_the_callback() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.run(json!(["echo", "hi"]), Some("done"), Some(250i64));
    if handle.started() {
        handle.stop();
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__strict_run_handle"), "{output}");
    assert!(output.contains("noctalia.runAsync("), "{output}");
    assert!(output.contains("handle.started()"), "{output}");
    assert!(output.contains("handle.stop()"), "{output}");
    assert!(output.contains("250"), "{output}");
    assert!(!output.contains("__host_callback"), "{output}");
    assert!(!output.contains("__noctalia_rs"), "{output}");
    assert!(!output.contains("onHostCallback"), "{output}");
}

#[test]
fn strict_handles_lower_every_async_start_directly() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let run = ctx.run(json!(["echo"]), Some("run"), None);
    let http = ctx.http(json!({ "url": "x" }), "http");
    let stream = ctx.http_stream(json!({ "url": "x" }), "line", "close");
    let watch = ctx.state_watch("watched", "changed");
    run.stop();
    http.stop();
    stream.stop();
    watch.stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    for helper in [
        "__strict_run_handle",
        "__strict_http_handle",
        "__strict_http_stream_handle",
        "__strict_state_watch_handle",
    ] {
        assert!(output.contains(helper), "{helper} missing: {output}");
    }
    for member in [
        "noctalia.runAsync(",
        "noctalia.http(",
        "noctalia.httpStream(",
        "state.watch(",
    ] {
        assert!(output.contains(member), "{member} missing: {output}");
    }
    assert!(!output.contains("__noctalia_rs"), "{output}");
    assert!(!output.contains("__host_callback"), "{output}");
}

#[test]
fn strict_handle_timeout_keeps_the_exact_integer_and_none() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let wide = ctx.run(json!(["echo"]), Some("wide"), Some(9223372036854775807i64));
    let none = ctx.run(json!(["echo"]), Some("none"), None);
    wide.stop();
    none.stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("\"wide\", 9223372036854775807)"),
        "{output}"
    );
    assert!(output.contains("\"none\", nil)"), "{output}");
}

#[test]
fn strict_handle_callback_needs_a_host_branch() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _handle = ctx.http(json!({ "url": "x" }), "response");
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("missing branch");
    assert!(error.contains("host_callback branch"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
    let line = error
        .split("widget.rs:")
        .nth(1)
        .and_then(|rest| rest.split(':').next())
        .and_then(|value| value.parse::<usize>().ok())
        .expect("line");
    let column = error
        .split("widget.rs:")
        .nth(1)
        .and_then(|rest| rest.split(':').nth(1))
        .and_then(|value| value.parse::<usize>().ok())
        .expect("column");
    assert!(line > 0 && column > 0, "{error}");
}

#[test]
fn strict_handle_rejects_an_unknown_method() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.state_watch("watched", "changed");
    handle.restart();
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("unknown method");
    assert!(
        error.contains("method `restart` is not supported"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_handle_preserves_evaluation_order() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let mut ops = Vec::new();
    ops.push(Op::log("before"));
    let handle = ctx.run(json!(["echo"]), Some("done"), None);
    ops.push(Op::log("after"));
    handle.stop();
    Ok(ops)
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let body = output
        .split("local function body_render()")
        .nth(1)
        .expect("body")
        .split("\nend")
        .next()
        .expect("body end");
    let before = body.find("noctalia.log(\"before\")").expect("before");
    let start = body.find("__strict_run_handle(").expect("start");
    let after = body.find("noctalia.log(\"after\")").expect("after");
    assert!(before < start && start < after, "{body}");
}

#[test]
fn auto_mode_rejects_strict_handles() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _handle = ctx.state_watch("watched", "changed");
    Ok(Vec::new())
}
"#;
    let error = compile_auto(handler).expect_err("auto mode");
    assert!(error.contains("needs strict mode"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_handle_methods_work_on_helper_parameters() {
    let handler = r#"
use noctalia_rs::RunHandle;

fn stop_it(handle: RunHandle) {
    handle.stop();
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.run(json!(["echo"]), Some("done"), None);
    stop_it(handle);
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains(".stop()"), "{output}");
    assert!(output.contains("__strict_run_handle("), "{output}");
}

#[test]
fn strict_handle_methods_accept_evaluated_receivers() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    ctx.run(json!(["echo"]), Some("done"), None).stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains(").stop()"), "{output}");
}

#[test]
fn strict_handle_clone_keeps_the_same_handle() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.run(json!(["echo"]), Some("done"), None);
    let saved = handle.clone();
    saved.stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("local saved = handle"), "{output}");
    assert!(output.contains("saved.stop()"), "{output}");
}

#[test]
fn strict_optional_handles_keep_optional_combinators_and_fail_closed() {
    let handler = r#"
use noctalia_rs::RunHandle;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.run(json!(["echo"]), Some("done"), None);
    let maybe: Option<RunHandle> = Some(handle);
    let _ = maybe.map(|h| h.stop());
    Ok(Vec::new())
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("typed closure");
    assert!(error.contains("method `stop` is not supported"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_handle_rejects_an_effectful_typed_callback_expression() {
    let handler = r#"
use noctalia_rs::Callback;

struct Done;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let handle = ctx.run(
        json!(["echo"]),
        Some({
            let _ = 1;
            Callback::<Done>::new()
        }),
        None,
    );
    handle.stop();
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("effectful callback");
    assert!(
        error.contains("typed callback expression with effects"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_json_object_omits_absent_keys() {
    let handler = r#"
use serde_json::{Value, json};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<i64> = None;
    let value = json!({ "present": Some(7), "missing": None, "maybe": maybe });
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("[\"missing\"]"), "{output}");
    assert!(output.contains("~= nil then"), "{output}");
    assert!(output.contains("[\"maybe\"]"), "{output}");
}

#[test]
fn strict_json_arrays_reject_absent_slots() {
    let handler = r#"
use serde_json::json;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<i64> = Some(1);
    let value = json!([maybe]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("absent slot");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(
        error.contains("a missing value cannot be stored"),
        "{error}"
    );
}

#[test]
fn strict_json_object_omits_literal_null_keys() {
    let handler = r#"
use serde_json::json;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "present": 1, "missing": null });
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("json.encode("), "{output}");
    assert!(output.contains("{ present = 1 }"), "{output}");
    assert!(!output.contains("missing"), "{output}");
}

#[test]
fn strict_json_object_omits_computed_null_and_absent_optional_keys() {
    let handler = r#"
use serde_json::{Value, json};
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let empty = Value::Null;
    let maybe: Option<i64> = None;
    let picked = if ctx.now_ms > 0 { Value::Null } else { json!(1) };
    let value = json!({ "present": 1, "computed": empty, "picked": picked, "maybe": maybe, "missing": None });
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("[\"present\"] = 1"), "{output}");
    assert!(output.contains("[\"computed\"]"), "{output}");
    assert!(
        output.lines().any(
            |line| line.contains("[\"picked\"]") && line.contains("~= nil")
        ),
        "{output}"
    );
    assert!(!output.contains("[\"missing\"]"), "{output}");
    assert!(output.contains("[\"maybe\"]"), "{output}");
    assert!(output.contains("~= nil then"), "{output}");
}

#[test]
fn strict_json_arrays_reject_null_slots() {
    for handler in [
        r#"
use serde_json::json;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!([null]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#,
        r#"
use serde_json::{Value, json};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty = Value::Null;
    let value = json!([empty]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#,
    ] {
        let error =
            compile_strict_assets(handler, &[]).expect_err("null array slot");
        assert!(error.contains("widget.rs:"), "{error}");
        assert!(error.contains("json null"), "{error}");
    }
}

#[test]
fn strict_json_object_insert_chain_keeps_the_option_rules() {
    let handler = r#"
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    object.insert("a", Some(1)).insert("b", None::<i64>);
    let text = serde_json::to_string(&object)?;
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("[\"b\"]"), "{output}");
    assert!(output.contains("~= nil then"), "{output}");
}

#[test]
fn strict_json_chained_receiver_is_evaluated_once() {
    let handler = r#"
use noctalia_rs::json::Array;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut array = Array::new();
    let count = array.push(1).len();
    Ok(vec![Op::log(count.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert_eq!(output.matches("table.insert").count(), 2, "{output}");
}

#[test]
fn strict_json_chain_stays_within_the_model_classes() {
    let handler = r#"
struct Counter { value: i64 }
impl Counter {
    fn insert(&mut self, value: i64) -> i64 {
        self.value = value;
        value
    }
    fn to_string(&self) -> String {
        "counter".to_owned()
    }
}
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut tally = Counter { value: 0 };
    let text = tally.insert(7).to_string();
    let mut object = Object::new();
    object.insert("n", Some(7));
    Ok(vec![Op::log(text), Op::log(serde_json::to_string(&object)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("\"counter\""), "{output}");
}

#[test]
fn strict_json_insert_return_keeps_the_receiver_class() {
    let handler = r#"
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    let target = object.insert("a", Some(1));
    target.insert("b", None::<i64>);
    Ok(vec![Op::log(serde_json::to_string(&object)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("[\"b\"]"), "{output}");
    assert!(output.contains("~= nil then"), "{output}");
}

#[test]
fn strict_json_statement_does_not_leak_its_class() {
    let handler = r#"
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    object.insert("a", Some(1));
    let mut map = BTreeMap::new();
    let old = map.insert("b", None::<i64>);
    let _ = old;
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("map keeps its class");
    assert!(error.contains("cannot be stored by insert"), "{error}");
}

#[test]
fn strict_emits_recursive_helpers_as_local_functions() {
    let handler = r#"
fn count(n: i64) -> i64 {
    if n <= 0 { 0 } else { count(n - 1) + 1 }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = count(12);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("recursive helper compiles");
    assert!(
        output.contains("__noctalia_helper_main__count")
            && output.contains(" = function(__arg0)"),
        "{output}"
    );
    assert!(!output.contains("recursive helper"), "{output}");
}

#[test]
fn strict_emits_mutually_recursive_helpers_with_forward_declarations() {
    let handler = r#"
fn even(n: i64) -> bool {
    if n == 0 { true } else { odd(n - 1) }
}
fn odd(n: i64) -> bool {
    if n == 0 { false } else { even(n - 1) }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = even(10);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("mutual recursion compiles");
    assert!(
        output.contains("local __noctalia_helper_main__even"),
        "{output}"
    );
    assert!(
        output.contains("local __noctalia_helper_main__odd"),
        "{output}"
    );
    assert!(
        output.matches(" = function(__arg0)").count() >= 2,
        "{output}"
    );
}

#[test]
fn strict_helpers_ignore_inline_depth_and_call_limits() {
    let mut handler = String::new();
    for index in 0..12 {
        handler.push_str(&format!(
            "fn h{index}(ctx: &Context) -> i64 {{ h{}(ctx) }}\n",
            index + 1
        ));
    }
    handler.push_str("fn h12(_ctx: &Context) -> i64 { 1 }\n");
    handler.push_str(
        "fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let value = h0(ctx);\n",
    );
    // Luau allows 200 locals per function, so stay under that ceiling.
    for _ in 0..120 {
        handler.push_str("    let _ = h12(ctx);\n");
    }
    handler.push_str("    Ok(vec![Op::log(value.to_string())])\n}\n");
    let output = compile_strict_assets(&handler, &[])
        .expect("deep helper chain compiles");
    assert!(!output.contains("depth limit"), "{output}");
    assert!(!output.contains("calls per body"), "{output}");
}

#[test]
fn strict_vec_ops_helper_works_in_expression_position() {
    let handler = r#"
fn build(ctx: &Context) -> Vec<Op> {
    let mut ops = Vec::new();
    ops.push(Op::log(ctx.event.as_str()));
    ops
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let ops = build(ctx);
    Ok(ops)
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("Vec<Op> helper compiles");
    assert!(
        output.contains("local ops = __noctalia_helper_main__build_"),
        "{output}"
    );
    assert!(output.contains("noctalia.log(event)"), "{output}");
}

#[test]
fn strict_result_value_helper_uses_a_two_value_return() {
    let handler = r#"
fn value(ctx: &Context) -> Result<i64> {
    Ok(ctx.now_ms)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let now = value(ctx)?;
    Ok(vec![Op::log(now.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("Result helper compiles");
    assert!(output.contains(", nil"), "{output}");
    assert!(output.contains("return noctalia.nowMs(), nil"), "{output}");
}

#[test]
fn strict_helper_bodies_share_the_outer_state_table() {
    let handler = r#"
fn state_count(ctx: &Context) -> i64 {
    ctx.state_value::<i64>("count").unwrap_or(0)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = state_count(ctx);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("state helper compiles");
    let body_render = output
        .split("local function body_render()")
        .nth(1)
        .expect("render body")
        .split("\nend\n\nlocal function")
        .next()
        .expect("body end");
    assert_eq!(
        body_render.matches("local plugin_state =").count(),
        1,
        "{body_render}"
    );
    assert!(body_render.contains("plugin_state["), "{body_render}");
}

#[test]
fn strict_nested_result_ops_helper_propagates_its_error() {
    let handler = r#"
fn inner(_ctx: &Context) -> Result<Vec<Op>> {
    return Err("boom".to_owned());
}

fn outer(ctx: &Context) -> Result<Vec<Op>> {
    inner(ctx)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let ops = outer(ctx)?;
    let _ = ops;
    Ok(vec![Op::log("done")])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("nested helper compiles");
    assert!(output.contains("__noctalia_helper_main__outer"), "{output}");
    let outer = output
        .split("\n  __noctalia_helper_main__outer_")
        .nth(1)
        .expect("outer definition")
        .split("\n  end")
        .next()
        .expect("outer body");
    assert!(outer.contains("return nil, "), "{outer}");
    assert!(!outer.contains("error(tostring("), "{outer}");
}

#[test]
fn strict_discovers_a_helper_reached_through_another_helper() {
    let handler = r#"
fn b(n: i64) -> i64 {
    if n <= 0 { 0 } else { b(n - 1) + 1 }
}
fn a() -> i64 { b(3) }
fn z() -> i64 { a() }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(z().to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("transitive helper compiles");
    assert!(output.contains("__noctalia_helper_main__b_"), "{output}");
    assert!(output.contains("__noctalia_helper_main__a_"), "{output}");
    assert!(!output.contains("recursive helper"), "{output}");
}

#[test]
fn strict_ignores_a_local_binding_named_like_a_helper() {
    let handler = r#"
fn label() -> i64 { std::process::id() as i64 }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = 7;
    Ok(vec![Op::log(label.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("shadowed helper is not discovered");
    assert!(
        !output.contains("__noctalia_helper_main__label"),
        "{output}"
    );
}

#[test]
fn strict_reserves_synthetic_helper_parameter_names() {
    let handler = r#"
fn diff(__arg1: i64, right: i64) -> i64 { __arg1 - right }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(diff(9, 4).to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("colliding parameter compiles");
    assert!(output.contains("local __arg1_1 = __arg0"), "{output}");
}

#[test]
fn strict_forwards_a_result_pair_from_an_explicit_return() {
    let handler = r#"
fn inner(_ctx: &Context) -> Result<i64> { return Ok(1); }

fn outer(ctx: &Context) -> Result<i64> {
    return inner(ctx);
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = outer(ctx)?;
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("pair forward compiles");
    let outer = output
        .split("\n  __noctalia_helper_main__outer_")
        .nth(1)
        .expect("outer definition")
        .split("\n  end")
        .next()
        .expect("outer body");
    assert!(
        outer.contains("return __noctalia_helper_main__inner_"),
        "{outer}"
    );
    assert!(!outer.contains("), nil"), "{outer}");
}

#[test]
fn strict_accepts_a_question_mark_inside_a_binding_match_in_a_helper() {
    let handler = r#"
fn text(ctx: &Context) -> Result<String> {
    let value = match true {
        true => ctx.read_file("missing")?,
        false => "fallback".to_owned(),
    };
    Ok(value)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = text(ctx)?;
    Ok(vec![Op::log(value)])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("question mark in binding match");
    assert!(output.contains("return nil,"), "{output}");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
}

#[test]
fn strict_rejects_a_null_helper_result_in_a_container() {
    let handler = r#"
fn null_value() -> Value { Value::Null }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec![null_value()];
    Ok(vec![Op::log(serde_json::to_string(&values)?)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("null slot");
    assert!(error.contains("json null"), "{error}");
}

#[test]
fn strict_keeps_a_proven_non_null_helper_result_in_a_container() {
    let handler = r#"
fn object() -> Value { json!({ "ok": true }) }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec![object()];
    Ok(vec![Op::log(serde_json::to_string(&values)?)])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("non-null helper slot");
    assert!(
        output.contains("__noctalia_helper_main__object_"),
        "{output}"
    );
}

#[test]
fn strict_lowers_helper_arguments_in_source_order() {
    let handler = r#"
fn tag(_ctx: &Context) -> i64 { 1 }
fn count(n: i64) -> i64 { n }

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(format!("{}", pair(tag(ctx), count(2))))])
}

fn pair(first: i64, second: i64) -> i64 { first + second }
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("ordered arguments compile");
    let body = output
        .split("local function body_render()")
        .nth(1)
        .expect("render body");
    let tag = body
        .find("local __t1 = __noctalia_helper_main__tag_")
        .expect("tag call");
    let count = body
        .find("local __t3 = __noctalia_helper_main__count_")
        .expect("count call");
    assert!(tag < count, "{body}");
}

/// A place argument is re-evaluated where it appears, so a helper call with a
/// place argument stays in the loop condition and updates each iteration.
#[test]
fn strict_compiles_a_place_argument_in_a_loop_condition() {
    let handler = r#"
fn below(n: i64) -> bool { n < 2 }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    while below(n) {
        n += 1;
    }
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("loop condition place");
    let line = output
        .lines()
        .find(|line| line.trim_start().starts_with("while "))
        .expect("while line");
    assert!(line.contains("__noctalia_helper_main__below_"), "{output}");
    assert!(line.contains("(n)"), "{output}");
}

#[test]
fn strict_rejects_storing_a_result_ops_helper_without_question_mark() {
    let handler = r#"
fn build(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log("built")])
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let pending = build(ctx);
    let _ops = pending?;
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("stored ops pair");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("`?`"), "{error}");
}

#[test]
fn strict_rejects_a_null_helper_as_an_option_callback() {
    let handler = r#"
fn to_null(_value: i64) -> Value { Value::Null }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Some(4).map(to_null).unwrap_or_else(|| json!("fallback"));
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("null callback");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("json null"), "{error}");
}

#[test]
fn strict_rejects_a_return_inside_a_value_helper_match() {
    let handler = r#"
fn choose(flag: bool) -> i64 {
    1 + (match flag {
        true => return 7,
        false => 0,
    })
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(choose(true).to_string())])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("return in value match");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
}

#[test]
fn strict_transpiles_allowed_serde_json_calls() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "n": 1 });
    let encoded = serde_json::to_vec(&value).unwrap_or_default();
    let decoded = serde_json::from_slice::<serde_json::Value>(&encoded).unwrap_or_default();
    let map = serde_json::Map::new();
    let typed = serde_json::to_value("x").unwrap_or_default();
    let back = serde_json::from_value::<String>(typed).unwrap_or_default();
    let _ = (decoded, map);
    Ok(vec![Op::log(format!("{encoded}{back}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("noctalia.json.encode("), "{output}");
    assert!(output.contains("noctalia.json.decode("), "{output}");
    assert!(output.contains("map = {}"), "{output}");
    assert!(!output.contains("__noctalia_helper"), "{output}");
    assert!(!output.contains("local function host_call"), "{output}");
    assert!(!output.contains("__strict_native"), "{output}");
}

#[test]
fn strict_transpiles_byte_and_encoding_calls() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = ByteBuf::new(vec![0u8, 127, 255]);
    let text = noctalia_rs::bytes::encode_hex(&bytes);
    let back = noctalia_rs::bytes::decode_hex(&text);
    Ok(vec![Op::log(format!("{text}{}", back.len()))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("local function __pure_encode_hex"),
        "{output}"
    );
    assert!(
        output.contains("local function __pure_decode_hex"),
        "{output}"
    );
    assert!(output.contains("= __pure_encode_hex(bytes)"), "{output}");
    assert!(output.contains("= __pure_decode_hex(text)"), "{output}");
    assert!(output.contains("string.char"), "{output}");
}

#[test]
fn strict_rejects_an_unlisted_pure_crate_call_with_a_position() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::from_reader("n").unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("unlisted call");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("strict pure-crate allowlist"), "{error}");
}

#[test]
fn strict_to_value_rejects_a_json_null() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = serde_json::to_value(json!(null)).unwrap_or_default();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("null from pure call");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("cannot carry a JSON null"), "{error}");
}

#[test]
fn strict_to_value_rejects_a_nested_json_null() {
    let handler = r#"
struct Row {
    id: serde_json::Value,
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let row = Row { id: json!(null) };
    let value = serde_json::to_value(row).unwrap_or_default();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("nested null");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("JSON-shaped scalar"), "{error}");
}

#[test]
fn strict_from_slice_takes_a_byte_slice() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parsed = serde_json::from_slice::<i64>(&[49u8]).unwrap_or_default();
    Ok(vec![Op::log(parsed.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("noctalia.json.decode(string.char(49))"),
        "{output}"
    );
}

#[test]
fn strict_to_vec_rejects_raw_bytes() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let encoded = serde_json::to_vec(&Bytes::new(vec![255])).unwrap_or_default();
    Ok(vec![Op::log(encoded.len().to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("raw bytes");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("UTF-8 validation"), "{error}");
}

#[test]
fn strict_from_slice_validates_a_json_string_target() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = serde_json::from_slice::<Bytes>(&[34u8, 120, 34]).unwrap_or_default();
    Ok(vec![Op::log(bytes.len().to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("expected a JSON string"), "{output}");
}

#[test]
fn strict_to_value_rejects_an_unwrapped_result() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parsed = serde_json::from_str::<String>("1");
    let value = serde_json::to_value(&parsed).unwrap_or_default();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("result value");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("carries its error branch"), "{error}");
}

#[test]
fn strict_to_vec_rejects_an_unwrapped_result() {
    let nested = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let encoded = serde_json::to_vec(&serde_json::from_slice::<i64>(&[49u8])).unwrap_or_default();
    Ok(vec![Op::log(encoded.len().to_string())])
}
"#;
    let helper = r#"
fn sample() -> std::result::Result<i64, String> {
    Ok(1)
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let encoded = serde_json::to_vec(&sample()).unwrap_or_default();
    Ok(vec![Op::log(encoded.len().to_string())])
}
"#;
    for handler in [nested, helper] {
        let error =
            compile_strict_assets(handler, &[]).expect_err("result value");
        assert!(error.contains("widget.rs:"), "{error}");
        assert!(error.contains("carries its error branch"), "{error}");
    }
}

#[test]
fn strict_to_string_pretty_lowers_to_a_pure_helper() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "b": [1, 2], "a": "x" });
    let text = serde_json::to_string_pretty(&value).unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("local function __pure_json_pretty_render"),
        "{output}"
    );
    assert!(output.contains("__pure_json_pretty("), "{output}");
    assert!(!output.contains("__noctalia_helper"), "{output}");
    assert!(!output.contains("__strict_native"), "{output}");
}

#[test]
fn strict_to_string_pretty_rejects_raw_bytes() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&Bytes::new(vec![255])).unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("raw bytes");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("UTF-8 validation"), "{error}");
}

#[test]
fn strict_to_string_pretty_rejects_an_unwrapped_result() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&serde_json::from_slice::<i64>(&[49u8]))
        .unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("result value");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("carries its error branch"), "{error}");
}

#[test]
fn strict_to_string_pretty_rejects_a_struct_literal() {
    let handler = r#"
struct Row {
    a: i64,
    b: i64,
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&Row { b: 2, a: 1 })?;
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("struct literal");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("struct literal"), "{error}");
    assert!(error.contains("field order"), "{error}");
    let blocked = r#"
struct Row {
    a: i64,
    b: i64,
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&{ Row { b: 2, a: 1 } })?;
    Ok(vec![Op::log(text)])
}
"#;
    let error = compile_strict_assets(blocked, &[])
        .expect_err("blocked struct literal");
    assert!(error.contains("struct literal"), "{error}");
}
#[test]
fn strict_pure_mappings_leave_crate_functions_alone() {
    let modules = [crate::Module {
        path: "serde_json",
        source: "pub fn to_value(value: i64) -> i64 { value + 1 }",
    }];
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = serde_json::to_value(1);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\nmod serde_json;\n\n{handler}\n"
    );
    let compiled = crate::compile(
        &source,
        &super::module_strict_options("handler", EntryKind::Widget, &modules),
    )
    .expect("compile");
    assert!(
        compiled
            .source
            .contains("local value = __noctalia_helper_serde__json"),
        "{}",
        compiled.source
    );
}

#[test]
fn strict_byte_results_reject_in_place_mutation() {
    for method in ["truncate(0)", "sort()", "extend_from_slice(&[1u8])"] {
        let handler = format!(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {{
    let mut bytes = noctalia_rs::bytes::decode_hex("41");
    bytes.{method};
    Ok(vec![Op::log(bytes.len().to_string())])
}}
"#
        );
        let error =
            compile_strict_assets(&handler, &[]).expect_err("byte mutation");
        assert!(error.contains("widget.rs:"), "{error}");
        assert!(error.contains("would mutate a byte string"), "{error}");
    }
}

#[test]
fn strict_unproven_value_receiver_slice_get_fails_closed() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Box::new("aéx").get(2..).unwrap_or("").len();
    Ok(vec![Op::log(text.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("box receiver");
    assert!(error.contains("unsupported expression"), "{error}");
    let boxed_param = r#"
fn head_len(text: Box<str>) -> usize {
    text.get(2..).unwrap_or("").len()
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(head_len(Box::new("aéx".to_owned())).to_string())])
}
"#;
    let error =
        compile_strict_assets(boxed_param, &[]).expect_err("box str param");
    assert!(error.contains("unsupported expression"), "{error}");
    let cow_param = r#"
use std::borrow::Cow;
fn head_len(text: Cow<str>) -> usize {
    text.get(2..).unwrap_or("").len()
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(head_len(Cow::Borrowed("aéx")).to_string())])
}
"#;
    let error =
        compile_strict_assets(cow_param, &[]).expect_err("cow str param");
    assert!(error.contains("unsupported expression"), "{error}");
}

#[test]
fn strict_byte_results_read_first_and_get_as_bytes() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = noctalia_rs::bytes::decode_hex("4142");
    let first = bytes.first().copied().unwrap_or_default();
    let second = bytes[1];
    Ok(vec![Op::log(format!("{first}{second}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte(__v, 1)"), "{output}");

    let getter = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = noctalia_rs::bytes::decode_hex("4142");
    let second = bytes.get(1).copied().unwrap_or_default();
    Ok(vec![Op::log(second.to_string())])
}
"#;
    let error = compile_strict_assets(getter, &[]).expect_err("byte get");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("indexed directly"), "{error}");
}

/// A lock guard is a copy, so `*LOCK.lock().unwrap() = value` must write the
/// static rather than the guard. The guard wrappers resolve to the storage.
#[test]
fn strict_writes_through_a_static_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = Status { ready: true };
    *LOCK.lock().unwrap_or_else(|error| error.into_inner()) = Status { ready: false };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
        "{output}"
    );
    assert!(
        output.contains("__static_main__LOCK = { ready = false }"),
        "{output}"
    );
}

/// A field or index on a guard writes the static's table, not the guard copy.
#[test]
fn strict_writes_a_guarded_field_and_index() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool, items: Vec<bool> }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false, items: Vec::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    LOCK.lock().unwrap().ready = true;
    LOCK.lock().unwrap().items.push(true);
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK.ready = true"),
        "{output}"
    );
}

/// A static declared inside the handler is stored in a block local.
#[test]
fn strict_writes_a_block_local_static_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
    *LOCK.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__local_"), "{output}");
    assert!(output.contains("= { ready = true }"), "{output}");
}

/// A crate method named like a guard does not alias a static, so its result is
/// not a place the emitter can name.
#[test]
fn strict_rejects_a_custom_method_shaped_like_a_guard() {
    let handler = r#"
struct Status { ready: bool }
impl Status {
    fn borrow_mut(&mut self) -> &mut bool { &mut self.ready }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut status = Status { ready: false };
    *status.borrow_mut() = true;
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("custom guard");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

/// A lazy or once static emits `nil` for its slot and its initializer is
/// not proven to have run, so a guard-backed write to it fails closed.
#[test]
fn strict_rejects_writes_through_a_lazy_lock_guard() {
    let cases = [
        // Whole-value write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Field write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    STATE.lock().unwrap().ready = true;
    Ok(vec![Op::log("done")])
}
"#,
        // Index write through a module-level LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
static STATE: LazyLock<Mutex<Vec<i64>>> = LazyLock::new(|| Mutex::new(vec![0]));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    STATE.lock().unwrap()[0] = 5;
    Ok(vec![Op::log("done")])
}
"#,
        // Whole-value write through a module-level OnceLock guard.
        r#"
use std::sync::{Mutex, OnceLock};
struct Status { ready: bool }
static STATE: OnceLock<Mutex<Status>> = OnceLock::new();
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Whole-value write through a block-local LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#,
        // Field write through a block-local LazyLock guard.
        r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
    STATE.lock().unwrap().ready = true;
    Ok(vec![Op::log("done")])
}
"#,
        // Index write through a block-local OnceLock guard.
        r#"
use std::sync::{Mutex, OnceLock};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: OnceLock<Mutex<Vec<i64>>> = OnceLock::new();
    STATE.lock().unwrap()[0] = 5;
    Ok(vec![Op::log("done")])
}
"#,
    ];
    for handler in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err("guard write to a lazy static");
        assert!(error.contains("assignment target"), "{error}");
        assert!(
            error.contains("initializer is not proven to have run"),
            "{error}"
        );
        assert!(error.contains("widget.rs:"), "{error}");
    }
}

/// A message with an effect would have to run before the right side, which the
/// assignment lowering cannot order yet, so the target fails closed. A literal
/// message is accepted.
#[test]
fn strict_expect_message_effects_fail_closed() {
    let effect = r#"
use std::sync::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    *LOCK.lock().expect({ n += 1; "poisoned" }) = 5;
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let error = compile_strict_assets(effect, &[]).expect_err("effect message");
    assert!(error.contains("assignment target"), "{error}");

    let literal = r#"
use std::sync::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().expect("poisoned") = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(literal, &[]).expect("literal message");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");
}

/// A block-local static is guard storage only when its declared type is.
#[test]
fn strict_rejects_block_local_guards_without_proven_storage() {
    let crate_mutex = r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> {
    fn lock(&self) -> &T { &self.value }
}
struct Status { ready: bool }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATUS: Mutex<Status> = Mutex { value: Status { ready: false } };
    *STATUS.lock() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(crate_mutex, &[]).expect_err("crate mutex");
    assert!(error.contains("assignment target"), "{error}");

    let lazy_user = r#"
use std::sync::LazyLock;
struct Status { ready: bool }
impl Status {
    fn borrow_mut(&mut self) -> &mut bool { &mut self.ready }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Status> = LazyLock::new(|| Status { ready: false });
    *STATE.borrow_mut() = true;
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(lazy_user, &[]).expect_err("lazy user");
    assert!(error.contains("assignment target"), "{error}");
}

/// A read guard yields `&T`, so assigning through `RwLock::read`, `borrow`,
/// or `deref` must fail closed instead of writing the backing static. This
/// covers dereference, field, and index targets, including the
/// `unwrap_or_else` poison recovery shape.
#[test]
fn strict_rejects_writes_through_an_rwlock_read_guard() {
    let targets = [
        "*RW.read().unwrap() = Status { ready: true, items: Vec::new() };",
        "RW.read().unwrap().ready = true;",
        "RW.read().unwrap().items[0] = true;",
        "*RW.read().unwrap_or_else(|error| error.into_inner()) = \
         Status { ready: true, items: Vec::new() };",
        "*RW.borrow() = Status { ready: true, items: Vec::new() };",
        "*RW.write().unwrap().deref() = Status { ready: true, items: Vec::new() };",
    ];
    for target in targets {
        let handler = format!(
            "use std::sync::RwLock;\n\
             struct Status {{ ready: bool, items: Vec<bool> }}\n\
             static RW: RwLock<Status> = \
             RwLock::new(Status {{ ready: false, items: Vec::new() }});\n\
             fn handler(_ctx: &Context) -> Result<Vec<Op>> {{\n    {target}\n    \
             Ok(vec![Op::log(\"done\")])\n}}\n"
        );
        let error = compile_strict_assets(&handler, &[])
            .expect_err("write through a read guard");
        assert!(error.contains("widget.rs:"), "{target}: {error}");
        assert!(error.contains("assignment target"), "{target}: {error}");
    }
}

/// Write guards still write the backing static, and a read guard or
/// `borrow()` in a read expression still compiles.
#[test]
fn strict_writes_through_an_rwlock_write_guard_and_reads_through_a_read_guard()
{
    let handler = r#"
use std::sync::RwLock;
struct Status { ready: bool, items: Vec<bool> }
static RW: RwLock<Status> = RwLock::new(Status { ready: false, items: Vec::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *RW.write().unwrap() = Status { ready: true, items: vec![false] };
    RW.write().unwrap().ready = false;
    let ready = RW.read().unwrap().ready;
    let borrowed = RW.borrow().ready;
    Ok(vec![Op::log(format!("{ready} {borrowed}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains(
            "__static_main__RW = { items = { false }, ready = true }"
        ),
        "{output}"
    );
    assert!(
        output.contains("__static_main__RW.ready = false"),
        "{output}"
    );
}

/// `borrow_mut` on proven lock storage is a write chain and still writes
/// the backing static.
#[test]
fn strict_writes_through_a_proven_static_borrow_mut_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.borrow_mut() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
        "{output}"
    );
}

/// A later argument that lowers statements can change an earlier place, so
/// the earlier argument is snapshotted before that happens.
#[test]
fn strict_snapshots_a_place_before_a_later_writeback() {
    let handler = r#"
fn reset(n: &mut i64) -> i64 { *n = 1; 0 }
fn pick(a: i64, b: i64) -> i64 { a * 10 + b }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 0;
    let out = pick(n, reset(&mut n));
    Ok(vec![Op::log(out.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let call = output
        .lines()
        .find(|line| line.contains("= __noctalia_helper_main__pick_"))
        .expect("pick call");
    assert!(!call.contains("(n,"), "{output}");
}

/// Registering a later tuple static emits its initializer statements, so a
/// byte-index check in an earlier argument must be captured before them.
#[test]
fn strict_snapshots_a_byte_index_before_a_later_static_initializer() {
    let handler = r#"
fn seed() -> Value { json!(1) }
static PAIR: (Value, Value) = (seed(), json!(2));
fn pick(first: i64, second: Value) -> i64 { first }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = noctalia_rs::bytes::decode_hex("4142");
    let out = pick(bytes[1], PAIR);
    Ok(vec![Op::log(out.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    let body = output
        .split("local function body_render()")
        .nth(1)
        .expect("render body");
    let byte_check = body.find("byte index out of bounds").expect("byte check");
    let static_init = body
        .find("= 1\nend")
        .expect("static initializer statements");
    assert!(byte_check < static_init, "{body}");
    let call = body
        .lines()
        .find(|line| line.contains("= __noctalia_helper_main__pick_"))
        .expect("pick call");
    assert!(!call.contains("byte index out of bounds"), "{body}");
}

/// An imported static resolves through the declaration's own name.
#[test]
fn strict_writes_a_static_through_an_alias() {
    let modules = [crate::Module {
        path: "state",
        source: "use std::sync::Mutex;\npub static LOCK: Mutex<i64> = Mutex::new(0);",
    }];
    let handler = r#"
use crate::state::LOCK as ALIAS;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *ALIAS.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let source = format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\nmod state;\n\n{handler}\n"
    );
    let compiled = crate::compile(
        &source,
        &super::module_strict_options("handler", EntryKind::Widget, &modules),
    )
    .expect("compile");
    assert!(
        compiled.source.contains("__static_state__LOCK = 5"),
        "{}",
        compiled.source
    );
}

/// A helper result and a block are values, not places. Assigning through them
/// fails closed instead of emitting `helper() = value` or writing a temporary.
#[test]
fn strict_rejects_an_assignment_through_a_call_result() {
    let handler = r#"
fn status() -> Value {
    json!({ "ready": true })
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *status() = json!({ "ready": false });
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("call result target");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

/// An unqualified lock type is proven storage only when the declaring module
/// imports it from `std`, `core`, or `alloc`. A non-std import, no import, and
/// an unproven `LazyLock` or `OnceLock` wrapper all fail closed. A qualified
/// `crate::` or non-std inner lock already failed closed before this test.
#[test]
fn strict_rejects_guard_writes_without_proven_std_storage() {
    let cases: &[(&str, &str)] = &[
        (
            "module some_crate Mutex",
            r#"
use some_crate::Mutex;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module some_crate RwLock",
            r#"
use some_crate::RwLock;
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import Mutex",
            r#"
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import RwLock",
            r#"
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
static LOCK: crate::Mutex<i64> = crate::Mutex { value: 0 };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock some_crate Mutex",
            r#"
use some_crate::Mutex;
use std::sync::LazyLock;
static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock no import Mutex",
            r#"
use std::sync::LazyLock;
static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module LazyLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::LazyLock;
static STATE: LazyLock<crate::Mutex<i64>> = LazyLock::new(|| crate::Mutex { value: 0 });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module OnceLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::OnceLock;
static STATE: OnceLock<crate::Mutex<i64>> = OnceLock::new();
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module some_crate LazyLock std Mutex",
            r#"
use some_crate::LazyLock;
static STATE: LazyLock<std::sync::Mutex<i64>> = LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module crate LazyLock std Mutex",
            r#"
struct LazyLock<T> { value: T }
use std::sync::Mutex;
static STATE: crate::LazyLock<Mutex<i64>> = crate::LazyLock { value: Mutex::new(0) };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module no import LazyLock std Mutex",
            r#"
static STATE: LazyLock<std::sync::Mutex<i64>> = LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "module qualified some_crate LazyLock std Mutex",
            r#"
static STATE: some_crate::LazyLock<std::sync::Mutex<i64>> = some_crate::LazyLock::new(|| std::sync::Mutex::new(0));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block some_crate Mutex",
            r#"
use some_crate::Mutex;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<i64> = Mutex::new(0);
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block no import Mutex",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static LOCK: Mutex<i64> = Mutex::new(0);
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block LazyLock some_crate Mutex",
            r#"
use some_crate::Mutex;
use std::sync::LazyLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<Mutex<i64>> = LazyLock::new(|| Mutex::new(0));
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block LazyLock crate Mutex",
            r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> { fn lock(&self) -> &T { &self.value } }
use std::sync::LazyLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: LazyLock<crate::Mutex<i64>> = LazyLock::new(|| crate::Mutex { value: 0 });
    *STATE.lock() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
        (
            "block some_crate OnceLock std Mutex",
            r#"
use some_crate::OnceLock;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    static STATE: OnceLock<std::sync::Mutex<i64>> = OnceLock::new();
    *STATE.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#,
        ),
    ];
    for (label, handler) in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err(&format!("{label} must fail closed"));
        assert!(error.contains("assignment target"), "{label}: {error}");
        assert!(error.contains("widget.rs:"), "{label}: {error}");
    }
}

/// Proven std storage keeps working through a qualified path, a std glob,
/// and a grouped std import. Writes through a lazy wrapper fail closed
/// regardless of provenance, covered by the lazy static rejection test.
#[test]
fn strict_writes_through_proven_std_guard_storage_forms() {
    let qualified = r#"
static LOCK: std::sync::Mutex<i64> = std::sync::Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output =
        compile_strict_assets(qualified, &[]).expect("qualified std Mutex");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");

    let glob = r#"
use std::sync::*;
static LOCK: Mutex<i64> = Mutex::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.lock().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(glob, &[]).expect("std glob Mutex");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");

    let grouped_rwlock = r#"
use std::sync::{Mutex, RwLock};
static LOCK: RwLock<i64> = RwLock::new(0);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *LOCK.write().unwrap() = 5;
    Ok(vec![Op::log("done")])
}
"#;
    let output =
        compile_strict_assets(grouped_rwlock, &[]).expect("grouped std RwLock");
    assert!(output.contains("__static_main__LOCK = 5"), "{output}");
}

#[test]
fn strict_range_index_materialises_literal_and_method_list_receivers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let middle = vec!["a", "b", "c", "d"][1..3].join(",");
    let head = ["a", "b", "c"][..=1].join(",");
    let collected = "x,y,z".split(",").collect::<Vec<&str>>()[2..].join(",");
    let text = "abcd"[..=1].to_owned();
    let inside = (1..=3).contains(&3);
    Ok(vec![Op::log(format!("{middle}|{head}|{collected}|{text}|{inside}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("range indexes");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(
        output.contains("string.sub(\"abcd\", 1, (1) + 1)"),
        "{output}"
    );

    let named = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let values = vec!["a", "b"];
    let part = values[..1].join(",");
    Ok(vec![Op::log(part)])
}
"#;
    let error =
        compile_strict_assets(named, &[]).expect_err("named local slice");
    assert!(error.contains("range indexes"), "{error}");
}

#[test]
fn strict_match_escape_in_a_binding_runs_in_the_current_function() {
    let handler = r#"
fn pick(value: Option<i64>) -> Result<i64, String> {
    let n = match value {
        Some(v) => v,
        None => return Err("missing".to_owned()),
    };
    Ok(n * 2)
}

fn deref(value: Option<Option<i64>>) -> Option<i64> {
    let n = match value {
        Some(inner) => inner?,
        None => return None,
    };
    Some(n)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mode = ctx.payload_str("mode").unwrap_or_default();
    let mut out = "unset".to_owned();
    if mode == "ok" {
        out = pick(Some(3))?.to_string();
    } else {
        match pick(None) {
            Ok(v) => out = v.to_string(),
            Err(e) => out = e,
        }
    }
    let inner: Option<i64> = match deref(Some(Some(7))) {
        Some(v) => Some(v),
        None => Some(0),
    };
    let inner_text = inner.map_or("none".to_owned(), |v| v.to_string());
    Ok(vec![Op::log(format!("{out}:{inner_text}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("match escapes");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("return nil,"), "{output}");
    assert!(output.contains("if __t"), "{output}");

    let assigned = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mode = ctx.payload_str("mode").unwrap_or_default();
    let mut text = "unset".to_owned();
    text = match mode.as_str() {
        "ok" => "yes".to_owned(),
        _ => return Ok(vec![Op::log("fallback")]),
    };
    Ok(vec![Op::log(text)])
}
"#;
    let output =
        compile_strict_assets(assigned, &[]).expect("match assignment");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("text = __t"), "{output}");
    assert!(output.contains("noctalia.log(\"fallback\")"), "{output}");

    let nested = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let flag = true;
    let text = if flag {
        match flag {
            true => "yes".to_owned(),
            false => return Ok(vec![Op::log("no")]),
        }
    } else {
        "no".to_owned()
    };
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile_strict_assets(nested, &[]).expect_err("nested match escape");
    assert!(error.contains("inside a match used as a value"), "{error}");

    let block_pair = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => {
            Ok("x".to_owned())
        }
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(block_pair, &[]).expect_err("block Ok arm");
    assert!(error.contains("inside a match used as a value"), "{error}");

    let result_tail = r#"
fn fallible() -> Result<String> {
    Ok("x".to_owned())
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => fallible(),
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(result_tail, &[]).expect_err("Result call arm");
    assert!(error.contains("a Result value cannot be bound"), "{error}");

    let void_tail = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match true {
        true => std::fs::write("/tmp/x.txt", "hi"),
        false => return Ok(vec![Op::log("no")]),
    };
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(void_tail, &[]).expect_err("Void result arm");
    assert!(error.contains("a Result value cannot be bound"), "{error}");
}

#[test]
fn strict_path_values_resolve_std_tables_and_local_helpers() {
    let handler = r#"
mod helpers {
    pub fn shout(value: &str) -> String {
        format!("{value}!")
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let bytes = vec![49u8, 50, 51];
    let digits = bytes.iter().all(u8::is_ascii_digit);
    let words = vec!["a", "b"].iter().map(helpers::shout).collect::<Vec<String>>();
    let label = Ordering::Less.to_string();
    Ok(vec![Op::log(format!(
        "{}:{}:{}",
        digits,
        words.join(","),
        label
    ))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("path values");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("48"), "{output}");

    let array_mut = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut value = json!({ "a": 1 });
    let arr = Some(&mut value).and_then(Value::as_array_mut);
    Ok(vec![Op::log(arr.is_some().to_string())])
}
"#;
    let output =
        compile_strict_assets(array_mut, &[]).expect("as_array_mut fn value");
    assert!(output.contains("is_array(__value)"), "{output}");

    let generic = r#"
mod helpers {
    pub fn ident<T>(value: T) -> T {
        value
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = helpers::ident;
    Ok(vec![Op::log("x")])
}
"#;
    let error =
        compile_strict_assets(generic, &[]).expect_err("generic fn pointer");
    assert!(error.contains("unsupported path expression"), "{error}");

    let _context = r#"
mod helpers {
    pub fn with_ctx(ctx: &Context, value: &str) -> String {
        value.to_owned()
    }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let called = helpers::with_ctx(ctx, "x");
    let value = helpers::with_ctx;
    Ok(vec![Op::log(called)])
}
"#;
    let error =
        compile_strict_assets(_context, &[]).expect_err("context fn pointer");
    assert!(error.contains("unsupported path expression"), "{error}");
}

#[test]
fn strict_self_assoc_paths_lower_in_the_source_frontend() {
    let handler = r#"
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Markdown,
    Typst,
    Plain,
}

impl Kind {
    fn of(markdown: bool) -> Self {
        if markdown {
            Self::Markdown
        } else {
            Self::Plain
        }
    }
}

struct Widget;

impl Widget {
    const LIMIT: i64 = 3;
    fn label() -> &'static str {
        "w"
    }
    fn limit() -> i64 {
        Self::LIMIT
    }
    fn via() -> &'static str {
        let f = Self::label;
        f()
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = match Kind::of(true) {
        Kind::Markdown => "m",
        _ => "p",
    };
    Ok(vec![Op::log(format!(
        "{}:{}:{}",
        label,
        Widget::limit(),
        Widget::via()
    ))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("Self assoc paths");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("Markdown"), "{output}");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_self_assoc_path_outside_an_impl_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let _value = Self::Markdown;
    Ok(vec![Op::log("x")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("Self outside impl");
    assert!(error.contains("unsupported path expression"), "{error}");
}

#[test]
fn strict_self_assoc_result_fn_value_lowers() {
    let handler = r#"
struct Widget;

impl Widget {
    fn make() -> Result<i64, String> {
        Ok(3)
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
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("Result assoc fn value");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("noctalia.log"), "{output}");
}

#[test]
fn strict_qualified_tuple_variant_constructors_lower() {
    let handler = r#"
use std::path::PathBuf;

enum Target {
    None,
    Path(PathBuf),
    NotAbsolute(String),
}

fn resolve(raw: &str) -> Target {
    if raw.is_empty() {
        Target::None
    } else if raw.starts_with('/') {
        Target::Path(PathBuf::from(raw))
    } else {
        Target::NotAbsolute(raw.to_owned())
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let label = match resolve("/tmp/note.md") {
        Target::Path(path) => format!("path:{path}"),
        Target::NotAbsolute(value) => format!("relative:{value}"),
        Target::None => "none".to_owned(),
    };
    Ok(vec![Op::log(label)])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("tuple variant constructors");
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
    assert!(output.contains("{ \"Path\","), "{output}");
    assert!(output.contains("\"Path\""), "{output}");
}

#[test]
fn strict_unknown_enum_variant_constructor_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Nope::Path("x".to_owned());
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error = compile_strict_assets(handler, &[])
        .expect_err("unknown enum constructor");
    assert!(error.contains("Path"), "{error}");
}

#[test]
fn strict_tuple_variant_constructor_arity_mismatch_stays_rejected() {
    let handler = r#"
enum Target {
    Path(String, String),
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Target::Path("x".to_owned());
    Ok(vec![Op::log(format!("{value}"))])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("arity mismatch");
    assert!(error.contains("Path"), "{error}");
}

#[test]
fn strict_bare_from_utf8_import_lowers_both_arms() {
    let handler = r#"
use std::str::from_utf8;

fn check(bytes: &[u8]) -> String {
    match from_utf8(bytes) {
        Ok(text) => text.to_owned(),
        Err(_) => "bad".to_owned(),
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(check(&[104u8, 105u8]))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
    assert!(
        output.contains("local function __check_utf8(value)"),
        "{output}"
    );
    let parsed = crate::luau_ast::parse_script(&output, "generated.luau");
    assert!(!parsed.opaque, "generated script did not parse:\n{output}");
}

#[test]
fn strict_qualified_from_utf8_ok_opt_chain_lowers() {
    let handler = r#"
fn title(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    Some(text.to_owned())
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(title(&[104u8, 105u8]).unwrap_or_default())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__check_utf8("), "{output}");
}

#[test]
fn strict_from_utf8_error_detail_access_stays_rejected() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let size = match std::str::from_utf8(&[104u8, 105u8]) {
        Ok(_) => 0,
        Err(error) => error.valid_up_to(),
    };
    Ok(vec![Op::log(size.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("utf8 detail");
    assert!(error.contains("valid_up_to"), "{error}");
}

#[test]
fn strict_string_from_utf8_lowers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = String::from_utf8(vec![104u8]).unwrap_or_default();
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("string from_utf8 lowers through the utf8 check");
    assert!(output.contains("__check_utf8("), "{output}");
}

#[test]
fn strict_forwarded_mut_string_stays_rejected() {
    let handler = r#"
fn inner(word: &mut String) {
    word.push_str("x");
}

fn outer(word: &mut String) {
    inner(word);
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut word = String::new();
    outer(&mut word);
    Ok(vec![Op::log(word)])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("forwarded mut string");
    assert!(error.contains("cannot preserve `&mut` aliasing"), "{error}");
}
#[test]
fn strict_guarded_option_stores_into_pure_tables() {
    let cases = [
        (
            "list literal",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "json array",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = String::new();
    if maybe.is_some() {
        out = serde_json::to_string(&json!([maybe]))?;
    }
    Ok(vec![Op::log(out)])
}
"#,
        ),
        (
            "push",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        out.push(json!(maybe));
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "insert",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = serde_json::Map::new();
    if maybe.is_some() {
        map.insert("k".to_owned(), json!(maybe));
    }
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "index assignment",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = json!({});
    if maybe.is_some() {
        map["k"] = json!(maybe);
    }
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "early is_none exit",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    if maybe.is_none() {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "if let scrutinee",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if let Some(_x) = &maybe {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "let else scrutinee",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let Some(_x) = &maybe else {
        return Ok(Vec::new());
    };
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "field place",
            r#"
struct S { pub name: Option<String> }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let state = S { name: Some("a".to_owned()) };
    let mut out = Vec::new();
    if state.name.is_some() {
        out = vec![json!(state.name.clone())];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let output =
            compile_strict_assets(handler, &[]).unwrap_or_else(|error| {
                panic!("{shape} guarded store compiles: {error}")
            });
        crate::luau_ast::parse_script(&output, "generated.luau");
    }
}

#[test]
fn strict_lock_guard_field_types_reach_pure_table_stores() {
    let cases = [
        (
            "guard local list literal",
            r#"
use std::sync::Mutex;
struct S { name: String, ready: bool }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new(), ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.name.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "guard local push",
            r#"
use std::sync::Mutex;
struct S { name: String }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let mut out = Vec::new();
    out.push(guard.name.clone());
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "rwlock read guard insert",
            r#"
use std::sync::RwLock;
struct S { count: i64 }
static LOCK: RwLock<S> = RwLock::new(S { count: 0 });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.read().unwrap();
    let mut map = serde_json::Map::new();
    map.insert("count".to_owned(), json!(guard.count));
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "typed param from guard deref",
            r#"
use std::sync::Mutex;
struct S { glyph: String }
static LOCK: Mutex<S> = Mutex::new(S { glyph: String::new() });
fn render(state: &S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("barWidget", &["setGlyph"], vec![json!(state.glyph.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    render(&LOCK.lock().unwrap(), &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "field local from typed param",
            r#"
struct Inner { active: bool }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let inner = &state.inner;
    ops.push(Op::host_call("shortcut", &["setActive"], vec![json!(inner.active)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { active: true } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "nested field on typed param",
            r#"
struct Inner { name: String }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let mut argv = Vec::new();
    argv.push(state.inner.name.clone());
    ops.push(Op::host_call("noctalia", &["run"], vec![json!(argv)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { name: String::new() } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "inline lock chain index assignment",
            r#"
use std::sync::Mutex;
struct S { label: String }
static LOCK: Mutex<S> = Mutex::new(S { label: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = json!({});
    map["label"] = json!(LOCK.lock().unwrap().label.clone());
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "caller class restored after inline",
            r#"
struct S { name: String }
struct Outer { label: String }
fn render(a: &mut S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(a.name.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let a = Outer { label: "x".to_owned() };
    let mut b = S { name: String::new() };
    render(&mut b, &mut ops);
    ops.push(Op::host_call("x", &["z"], vec![json!(a.label.clone())]));
    Ok(ops)
}
"#,
        ),
    ];
    let mut failures = Vec::new();
    for (shape, handler) in cases {
        match compile_strict_assets(handler, &[]) {
            Ok(output) => {
                crate::luau_ast::parse_script(&output, "generated.luau");
            }
            Err(error) => failures.push(format!("{shape}: {error}")),
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn strict_unproven_lock_guard_field_types_stay_rejected() {
    let cases = [
        (
            "option field through guard",
            r#"
use std::sync::Mutex;
struct S { name: Option<String> }
static LOCK: Mutex<S> = Mutex::new(S { name: None });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.name.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unknown field through guard",
            r#"
use std::sync::Mutex;
struct S { name: String }
static LOCK: Mutex<S> = Mutex::new(S { name: String::new() });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let guard = LOCK.lock().unwrap();
    let out = vec![json!(guard.nope.clone())];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unknown field on typed param",
            r#"
struct S { name: String }
fn render(state: &S, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(state.nope.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = S { name: String::new() };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "missing field binding does not seed the receiver class",
            r#"
struct Inner { active: bool }
struct Outer { inner: Inner }
fn render(state: &Outer, ops: &mut Vec<Op>) {
    let bad = state.inner.nope.clone();
    ops.push(Op::host_call("x", &["y"], vec![json!(bad.active)]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let state = Outer { inner: Inner { active: true } };
    render(&state, &mut ops);
    Ok(ops)
}
"#,
        ),
        (
            "stale local helper classes do not seed a later method call",
            r#"
struct S { name: String }
struct S2 { code: String }
struct Outer { label: String }
impl Outer {
    fn bad(&self, x: &Outer) -> String {
        let out = vec![json!(x.code.clone())];
        serde_json::to_string(&out).unwrap_or_default()
    }
}
fn render(state: &S, other: &S2, ops: &mut Vec<Op>) {
    ops.push(Op::host_call("x", &["y"], vec![json!(state.name.clone())]));
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let s = S { name: String::new() };
    let s2 = S2 { code: String::new() };
    render(&s, &s2, &mut ops);
    let outer = Outer { label: String::new() };
    let _made = outer.bad(&outer);
    Ok(ops)
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let error = compile_strict_assets(handler, &[]).expect_err(shape);
        assert!(error.contains("widget.rs:"), "{shape}: {error}");
        assert!(error.contains("cannot be stored"), "{shape}: {error}");
    }
}

#[test]
fn strict_unguarded_and_invalidated_option_stores_stay_rejected() {
    let cases = [
        (
            "unguarded list literal",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unguarded json array",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let value = json!([maybe]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#,
        ),
        (
            "unguarded push",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    out.push(json!(maybe));
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "unguarded insert",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = serde_json::Map::new();
    map.insert("k".to_owned(), json!(maybe));
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "unguarded index assignment",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    let mut map = json!({});
    map["k"] = json!(maybe);
    Ok(vec![Op::log(serde_json::to_string(&map)?)])
}
"#,
        ),
        (
            "reassigned after guard",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        maybe = None;
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated by a call after guard",
            r#"
struct S { pub name: Option<String> }
impl S {
    fn reset(&mut self) {
        self.name = None;
    }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut state = S { name: Some("a".to_owned()) };
    let mut out = Vec::new();
    if state.name.is_some() {
        state.reset();
        out = vec![json!(state.name.clone())];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "proof does not leak past the branch",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        let _ = 1;
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        for _i in 0..2 {
            out = vec![json!(maybe)];
            maybe = None;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated by a condition sibling",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() && clear(&mut maybe) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "mutated later in a while body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            maybe = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "diverging else with a mutating then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        maybe = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "guarded matches in the else branch",
            r#"
fn check() -> bool {
    false
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<String> = None;
    let mut out = Vec::new();
    if matches!(maybe, None if check()) {
        let _ = 1;
    } else {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation in a diverging else then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    if maybe.is_some() {
        let alias = &mut maybe;
        *alias = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a while body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a for body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        for _i in 0..2 {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias mutation later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut out = Vec::new();
    if maybe.is_some() {
        loop {
            out = vec![json!(maybe)];
            let alias = &mut maybe;
            *alias = None;
            break;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument in a condition sibling",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    if maybe.is_some() && clear(alias) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument later in a loop body",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let _ = clear(alias);
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "plain alias argument in a diverging else then block",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let alias = &mut maybe;
    if maybe.is_some() {
        let _ = clear(alias);
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "shadowed alias later in a loop body",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            if i == 0 {
                let alias = &mut dummy;
                *alias = None;
            }
            *alias = None;
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "shadowed alias in a diverging else then block",
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if maybe.is_some() {
        if dummy.is_some() {
            let alias = &mut dummy;
            *alias = None;
        }
        *alias = None;
    } else {
        return Ok(Vec::new());
    }
    let out = vec![json!(maybe)];
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias shadowed in an earlier branch, plain alias in a condition",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if dummy.is_some() {
        let alias = &mut dummy;
        let _ = alias;
    }
    let mut out = Vec::new();
    if maybe.is_some() && clear(alias) {
        out = vec![json!(maybe)];
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
        (
            "alias shadowed in an earlier branch, plain alias in a loop body",
            r#"
fn clear(maybe: &mut Option<String>) -> bool {
    *maybe = None;
    true
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut maybe: Option<String> = Some("a".to_owned());
    let mut dummy: Option<String> = Some("d".to_owned());
    let alias = &mut maybe;
    if dummy.is_some() {
        let alias = &mut dummy;
        let _ = alias;
    }
    let mut out = Vec::new();
    let mut i = 0;
    if maybe.is_some() {
        while i < 2 {
            out = vec![json!(maybe)];
            let _ = clear(alias);
            i += 1;
        }
    }
    Ok(vec![Op::log(serde_json::to_string(&out)?)])
}
"#,
        ),
    ];
    for (shape, handler) in cases {
        let error = compile_strict_assets(handler, &[])
            .expect_err(&format!("{shape} stays rejected"));
        assert!(error.contains("cannot be stored"), "{shape}: {error}");
        assert!(error.contains("widget.rs:"), "{shape}: {error}");
    }
}
