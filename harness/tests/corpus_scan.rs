//! Synthetic corpus proof for the committed scan tool: enumeration
//! covers every manifest entry and one entry records blockers from
//! several pipeline stages instead of only the first error.

use std::fs;

use noctalia_rs_harness::corpus_scan::{Mode, scan_corpus};

fn write_plugin(root: &std::path::Path, manifest: &str, main: &str) {
    fs::create_dir_all(root.join("src")).expect("src dir");
    fs::write(root.join("noctalia.toml"), manifest).expect("manifest");
    fs::write(root.join("src/main.rs"), main).expect("main.rs");
}

#[test]
fn scan_enumerates_entries_and_records_every_stage() {
    let corpus = tempfile::tempdir().expect("temp dir");
    write_plugin(
        &corpus.path().join("plugin-a"),
        "id = \"me/a\"\nname = \"A\"\n\n[[widget]]\nid = \"widget\"\nhandler = \"handler\"\n",
        r#"
use noctalia_rs::compat::Parts;
use noctalia_rs::{Context, Op, Result};

const COUNT: u8 = 255;
const NEXT: u8 = COUNT + 1;

type Alias = Parts;

fn spawns() {
    let _ = std::thread::spawn(|| {});
}

fn unsafe_work() {
    let _ = unsafe { 1_u8 };
}

fn handler(_ctx: &Context) -> Result<Vec<Op>> {
    spawns();
    unsafe_work();
    let _ = NEXT;
    let _ = std::ptr::NonNull::<u8>;
    let _ = include_str!("data.txt");
    Ok(Vec::new())
}
"#,
    );
    fs::write(corpus.path().join("plugin-a/src/data.txt"), "hello")
        .expect("data file");
    write_plugin(
        &corpus.path().join("plugin-b"),
        "id = \"me/b\"\nname = \"B\"\n\n[[widget]]\nid = \"bad\"\nhandler = \"handler\"\n\n[[widget]]\nid = \"script-only\"\nentry = \"extra.luau\"\n",
        r#"
use noctalia_rs::{Context, Op, Result};

fn handler(ctx: &Context) -> Result<Vec<Op>> {
    let _ = ctx.unknown_method_xyz();
    Ok(Vec::new())
}
"#,
    );

    let report = scan_corpus(
        corpus.path(),
        "test",
        &[Mode::Strict, Mode::Auto, Mode::Off],
    )
    .expect("scan");
    assert_eq!(report.sha, "test");
    assert_eq!(report.plugins.len(), 2, "{report:?}");
    for mode in ["strict", "auto", "off"] {
        assert_eq!(report.summary[mode].entries, 3, "{mode}");
    }

    let entry_a = &report.plugins[0].entries[0];
    assert_eq!(entry_a.label, "plugin-a/widget[0]");
    let strict = &entry_a.modes["strict"];
    let stage = |name: &str| {
        strict
            .blockers
            .iter()
            .filter(|blocker| blocker.stage == name)
            .count()
    };
    assert!(!strict.generated, "{strict:?}");
    assert!(stage("compat") >= 2, "{strict:?}");
    assert!(stage("effects") >= 1, "{strict:?}");
    assert!(stage("typed-frontend") >= 1, "{strict:?}");
    assert!(
        strict
            .blockers
            .iter()
            .filter(|blocker| blocker.stage == "compat")
            .all(|blocker| blocker.complete),
        "{strict:?}"
    );

    let entry_b = &report.plugins[1].entries[0];
    let strict_b = &entry_b.modes["strict"];
    assert!(
        strict_b
            .blockers
            .iter()
            .any(|blocker| blocker.stage == "emitter" && !blocker.complete),
        "{strict_b:?}"
    );

    let script_only = &report.plugins[1].entries[1];
    assert_eq!(script_only.label, "plugin-b/widget[1]");
    assert!(!script_only.modes["strict"].generated);
    assert!(
        script_only.modes["strict"]
            .blockers
            .iter()
            .any(|blocker| blocker.stage == "manifest"),
        "{:?}",
        script_only.modes["strict"]
    );
    assert_eq!(script_only.modes["auto"].status, "ok");
    assert_eq!(script_only.modes["off"].status, "ok");
}
