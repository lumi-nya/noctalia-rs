use super::*;

#[test]
fn compiles_the_whole_op_and_host_surface() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    let flag = ctx.config_bool("flag", true);
    let now = ctx.now_ms;
    let entry = ctx.entry;
    let count = ctx.state_value::<i64>("count").unwrap_or(0);
    let name = ctx.state_value::<String>("name").unwrap_or("x");
    let setting = ctx.setting("shell.font");
    let color = ctx.color("primary");
    let dark = ctx.dark_mode();
    let vertical = ctx.bar_vertical();
    let output = ctx.bar_output_name().unwrap_or_default();
    let label = ctx.tr("greet.label", &[("name", name.as_str())]);
    let clip = ctx.clipboard();
    let stats = ctx.stats();
    let media = ctx.media();
    let calendar = ctx.calendar();
    let night = ctx.nightlight();
    let comp = ctx.compositor();
    let bar = ctx.bar();
    let dir = ctx.plugin_dir();
    let data = ctx.plugin_data_dir().unwrap_or_default();
    let status = ctx.global_state("remote");
    let src = ctx.render_source();
    let load = ctx.is_load_event();
    let fmt = ctx.time_format().unwrap_or_default();
    let date = ctx.date_format().unwrap_or_default();
    let clock = ctx.os_clock();
    let time = ctx.os_time();
    let rnd = ctx.math_random();
    let text = ctx.payload_str("text").unwrap_or_default();
    let whole = ctx.payload;
    let data_dir = ctx.data_dir;

    ops.push(Op::Notify { title: label, body: text, options: None });
    ops.push(Op::NotifyError { title: fmt, body: date, options: None });
    ops.push(Op::StateSet { key: "k", value: json!({ "count": count }) });
    ops.push(Op::TogglePanel { id: entry });
    ops.push(Op::OpenSettings);
    ops.push(Op::BarText { text: String::new() });
    ops.push(Op::BarColor { role: "primary".to_owned() });
    ops.push(Op::BarVisible { visible: flag });
    ops.push(Op::BarTooltip { value: json!([1, 2, 3]) });
    ops.push(Op::BarImage { path: dir, preserve: true, width: 26, height: 26 });
    ops.push(Op::BarRender { tree: ui::row(json!({ "id": "r" }), vec![]) });
    ops.push(Op::DesktopWidgetRender { tree: ui::scroll(json!({}), vec![ui::input(json!({})), ui::progress(json!({}))]) });
    ops.push(Op::LayerShow { id: "layer".to_owned() });
    ops.push(Op::LayerHide { id: "layer".to_owned() });
    ops.push(Op::LayerRender { tree: ui::column(json!({}), vec![]) });
    ops.push(Op::LayerConfigure { id: "layer".to_owned(), props: json!({ "a": true }) });
    ops.push(Op::LauncherResults { text: output, rows: vec![json!({ "id": 1 })] });
    ops.push(Op::RemoveFile { path: data });
    ops.push(Op::HostCall { root: "noctalia".to_owned(), path: vec!["systemStats".to_owned()], args: vec![] });
    ops.push(Op::log(format!("{} {} {} {} {} {} {} {}", now, dark, vertical, clock, time, rnd, load, src)));
    ops.push(Op::state("k", json!({ "clip": clip, "stats": stats, "media": media, "calendar": calendar, "night": night, "comp": comp, "bar": bar, "status": status, "whole": whole, "data": data_dir, "setting": setting, "color": color })));
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Widget);

    for needle in [
        "bool_or(noctalia.getConfig(\"flag\"), true)",
        "noctalia.nowMs()",
        "local entry = ENTRY",
        "state[\"count\"]",
        "noctalia.getSetting(\"shell.font\")",
        "noctalia.getColor(\"primary\")",
        "noctalia.isDarkMode()",
        "barWidget.isVertical()",
        "barWidget.outputName()",
        "noctalia.tr(\"greet.label\", { name = name })",
        "noctalia.clipboardText()",
        "noctalia.systemStats()",
        "noctalia.mediaPlayer()",
        "noctalia.calendarEvents()",
        "noctalia.nightlight.state",
        "noctalia.compositor.name",
        "noctalia.pluginDir()",
        "noctalia.pluginDataDir()",
        "state.get(\"remote\")",
        "noctalia.getSetting(\"shell.time_format\")",
        "noctalia.getSetting(\"shell.date_format\")",
        "os.clock()",
        "os.time()",
        "math.random()",
        "payload[\"text\"]",
        "noctalia.notify(",
        "noctalia.notifyError(",
        "state.set(",
        "noctalia.togglePanel(entry_1)",
        "noctalia.openSettings()",
        "barWidget.setColor(",
        "barWidget.setVisible(flag)",
        "barWidget.setTooltip(",
        "barWidget.setImage(",
        "barWidget.render(",
        "desktopWidget.render(",
        "noctalia.layer.show(",
        "noctalia.layer.hide(",
        "layer.render(",
        "noctalia.layer.configure(",
        "launcher.setResults(",
        "noctalia.removeFile(",
        "host_call(\"noctalia\", { \"systemStats\" }, setmetatable({}, { __noctalia_array = true }))",
    ] {
        assert!(
            compiled.source.contains(needle),
            "missing {needle}\n{}",
            compiled.source
        );
    }
}

