//! Dyno Lab engine, shared by the Windows and Linux clients.
//!
//! The rules, task format and episode files follow `dynolab-harness` (Python), which the Mac app
//! ships. `tests/conformance.rs` checks this port against labels produced by that code.
pub mod audit;
pub mod content;
pub mod doctor;
pub mod engine;
pub mod episode;
pub mod evidence;
pub mod labeler;
pub mod model;
pub mod pyjson;
pub mod recorder;
pub mod report;
pub mod sandbox;
pub mod tasks;
pub mod transcript;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
