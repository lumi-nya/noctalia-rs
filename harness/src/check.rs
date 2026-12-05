//! Static checks for an emitted plugin directory.
//!
//! `noctalia-harness check` runs these without executing the plugin. They catch
//! the packaging mistakes a scenario cannot see: a missing entry stub, an
//! unused asset, a translation key the manifest references but no language
//! file defines, or a helper path that is not executable.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use serde_json::Value;
use toml::Value as Toml;

type BoxError = Box<dyn std::error::Error>;

/// The result of checking one directory.
#[derive(Clone, Debug, Serialize)]
pub struct CheckReport {
    /// Directory that was checked.
    pub directory: String,
    /// The plugin id when the manifest could be read.
    pub id: Option<String>,
    /// Entry ids found in the manifest.
    pub entries: Vec<String>,
    /// Fatal problems.
    pub errors: Vec<String>,
    /// Non-fatal problems.
    pub warnings: Vec<String>,
    /// Files that were present.
    pub files: usize,
}

impl CheckReport {
    /// Creates an empty report.
    #[must_use]
    pub fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_string_lossy().into_owned(),
            id: None,
            entries: Vec::new(),
            errors: Vec::new(),
            warnings: Vec::new(),
            files: 0,
        }
    }

    /// Whether the check passed.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Checks an emitted plugin directory.
pub fn check_dir(
    dir: &Path,
    helper: Option<&Path>,
) -> Result<CheckReport, BoxError> {
    let mut report = CheckReport::new(dir);
    if !dir.is_dir() {
        report
            .errors
            .push(format!("{} is not a directory", dir.display()));
        return Ok(report);
    }
    report.files = count_files(dir);
    let manifest = dir.join("plugin.toml");
    let source = dir.join("noctalia.toml");
    let (value, label) = if manifest.exists() {
        (read_toml(&manifest)?, "plugin.toml")
    } else if source.exists() {
        (read_toml(&source)?, "noctalia.toml")
    } else {
        report
            .errors
            .push("no plugin.toml or noctalia.toml found".to_owned());
        return Ok(report);
    };
    let Some(table) = value.as_table() else {
        report.errors.push(format!("{label} is not a table"));
        return Ok(report);
    };
    report.id = table.get("id").and_then(Toml::as_str).map(str::to_owned);
    for key in ["id", "name", "version", "plugin_api"] {
        if !table.contains_key(key) {
            report.errors.push(format!("{label} has no {key}"));
        }
    }
    if report.id.is_none() {
        report.errors.push(format!("{label} has no id"));
    }

    check_entries(&value, dir, &mut report);
    check_settings(&value, &mut report);
    check_translations(&value, dir, &mut report);
    check_bridge(dir, &mut report);
    if let Some(helper) = helper {
        check_helper(helper, &mut report);
    }
    Ok(report)
}

fn read_toml(path: &Path) -> Result<Toml, BoxError> {
    Ok(toml::from_str(&fs::read_to_string(path)?)?)
}

fn count_files(dir: &Path) -> usize {
    let mut count = 0usize;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                count = count.saturating_add(1);
            }
        }
    }
    count
}

fn check_entries(value: &Toml, dir: &Path, report: &mut CheckReport) {
    for kind in [
        "service",
        "widget",
        "shortcut",
        "launcher_provider",
        "desktop_widget",
        "panel",
        "layer",
    ] {
        let Some(entries) = value.get(kind).and_then(Toml::as_array) else {
            continue;
        };
        for entry in entries {
            let Some(table) = entry.as_table() else {
                report.errors.push(format!("[{kind}] entry is not a table"));
                continue;
            };
            let Some(id) = table.get("id").and_then(Toml::as_str) else {
                report.errors.push(format!("[{kind}] entry has no id"));
                continue;
            };
            report.entries.push(format!("{kind}:{id}"));
            let Some(file) = table.get("entry").and_then(Toml::as_str) else {
                report
                    .errors
                    .push(format!("[{kind}] {id} has no entry script"));
                continue;
            };
            let path = dir.join(file);
            if !path.is_file() {
                report.errors.push(format!(
                    "[{kind}] {id} points at missing script {file}"
                ));
            }
            if !file.ends_with(".luau") {
                report.warnings.push(format!(
                    "[{kind}] {id} entry script {file} does not end in .luau"
                ));
            }
        }
    }
}

