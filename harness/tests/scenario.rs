//! Scenario generation and static checks.

#![allow(clippy::excessive_nesting)]

use std::fs;

use noctalia_rs_harness::{check_dir, init};
use serde_json::json;

#[test]
fn init_splits_plugin_and_widget_settings() {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "me/example"
name = "Example"
version = "0.1.0"
plugin_api = 57

[[setting]]
key = "plugin_flag"
label_key = "settings.plugin_flag.label"
type = "bool"
default = true

[[widget]]
id = "bar"
entry = "bar.luau"

  [[widget.setting]]
  key = "show"
  label_key = "settings.show.label"
  type = "bool"
  default = false

[[service]]
id = "service"
entry = "service.luau"

[[panel]]
id = "panel"
entry = "panel.luau"

[[launcher_provider]]
id = "search"
entry = "search.luau"
prefix = "find"
glyph = "search"
"#,
    )
    .expect("manifest");

    let scenario = init(dir.path()).expect("scenario");

    assert_eq!(scenario.plugin_id, "me/example");
    assert_eq!(
        scenario.plugin_settings.get("plugin_flag"),
        Some(&toml::Value::Boolean(true))
    );
    assert_eq!(
        scenario.settings.get("show"),
        Some(&toml::Value::Boolean(false))
    );
    assert_eq!(scenario.bar.as_ref().expect("bar").center, vec!["bar"]);

    scenario
        .steps
        .iter()
        .find(|step| step.panel_open.as_deref() == Some("me/example:panel"))
        .expect("panel step");
    assert!(scenario.steps.iter().any(|step| step.wait == Some(800)));

    let launcher = scenario
        .steps
        .iter()
        .find(|step| step.panel_open.as_deref() == Some("launcher"))
        .expect("launcher step");
    assert_eq!(launcher.panel_open_context.as_deref(), Some("find"));
}

#[test]
fn check_accepts_a_complete_plugin() {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "me/example"
name = "Example"
version = "0.1.0"
plugin_api = 57

[[service]]
id = "service"
entry = "service.luau"

[[widget]]
id = "bar"
entry = "bar.luau"

  [[widget.setting]]
  key = "show"
  label_key = "settings.show.label"
  type = "bool"
  default = true
"#,
    )
    .expect("manifest");
    fs::write(dir.path().join("service.luau"), "").expect("service");
    fs::write(dir.path().join("bar.luau"), "").expect("bar");
    fs::create_dir_all(dir.path().join("lib")).expect("lib");
    fs::write(dir.path().join("lib/bridge.luau"), "").expect("bridge");
    fs::create_dir_all(dir.path().join("translations")).expect("translations");
    fs::write(
        dir.path().join("translations/en.json"),
        json!({ "settings": { "show": { "label": "Show" } } }).to_string(),
    )
    .expect("translations");

    let report = check_dir(dir.path(), None).expect("check");

    assert!(report.passed(), "{:?}", report.errors);
    assert_eq!(report.entries.len(), 2);
}

#[test]
fn check_rejects_a_missing_bridge() {
    let dir = tempfile::tempdir().expect("temp dir");
    fs::write(
        dir.path().join("plugin.toml"),
        r#"
id = "me/example"
name = "Example"
version = "0.1.0"
plugin_api = 57

[[service]]
id = "service"
entry = "service.luau"
"#,
    )
    .expect("manifest");
    fs::write(dir.path().join("service.luau"), "").expect("service");

    let report = check_dir(dir.path(), None).expect("check");

    assert!(!report.passed());
    assert!(
        report
            .errors
            .iter()
            .any(|error| error.contains("lib/bridge.luau")),
        "{:?}",
        report.errors
    );
}
