//! Runs the real host on a private headless compositor.
//!
//! Umbriel is a wlroots compositor. `WLR_BACKENDS=headless` gives it one
//! `HEADLESS-1` output with no window, no monitor, and no session bus services.
//! Noctalia runs in the foreground on that display. The plugin is installed as
//! a path source, driven through `noctalia msg`, and captured with `grim`.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::Value;
use tempfile::{Builder, TempDir};
use toml::Value as Toml;

use crate::scenario::{Expect, Scenario, Step};

type BoxError = Box<dyn std::error::Error>;

/// How the parity run should write its artifacts.
#[derive(Clone, Debug)]
pub struct ParityOptions {
    /// Directory for screenshots. Defaults to `<scratch>/shots`.
    pub out: PathBuf,
    /// Write the trace here.
    pub trace: Option<PathBuf>,
    /// Keep the scratch directory for inspection.
    pub keep: bool,
    /// Startup timeout in seconds.
    pub timeout_secs: u64,
}

impl Default for ParityOptions {
    fn default() -> Self {
        Self {
            out: PathBuf::from("shots"),
            trace: Some(PathBuf::from("trace.json")),
            keep: false,
            timeout_secs: 30,
        }
    }
}

/// One captured screenshot.
#[derive(Clone, Debug, Serialize)]
pub struct Shot {
    /// Logical name from the step.
    pub name: String,
    /// File that was written.
    pub path: String,
}

/// One checked expectation.
#[derive(Clone, Debug, Serialize)]
pub struct ExpectTrace {
    /// Command or file the raw data came from.
    pub source: String,
    /// What was expected, rendered for a log line.
    pub expected: String,
    /// Whether the raw data satisfied the expectation.
    pub passed: bool,
}

/// One executed step.
#[derive(Clone, Debug, Serialize)]
pub struct TraceStep {
    /// Step kind, such as `send`, `shot`, or `panel_open`.
    pub action: String,
    /// Command that ran, when there was one.
    pub command: String,
    /// Exit status.
    pub status: Option<i32>,
    /// Standard output.
    pub stdout: String,
    /// Standard error.
    pub stderr: String,
    /// Screenshot written by this step.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shot: Option<Shot>,
    /// Raw-data check, when this step was an expectation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<ExpectTrace>,
}

/// The run result.
#[derive(Clone, Debug, Serialize)]
pub struct ParityReport {
    /// Plugin id.
    pub plugin_id: String,
    /// Steps that ran.
    pub steps: Vec<TraceStep>,
    /// Screenshots written.
    pub shots: Vec<Shot>,
    /// Layer surfaces at the end.
    pub layers: Vec<String>,
    /// Problems that must fail the run.
    pub failures: Vec<String>,
    /// Scratch directory, when kept.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub root: Option<String>,
}

impl ParityReport {
    /// Whether the run passed.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.failures.is_empty()
    }
}

struct Sandbox {
    root: TempDir,
    runtime: TempDir,
    config: PathBuf,
    data: PathBuf,
    state: PathBuf,
    cache: PathBuf,
    home: PathBuf,
    logs: PathBuf,
    display: String,
    socket: PathBuf,
    /// Pixel size of the headless output the shell draws on.
    output: (u32, u32),
    umbriel: Option<Child>,
    noctalia: Option<Child>,
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn stop_child(child: &mut Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            let _ = Command::new("kill")
                .args(["-TERM", &format!("-{pid}")])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

impl Sandbox {
    fn start(scenario: &Scenario, timeout: Duration) -> Result<Self, BoxError> {
        let root = Builder::new().prefix("noctalia-harness-").tempdir()?;
        let runtime_base = std::env::var("XDG_RUNTIME_DIR")
            .ok()
            .filter(|value| Path::new(value).is_dir())
            .unwrap_or_else(|| "/tmp".to_owned());
        let runtime = Builder::new().prefix("nh-").tempdir_in(runtime_base)?;
        let plugins = root.path().join("plugins");
        let config = root.path().join("config/noctalia");
        let data = root.path().join("data");
        let state = root.path().join("state");
        let cache = root.path().join("cache");
        let home = root.path().join("home");
        let logs = root.path().join("logs");
        for dir in [&plugins, &config, &data, &state, &cache, &home, &logs] {
            fs::create_dir_all(dir)?;
        }
        fs::create_dir_all(state.join("noctalia"))?;
        fs::create_dir_all(home.join(".local/state/noctalia"))?;
        fs::write(state.join("noctalia/.setup-complete"), "")?;
        fs::write(home.join(".local/state/noctalia/.setup-complete"), "")?;
        let plugin_data = state
            .join("noctalia/plugins/data")
            .join(&scenario.plugin_id);
        fs::create_dir_all(&plugin_data)?;
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |elapsed| {
                i64::try_from(elapsed.as_millis()).unwrap_or(i64::MAX)
            });
        for (name, content) in &scenario.files {
            let target = plugin_data.join(name);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::write(target, expand_time_templates(content, now_ms))?;
        }

        let slug = scenario
            .plugin_id
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '_' })
            .collect::<String>();
        let plugin_dir = plugins.join(slug);
        copy_dir(&scenario.plugin, &plugin_dir)?;
        if !plugin_dir.join("plugin.toml").is_file() {
            return Err(format!(
                "{} has no plugin.toml",
                scenario.plugin.display()
            )
            .into());
        }

