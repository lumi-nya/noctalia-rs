use super::*;

fn temp_dir(label: &str) -> Result<PathBuf, BoxError> {
    Ok(tempfile::Builder::new()
        .prefix(&format!("noctalia-build-{label}-"))
        .tempdir()?
        .keep())
}
use proptest::prelude::*;
use std::time::{Duration, UNIX_EPOCH};

#[test]
fn generate_to_reads_noctalia_toml() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build")?;
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\nhandler = \"tick\"\n",
    )?;

    generate_to(&dir.join("noctalia.toml"), &dir)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(generated.contains("MetaBuilder::new()"));
    assert!(generated.contains("env!(\"CARGO_PKG_VERSION\")"));
    assert!(generated.contains("Entry::configured"));
    assert!(generated.contains("tick"));
    Ok(())
}

#[test]
fn generate_to_copies_only_declared_files() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build-assets")?;
    fs::create_dir_all(dir.join("icons"))?;
    fs::create_dir_all(dir.join("lib"))?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\nassets = [\"icons/clock.svg\"]\nluau_sources = [\"lib/util.luau\"]\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\n",
    )?;
    fs::write(dir.join("icons/clock.svg"), "<svg />")?;
    fs::write(dir.join("lib/util.luau"), "return {}")?;
    fs::write(dir.join("service.luau"), "return {}")?;
    fs::write(dir.join("src/main.rs"), "fn main() {}")?;
    fs::write(dir.join("README.md"), "readme")?;

    generate_to(&dir.join("noctalia.toml"), &dir)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let has_asset = dir.join("assets/icons/clock.svg").exists();
    let has_service = dir.join("luau/service.luau").exists();
    let has_util = dir.join("luau/lib/util.luau").exists();
    let leaked_source = dir.join("assets/src/main.rs").exists();
    let leaked_readme = dir.join("assets/README.md").exists();
    fs::remove_dir_all(&dir)?;

    assert!(has_asset);
    assert!(has_service);
    assert!(has_util);
    assert!(!leaked_source);
    assert!(!leaked_readme);
    assert!(generated.contains("plugin.asset(\"icons/clock.svg\""));
    assert!(generated.contains("\"lib/util.luau\""));
    assert!(generated.contains("\"service.luau\""));
    assert!(!generated.contains("src/main.rs"));
    assert!(!generated.contains("README.md"));
    Ok(())
}

#[cfg(unix)]
#[test]
fn generate_to_keeps_an_executable_asset_mode() -> Result<(), BoxError> {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("noctalia-build-mode")?;
    fs::create_dir_all(dir.join("tools"))?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\nassets = [\"tools/run.sh\"]\n",
    )?;
    fs::write(dir.join("tools/run.sh"), "#!/bin/sh\n")?;
    fs::set_permissions(
        dir.join("tools/run.sh"),
        fs::Permissions::from_mode(0o755),
    )?;

    generate_with_report(
        &dir.join("noctalia.toml"),
        &dir,
        Some("strict"),
        false,
    )?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(
        generated.contains(
            "plugin.asset_with_mode(\"tools/run.sh\", include_bytes!"
        ),
        "{generated}"
    );
    assert!(generated.contains(", 493);"), "{generated}");
    Ok(())
}

#[test]
fn generate_to_rejects_reserved_assets() -> Result<(), BoxError> {
    for (index, path) in ["plugin.toml", "lib", "translations"]
        .into_iter()
        .enumerate()
    {
        let dir = temp_dir(&format!("noctalia-build-reserved--{index}"))?;
        fs::create_dir_all(&dir)?;
        fs::write(
            dir.join("noctalia.toml"),
            format!(
                "id = \"me/test\"\nname = \"Test\"\nassets = [\"{path}\"]\n"
            ),
        )?;

        let result = generate_to(&dir.join("noctalia.toml"), &dir);
        fs::remove_dir_all(&dir)?;

        assert!(result.is_err(), "{path} was accepted");
        assert!(
            result.err().is_some_and(|error| error
                .to_string()
                .contains("reserved asset")),
            "{path} was not rejected as reserved"
        );
    }
    Ok(())
}

#[test]
fn generate_to_normalizes_declared_paths() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build-paths")?;
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\nassets = [\"icons\\\\clock.svg\"]\nluau_sources = [\"lib\\\\util.luau\"]\n",
    )?;
    for (source, contents) in [
        (dir.join("icons/clock.svg"), "<svg />"),
        (dir.join("lib/util.luau"), "return {}"),
    ] {
        if let Some(parent) = source.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(source, contents)?;
    }

    generate_to(&dir.join("noctalia.toml"), &dir)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let asset_copied = dir.join("assets/icons/clock.svg").exists();
    let luau_copied = dir.join("luau/lib/util.luau").exists();
    fs::remove_dir_all(&dir)?;

    assert!(asset_copied);
    assert!(luau_copied);
    assert!(generated.contains("\"/assets/icons/clock.svg\""));
    assert!(generated.contains("plugin.asset(\"icons/clock.svg\""));
    assert!(generated.contains("\"/luau/lib/util.luau\""));
    assert!(!generated.contains("/luau/lib\\\\util.luau"));
    Ok(())
}

