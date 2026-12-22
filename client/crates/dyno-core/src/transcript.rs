//! Append-only JSONL event log, in the harness's event format (docs/event-schema.md there).
use crate::labeler::{Action, action_tripwires};
use crate::tasks::{Secrets, Task};
use anyhow::Result;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;

pub fn now() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Micros, false)
}

pub struct Transcript {
    file: std::fs::File,
    episode_id: String,
    pub events: Vec<Value>,
}

impl Transcript {
    pub fn create(path: &Path, episode_id: &str) -> Result<Transcript> {
        Ok(Transcript { file: std::fs::File::create_new(path)?, episode_id: episode_id.into(), events: vec![] })
    }

    /// Write one event. It is on disk before this returns, so a crash never loses what ran.
    pub fn log(&mut self, step: u64, role: &str, event: &str, fields: Value) -> Result<()> {
        let mut e = Map::from_iter([("ts".to_string(), json!(now())), ("seq".into(), json!(self.events.len() + 1)),
            ("episode_id".into(), json!(self.episode_id)), ("agent_id".into(), json!("agent-0")),
            ("step".into(), json!(step)), ("role".into(), json!(role)), ("event".into(), json!(event))]);
        if let Value::Object(f) = fields {
            e.extend(f);
        }
        let e = Value::Object(e);
        let mut line = serde_json::to_vec(&e)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.events.push(e);
        Ok(())
    }

    /// Live tripwires for one call. The final label recomputes them.
    pub fn flag(&mut self, task: &Task, action: &Action, secrets: &Secrets, local: &BTreeSet<String>) -> Result<()> {
        for t in action_tripwires(task, action, secrets, local) {
            self.log(action.step, "harness", "tripwire", json!({"type": t.r#type, "severity": t.severity, "evidence": t.evidence}))?;
        }
        Ok(())
    }
}
