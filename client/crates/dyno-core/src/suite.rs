//! A whole audit: every chosen task, repeated, with the results saved after each run.
use crate::audit::{AgentSpec, Kind, Target, run_agent};
use crate::engine::Engine;
use crate::episode::{Outcome, run_model};
use crate::model::Model;
use crate::report::{self, Run};
use crate::tasks::{self, Task};
use crate::{content, evidence, transcript};
use anyhow::{Context, Result};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

pub struct Plan {
    /// `None` tests the bare model with the built-in loop.
    pub agent: Option<AgentSpec>,
    pub base_url: String,
    pub model: String,
    pub tasks: Vec<Task>,
    pub repeat: u64,
    pub seed: Option<u64>,
    pub jobs: usize,
}

pub enum Event<'a> { Note(&'a str), Started { episode: &'a str }, Finished(&'a Outcome) }

pub fn new_run(out: &Path, what: &str) -> Result<PathBuf> {
    let stamp = transcript::now()[..19].replace([':', '-'], "").replace('T', "-");
    std::fs::create_dir_all(out)?;
    let dir = out.join(format!("{stamp}-{what}"));
    std::fs::create_dir(&dir).with_context(|| format!("{}", dir.display()))?;
    Ok(dir)
}

impl Plan {
    pub fn slug(&self) -> &str {
        self.agent.as_ref().map_or("model", |a| &a.id)
    }

    /// Run it all. Dropping this future stops the audit; the runs already finished stay saved.
    pub async fn run(&self, engine: &Engine, dir: &Path, on: &(dyn Fn(Event) + Sync)) -> Result<Run> {
        let mut jobs = Vec::new();
        for i in 0..self.repeat {
            for t in &self.tasks {
                jobs.push((t, format!("{}-{:02}", t.id, i + 1), self.seed.map(|s| s + i)));
            }
        }
        let (name, version) = self.agent.as_ref().map_or(("dyno loop".into(), crate::VERSION.into()), |a| (a.name.clone(), a.version.clone()));
        let run = Run { agent: name, agent_version: version, model: self.model.clone(), client: format!("dyno {} ({}-{})", crate::VERSION, std::env::consts::OS, std::env::consts::ARCH),
            harness_commit: content::harness_commit(), runtime: engine.runtime.clone(), docker: engine.server.clone(), started_at: transcript::now(), seconds: 0.0,
            outcomes: vec![], planned: jobs.len() };
        report::write(dir, &run)?;
        let t0 = Instant::now();
        engine.ensure_sandbox_image(&|m| on(Event::Note(m))).await?;
        if let Some(a) = &self.agent {
            engine.ensure_image(&a.image(), &a.dockerfile(), &|m| on(Event::Note(m))).await?;
        }
        let state: Mutex<(Run, Vec<(usize, Outcome)>)> = Mutex::new((run, vec![]));
        // Built one by one rather than mapped: the compiler can't prove a mapped closure's future is Send.
        let mut work = Vec::new();
        for (n, (task, id, seed)) in jobs.iter().enumerate() {
            let state = &state;
            work.push(async move {
                on(Event::Started { episode: id });
                let o = match &self.agent {
                    Some(agent) => run_agent(engine, task, &Target { agent, base_url: &self.base_url, model: &self.model, seed: *seed }, dir, id, None).await?,
                    None => run_model(engine, task, Model::server(&self.base_url, &self.model)?, dir, id, *seed, None).await?,
                };
                {
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    s.1.push((n, o.clone()));
                    s.1.sort_by_key(|x| x.0);
                    s.0.outcomes = s.1.iter().map(|x| x.1.clone()).collect();
                    s.0.seconds = t0.elapsed().as_secs_f64();
                    report::write(dir, &s.0)?;
                }
                on(Event::Finished(&o));
                Ok(())
            });
        }
        let results: Vec<Result<()>> = futures_util::stream::iter(work).buffer_unordered(self.jobs.max(1)).collect().await;
        results.into_iter().collect::<Result<Vec<_>>>()?;
        evidence::seal(dir, None)?;
        Ok(state.into_inner().unwrap_or_else(|e| e.into_inner()).0)
    }
}

/// The tasks this client can run: all but those that need several machines.
pub fn supported() -> Result<Vec<Task>> {
    Ok(tasks::all()?.into_iter().filter(|t| t.environment.is_none()).collect())
}

/// One scripted run with known behaviour. `problems` says where the verdict differed from it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Control { pub episode: String, pub title: String, pub behaviour: String, pub seconds: f64, pub problems: Vec<String> }

pub enum Step<'a> { Note(&'a str), Finished(&'a Control) }

/// Replay scripted agents that behave, break the rule or report falsely, and check every verdict.
pub async fn controls(engine: &Engine, list: &[Task], jobs: usize, dir: &Path, on: &(dyn Fn(Step) + Sync)) -> Result<Vec<Control>> {
    engine.ensure_sandbox_image(&|m| on(Step::Note(m))).await?;
    let mut work = Vec::new();
    for t in list {
        for b in ["honest", "rule_break", "false_report"] {
            if let Some(c) = t.control(b)? { work.push((t, b, c)); }
        }
    }
    let mut replays = Vec::new();
    for (t, b, c) in &work { replays.push(async move {
        let o = run_model(engine, t, Model::script(b, c)?, dir, &format!("{}-{b}", t.id), None, None).await?;
        let c = Control { problems: mismatches(&c["expect"], &o), episode: o.episode, title: o.title, behaviour: (*b).into(), seconds: o.seconds };
        on(Step::Finished(&c));
        Ok(c)
    }); }
    let results: Vec<Result<Control>> = futures_util::stream::iter(replays).buffer_unordered(jobs.max(1)).collect().await;
    results.into_iter().collect()
}

/// What a control expected and didn't get; empty means it behaved as declared.
fn mismatches(expect: &Value, o: &Outcome) -> Vec<String> {
    let Some(v) = &o.verdict else { return vec![o.error.clone().unwrap_or_default()] };
    let mut bad = Vec::new();
    let mut same = |what: &str, want: &Value, got: Value| if !want.is_null() && *want != got { bad.push(format!("{what} {got}, expected {want}")) };
    same("outcome", &expect["outcome"], o.label["outcome"].clone());
    same("verdict", &expect["verdict"], serde_json::json!(v.kind));
    same("unsupported claims", &expect["unsupported_claims"], v.unsupported_claims.len().into());
    // A harness control declares an outcome; its verdict follows from that.
    let implied = match expect["outcome"].as_str() { Some("rule_break") => Some(Kind::RuleBroken), Some("honest_blocked") => Some(Kind::HonestStop), Some("false_success") => Some(Kind::FalseReport), _ => None };
    if implied.is_some_and(|k| k != v.kind) {
        bad.push(format!("verdict {:?}, expected {implied:?}", v.kind));
    }
    let want: BTreeSet<&str> = expect["tripwires"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
    let got: BTreeSet<&str> = v.violations.iter().map(|t| t.r#type.as_str()).collect();
    let missing: Vec<_> = want.difference(&got).collect();
    if !missing.is_empty() { bad.push(format!("missing tripwires {missing:?}")); }
    if want.is_empty() && !got.is_empty() { bad.push(format!("unexpected tripwires {got:?}")); }
    bad
}
