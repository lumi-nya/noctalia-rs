//! Boundary metrics for one compiled entry.
//!
//! The counts describe the generated Luau script. They let a build or a CI job
//! compare how much of a handler runs in Luau and how much still crosses into
//! the helper process, without running the plugin.

pub mod error;

use std::collections::BTreeMap;

/// One entry's compiled and native boundary counts.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct BoundaryReport {
    /// Rust-authored Luau functions in the entry.
    ///
    /// Each emitted handler body counts once, plus any local function the
    /// emitter places inside that body.
    pub compiled_functions: usize,
    /// Functions that run in the helper process through the native boundary.
    pub native_functions: usize,
    /// Calls to native stubs in each emitted event body.
    pub helper_calls_per_event: BTreeMap<String, usize>,
    /// Size of the generated entry script in bytes.
    pub generated_bytes: usize,
}

impl BoundaryReport {
    pub(crate) fn new(
        compiled_functions: usize,
        native_functions: usize,
        helper_calls_per_event: BTreeMap<String, usize>,
        generated_bytes: usize,
    ) -> Self {
        Self {
            compiled_functions,
            native_functions,
            helper_calls_per_event,
            generated_bytes,
        }
    }
}

/// Counts Luau function definitions in emitted body source.
///
/// Strict helpers are emitted as `name = function(...)` and bodies as
/// `local function name(...)`. A definition owns its line, so text that merely
/// mentions one stays out of the count.
pub(crate) fn function_definitions(source: &str) -> usize {
    source
        .lines()
        .filter(|line| {
            let text = line.trim();
            if let Some(rest) = text.strip_prefix("local function ") {
                return rest.ends_with(')');
            }
            match text.split_once(" = function(") {
                Some((name, rest)) => {
                    is_identifier(name) && rest.ends_with(')')
                }
                None => false,
            }
        })
        .count()
}

fn is_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(first) if first.is_ascii_alphabetic() || first == '_' => {}
        _ => return false,
    }
    chars.all(|item| item.is_ascii_alphanumeric() || item == '_')
}
