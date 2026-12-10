use crate::EntryKind;
use crate::compile;

use super::{compile_strict_assets, options, source};

/// The metatable a `json!`/`Vec::new` empty array carries, so the runtime can
/// tell it from an empty object.
const EMPTY_ARRAY: &str = "setmetatable({}, { __noctalia_array = true })";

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
fn strict_rejects_a_chmod_the_build_mode_cannot_satisfy() {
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
    let error = compile_strict_assets(handler, &[("tools/tool", 0o644)])
        .expect_err("non-executable asset");
    assert!(error.contains("does not include the requested"), "{error}");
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
fn strict_host_path_rejects_a_dynamic_name() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let path = format!("now_{}", "ms");
    let value = ctx.host(&path);
    Ok(vec![Op::log(format!("{value:?}"))])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("dynamic host path");
    assert!(error.contains("literal path"), "{error}");
}

#[test]
fn strict_bytes_use_the_byte_safe_form() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let bytes = ByteBuf::new("raw".to_owned().into_bytes());
    let mut ops = Vec::new();
    ops.push(Op::copy_bytes(ByteBuf::new(vec![1u8, 2u8]), "application/octet-stream"));
    ops.push(Op::write_file_bytes("/tmp/x", bytes));
    ops.push(Op::http_bytes(json!({ "url": "x" }), ByteBuf::new(vec![3u8]), Some("done")));
    let payload = ctx.payload_bytes("raw").unwrap_or_default();
    let _ = ctx.write_file_bytes("/tmp/y", &payload);
    let _ = ctx.read_file_bytes_result("/tmp/y");
    let _ = ctx.payload_bytes("raw");
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(ops)
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("noctalia.copyToClipboard("), "{output}");
    assert!(output.contains("string.char(1, 2)"), "{output}");
    assert!(output.contains("string.char(3)"), "{output}");
    assert!(
        output.contains("noctalia.writeFile(\"/tmp/x\","),
        "{output}"
    );
    assert!(output.contains("__r.body ="), "{output}");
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
fn strict_utf8_text_accepts_byte_array_literals() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::try_from(&[104u8]).unwrap();
    Ok(vec![Op::log(text.as_str())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.char(104)"), "{output}");
    assert!(output.contains("__check_utf8("), "{output}");
    assert!(
        !output.contains("__check_utf8({ 104 })"),
        "a byte array became a table: {output}"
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
fn strict_json_rejects_bytes_in_a_bound_tuple() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let payload = (Bytes::new(vec![255u8]),);
    let value = json!({ "payload": payload });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("bound tuple");
    assert!(error.contains("cannot be placed in json!"), "{error}");
}

#[test]
fn strict_json_rejects_bytes_in_a_bound_array() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let payload = [Bytes::new(vec![255u8])];
    let value = json!({ "payload": payload });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("bound array");
    assert!(error.contains("cannot be placed in json!"), "{error}");
}

#[test]
fn strict_json_rejects_a_byte_carrying_method_result() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "payload": vec![Bytes::new(vec![255u8])].clone() });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("cloned bytes");
    assert!(error.contains("cannot be placed in json!"), "{error}");
}

#[test]
fn strict_write_format_error_points_at_the_format_string() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let path = ctx.plugin_dir().join("log.txt");
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    let text = Utf8Text::new("x");
    let _ = writeln!(
        file,
        "{:.1}",
        text
    );
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("write precision");
    assert!(
        error.starts_with(&format!(
            "widget.rs:{}:{}:",
            spec_line(handler, "{:.1}"),
            spec_column(handler, "{:.1}")
        )),
        "the diagnostic should point at the format string, not the writer: {error}"
    );
}

/// Line of a literal inside a handler, offset by the harness preamble.
fn spec_line(handler: &str, needle: &str) -> usize {
    handler
        .lines()
        .position(|line| line.contains(needle))
        .map_or(1, |index| index + 4)
}

/// Column of a literal inside a handler, counted from one.
fn spec_column(handler: &str, needle: &str) -> usize {
    handler
        .lines()
        .find(|line| line.contains(needle))
        .and_then(|line| line.find('"'))
        .map_or(1, |index| index + 1)
}

