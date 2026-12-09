//! Declarative parity scenarios.
//!
//! A scenario names the built plugin, the bar or panel to show, and the real
//! events to drive through `noctalia msg`. The harness runs the real shell, so
//! there are no fake ops and no fake screenshots.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use toml::Value as Toml;

type BoxError = Box<dyn std::error::Error>;

/// The widgets on one bar.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct BarSpec {
    /// Bar name. The default is `default`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Left section.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub start: Vec<String>,
    /// Center section.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub center: Vec<String>,
    /// Right section.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub end: Vec<String>,
}

impl BarSpec {
    /// The bar name, defaulting to `default`.
    #[must_use]
    pub fn name(&self) -> &str {
        self.name.as_deref().unwrap_or("default")
    }
}

/// The run's limits. A step that crosses either bound fails the run.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Bounds {
    /// Wall-clock limit for the steps, in milliseconds.
    pub timeout_ms: u64,
    /// Total time the steps may spend waiting, in milliseconds.
    pub max_wait_ms: u64,
}

/// One check of raw data: a command's stdout or a file's contents.
///
/// A relative `file` path is read from the plugin data directory. `run` is
/// split on whitespace and executed with the sandbox environment, so it talks
/// to the real shell.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Expect {
    /// Command whose stdout is the raw data, such as `noctalia msg status`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run: Option<String>,
    /// File whose contents are the raw data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    /// Exact text, compared after trimming.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub equals: Option<String>,
    /// Text the output must contain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contains: Option<String>,
    /// JSON the output must contain. Objects match by the given keys, arrays
    /// match by length and element, so extra keys in the output are ignored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub json: Option<Value>,
}

impl Expect {
    /// The command to run, if this check reads one.
    #[must_use]
    pub fn command(&self) -> Option<&str> {
        self.run.as_deref()
    }

    /// The file to read, if this check reads one.
    #[must_use]
    pub fn path(&self) -> Option<&str> {
        self.file.as_deref()
    }

    /// The expected value, rendered for a failure message.
    #[must_use]
    pub fn expected(&self) -> String {
        if let Some(text) = &self.equals {
            format!("equals {text:?}")
        } else if let Some(text) = &self.contains {
            format!("contains {text:?}")
        } else if let Some(value) = &self.json {
            format!("json {value}")
        } else {
            "nothing".to_owned()
        }
    }

    fn validate(&self) -> Result<(), String> {
        match (self.run.is_some(), self.file.is_some()) {
            (true, false) | (false, true) => {}
            _ => {
                return Err(
                    "expect needs exactly one of run or file".to_owned()
                );
            }
        }
        let comparisons = [
            self.equals.is_some(),
            self.contains.is_some(),
            self.json.is_some(),
        ]
        .into_iter()
        .filter(|set| *set)
        .count();
        if comparisons != 1 {
            return Err(
                "expect needs exactly one of equals, contains, or json"
                    .to_owned(),
            );
        }
        if self.run.as_deref() == Some("") || self.file.as_deref() == Some("") {
            return Err("expect has an empty run or file".to_owned());
        }
        Ok(())
    }

    /// Whether `output` satisfies this check.
    #[must_use]
    pub fn matches(&self, output: &str) -> bool {
        if let Some(expected) = &self.equals {
            return output.trim() == expected.trim();
        }
        if let Some(text) = &self.contains {
            return output.contains(text);
        }
        if let Some(expected) = &self.json {
            let Ok(actual) = serde_json::from_str::<Value>(output) else {
                return false;
            };
            return json_contains(&actual, expected);
        }
        false
    }
}

/// Whether `actual` contains `expected`: objects match a subset of their keys,
/// arrays match by length and element, every other value matches by equality.
#[must_use]
pub fn json_contains(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => {
            expected.iter().all(|(key, value)| {
                actual
                    .get(key)
                    .is_some_and(|found| json_contains(found, value))
            })
        }
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected)
                    .all(|(found, want)| json_contains(found, want))
        }
        _ => actual == expected,
    }
}

/// One real plugin event.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Send {
    /// Entry id, such as `service` or `timed_indicator`.
    pub entry: String,
    /// Event name, such as `load`, `render`, `query`, or `ipc`.
    pub event: String,
    /// IPC target, such as `bar:<name>`. Defaults to `all`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Event payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
}

/// One pointer click at output coordinates.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Click {
    /// Output x coordinate, in pixels of the `HEADLESS-1` output.
    pub x: u32,
    /// Output y coordinate, in pixels of the `HEADLESS-1` output.
    pub y: u32,
    /// `left`, `right`, or `middle`. The default is `left`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
}

impl Click {
    /// The button name, defaulting to `left`.
    #[must_use]
    pub fn button(&self) -> &str {
        self.button.as_deref().unwrap_or("left")
    }

