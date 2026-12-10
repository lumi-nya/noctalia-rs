//! Committed corpus scan: enumerate every manifest entry in a plugin
//! corpus and compile each one in strict, auto, and off mode with the
//! same `Options` the build script builds, using absolute corpus paths
//! throughout so `include_str!` resolution matches a real build.
//!
//! Per entry and mode the scan records generated/parse status plus every
//! blocker the pipeline stages report, labelled by stage. Compat and
//! effect blockers are complete (see `noctalia_rs_compiler::diagnose`).
//! The typed frontend and the emitter stop at one error, and their
//! blockers say so with `complete: false`. The emitter blocker is only
//! recorded when the earlier stages pass, because `compile` never reaches
//! the emitter otherwise, and the record says `emitter_reached: false`
//! instead of inventing an emitter error.
//!
//! Status follows the build-script outcome for the mode. Blockers are
//! independent stage probes, so a strict entry can generate a script and
//! still carry a typed-frontend blocker.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::path::Path;

use serde::Serialize;
use toml::Value;

use noctalia_rs_build::strict::StrictContext;
use noctalia_rs_build::{handler_site, resolve_includes};
use noctalia_rs_compiler as compiler;

type BoxError = Box<dyn Error>;

// Manifest entry kinds and their compiler mapping below mirror
// `crates/build` (`ENTRY_KINDS`, `compiler_kind`). The harness is an
// excluded workspace, so the scan keeps its own copies and the
// synthetic corpus test guards enumeration if the lists drift.
const ENTRY_KINDS: &[&str] = &[
    "service",
    "widget",
    "shortcut",
    "launcher_provider",
    "desktop_widget",
    "panel",
    "layer",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    Strict,
    Auto,
    Off,
}

