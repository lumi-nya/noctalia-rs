//! Scenario generation and static checks.

#![allow(clippy::excessive_nesting)]

use std::fs;

use noctalia_rs_harness::{Scenario, check_dir, init, json_contains};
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

[[widget]]
id = "second"
entry = "second.luau"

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
    assert_eq!(
        scenario.bar.as_ref().expect("bar").center,
        vec!["bar", "second"]
    );
    assert_eq!(scenario.bounds.timeout_ms, 30_000);
    assert_eq!(scenario.bounds.max_wait_ms, 15_000);
    assert!(
        scenario.steps.iter().any(|step| step.expect.is_some()),
        "init must write a raw-data check"
    );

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

fn load_steps(
    dir: &std::path::Path,
    bounds: &str,
    steps: &str,
) -> Result<Scenario, String> {
    let path = dir.join("scenario.json");
    fs::write(
        &path,
        format!(
            r#"{{"plugin": "./dist", "plugin_id": "me/example", "bounds": {bounds}, "steps": {steps}}}"#
        ),
    )
    .expect("scenario");
    Scenario::load(&path).map_err(|error| error.to_string())
}

#[test]
fn load_rejects_a_scenario_without_bounds() {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("scenario.json");
    fs::write(
        &path,
        r#"{"plugin": "./dist", "plugin_id": "me/example", "steps": [{"expect": {"run": "noctalia msg status", "json": {"barVisible": true}}}]}"#,
    )
    .expect("scenario");
    let error = Scenario::load(&path)
        .expect_err("missing bounds")
        .to_string();
    assert!(error.contains("bounds"), "{error}");
}

#[test]
fn load_rejects_a_scenario_without_a_raw_check() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"shot": "bar"}]"#,
    )
    .expect_err("screenshots only");
    assert!(error.contains("no expect step"), "{error}");
}

#[test]
fn load_rejects_an_expect_with_two_sources() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"expect": {"run": "noctalia msg status", "file": "timers.json", "equals": "ok"}}]"#,
    )
    .expect_err("two sources");
    assert!(error.contains("exactly one of run or file"), "{error}");
}

#[test]
fn load_rejects_an_expect_without_a_comparison() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"expect": {"file": "timers.json"}}]"#,
    )
    .expect_err("no comparison");
    assert!(error.contains("exactly one of equals"), "{error}");
}

#[test]
fn load_accepts_a_bounded_scenario_with_a_check() {
    let dir = tempfile::tempdir().expect("temp dir");
    let scenario = load_steps(
        dir.path(),
        r#"{"timeout_ms": 2000, "max_wait_ms": 1000}"#,
        r#"[{"expect": {"file": "timers.json", "json": {"timers": []}}}]"#,
    )
    .expect("valid scenario");
    assert_eq!(scenario.bounds.timeout_ms, 2000);
}

#[test]
fn json_contains_matches_extra_keys_and_requires_array_length() {
    let actual =
        json!({ "barVisible": true, "activePanelId": null, "extra": 1 });
    assert!(json_contains(&actual, &json!({ "barVisible": true })));
    assert!(json_contains(&actual, &json!({ "activePanelId": null })));
    assert!(!json_contains(&actual, &json!({ "panelOpen": false })));

    let timers = json!({ "timers": [{ "id": "tea", "seconds": 300 }] });
    assert!(json_contains(
        &timers,
        &json!({ "timers": [{ "seconds": 300 }] })
    ));
    assert!(!json_contains(&timers, &json!({ "timers": [] })));
    assert!(!json_contains(
        &timers,
        &json!({ "timers": [{ "seconds": 299 }] })
    ));
}

#[test]
fn load_rejects_a_step_with_two_actions() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"wait": 100, "shot": "bar"}, {"expect": {"file": "timers.json", "json": {"timers": []}}}]"#,
    )
    .expect_err("two actions");
    assert!(error.contains("step 1 runs 2 actions"), "{error}");
}

#[test]
fn load_accepts_gui_steps() {
    let dir = tempfile::tempdir().expect("temp dir");
    let scenario = load_steps(
        dir.path(),
        r#"{"timeout_ms": 5000, "max_wait_ms": 1000}"#,
        r#"[
            {"click": {"x": 640, "y": 31}},
            {"type": "5m"},
            {"key": "Return"},
            {"click": {"x": 787, "y": 375, "button": "right"}},
            {"expect": {"file": "timers.json", "contains": "5m"}}
        ]"#,
    )
    .expect("valid scenario");
    let click = scenario.steps[0].click.as_ref().expect("click");
    assert_eq!((click.x, click.y), (640, 31));
    assert_eq!(click.button(), "left");
    assert_eq!(scenario.steps[1].type_text.as_deref(), Some("5m"));
    assert_eq!(scenario.steps[2].key.as_deref(), Some("Return"));
    let right = scenario.steps[3].click.as_ref().expect("click");
    assert_eq!(right.button(), "right");
}

#[test]
fn load_rejects_a_click_with_an_unknown_button() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"click": {"x": 1, "y": 2, "button": "side"}}, {"expect": {"file": "timers.json", "contains": "x"}}]"#,
    )
    .expect_err("unknown button");
    assert!(error.contains("is not left, right, or middle"), "{error}");
}

#[test]
fn load_rejects_empty_text_and_a_bad_key_name() {
    let dir = tempfile::tempdir().expect("temp dir");
    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"type": ""}, {"expect": {"file": "timers.json", "contains": "x"}}]"#,
    )
    .expect_err("empty text");
    assert!(error.contains("type needs text"), "{error}");

    let error = load_steps(
        dir.path(),
        r#"{"timeout_ms": 1000, "max_wait_ms": 1000}"#,
        r#"[{"key": "Not A Key"}, {"expect": {"file": "timers.json", "contains": "x"}}]"#,
    )
    .expect_err("bad key");
    assert!(error.contains("is not a keysym name"), "{error}");
}