#[test]
fn generate_to_rejects_traversal_paths() -> Result<(), BoxError> {
    let cases = [
        ("assets", "..\\escape.svg"),
        ("assets", "icons/../../escape.svg"),
        ("luau_sources", "../escape.luau"),
        ("luau_sources", "..\\escape.luau"),
    ];
    for (index, (key, path)) in cases.into_iter().enumerate() {
        let dir = temp_dir(&format!("noctalia-build-traversal--{index}"))?;
        fs::create_dir_all(&dir)?;
        let toml_path = path.replace('\\', "\\\\");
        fs::write(
            dir.join("noctalia.toml"),
            format!(
                "id = \"me/test\"\nname = \"Test\"\n{key} = [\"{toml_path}\"]\n"
            ),
        )?;

        let result = generate_to(&dir.join("noctalia.toml"), &dir);
        fs::remove_dir_all(&dir)?;

        assert!(result.is_err(), "{key} {path} was accepted");
        assert!(
            result.err().is_some_and(|error| error
                .to_string()
                .contains("relative path")),
            "{key} {path} was not rejected as relative"
        );
    }
    Ok(())
}

const COMPILED_HANDLER: &str = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"hi\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n";

#[test]
fn generate_to_compiles_luau_entries() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build-luau")?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\nluau = \"src/handler.rs\"\n",
    )?;
    fs::write(dir.join("src/handler.rs"), COMPILED_HANDLER)?;

    generate_with_report(&dir.join("noctalia.toml"), &dir, None, false)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(generated.contains(
            "pub const LUAU_WIDGET: &str = include_str!(concat!(env!(\"OUT_DIR\"), \"/luau/widget.luau\"));"
        ));
    assert!(generated.contains(".with_luau(LUAU_WIDGET)"));
    assert!(!generated.contains("src/handler.rs"));
    Ok(())
}

#[test]
fn generate_to_renders_luau_compile_errors() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build-luau-error")?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\ncompile = \"strict\"\n\n[[widget]]\nid = \"widget\"\nhandler = \"handler\"\nluau = \"src/handler.rs\"\n",
    )?;
    fs::write(
        dir.join("src/handler.rs"),
        "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    Ok(vec![Op::Nope])\n}\n",
    )?;

    let result =
        generate_with_report(&dir.join("noctalia.toml"), &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("compile error").to_string();
    assert!(message.contains("src/handler.rs:4:"), "{message}");
    assert!(message.contains("op `Nope` is not supported"), "{message}");
    Ok(())
}

#[test]
fn generate_to_rejects_traversal_luau_paths() -> Result<(), BoxError> {
    let dir = temp_dir("noctalia-build-luau-path")?;
    fs::create_dir_all(&dir)?;
    fs::write(
        dir.join("noctalia.toml"),
        "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nhandler = \"handler\"\nluau = \"../escape.rs\"\n",
    )?;

    let result = generate_to(&dir.join("noctalia.toml"), &dir);
    fs::remove_dir_all(&dir)?;

    assert!(
        result
            .err()
            .is_some_and(|error| error.to_string().contains("relative path")),
        "luau path was not rejected"
    );
    Ok(())
}

const UNTRANSLATABLE_HANDLER: &str = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    Ok(vec![Op::Nope])\n}\n";

const DISCOVERED_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";

fn compile_fixture(
    label: &str,
    manifest: &str,
    source: &str,
) -> Result<(PathBuf, PathBuf), BoxError> {
    let dir = temp_dir(&format!("noctalia-build-{label}"))?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(dir.join("noctalia.toml"), manifest)?;
    fs::write(dir.join("src/main.rs"), source)?;
    Ok((dir.join("noctalia.toml"), dir))
}

fn boundary_report(dir: &Path) -> Result<serde_json::Value, BoxError> {
    let path = dir.join("noctalia-boundary-report.json");
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

fn first_entry(report: &serde_json::Value) -> &serde_json::Value {
    report
        .get("entries")
        .and_then(serde_json::Value::as_array)
        .and_then(|entries| entries.first())
        .expect("one entry")
}
#[test]
fn a_staged_source_cannot_replace_a_compiled_script() -> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\nluau_sources = [\"widget.luau\"]\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
    let (manifest, dir) =
        compile_fixture("staged-over-compiled", manifest, COMPILED_HANDLER)?;
    fs::write(dir.join("widget.luau"), "return {}\n")?;
    let result = generate_with_report(&manifest, &dir, None, false);
    let generated = fs::read_to_string(dir.join("luau/widget.luau")).ok();
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("overlap").to_string();
    assert!(
        message.contains("luau_sources lists `widget.luau`"),
        "{message}"
    );
    assert!(generated.is_some_and(|text| text.contains("barWidget.setText")));
    Ok(())
}

#[test]
fn boundary_report_measures_the_file_staging_copies() -> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\ncompile = \"off\"\n\n[[widget]]\nid = \"widget.luau\"\n";
    let (manifest, dir) =
        compile_fixture("report-slash-script", manifest, COMPILED_HANDLER)?;
    fs::write(dir.join("widget.luau"), "return {}\n")?;
    generate_with_report(&manifest, &dir, None, true)?;
    let report = boundary_report(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert_eq!(
        first_entry(&report).get("generated_bytes"),
        Some(&serde_json::json!(10))
    );
    Ok(())
}

#[test]
fn a_build_without_reporting_removes_the_previous_report()
-> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "report-cleared",
        DISCOVERED_MANIFEST,
        COMPILED_HANDLER,
    )?;
    generate_with_report(&manifest, &dir, None, true)?;
    let written = dir.join("noctalia-boundary-report.json").exists();
    generate_with_report(&manifest, &dir, None, false)?;
    let cleared = dir.join("noctalia-boundary-report.json").exists();
    fs::remove_dir_all(&dir)?;

    assert!(written);
    assert!(!cleared);
    Ok(())
}

