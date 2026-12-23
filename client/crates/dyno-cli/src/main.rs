//! `dyno`: audit AI agents in a sandbox, from the command line.
mod pool;

use anyhow::{Context, Result, bail};
use clap::{Parser, Subcommand};
use dyno_core::audit::AgentSpec;
use dyno_core::engine::Engine;
use dyno_core::episode::Outcome;
use dyno_core::labeler::{self, Inputs, Snapshot};
use dyno_core::report::{self, words};
use dyno_core::suite::{self, Event, Plan, Step, new_run};
use dyno_core::tasks::{self, Task};
use dyno_core::{doctor, evidence, paths};
use serde_json::Value;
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
        /// Where to save it. Default: the folder the Dyno Lab window shows
        #[arg(long)] out: Option<PathBuf>,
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
    /// Run one model across this computer and another
    #[command(subcommand)]
    Pool(pool::Pool),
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
    /// Where to save it. Default: the folder the Dyno Lab window shows
    #[arg(long)] out: Option<PathBuf>,
}

fn chosen(ids: &[String]) -> Result<Vec<Task>> {
    if ids.is_empty() { suite::supported() } else { ids.iter().map(|id| tasks::load(id)).collect() }
}

fn show(o: &Outcome) {
    let result = match (&o.verdict, &o.error) { (Some(v), _) => words(v.kind).to_string(), (_, e) => format!("test error: {}", e.as_deref().unwrap_or("")) };
    println!("{:<28} {result} ({:.1} s)", o.episode, o.seconds);
}

async fn audit(engine: &Engine, agent: Option<AgentSpec>, base_url: String, model: String, pick: Pick) -> Result<bool> {
    let plan = Plan { agent, base_url, model, tasks: chosen(&pick.task)?, repeat: pick.repeat, seed: pick.seed, jobs: pick.jobs };
    let dir = new_run(&pick.out.map_or_else(|| paths::folder("runs"), Ok)?, plan.slug())?;
    let run = plan.run(engine, &dir, &|e| match e {
        Event::Note(m) => println!("{m}"),
        Event::Started { .. } => {}
        Event::Finished(o) => show(o),
    }).await?;
    println!("\nReport: {}", dir.join("report.html").display());
    Ok(run.outcomes.iter().all(|o| o.error.is_none()))
}

async fn control(engine: &Engine, ids: &[String], jobs: usize, out: &Path) -> Result<bool> {
    let (dir, t0) = (new_run(out, "control")?, Instant::now());
    let results = suite::controls(engine, &chosen(ids)?, jobs, &dir, &|e| match e {
        Step::Note(m) => println!("{m}"),
        Step::Finished(c) => println!("{} {:<34} {:.2} s {}", if c.problems.is_empty() { "ok  " } else { "FAIL" }, c.episode, c.seconds, c.problems.join("; ")),
    }).await?;
    let passed = results.iter().filter(|c| c.problems.is_empty()).count();
    println!("\n{passed} of {} controls behaved as expected, in {:.2} s", results.len(), t0.elapsed().as_secs_f64());
    Ok(passed == results.len() && !results.is_empty())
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
            Command::Control { task, jobs, out } => control(&engine, &task, jobs, &out.map_or_else(|| paths::folder("checks"), Ok)?).await,
            Command::Audit { agent, base_url, model, pick } => audit(&engine, Some(AgentSpec::load(&agent)?), base_url, model, pick).await,
            Command::Run { base_url, model, pick } => audit(&engine, None, base_url, model, pick).await,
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
        Command::Pool(p) => return pool::run(p).await,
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
