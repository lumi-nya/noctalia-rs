use crate::{EntryKind, NativeMode, Options, StrictOptions, compile};

use super::source;

fn compile_config(handler: &str, strict: bool) -> Result<String, crate::Error> {
    let config = "local CONFIG = {\n  [\"message\"] = nil,\n  [\"enabled\"] = nil,\n  [\"count\"] = nil,\n  [\"scale\"] = nil,\n}\n";
    let translations = "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n";
    let assets = Vec::new();
    let keys = ["message", "enabled", "count", "scale"];
    let opts = Options {
        handler: "handler",
        entry: "widget",
        state_key: "hello.state",
        kind: EntryKind::Widget,
        strings: &keys,
        settings: &keys,
        module: "main",
        modules: &[],
        native: NativeMode::Deny,
        strict: strict.then_some(StrictOptions {
            config,
            translations,
            assets: &assets,
        }),
    };
    compile(&source(handler), &opts).map(|compiled| compiled.source)
}

const DERIVE: &str = r#"
use noctalia_rs::Config;

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = "hello")]
    message: String,
    #[config(key = "enabled", default = false)]
    enabled: bool,
    #[config(key = "count", default = 3)]
    count: u32,
    #[config(key = "scale", default = 1.5)]
    scale: f64,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;

#[test]
fn config_derive_reads_the_strict_table_in_field_order() {
    let output = compile_config(DERIVE, true).expect("strict compile");

    let reads = output
        .lines()
        .filter(|line| line.contains("noctalia.getConfig"))
        .count();
    let refresh = output
        .lines()
        .filter(|line| {
            line.contains("CONFIG[") && line.contains("noctalia.getConfig")
        })
        .count();
    assert_eq!(reads, refresh, "{output}");
    assert!(output.contains("CONFIG[\"message\"]"), "{output}");
    assert!(output.contains("CONFIG[\"enabled\"]"), "{output}");
    assert!(output.contains("CONFIG[\"count\"]"), "{output}");
    assert!(output.contains("CONFIG[\"scale\"]"), "{output}");
    let keys = [
        "CONFIG[\"message\"]",
        "CONFIG[\"enabled\"]",
        "CONFIG[\"count\"]",
        "CONFIG[\"scale\"]",
    ];
    let positions = keys
        .iter()
        .map(|key| {
            output
                .find(key)
                .unwrap_or_else(|| panic!("missing {key} in {output}"))
        })
        .collect::<Vec<_>>();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "config keys read out of order: {positions:?}"
    );
    assert!(
        output.contains("type(") && output.contains("enabled = false"),
        "{output}"
    );
}

#[test]
fn config_derive_checks_integer_width_and_signedness() {
    let output = compile_config(DERIVE, true).expect("strict compile");
    assert!(output.contains("4294967295"), "{output}");
    assert!(output.contains("< 0"), "{output}");
    assert!(output.contains("^[+-]?%d+$"), "{output}");
    assert!(
        output.contains("tonumber(") && output.contains("CONFIG[\"scale\"]"),
        "{output}"
    );
}

#[test]
fn config_derive_rejects_an_unsupported_integer_width() {
    let handler = DERIVE.replace("count: u32", "count: i64");
    let error = compile_config(&handler, true).expect_err("i64 is not exact");
    let rendered = error.render("main.rs");
    assert!(rendered.starts_with("main.rs:"), "{rendered}");
    assert!(rendered.contains("unsupported config type"), "{rendered}");
}

#[test]
fn dynamic_strict_keys_route_to_the_host_read() {
    let handler = r#"
fn pick_key() -> String {
    "external".to_owned()
}
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let message = "external";
    let via_let = ctx.config_str(message).unwrap_or_default();
    let via_call = ctx.config_str(pick_key()).unwrap_or_default();
    let fetched = ctx.config.get(message);
    let _ = fetched;
    let declared = ctx.config_str("message").unwrap_or_default();
    Ok(vec![Op::log(format!("{via_let}{via_call}{declared}"))])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(output.contains("noctalia.getConfig(message)"), "{output}");
    assert!(!output.contains("CONFIG[message]"), "{output}");
    assert!(
        output.contains("noctalia.getConfig(__noctalia_helper"),
        "{output}"
    );
    assert!(!output.contains("CONFIG[__noctalia_helper"), "{output}");
    assert!(output.contains("CONFIG[\"message\"]"), "{output}");
}