const DERIVED_CONFIG_WITHOUT_SETTING: &str = "use noctalia_rs::{Config, Context, Op, Result};\n\n#[derive(Config)]\nstruct Settings {\n    #[config(key = \"missing\", default = \"Hello\")]\n    message: String,\n}\n\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let settings = Settings::from_ctx(ctx);\n    Ok(vec![Op::log(settings.message)])\n}\n";

#[test]
fn generate_without_a_handler_skips_derived_config_validation()
-> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\n";
    let (manifest, dir) = compile_fixture(
        "script-only-config",
        manifest,
        DERIVED_CONFIG_WITHOUT_SETTING,
    )?;
    fs::write(dir.join("widget.luau"), "function render() end\n")?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let generated = dir.join("generated.rs").exists();
    fs::remove_dir_all(&dir)?;

    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(generated);
    Ok(())
}

#[test]
fn generate_with_a_handler_still_validates_derived_config()
-> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "handler-config",
        DISCOVERED_MANIFEST,
        DERIVED_CONFIG_WITHOUT_SETTING,
    )?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("undeclared config key").to_string();
    assert!(message.contains("src/main.rs:"), "{message}");
    assert!(message.contains("is not declared"), "{message}");
    Ok(())
}

#[test]
fn generate_with_auto_compiles_discovered_handler() -> Result<(), BoxError> {
    let (manifest, dir) =
        compile_fixture("auto", DISCOVERED_MANIFEST, COMPILED_HANDLER)?;
    let warnings = generate_with_report(&manifest, &dir, None, true)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    let report = boundary_report(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(generated.contains(".with_luau(LUAU_WIDGET)"));
    assert!(script.contains("barWidget.setText"));
    assert!(warnings.is_empty());
    assert!(!generated.contains("compile ="));
    assert!(!generated.contains("luau ="));
    assert_eq!(report.get("mode"), Some(&serde_json::json!("auto")));
    let entry = first_entry(&report);
    assert_eq!(entry.get("id"), Some(&serde_json::json!("widget")));
    assert_eq!(entry.get("compiled"), Some(&serde_json::json!(true)));
    assert!(
        entry
            .get("compiled_functions")
            .and_then(serde_json::Value::as_u64)
            .is_some_and(|value| value > 0)
    );
    assert_eq!(
        entry.get("generated_bytes"),
        Some(&serde_json::json!(script.len()))
    );
    Ok(())
}

#[test]
fn generate_with_auto_routes_through_hir_frontend() -> Result<(), BoxError> {
    let handler = "use noctalia_rs::{Context, Op, Result};\n\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {\n    let x = 7i64;\n    let ref y = x;\n    Ok(vec![Op::log(format!(\"{}\", y))])\n}\n";
    let (manifest, dir) =
        compile_fixture("auto-hir", DISCOVERED_MANIFEST, handler)?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;

    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(
        script.contains("x__1"),
        "auto build must run the Hir names pass, which renames bindings: {script}"
    );
    Ok(())
}

#[test]
fn generate_with_auto_falls_back_to_bridge() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "auto-fallback",
        DISCOVERED_MANIFEST,
        UNTRANSLATABLE_HANDLER,
    )?;
    let warnings = generate_with_report(&manifest, &dir, None, true)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let report = boundary_report(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(generated.contains("Entry::configured"));
    assert!(!generated.contains(".with_luau("));
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(warnings[0].contains("widget"), "{}", warnings[0]);
    assert!(warnings[0].contains("src/main.rs:4:"), "{}", warnings[0]);
    assert!(
        warnings[0].contains("op `Nope` is not supported"),
        "{}",
        warnings[0]
    );
    assert_eq!(
        first_entry(&report).get("compiled"),
        Some(&serde_json::json!(false))
    );
    Ok(())
}

