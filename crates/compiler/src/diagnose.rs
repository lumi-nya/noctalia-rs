//! All pipeline blockers for one handler, for corpus scans.
//!
//! `compile` stops at the first compat, effect, or emitter error. A scan
//! needs the whole picture per entry, so this runs each stage the way
//! `compile` does and collects what that stage reports. Stages stay
//! independent probes: a compat rejection does not hide an effect finding
//! or a typed-frontend rejection, and neither hides the other.
//!
//! Completeness per stage. Compat collects every rejection in every file.
//! Effects collects every finding `effects::classify_program` returns,
//! which is at most one per reachable function because that classifier
//! keeps only the first finding per function. The typed frontend stops
//! at its first error. The emitter is not probed here at all: callers run
//! `compile` themselves and record its first error as the emitter
//! blocker, and only when no earlier stage already explains that error.

use std::collections::BTreeSet;

use syn::File;

use crate::program::Program;
use crate::{Error, Options, compat, effects};

/// One stage's reason an entry cannot compile, with its source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Blocker {
    /// Pipeline stage: `compat`, `effects`, `program`, or `typed-frontend`.
    pub stage: &'static str,
    pub message: String,
    pub line: usize,
    pub column: usize,
    /// Module path the position belongs to, when not the compiled file.
    pub file: Option<String>,
    pub fatal: bool,
    /// Whether this stage reported every blocker it found. The typed
    /// frontend and program stages stop at one error, so they set false.
    pub complete: bool,
}

impl From<(&'static str, Error, bool)> for Blocker {
    fn from((stage, error, complete): (&'static str, Error, bool)) -> Self {
        Self {
            stage,
            message: error.message,
            line: error.line,
            column: error.column,
            file: error.file,
            fatal: error.fatal,
            complete,
        }
    }
}

/// Every blocker the pipeline stages report for one handler. The emitter
/// is excluded. See the module docs for per-stage completeness.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Diagnosis {
    pub blockers: Vec<Blocker>,
}

impl Diagnosis {
    fn push(&mut self, stage: &'static str, error: Error, complete: bool) {
        self.blockers.push((stage, error, complete).into());
    }
}

/// Runs compat, program/effect classification, and (when
/// `include_typed_frontend` is set) the typed-frontend transform for
/// `options`, collecting every blocker each stage reports. Auto scans
/// skip the typed transform because it only gates the strict path.
#[must_use]
pub fn diagnose_stages(
    source: &str,
    options: &Options<'_>,
    include_typed_frontend: bool,
) -> Diagnosis {
    let mut diagnosis = Diagnosis::default();
    if options.strict.is_some() {
        for error in compat::reject_all(source, options.module, true) {
            diagnosis.push("compat", error, true);
        }
        let mut seen = BTreeSet::new();
        seen.insert(options.module);
        for module in options.modules {
            if seen.insert(module.path) {
                for error in
                    compat::reject_all(module.source, module.path, false)
                {
                    diagnosis.push("compat", error, true);
                }
            }
        }
    }
    match Program::new(options.module, source, options.modules) {
        Ok(program) => match program.handler(options.module, options.handler) {
            Ok(handler) => {
                if let Err(error) = crate::context_name(handler.function) {
                    diagnosis.push("program", error, false);
                }
                let strict_mode = options.strict.is_some()
                    || options.native == crate::NativeMode::Deny;
                let (findings, _) = effects::classify_program(
                    &program,
                    &handler.module,
                    handler.function,
                    strict_mode,
                );
                for (module, finding) in findings {
                    let mut error = Error::at(finding.span, finding.reason);
                    if module != options.module {
                        error = error.with_file(&module);
                    }
                    diagnosis.push("effects", error, true);
                }
            }
            Err(error) => diagnosis.push("program", error, false),
        },
        Err(error) => diagnosis.push("program", error, false),
    }
    if include_typed_frontend {
        if let Err(error) = typed_blocker(source, options) {
            diagnosis.push("typed-frontend", error, false);
        }
    }
    diagnosis
}

fn typed_blocker(source: &str, options: &Options<'_>) -> Result<(), Error> {
    let mut files: Vec<File> =
        Vec::with_capacity(options.modules.len().saturating_add(1));
    files.push(parse(source, options.module)?);
    for module in options.modules {
        files.push(parse(module.source, module.path)?);
    }
    let file_names = std::iter::once(options.module.to_owned())
        .chain(options.modules.iter().map(|module| module.path.to_owned()))
        .collect::<Vec<_>>();
    crate::frontend::transform_named(&mut files, &file_names)?;
    Ok(())
}

fn parse(source: &str, module: &str) -> Result<File, Error> {
    syn::parse_file(source)
        .map_err(|error| Error::from(error).with_file(module))
}
