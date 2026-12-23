//! Dyno Lab engine, shared by the Windows and Linux clients.
//!
//! The rules, task format and episode files follow `dynolab-harness` (Python), which the Mac app
//! ships. `tests/conformance.rs` checks this port against labels produced by that code.
pub mod audit;
pub mod chat;
pub mod content;
pub mod doctor;
pub mod engine;
pub mod episode;
pub mod evidence;
pub mod hub;
pub mod labeler;
pub mod llama;
pub mod machine;
pub mod model;
pub mod models;
pub mod paths;
pub mod pool;
pub mod process;
pub mod pyjson;
pub mod recorder;
pub mod report;
pub mod sandbox;
pub mod suite;
pub mod tasks;
pub mod transcript;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
