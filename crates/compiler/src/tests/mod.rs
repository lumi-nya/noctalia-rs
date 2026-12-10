use crate::{Compiled, EntryKind, Module, NativeMode, Options, compile};
mod calls;
mod compat;
mod config;
mod constants;
mod effects;
mod events;
mod expressions;
mod files;
mod inline;
mod macros;
mod methods;
mod native;
mod ops;
mod property;
mod report;
mod state;
mod statements;
mod strict;
mod timers;
mod types;
mod ui_props;

fn options<'a>(handler: &'a str, kind: EntryKind) -> Options<'a> {
    Options {
        handler,
        entry: "widget",
        state_key: "hello.state",
        kind,
        strings: &["message", "name"],
        settings: &["message", "name"],
        module: "main",
        modules: &[],
        native: NativeMode::Deny,
        strict: None,
    }
}

fn source(handler: &str) -> String {
    format!(
        "use noctalia_rs::{{Context, Op, Result}};\nuse serde_json::json;\n\n{handler}\n"
    )
}

fn compile_ok(handler: &str, name: &str, kind: EntryKind) -> Compiled {
    compile(&source(handler), &options(name, kind)).expect("compiles")
}

fn assert_all(source: &str, needles: &[&str]) {
    for needle in needles {
        assert!(source.contains(needle), "missing {needle:?} in:\n{source}");
    }
}

fn module_options<'a>(
    handler: &'a str,
    kind: EntryKind,
    modules: &'a [Module<'a>],
) -> Options<'a> {
    Options {
        modules,
        ..options(handler, kind)
    }
}

fn default_strict<'a>(
    assets: &'a [(&'a str, u32)],
) -> crate::StrictOptions<'a> {
    crate::StrictOptions {
        config: "local CONFIG = {}\n",
        translations: "local LANGUAGES = {}\nlocal TRANSLATIONS = {}\n",
        assets,
    }
}

fn strict_options<'a>(
    handler: &'a str,
    kind: EntryKind,
    strict: crate::StrictOptions<'a>,
) -> Options<'a> {
    Options {
        strict: Some(strict),
        ..options(handler, kind)
    }
}

fn module_strict_options<'a>(
    handler: &'a str,
    kind: EntryKind,
    modules: &'a [Module<'a>],
) -> Options<'a> {
    Options {
        modules,
        strict: Some(default_strict(&[])),
        ..options(handler, kind)
    }
}

fn native_options<'a>(handler: &'a str, kind: EntryKind) -> Options<'a> {
    Options {
        native: NativeMode::Allow,
        ..options(handler, kind)
    }
}

const NATIVE_HELPER: &str = r#"
use noctalia_rs::{Context, Op, Result};

fn load_rows() -> Result<Vec<String>> {
    let text = std::fs::read_link("/tmp/rows")?.to_string_lossy().into_owned();
    Ok(vec![text])
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = load_rows()?;
    Ok(vec![Op::log(rows.join(","))])
}
"#;

fn native_options_with<'a>(
    handler: &'a str,
    kind: EntryKind,
    modules: &'a [Module<'a>],
) -> Options<'a> {
    Options {
        modules,
        native: NativeMode::Allow,
        ..options(handler, kind)
    }
}

fn compile_strict(handler: &str) -> Result<String, String> {
    compile_strict_assets(handler, &[])
}

fn compile_strict_assets(
    handler: &str,
    assets: &[(&str, u32)],
) -> Result<String, String> {
    compile(
        &source(handler),
        &strict_options("handler", EntryKind::Widget, default_strict(assets)),
    )
    .map(|compiled| compiled.source)
    .map_err(|error| error.render("widget.rs"))
}

fn compile_source_strict(source: &str) -> Result<String, String> {
    compile(
        source,
        &strict_options("handler", EntryKind::Widget, default_strict(&[])),
    )
    .map(|compiled| compiled.source)
    .map_err(|error| error.render("widget.rs"))
}
