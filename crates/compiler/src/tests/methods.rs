use super::*;

#[test]
fn formats_time_at_with_optional_arguments() {
    let handler = r#"
fn widget(ctx: &Context) -> Result<Vec<Op>> {
    let short = ctx.format_time_at("%H", Some(0));
    let long = ctx.format_time_at("%H", Some(0), Some("UTC"));
    Ok(vec![Op::log(format!("{} {}", short, long))])
}
"#;
    let compiled = compile_ok(handler, "widget", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &[
            "noctalia.formatTime(\"%H\", (0), nil)",
            "noctalia.formatTime(\"%H\", (0), (\"UTC\"))",
        ],
    );
}

#[test]
fn bails_on_host_start_methods_that_report_acceptance() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if !ctx.run_async_start(json!([]), None, None) {
        return Ok(Vec::new());
    }
    Ok(Vec::new())
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("must be discarded"));
    assert!(error.line > 0 && error.column > 0);
}

#[test]
fn compiles_remaining_numeric_and_string_methods() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let number = 1.5_f64;
    let bounded = number.clamp(0.0, 1.0);
    let largest = number.max(2.0);
    let smallest = number.min(2.0);
    let positive = number.rem_euclid(2.0);
    let suffix = "prefix:value".strip_prefix("prefix:").unwrap_or_default();
    let upper = "abc".to_ascii_uppercase();
    let lower = "ABC".to_ascii_lowercase();
    let starts = "abc".starts_with("a");
    let ends = "abc".ends_with("c");
    Ok(vec![Op::log(format!("{}{}{}{}{}{}{}{}{}", bounded, largest, smallest, positive, suffix, upper, lower, starts, ends))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(&compiled.source, &["math.clamp(", "math.max("]);
    assert_all(&compiled.source, &["math.min(", "string.sub("]);
    assert_all(&compiled.source, &["string.upper(", "string.lower("]);
}

#[test]
fn compiles_trp_with_the_count_argument() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let localized = ctx.trp("files", 3, &[("name", json!("x"))]);
    let empty = ctx.trp("files", 1, &[]);
    Ok(vec![Op::log(format!("{}{}", localized, empty))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled
            .source
            .contains("noctalia.trp(\"files\", 3, { name = \"x\" })"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("noctalia.trp(\"files\", 1, {"),
        "{}",
        compiled.source
    );

    let short = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let localized = ctx.trp("files", &[]);
    Ok(vec![Op::log(localized)])
}
"#;
    let error =
        compile(&source(short), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("missing argument 2"),
        "{}",
        error.message
    );
    assert!(error.line > 0 && error.column > 0);
}

#[test]
fn compiles_env_var_as_an_optional_string() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let home = std::env::var("HOME").unwrap_or_default();
    let present = std::env::var("MISSING").is_some();
    let fallback = std::env::var("MISSING").unwrap_or("fallback".to_owned());
    Ok(vec![Op::log(format!("{}{}{}", home, present, fallback))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("noctalia.getenv(\"HOME\")"),
        "{}",
        compiled.source
    );
    assert!(compiled.source.contains("or \"\""), "{}", compiled.source);
    assert!(
        compiled
            .source
            .contains("(noctalia.getenv(\"MISSING\") ~= nil)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("or \"fallback\""),
        "{}",
        compiled.source
    );
}

#[test]
fn joins_lists_and_bails_on_other_receivers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let parts = vec!["a".to_owned(), "b".to_owned()];
    let joined = parts.join(",");
    let path = "/tmp".join("file");
    Ok(vec![Op::log(format!("{}{}", joined, path))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("table.concat(parts, \",\")"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("local __base, __part"),
        "{}",
        compiled.source
    );

    let map = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut table = std::collections::HashMap::new();
    let bad = table.join(",");
    Ok(vec![Op::log(bad)])
}
"#;
    let compiled =
        compile(&source(map), &options("handler", EntryKind::Service))
            .expect("compiles with a runtime join");
    assert!(
        compiled.source.contains("join(table, \",\")"),
        "{}",
        compiled.source
    );
    assert!(
        compiled
            .source
            .contains("local function join(value, separator)")
    );
}

#[test]
fn removes_list_items_and_map_entries() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut values = vec![1, 2, 3];
    let removed = values.remove(0);
    let mut counts = std::collections::HashMap::new();
    counts.insert("a", 1);
    let taken = counts.remove("a");
    Ok(vec![Op::log(format!("{}{}{}", removed, taken.is_some(), values.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("table.remove(values, (0) + 1)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("counts[\"a\"] = nil"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("(taken ~= nil)"),
        "{}",
        compiled.source
    );

    let set = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut names = std::collections::BTreeSet::new();
    names.remove("a");
    Ok(Vec::new())
}
"#;
    let compiled =
        compile(&source(set), &options("handler", EntryKind::Service))
            .expect("compiles as a map removal");
    assert!(compiled.source.contains("names[\"a\"] = nil"));
}

#[test]
fn skips_nil_filter_map_results() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let kept = [1, 2, 3].into_iter().filter_map(|value| if value > 1 { Some(value) } else { None }).collect::<Vec<i64>>();
    Ok(vec![Op::log(format!("{}", kept.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("if __t7 ~= nil then"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("if __t7 ~= nil then")
            && compiled.source.contains("[#__t1 + 1] = __t7"),
        "{}",
        compiled.source
    );
}

#[test]
fn splits_whitespace_runs_like_rust() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let words = "a\tb".split_whitespace().collect::<Vec<&str>>();
    Ok(vec![Op::log(format!("{}", words.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled
            .source
            .contains("for __word in string.gmatch(\"a\\tb\", \"%S+\")"),
        "{}",
        compiled.source
    );
    assert!(!compiled.source.contains("~= \"\" then"));
}

#[test]
fn collects_only_the_items_left_by_split_next() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut parts = "a.b.c".split('.');
    let first = parts.next().unwrap_or_default();
    let rest = parts.collect::<Vec<&str>>();
    Ok(vec![Op::log(format!("{}{}", first, rest.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("__t1[__t5]")
            && compiled.source.contains("__t1.__next = __t5 + 1"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains(".__next or 1, #"),
        "{}",
        compiled.source
    );
}

#[test]
fn strips_carriage_returns_and_trailing_newlines() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let lines = "a\r\nb\n".lines().collect::<Vec<&str>>();
    Ok(vec![Op::log(format!("{}", lines.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled
            .source
            .contains("string.gsub(\"a\\r\\nb\\n\", \"\\r\\n\", \"\\n\")"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("table.remove(__lines)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("string.split(__text, \"\\n\")"),
        "{}",
        compiled.source
    );
}

#[test]
fn host_start_methods_compile_only_when_their_result_is_dropped() {
    let dropped = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    ctx.run_async_start(json!(["true"]), Some("cb"), Some(250.0));
    ctx.run_stream_start(json!(["tail"]), "stream");
    ctx.http_start(json!({}), "req");
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(dropped, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains(
            "noctalia.runAsync({ \"true\" }, { __host_callback = \"cb\" }, 250.0)"
        ),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains(
            "noctalia.runStream({ \"tail\" }, { __host_callback = \"stream\" })"
        ),
        "{}",
        compiled.source
    );
    assert!(
        compiled
            .source
            .contains("noctalia.http({  }, { __host_callback = \"req\" })"),
        "{}",
        compiled.source
    );

    let used = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    if !ctx.http_start(json!({}), "req") {
        return Ok(Vec::new());
    }
    Ok(Vec::new())
}
"#;
    let error = compile(&source(used), &options("handler", EntryKind::Service))
        .expect_err("bails");
    assert!(error.message.contains("must be discarded"));
}

#[test]
fn host_start_in_a_condition_inside_an_inlined_helper_stays_rejected_in_auto() {
    let handler = r#"
fn configure(ctx: &Context, ops: &mut Vec<Op>) {
    if !ctx.run_stream_start(json!(["tail"]), "stream") {
        ops.push(Op::log("failed"));
    }
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| {
        configure(ctx, &mut ops);
    });
    Ok(ops)
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("condition use inside a helper bails in auto");
    assert!(
        error.message.contains("must be discarded"),
        "{}",
        error.message
    );
}

#[test]
fn compiles_character_sets_and_slices() {
    let handler = r#"
fn is_space(ch: char) -> bool {
    matches!(ch, ' ' | '\t' | '\n')
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let trimmed = text.trim_matches(is_space);
    let closed = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let listed = text.trim_matches(&[' ', '\t'][..]);
    let head = &text[..2];
    let tail = &text[1..];
    let middle = &text[1..3];
    Ok(vec![Op::log(format!("{trimmed} {closed} {listed} {head} {tail} {middle}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(source.contains("string.sub(text, 1, 2)"), "{source}");
    assert!(
        source.contains("string.sub(text, (1) + 1, #text)"),
        "{source}"
    );
    assert!(source.contains("string.sub(text, (1) + 1, 3)"), "{source}");
}

#[test]
fn bails_on_character_sets_it_cannot_read() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let needle = 'a';
    let unknown = text.trim_matches(|c: char| c == needle);
    Ok(vec![Op::log(unknown)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("string or char literal"),
        "{}",
        error.message
    );
}

#[test]
fn bails_on_trim_predicates_it_cannot_prove() {
    let handler = r#"
fn tricky(c: char) -> bool {
    let hit = c == 'a';
    hit
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let unknown = text.trim_matches(tricky);
    Ok(vec![Op::log(unknown)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("string or char literal"),
        "{}",
        error.message
    );
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let unknown = text.trim_matches(|c: char| c.is_whitespace() || c.is_digit(16));
    Ok(vec![Op::log(unknown)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("string or char literal"),
        "{}",
        error.message
    );
    let handler = r#"
const LETTER: char = 'a';
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let unknown = text.trim_matches(|LETTER: char| LETTER == LETTER);
    Ok(vec![Op::log(unknown)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("string or char literal"),
        "{}",
        error.message
    );
}

#[test]
fn bails_on_open_ended_list_slices() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let list = ctx.config.get("list").and_then(Value::as_array).cloned().unwrap_or_default();
    let tail = &list[1..];
    Ok(vec![Op::log(format!("{tail:?}"))])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(
        error.message.contains("string receiver"),
        "{}",
        error.message
    );
}

#[test]
fn compiles_option_or_with_an_explicit_nil_check() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let flag = ctx.config.get("flag").and_then(Value::as_bool);
    let chosen = flag.or(Some(false));
    Ok(vec![Op::log(format!("{chosen}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(!source.contains("(flag or "), "{source}");
    assert!(source.contains("~= nil then return"), "{source}");
    assert!(source.contains("return false end)()"), "{source}");
}

#[test]
fn compiles_char_boundary_and_char_indices() {
    let boundary = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    let inside = text.is_char_boundary(1);
    Ok(vec![Op::log(format!("{inside}"))])
}
"#;
    let compiled = compile_ok(&source(boundary), "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("string.byte(__s, __n + 1)"),
        "{}",
        compiled.source
    );
    let indices = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.payload_str("text").unwrap_or_default();
    for (at, ch) in text.char_indices() {
        let _ = (at, ch);
    }
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(indices, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("utf8.codes(text)"),
        "{}",
        compiled.source
    );
}

#[test]
fn compiles_then_some_with_an_eager_value() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let ready = true;
    let picked = ready.then_some("yes".to_owned());
    Ok(vec![Op::log(format!("{picked}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    let value = source.find("local __t1 = \"yes\"").expect("value temp");
    let condition = source.find("if ready then return __t1").expect("guard");
    assert!(value < condition, "{source}");
}

#[test]
fn bails_on_comparators_and_type_erased_maps() {
    let handler = "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let cell = once_cell(); cell.get_or_init(|| 1); Ok(vec![]) }";
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bail");
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn compiles_empty_vector_constructors() {
    let handler = r#"
use std::collections::VecDeque;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let list = Vec::<i64>::new();
    let queue = VecDeque::<i64>::new();
    Ok(vec![Op::log(format!("{}{}", list.len(), queue.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(
        generated.contains(
            "local list = setmetatable({}, { __noctalia_array = true })"
        ),
        "{generated}"
    );
    assert!(
        generated.contains(
            "local queue = setmetatable({}, { __noctalia_array = true })"
        ),
        "{generated}"
    );
}

#[test]
fn flattens_a_list_of_lists_into_one_list() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let nested: Vec<Vec<i64>> = vec![vec![1, 2], vec![3]];
    let mut total = 0;
    for value in nested.into_iter().flatten() {
        total += value;
    }
    Ok(vec![Op::log(format!("{total}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(
        generated.contains("for __j = 1, #__inner do"),
        "{generated}"
    );
    assert!(generated.contains("__out.__next = 1"), "{generated}");
}

#[test]
fn checks_hex_digits_on_byte_receivers() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let byte = 65_u8;
    let hex = byte.is_ascii_hexdigit();
    Ok(vec![Op::log(format!("{hex}"))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(generated.contains("local __byte = byte"), "{generated}");
    assert!(generated.contains("__byte >= 48"), "{generated}");
    assert!(!generated.contains("string.find(byte"), "{generated}");
}

#[test]
fn emits_typed_json_accessors() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = ctx.setting("payload");
    let text = value.as_str();
    let count = value.as_i64();
    let ratio = value.as_f64();
    let flag = value.as_bool();
    let items = value.as_array();
    let object = value.as_object();
    let number = value.as_number();
    let integer = value.is_i64() || value.is_u64();
    let kind = value.is_null() || value.is_object() || value.is_array();
    let _ = (text, count, ratio, flag, items, object, number);
    Ok(vec![Op::log(format!("{}|{}", integer, kind))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(
        generated.contains("type(value) == \"string\" and value or nil"),
        "{generated}"
    );
    assert!(generated.contains("value % 1 == 0"), "{generated}");
    assert!(
        generated.contains("value >= -9223372036854775808")
            && generated.contains("value <= 9223372036854775807"),
        "{generated}"
    );
    assert!(
        generated.contains("type(__value) == \"boolean\" then return __value"),
        "{generated}"
    );
    assert!(generated.contains("is_array(value)"), "{generated}");
    assert!(generated.contains("not is_array(value)"), "{generated}");
}

#[test]
fn emits_entry_insert_and_take() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    let hit = map.entry("hits".to_owned()).or_insert(json!(0));
    let made = map.entry("made".to_owned()).or_insert_with(|| json!({ "a": 1 }));
    map.entry("mod".to_owned()).and_modify(|value| json!(value)).or_insert(json!(3));
    let mut pending = Some(json!(4));
    let taken = pending.take();
    let _ = (hit, made, taken);
    Ok(vec![Op::log("done")])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let generated = &compiled.source;
    assert!(generated.contains("local __t1 = map"), "{generated}");
    assert!(generated.contains("if __t3 == nil then"), "{generated}");
    assert!(generated.contains("__t1[__t2] = __t3"), "{generated}");
    assert!(generated.contains("pending = nil"), "{generated}");
    assert!(generated.contains("if __t9 ~= nil then"), "{generated}");
}

#[test]
fn rejects_entry_default_without_a_value_type() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    let hit = map.entry("hits".to_owned()).or_default();
    let _ = hit;
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("or_default"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0);
}

#[test]
fn rejects_a_json_null_stored_in_a_container() {
    for handler in [
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let null = Value::Null;
    let mut map = Map::new();
    map.insert("a".to_owned(), null);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let null = json!(null);
    let mut items = Vec::new();
    items.push(null);
    let _ = ctx;
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let picked = if ctx.now_ms > 0 { json!(1) } else { Value::Null };
    let mut map = Map::new();
    map.insert("a".to_owned(), picked);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    map.insert("a".to_owned(), Value::Null);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut items = Vec::new();
    items.push(Value::Null);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut props = Map::new();
    props["width"] = Value::Null;
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn answers_integer_accessors_per_json_type() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let float = json!(3.0);
    let integer = json!(3);
    let shaped = ctx.setting("payload");
    let a = float.as_i64();
    let b = float.is_i64();
    let c = integer.as_i64();
    let d = shaped.as_u64();
    let _ = (a, b, c, d);
    Ok(vec![Op::log("done")])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(source.contains("local a = nil"), "{source}");
    assert!(source.contains("local b = (false)"), "{source}");
    assert!(source.contains("local c = integer"), "{source}");
    assert!(source.contains("% 1 == 0"), "{source}");
}

#[test]
fn map_values_iterate_in_key_order() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    map.insert("b".to_owned(), json!(2));
    map.insert("a".to_owned(), json!(1));
    let first = map.keys().next().unwrap_or_default();
    let mut names = Vec::new();
    for (key, value) in map.iter() {
        let _ = value;
        names.push(key);
    }
    let mut values = Vec::new();
    for value in map.values() {
        values.push(value);
    }
    let _ = (first, values);
    Ok(vec![Op::log(names.join(","))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(source.contains("table.sort(__keys"), "{source}");
    assert!(source.contains("__noctalia_cursor = 0"), "{source}");
    assert!(source.contains("for __key in pairs(map) do"), "{source}");
    assert!(source.contains("local key = __t"), "{source}");
}

#[test]
fn null_flag_follows_value_parameters_and_defaults() {
    for handler in [
        r#"
use serde_json::Map;
fn put(map: &mut Map, value: Value) {
    map.insert("k".to_owned(), value);
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    let value = Value::Null;
    put(&mut map, value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    let value = None.unwrap_or_default();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn text(_value: &str) {}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    let value = Value::Null;
    text(value.as_str().unwrap_or_default());
    map.insert("k".to_owned(), json!(1));
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let result =
            compile(&source(handler), &options("handler", EntryKind::Service));
        if handler.contains("fn put")
            || handler.contains("let value = None.unwrap_or_default()")
        {
            let error = result.expect_err("bails");
            assert!(error.message.contains("json null"), "{}", error.message);
            assert!(error.line > 0 && error.column > 0, "{error:?}");
        } else {
            result.expect("compiles");
        }
    }
}

#[test]
fn a_non_null_fallback_clears_the_null_flag() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut items = Vec::new();
    let fallback = None.unwrap_or_else(|| json!(1));
    items.push(fallback);
    let chosen = if false { json!(null) } else { Value::Null }
        .unwrap_or_else(|| json!(2));
    items.push(chosen);
    Ok(vec![Op::log(format!("{}", items.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("table.insert(items, fallback)")
            && compiled.source.contains("table.insert(items, chosen)"),
        "{}",
        compiled.source
    );
}

#[test]
fn map_iter_closure_bindings_keep_the_string_key_type() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    map.insert("ab".to_owned(), json!(1));
    let lens: Vec<usize> = map.iter().map(|(key, _)| key.len()).collect();
    Ok(vec![Op::log(format!("{}", lens.len()))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("#key")
            && !compiled.source.contains("count_keys(key)"),
        "{}",
        compiled.source
    );
}

#[test]
fn rejects_a_null_from_a_some_null_pattern() {
    for handler in [
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Some(Value::Null);
    let mut map = Map::new();
    if let Some(inner) = value {
        map.insert("k".to_owned(), inner);
    }
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = Some(Value::Null);
    let mut map = Map::new();
    match value {
        Some(Value::Null) => map.insert("k".to_owned(), Value::Null),
        _ => None,
    };
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn rejects_a_null_from_a_tuple_initializer() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pair = (json!(1), Value::Null);
    let (_, value) = pair;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn rejects_a_null_from_a_struct_field() {
    let handler = r#"
use serde_json::Map;
struct Holder { value: Value }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder { value: Value::Null };
    let mut map = Map::new();
    map.insert("k".to_owned(), holder.value);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn nested_tuple_unpacking_keeps_nullness() {
    for handler in [
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let nested = ((json!(1), Value::Null), json!(2));
    let (inner, _) = nested;
    let (_, value) = inner;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let three = ((json!(1), (json!(2), Value::Null)), json!(3));
    let (pair, _) = three;
    let (_, inner) = pair;
    let (_, value) = inner;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let one = ((Value::Null,),);
    let (pair,) = one;
    let (value,) = pair;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn nested_non_null_unpacking_still_compiles() {
    let handler = r#"
use serde_json::Map;
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let nested = ((json!(1), json!(2)), json!(3));
    let (inner, _) = nested;
    let (_, value) = inner;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("map[\"k\"] ="),
        "{}",
        compiled.source
    );
}

#[test]
fn newtype_field_keeps_the_constructor_nullness() {
    for handler in [
        r#"
use serde_json::Map;
struct Holder(Value);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder(Value::Null);
    let mut map = Map::new();
    map.insert("k".to_owned(), holder.0);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
struct Holder(Value);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder(json!(1));
    let copy = holder;
    let mut map = Map::new();
    map.insert("k".to_owned(), copy.0);
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let result =
            compile(&source(handler), &options("handler", EntryKind::Service));
        if handler.contains("Value::Null") {
            let error = result.expect_err("bails");
            assert!(error.message.contains("json null"), "{}", error.message);
            assert!(error.line > 0 && error.column > 0, "{error:?}");
        } else {
            let compiled = result.expect("compiles");
            assert!(
                compiled.source.contains("map[\"k\"] ="),
                "{}",
                compiled.source
            );
        }
    }
}

#[test]
fn tuple_shapes_from_fields_and_helpers_keep_nullness() {
    for handler in [
        r#"
use serde_json::Map;
struct Holder { pair: (Value, Value) }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder { pair: (json!(1), Value::Null) };
    let (_, value) = holder.pair;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn make() -> (Value, Value) {
    (json!(1), Value::Null)
}
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (_, value) = make();
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
struct Holder { pair: (Value, Value) }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder { pair: (json!(1), (json!(2), Value::Null)) };
    let copy = holder;
    let (_, inner) = copy.pair;
    let (_, value) = inner;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn nested_newtype_field_keeps_nullness() {
    for handler in [
        r#"
use serde_json::Map;
struct Inner(Value);
struct Outer(Inner);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut map = Map::new();
    map.insert("k".to_owned(), Outer(Inner(Value::Null)).0.0);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
struct Inner(Value);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Inner(Value::Null);
    let inner = holder;
    let mut map = Map::new();
    map.insert("k".to_owned(), inner.0);
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn reassignment_refreshes_tuple_shapes() {
    let handler = r#"
use serde_json::Map;
struct Holder { pair: (Value, Value) }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let holder = Holder { pair: (json!(1), json!(2)) };
    let other = Holder { pair: (json!(3), Value::Null) };
    let mut copy = holder;
    copy = other;
    let (_, value) = copy.pair;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn tuple_struct_element_shapes_are_read_by_index() {
    let handler = r#"
use serde_json::Map;
struct Pair(Value, Value);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let pair = Pair(json!(1), Value::Null);
    let mut map = Map::new();
    map.insert("k".to_owned(), pair.1);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn unknown_static_tuple_fails_at_destructuring() {
    let handler = r#"
use serde_json::Map;
static PAIR: (Value, Value) = (Value::Null, Value::Null);
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (_, value) = PAIR;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn helper_parameter_and_local_shapes_are_preserved() {
    for handler in [
        r#"
use serde_json::Map;
fn passthrough(t: (Value, Value)) -> (Value, Value) { t }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let t = (json!(1), Value::Null);
    let (_, value) = passthrough(t);
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
        r#"
use serde_json::Map;
fn make() -> (Value, Value) { let pair = (json!(1), Value::Null); pair }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let t = make();
    let (_, value) = t;
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#,
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("bails");
        assert!(error.message.contains("json null"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn literal_tuple_argument_shape_reaches_the_binding() {
    let handler = r#"
use serde_json::Map;
fn passthrough(t: (Value, Value)) -> (Value, Value) { t }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let (_, value) = passthrough((json!(1), Value::Null));
    let mut map = Map::new();
    map.insert("k".to_owned(), value);
    Ok(vec![Op::log("done")])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("bails");
    assert!(error.message.contains("json null"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn lowers_numeric_edge_methods() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let clamped = 7_i64.saturating_sub(9);
    let wrapped = 7_i64.wrapping_add(2);
    let divided = 7_i64.div_ceil(3);
    let power = 2.0_f64.powi(3);
    let decimal = 100.0_f64.log10();
    let signed = (-1.0_f64).is_sign_positive();
    Ok(vec![Op::log(format!("{} {} {} {} {} {}", clamped, wrapped, divided, power, decimal, signed))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let emitted = &compiled.source;
    assert!(emitted.contains("local clamped = (-2)"), "{emitted}");
    assert!(emitted.contains("local wrapped = (9)"), "{emitted}");
    assert!(
        emitted.contains("__pack(__left)")
            && emitted.contains("end)(7, 3)")
            && emitted.contains("__divmag"),
        "{emitted}"
    );
    assert!(emitted.contains("math.pow(2.0, 3)"), "{emitted}");
    assert!(emitted.contains("math.log(100.0, 10)"), "{emitted}");
    assert!(emitted.contains("(1 / __v) > 0"), "{emitted}");
}

#[test]
fn accepts_inclusive_range_contains() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let value = 2;
    if (0..=3).contains(&value) {
        return Ok(vec![Op::log("yes")]);
    }
    Ok(Vec::new())
}
"#;
    let compiled =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect("inclusive range contains");
    assert!(
        compiled.source.contains("__v <= __end"),
        "{}",
        compiled.source
    );
}

#[test]
fn accepts_known_typed_string_arguments() {
    let handler = r#"
struct State { name: String }
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let state = State { name: ctx.config_str("message").unwrap_or_default() };
    if ctx.command_exists(&state.name) {
        return Ok(vec![Op::log(state.name)]);
    }
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled
            .source
            .contains("noctalia.commandExists(state.name)"),
        "{}",
        compiled.source
    );
}

#[test]
fn rejects_string_arguments_without_a_known_type() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let names = vec!["a".to_owned()];
    if ctx.command_exists(&names[0]) {
        return Ok(vec![Op::log("yes")]);
    }
    Ok(Vec::new())
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("unknown string type bails");
    assert!(
        error
            .message
            .contains("expected a string argument with a known type"),
        "{}",
        error.message
    );
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_l1_stable_sort_caches_keys_and_rejects_unstable() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut names = vec!["b".to_owned(), "a".to_owned()];
    names.sort_by_key(|name| name.len());
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("for __t6 = 1, #names do"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("table.sort("),
        "{}",
        compiled.source
    );

    let unstable = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut names = vec!["b".to_owned(), "a".to_owned()];
    names.sort_unstable();
    Ok(Vec::new())
}
"#;
    let error =
        compile(&source(unstable), &options("handler", EntryKind::Service))
            .expect_err("unstable sort bails");
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_l2_retain_collects_then_removes_in_reverse() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut numbers = vec![1, 2, 3];
    numbers.retain(|number| *number > 1);
    Ok(Vec::new())
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("for __t1 = 1, #numbers do"),
        "{}",
        compiled.source
    );
    assert!(
        compiled
            .source
            .contains("table.remove(numbers, __t2[__t3])"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_l3_rejects_unbounded_range_iterators() {
    for handler in [
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let values = (..4).map(|n| n + 1).collect::<Vec<_>>(); let _ = values; Ok(Vec::new()) }",
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let values = (4..).map(|n| n + 1).collect::<Vec<_>>(); let _ = values; Ok(Vec::new()) }",
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("unbounded range bails");
        assert!(error.message.contains("explicit"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn review_l4_rejects_unproven_replacen_pattern() {
    for handler in [
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let text = ctx.config_str(\"message\").unwrap_or_default(); let out = text.replacen(\"\", \"x\", 1); let _ = out; Ok(Vec::new()) }",
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let text = ctx.config_str(\"message\").unwrap_or_default(); let out = text.replacen(&text, \"x\", 1); let _ = out; Ok(Vec::new()) }",
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("replacen pattern bails");
        assert!(error.message.contains("replacen()"), "{}", error.message);
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn review_l5_truncate_checks_utf8_boundaries() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut text = ctx.config_str("message").unwrap_or_default();
    text.truncate(2);
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("not a char boundary"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("byte index out of bounds"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_l8_to_lowercase_rejects_non_ascii_literal() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = "İ".to_lowercase();
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("non-ASCII literal bails");
    assert!(error.message.contains("non-ASCII"), "{}", error.message);
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_l9_min_max_ignore_nan() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = f64::NAN.max(2.0);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled
            .source
            .contains("if __a ~= __a then return __b end"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_l10_parse_returns_a_result() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = "42".parse::<i64>().unwrap_or(0);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        !compiled.source.contains("tonumber(__s)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("string.byte(__digits, __i) - 48"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("invalid digit found in string"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_exact_guard_rejects_folded_results() {
    for handler in [
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = 9007199254740992_i64.wrapping_add(1); Ok(vec![Op::log(format!(\"{}\", v))]) }",
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = (9007199254740992_i64 - 1).saturating_mul(3); Ok(vec![Op::log(format!(\"{}\", v))]) }",
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = i64::MIN.wrapping_sub(1); Ok(vec![Op::log(format!(\"{}\", v))]) }",
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("folded result above 2^53 bails");
        assert!(
            error.message.contains("not exactly representable"),
            "{}",
            error.message
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn review_exact_guard_accepts_folded_boundaries() {
    for (handler, literal) in [
        (
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = i64::MAX.wrapping_add(1); Ok(vec![Op::log(format!(\"{}\", v))]) }",
            "(-9223372036854775808)",
        ),
        (
            "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = 9007199254740992_i64.wrapping_add(9007199254740992); Ok(vec![Op::log(format!(\"{}\", v))]) }",
            "(18014398509481984)",
        ),
    ] {
        let compiled =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect("exact folded boundary compiles");
        assert!(compiled.source.contains(literal), "{}", compiled.source);
    }
}

#[test]
fn review_exact_guard_rejects_inexact_div_ceil() {
    let handler = "fn handler(_ctx: &Context) -> Result<Vec<Op>> { let v = 9007199254740993_i64.div_ceil(2); Ok(vec![Op::log(format!(\"{}\", v))]) }";
    let error =
        compile(&source(handler), &options("handler", EntryKind::Service))
            .expect_err("inexact div_ceil operand bails");
    assert!(
        error.message.contains("exact operands"),
        "{}",
        error.message
    );
}

#[test]
fn review_exact_guard_emits_limb_order_and_operand_checks() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let b = 4294967295_u32;
    let value = 4294967295_u32.saturating_mul(b);
    Ok(vec![Op::log(format!("{}", value))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("__exact(__ahi, __all)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled
            .source
            .contains("if __over and __s > 0 then __hi = 0"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("__lo = 4294967295"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_closure_shadowing_shape() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a: u8 = 255;
    let f = || { let a = 255_i64; a.saturating_add(1) };
    let inner = f();
    let outer = a.saturating_add(1);
    Ok(vec![Op::log(format!("{} {}", inner, outer))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("2147483647"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("__lo = 255"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_param_width_does_not_leak() {
    let first = source(
        "fn clean(max: usize) -> usize { max.saturating_sub(1) }\n\
         fn handler(_ctx: &Context) -> Result<Vec<Op>> {\
             let v = clean(0);\
             Ok(vec![Op::log(format!(\"{}\", v))])\
         }",
    );
    compile(&first, &options("handler", EntryKind::Service))
        .expect("first compiles");
    let second = source(
        "fn handler(_ctx: &Context) -> Result<Vec<Op>> {\
             let max: u8 = 255;\
             let v = max.saturating_add(1);\
             Ok(vec![Op::log(format!(\"{}\", v))])\
         }",
    );
    let compiled = compile(&second, &options("handler", EntryKind::Service))
        .expect("second compiles");
    assert!(
        compiled.source.contains("__lo = 255"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_nested_binding_shape_and_scope_restore() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a: u8 = 255;
    let inner = { let a = 255_i64; a.saturating_add(1) };
    let outer = a.saturating_add(1);
    Ok(vec![Op::log(format!("{} {}", inner, outer))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("2147483647"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("__lo = 255"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_inexact_path_constants_bail() {
    for handler in [
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let n = ctx.config_str(\"message\").unwrap_or_default().len() as i64; let v = i64::MAX.wrapping_add(n); Ok(vec![Op::log(format!(\"{}\", v))]) }",
        "fn handler(ctx: &Context) -> Result<Vec<Op>> { let n = ctx.config_str(\"message\").unwrap_or_default().len() as u64; let v = u64::MAX.saturating_add(n); Ok(vec![Op::log(format!(\"{}\", v))]) }",
    ] {
        let error =
            compile(&source(handler), &options("handler", EntryKind::Service))
                .expect_err("inexact path constant bails");
        assert!(
            error.message.contains("not exactly representable"),
            "{}",
            error.message
        );
        assert!(error.line > 0 && error.column > 0, "{error:?}");
    }
}

#[test]
fn review_round2_integer_boundaries() {
    for literal in [
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775809",
        "9007199254740993",
    ] {
        let handler = format!(
            r#"fn handler(_ctx: &Context) -> Result<Vec<Op>> {{
    let value = "{literal}".parse::<i64>().unwrap_or(0);
    Ok(vec![Op::log(format!("{{}}", value))])
}}
"#
        );
        let compiled =
            compile(&source(&handler), &options("handler", EntryKind::Service))
                .expect("parse literals compile");
        assert!(
            compiled.source.contains("9223372036854775807")
                && compiled.source.contains("9223372036854775808")
                && compiled.source.contains("string.byte(__digits, __i) - 48"),
            "{}",
            compiled.source
        );
    }

    let wrap = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let b = i64::MIN.wrapping_sub(2);
    Ok(vec![Op::log(format!("{}", b))])
}
"#;
    let error = compile(&source(wrap), &options("handler", EntryKind::Service))
        .expect_err("wrapped value bails");
    assert!(
        error.message.contains("not exactly representable"),
        "{}",
        error.message
    );

    let divide = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let d = -1_i64;
    let c = i64::MIN.div_ceil(d);
    Ok(vec![Op::log(format!("{}", c))])
}
"#;
    let compiled =
        compile(&source(divide), &options("handler", EntryKind::Service))
            .expect("runtime overflow guard is emitted");
    assert!(
        compiled.source.contains("div_ceil overflows"),
        "{}",
        compiled.source
    );
}

#[test]
fn review_round2_get_or_init_receiver_classes() {
    let parameter = r#"
static CELL: OnceLock<i64> = OnceLock::new();
fn take(cell: &OnceLock<i64>) -> i64 { *cell.get_or_init(|| 3) }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = take(&CELL);
    Ok(vec![Op::log(format!("{}", v))])
}
"#;
    let compiled =
        compile(&source(parameter), &options("handler", EntryKind::Service))
            .expect("parameter alias writes through");
    assert!(
        compiled.source.contains("__static_main__CELL = 3"),
        "{}",
        compiled.source
    );

    let call_result = r#"
static CELL: OnceLock<i64> = OnceLock::new();
fn cell() -> &'static OnceLock<i64> { &CELL }
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let v = *cell().get_or_init(|| 3);
    Ok(vec![Op::log(format!("{}", v))])
}
"#;
    let error = compile(
        &source(call_result),
        &options("handler", EntryKind::Service),
    )
    .expect_err("call-result receiver bails");
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_round3_width_and_pattern_fixes() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let a = u8::MAX.saturating_add(1);
    let b = u32::MAX.wrapping_add(1);
    let c = "0000000000000000042".parse::<i64>().unwrap_or(0);
    let d = "1.5".parse::<f64>().unwrap_or(0.0);
    let e = "1e2".parse::<f64>().unwrap_or(0.0);
    Ok(vec![Op::log(format!("{} {} {} {} {}", a, b, c, d, e))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("local a = (255)"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("local b = (0)"),
        "{}",
        compiled.source
    );

    let predicate = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = ctx.config_str("message").unwrap_or_default();
    let out = text.splitn(2, |ch| ch == ',');
    let _ = out;
    Ok(Vec::new())
}
"#;
    let error =
        compile(&source(predicate), &options("handler", EntryKind::Service))
            .expect_err("predicate separator bails");
    assert!(error.line > 0 && error.column > 0, "{error:?}");
}

#[test]
fn review_round6_state_cleanup_and_failure_recovery() {
    let bad = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let found = (0..2).find(|x| *x == 9);
    let value = "42".parse::<i64>().unwrap_or(0);
    let bad = 1_i64.unsupported_integer_method();
    Ok(vec![Op::log(format!("{} {}", found.unwrap_or(0), value))])
}
"#;
    let error = compile(&source(bad), &options("handler", EntryKind::Service))
        .expect_err("bad handler bails");
    assert!(error.message.contains("unsupported"), "{}", error.message);

    let good = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = [1.5_f64].into_iter().enumerate().map(|(_, x)| x / (x + x)).collect::<Vec<_>>();
    let _ = value;
    Ok(Vec::new())
}
"#;
    let clean = compile(&source(good), &options("handler", EntryKind::Service))
        .expect("clean compile follows failed compile");
    assert!(!clean.source.contains("then break end"), "{}", clean.source);
}

#[test]
fn vec_insert_with_a_computed_index_inserts() {
    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    let mut v = vec![1i64, 2, 3];
    let pos: usize = 1;
    v.insert(pos, 99);
    Ok(vec![Op::log(format!("{},{},{}", v[0], v[1], v[2]))])
}
"#;
    let compiled =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect("compiles");
    assert!(
        compiled.source.contains("table.insert(v, (pos) + 1, 99)"),
        "{}",
        compiled.source
    );
}