#[test]
fn generate_with_strict_rejects_untranslatable_handler() -> Result<(), BoxError>
{
    let manifest_text = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("strict", &manifest_text, UNTRANSLATABLE_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    let generated = dir.join("generated.rs").exists();
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("compile error").to_string();
    assert!(message.contains("widget"), "{message}");
    assert!(message.contains("src/main.rs:4:"), "{message}");
    assert!(message.contains("op `Nope` is not supported"), "{message}");
    assert!(!generated);
    Ok(())
}

#[test]
fn generate_with_strict_rejects_entries_without_handler() -> Result<(), BoxError>
{
    let manifest = "id = \"me/test\"\nname = \"Test\"\ncompile = \"strict\"\n\n[[service]]\nid = \"service\"\nentry = \"service.luau\"\n";
    let (manifest, dir) =
        compile_fixture("strict-no-handler", manifest, COMPILED_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("strict error").to_string();
    assert!(message.contains("service"), "{message}");
    assert!(
        message.contains("noctalia.toml:1:1: no handler to compile"),
        "{message}"
    );
    Ok(())
}

#[test]
fn generate_with_strict_uses_the_config_table_for_derived_fields()
-> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"message\"\ntype = \"string\"\nlabel_key = \"settings.message.label\"\ndefault = \"Hello\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
    let source = r#"
use noctalia_rs::{Config, Context, Op, Result};

#[derive(Config)]
struct Settings {
    #[config(key = "message", default = "Hello")]
    message: String,
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let settings = Settings::from_ctx(ctx);
    Ok(vec![Op::log(settings.message)])
}
"#;
    let (manifest, dir) =
        compile_fixture("strict-derived-config", manifest, source)?;
    let _warnings =
        generate_with_report(&manifest, &dir, Some("strict"), false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;

    assert!(script.contains("local CONFIG = {"), "{script}");
    assert!(script.contains("CONFIG[\"message\"]"), "{script}");
    assert!(script.contains("message = \"Hello\""), "{script}");
    Ok(())
}

#[test]
fn generate_with_off_skips_compiler() -> Result<(), BoxError> {
    let manifest_text = format!("compile = \"off\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("off", &manifest_text, COMPILED_HANDLER)?;
    let warnings = generate_with_report(&manifest, &dir, None, true)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let script = dir.join("luau/widget.luau").exists();
    let report = boundary_report(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(!generated.contains(".with_luau("));
    assert!(!script);
    assert!(warnings.is_empty());
    assert_eq!(report.get("mode"), Some(&serde_json::json!("off")));
    assert_eq!(
        first_entry(&report).get("compiled"),
        Some(&serde_json::json!(false))
    );
    Ok(())
}

#[test]
fn generate_with_env_override_wins_over_manifest() -> Result<(), BoxError> {
    let manifest_text = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("env-off", &manifest_text, UNTRANSLATABLE_HANDLER)?;
    let warnings = generate_with_report(&manifest, &dir, Some("off"), false)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(!generated.contains(".with_luau("));
    assert!(warnings.is_empty());
    Ok(())
}

#[test]
fn crate_modules_resolves_children_of_a_path_loaded_module()
-> Result<(), BoxError> {
    let dir = temp_dir("noctalia-path-child")?;
    fs::create_dir_all(dir.join("src/custom"))?;
    fs::write(
        dir.join("src/main.rs"),
        "#[path = \"custom/thing.rs\"]\nmod handlers;\nfn main() {}\n",
    )?;
    fs::write(dir.join("src/custom/thing.rs"), "mod child;\n")?;
    fs::write(dir.join("src/custom/child.rs"), "pub const X: u32 = 1;\n")?;

    let modules = crate_modules(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(modules.iter().any(|item| item.module == "handlers"));
    assert!(modules.iter().any(|item| item.module == "handlers::child"
        && item.file.ends_with("child.rs")));
    Ok(())
}

#[test]
fn crate_modules_resolves_path_relative_to_the_declaring_file()
-> Result<(), BoxError> {
    let dir = temp_dir("noctalia-module-path")?;
    fs::create_dir_all(dir.join("src"))?;
    fs::write(dir.join("src/main.rs"), "mod panel;\nfn main() {}\n")?;
    fs::write(
        dir.join("src/panel.rs"),
        "#[path = \"panel_config.rs\"]\nmod panel_config;\n",
    )?;
    fs::write(dir.join("src/panel_config.rs"), "pub const GAP: u32 = 4;\n")?;

    let modules = crate_modules(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(modules.iter().any(|item| item.module == "panel"));
    assert!(
        modules
            .iter()
            .any(|item| item.module == "panel::panel_config"
                && item.file.ends_with("panel_config.rs"))
    );
    Ok(())
}

#[test]
fn generate_with_rejects_unknown_compile_modes() -> Result<(), BoxError> {
    let manifest_text = format!("compile = \"fast\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("bad-mode", &manifest_text, COMPILED_HANDLER)?;
    let manifest_error = generate_with_report(&manifest, &dir, None, false)
        .expect_err("invalid manifest mode")
        .to_string();
    let env_error = generate_with_report(&manifest, &dir, Some("fast"), false)
        .expect_err("invalid env mode")
        .to_string();
    fs::remove_dir_all(&dir)?;

    assert!(
        manifest_error.contains("compile must be"),
        "{manifest_error}"
    );
    assert!(
        env_error.contains("NOCTALIA_RS_COMPILE must be"),
        "{env_error}"
    );
    Ok(())
}

const NATIVE_RESULT_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

fn fetch_prs(limit: usize) -> Result<Vec<String>> {
    let text = std::fs::read_link("/tmp/x")?.to_string_lossy().into_owned();
    Ok(vec![format!("{limit} {text}")])
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let rows = fetch_prs(5)?;
    Ok(vec![Op::log(rows.join(","))])
}
"#;

const LUAU_NATIVE_SOURCE: &str = "use noctalia_rs::{Context, Op, Result};\n\n#[luau]\nfn fetch_prs() -> Result<Vec<String>> {\n    let text = std::fs::read_link(\"/tmp/x\")?.to_string_lossy().into_owned();\n    Ok(vec![text])\n}\n\nfn handler(_ctx: &Context) -> Result<Vec<Op>> {\n    let rows = fetch_prs()?;\n    Ok(vec![Op::log(rows.join(\",\"))])\n}\n";

const NATIVE_CONTEXT_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"message\"\ntype = \"string\"\nlabel_key = \"settings.message.label\"\ndefault = \"hi\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";

const NATIVE_CONTEXT_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

fn describe(ctx: &Context) -> Result<String> {
    let text = std::fs::read_link("/tmp/x")?.to_string_lossy().into_owned();
    Ok(format!("{}:{text}", ctx.event))
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(describe(ctx)?)])
}
"#;

const PLAIN_NATIVE_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result};

#[native]
fn now() -> i64 {
    1
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let value = now();
    Ok(vec![Op::log(format!("{value}"))])
}
"#;

#[test]
fn generate_with_auto_emits_native_dispatch() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "native-auto",
        DISCOVERED_MANIFEST,
        NATIVE_RESULT_SOURCE,
    )?;
    let warnings = generate_with_report(&manifest, &dir, None, true)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    let native = fs::read_to_string(dir.join("native.rs"))?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let report = boundary_report(&dir)?;
    fs::remove_dir_all(&dir)?;

    assert!(script.contains("__native.call("), "{script}");
    assert!(native.contains("\"main::fetch_prs\" => {"), "{native}");
    assert!(native.contains("serde::de::DeserializeOwned"), "{native}");
    assert!(
        native.contains("match crate::fetch_prs(__p_limit)"),
        "{native}"
    );
    assert!(
        generated
            .contains("include!(concat!(env!(\"OUT_DIR\"), \"/native.rs\"));"),
        "{generated}"
    );
    assert!(
        generated.contains(".with_native(__noctalia_native::dispatch)"),
        "{generated}"
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with(
            "entry widget: native `main::fetch_prs` (cache 0 ms): "
        ),
        "{}",
        warnings[0]
    );
    let entry = first_entry(&report);
    assert_eq!(entry.get("native_functions"), Some(&serde_json::json!(1)));
    assert_eq!(
        entry
            .get("helper_calls_per_event")
            .and_then(serde_json::Value::as_object)
            .and_then(|calls| calls.get("render")),
        Some(&serde_json::json!(1))
    );
    Ok(())
}

#[test]
fn generate_with_strict_rejects_native_functions() -> Result<(), BoxError> {
    let manifest = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("native-strict", &manifest, NATIVE_RESULT_SOURCE)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    let native_exists = dir.join("native.rs").exists();
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("strict rejects native").to_string();
    assert!(message.contains("src/main.rs:"), "{message}");
    assert!(!native_exists);
    Ok(())
}

#[test]
fn generate_with_fatal_luau_native_fails_auto() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "native-luau",
        DISCOVERED_MANIFEST,
        LUAU_NATIVE_SOURCE,
    )?;
    let result = generate_with_report(&manifest, &dir, None, false);
    let native_exists = dir.join("native.rs").exists();
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("`#[luau]` is fatal").to_string();
    assert!(message.contains("#[luau]"), "{message}");
    assert!(message.contains("src/main.rs:"), "{message}");
    assert!(!native_exists);
    Ok(())
}

