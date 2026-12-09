//! `noctalia-harness`: real-host parity for Noctalia plugins.
//!
//! The binary starts a private headless Umbriel compositor, the real Noctalia
//! shell, installs the plugin under test, drives real IPC events, and captures
//! real screenshots.

#![allow(clippy::excessive_nesting)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::process::ExitCode;

use noctalia_rs_harness::{
    CheckReport, ParityOptions, Scenario, check_dir, init,
};
use serde_json::json;

#[derive(Default)]
struct Args {
    positionals: Vec<String>,
    flags: BTreeMap<String, String>,
    bools: BTreeSet<String>,
}

impl Args {
    fn parse(raw: &[String]) -> Self {
        let mut args = Self::default();
        let mut index = 0usize;
        while index < raw.len() {
            let item = &raw[index];
            if let Some(rest) = item.strip_prefix("--") {
                let (key, inline) = match rest.split_once('=') {
                    Some((key, value)) => (key, Some(value.to_owned())),
                    None => (rest, None),
                };
                let key = key.to_owned();
                if let Some(value) = inline {
                    args.flags.insert(key, value);
                } else if index + 1 < raw.len()
                    && !raw[index + 1].starts_with("--")
                {
                    index = index.saturating_add(1);
                    args.flags.insert(key, raw[index].clone());
                } else {
                    args.bools.insert(key);
                }
            } else {
                args.positionals.push(item.clone());
            }
            index = index.saturating_add(1);
        }
        args
    }

    fn flag(&self, key: &str) -> Option<&str> {
        self.flags.get(key).map(String::as_str)
    }

    fn has(&self, key: &str) -> bool {
        self.bools.contains(key) || self.flags.contains_key(key)
    }
}

