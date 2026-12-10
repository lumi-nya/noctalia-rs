//! Build-time boundary report.
//!
//! The report is written beside `generated.rs` so a build or a CI job can see
//! how each entry was compiled without reading the generated source again.

use std::error::Error;
use std::fs;
use std::path::Path;

use noctalia_rs_compiler::BoundaryReport as CompilerReport;
use std::collections::BTreeMap;

use serde::Serialize;

type BoxError = Box<dyn Error>;

pub(crate) const REPORT_FILE: &str = "noctalia-boundary-report.json";

/// Collects one record per declared entry.
#[derive(Serialize)]
struct Entry {
    id: String,
    compiled: bool,
    compiled_functions: usize,
    native_functions: usize,
    helper_calls_per_event: BTreeMap<String, usize>,
    generated_bytes: usize,
}

#[derive(Serialize)]
struct Report<'a> {
    version: u32,
    mode: &'a str,
    entries: &'a [Entry],
}

pub(crate) struct BuildReport {
    mode: &'static str,
    entries: Vec<Entry>,
}

impl BuildReport {
    pub(crate) const fn new(mode: &'static str) -> Self {
        Self {
            mode,
            entries: Vec::new(),
        }
    }

    pub(crate) fn push_compiled(&mut self, id: &str, report: &CompilerReport) {
        self.entries.push(Entry {
            id: id.to_owned(),
            compiled: true,
            compiled_functions: report.compiled_functions,
            native_functions: report.native_functions,
            helper_calls_per_event: report.helper_calls_per_event.clone(),
            generated_bytes: report.generated_bytes,
        });
    }

    /// Records an entry that runs a hand-written Luau script or stays native
    /// because the compile mode is `off`. `script` is the file name staging
    /// copies, already validated, so an entry without an `entry` override
    /// measures its own file. Only the length is read, never the contents.
    pub(crate) fn push_uncompiled(
        &mut self,
        id: &str,
        source: &Path,
        script: &str,
    ) -> Result<(), BoxError> {
        let bytes = if script.is_empty() {
            0
        } else {
            fs::metadata(source.join(script))
                .map_or(0, |meta| usize::try_from(meta.len()).unwrap_or(0))
        };
        self.entries.push(Entry {
            id: id.to_owned(),
            compiled: false,
            compiled_functions: 0,
            native_functions: 0,
            helper_calls_per_event: BTreeMap::new(),
            generated_bytes: bytes,
        });
        Ok(())
    }

    pub(crate) fn write(&self, out_dir: &Path) -> Result<(), BoxError> {
        let report = Report {
            version: 1,
            mode: self.mode,
            entries: &self.entries,
        };
        let target = out_dir.join(REPORT_FILE);
        let staging = out_dir.join(format!("{REPORT_FILE}.partial"));
        fs::write(
            &staging,
            format!("{}\n", serde_json::to_string_pretty(&report)?),
        )?;
        fs::rename(staging, target)?;
        Ok(())
    }

    /// Removes a report left behind by an earlier build with reporting on.
    pub(crate) fn clear(out_dir: &Path) -> Result<(), BoxError> {
        let target = out_dir.join(REPORT_FILE);
        if target.exists() {
            fs::remove_file(target)?;
        }
        Ok(())
    }
}
