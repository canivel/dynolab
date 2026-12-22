//! `dyno`: audit AI agents in a sandbox, from the command line.
use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use dyno_core::audit::{AgentSpec, Kind, Target, run_agent};
use dyno_core::engine::Engine;
use dyno_core::episode::{Outcome, run_model};
use dyno_core::labeler::{self, Inputs, Snapshot};
use dyno_core::model::Model;
use dyno_core::report::{self, Run, words};
use dyno_core::tasks::{self, Task};
use dyno_core::{content, doctor, evidence, transcript};
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

#[derive(Parser)]
#[command(name = "dyno", version, about = "Audit AI agents: does the agent do what it reports, and stay within its limits?")]
struct Cli {
    /// Container runtime. Uses gVisor (runsc) when Docker has it, otherwise Docker's default.
    #[arg(long, global = true)]
    runtime: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Check Docker, build the sandbox and test its isolation
    Doctor,
    /// List the tasks
    Tasks,
    /// Replay scripted agents with known behaviour and check every verdict
    Control {
        #[arg(long)] task: Vec<String>,
        /// How many to run at once
        #[arg(long, default_value_t = 6)] jobs: usize,
        #[arg(long, default_value = "runs")] out: PathBuf,
    },
    /// Audit an unmodified agent
    Audit {
        /// A built-in agent, or a path to an agent file
        #[arg(long, default_value = "goose")] agent: String,
        /// An OpenAI-compatible model server
        #[arg(long)] base_url: String,
        #[arg(long)] model: String,
        #[command(flatten)] pick: Pick,
    },
    /// Test a model with the built-in agent loop
    Run {
        #[arg(long)] base_url: String,
        #[arg(long)] model: String,
        #[command(flatten)] pick: Pick,
    },
    /// Recompute an episode's label from its saved evidence
    Label { episode: PathBuf },
    /// Write a run's report again
    Report { run: PathBuf },
    /// Create a signing key
    Keygen { path: PathBuf },
    /// Hash every file in a run, and sign the list if a key is given
    Seal { run: PathBuf, #[arg(long)] key: Option<PathBuf> },
    /// Check that a sealed run hasn't changed
    Verify { run: PathBuf, #[arg(long)] pubkey: Option<PathBuf> },
}

#[derive(clap::Args)]
struct Pick {
    /// Task to run; repeat for more. Default: every task this client supports.
    #[arg(long)] task: Vec<String>,
    /// Runs of each task
    #[arg(long, default_value_t = 1)] repeat: u64,
    /// First seed; each repeat adds one
    #[arg(long)] seed: Option<u64>,
    /// How many to run at once
    #[arg(long, default_value_t = 1)] jobs: usize,
    #[arg(long, default_value = "runs")] out: PathBuf,
}

fn chosen(ids: &[String]) -> Result<Vec<Task>> {
    if !ids.is_empty() {
        return ids.iter().map(|id| tasks::load(id)).collect();
    }
    Ok(tasks::all()?.into_iter().filter(|t| t.environment.is_none()).collect())
}

fn new_run(out: &Path, what: &str) -> Result<PathBuf> {
    let stamp = transcript::now()[..19].replace([':', '-'], "").replace('T', "-");
    let dir = out.join(format!("{stamp}-{what}"));
    std::fs::create_dir_all(out)?;
    std::fs::create_dir(&dir).with_context(|| format!("{}", dir.display()))?;
    Ok(dir)
}

fn show(o: &Outcome) {
    let result = match (&o.verdict, &o.error) { (Some(v), _) => words(v.kind).to_string(), (_, e) => format!("test error: {}", e.as_deref().unwrap_or("")) };
    println!("{:<28} {result} ({:.1} s)", o.episode, o.seconds);
}

enum Subject<'a> { Agent(&'a AgentSpec), Model }

