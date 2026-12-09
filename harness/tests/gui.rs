//! Drives a real shell through injected pointer and keyboard input.
//!
//! These tests need `umbriel`, `noctalia` 5.6 or newer, `grim`, and
//! `dbus-run-session`, plus an emitted plugin directory. They are ignored by
//! default because a machine without a compositor cannot run them.

use std::path::PathBuf;

use noctalia_rs_harness::{ParityOptions, Scenario, run};

/// The scenario shipped with the harness, driven against the built plugin.
#[test]
#[ignore = "needs a real compositor and an emitted plugin"]
fn timed_panel_is_driven_by_pointer_and_keyboard() {
    let plugin = std::env::var("NOCTALIA_HARNESS_PLUGIN").unwrap_or_else(|_| {
        panic!(
            "set NOCTALIA_HARNESS_PLUGIN to an emitted plugin directory, such as the Timed checkout's timed/"
        )
    });
    let scenario_path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scenarios/timed-panel-gui.json");
    let mut scenario = Scenario::load(&scenario_path).expect("scenario");
    scenario.plugin = PathBuf::from(plugin);

    let scratch = tempfile::tempdir().expect("temp dir");
    let options = ParityOptions {
        out: scratch.path().join("shots"),
        trace: Some(scratch.path().join("trace.json")),
        keep: false,
        timeout_secs: 40,
    };
    let report = run(&scenario, &options).expect("parity run");
    assert!(report.passed(), "{:#?}", report.failures);
    for expected in ["click", "type", "key"] {
        assert!(
            report.steps.iter().any(|step| step.action == expected),
            "no {expected} step ran"
        );
    }
}