        write_umbriel_config(&root.path().join("umbriel.toml"))?;
        write_dbus_config(&root.path().join("dbus.conf"))?;
        write_noctalia_config(scenario, &config.join("config.toml"), &plugins)?;

        let display = "wayland-0".to_owned();
        let socket = runtime.path().join("umbriel-wayland-0.sock");
        let log_path = logs.join("umbriel.log");
        let log = fs::File::create(&log_path)?;
        let mut command = Command::new("umbriel");
        command
            .arg("-c")
            .arg(root.path().join("umbriel.toml"))
            .env("XDG_RUNTIME_DIR", runtime.path())
            .env("WAYLAND_DISPLAY", &display)
            .env("WLR_BACKENDS", "headless")
            .env("WLR_HEADLESS_OUTPUTS", "1")
            .env_remove("UMBRIEL_SOCKET")
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let umbriel = command
            .spawn()
            .map_err(|error| format!("could not start umbriel: {error}"))?;
        let mut sandbox = Self {
            output: (0, 0),
            root,
            runtime,
            config,
            data,
            state,
            cache,
            home,
            logs,
            display,
            socket,
            umbriel: Some(umbriel),
            noctalia: None,
        };
        if !wait_until(timeout, || sandbox.socket.exists()) {
            return Err(format!(
                "umbriel did not create {}; log: {}",
                sandbox.socket.display(),
                sandbox.logs.join("umbriel.log").display()
            )
            .into());
        }
        sandbox.umbriel_settle()?;
        sandbox.wait_for_output(timeout)?;
        sandbox.start_noctalia(scenario, timeout)?;
        Ok(sandbox)
    }

    fn env(&self) -> [(&str, std::ffi::OsString); 3] {
        [
            (
                "XDG_RUNTIME_DIR",
                self.runtime.path().as_os_str().to_owned(),
            ),
            ("WAYLAND_DISPLAY", self.display.clone().into()),
            ("UMBRIEL_SOCKET", self.socket.as_os_str().to_owned()),
        ]
    }

    fn run(&self, program: &str, args: &[&str]) -> Result<Output, BoxError> {
        let mut command = Command::new(program);
        command.args(args);
        for (key, value) in self.env() {
            command.env(key, value);
        }
        let output = command
            .output()
            .map_err(|error| format!("could not run {program}: {error}"))?;
        Ok(Output {
            status: output.status.code(),
            stdout: String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        })
    }

    /// Pointer and keyboard injection into this session's display.
    fn input(&self) -> crate::input::Session {
        crate::input::Session::new(
            crate::input::Session::socket(self.runtime.path(), &self.display),
            self.output,
        )
    }

    fn umbriel_settle(&self) -> Result<(), BoxError> {
        let _ = self.run("umbriel", &["settle"])?;
        Ok(())
    }

    fn plugin_data(&self, scenario: &Scenario) -> PathBuf {
        self.state
            .join("noctalia/plugins/data")
            .join(&scenario.plugin_id)
    }

    fn wait_for_output(&mut self, timeout: Duration) -> Result<(), BoxError> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let output = self.run("umbriel", &["outputs"])?;
            if output.stdout.contains("HEADLESS-1")
                && let Some(size) = current_mode(&output.stdout)
            {
                self.output = size;
                return Ok(());
            }
            sleep(Duration::from_millis(100));
        }
        Err("headless output did not appear".into())
    }

    fn start_noctalia(
        &mut self,
        scenario: &Scenario,
        timeout: Duration,
    ) -> Result<(), BoxError> {
        let log_path = self.logs.join("noctalia.log");
        let log = fs::File::create(&log_path)?;
        let dbus = self.root.path().join("dbus.conf");
        let mut command = Command::new("dbus-run-session");
        command
            .arg("--config-file")
            .arg(&dbus)
            .arg("--")
            .arg("bash")
            .arg("-c")
            .arg("exec noctalia")
            .env("HOME", &self.home)
            .env("XDG_RUNTIME_DIR", self.runtime.path())
            .env("WAYLAND_DISPLAY", &self.display)
            .env("UMBRIEL_SOCKET", &self.socket)
            .env(
                "NOCTALIA_CONFIG_HOME",
                self.config.parent().unwrap_or(&self.config),
            )
            .env("NOCTALIA_DATA_HOME", &self.data)
            .env("NOCTALIA_CACHE_HOME", &self.cache)
            .env("NOCTALIA_STATE_HOME", &self.state)
            .env(
                "XDG_CONFIG_HOME",
                self.config.parent().unwrap_or(&self.config),
            )
            .env("XDG_DATA_HOME", &self.data)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_SESSION_TYPE", "wayland")
            .env("XDG_SESSION_CLASS", "user")
            .env("XDG_SESSION_DESKTOP", "umbriel")
            .env("XDG_CURRENT_DESKTOP", "umbriel")
            .env_remove("XDG_SESSION_ID")
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt as _;
            command.process_group(0);
        }
        let child = command
            .spawn()
            .map_err(|error| format!("could not start noctalia: {error}"))?;
        self.noctalia = Some(child);
        let ipc = self
            .runtime
            .path()
            .join(format!("noctalia-{}.sock", self.display));
        if !wait_until(timeout, || ipc.exists()) {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!(
                "noctalia did not start; last log:\n{}",
                tail(&log, 40)
            )
            .into());
        }
        let bar_name =
            scenario.bar.as_ref().map_or("default", |bar| bar.name());
        let layer = format!("noctalia-bar-{bar_name}");
        let ready = wait_until(timeout, || {
            self.run("umbriel", &["layers"])
                .is_ok_and(|output| output.stdout.contains(&layer))
        });
        if !ready {
            let log = fs::read_to_string(&log_path).unwrap_or_default();
            return Err(format!(
                "bar {bar_name} did not appear; last log:\n{}",
                tail(&log, 40)
            )
            .into());
        }
        let _ = self.run("noctalia", &["msg", "panel-close", "setup-wizard"]);
        let _ = self.umbriel_settle();
        let plugins = self.run("noctalia", &["msg", "plugins", "list"])?;
        if !plugins.stdout.contains(&scenario.plugin_id) {
            return Err(format!(
                "plugin {} was not loaded:\n{}{}",
                scenario.plugin_id, plugins.stdout, plugins.stderr
            )
            .into());
        }
        Ok(())
    }

    fn shutdown(&mut self) {
        if let Some(child) = self.noctalia.as_mut() {
            stop_child(child);
        }
        self.noctalia = None;
        if let Some(child) = self.umbriel.as_mut() {
            stop_child(child);
        }
        self.umbriel = None;
    }

    fn layers(&self) -> Vec<String> {
        self.run("umbriel", &["layers"])
            .map(|output| {
                output
                    .stdout
                    .lines()
                    .filter(|line| !line.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }
}

struct Output {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

fn wait_until(timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return true;
        }
        sleep(Duration::from_millis(100));
    }
    false
}

/// Reads the current mode of the headless output from `umbriel outputs`.
fn current_mode(text: &str) -> Option<(u32, u32)> {
    let mut lines =
        text.lines().skip_while(|line| !line.contains("HEADLESS-1"));
    lines.next()?;
    let mode = lines
        .find(|line| line.contains("(current)"))?
        .split_whitespace()
        .next()?;
    let (width, height) = mode.split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

fn tail(text: &str, lines: usize) -> String {
    let all = text.lines().collect::<Vec<_>>();
    all[all.len().saturating_sub(lines)..].join("\n")
}

fn write_umbriel_config(path: &Path) -> Result<(), BoxError> {
    let mut root = toml::Table::new();
    let mut general = toml::Table::new();
    general.insert("show_cheatsheet".to_owned(), Toml::Boolean(false));
    root.insert("general".to_owned(), Toml::Table(general));
    let mut blur = toml::Table::new();
    blur.insert("enabled".to_owned(), Toml::Boolean(false));
    blur.insert("client_requests".to_owned(), Toml::Boolean(false));
    let mut appearance = toml::Table::new();
    appearance.insert("blur".to_owned(), Toml::Table(blur));
    root.insert("appearance".to_owned(), Toml::Table(appearance));
    fs::write(path, toml::to_string(&Toml::Table(root))?)?;
    Ok(())
}

fn write_dbus_config(path: &Path) -> Result<(), BoxError> {
    fs::write(
        path,
        r#"<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>EXTERNAL</auth>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
    <allow user="*"/>
  </policy>
</busconfig>
"#,
    )?;
    Ok(())
}

fn write_noctalia_config(
    scenario: &Scenario,
    path: &Path,
    plugins: &Path,
) -> Result<(), BoxError> {
    let mut root = toml::Table::new();

    let bar_name = scenario
        .bar
        .as_ref()
        .map_or("default", |bar| bar.name())
        .to_owned();
    let mut bar = toml::Table::new();
    bar.insert("background_opacity".to_owned(), Toml::Float(1.0));
    bar.insert("compositor_blur".to_owned(), Toml::Boolean(false));
    bar.insert("shadow".to_owned(), Toml::Boolean(false));
    bar.insert("thickness".to_owned(), Toml::Integer(42));
    bar.insert("margin_edge".to_owned(), Toml::Integer(10));
    bar.insert("margin_ends".to_owned(), Toml::Integer(90));
    bar.insert("padding".to_owned(), Toml::Integer(24));
    bar.insert("radius".to_owned(), Toml::Integer(10));
    bar.insert("scale".to_owned(), Toml::Float(1.0));
    bar.insert("widget_spacing".to_owned(), Toml::Integer(12));
    if let Some(spec) = &scenario.bar {
        bar.insert("start".to_owned(), string_array(&spec.start));
        bar.insert("center".to_owned(), string_array(&spec.center));
        bar.insert("end".to_owned(), string_array(&spec.end));
    } else {
        bar.insert("start".to_owned(), string_array(&[]));
        bar.insert("center".to_owned(), string_array(&[]));
        bar.insert("end".to_owned(), string_array(&[]));
    }
    let mut bars = toml::Table::new();
    bars.insert(bar_name.clone(), Toml::Table(bar));
    root.insert("bar".to_owned(), Toml::Table(bars));

    let mut widgets = toml::Table::new();
    for widget in scenario
        .bar
        .as_ref()
        .map(|bar| {
            bar.start
                .iter()
                .chain(bar.center.iter())
                .chain(bar.end.iter())
                .cloned()
                .collect::<Vec<_>>()
        })
        .unwrap_or_default()
    {
        let mut table = toml::Table::new();
        table.insert(
            "type".to_owned(),
            Toml::String(format!("{}:{}", scenario.plugin_id, widget)),
        );
        for (key, value) in &scenario.settings {
            table.insert(key.clone(), value.clone());
        }
        widgets.insert(widget, Toml::Table(table));
    }
    root.insert("widget".to_owned(), Toml::Table(widgets));

    let mut plugin_settings = toml::Table::new();
    for (key, value) in &scenario.plugin_settings {
        plugin_settings.insert(key.clone(), value.clone());
    }
    let mut per_plugin = toml::Table::new();
    per_plugin.insert(scenario.plugin_id.clone(), Toml::Table(plugin_settings));
    root.insert("plugin_settings".to_owned(), Toml::Table(per_plugin));

    let mut plugins_table = toml::Table::new();
    plugins_table.insert(
        "enabled".to_owned(),
        string_array(std::slice::from_ref(&scenario.plugin_id)),
    );
    let mut source = toml::Table::new();
    source.insert("enabled".to_owned(), Toml::Boolean(true));
    source.insert("kind".to_owned(), Toml::String("path".to_owned()));
    source.insert(
        "location".to_owned(),
        Toml::String(plugins.to_string_lossy().into_owned()),
    );
    source.insert("name".to_owned(), Toml::String("harness".to_owned()));
    plugins_table
        .insert("source".to_owned(), Toml::Array(vec![Toml::Table(source)]));
    root.insert("plugins".to_owned(), Toml::Table(plugins_table));

    let mut shell = toml::Table::new();
    shell.insert(
        "font_family".to_owned(),
        Toml::String("DejaVu Sans".to_owned()),
    );
    shell.insert("setup_wizard_enabled".to_owned(), Toml::Boolean(false));
    root.insert("shell".to_owned(), Toml::Table(shell));

    let mut theme = toml::Table::new();
    theme.insert("source".to_owned(), Toml::String("builtin".to_owned()));
    theme.insert("builtin".to_owned(), Toml::String("Catppuccin".to_owned()));
    theme.insert("mode".to_owned(), Toml::String("dark".to_owned()));
    root.insert("theme".to_owned(), Toml::Table(theme));

    let mut wallpaper = toml::Table::new();
    wallpaper.insert("enabled".to_owned(), Toml::Boolean(false));
    root.insert("wallpaper".to_owned(), Toml::Table(wallpaper));

    fs::write(path, toml::to_string(&Toml::Table(root))?)?;
    Ok(())
}

fn string_array(values: &[String]) -> Toml {
    Toml::Array(values.iter().cloned().map(Toml::String).collect())
}

fn expand_time_templates(content: &str, now: i64) -> String {
    let mut out = content.replace("{{now_ms}}", &now.to_string());
    loop {
        let start = match out.find("{{now+") {
            Some(index) => index,
            None => match out.find("{{now-") {
                Some(index) => index,
                None => break,
            },
        };
        let Some(end_rel) = out[start..].find("}}") else {
            break;
        };
        let end = start + end_rel;
        let expr = &out[start + 2..end];
        let value = expr
            .strip_prefix("now+")
            .and_then(|rest| rest.parse::<i64>().ok())
            .map(|delta| now.saturating_add(delta))
            .or_else(|| {
                expr.strip_prefix("now-")
                    .and_then(|rest| rest.parse::<i64>().ok())
                    .map(|delta| now.saturating_sub(delta))
            });
        let Some(value) = value else {
            break;
        };
        out.replace_range(start..=end + 1, &value.to_string());
    }
    out
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), BoxError> {
    if !from.is_dir() {
        return Err(format!("{} is not a directory", from.display()).into());
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let source = entry.path();
        let target = to.join(entry.file_name());
        if source.is_dir() {
            copy_dir(&source, &target)?;
        } else {
            fs::copy(&source, &target)?;
        }
    }
    Ok(())
}

/// Runs one parity scenario.
pub fn run(
    scenario: &Scenario,
    options: &ParityOptions,
) -> Result<ParityReport, BoxError> {
    let timeout = Duration::from_secs(options.timeout_secs);
    let mut sandbox = Sandbox::start(scenario, timeout)?;
    let out = if options.out.is_absolute() {
        options.out.clone()
    } else {
        std::env::current_dir()?.join(&options.out)
    };
    fs::create_dir_all(&out)?;
    let mut report = ParityReport {
        plugin_id: scenario.plugin_id.clone(),
        steps: Vec::new(),
        shots: Vec::new(),
        layers: Vec::new(),
        failures: Vec::new(),
        root: None,
    };
    let mut waited = 0_u64;
    let started = Instant::now();
    for step in &scenario.steps {
        if let Some(ms) = step.wait {
            waited = waited.saturating_add(ms);
            if waited > scenario.bounds.max_wait_ms {
                report.failures.push(format!(
                    "waits reached {waited}ms, over the max_wait_ms bound of {}",
                    scenario.bounds.max_wait_ms
                ));
                break;
            }
        }
        match execute(&sandbox, scenario, step, &out) {
            Ok(trace) => {
                if let Some(shot) = &trace.shot {
                    report.shots.push(shot.clone());
                }
                if let Some(check) = &trace.expect
                    && !check.passed
                {
                    let detail = if !trace.stderr.is_empty() {
                        clip(&trace.stderr, 400)
                    } else if trace.stdout.trim().is_empty() {
                        "<empty>".to_owned()
                    } else {
                        clip(&trace.stdout, 400)
                    };
                    report.failures.push(format!(
                        "{} did not satisfy {}: {detail}",
                        check.source, check.expected
                    ));
                }
                report.steps.push(trace);
            }
            Err(error) => {
                report.failures.push(error.to_string());
                report.steps.push(TraceStep {
                    action: "error".to_owned(),
                    command: String::new(),
                    status: None,
                    stdout: String::new(),
                    stderr: error.to_string(),
                    shot: None,
                    expect: None,
                });
            }
        }
        let elapsed =
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        if elapsed > scenario.bounds.timeout_ms {
            report.failures.push(format!(
                "steps ran for {elapsed}ms, over the timeout_ms bound of {}",
                scenario.bounds.timeout_ms
            ));
            break;
        }
    }
    report.layers = sandbox.layers();
    if options.keep {
        report.root = Some(sandbox.root.path().to_string_lossy().into_owned());
        sandbox.shutdown();
        std::mem::forget(sandbox);
    }
    if let Some(path) = &options.trace {
        let path = if path.is_absolute() {
            path.clone()
        } else {
            std::env::current_dir()?.join(path)
        };
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(&report)?;
        fs::write(path, format!("{text}\n"))?;
    }
    Ok(report)
}

/// Reads one raw-data source and checks it.
fn check(
    sandbox: &Sandbox,
    scenario: &Scenario,
    expect: &Expect,
) -> Result<TraceStep, BoxError> {
    let source = expect
        .command()
        .or_else(|| expect.path())
        .unwrap_or_default()
        .to_owned();
    let mut stdout = String::new();
    let mut stderr = String::new();
    let mut status = Some(0);
    if let Some(command) = expect.command() {
        let words = command.split_whitespace().collect::<Vec<_>>();
        let Some((program, args)) = words.split_first() else {
            return Err(format!("{command} is empty").into());
        };
        let output = sandbox.run(program, args)?;
        if output.status != Some(0) {
            return Err(format!(
                "{command} failed: {} {}",
                output.stdout, output.stderr
            )
            .into());
        }
        stdout = output.stdout;
    } else if let Some(path) = expect.path() {
        let path = if Path::new(path).is_absolute() {
            PathBuf::from(path)
        } else {
            sandbox.plugin_data(scenario).join(path)
        };
        match fs::read_to_string(&path) {
            Ok(text) => stdout = text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                status = Some(1);
                stderr = format!("{}: {error}", path.display());
            }
        }
    }
    let passed = status == Some(0) && expect.matches(&stdout);
    Ok(TraceStep {
        action: "expect".to_owned(),
        command: source.clone(),
        status,
        stdout,
        stderr,
        shot: None,
        expect: Some(ExpectTrace {
            source,
            expected: expect.expected(),
            passed,
        }),
    })
}

/// Shortens long raw data for a failure message.
fn clip(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max {
        return trimmed.to_owned();
    }
    let head = trimmed.chars().take(max).collect::<String>();
    format!("{head}...")
}

#[allow(clippy::too_many_arguments)]
fn execute(
    sandbox: &Sandbox,
    scenario: &Scenario,
    step: &Step,
    out: &Path,
) -> Result<TraceStep, BoxError> {
    if let Some(expect) = &step.expect {
        return check(sandbox, scenario, expect);
    }
    if let Some(click) = &step.click {
        let button = crate::input::Button::parse(click.button())?;
        sandbox.input().click((click.x, click.y), button)?;
        return Ok(TraceStep {
            action: "click".to_owned(),
            command: format!(
                "pointer click {} {} {}",
                click.x,
                click.y,
                click.button()
            ),
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            shot: None,
            expect: None,
        });
    }
    if let Some(text) = &step.type_text {
        sandbox.input().type_text(text)?;
        return Ok(TraceStep {
            action: "type".to_owned(),
            command: format!("keyboard type {text:?}"),
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            shot: None,
            expect: None,
        });
    }
    if let Some(key) = &step.key {
        sandbox.input().press_key(key)?;
        return Ok(TraceStep {
            action: "key".to_owned(),
            command: format!("keyboard key {key}"),
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            shot: None,
            expect: None,
        });
    }
    if let Some(send) = &step.send {
        let target = send.target.clone().unwrap_or_else(|| "all".to_owned());
        let selector = format!("{}:{}", scenario.plugin_id, send.entry);
        let mut args = vec![
            "msg".to_owned(),
            "plugin".to_owned(),
            selector,
            target,
            send.event.clone(),
        ];
        if let Some(payload) = &send.payload {
            args.push(match payload {
                Value::String(text) => text.clone(),
                other => serde_json::to_string(other)?,
            });
        }
        let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = sandbox.run("noctalia", &refs)?;
        let trace = TraceStep {
            action: "send".to_owned(),
            command: format!("noctalia {}", refs.join(" ")),
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
            shot: None,
            expect: None,
        };
        if trace.status != Some(0) {
            return Err(format!(
                "{} failed: {} {}",
                trace.command, trace.stdout, trace.stderr
            )
            .into());
        }
        return Ok(trace);
    }
    if let Some(name) = &step.shot {
        sandbox.umbriel_settle()?;
        let path = out.join(format!("{name}.png"));
        let output = sandbox
            .run("grim", &["-o", "HEADLESS-1", &path.to_string_lossy()])?;
        let shot = Shot {
            name: name.clone(),
            path: path.to_string_lossy().into_owned(),
        };
        if output.status != Some(0) {
            return Err(format!(
                "grim failed: {} {}",
                output.stdout, output.stderr
            )
            .into());
        }
        return Ok(TraceStep {
            action: "shot".to_owned(),
            command: format!("grim -o HEADLESS-1 {}", path.display()),
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
            shot: Some(shot),
            expect: None,
        });
    }
    if let Some(id) = &step.panel_open {
        let mut args =
            vec!["msg".to_owned(), "panel-open".to_owned(), id.clone()];
        if let Some(context) = &step.panel_open_context {
            args.push(context.clone());
        }
        let refs = args.iter().map(String::as_str).collect::<Vec<_>>();
        let output = sandbox.run("noctalia", &refs)?;
        let trace = TraceStep {
            action: "panel_open".to_owned(),
            command: format!("noctalia {}", refs.join(" ")),
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
            shot: None,
            expect: None,
        };
        if trace.status != Some(0) {
            return Err(format!("{id} did not open: {}", trace.stderr).into());
        }
        return Ok(trace);
    }
    if let Some(id) = &step.panel_close {
        let mut args = vec!["msg", "panel-close"];
        if !id.is_empty() {
            args.push(id);
        }
        let output = sandbox.run("noctalia", &args)?;
        let trace = TraceStep {
            action: "panel_close".to_owned(),
            command: format!("noctalia {}", args.join(" ")),
            status: output.status,
            stdout: output.stdout,
            stderr: output.stderr,
            shot: None,
            expect: None,
        };
        if trace.status != Some(0) {
            return Err(format!(
                "{} failed: {} {}",
                trace.command, trace.stdout, trace.stderr
            )
            .into());
        }
        return Ok(trace);
    }
    if step.settle.unwrap_or(false) {
        sandbox.umbriel_settle()?;
        return Ok(TraceStep {
            action: "settle".to_owned(),
            command: "umbriel settle".to_owned(),
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            shot: None,
            expect: None,
        });
    }
    if let Some(ms) = step.wait {
        sleep(Duration::from_millis(ms));
        return Ok(TraceStep {
            action: "wait".to_owned(),
            command: format!("sleep {ms}ms"),
            status: Some(0),
            stdout: String::new(),
            stderr: String::new(),
            shot: None,
            expect: None,
        });
    }
    Err("empty scenario step".into())
}

/// Writes a trace next to the screenshots for a human or agent.
pub fn write_summary(
    report: &ParityReport,
    path: &Path,
) -> Result<(), BoxError> {
    let mut file = fs::File::create(path)?;
    for shot in &report.shots {
        writeln!(file, "{} {}", shot.name, shot.path)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::current_mode;

    #[test]
    fn current_mode_reads_the_headless_output() {
        let text = "eDP-1 \"Screen\"\n  Modes:\n    2560x1600 @ 165.000 Hz (current)\n\
                    HEADLESS-1 \"Headless output 1\"\n  Modes:\n    1280x720 @ 0.000 Hz (current)\n";
        assert_eq!(current_mode(text), Some((1280, 720)));
    }

    #[test]
    fn current_mode_needs_a_current_mode() {
        let text = "HEADLESS-1 \"Headless output 1\"\n  Modes:\n";
        assert_eq!(current_mode(text), None);
    }
}