#[test]
fn compiles_op_constructor_call_forms() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.now_ms;
    Ok(vec![
        Op::host_call("noctalia", &["systemStats"], vec![json!(1)]),
        Op::notify("title", "body"),
        Op::notify_with_options("title", "body", Some(json!({ "a": 1 }))),
        Op::notify_error("title", "body"),
        Op::copy("text"),
        Op::copy_with_mime("text", "text/plain"),
        Op::open_path("/tmp/x"),
    ])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    for needle in [
        "host_call(\"noctalia\", { \"systemStats\" }, { 1 })",
        "noctalia.notify(\"title\", \"body\", nil)",
        "noctalia.notify(\"title\", \"body\", { a = 1 })",
        "noctalia.notifyError(\"title\", \"body\", nil)",
        "noctalia.copyToClipboard(\"text\")",
        "noctalia.copyToClipboard(\"text\", \"text/plain\")",
        "noctalia.openPath(\"/tmp/x\")",
        "local function host_call(root, path, args)",
    ] {
        assert!(
            compiled.source.contains(needle),
            "missing {needle}\n{}",
            compiled.source
        );
    }
}

#[test]
fn compiles_osd_wallpaper_reveal_and_terminal_ops() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.now_ms;
    Ok(vec![
        Op::osd("music", "value", None),
        Op::osd("music", "value", Some(json!({ "timeout": 3 }))),
        Op::set_wallpaper("/wall.png"),
        Op::set_wallpaper_on("DP-1", "/wall.png"),
        Op::reveal_path("/file"),
        Op::run_in_terminal("htop"),
    ])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    for needle in [
        "noctalia.osd.show(\"music\", \"value\", nil)",
        "noctalia.osd.show(\"music\", \"value\", { timeout = 3 })",
        "noctalia.setWallpaper(\"/wall.png\")",
        "noctalia.setWallpaper(\"DP-1\", \"/wall.png\")",
        "noctalia.revealPath(\"/file\")",
        "noctalia.runInTerminal(\"htop\")",
    ] {
        assert!(
            compiled.source.contains(needle),
            "missing {needle}\n{}",
            compiled.source
        );
    }
    let strict = compile_strict(handler).expect("strict ops compile");
    assert!(strict.contains("noctalia.osd.show("), "{strict}");
    assert!(strict.contains("noctalia.runInTerminal("), "{strict}");
}

#[test]
fn orders_mapped_payload_params_like_the_callback() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    match ctx.event.as_str() {
        "ipc" => {
            let payload = ctx.payload_str("payload").unwrap_or_default();
            let event = ctx.payload_str("event").unwrap_or_default();
            Ok(vec![Op::log(format!("{event}={payload}"))])
        }
        _ => Ok(Vec::new()),
    }
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert_all(
        &compiled.source,
        &[
            "local function body_ipc(arg_event, arg_payload)",
            "function onIpc(event, payload) body_ipc(event, payload) end",
        ],
    );
}