    fn validate(&self) -> Result<(), String> {
        if crate::input::Button::parse(self.button()).is_err() {
            return Err(format!(
                "click button {} is not left, right, or middle",
                self.button()
            ));
        }
        Ok(())
    }
}

/// Whether `name` is a plausible XKB keysym name.
fn is_keysym_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_'
        })
}

/// One scenario step.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Step {
    /// Send a real plugin event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send: Option<Send>,
    /// Capture a screenshot to this name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shot: Option<String>,
    /// Open a real panel by id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_open: Option<String>,
    /// Query context passed with the panel id, such as a launcher prefix.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_open_context: Option<String>,
    /// Close a real panel by id, or the active panel when empty.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_close: Option<String>,
    /// Wait for the compositor to settle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settle: Option<bool>,
    /// Wait for a number of milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    /// Check raw data from the shell or the plugin data directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    /// Click the pointer at output coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub click: Option<Click>,
    /// Type text into the focused widget.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub type_text: Option<String>,
    /// Press and release one key, named as an XKB keysym such as `Return`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// A parity test.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    /// Built plugin directory containing `plugin.toml`.
    pub plugin: PathBuf,
    /// Plugin id, such as `dontblameme/timed`.
    pub plugin_id: String,
    /// The run's limits.
    pub bounds: Bounds,
    /// Bar layout. Omit when the scenario only drives a panel or launcher.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bar: Option<BarSpec>,
    /// Plugin and widget settings written into the Noctalia config.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub settings: BTreeMap<String, Toml>,
    /// Plugin-wide settings written under `[plugin_settings."<id>"]`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub plugin_settings: BTreeMap<String, Toml>,
    /// Files seeded under the plugin data directory before the shell starts.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, String>,
    /// Steps in order.
    #[serde(default)]
    pub steps: Vec<Step>,
}

impl Scenario {
    /// Reads a scenario from disk.
    pub fn load(path: &Path) -> Result<Self, BoxError> {
        let text = fs::read_to_string(path)?;
        let scenario: Self = serde_json::from_str(&text)?;
        scenario
            .validate()
            .map_err(|error| format!("{}: {error}", path.display()))?;
        Ok(scenario)
    }

    /// Checks the parts a bare JSON parse cannot: the bounds are positive, and
    /// at least one step checks raw data instead of only taking a screenshot.
    pub fn validate(&self) -> Result<(), String> {
        if self.bounds.timeout_ms == 0 {
            return Err("bounds.timeout_ms must be positive".to_owned());
        }
        if self.bounds.max_wait_ms == 0 {
            return Err("bounds.max_wait_ms must be positive".to_owned());
        }
        let mut checks = 0_usize;
        for (index, step) in self.steps.iter().enumerate() {
            let number = index.saturating_add(1);
            let actions = [
                step.send.is_some(),
                step.shot.is_some(),
                step.panel_open.is_some(),
                step.panel_close.is_some(),
                step.settle.is_some(),
                step.wait.is_some(),
                step.expect.is_some(),
                step.click.is_some(),
                step.type_text.is_some(),
                step.key.is_some(),
            ]
            .into_iter()
            .filter(|set| *set)
            .count();
            if actions != 1 {
                return Err(format!(
                    "step {number} runs {actions} actions; a step runs exactly one"
                ));
            }
            if let Some(click) = &step.click {
                click
                    .validate()
                    .map_err(|error| format!("step {number}: {error}"))?;
            }
            if step.type_text.as_deref() == Some("") {
                return Err(format!("step {number}: type needs text"));
            }
            if let Some(key) = &step.key
                && !is_keysym_name(key)
            {
                return Err(format!(
                    "step {number}: {key} is not a keysym name such as Return or Tab"
                ));
            }
            let Some(expect) = &step.expect else {
                continue;
            };
            expect
                .validate()
                .map_err(|error| format!("step {number}: {error}"))?;
            checks = checks.saturating_add(1);
        }
        if checks == 0 {
            return Err(
                "no expect step: a scenario must check raw data, not only screenshots"
                    .to_owned(),
            );
        }
        Ok(())
    }

    /// Writes a scenario as pretty JSON.
    pub fn save(&self, path: &Path) -> Result<(), BoxError> {
        if let Some(parent) = path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(self)?;
        fs::write(path, format!("{text}\n"))?;
        Ok(())
    }
}