impl Mode {
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "strict" => Some(Self::Strict),
            "auto" => Some(Self::Auto),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct BlockerRecord {
    pub stage: String,
    pub message: String,
    pub line: usize,
    pub column: usize,
    pub file: Option<String>,
    pub fatal: bool,
    pub complete: bool,
}

impl BlockerRecord {
    fn new(stage: &str, message: String, complete: bool) -> Self {
        Self {
            stage: stage.to_owned(),
            message,
            line: 0,
            column: 0,
            file: None,
            fatal: false,
            complete,
        }
    }
}

impl From<&compiler::Blocker> for BlockerRecord {
    fn from(blocker: &compiler::Blocker) -> Self {
        Self {
            stage: blocker.stage.to_owned(),
            message: blocker.message.clone(),
            line: blocker.line,
            column: blocker.column,
            file: blocker.file.clone(),
            fatal: blocker.fatal,
            complete: blocker.complete,
        }
    }
}

impl From<&compiler::Error> for BlockerRecord {
    fn from(error: &compiler::Error) -> Self {
        Self {
            stage: "emitter".to_owned(),
            message: error.message.clone(),
            line: error.line,
            column: error.column,
            file: error.file.clone(),
            fatal: error.fatal,
            complete: false,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct ModeResult {
    pub status: String,
    pub generated: bool,
    pub script_bytes: usize,
    pub parse_ok: Option<bool>,
    pub parse_error: Option<String>,
    pub emitter_reached: bool,
    pub blockers: Vec<BlockerRecord>,
}

impl ModeResult {
    fn blocked(blockers: Vec<BlockerRecord>) -> Self {
        Self {
            status: "blocked".to_owned(),
            generated: false,
            script_bytes: 0,
            parse_ok: None,
            parse_error: None,
            emitter_reached: false,
            blockers,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct EntryRecord {
    pub label: String,
    pub plugin: String,
    pub kind: String,
    pub index: usize,
    pub id: String,
    pub handler: Option<String>,
    pub modes: BTreeMap<String, ModeResult>,
}

#[derive(Clone, Debug, Serialize)]
pub struct PluginRecord {
    pub dir: String,
    pub id: Option<String>,
    pub manifest: String,
    pub error: Option<String>,
    pub entries: Vec<EntryRecord>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct ModeSummary {
    pub entries: usize,
    pub generated: usize,
    pub scripts: usize,
    pub parse_ok: usize,
    pub parse_failed: usize,
    pub work_ok: usize,
    pub blocked: usize,
    pub bridged: usize,
    pub fatal: usize,
}

#[derive(Clone, Debug, Serialize)]
pub struct ScanReport {
    pub sha: String,
    pub corpus: String,
    pub schema_notes: Vec<String>,
    pub plugins: Vec<PluginRecord>,
    pub summary: BTreeMap<String, ModeSummary>,
}

struct Ready {
    module: String,
    source: String,
    modules: Vec<(String, String)>,
}

enum Site {
    NoHandler,
    NotFound(BlockerRecord),
    Failed(BlockerRecord),
    Ready(Box<Ready>),
}

struct EntryInput {
    kind: String,
    id: String,
    handler: Option<String>,
    label: String,
    row: toml::Table,
    manifest_blockers: Vec<BlockerRecord>,
    site: Site,
}

/// Scans every plugin under `corpus` (canonicalized to an absolute path)
/// for the given modes. `sha` is a label recorded in the report, so a
/// baseline is never reused under a different label by accident.
pub fn scan_corpus(
    corpus: &Path,
    sha: &str,
    modes: &[Mode],
) -> Result<ScanReport, BoxError> {
    let corpus = fs::canonicalize(corpus)?;
    let mut plugins = Vec::new();
    let mut dirs = Vec::new();
    for entry in fs::read_dir(&corpus)? {
        let entry = entry?;
        if entry.path().is_dir() && entry.path().join("noctalia.toml").is_file()
        {
            dirs.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    dirs.sort();
    for dir in &dirs {
        plugins.push(scan_plugin(&corpus, dir, modes));
    }
    let mut summary: BTreeMap<String, ModeSummary> = BTreeMap::new();
    for mode in modes {
        let mut total = ModeSummary::default();
        for plugin in &plugins {
            for entry in &plugin.entries {
                let Some(result) = entry.modes.get(mode.name()) else {
                    continue;
                };
                total.entries += 1;
                if result.generated {
                    total.generated += 1;
                }
                match result.parse_ok {
                    Some(true) => total.parse_ok += 1,
                    Some(false) => total.parse_failed += 1,
                    None => {}
                }
                match result.status.as_str() {
                    "blocked" => total.blocked += 1,
                    "bridged" => total.bridged += 1,
                    "fatal" => total.fatal += 1,
                    _ => {}
                }
            }
        }
        total.scripts = total.generated;
        total.work_ok = match mode {
            Mode::Strict => total.generated,
            Mode::Auto => total.entries - total.fatal,
            Mode::Off => total.entries - total.fatal - total.blocked,
        };
        summary.insert(mode.name().to_owned(), total);
    }
    Ok(ScanReport {
        sha: sha.to_owned(),
        corpus: corpus.to_string_lossy().into_owned(),
        schema_notes: vec![
            "compat blockers are complete: every rejection in every file, strict mode only"
                .to_owned(),
            "effects blockers are every finding classify_program returns: at most one per reachable function"
                .to_owned(),
            "typed-frontend blockers stop at the first error (complete=false), strict mode only, transform stages only"
                .to_owned(),
            "emitter blockers stop at the first error (complete=false) and are recorded only when compat, program, and effects pass; otherwise emitter_reached=false"
                .to_owned(),
            "status follows the build-script compile result for the mode; blockers are independent stage probes and can be present on a generated entry"
                .to_owned(),
        ],
        plugins,
        summary,
    })
}

fn scan_plugin(corpus: &Path, dir: &str, modes: &[Mode]) -> PluginRecord {
    let source = corpus.join(dir);
    let manifest_path = source.join("noctalia.toml");
    let mut record = PluginRecord {
        dir: dir.to_owned(),
        id: None,
        manifest: manifest_path.to_string_lossy().into_owned(),
        error: None,
        entries: Vec::new(),
    };
    let text = match fs::read_to_string(&manifest_path) {
        Ok(text) => text,
        Err(error) => {
            record.error = Some(format!("read noctalia.toml: {error}"));
            return record;
        }
    };
    let value: Value = match toml::from_str(&text) {
        Ok(value) => value,
        Err(error) => {
            record.error = Some(format!("parse noctalia.toml: {error}"));
            return record;
        }
    };
    let Some(root) = value.as_table() else {
        record.error = Some("manifest is not a table".to_owned());
        return record;
    };
    record.id = root
        .get("id")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let config_blocker = if declares_handler(root) {
        noctalia_rs_build::config::validate(root, &source)
            .err()
            .map(|error| {
                let mut blocker =
                    BlockerRecord::new("manifest", error.to_string(), false);
                blocker.fatal = true;
                blocker
            })
    } else {
        None
    };
    if let Some(blocker) = &config_blocker {
        record.error = Some(blocker.message.clone());
    }
    let plugin_settings = setting_keys(root.get("setting"));
    let strings = string_settings(root);
    let state_key = record.id.as_ref().map_or_else(
        || "state".to_owned(),
        |id| format!("{}.state", id.rsplit('/').next().unwrap_or(id)),
    );
    for kind in ENTRY_KINDS {
        let Some(value) = root.get(*kind) else {
            continue;
        };
        let Some(entries) = value.as_array() else {
            record.error = Some(format!("{kind} is not an array"));
            continue;
        };
        for (index, item) in entries.iter().enumerate() {
            let Some(row) = item.as_table() else {
                record.error = Some(format!("{kind}[{index}] is not a table"));
                continue;
            };
            let input =
                entry_input(&source, dir, kind, index, row, &config_blocker);
            let mut modes_out = BTreeMap::new();
            for mode in modes {
                modes_out.insert(
                    mode.name().to_owned(),
                    scan_entry(
                        *mode,
                        &input,
                        root,
                        &source,
                        &state_key,
                        &strings,
                        &plugin_settings,
                    ),
                );
            }
            record.entries.push(EntryRecord {
                label: input.label.clone(),
                plugin: dir.to_owned(),
                kind: (*kind).to_owned(),
                index,
                id: input.id.clone(),
                handler: input.handler.clone(),
                modes: modes_out,
            });
        }
    }
    record
}

#[allow(clippy::too_many_arguments)]
fn entry_input(
    source: &Path,
    dir: &str,
    kind: &str,
    index: usize,
    row: &toml::Table,
    config_blocker: &Option<BlockerRecord>,
) -> EntryInput {
    let id = row
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let handler = row
        .get("handler")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let mut manifest_blockers = Vec::new();
    if config_blocker.is_some() {
        manifest_blockers.extend(config_blocker.iter().cloned());
    }
    if id.is_empty() {
        manifest_blockers.push(BlockerRecord::new(
            "manifest",
            "missing entry id".to_owned(),
            false,
        ));
    }
    let site = match &handler {
        None => Site::NoHandler,
        Some(handler) => match handler_site(source, row, handler) {
            Ok(Some(site)) => match ready_site(source, site) {
                Ok(ready) => Site::Ready(Box::new(ready)),
                Err(blocker) => Site::Failed(blocker),
            },
            Ok(None) => {
                let file = if source.join("src/main.rs").is_file() {
                    "src/main.rs"
                } else if source.join("src/lib.rs").is_file() {
                    "src/lib.rs"
                } else {
                    "noctalia.toml"
                };
                let mut blocker = BlockerRecord::new(
                    "handler",
                    format!(
                        "{file}:1:1: handler `{handler}` not found in crate source"
                    ),
                    false,
                );
                blocker.line = 1;
                blocker.column = 1;
                blocker.file = Some(file.to_owned());
                Site::NotFound(blocker)
            }
            Err(error) => {
                let mut blocker = BlockerRecord::new(
                    "handler-site",
                    error.to_string(),
                    false,
                );
                blocker.fatal = true;
                Site::Failed(blocker)
            }
        },
    };
    EntryInput {
        label: format!("{dir}/{kind}[{index}]"),
        kind: kind.to_owned(),
        id,
        handler,
        row: row.clone(),
        manifest_blockers,
        site,
    }
}

fn ready_site(
    source_root: &Path,
    site: noctalia_rs_build::HandlerSite,
) -> Result<Ready, BlockerRecord> {
    let mut modules = Vec::new();
    for module in &site.modules {
        let resolved =
            resolve_includes(&module.source, &source_root.join(&module.file))
                .map_err(|error| {
                BlockerRecord::new("build", error.to_string(), false)
            })?;
        modules.push((module.module.clone(), resolved));
    }
    let resolved =
        resolve_includes(&site.source, &source_root.join(&site.file)).map_err(
            |error| BlockerRecord::new("build", error.to_string(), false),
        )?;
    Ok(Ready {
        module: site.module.clone(),
        source: resolved,
        modules,
    })
}

#[allow(clippy::too_many_arguments)]
fn scan_entry(
    mode: Mode,
    input: &EntryInput,
    root: &toml::Table,
    source_root: &Path,
    state_key: &str,
    strings: &[String],
    plugin_settings: &[String],
) -> ModeResult {
    if input.manifest_blockers.iter().any(|blocker| blocker.fatal) {
        // The build script validates the manifest config before any entry
        // and aborts the plugin on a fatal validation error. The scan
        // records that instead of compiling entries the build never reaches.
        let mut result = ModeResult::blocked(input.manifest_blockers.clone());
        result.status = "fatal".to_owned();
        return result;
    }
    if mode == Mode::Off {
        return ModeResult {
            status: "ok".to_owned(),
            generated: false,
            script_bytes: 0,
            parse_ok: None,
            parse_error: None,
            emitter_reached: false,
            blockers: Vec::new(),
        };
    }
    let mut blockers: Vec<BlockerRecord> = input.manifest_blockers.clone();
    match &input.site {
        Site::NoHandler => {
            if mode == Mode::Strict {
                let mut blocker = BlockerRecord::new(
                    "manifest",
                    format!(
                        "entry {}: noctalia.toml:1:1: no handler to compile in strict mode",
                        input.id
                    ),
                    false,
                );
                blocker.line = 1;
                blocker.column = 1;
                blocker.file = Some("noctalia.toml".to_owned());
                blocker.fatal = true;
                blockers.push(blocker);
                return ModeResult::blocked(blockers);
            }
            return ModeResult {
                status: "ok".to_owned(),
                generated: false,
                script_bytes: 0,
                parse_ok: None,
                parse_error: None,
                emitter_reached: false,
                blockers,
            };
        }
        Site::NotFound(blocker) => {
            blockers.push(blocker.clone());
            if mode == Mode::Strict {
                return ModeResult::blocked(blockers);
            }
            let mut result = ModeResult::blocked(blockers);
            result.status = "bridged".to_owned();
            return result;
        }
        Site::Failed(blocker) => {
            blockers.push(blocker.clone());
            let mut result = ModeResult::blocked(blockers);
            if blocker.fatal {
                result.status = "fatal".to_owned();
            }
            return result;
        }
        Site::Ready(_) => {}
    }
    let Site::Ready(ready) = &input.site else {
        blockers.push(BlockerRecord::new(
            "build",
            "internal: ready site missing".to_owned(),
            false,
        ));
        return ModeResult::blocked(blockers);
    };
    let kind = match compiler_kind(&input.kind) {
        Ok(kind) => kind,
        Err(message) => {
            blockers.push(BlockerRecord::new("manifest", message, false));
            return ModeResult::blocked(blockers);
        }
    };
    let handler = input.handler.as_deref().unwrap_or_default();
    let mut entry_settings_owned = plugin_settings.to_vec();
    collect_setting_keys(input.row.get("setting"), &mut entry_settings_owned);
    let entry_settings = entry_settings_owned
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let string_refs = strings.iter().map(String::as_str).collect::<Vec<_>>();
    let modules = ready
        .modules
        .iter()
        .map(|(path, source)| compiler::Module { path, source })
        .collect::<Vec<_>>();
    let strict_context = if mode == Mode::Strict {
        match StrictContext::build(root, source_root, &entry_settings_owned) {
            Ok(context) => Some(context),
            Err(error) => {
                let mut blocker = BlockerRecord::new(
                    "strict-context",
                    error.to_string(),
                    false,
                );
                blocker.fatal = true;
                blockers.push(blocker);
                let mut result = ModeResult::blocked(blockers);
                result.status = "fatal".to_owned();
                return result;
            }
        }
    } else {
        None
    };
    let config_source = strict_context
        .as_ref()
        .map_or_else(String::new, StrictContext::config_source);
    let translations_source = strict_context
        .as_ref()
        .map_or_else(String::new, StrictContext::translations_source);
    let assets = strict_context.as_ref().map_or_else(Vec::new, |context| {
        context
            .assets
            .iter()
            .map(|asset| {
                (asset.path.as_str(), asset.mode.unwrap_or(0o644) & 0o777)
            })
            .collect::<Vec<_>>()
    });
    let strict_options =
        strict_context.as_ref().map(|_| compiler::StrictOptions {
            config: &config_source,
            translations: &translations_source,
            assets: &assets,
        });
    let options = compiler::Options {
        handler,
        entry: &input.id,
        state_key,
        kind,
        strings: &string_refs,
        settings: &entry_settings,
        module: &ready.module,
        modules: &modules,
        native: match mode {
            Mode::Strict => compiler::NativeMode::Deny,
            _ => compiler::NativeMode::Allow,
        },
        strict: strict_options,
    };
    let diagnosis = compiler::diagnose_stages(
        &ready.source,
        &options,
        mode == Mode::Strict,
    );
    let blocked_early = diagnosis
        .blockers
        .iter()
        .any(|blocker| blocker.stage != "typed-frontend");
    blockers.extend(diagnosis.blockers.iter().map(BlockerRecord::from));
    match compiler::compile(&ready.source, &options) {
        Ok(compiled) => {
            let parse =
                noctalia_rs_luau::parse_source(&input.label, &compiled.source);
            ModeResult {
                status: "ok".to_owned(),
                generated: true,
                script_bytes: compiled.source.len(),
                parse_ok: Some(parse.is_ok()),
                parse_error: parse.err(),
                emitter_reached: true,
                blockers,
            }
        }
        Err(error) => {
            let fatal = error.fatal;
            if !blocked_early {
                blockers.push(BlockerRecord::from(&error));
            }
            let mut result = ModeResult::blocked(blockers);
            result.emitter_reached = !blocked_early;
            if fatal {
                result.status = "fatal".to_owned();
            } else if mode == Mode::Auto {
                result.status = "bridged".to_owned();
            }
            result
        }
    }
}

fn compiler_kind(kind: &str) -> Result<compiler::EntryKind, String> {
    Ok(match kind {
        "service" => compiler::EntryKind::Service,
        "widget" => compiler::EntryKind::Widget,
        "shortcut" => compiler::EntryKind::Shortcut,
        "desktop_widget" => compiler::EntryKind::DesktopWidget,
        "launcher_provider" => compiler::EntryKind::Launcher,
        "panel" => compiler::EntryKind::Panel,
        "layer" => compiler::EntryKind::Layer,
        other => return Err(format!("unsupported entry kind {other}")),
    })
}

fn declares_handler(root: &toml::Table) -> bool {
    ENTRY_KINDS.iter().any(|kind| {
        root.get(*kind)
            .and_then(Value::as_array)
            .is_some_and(|entries| {
                entries.iter().any(|entry| {
                    entry
                        .as_table()
                        .is_some_and(|row| row.contains_key("handler"))
                })
            })
    })
}

fn setting_tables(value: Option<&Value>) -> Vec<&toml::Table> {
    value
        .and_then(Value::as_array)
        .into_iter()
        .flat_map(|items| items.iter().filter_map(Value::as_table))
        .collect()
}

fn collect_setting_keys(value: Option<&Value>, keys: &mut Vec<String>) {
    for table in setting_tables(value) {
        if let Some(key) = table.get("key").and_then(Value::as_str)
            && !keys.iter().any(|existing| existing == key)
        {
            keys.push(key.to_owned());
        }
    }
}

#[must_use]
fn setting_keys(value: Option<&Value>) -> Vec<String> {
    let mut keys = Vec::new();
    collect_setting_keys(value, &mut keys);
    keys
}

fn collect_string_settings(value: Option<&Value>, keys: &mut Vec<String>) {
    for table in setting_tables(value) {
        if table.get("type").and_then(Value::as_str) != Some("string") {
            continue;
        }
        if let Some(key) = table.get("key").and_then(Value::as_str) {
            keys.push(key.to_owned());
        }
    }
}

fn string_settings(root: &toml::Table) -> Vec<String> {
    let mut keys = Vec::new();
    collect_string_settings(root.get("setting"), &mut keys);
    for kind in ENTRY_KINDS {
        let Some(entries) = root.get(*kind).and_then(Value::as_array) else {
            continue;
        };
        for entry in entries {
            if let Some(table) = entry.as_table() {
                collect_string_settings(table.get("setting"), &mut keys);
            }
        }
    }
    keys
}