#[test]
fn rejects_queries_that_need_a_response_path() {
    let handler = r#"
fn widget(_ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::query("id", "noctalia", &["nowMs"], vec![], "out.json")])
}
"#;
    let error =
        compile(&source(handler), &options("widget", EntryKind::Widget))
            .expect_err("bail");
    assert!(error.message.contains("response path"), "{}", error.message);
}

#[test]
fn unconditional_handler_emits_every_callback() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.now_ms;
    Ok(vec![Op::log("tick")])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Widget);
    for callback in crate::CALLBACKS {
        let expected = format!("function {}(", callback.function);
        assert!(
            compiled.source.contains(&expected),
            "missing {}",
            callback.function
        );
    }
    assert!(compiled.events.is_empty());
    assert!(compiled.source.contains("noctalia.log(\"tick\")"));
}

#[test]
fn unconditional_handler_reads_the_runtime_event() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(ctx.event.to_owned())])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Widget);
    assert_all(
        &compiled.source,
        &["local function body_events(", "noctalia.log(event)"],
    );
    assert_all(
        &compiled.source,
        &[
            "function onClick() body_events(\"click\") end",
            "function update() body_",
        ],
    );
}

#[test]
fn loops_over_maps_with_pairs() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut counts = std::collections::HashMap::new();
    counts.insert("a", 1);
    let mut total = 0;
    for (name, value) in counts {
        total += value;
    }
    Ok(vec![Op::log(format!("{}{}", total, name))])
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("for __t3 = 1, #__t2 do"),
        "{}",
        compiled.source
    );

    let values = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut counts = std::collections::HashMap::new();
    let mut total = 0;
    for value in counts.values() {
        total += value;
    }
    Ok(vec![Op::log(format!("{}", total))])
}
"#;
    let compiled = compile_ok(values, "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("for __key in pairs(counts) do"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("table.sort(__keys"),
        "{}",
        compiled.source
    );

    let enumerated = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let mut counts = std::collections::HashMap::new();
    for (index, value) in counts.iter().enumerate() {
        let _ = index;
        let _ = value;
    }
    Ok(vec![Op::log(format!("{}", counts.len()))])
}
"#;
    let compiled =
        compile_ok(&source(enumerated), "handler", EntryKind::Service);
    assert!(
        compiled.source.contains("table.sort(__keys"),
        "{}",
        compiled.source
    );
}

#[test]
fn compiles_host_callback_ops_with_stable_names() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut ops = Vec::new();
    if ctx.is_load_event() {
        ops.push(Op::run_stream(json!(["tail", "-f"]), "stream_name"));
        ops.push(Op::run(json!(["echo"]), Some("done_name")));
        ops.push(Op::run(json!(["true"]), None));
        ops.push(Op::http(json!({ "url": "x" }), Some("http_name")));
        ops.push(Op::state_watch("key", "watch_name"));
    }
    if ctx.event == "host_callback" && ctx.payload_str("id").as_deref() == Some("stream_name") {
        let line = ctx.payload_arg(0).and_then(Value::as_str).unwrap_or_default();
        ops.push(Op::log(line.to_owned()));
    }
    Ok(ops)
}
"#;
    let compiled = compile_ok(handler, "handler", EntryKind::Service);
    let source = &compiled.source;
    assert!(
        source.contains(
            "noctalia.runStream({ \"tail\", \"-f\" }, { __host_callback = \"stream_name\" })"
        ),
        "{source}"
    );
    assert!(
        source.contains("noctalia.runAsync({ \"echo\" }, { __host_callback = \"done_name\" })"),
        "{source}"
    );
    assert!(
        source.contains("noctalia.runAsync({ \"true\" })"),
        "{source}"
    );
    assert!(
        source.contains("noctalia.http({ url = \"x\" }, { __host_callback = \"http_name\" })"),
        "{source}"
    );
    assert!(
        source.contains(
            "state.watch(\"key\", { __host_callback = \"watch_name\" })"
        ),
        "{source}"
    );
    assert!(
        source.contains("function onHostCallback(payload) body_"),
        "{source}"
    );
}