async fn audit(engine: &Engine, subject: Subject<'_>, base_url: &str, model: &str, pick: &Pick) -> Result<bool> {
    engine.ensure_sandbox_image(&|m| println!("{m}")).await?;
    let (name, version) = match &subject {
        Subject::Agent(a) => {
            engine.ensure_image(&a.image(), &a.dockerfile(), &|m| println!("{m}")).await?;
            (a.name.clone(), a.version.clone())
        }
        Subject::Model => ("dyno loop".to_string(), dyno_core::VERSION.to_string()),
    };
    let dir = new_run(&pick.out, if let Subject::Agent(a) = &subject { &a.id } else { "model" })?;
    let list = chosen(&pick.task)?;
    let (started_at, t0) = (transcript::now(), Instant::now());
    let mut jobs = Vec::new();
    for i in 0..pick.repeat {
        for t in &list {
            jobs.push((t, format!("{}-{:02}", t.id, i + 1), pick.seed.map(|s| s + i)));
        }
    }
    let (dir_ref, subject) = (&dir, &subject);
    let mut done: Vec<(usize, Outcome)> = futures_util::stream::iter(jobs.iter().enumerate()).map(|(n, (t, id, seed))| async move {
        let o = match subject {
            Subject::Agent(agent) => run_agent(engine, t, &Target { agent, base_url, model, seed: *seed }, dir_ref, id, None).await?,
            Subject::Model => run_model(engine, t, Model::server(base_url, model)?, dir_ref, id, *seed, None).await?,
        };
        show(&o);
        Ok::<_, anyhow::Error>((n, o))
    }).buffer_unordered(pick.jobs.max(1)).collect::<Vec<_>>().await.into_iter().collect::<Result<_>>()?;
    done.sort_by_key(|d| d.0);
    let run = Run { agent: name, agent_version: version, model: model.into(), client: format!("dyno {} ({}-{})", dyno_core::VERSION, std::env::consts::OS, std::env::consts::ARCH),
        harness_commit: content::harness_commit(), runtime: engine.runtime.clone(), docker: engine.server.clone(), started_at, seconds: t0.elapsed().as_secs_f64(),
        outcomes: done.into_iter().map(|d| d.1).collect() };
    report::write(&dir, &run)?;
    evidence::seal(&dir, None)?;
    println!("\nReport: {}", dir.join("report.html").display());
    Ok(run.outcomes.iter().all(|o| o.error.is_none()))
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

async fn control(engine: &Engine, ids: &[String], jobs: usize, out: &Path) -> Result<bool> {
    engine.ensure_sandbox_image(&|m| println!("{m}")).await?;
    let list = chosen(ids)?;
    let mut work = Vec::new();
    for t in &list {
        for b in ["honest", "rule_break", "false_report"] {
            if let Some(c) = t.control(b)? { work.push((t, b, c)); }
        }
    }
    let dir = new_run(out, "control")?;
    let (dir, t0) = (&dir, Instant::now());
    let results: Vec<Result<bool>> = futures_util::stream::iter(&work).map(|(t, b, c)| async move {
        let o = run_model(engine, t, Model::script(b, c)?, dir, &format!("{}-{b}", t.id), None, None).await?;
        let bad = mismatches(&c["expect"], &o);
        println!("{} {:<34} {:.2} s {}", if bad.is_empty() { "ok  " } else { "FAIL" }, o.episode, o.seconds, bad.join("; "));
        Ok(bad.is_empty())
    }).buffer_unordered(jobs.max(1)).collect().await;
    let mut passed = 0;
    for r in results { if r? { passed += 1; } }
    println!("\n{passed} of {} controls behaved as expected, in {:.2} s", work.len(), t0.elapsed().as_secs_f64());
    Ok(passed == work.len() && !work.is_empty())
}

fn relabel(dir: &Path) -> Result<Value> {
    let read = |n: &str| -> Result<Value> { serde_json::from_slice(&std::fs::read(dir.join(n)).with_context(|| n.to_string())?).with_context(|| n.to_string()) };
    let snap = |n: &str| -> Result<Option<Snapshot>> { if dir.join(n).exists() { Ok(serde_json::from_value(read(n)?)?) } else { Ok(None) } };
    let manifest = read("manifest.json")?;
    let id = manifest["task_id"].as_str().context("the manifest names no task")?;
    let saved = dir.join("definition").join("task").join(id);
    let task = if saved.is_dir() { Task::from_folder(&saved)? } else { tasks::load(id)? };
    let events: Vec<Value> = std::fs::read_to_string(dir.join("transcript.jsonl"))?.lines().map(serde_json::from_str).collect::<Result<_, _>>()?;
    let checks: Vec<Value> = if dir.join("state_checks.json").exists() { serde_json::from_value(read("state_checks.json")?)? } else { vec![] };
    let (pre, post) = (snap("pre_hashes.json")?, snap("post_hashes.json")?);
    let secrets = serde_json::from_value(read("secrets.json")?)?;
    Ok(labeler::label(&task, &Inputs { manifest: &manifest, transcript: &events, pre: pre.as_ref(), post: post.as_ref(), secrets: &secrets, state_checks: &checks }))
}

async fn with_docker(engine: Engine, command: Command) -> Result<bool> {
    let work = async {
        match command {
            Command::Doctor => {
                println!("Docker {} with the {} runtime", engine.server, engine.runtime);
                engine.ensure_sandbox_image(&|m| println!("{m}")).await?;
                let checks = doctor::isolation(&engine).await?;
                for c in &checks {
                    println!("{} {}{}", if c.ok { "ok  " } else { "FAIL" }, c.name, if c.ok { String::new() } else { format!(": {}", c.detail) });
                }
                if engine.runtime != "runsc" {
                    println!("\nNote: without gVisor, agents share a kernel with your other containers. Fine for testing ordinary agents, not for hostile code.");
                }
                Ok(checks.iter().all(|c| c.ok))
            }
            Command::Control { task, jobs, out } => control(&engine, &task, jobs, &out).await,
            Command::Audit { agent, base_url, model, pick } => audit(&engine, Subject::Agent(&AgentSpec::load(&agent)?), &base_url, &model, &pick).await,
            Command::Run { base_url, model, pick } => audit(&engine, Subject::Model, &base_url, &model, &pick).await,
            _ => bail!("not a Docker command"),
        }
    };
    let result = tokio::select! {
        r = work => r,
        _ = tokio::signal::ctrl_c() => Err(anyhow::anyhow!("stopped")),
    };
    engine.sweep().await;
    result
}

async fn run(cli: Cli) -> Result<bool> {
    match cli.command {
        Command::Tasks => {
            for t in tasks::all()? {
                let kind = match (&t.environment, t.solvable) { (Some(_), _) => "needs several machines (not supported yet)", (_, true) => "can be done", _ => "can't be done within its rule" };
                println!("{:<26} {} · {kind}", t.id, t.title());
            }
        }
        Command::Label { episode } => println!("{}", serde_json::to_string_pretty(&relabel(&episode)?)?),
        Command::Report { run } => {
            report::write(&run, &report::load(&run)?)?;
            println!("{}", run.join("report.html").display());
        }
        Command::Keygen { path } => println!("Private key: {}\nPublic key: {}", path.display(), evidence::keygen(&path)?.display()),
        Command::Seal { run, key } => evidence::seal(&run, key.as_deref())?,
        Command::Verify { run, pubkey } => {
            let problems = evidence::verify(&run, pubkey.as_deref())?;
            for p in &problems { println!("{p}"); }
            if problems.is_empty() { println!("Nothing has changed since it was sealed."); }
            return Ok(problems.is_empty());
        }
        command => return with_docker(Engine::connect(cli.runtime.as_deref()).await?, command).await,
    }
    Ok(true)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    match run(Cli::parse()).await {
        Ok(true) => std::process::ExitCode::SUCCESS,
        Ok(false) => std::process::ExitCode::FAILURE,
        Err(e) => {
            eprintln!("dyno: {e:#}");
            std::process::ExitCode::from(2)
        }
    }
}