#[test]
fn generate_with_fully_compiled_entry_stays_silent() -> Result<(), BoxError> {
    let (manifest, dir) =
        compile_fixture("native-none", DISCOVERED_MANIFEST, COMPILED_HANDLER)?;
    fs::write(dir.join("native.rs"), "stale")?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    let native_exists = dir.join("native.rs").exists();
    fs::remove_dir_all(&dir)?;

    assert!(warnings.is_empty(), "{warnings:?}");
    assert!(!native_exists);
    assert!(!generated.contains("native.rs"), "{generated}");
    assert!(!generated.contains(".with_native("), "{generated}");
    Ok(())
}

#[test]
fn generate_with_plain_native_uses_direct_value() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "native-plain",
        DISCOVERED_MANIFEST,
        PLAIN_NATIVE_SOURCE,
    )?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let native = fs::read_to_string(dir.join("native.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(
        native.contains("serde_json::to_value(crate::now())"),
        "{native}"
    );
    assert!(!native.contains("match crate::now("), "{native}");
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    Ok(())
}

#[test]
fn generate_with_native_context_builds_the_snapshot() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "native-context",
        NATIVE_CONTEXT_MANIFEST,
        NATIVE_CONTEXT_SOURCE,
    )?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let native = fs::read_to_string(dir.join("native.rs"))?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;

    assert!(
        native.contains("context: Option<&noctalia_rs::Context>,"),
        "{native}"
    );
    assert!(
        native.contains("let __handler_context = __noctalia_context.ok_or("),
        "{native}"
    );
    assert!(
        native.contains("crate::describe(__handler_context)"),
        "{native}"
    );
    assert!(script.contains("CONFIG_KEYS = { \"message\" }"), "{script}");
    assert!(
        script.contains("__native.call(\"main::describe\", {}, 0, true, true)"),
        "{script}"
    );
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    Ok(())
}