fn main() -> ExitCode {
    let args = Args::parse(&std::env::args().skip(1).collect::<Vec<_>>());
    let Some(command) = args.positionals.first().map(String::as_str) else {
        print_help();
        return ExitCode::SUCCESS;
    };
    let result = match command {
        "parity" => cmd_parity(&args),
        "init" => cmd_init(&args),
        "check" => cmd_check(&args),
        "schema" => cmd_schema(),
        "help" | "--help" | "-h" => {
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command {other}").into()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("noctalia-harness: {error}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!(
        "noctalia-harness {}\n\
         Real-host parity for Noctalia plugins.\n\n\
         Commands:\n\
           init    <plugin-dir> [--out scenario.json]\n\
           parity  <scenario.json> [--out shots] [--trace trace.json]\n\
                   [--keep] [--timeout 30]\n\
           check   <plugin-dir> [--helper PATH] [--json]\n\
           schema  Print an example scenario.\n\n\
         parity starts a private headless Umbriel compositor and the real\n\
         Noctalia shell. It never touches the running desktop and never posts a\n\
         real notification. Every scenario declares its bounds and at least one\n\
         expect step, which checks raw data from a command or a plugin data\n\
         file. Steps also inject real pointer clicks, typed text, and keys into\n\
         the private session, so a panel is driven the way a user drives it.\n\
         Screenshots are `grim -o HEADLESS-1` artifacts, not the verdict.",
        noctalia_rs_harness::version()
    );
}

fn cmd_init(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let plugin = args
        .positionals
        .get(1)
        .ok_or("init needs a plugin directory")?;
    let out = PathBuf::from(args.flag("out").unwrap_or("scenario.json"));
    let scenario = init(std::path::Path::new(plugin))?;
    scenario.save(&out)?;
    println!(
        "wrote {} for {} with {} steps",
        out.display(),
        scenario.plugin_id,
        scenario.steps.len()
    );
    Ok(())
}

fn cmd_parity(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let path = args
        .positionals
        .get(1)
        .ok_or("parity needs a scenario path")?;
    let scenario = Scenario::load(std::path::Path::new(path))?;
    let options = ParityOptions {
        out: PathBuf::from(args.flag("out").unwrap_or("shots")),
        trace: if args.has("no-trace") {
            None
        } else {
            Some(PathBuf::from(args.flag("trace").unwrap_or("trace.json")))
        },
        keep: args.has("keep"),
        timeout_secs: args
            .flag("timeout")
            .and_then(|value| value.parse().ok())
            .unwrap_or(30),
    };
    let report = noctalia_rs_harness::run(&scenario, &options)?;
    println!(
        "{} steps, {} shots{}",
        report.steps.len(),
        report.shots.len(),
        report
            .root
            .as_ref()
            .map(|root| format!(", kept {root}"))
            .unwrap_or_default()
    );
    for step in &report.steps {
        if let Some(shot) = &step.shot {
            println!("shot {} {}", shot.name, shot.path);
        }
        if let Some(check) = &step.expect {
            println!(
                "expect {} {} {}",
                check.source,
                if check.passed { "ok" } else { "FAIL" },
                check.expected
            );
            if !check.passed {
                let observed = step.stdout.trim();
                println!(
                    "  observed {}",
                    if observed.is_empty() {
                        "<empty>"
                    } else {
                        observed
                    }
                );
            }
        }
        if step.status.is_some_and(|status| status != 0) {
            println!(
                "step {} failed: {} {}",
                step.action, step.stdout, step.stderr
            );
        }
    }
    if !report.layers.is_empty() {
        println!("layers: {}", report.layers.join(" | "));
    }
    if report.passed() {
        println!("PASS");
        Ok(())
    } else {
        for failure in &report.failures {
            println!("FAIL {failure}");
        }
        Err(format!("{} failure(s)", report.failures.len()).into())
    }
}

fn cmd_check(args: &Args) -> Result<(), Box<dyn std::error::Error>> {
    let dir = args
        .positionals
        .get(1)
        .ok_or("check needs a plugin directory")?;
    let helper = args.flag("helper").map(PathBuf::from);
    let report = check_dir(std::path::Path::new(dir), helper.as_deref())?;
    print_check(&report, args.has("json"))?;
    if report.passed() {
        Ok(())
    } else {
        Err(format!("{} check error(s)", report.errors.len()).into())
    }
}

fn print_check(
    report: &CheckReport,
    json: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    if json {
        println!("{}", serde_json::to_string_pretty(report)?);
        return Ok(());
    }
    println!("{} files, {} entries", report.files, report.entries.len());
    for warning in &report.warnings {
        println!("warning: {warning}");
    }
    for error in &report.errors {
        println!("error: {error}");
    }
    Ok(())
}

fn cmd_schema() -> Result<(), Box<dyn std::error::Error>> {
    let value = json!({
        "$comment": "noctalia-harness parity scenario",
        "plugin": "./dist",
        "plugin_id": "dontblameme/timed",
        "bounds": { "timeout_ms": 30000, "max_wait_ms": 15000 },
        "bar": {
            "name": "default",
            "start": [],
            "center": ["timed_indicator"],
            "end": []
        },
        "settings": {
            "show_text": true,
            "show_progress": true
        },
        "steps": [
            { "send": { "entry": "service", "event": "load", "target": "all" } },
            { "send": { "entry": "service", "event": "start", "target": "all", "payload": "5m tea" } },
            { "send": { "entry": "timed_indicator", "event": "render", "target": "bar:default" } },
            { "shot": "bar" },
            { "expect": { "file": "timers.json", "json": { "timers": [ { "label": "5m", "message": "tea" } ] } } },
            { "panel_open": "dontblameme/timed:panel" },
            { "click": { "x": 640, "y": 31 } },
            { "type": "5m tea" },
            { "key": "Return" },
            { "shot": "panel" },
            { "expect": { "run": "noctalia msg status", "json": { "activePanelId": "dontblameme/timed:panel" } } },
            { "panel_close": "" },
            { "panel_open": "launcher" },
            { "send": { "entry": "launcher", "event": "query", "target": "launcher", "payload": { "text": "5m" } } },
            { "shot": "launcher" }
        ]
    });
    println!("{}", serde_json::to_string_pretty(&value)?);
    Ok(())
}