#[test]
fn strict_list_index_keeps_the_byte_element_type() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![Bytes::new(vec![65u8])][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte("), "{output}");
}

#[test]
fn strict_text_chars_iterate_characters() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("é");
    Ok(vec![Op::log(text.chars().count().to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("utf8.codes("), "{output}");
}

#[test]
fn strict_json_rejects_bytes_in_a_bound_nested_list() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = vec![vec![Bytes::new(vec![255u8])]];
    let encoded = serde_json::to_string(&rows)?;
    Ok(vec![Op::log(encoded)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("nested bytes");
    assert!(error.contains("UTF-8 validation"), "{error}");
}

#[test]
fn strict_json_rejects_bytes_in_a_mixed_tuple() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let payload = (Bytes::new(vec![255u8]), 1);
    let value = json!({ "payload": payload });
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("mixed tuple");
    assert!(error.contains("cannot be placed in json!"), "{error}");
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
fn strict_nested_byte_index_reads_the_byte() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![vec![Bytes::new(vec![65u8])]][0][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte("), "{output}");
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
fn strict_deep_byte_index_reads_the_byte() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![vec![vec![Bytes::new(vec![65u8])]]][0][0][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte("), "{output}");
}

#[test]
fn strict_empty_sibling_list_keeps_the_element_depth() {
    for handler in [
        r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![vec![Bytes::new(vec![65u8])], vec![]][0][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#,
        r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![vec![], vec![Bytes::new(vec![65u8])]][1][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#,
    ] {
        let output = compile_strict_assets(handler, &[]).expect("compile");
        assert!(output.contains("string.byte("), "{output}");
    }
}

#[test]
fn strict_empty_only_subtree_does_not_clear_the_depth() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = vec![
        vec![vec![]],
        vec![vec![Bytes::new(vec![65u8])]],
    ][1][0][0][0];
    Ok(vec![Op::log(byte.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.byte("), "{output}");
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
fn strict_list_index_of_bytes_reads_one_byte() {
    let handler = r#"
use noctalia_rs::Bytes;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = vec![Bytes::new(vec![65u8])];
    let first = rows[0][0];
    Ok(vec![Op::log(first.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("string.byte("),
        "a byte list was not read as bytes: {output}"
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
fn strict_utf8_text_supports_exact_string_searches() {
    let handler = r#"
use noctalia_rs::Utf8Text;

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = Utf8Text::new("hi");
    let at = text.find("h").unwrap_or_default();
    let last = text.rfind("i").unwrap_or_default();
    let _ = text.split_once("i");
    let _ = text.rsplit("i");
    Ok(vec![Op::log(format!("{at}{last}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("string.find("), "{output}");
    assert!(output.contains("string.sub("), "{output}");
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
fn strict_query_variants_resolve_direct_members() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (dir, error) = _ctx.query_pair("noctalia", &["pluginDataDir"], Vec::new());
    let (value, failure) = _ctx.query_response("noctalia", &["getSetting"], vec![json!("shell.lang")]);
    let dark = _ctx.query_bool("noctalia", &["outputs"], Vec::new());
    let _ = (dir, error, value, failure);
    Ok(vec![Op::log(dark.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains(&format!(
            "noctalia.pluginDataDir(__unpack({EMPTY_ARRAY}))"
        )),
        "{output}"
    );
    assert!(output.contains("noctalia.getSetting(__unpack("), "{output}");
    assert!(
        output.contains(&format!(
            "(noctalia.outputs(__unpack({EMPTY_ARRAY})) == true)"
        )),
        "{output}"
    );
    assert!(output.contains("return { ok = true, value ="), "{output}");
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
fn strict_calls_a_local_helper_for_acceptance_result() {
    let handler = r#"
fn start(ctx: &Context) -> bool {
    ctx.run_stream_start(json!(["tail", "-f"]), "stream")
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "update" {
        let streaming = start(ctx);
        return Ok(vec![Op::log(streaming.to_string())]);
    }
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("local streaming = __noctalia_helper_"),
        "{output}"
    );
    assert!(
        output.contains("__noctalia_helper_")
            && output.contains(" = function(__arg0)"),
        "{output}"
    );
    assert!(output.contains("= noctalia.runStream("), "{output}");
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
fn strict_chmod_needs_a_whole_asset_path() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let path = "/plugins/tools/tool.bak";
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = fs::metadata(path) {
            let mut permissions = metadata.permissions();
            if permissions.mode() & 0o111 == 0 {
                permissions.set_mode(0o755);
                let _ = fs::set_permissions(path, permissions);
            }
        }
    }
    Ok(vec![Op::log(path)])
}
"#;
    let error = compile_strict_assets(handler, &[("tools/tool", 0o755)])
        .expect_err("prefix is not the asset");
    assert!(error.contains("not a declared asset"), "{error}");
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
fn strict_named_handles_keep_their_kinds() {
    let handler = r#"
use noctalia_rs::{Action, Callback, Props};

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "action" {
        return Ok(vec![Op::log("action")]);
    }
    if ctx.event == "render" {
        let callback = Callback::named("row");
        let props = Props::new().action("onClick", &Action::named("reloadNow"));
        let tree = ui::button(props);
        return Ok(vec![
            Op::http_callback(json!({}), &callback),
            Op::BarRender { tree },
        ]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("(function(__captured) return function(...) __strict_callback(__captured, ...) end end)(\"row\")"),
        "{output}"
    );
    let global = crate::strict::action_global("reloadNow");
    assert!(output.contains(&format!("\"{global}\"")), "{output}");
    assert!(
        output.contains(&format!("function {global}(...)")),
        "{output}"
    );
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
fn strict_typed_callback_with_two_possible_ids_fails_closed() {
    let handler = r#"
use noctalia_rs::Callback;

struct First;
struct Second;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "render" {
        let callback = if ctx.payload_str("flag").unwrap_or_default() == "on" {
            Callback::<First>::new()
        } else {
            Callback::<Second>::new()
        };
        return Ok(vec![Op::http_callback(json!({}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("two different ids");
    assert!(
        error.contains("typed callback id must resolve to one id"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_typed_callback_reassignment_in_a_loop_fails_closed() {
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
        for index in 0..2 {
            let _ = index;
            callback = Callback::<Second>::new();
        }
        return Ok(vec![Op::http_callback(json!({}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("loop reassignment");
    assert!(
        error.contains("typed callback id must resolve to one id"),
        "{error}"
    );
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_typed_callback_uses_the_library_spelling_for_references() {
    let handler = r#"
use noctalia_rs::Callback;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    if ctx.event == "render" {
        let callback = Callback::<&str>::new();
        return Ok(vec![Op::http_callback(json!({}), &callback)]);
    }
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("end end)(\"&str\")"), "{output}");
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
fn strict_handle_methods_use_the_bound_luau_name() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let end = ctx.run(json!(["echo"]), Some("done"), None);
    end.stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("local __kw_end = "), "{output}");
    assert!(output.contains("__kw_end.stop()"), "{output}");
    assert!(!output.contains("\n  end.stop()"), "{output}");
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
fn strict_handle_accepts_a_typed_callback() {
    let handler = r#"
use noctalia_rs::Callback;

struct Done;

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let callback = Callback::<Done>::new();
    let handle = ctx.run(json!(["echo"]), Some(callback), None);
    handle.stop();
    Ok(Vec::new())
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__strict_run_handle("), "{output}");
    assert!(output.contains("\"Done\""), "{output}");
    assert!(!output.contains("__host_callback"), "{output}");
}

#[test]
fn strict_handle_started_result_is_typed_as_a_boolean() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if ctx.event == "host_callback" {
        return Ok(vec![Op::log("callback")]);
    }
    let started = ctx.run(json!(["echo"]), Some("done"), None).started();
    return Ok(vec![Op::log(format!("{started:?}"))]);
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("noctalia.log("), "{output}");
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
fn strict_json_containers_reject_computed_null() {
    for handler in [
        r#"
use serde_json::{Value, json};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty = Value::Null;
    let value = json!({ "a": empty });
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
            compile_strict_assets(handler, &[]).expect_err("computed null");
        assert!(error.contains("widget.rs:"), "{error}");
        assert!(error.contains("json null"), "{error}");
    }
}

#[test]
fn strict_json_model_lowers_object_and_array() {
    let handler = r#"
use noctalia_rs::json::{Array, Object};
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    object.insert("present", Some(7));
    object.insert("missing", None::<i64>);
    let mut array = Array::new();
    array.push(1);
    let text = serde_json::to_string(&object)?;
    let list = serde_json::to_string(&array)?;
    Ok(vec![Op::log(format!("{text} {list}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("table.insert"), "{output}");
    assert!(!output.contains("[\"missing\"]"), "{output}");
    assert!(output.contains("setmetatable"), "{output}");
}

#[test]
fn strict_json_model_rejects_absent_array_push() {
    let handler = r#"
use noctalia_rs::json::Array;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<i64> = Some(1);
    let mut array = Array::new();
    array.push(maybe);
    Ok(vec![Op::log(serde_json::to_string(&array)?)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("absent push");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(
        error.contains("a missing value cannot be stored"),
        "{error}"
    );
}

#[test]
fn strict_json_arrays_reject_optional_if_expressions() {
    let handler = r#"
use serde_json::json;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let maybe: Option<i64> = Some(1);
    let value = json!([if ctx.now_ms > 0 { 2 } else { maybe }]);
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let error = compile_strict_assets(handler, &[])
        .expect_err("optional branch in array");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(
        error.contains("a missing value cannot be stored"),
        "{error}"
    );
}

#[test]
fn strict_json_handles_qualified_option_variants() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = json!({ "present": Option::Some(1), "missing": Option::None });
    Ok(vec![Op::log(serde_json::to_string(&value)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("[\"missing\"]"), "{output}");
    assert!(output.contains("~= nil then"), "{output}");
}

#[test]
fn strict_json_format_keeps_value_identity() {
    let handler = r#"
use serde_json::json;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = format!("{}", json!("x"));
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("json.encode("), "{output}");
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
fn strict_json_insert_chain_handles_three_calls() {
    let handler = r#"
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    object
        .insert("a", Some(1))
        .insert("b", Some(2))
        .insert("c", None::<i64>);
    Ok(vec![Op::log(serde_json::to_string(&object)?)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(!output.contains("[\"c\"]"), "{output}");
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
fn strict_json_constructor_chain_uses_the_model_rules() {
    let handler = r#"
use noctalia_rs::json::Array;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let empty = Array::new().push(1).is_empty();
    Ok(vec![Op::log(empty.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert_eq!(output.matches("table.insert").count(), 2, "{output}");
    assert!(!output.contains("push"), "{output}");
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
fn strict_json_model_keeps_user_methods_with_the_same_name() {
    let handler = r#"
struct Object { total: i64 }
impl Object {
    fn insert(&mut self, key: i64, value: i64) -> i64 {
        self.total = key + value;
        key + value
    }
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object { total: 0 };
    let sum = object.insert(2, 3);
    Ok(vec![Op::log(sum.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains(".total ="), "{output}");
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
fn strict_json_object_iterates_as_a_map() {
    let handler = r#"
use noctalia_rs::json::Object;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut object = Object::new();
    object.insert("a", Some(1));
    let mut seen = 0;
    object.iter().for_each(|_| seen += 1);
    Ok(vec![Op::log(seen.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("pairs("), "{output}");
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
fn strict_result_vec_ops_helper_works_in_expression_position() {
    let handler = r#"
fn build(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(ctx.event.as_str())])
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let ops = build(ctx)?;
    Ok(ops)
}
"#;
    let output = compile_strict_assets(handler, &[])
        .expect("Result<Vec<Op>> helper compiles");
    assert!(output.contains("local __t"), "{output}");
    assert!(
        output.contains("__noctalia_helper_main__build_"),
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
fn strict_helper_reference_is_a_lua_function() {
    let handler = r#"
fn label() -> String { "label".to_owned() }

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = label();
    Ok(vec![Op::log(value)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("helper compiles");
    assert!(
        output.contains("local value = __noctalia_helper_main__label_"),
        "{output}"
    );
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
fn strict_recursive_helper_used_as_a_callback_value_is_local() {
    let handler = r#"
fn count(n: i64) -> i64 {
    if n <= 0 { 0 } else { count(n - 1) + 1 }
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = Some(4).map(count).unwrap_or_default();
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("callback helper compiles");
    assert!(
        output.contains("__noctalia_helper_main__count_"),
        "{output}"
    );
    assert!(!output.contains("recursive helper"), "{output}");
}

#[test]
fn strict_discovers_a_helper_used_only_inside_a_macro() {
    let handler = r#"
fn count(n: i64) -> i64 {
    if n <= 0 { 0 } else { count(n - 1) + 1 }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(count(4).to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("macro helper compiles");
    assert!(
        output.contains("__noctalia_helper_main__count_"),
        "{output}"
    );
    assert!(!output.contains("recursive helper"), "{output}");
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
fn strict_returns_a_value_from_an_explicit_ok() {
    let handler = r#"
fn value(ctx: &Context) -> Result<i64> {
    return Ok(ctx.now_ms);
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let now = value(ctx)?;
    Ok(vec![Op::log(now.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("explicit Ok compiles");
    assert!(output.contains("return noctalia.nowMs(), nil"), "{output}");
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
fn strict_rejects_a_question_mark_inside_a_value_match_in_a_helper() {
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
    let error = compile_strict_assets(handler, &[])
        .expect_err("question mark in value match");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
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

#[test]
fn strict_discovers_a_helper_called_only_in_a_match_guard() {
    let handler = r#"
fn count(n: i64) -> i64 {
    if n <= 0 { 0 } else { count(n - 1) + 1 }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = match 4 {
        n if count(n) == 4 => "yes",
        _ => "no",
    };
    Ok(vec![Op::log(value)])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("guard helper compiles");
    assert!(
        output.contains("__noctalia_helper_main__count_"),
        "{output}"
    );
    assert!(!output.contains("recursive helper"), "{output}");
}

#[test]
fn strict_discovers_a_recursive_helper_reached_through_an_inline_wrapper() {
    let handler = r#"
fn count(n: i64) -> i64 {
    if n <= 0 { 0 } else { count(n - 1) + 1 }
}

fn wrapper(n: &mut i64) { *n = count(*n); }

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut n = 3;
    wrapper(&mut n);
    Ok(vec![Op::log(n.to_string())])
}
"#;
    let output =
        compile_strict_assets(handler, &[]).expect("wrapper helper compiles");
    assert!(
        output.contains("__noctalia_helper_main__count_"),
        "{output}"
    );
    assert!(!output.contains("recursive helper"), "{output}");
}

#[test]
fn strict_rejects_a_helper_call_in_a_loop_condition() {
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
    let error =
        compile_strict_assets(handler, &[]).expect_err("loop condition helper");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("loop condition"), "{error}");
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
fn strict_rejects_a_question_mark_in_a_value_match_scrutinee() {
    let handler = r#"
fn read(_ctx: &Context) -> Result<i64> { return Ok(1); }

fn value(ctx: &Context) -> Result<i64> {
    let n = match read(ctx)? {
        _ => 7,
    };
    Ok(n)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = value(ctx)?;
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("scrutinee escape");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
}

#[test]
fn strict_rejects_a_question_mark_in_a_value_match_receiver() {
    let handler = r#"
fn value(ctx: &Context) -> Result<String> {
    let text = match true {
        true => ctx.read_file("missing")?.trim().to_owned(),
        false => String::new(),
    };
    Ok(text)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = value(ctx)?;
    Ok(vec![Op::log(value)])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("receiver escape");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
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
fn strict_rejects_a_question_mark_in_a_value_match_macro_argument() {
    let handler = r#"
fn read(_ctx: &Context) -> Result<String> { return Ok(String::new()); }

fn value(ctx: &Context) -> Result<String> {
    let text = match true {
        true => format!("{}", read(ctx)?),
        false => String::new(),
    };
    Ok(text)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = value(ctx)?;
    Ok(vec![Op::log(value)])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("macro escape");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
}

#[test]
fn strict_rejects_a_question_mark_in_a_value_match_for_range() {
    let handler = r#"
fn bound(_ctx: &Context) -> Result<i64> { return Ok(2); }

fn value(ctx: &Context) -> Result<i64> {
    let value = match true {
        true => {
            let mut total = 0;
            for index in 0..bound(ctx)? {
                total += index;
            }
            total
        }
        false => 0,
    };
    Ok(value)
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = value(ctx)?;
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("range escape");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("used as a value"), "{error}");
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
fn strict_pure_crates_keep_the_json_null_guard() {
    let handler = r#"
#[derive(Serialize, Deserialize)]
struct Row {
    id: i64,
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let row = Row { id: 1 };
    let value = json!({ "id": null });
    let _ = (row, value);
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("null in object");
    assert!(error.contains("json null"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}

#[test]
fn strict_byte_calls_keep_byte_types() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let encoded = serde_json::to_vec(&json!([1])).unwrap_or_default();
    let first = encoded[0];
    let back = noctalia_rs::bytes::decode_hex("41");
    let second = back[0];
    Ok(vec![Op::log(format!("{first}{second}"))])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("string.byte(__bytes, __index + 1)"),
        "{output}"
    );
    assert!(output.contains(")(encoded, 0)"), "{output}");
    assert!(output.contains(")(back, 0)"), "{output}");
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
fn strict_encode_hex_takes_a_byte_slice() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = noctalia_rs::bytes::encode_hex(&[0u8, 255]);
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__pure_encode_hex(string.char(0, 255))"),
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
fn strict_pure_calls_keep_a_loop_condition_live() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut text = "00".to_owned();
    while noctalia_rs::bytes::decode_hex(&text).len() > 0 {
        text = String::new();
    }
    Ok(vec![Op::log(text)])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("__pure_decode_hex(text)"), "{output}");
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
            .contains("local value = __noctalia_helper_serde_json"),
        "{}",
        compiled.source
    );
}

#[test]
fn strict_byte_results_reject_push() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut encoded = serde_json::to_vec(&json!([1])).unwrap_or_default();
    encoded.push(1);
    Ok(vec![Op::log(encoded.len().to_string())])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("byte push");
    assert!(error.contains("widget.rs:"), "{error}");
    assert!(error.contains("would mutate a byte string"), "{error}");
}

#[test]
fn strict_pure_mappings_leave_associated_functions_alone() {
    let handler = r#"
struct serde_json;

impl serde_json {
    pub fn to_value(value: i64) -> i64 {
        value + 1
    }
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = serde_json::to_value(1);
    Ok(vec![Op::log(value.to_string())])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(output.contains("= (value + 1)"), "{output}");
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

/// A qualified static path is a declared static, not a local.
#[test]
fn strict_writes_a_qualified_static_guard() {
    let handler = r#"
use std::sync::Mutex;
struct Status { ready: bool }
static LOCK: Mutex<Status> = Mutex::new(Status { ready: false });
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *crate::LOCK.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__LOCK = { ready = true }"),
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

/// A lazy static that stores a lock is guard storage too.
#[test]
fn strict_writes_through_a_lazy_lock_guard() {
    let handler = r#"
use std::sync::{LazyLock, Mutex};
struct Status { ready: bool }
static STATE: LazyLock<Mutex<Status>> = LazyLock::new(|| Mutex::new(Status { ready: false }));
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATE.lock().unwrap() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let output = compile_strict_assets(handler, &[]).expect("compile");
    assert!(
        output.contains("__static_main__STATE = { ready = true }"),
        "{output}"
    );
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

/// A crate type named `Mutex` is not std lock storage.
#[test]
fn strict_rejects_a_crate_defined_mutex_guard() {
    let handler = r#"
struct Mutex<T> { value: T }
impl<T> Mutex<T> {
    fn lock(&self) -> &T { &self.value }
}
struct Status { ready: bool }
static STATUS: Mutex<Status> = Mutex { value: Status { ready: false } };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATUS.lock() = Status { ready: true };
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("crate mutex");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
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

/// Only a lock-backed static is guard storage. A user struct with a method
/// named `borrow_mut` is not.
#[test]
fn strict_rejects_a_guard_method_on_a_user_static() {
    let handler = r#"
struct Status { ready: bool }
impl Status {
    fn borrow_mut(&mut self) -> &mut bool { &mut self.ready }
}
static STATUS: Status = Status { ready: false };
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *STATUS.borrow_mut() = true;
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile_strict_assets(handler, &[]).expect_err("user static guard");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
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

#[test]
fn strict_rejects_a_block_wrapped_call_result_target() {
    let handler = r#"
fn status() -> Value {
    json!({ "ready": true })
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    *{ status() } = json!({ "ready": false });
    Ok(vec![Op::log("done")])
}
"#;
    let error = compile_strict_assets(handler, &[]).expect_err("block target");
    assert!(error.contains("assignment target"), "{error}");
    assert!(error.contains("widget.rs:"), "{error}");
}
