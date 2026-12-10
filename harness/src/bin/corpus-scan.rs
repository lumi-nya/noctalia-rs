//! `corpus-scan`: compile every entry of a plugin corpus in strict,
//! auto, and off mode and write the per-entry blocker report as JSON.
//!
//! Usage: `corpus-scan <corpus-dir> --out report.json [--sha LABEL] [--modes strict,auto,off]`
//! The corpus path is canonicalized to an absolute path before any
//! plugin is read, so `include_str!` resolution matches a real build.

#![allow(clippy::excessive_nesting)]
use std::path::PathBuf;
use std::process::ExitCode;

use noctalia_rs_harness::corpus_scan::{Mode, scan_corpus};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("corpus-scan: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut positional: Vec<String> = Vec::new();
    let mut out: Option<PathBuf> = None;
    let mut sha = String::new();
    let mut modes = vec![Mode::Strict, Mode::Auto, Mode::Off];
    let mut index = 0;
    while index < args.len() {
        let arg = &args[index];
        match arg.as_str() {
            "--help" | "-h" => {
                println!(
                    "usage: corpus-scan <corpus-dir> --out report.json [--sha LABEL] [--modes strict,auto,off]"
                );
                return Ok(());
            }
            "--out" | "--sha" | "--modes" => {
                index += 1;
                let value = args
                    .get(index)
                    .ok_or_else(|| format!("{arg} needs a value"))?;
                match arg.as_str() {
                    "--out" => out = Some(PathBuf::from(value)),
                    "--sha" => sha = value.clone(),
                    _ => {
                        modes.clear();
                        for part in value.split(',') {
                            modes.push(Mode::parse(part.trim()).ok_or_else(
                                || format!("unknown mode {part}"),
                            )?);
                        }
                    }
                }
            }
            other if other.starts_with("--") => {
                return Err(format!("unknown flag {other}").into());
            }
            other => positional.push(other.to_owned()),
        }
        index += 1;
    }
    let corpus = positional
        .first()
        .ok_or("corpus-scan needs a corpus directory")?;
    let out = out.ok_or("corpus-scan needs --out <report.json>")?;
    if positional.len() > 1 {
        return Err("corpus-scan takes one corpus directory".into());
    }
    let report = scan_corpus(std::path::Path::new(corpus), &sha, &modes)?;
    if let Some(parent) = out.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(&out, serde_json::to_string_pretty(&report)?)?;
    for (mode, summary) in &report.summary {
        println!(
            "{mode}: entries {} generated {} scripts {} parse {} work {} blocked {} bridged {} fatal {}",
            summary.entries,
            summary.generated,
            summary.scripts,
            summary.parse_ok,
            summary.work_ok,
            summary.blocked,
            summary.bridged,
            summary.fatal
        );
    }
    println!("wrote {}", out.display());
    Ok(())
}
