use crate::{EntryKind, Module, Options, compile};

use super::{compile_strict, default_strict, native_options, source};

#[test]
fn strict_rejects_a_thread_effect_at_its_source_position() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    std::thread::spawn(|| {});
    Ok(Vec::new())
}
"#;
    let error = compile_strict(handler).expect_err("thread effect");
    assert!(error.starts_with("widget.rs:6:5:"), "{error}");
    assert!(
        error.contains("effect `std::thread::spawn` has no API 57 mapping"),
        "{error}"
    );
}

#[test]
fn strict_rejects_an_ffi_effect_at_its_source_position() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    setenv("KEY", "value", 1);
    Ok(Vec::new())
}
"#;
    let error = compile_strict(handler).expect_err("ffi effect");
    assert!(error.starts_with("widget.rs:6:5:"), "{error}");
    assert!(error.contains("FFI calls have no API 57 member"), "{error}");
}

#[test]
fn auto_crosses_a_function_boundary_for_an_unmapped_effect() {
    let handler = r#"
fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    tick();
    Ok(vec![Op::log("ok")])
}
"#;
    let compiled = compile(
        &source(handler),
        &native_options("handler", EntryKind::Widget),
    )
    .expect("auto keeps compiling");

    assert_eq!(compiled.native.len(), 1, "{:?}", compiled.native);
    let native = &compiled.native[0];
    assert_eq!(native.function, "tick");
    assert!(
        native
            .reason
            .contains("main:6:5: effect `std::thread::sleep`"),
        "{}",
        native.reason
    );
    assert!(
        compiled.source.contains("__native_fn_main__tick()"),
        "{}",
        compiled.source
    );
    assert!(
        compiled.source.contains("local function body_render("),
        "{}",
        compiled.source
    );
}

#[test]
fn mapped_file_effects_stay_direct_calls_in_both_modes() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = std::fs::read_to_string("x")?;
    Ok(vec![Op::log(text)])
}
"#;
    let strict = compile_strict(handler).expect("strict maps readFile");
    assert!(strict.contains("noctalia.readFile(\"x\")"), "{strict}");

    let auto = compile(
        &source(handler),
        &native_options("handler", EntryKind::Widget),
    )
    .expect("auto maps readFile");
    assert!(auto.native.is_empty(), "{:?}", auto.native);
    assert!(
        auto.source.contains("noctalia.readFile(\"x\")"),
        "{}",
        auto.source
    );
}

#[test]
fn strict_points_at_the_module_that_defines_the_effect() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    work::tick();
    Ok(Vec::new())
}
"#;
    let modules = [Module {
        path: "work",
        source: "pub(crate) fn tick() { std::thread::sleep(std::time::Duration::from_millis(1)); }\n",
    }];
    let options = Options {
        handler: "handler",
        entry: "widget",
        state_key: "hello.state",
        kind: EntryKind::Widget,
        strings: &[],
        settings: &[],
        module: "main",
        modules: &modules,
        native: crate::NativeMode::Deny,
        strict: Some(default_strict(&[])),
    };
    let error = compile(&source(handler), &options)
        .expect_err("effect in another module");
    let rendered = error.render("main.rs");
    assert!(rendered.starts_with("work:1:24:"), "{rendered}");
    assert!(
        rendered.contains("effect `std::thread::sleep`"),
        "{rendered}"
    );
}

#[test]
fn strict_compiles_a_pretty_printer_as_a_pure_call() {
    let handler = r#"
fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = serde_json::to_string_pretty(&json!({ "a": 1 }))?;
    Ok(vec![Op::log(text)])
}
"#;
    let output =
        compile_strict(handler).expect("pretty printer compiles in strict");
    assert!(
        output.contains("local function __pure_json_pretty_render"),
        "{output}"
    );
    assert!(output.contains("__pure_json_pretty("), "{output}");
}

#[test]
fn auto_bridges_to_string_pretty_in_a_helper_function() {
    let handler = r#"
fn encode() -> String {
    serde_json::to_string_pretty(&json!({ "a": 1 })).unwrap_or_default()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = encode();
    Ok(vec![Op::log(text)])
}
"#;
    let compiled = compile(
        &source(handler),
        &native_options("handler", EntryKind::Widget),
    )
    .expect("auto keeps compiling");
    assert_eq!(compiled.native.len(), 1, "{:?}", compiled.native);
    assert_eq!(compiled.native[0].function, "encode");
    assert!(
        compiled.native[0]
            .reason
            .contains("effect `serde_json::to_string_pretty`"),
        "{}",
        compiled.native[0].reason
    );
}

#[test]
fn a_local_binding_is_not_followed_as_a_crate_function() {
    let handler = r#"
fn tick() -> String {
    std::thread::sleep(std::time::Duration::from_millis(1));
    "crate".to_owned()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let tick = || "local".to_owned();
    let text = tick();
    Ok(vec![Op::log(text)])
}
"#;
    compile_strict(handler)
        .expect("the local closure shadows the crate function");
}

#[test]
fn a_binding_after_a_call_does_not_hide_the_crate_function() {
    let handler = r#"
fn tick() -> String {
    std::thread::sleep(std::time::Duration::from_millis(1));
    "crate".to_owned()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let text = tick();
    let tick = || "local".to_owned();
    let _ = tick();
    Ok(vec![Op::log(text)])
}
"#;
    let error =
        compile_strict(handler).expect_err("earlier call keeps its effect");
    assert!(error.contains("effect `std::thread::sleep`"), "{error}");
}

#[test]
fn turbofish_calls_reach_the_effect_classifier() {
    let handler = r#"
fn tick(_value: u8) {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    tick::<u8>(1u8);
    Ok(Vec::new())
}
"#;
    let error = compile_strict(handler).expect_err("turbofish effect");
    assert!(error.contains("effect `std::thread::sleep`"), "{error}");
}

#[test]
fn match_guards_reach_the_effect_classifier() {
    let handler = r#"
fn tick() -> bool {
    std::thread::sleep(std::time::Duration::from_millis(1));
    true
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    match 1i64 {
        _ if tick() => {}
        _ => {}
    }
    Ok(Vec::new())
}
"#;
    let error = compile_strict(handler).expect_err("guard effect");
    assert!(error.contains("effect `std::thread::sleep`"), "{error}");
}

#[test]
fn a_binding_in_a_nested_block_does_not_hide_a_later_crate_call() {
    let handler = r#"
fn tick() {
    std::thread::sleep(std::time::Duration::from_millis(1));
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    match 1i64 {
        _ => {
            let tick = 1i64;
            let _ = tick;
        }
    }
    tick();
    Ok(Vec::new())
}
"#;
    let error =
        compile_strict(handler).expect_err("later call keeps its effect");
    assert!(error.contains("effect `std::thread::sleep`"), "{error}");
}
