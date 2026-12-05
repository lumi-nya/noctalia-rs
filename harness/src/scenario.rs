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

/// One real plugin event.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Send {
    /// Entry id, such as `service` or `timed_indicator`.
    pub entry: String,
    /// Event name, such as `load`, `render`, `query`, or `ipc`.
    pub event: String,
    /// IPC target. `all` for services, `bar:<name>` for widgets.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// Event payload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload: Option<Value>,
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
}

/// A parity test.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Scenario {
    /// Built plugin directory containing `plugin.toml`.
    pub plugin: PathBuf,
    /// Plugin id, such as `dontblameme/timed`.
    pub plugin_id: String,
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
    /// Time to wait for the first frame, in milliseconds.
    #[serde(default = "default_settle")]
    pub settle_ms: u64,
}

fn default_settle() -> u64 {
    800
}

impl Scenario {
    /// Reads a scenario from disk.
    pub fn load(path: &Path) -> Result<Self, BoxError> {
        let text = fs::read_to_string(path)?;
        Ok(serde_json::from_str(&text)?)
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
    let mut bar = None;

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
                    bar = Some(BarSpec {
                        name: Some("default".to_owned()),
                        center: vec![id.to_owned()],
                        ..BarSpec::default()
                    });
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

    Ok(Scenario {
        plugin: plugin_dir.to_path_buf(),
        plugin_id,
        bar,
        settings,
        plugin_settings,
        files: BTreeMap::new(),
        steps,
        settle_ms: default_settle(),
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

/// The IPC target for an entry kind when a step does not name one.
#[must_use]
pub fn inferred_target(kind: &str, bar_name: &str) -> String {
    match kind {
        "service" => "all".to_owned(),
        "widget" => format!("bar:{bar_name}"),
        "launcher_provider" => "launcher".to_owned(),
        "panel" => "panel".to_owned(),
        "layer" => "layer".to_owned(),
        "desktop_widget" => "desktop-widget".to_owned(),
        "shortcut" => "shortcut".to_owned(),
        _ => "all".to_owned(),
    }
}