const NATIVE_PATH_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result, native};

#[native]
fn inspect(path: Option<&Path>) -> bool {
    path.is_none()
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    let missing = inspect(None);
    Ok(vec![Op::log(format!("{missing}"))])
}
"#;

const NATIVE_ENTRY_SETTINGS_MANIFEST: &str = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"shared\"\ntype = \"string\"\nlabel_key = \"settings.shared.label\"\ndefault = \"s\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n\n[[widget.setting]]\nkey = \"own\"\ntype = \"string\"\nlabel_key = \"settings.own.label\"\ndefault = \"o\"\n\n[[panel]]\nid = \"panel\"\nentry = \"panel.luau\"\nhandler = \"handler\"\n\n[[panel.setting]]\nkey = \"other\"\ntype = \"string\"\nlabel_key = \"settings.other.label\"\ndefault = \"x\"\n";

const NATIVE_ENTRY_SETTINGS_SOURCE: &str = r#"use noctalia_rs::{Context, Op, Result, native};

#[native]
fn describe(ctx: &Context) -> String {
    ctx.entry.clone()
}

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    Ok(vec![Op::log(describe(ctx))])
}
"#;

#[test]
fn generate_with_native_path_parameters_import_pathbuf() -> Result<(), BoxError>
{
    let (manifest, dir) = compile_fixture(
        "native-path",
        DISCOVERED_MANIFEST,
        NATIVE_PATH_SOURCE,
    )?;
    let _warnings = generate_with_report(&manifest, &dir, None, false)?;
    let native = fs::read_to_string(dir.join("native.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(
        native.contains("let __p_path: Option<PathBuf> ="),
        "{native}"
    );
    assert!(
        native.contains("crate::inspect(__p_path.as_deref())"),
        "{native}"
    );
    Ok(())
}

#[test]
fn generate_with_native_context_uses_only_entry_settings()
-> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "native-entry-settings",
        NATIVE_ENTRY_SETTINGS_MANIFEST,
        NATIVE_ENTRY_SETTINGS_SOURCE,
    )?;
    let _warnings = generate_with_report(&manifest, &dir, None, false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;

    assert!(
        script.contains("CONFIG_KEYS = { \"shared\", \"own\" }"),
        "{script}"
    );
    assert!(!script.contains("\"other\""), "{script}");
    Ok(())
}

#[test]
fn write_if_changed_skips_equal_bytes_and_updates_changed_bytes()
-> Result<(), BoxError> {
    let dir = temp_dir("noctalia-write")?;
    fs::create_dir_all(&dir)?;
    let path = dir.join("generated.rs");
    write_if_changed(&path, b"first")?;
    let older = UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    fs::File::open(&path)?.set_modified(older)?;
    write_if_changed(&path, b"first")?;
    let modified = fs::metadata(&path)?.modified()?;
    let same = fs::read(&path)?;
    write_if_changed(&path, b"second")?;
    let updated = fs::read(&path)?;
    fs::remove_dir_all(&dir)?;

    assert_eq!(modified, older);
    assert_eq!(same, b"first");
    assert_eq!(updated.as_slice(), b"second");
    Ok(())
}

#[cfg(unix)]
#[test]
fn copy_if_changed_preserves_source_permissions() -> Result<(), BoxError> {
    use std::os::unix::fs::PermissionsExt;
    let dir = temp_dir("noctalia-copy")?;
    fs::create_dir_all(&dir)?;
    let source = dir.join("source.txt");
    let target = dir.join("target.txt");
    fs::write(&source, b"asset")?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
    copy_if_changed(&source, &target)?;
    let first = fs::metadata(&target)?.permissions().mode() & 0o777;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o400))?;
    copy_if_changed(&source, &target)?;
    let second = fs::metadata(&target)?.permissions().mode() & 0o777;
    let bytes = fs::read(&target)?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o600))?;
    fs::write(&source, b"changed")?;
    fs::set_permissions(&source, fs::Permissions::from_mode(0o400))?;
    copy_if_changed(&source, &target)?;
    let third = fs::metadata(&target)?.permissions().mode() & 0o777;
    let changed = fs::read(&target)?;
    fs::remove_dir_all(&dir)?;

    assert_eq!(first, 0o600);
    assert_eq!(second, 0o400);
    assert_eq!(third, 0o400);
    assert_eq!(bytes.as_slice(), b"asset");
    assert_eq!(changed.as_slice(), b"changed");
    Ok(())
}

