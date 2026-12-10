use super::*;

fn compiled(handler: &str) -> String {
    compile(&source(handler), &options("handler", EntryKind::Service))
        .expect("compiles")
        .source
}

#[test]
fn fs_calls_go_through_the_host_members() {
    let source = compiled(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let text = std::fs::read_to_string("/a.txt")?;
    std::fs::write("/b.txt", text.trim())?;
    std::fs::create_dir_all("/cache")?;
    std::fs::remove_file("/old.txt")?;
    std::fs::rename("/b.txt", "/c.txt")?;
    let entries = std::fs::read_dir("/dir")?;
    let info = std::fs::metadata("/c.txt")?;
    Ok(vec![Op::log(format!("{}{}", info.size, entries.len()))])
}
"#,
    );
    assert!(source.contains("noctalia.readFile(\"/a.txt\")"), "{source}");
    assert!(
        source.contains("noctalia.writeFile(\"/b.txt\", string.trim(text))"),
        "{source}"
    );
    assert!(source.contains("noctalia.mkdirAll(\"/cache\")"), "{source}");
    assert!(
        source.contains("noctalia.removeFile(\"/old.txt\")"),
        "{source}"
    );
    assert!(
        source.contains("noctalia.renameFile(\"/b.txt\", \"/c.txt\")"),
        "{source}"
    );
    assert!(source.contains("noctalia.listDir(\"/dir\")"), "{source}");
    assert!(source.contains("noctalia.fileInfo(\"/c.txt\")"), "{source}");
    assert!(source.contains(".size"), "{source}");
}

#[test]
fn fs_write_and_remove_fail_the_build_when_the_declared_value_is_used() {
    let error = compile(
        &source(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let written = std::fs::write("/a.txt", "x")?;
    Ok(vec![Op::log(format!("{:?}", written))])
}
"#,
        ),
        &options("handler", EntryKind::Service),
    )
    .expect_err("a unit Ok() has no Luau value");
    assert!(error.message.contains("format"), "{error}");
}

#[test]
fn remove_dir_and_temp_dir_report_the_api_gap() {
    let error = compile(
        &source(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    std::fs::remove_dir("/dir")?;
    Ok(Vec::new())
}
"#,
        ),
        &options("handler", EntryKind::Service),
    )
    .expect_err("remove_dir has no member");
    assert!(error.message.contains("std::fs::remove_dir"), "{error}");
    assert!(error.line > 0 && error.column > 0);

    let error = compile(
        &source(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let dir = std::env::temp_dir();
    Ok(vec![Op::log(dir.display().to_string())])
}
"#,
        ),
        &options("handler", EntryKind::Service),
    )
    .expect_err("temp_dir has no member");
    assert!(error.message.contains("temp_dir"), "{error}");
}

#[test]
fn path_starts_with_is_component_wise() {
    let source = compiled(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let path = Path::new("/a/bc");
    let inside = path.starts_with("/a/b");
    Ok(vec![Op::log(format!("{}", inside))])
}
"#,
    );
    assert!(
        source.contains("string.sub(__path, #__prefix + 1, #__prefix + 1)"),
        "{source}"
    );
    assert!(source.contains("gsub(__path, \"//+\", \"/\")"), "{source}");
}

#[test]
fn string_starts_with_keeps_the_byte_prefix() {
    let source = compiled(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = "/a/bc".to_owned();
    let inside = text.starts_with("/a/b");
    Ok(vec![Op::log(format!("{}", inside))])
}
"#,
    );
    assert!(
        source.contains("(string.sub(__t") && source.contains("== __t"),
        "{source}"
    );
}

#[test]
fn metadata_reports_size_and_kind_but_not_a_system_time() {
    let emitted = compiled(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let info = ctx.file_info("/a.txt");
    let size = info.size;
    let directory = info.is_dir;
    let modified = std::fs::metadata("/a.txt").map(|value| value.len()).unwrap_or(0);
    Ok(vec![Op::log(format!("{}{}{}", size, directory, modified))])
}
"#,
    );
    assert!(emitted.contains(".size"), "{emitted}");
    assert!(emitted.contains(".isDir"), "{emitted}");

    let error = compile(
        &source(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let info = std::fs::metadata("/a.txt")?;
    let stamp = info.modified();
    Ok(vec![Op::log(format!("{:?}", stamp))])
}
"#,
        ),
        &options("handler", EntryKind::Service),
    )
    .expect_err("modified cannot be translated");
    assert!(error.message.contains("SystemTime"), "{error}");
}