/// Generates a starter scenario from an emitted `plugin.toml`.
pub fn init(plugin_dir: &Path) -> Result<Scenario, BoxError> {
    let manifest = plugin_dir.join("plugin.toml");
    let text = fs::read_to_string(&manifest)?;
    let value: Toml = toml::from_str(&text)?;
    let table = value.as_table().ok_or("plugin.toml is not a table")?;
    let plugin_id = table
        .get("id")
        .and_then(Toml::as_str)
        .ok_or("plugin.toml has no id")?
        .to_owned();

    let mut plugin_settings = BTreeMap::new();
    if let Some(items) = table.get("setting").and_then(Toml::as_array) {
        for item in items {
            collect_defaults(item, &mut plugin_settings);
        }
    }
    let mut settings = BTreeMap::new();
    let mut steps = Vec::new();
    let mut widgets = Vec::new();

    for kind in [
        "service",
        "widget",
        "shortcut",
        "launcher_provider",
        "desktop_widget",
        "panel",
        "layer",
    ] {
        let Some(entries) = table.get(kind).and_then(Toml::as_array) else {
            continue;
        };
        for entry in entries {
            let Some(id) = entry.get("id").and_then(Toml::as_str) else {
                continue;
            };
            match kind {
                "service" => {
                    steps.push(Step {
                        send: Some(Send {
                            entry: id.to_owned(),
                            event: "load".to_owned(),
                            target: Some("all".to_owned()),
                            payload: Some(
                                serde_json::json!({ "source": "load" }),
                            ),
                        }),
                        ..Step::default()
                    });
                }
                "widget" => {
                    collect_defaults(entry, &mut settings);
                    widgets.push(id.to_owned());
                    steps.push(Step {
                        send: Some(Send {
                            entry: id.to_owned(),
                            event: "render".to_owned(),
                            target: Some("all".to_owned()),
                            payload: None,
                        }),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some("bar".to_owned()),
                        ..Step::default()
                    });
                }
                "launcher_provider" => {
                    let prefix = entry
                        .get("prefix")
                        .and_then(Toml::as_str)
                        .unwrap_or("");
                    steps.push(Step {
                        panel_open: Some("launcher".to_owned()),
                        panel_open_context: (!prefix.is_empty())
                            .then(|| prefix.to_owned()),
                        ..Step::default()
                    });
                    steps.push(Step {
                        wait: Some(800),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some(format!("launcher-{id}")),
                        ..Step::default()
                    });
                }
                "panel" => {
                    steps.push(Step {
                        panel_open: Some(format!("{plugin_id}:{id}")),
                        ..Step::default()
                    });
                    steps.push(Step {
                        wait: Some(800),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some("panel".to_owned()),
                        ..Step::default()
                    });
                }
                "layer" => {
                    steps.push(Step {
                        send: Some(Send {
                            entry: id.to_owned(),
                            event: "render".to_owned(),
                            target: Some("all".to_owned()),
                            payload: None,
                        }),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some("layer".to_owned()),
                        ..Step::default()
                    });
                }
                "desktop_widget" => {
                    steps.push(Step {
                        send: Some(Send {
                            entry: id.to_owned(),
                            event: "render".to_owned(),
                            target: Some("all".to_owned()),
                            payload: None,
                        }),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some("desktop-widget".to_owned()),
                        ..Step::default()
                    });
                }
                "shortcut" => {
                    steps.push(Step {
                        send: Some(Send {
                            entry: id.to_owned(),
                            event: "click".to_owned(),
                            target: Some("all".to_owned()),
                            payload: None,
                        }),
                        ..Step::default()
                    });
                    steps.push(Step {
                        shot: Some("shortcut".to_owned()),
                        ..Step::default()
                    });
                }
                _ => {}
            }
        }
    }

    steps.push(Step {
        expect: Some(Expect {
            run: Some("noctalia msg plugins list".to_owned()),
            file: None,
            equals: None,
            contains: Some(plugin_id.clone()),
            json: None,
        }),
        ..Step::default()
    });
    let bar = (!widgets.is_empty()).then(|| BarSpec {
        name: Some("default".to_owned()),
        center: widgets,
        ..BarSpec::default()
    });

    Ok(Scenario {
        plugin: plugin_dir.to_path_buf(),
        plugin_id,
        bounds: Bounds {
            timeout_ms: 30_000,
            max_wait_ms: 15_000,
        },
        bar,
        settings,
        plugin_settings,
        files: BTreeMap::new(),
        steps,
    })
}

fn collect_defaults(value: &Toml, settings: &mut BTreeMap<String, Toml>) {
    match value {
        Toml::Table(table) => {
            if let (Some(Toml::String(key)), Some(default)) =
                (table.get("key"), table.get("default"))
            {
                settings.insert(key.clone(), default.clone());
            }
            for item in table.values() {
                collect_defaults(item, settings);
            }
        }
        Toml::Array(items) => {
            for item in items {
                collect_defaults(item, settings);
            }
        }
        Toml::String(_)
        | Toml::Integer(_)
        | Toml::Float(_)
        | Toml::Boolean(_)
        | Toml::Datetime(_) => {}
    }
}
