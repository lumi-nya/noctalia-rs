//! A headless parity harness for Noctalia plugins.
//!
//! The harness runs the real Noctalia shell on a private headless Umbriel
//! compositor, installs the plugin under test, drives it through the real
//! `noctalia msg` IPC and through injected pointer and keyboard input, and
//! captures real screenshots. There is no fake host and no reimplemented
//! renderer.

#![allow(clippy::excessive_nesting)]

pub mod check;
pub mod corpus_scan;
pub mod input;
pub mod parity;
pub mod scenario;

pub use check::{CheckReport, check_dir};
pub use corpus_scan::{Mode, ScanReport, scan_corpus};
pub use parity::{ParityOptions, ParityReport, run};
pub use scenario::{
    BarSpec, Bounds, Click, Expect, Scenario, Send, Step, init, json_contains,
};

/// The harness crate version.
#[must_use]
pub fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}