#[test]
fn dynamic_strict_bool_and_index_keys_route_to_the_host_read() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let key = "external_flag";
    let flag = ctx.config_bool(key, true);
    let other_key = "external_value";
    let value = ctx.config[other_key];
    let declared = ctx.config["message"];
    let _ = (value, declared);
    Ok(vec![Op::log(format!("{flag}"))])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(
        output.contains("bool_or(noctalia.getConfig(key), true)"),
        "{output}"
    );
    assert!(!output.contains("CONFIG[key]"), "{output}");
    assert!(output.contains("noctalia.getConfig(other_key)"), "{output}");
    assert!(!output.contains("CONFIG[other_key]"), "{output}");
    assert!(output.contains("CONFIG[\"message\"]"), "{output}");
}

#[test]
fn extra_module_config_errors_keep_the_module_filename() {
    use crate::{EntryKind, Module, NativeMode, Options, compile};

    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = crate::settings::Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;
    let settings = r#"
use noctalia_rs::Config;

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = 1)]
    message: String,
}
"#;
    let modules = [Module {
        path: "settings",
        source: settings,
    }];
    let keys = ["message"];
    let error = compile(
        &super::source(handler),
        &Options {
            handler: "handler",
            entry: "widget",
            state_key: "hello.state",
            kind: EntryKind::Widget,
            strings: &keys,
            settings: &keys,
            module: "main",
            modules: &modules,
            native: NativeMode::Deny,
            strict: None,
        },
    )
    .expect_err("mismatched default");
    let rendered = error.render("main.rs");
    assert!(rendered.starts_with("settings:"), "{rendered}");
}

#[test]
fn keyword_named_config_fields_assign_and_update_with_bracket_keys() {
    let handler = r#"
use noctalia_rs::Config;

#[derive(Config)]
struct Settings {
    #[config(key = "repeat", default = "x")]
    repeat: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let mut settings = Settings::from_ctx(ctx);
    settings.repeat = "assigned".to_owned();
    let updated = Settings {
        repeat: settings.repeat.clone(),
    };
    Ok(vec![Op::log(updated.repeat)])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(output.contains("[\"repeat\"] = \"assigned\""), "{output}");
    assert!(!output.contains(".[\"repeat\"]"), "{output}");
    assert!(!output.contains(".repeat"), "{output}");
}

#[test]
fn string_config_fields_ignore_tables() {
    let handler = r#"
use noctalia_rs::Config;

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = "fallback")]
    message: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(output.contains("== \"number\""), "{output}");
    assert!(output.contains("== \"boolean\""), "{output}");
    assert!(
        !output.contains("else __t1.message = tostring("),
        "{output}"
    );
}

#[test]
fn strict_config_refreshes_on_config_changed() {
    let handler = r#"
use noctalia_rs::Config;

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = "fallback")]
    message: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(
        output.contains("local function __refresh_config()"),
        "{output}"
    );
    assert!(
        output
            .contains("CONFIG[\"message\"] = noctalia.getConfig(\"message\")"),
        "{output}"
    );
    assert!(
        output.contains("function onConfigChanged() __refresh_config()"),
        "{output}"
    );
}

#[test]
fn undeclared_strict_keys_fall_back_to_the_host_read() {
    let handler = r#"
fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let message = ctx.config_str("message").unwrap_or_default();
    let extra = ctx.config_str("external").unwrap_or_default();
    let flag = ctx.config_bool("external_flag", false);
    let value = ctx.config.get("external_value");
    let _ = (flag, value);
    Ok(vec![Op::log(format!("{message}{extra}"))])
}
"#;
    let output = compile_config(handler, true).expect("strict compile");
    assert!(output.contains("CONFIG[\"message\"]"), "{output}");
    assert!(
        output.contains("noctalia.getConfig(\"external\")"),
        "{output}"
    );
    assert!(
        output.contains("noctalia.getConfig(\"external_flag\")"),
        "{output}"
    );
    assert!(
        output.contains("noctalia.getConfig(\"external_value\")"),
        "{output}"
    );
    assert!(!output.contains("CONFIG[\"external\""), "{output}");
}