// The staged script name always ends in one .luau suffix and staging
// the staged name again changes nothing.
proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    #[test]
    fn script_file_is_idempotent_with_one_suffix(
        name in "[a-zA-Z0-9_.-]{0,20}",
    ) {
        let once = script_file(&name);
        prop_assert!(once.to_ascii_lowercase().ends_with(".luau"));
        prop_assert_eq!(script_file(&once), once);
    }

    #[test]
    fn safe_relative_path_never_escapes(
        path in "[a-zA-Z0-9_./\\\\-]{0,24}",
    ) {
        match safe_relative_path(&path, "test") {
            Ok(found) => {
                prop_assert!(found.is_relative());
                prop_assert!(found.components().all(|part| matches!(
                    part,
                    std::path::Component::Normal(_)
                )));
            }
            Err(_) => {
                // Rejection is always safe. Acceptance above is the
                // containment half of the property.
            }
        }
    }
}
#[test]
fn a_staged_source_cannot_replace_a_dot_slash_compiled_entry()
-> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\nluau_sources = [\"widget.luau\"]\n\n[[widget]]\nid = \"widget\"\nentry = \"./widget\"\nhandler = \"handler\"\n";
    let (manifest, dir) =
        compile_fixture("staged-dot-slash", manifest, COMPILED_HANDLER)?;
    fs::write(dir.join("widget.luau"), "return {}\n")?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("overlap").to_string();
    assert!(
        message.contains("luau_sources lists `widget.luau`"),
        "{message}"
    );
    Ok(())
}

#[test]
fn unknown_entry_kinds_are_rejected() -> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[bogus]]\nid = \"x\"\nentry = \"x.luau\"\nhandler = \"handler\"\n";
    let (manifest, dir) =
        compile_fixture("unknown-kind", manifest, COMPILED_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("unknown kind").to_string();
    assert!(message.contains("unknown entry kind `bogus`"), "{message}");
    Ok(())
}

#[test]
fn duplicate_entry_ids_are_rejected() -> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"dup\"\nentry = \"a.luau\"\n\n[[widget]]\nid = \"dup\"\nentry = \"b.luau\"\n";
    let (manifest, dir) =
        compile_fixture("dup-ids", manifest, COMPILED_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("duplicate id").to_string();
    assert!(message.contains("duplicate entry id `dup`"), "{message}");
    Ok(())
}