#[test]
fn append_writes_read_and_write_the_same_path() {
    let source = compiled(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let path = ctx.plugin_dir().join("debug.log");
    let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
    file.write_all("one\n")?;
    let _ = writeln!(file, "{}", ctx.now_ms);
    file.flush()?;
    Ok(vec![Op::log("done")])
}
"#,
    );
    assert!(source.contains("local __path, __text"), "{source}");
    assert!(source.contains("noctalia.readFile(__path)"), "{source}");
    assert!(
        source.contains(
            "noctalia.writeFile(__path, (__previous or \"\") .. __text)"
        ),
        "{source}"
    );
    assert!(source.contains("noctalia.nowMs()"), "{source}");
    assert!(
        source.contains(".. \"\\n\"") || source.contains(".. \"\\n\""),
        "{source}"
    );
}

#[test]
fn open_options_without_append_reports_the_gap() {
    let error = compile(
        &source(
            r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let file = OpenOptions::new().write(true).truncate(true).open("/a.txt")?;
    Ok(vec![Op::log(format!("{:?}", file))])
}
"#,
        ),
        &options("handler", EntryKind::Service),
    )
    .expect_err("only append maps");
    assert!(error.message.contains("append(true)"), "{error}");
}

#[test]
fn path_order_compares_components() {
    let source = compiled(
        r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let left = Path::new("/a/b");
    let right = Path::new("/a.c");
    let earlier = left < right;
    Ok(vec![Op::log(format!("{}", earlier))])
}
"#,
    );
    assert!(source.contains("__left_root and -1 or 1"), "{source}");
    assert!(!source.contains("(left < right)"), "{source}");
}

#[test]
fn context_fs_results_map_to_the_same_members() {
    let source = compiled(
        r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let (written, write_error) = ctx.write_file_result("/a.txt", "x");
    let (renamed, rename_error) = ctx.rename_file_result("/a.txt", "/b.txt");
    let (bytes, bytes_error) = ctx.read_file_bytes_result("/b.txt");
    let (entries, list_error) = ctx.list_dir_result("/dir");
    let (font, font_error) = ctx.load_font_result("f.ttf");
    let (info, info_error) = ctx.file_info_result("/a.txt");
    let (made, made_error) = ctx.mkdir_all_result("/made");
    let (removed, removed_error) = ctx.remove_file_result("/gone");
    let (data, data_error) = ctx.plugin_data_dir_result();
    std::fs::write("/stmt.txt", "x")?;
    let text = std::fs::read_to_string("/a.txt")?;
    Ok(vec![Op::log(format!(
        "{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}{}",
        written, write_error.is_none(), renamed, rename_error.is_none(),
        bytes.is_some(), bytes_error.is_none(), entries.is_some(),
        list_error.is_none(), font.is_some(), font_error.is_none(),
        info.is_some(), info_error.is_none(), made, made_error.is_none(),
        removed, removed_error.is_none(), data.is_some(),
        data_error.is_none(), text, ctx.file_exists("/a.txt")
    ))])
}
"#,
    );
    for binding in [
        "local written, write_error = noctalia.writeFile(\"/a.txt\", \"x\")",
        "local renamed, rename_error = noctalia.renameFile(\"/a.txt\", \"/b.txt\")",
        "local bytes, bytes_error = noctalia.readFile(\"/b.txt\")",
        "local entries, list_error = noctalia.listDir(\"/dir\")",
        "local font, font_error = noctalia.loadFont(\"f.ttf\")",
        "local info, info_error = noctalia.fileInfo(\"/a.txt\")",
        "local made, made_error = noctalia.mkdirAll(\"/made\")",
        "local removed, removed_error = noctalia.removeFile(\"/gone\")",
        "local data, data_error = noctalia.pluginDataDir()",
    ] {
        assert!(source.contains(binding), "missing `{binding}`: {source}");
        assert!(
            !source.contains(&binding.replace(" = ", " = (")),
            "a parenthesized call truncates the pair: {binding}"
        );
    }
    assert!(
        source.contains("noctalia.writeFile(\"/stmt.txt\", \"x\")"),
        "{source}"
    );
    let pair_error = source
        .lines()
        .any(|line| line.contains(" = noctalia.") && line.contains("_error"));
    assert!(pair_error, "{source}");
    let try_calls = source
        .lines()
        .filter(|line| line.trim_start().starts_with("local __t"))
        .collect::<Vec<_>>();
    assert!(
        try_calls
            .iter()
            .any(|line| line.contains("noctalia.writeFile(")),
        "{try_calls:?}"
    );
    assert!(
        try_calls
            .iter()
            .any(|line| line.contains("noctalia.readFile(")),
        "{try_calls:?}"
    );
}