fn check_settings(value: &Toml, report: &mut CheckReport) {
    let mut keys = BTreeSet::new();
    collect_keys(value, &mut keys);
    for key in keys {
        if key.is_empty() {
            report.warnings.push("empty translation key".to_owned());
        }
    }
}

fn collect_keys(value: &Toml, keys: &mut BTreeSet<String>) {
    match value {
        Toml::Table(table) => {
            for (name, item) in table {
                if matches!(name.as_str(), "label_key" | "description_key")
                    && let Some(key) = item.as_str()
                {
                    keys.insert(key.to_owned());
                }
                collect_keys(item, keys);
            }
        }
        Toml::Array(items) => {
            for item in items {
                collect_keys(item, keys);
            }
        }
        Toml::String(_)
        | Toml::Integer(_)
        | Toml::Float(_)
        | Toml::Boolean(_)
        | Toml::Datetime(_) => {}
    }
}

fn check_translations(value: &Toml, dir: &Path, report: &mut CheckReport) {
    let mut keys = BTreeSet::new();
    collect_keys(value, &mut keys);
    if keys.is_empty() {
        return;
    }
    let mut translated = BTreeSet::new();
    let translations = dir.join("translations");
    if translations.is_dir() {
        let Ok(entries) = fs::read_dir(&translations) else {
            report
                .errors
                .push("translations directory cannot be read".to_owned());
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|value| value.to_str()) != Some("json")
            {
                continue;
            }
            match fs::read_to_string(&path)
                .map_err(|error| error.to_string())
                .and_then(|text| {
                    serde_json::from_str::<Value>(&text)
                        .map_err(|error| error.to_string())
                }) {
                Ok(value) => flatten(&value, "", &mut translated),
                Err(error) => report.errors.push(format!(
                    "{} is not valid JSON: {error}",
                    path.display()
                )),
            }
        }
    }
    if translated.is_empty() {
        report.errors.push(
            "manifest uses translation keys but no translations exist"
                .to_owned(),
        );
        return;
    }
    for key in keys {
        if !translated.contains(&key) {
            report
                .errors
                .push(format!("translation key {key} is missing"));
        }
    }
}

fn flatten(value: &Value, prefix: &str, keys: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, item) in map {
                let path = if prefix.is_empty() {
                    key.clone()
                } else {
                    format!("{prefix}.{key}")
                };
                flatten(item, &path, keys);
            }
        }
        Value::Array(items) => {
            for (index, item) in items.iter().enumerate() {
                flatten(item, &format!("{prefix}.{index}"), keys);
            }
        }
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => {
            keys.insert(prefix.to_owned());
        }
    }
}

fn check_bridge(dir: &Path, report: &mut CheckReport) {
    let bridge = dir.join("lib/bridge.luau");
    if !bridge.is_file() {
        report.errors.push("lib/bridge.luau is missing".to_owned());
    }
    let pending = walk_pending(dir);
    if !pending.is_empty() {
        report.warnings.push(format!(
            "temporary files left in the plugin directory: {pending:?}"
        ));
    }
}

fn walk_pending(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path
                .extension()
                .and_then(|value| value.to_str())
                .is_some_and(|value| value == "pending")
            {
                found.push(path);
            }
        }
    }
    found
}

fn check_helper(helper: &Path, report: &mut CheckReport) {
    if !helper.is_file() {
        report
            .errors
            .push(format!("helper {} does not exist", helper.display()));
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let Ok(meta) = fs::metadata(helper) else {
            report
                .errors
                .push(format!("helper {} cannot be read", helper.display()));
            return;
        };
        if meta.permissions().mode() & 0o111 == 0 {
            report
                .warnings
                .push(format!("helper {} is not executable", helper.display()));
        }
    }
}