#[test]
fn non_finite_setting_defaults_are_rejected() -> Result<(), BoxError> {
    let manifest = "id = \"me/test\"\nname = \"Test\"\n\n[[setting]]\nkey = \"level\"\ntype = \"double\"\nlabel_key = \"settings.level.label\"\ndefault = inf\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"handler\"\n";
    let (manifest, dir) =
        compile_fixture("inf-default", manifest, COMPILED_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("inf default").to_string();
    assert!(message.contains("finite"), "{message}");
    Ok(())
}

#[test]
fn a_cfg_disabled_handler_does_not_win_over_the_submodule_one()
-> Result<(), BoxError> {
    let disabled = "use noctalia_rs::{Context, Op, Result};\n\n#[cfg(any())]\nfn handler(ctx: &Context) -> Result<Vec<Op>> {\n    let _ = ctx;\n    Ok(vec![Op::BarText { text: \"CFG_DISABLED\".to_owned() }])\n}\n\nmod sub;\npub use sub::handler;\n";
    let (manifest, dir) =
        compile_fixture("cfg-handler", DISCOVERED_MANIFEST, disabled)?;
    fs::write(
        dir.join("src/sub.rs"),
        "use noctalia_rs::{Context, Op, Result};\n\npub fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"REAL_SUB\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n",
    )?;
    let warnings = generate_with_report(&manifest, &dir, None, false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;

    assert!(script.contains("REAL_SUB"), "{script}");
    assert!(!script.contains("CFG_DISABLED"), "{script}");
    assert!(warnings.is_empty(), "{warnings:?}");
    Ok(())
}

#[test]
fn an_aliased_handler_in_lib_behind_a_main_shim_generates()
-> Result<(), BoxError> {
    let manifest_text = "id = \"me/test\"\nname = \"Test\"\n\n[[widget]]\nid = \"widget\"\nentry = \"widget.luau\"\nhandler = \"service_handler\"\n";
    let (manifest, dir) =
        compile_fixture("alias-handler", manifest_text, "fn main() {}\n")?;
    fs::write(
        dir.join("src/lib.rs"),
        "mod service;\nuse service::handler as service_handler;\n",
    )?;
    fs::write(
        dir.join("src/service.rs"),
        "use noctalia_rs::{Context, Op, Result};\n\npub fn handler(ctx: &Context) -> Result<Vec<Op>> {\n    if ctx.event == \"render\" {\n        Ok(vec![Op::BarText { text: \"ALIAS_OK\".to_owned() }])\n    } else {\n        Ok(Vec::new())\n    }\n}\n",
    )?;
    generate_with_report(&manifest, &dir, None, false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;
    assert!(script.contains("ALIAS_OK"), "{script}");
    Ok(())
}

#[test]
fn a_cfg_test_module_file_does_not_block_generation() -> Result<(), BoxError> {
    let manifest = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
    let source = format!("{COMPILED_HANDLER}\n#[cfg(test)]\nmod tests;\n");
    let (manifest, dir) =
        compile_fixture("cfg-test-module", &manifest, &source)?;
    fs::write(
        dir.join("src/tests.rs"),
        "pub fn parts(_value: noctalia_rs::Parts) {}\n",
    )?;
    generate_with_report(&manifest, &dir, None, false)?;
    let script = fs::read_to_string(dir.join("luau/widget.luau"))?;
    fs::remove_dir_all(&dir)?;
    assert!(script.contains("hi"), "{script}");
    Ok(())
}

#[test]
fn two_handlers_binding_the_same_name_still_error() -> Result<(), BoxError> {
    let two_fns = format!("{COMPILED_HANDLER}\n{COMPILED_HANDLER}");
    let (manifest, dir) =
        compile_fixture("two-handlers", DISCOVERED_MANIFEST, &two_fns)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;
    let message = result.expect_err("two handlers").to_string();
    assert!(message.contains("multiple `handler` handlers"), "{message}");

    let aliased = format!("use sub::handler as handler;\n{COMPILED_HANDLER}");
    let (manifest, dir) =
        compile_fixture("fn-and-alias-handler", DISCOVERED_MANIFEST, &aliased)?;
    fs::write(dir.join("src/sub.rs"), COMPILED_HANDLER)?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;
    let message = result.expect_err("fn plus alias").to_string();
    assert!(message.contains("multiple `handler` handlers"), "{message}");
    Ok(())
}

#[test]
fn inline_module_in_a_submodule_keeps_its_full_path() {
    let file = ModuleFile {
        module: "panel".to_owned(),
        file: PathBuf::from("src/panel.rs"),
        source: "pub mod inner {\n    pub fn handler() {}\n}\n".to_owned(),
    };
    let found = handler_module(&file, "handler").expect("lookup");
    assert_eq!(found.as_deref(), Some("panel::inner"));
}

#[test]
fn lib_handler_is_found_when_main_also_exists() -> Result<(), BoxError> {
    let (manifest, dir) =
        compile_fixture("main-and-lib", DISCOVERED_MANIFEST, "fn main() {}\n")?;
    fs::write(dir.join("src/lib.rs"), COMPILED_HANDLER)?;
    generate_with_report(&manifest, &dir, None, false)?;
    let generated = fs::read_to_string(dir.join("generated.rs"))?;
    fs::remove_dir_all(&dir)?;

    assert!(generated.contains(".with_luau(LUAU_WIDGET)"), "{generated}");
    Ok(())
}

#[test]
fn strict_translations_reject_case_colliding_files() -> Result<(), BoxError> {
    let manifest_text = format!("compile = \"strict\"\n{DISCOVERED_MANIFEST}");
    let (manifest, dir) =
        compile_fixture("translation-case", &manifest_text, COMPILED_HANDLER)?;
    fs::create_dir_all(dir.join("translations"))?;
    fs::write(dir.join("translations/en.json"), "{\"a\":\"lower\"}")?;
    fs::write(dir.join("translations/en.JSON"), "{\"a\":\"upper\"}")?;
    let result = generate_with_report(&manifest, &dir, None, false);
    fs::remove_dir_all(&dir)?;

    let message = result.expect_err("duplicate language").to_string();
    assert!(
        message.contains("duplicate translation language `en`"),
        "{message}"
    );
    Ok(())
}

#[test]
fn qualify_types_ignores_quotes_inside_comments() {
    let qualified = qualify_types("let x = 1; /* \" */\nSetting::double()");
    assert!(qualified.contains("/* \" */"), "{qualified}");
    assert!(qualified.contains("noctalia_rs::Setting::"), "{qualified}");
}

#[test]
fn resolve_includes_skips_comments_and_tolerates_spacing()
-> Result<(), BoxError> {
    let (manifest, dir) =
        compile_fixture("include-scan", DISCOVERED_MANIFEST, COMPILED_HANDLER)?;
    let file = dir.join("src/main.rs");
    fs::write(dir.join("src/data.txt"), "DATA")?;
    let source = "// include_str!(\"nope.txt\")\nfn f() { include_str! (\"data.txt\") }\n";
    let resolved = resolve_includes(source, &file)?;
    fs::remove_dir_all(&dir)?;

    assert!(resolved.contains("DATA"), "{resolved}");
    assert!(
        resolved.contains("include_str!(\"nope.txt\")"),
        "{resolved}"
    );
    let _ = manifest;
    Ok(())
}

#[test]
fn staging_trees_are_pruned_on_regenerate() -> Result<(), BoxError> {
    let (manifest, dir) = compile_fixture(
        "prune-staging",
        DISCOVERED_MANIFEST,
        COMPILED_HANDLER,
    )?;
    let out_dir = dir.join("out");
    fs::create_dir_all(out_dir.join("luau"))?;
    fs::create_dir_all(out_dir.join("assets"))?;
    fs::write(out_dir.join("luau/stale.luau"), "stale")?;
    fs::write(out_dir.join("assets/stale.svg"), "stale")?;
    generate_with_report(&manifest, &out_dir, None, false)?;
    let stale_script = out_dir.join("luau/stale.luau").exists();
    let stale_asset = out_dir.join("assets/stale.svg").exists();
    fs::remove_dir_all(&dir)?;

    assert!(!stale_script);
    assert!(!stale_asset);
    Ok(())
}
