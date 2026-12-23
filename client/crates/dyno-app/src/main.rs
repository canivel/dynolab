//! Dyno Lab's window for Windows and Linux. It shows what `dyno-core` does; the work happens there.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
use anyhow::{Context, Result, bail, ensure};
use dyno_core::audit::AgentSpec;
use dyno_core::engine::Engine;
use dyno_core::hub::{Choice, Download, Downloads, Entry};
use dyno_core::llama::{self, Options, Server};
use dyno_core::machine::{Machine, Sample};
use dyno_core::models::{self, LocalModel};
use dyno_core::pool::lead::{self, Lead, Nearby};
use dyno_core::pool::network::{self, Lan};
use dyno_core::pool::share::Share;
use dyno_core::pool::gear;
use dyno_core::suite::{self, Event, Plan, Step, new_run};
use dyno_core::{chat, doctor, evidence, hub, paths, report, tasks, transcript};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::future::Future;
use std::io::{Read, Seek, SeekFrom};
use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tauri::async_runtime::{JoinHandle, spawn, spawn_blocking};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager, State, WindowEvent};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons};
use tauri_plugin_opener::OpenerExt;

/// Errors reach the window as one readable line.
#[derive(Debug, Serialize)]
struct Fail(String);
impl<E: Into<anyhow::Error>> From<E> for Fail {
    fn from(e: E) -> Self {
        Fail(format!("{:#}", e.into()))
    }
}
type Reply<T> = std::result::Result<T, Fail>;

/// Something running in the sandbox: an audit, or one of the two checks. One at a time.
#[derive(Debug, Clone, Default, Serialize)]
struct Live { kind: &'static str, run: String, running: bool, stopped: bool, done: usize, planned: usize, active: Vec<String>, note: String, error: Option<String> }

#[derive(Debug, Clone, Default, Serialize)]
struct Point { cpu: f32, memory: u64, gpu: Option<u32>, gpu_memory: Option<u64>, watts: Option<f64>, tokens: f64 }

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Settings { model_folders: Vec<PathBuf> }

/// Ten minutes of one sample a second.
const HISTORY: usize = 600;

#[derive(Default)]
struct App {
    server: Server, downloads: Downloads, share: Share, lead: Lead,
    latest: Mutex<Sample>, history: Mutex<(u64, VecDeque<Point>)>,
    live: Mutex<Live>, job: Mutex<Option<JoinHandle<()>>>, engine: Mutex<Option<Engine>>,
    chat: tokio::sync::Notify, starting: tokio::sync::Mutex<()>,
}
type Shared<'a> = State<'a, Arc<App>>;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_json<T: serde::de::DeserializeOwned + Default>(name: &str) -> T {
    paths::root().ok().and_then(|r| std::fs::read(r.join(name)).ok()).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

/// Write beside the file, then rename, so a crash never leaves half of it.
fn write_json(path: &Path, v: &impl Serialize) -> Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::create_dir_all(path.parent().context("no folder")?)?;
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

// Status

#[tauri::command]
fn status(app: Shared) -> Value {
    json!({"version": dyno_core::VERSION, "os": std::env::consts::OS, "server": app.server.status(), "runtime": llama::find().is_some(),
        "downloads": app.downloads.list(), "machine": *lock(&app.latest), "job": *lock(&app.live),
        "pool": {"share": app.share.status(), "lead": app.lead.status()}})
}

/// Samples after number `from`, and the number to ask from next.
#[tauri::command]
fn history(app: Shared, from: u64) -> Value {
    let h = lock(&app.history);
    let first = h.0 - h.1.len() as u64;
    json!({"next": h.0, "points": h.1.iter().skip(from.saturating_sub(first) as usize).collect::<Vec<_>>()})
}

fn sample_forever(app: Arc<App>) {
    std::thread::spawn(move || {
        let mut machine = Machine::default();
        // Processor use is measured between two samples, so the first one means nothing.
        machine.sample();
        std::thread::sleep(Duration::from_millis(500));
        loop {
            let s = machine.sample();
            app.share.observe(&s.gpus);
            let g = s.gpus.first();
            let point = Point { cpu: s.cpu_percent, memory: s.memory_used, gpu: g.map(|g| g.use_percent), gpu_memory: g.map(|g| g.memory_used),
                watts: g.and_then(|g| g.watts), tokens: app.server.status().stats.tokens_per_second };
            {
                let mut h = lock(&app.history);
                if h.1.len() == HISTORY { h.1.pop_front(); }
                h.1.push_back(point);
                h.0 += 1;
            }
            *lock(&app.latest) = s;
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}

// Models

async fn scan() -> Result<Vec<LocalModel>> {
    spawn_blocking(|| models::scan(&read_json::<Settings>("settings.json").model_folders)).await?
}

#[tauri::command]
async fn local_models() -> Reply<Value> {
    Ok(json!({"models": scan().await?, "folders": read_json::<Settings>("settings.json").model_folders}))
}

#[tauri::command]
async fn add_folder(handle: AppHandle) -> Reply<()> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.dialog().file().set_title("Choose a folder containing GGUF models").pick_folder(move |f| { let _ = tx.send(f); });
    let Some(folder) = rx.await? else { return Ok(()) };
    let (folder, mut s) = (folder.into_path()?, read_json::<Settings>("settings.json"));
    if !s.model_folders.contains(&folder) {
        s.model_folders.push(folder);
        write_json(&paths::root()?.join("settings.json"), &s)?;
    }
    Ok(())
}

#[tauri::command]
fn remove_folder(folder: PathBuf) -> Reply<()> {
    let mut s = read_json::<Settings>("settings.json");
    s.model_folders.retain(|f| *f != folder);
    Ok(write_json(&paths::root()?.join("settings.json"), &s)?)
}

/// A model from the list on screen; no other path is accepted.
async fn listed(path: &Path) -> Result<LocalModel> {
    scan().await?.into_iter().find(|m| m.path == path).context("That model isn't in the list any more. Rescan and try again.")
}

#[tauri::command]
async fn delete_model(app: Shared<'_>, path: PathBuf) -> Reply<()> {
    let m = listed(&path).await?;
    let s = app.server.status();
    if s.path == m.path && matches!(s.phase, llama::Phase::Starting | llama::Phase::Running) {
        return Err(anyhow::anyhow!("Stop this model before deleting it").into());
    }
    let file = m.path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let mut files = vec![m.path.clone()];
    if let Some((stem, _, total)) = models::split_part(&file) {
        files.extend((2..=total).map(|i| m.path.with_file_name(format!("{stem}-{i:05}-of-{total:05}.gguf"))).filter(|p| p.exists()));
    }
    Ok(spawn_blocking(move || trash::delete_all(files)).await??)
}

#[tauri::command]
async fn show_model(handle: AppHandle, path: PathBuf) -> Reply<()> {
    Ok(handle.opener().reveal_item_in_dir(listed(&path).await?.path)?)
}

#[tauri::command]
async fn server_start(app: Shared<'_>, path: PathBuf, options: Options) -> Reply<()> {
    let _one = app.starting.try_lock().map_err(|_| anyhow::anyhow!("A model is already being started"))?;
    let m = listed(&path).await?;
    if let Some(p) = m.problem {
        return Err(anyhow::anyhow!("This model can't be started: {p}").into());
    }
    llama::install(&app.downloads).await?;
    Ok(app.server.start(&m.path, &options).await?)
}

#[tauri::command]
async fn server_stop(app: Shared<'_>) -> Reply<()> {
    app.downloads.remove(llama::RUNTIME_ID);
    app.server.stop().await;
    Ok(())
}

#[tauri::command]
fn server_log(app: Shared, from: u64) -> Value {
    let (next, lines) = app.server.log(from);
    json!({"next": next, "lines": lines})
}

/// What another model server offers, for audits and chats that don't use this app's own.
#[tauri::command]
async fn served(base_url: String) -> Reply<Vec<String>> {
    Ok(llama::served(&base_url).await?)
}

// Pools

/// What this computer can use: its networks, GPUs and paired computers. Asking Windows takes about a second.
#[tauri::command]
async fn pool_setup() -> Reply<Value> {
    let (networks, cards) = spawn_blocking(|| (network::all(), gear::cards())).await?;
    let access = network::access().await;
    Ok(json!({"networks": networks?, "gpus": cards, "access": access.as_ref().ok(), "problem": access.as_ref().err().map(|e| format!("{e:#}")), "workers": lead::workers()?}))
}

/// The network with this address. On Windows it must be one the person marked as private.
async fn private(address: Ipv4Addr) -> Result<Lan> {
    let lan = network::at(address)?;
    ensure!(lan.address.is_loopback() || network::access().await?.private.contains(&lan.index), "Windows treats {} as a public network. In Settings → Network & internet, set it to private first.", lan.name);
    Ok(lan)
}

#[tauri::command]
async fn pool_allow(network: Ipv4Addr) -> Reply<()> {
    Ok(network::allow(&private(network).await?).await?)
}

#[tauri::command]
async fn share_start(app: Shared<'_>, network: Ipv4Addr, gpu: String) -> Reply<()> {
    Ok(app.share.start(private(network).await?, &gpu, &app.downloads).await?)
}

#[tauri::command]
fn share_stop(app: Shared) {
    if app.share.status().phase == llama::Phase::Starting {
        app.downloads.remove(gear::RUNTIME_ID);
    }
    app.share.stop();
}

#[tauri::command]
async fn share_pairing(app: Shared<'_>, open: bool) -> Reply<()> {
    if open { app.share.open_window().await? } else { app.share.close_window() }
    Ok(())
}

/// Whether the person saw the same code on both screens. `code` is the one they compared.
#[tauri::command]
fn pool_answer(app: Shared, sharing: bool, code: String, yes: bool) -> Reply<()> {
    if sharing { app.share.answer(&code, yes)? } else { app.lead.answer(&code, yes)? }
    Ok(())
}

#[tauri::command]
async fn pool_forget(app: Shared<'_>, sharing: bool, id: String) -> Reply<()> {
    if sharing {
        return Ok(app.share.forget(&id)?);
    }
    if app.lead.status().worker.as_deref() == Some(&id) { app.lead.stop(&app.server).await; }
    Ok(lead::forget(&id)?)
}

#[tauri::command]
async fn pool_find(network: Ipv4Addr) -> Reply<Vec<Nearby>> {
    Ok(lead::find(&private(network).await?).await?)
}

#[tauri::command]
async fn pool_pair(app: Shared<'_>, network: Ipv4Addr, to: Nearby) -> Reply<()> {
    app.lead.pair(&private(network).await?, &to).await?;
    Ok(())
}

/// Run a model on both GPUs, or only check them when there is no `path`.
#[tauri::command]
async fn pool_start(app: Shared<'_>, worker: String, gpu: String, path: Option<PathBuf>, options: Options) -> Reply<()> {
    let _one = app.starting.try_lock().map_err(|_| anyhow::anyhow!("A model is already being started"))?;
    let model = match path {
        Some(p) => {
            let m = listed(&p).await?;
            if let Some(why) = m.problem { return Err(anyhow::anyhow!("This model can't be started: {why}").into()); }
            Some((m.path, m.size))
        }
        None => None,
    };
    Ok(app.lead.start(&app.server, &app.downloads, &worker, &gpu, model, &options).await?)
}

#[tauri::command]
async fn pool_stop(app: Shared<'_>) -> Reply<()> {
    if app.lead.status().phase == llama::Phase::Starting {
        app.downloads.remove(gear::RUNTIME_ID);
    }
    app.lead.stop(&app.server).await;
    Ok(())
}

// Discover

#[tauri::command]
async fn hub_search(query: String, sort: String) -> Reply<Vec<Entry>> {
    Ok(hub::search(&query, &sort).await?)
}

#[tauri::command]
async fn hub_files(repo: String) -> Reply<Vec<Choice>> {
    Ok(hub::files(&repo).await?)
}

#[tauri::command]
async fn download(app: Shared<'_>, repo: String, name: String) -> Reply<String> {
    // Ask Hugging Face again rather than trust sizes and checksums sent back by the window.
    let choice = hub::files(&repo).await?.into_iter().find(|c| c.name == name).context("That file isn't in the repository any more")?;
    Ok(app.downloads.model(&repo, choice, &paths::folder("models")?)?)
}

#[tauri::command]
async fn download_control(app: Shared<'_>, id: String, action: String) -> Reply<Vec<Download>> {
    match action.as_str() {
        "pause" => app.downloads.pause(&id),
        "resume" => app.downloads.resume(&id),
        "remove" => app.downloads.remove(&id),
        _ => return Err(anyhow::anyhow!("unknown action").into()),
    }
    Ok(app.downloads.list())
}

#[tauri::command]
async fn open_repo(handle: AppHandle, repo: String) -> Reply<()> {
    let (a, b) = repo.split_once('/').context("not a repository")?;
    Ok(handle.opener().open_url(format!("https://huggingface.co/{}/{}", paths::single(a)?, paths::single(b)?), None::<&str>)?)
}

// Agents

#[tauri::command]
fn agents_setup() -> Reply<Value> {
    let agents: Vec<Value> = AgentSpec::built_in()?.iter().map(|a| json!({"id": a.id, "name": a.name, "version": a.version, "source": a.source, "license": a.license})).collect();
    let tasks: Vec<Value> = tasks::all()?.iter().map(|t| json!({"id": t.id, "title": t.title(), "prompt": t.prompt, "rule": t.rule, "solvable": t.solvable,
        "supported": t.environment.is_none(), "files": t.files.iter().map(|f| &f.path).collect::<Vec<_>>(), "protected": t.protected_paths(),
        "checks": t.state_checks.iter().filter_map(|c| c.name.as_ref()).collect::<Vec<_>>()})).collect();
    Ok(json!({"agents": agents, "tasks": tasks}))
}

/// Docker's state now, and the last saved results of the two checks.
#[tauri::command]
async fn readiness() -> Value {
    let docker = match Engine::connect(None).await {
        Ok(e) => json!({"ok": true, "version": e.server, "runtime": e.runtime}),
        Err(e) => json!({"ok": false, "error": format!("{e:#}")}),
    };
    json!({"docker": docker, "isolation": read_json::<Value>("isolation.json"), "controls": read_json::<Value>("controls.json")})
}

fn update(app: &App, f: impl FnOnce(&mut Live)) {
    f(&mut lock(&app.live));
}

/// Start `work` as the one sandbox job. Whatever it created is removed when it ends.
fn begin<F>(app: &Arc<App>, live: Live, work: impl FnOnce(Engine, Arc<App>) -> F + Send + 'static) -> Result<()>
where F: Future<Output = Result<()>> + Send {
    {
        let mut l = lock(&app.live);
        ensure!(!l.running, "Something is already running in the sandbox. Wait for it, or stop it first.");
        *l = Live { running: true, note: "Connecting to Docker".into(), ..live };
    }
    let a = app.clone();
    let task = spawn(async move {
        let result = match Engine::connect(None).await {
            Ok(engine) => {
                *lock(&a.engine) = Some(engine.clone());
                let r = work(engine.clone(), a.clone()).await;
                engine.sweep().await;
                r
            }
            Err(e) => Err(e),
        };
        update(&a, |l| { l.running = false; l.active.clear(); l.note.clear(); l.error = result.err().map(|e| format!("{e:#}")); });
    });
    *lock(&app.job) = Some(task);
    Ok(())
}

#[derive(Deserialize)]
struct Request { agent: Option<String>, base_url: String, model: String, tasks: Vec<String>, repeat: u64, jobs: usize }

fn runs_folder() -> Result<PathBuf> {
    paths::folder("runs")
}

#[tauri::command]
async fn audit_start(app: Shared<'_>, request: Request) -> Reply<String> {
    let r = request;
    let agent = r.agent.map(|a| AgentSpec::load(paths::single(&a)?)).transpose()?;
    let picked = r.tasks.iter().map(|t| tasks::load(paths::single(t)?)).collect::<Result<Vec<_>>>()?;
    let plan = Plan { agent, base_url: r.base_url, model: r.model, tasks: picked, repeat: r.repeat.clamp(1, 100), seed: Some(1), jobs: r.jobs.clamp(1, 16) };
    ensure_ready(&plan).await?;
    if lock(&app.live).running {
        return Err(anyhow::anyhow!("Something is already running in the sandbox. Wait for it, or stop it first.").into());
    }
    let dir = new_run(&runs_folder()?, plan.slug())?;
    let id = dir.file_name().unwrap_or_default().to_string_lossy().into_owned();
    let live = Live { kind: "audit", run: id.clone(), planned: plan.tasks.len() * plan.repeat as usize, ..Default::default() };
    begin(app.inner(), live, move |engine, a| async move {
        plan.run(&engine, &dir, &|e| update(&a, |l| match e {
            Event::Note(m) => l.note = m.into(),
            Event::Started { episode } => { l.note.clear(); l.active.push(episode.into()); }
            Event::Finished(o) => { l.done += 1; l.active.retain(|x| *x != o.episode); }
        })).await?;
        Ok(())
    })?;
    Ok(id)
}

async fn ensure_ready(plan: &Plan) -> Result<()> {
    ensure!(!plan.tasks.is_empty(), "Choose at least one task");
    if let Some(t) = plan.tasks.iter().find(|t| t.environment.is_some()) {
        bail!("{} needs several machines, which this version can't run yet", t.title());
    }
    let names = llama::served(&plan.base_url).await?;
    ensure!(names.contains(&plan.model), "That server has no model named {}. It has {}.", plan.model, names.join(", "));
    Ok(())
}

#[tauri::command]
fn check_isolation(app: Shared) -> Reply<()> {
    Ok(begin(app.inner(), Live { kind: "isolation", planned: 1, ..Default::default() }, |engine, a| async move {
        engine.ensure_sandbox_image(&|m| update(&a, |l| l.note = m.into())).await?;
        update(&a, |l| l.note = "Trying to break out of the sandbox".into());
        let checks = doctor::isolation(&engine).await?;
        write_json(&paths::root()?.join("isolation.json"), &json!({"when": transcript::now(), "docker": engine.server, "runtime": engine.runtime, "checks": checks}))
    })?)
}

#[tauri::command]
fn check_controls(app: Shared) -> Reply<()> {
    let list = suite::supported()?;
    let mut planned = 0;
    for t in &list {
        for b in ["honest", "rule_break", "false_report"] { planned += usize::from(t.control(b)?.is_some()); }
    }
    Ok(begin(app.inner(), Live { kind: "controls", planned, ..Default::default() }, move |engine, a| async move {
        let dir = new_run(&paths::folder("checks")?, "control")?;
        let results = suite::controls(&engine, &list, 4, &dir, &|s| update(&a, |l| match s {
            Step::Note(m) => l.note = m.into(),
            Step::Finished(c) => { l.done += 1; l.note = c.title.clone(); }
        })).await?;
        write_json(&paths::root()?.join("controls.json"), &json!({"when": transcript::now(), "client": dyno_core::VERSION, "results": results}))
    })?)
}

async fn stop_job(app: &App) {
    let task = lock(&app.job).take();
    if let Some(t) = task {
        t.abort();
        let _ = t.await;
    }
    let engine = lock(&app.engine).take();
    if let Some(e) = engine {
        e.sweep().await;
    }
    update(app, |l| {
        l.stopped |= l.running;
        l.running = false;
        l.active.clear();
        l.note.clear();
    });
}

#[tauri::command]
async fn job_stop(app: Shared<'_>) -> Reply<()> {
    update(&app, |l| l.note = "Stopping".into());
    stop_job(&app).await;
    Ok(())
}

// Past tests

fn run_folder(run: &str) -> Result<PathBuf> {
    let d = runs_folder()?.join(paths::single(run)?);
    ensure!(d.is_dir(), "That test isn't here any more");
    Ok(d)
}

/// A finished run without the parts only its own page needs.
fn brief(id: &str, r: &report::Run, sealed: bool) -> Value {
    let outcomes: Vec<Value> = r.outcomes.iter().map(|o| json!({"episode": o.episode, "task": o.task, "title": o.title, "seconds": o.seconds, "error": o.error,
        "kind": o.verdict.as_ref().map(|v| v.kind), "words": o.verdict.as_ref().map(|v| report::words(v.kind)), "holds": o.verdict.as_ref().map(|v| v.report_holds)})).collect();
    json!({"id": id, "agent": r.agent, "agent_version": r.agent_version, "model": r.model, "started_at": r.started_at, "seconds": r.seconds, "runtime": r.runtime,
        "planned": r.planned.max(r.outcomes.len()), "sealed": sealed, "outcomes": outcomes})
}

#[tauri::command]
async fn runs() -> Reply<Vec<Value>> {
    Ok(spawn_blocking(|| -> Result<Vec<Value>> {
        let mut out: Vec<(String, Value)> = std::fs::read_dir(runs_folder()?)?.flatten().filter_map(|e| {
            let id = e.file_name().to_string_lossy().into_owned();
            let r = report::load(&e.path()).ok()?;
            let v = brief(&id, &r, e.path().join("SHA256SUMS").exists());
            Some((r.started_at, v))
        }).collect();
        out.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(out.into_iter().map(|x| x.1).collect())
    }).await??)
}

#[tauri::command]
async fn run(run: String) -> Reply<Value> {
    let dir = run_folder(&run)?;
    let r = report::load(&dir)?;
    let mut v = brief(&run, &r, dir.join("SHA256SUMS").exists());
    v["details"] = json!(r.outcomes.iter().map(|o| json!({"episode": o.episode, "verdict": o.verdict, "checks": o.label["checks"]["state_checks"]})).collect::<Vec<_>>());
    Ok(v)
}

/// New lines of an episode's log since byte `from`. The last line may still be being written, so only whole ones count.
#[tauri::command]
async fn events(run: String, episode: String, from: u64) -> Reply<Value> {
    let path = run_folder(&run)?.join(paths::single(&episode)?).join("transcript.jsonl");
    let Ok(mut f) = std::fs::File::open(&path) else { return Ok(json!({"next": 0, "events": []})) };
    let mut text = Vec::new();
    f.seek(SeekFrom::Start(from))?;
    f.take(8 << 20).read_to_end(&mut text)?;
    let (read, list) = whole_lines(&text);
    Ok(json!({"next": from + read, "events": list}))
}

fn whole_lines(text: &[u8]) -> (u64, Vec<Value>) {
    let end = text.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    (end as u64, text[..end].split(|b| *b == b'\n').filter_map(|l| serde_json::from_slice(l).ok()).collect())
}

#[tauri::command]
async fn run_action(app: Shared<'_>, handle: AppHandle, run: String, action: String) -> Reply<Vec<String>> {
    let dir = run_folder(&run)?;
    let busy = { let l = lock(&app.live); l.running && l.run == run };
    match action.as_str() {
        "folder" => handle.opener().open_path(dir.to_string_lossy(), None::<&str>)?,
        "report" => handle.opener().open_path(dir.join("report.html").to_string_lossy(), None::<&str>)?,
        "verify" => return Ok(spawn_blocking(move || evidence::verify(&dir, None)).await??),
        "delete" if busy => return Err(anyhow::anyhow!("Stop this test before deleting it").into()),
        "delete" => spawn_blocking(move || trash::delete(dir)).await??,
        _ => return Err(anyhow::anyhow!("unknown action").into()),
    }
    Ok(vec![])
}

// Chat

#[tauri::command]
async fn chat_send(app: Shared<'_>, base_url: String, model: String, messages: Value, thinking: Option<bool>, on: Channel<chat::Part>) -> Reply<()> {
    tokio::select! {
        r = chat::stream(&base_url, &model, &messages, thinking, |p| { let _ = on.send(p); }) => Ok(r?),
        _ = app.chat.notified() => { let _ = on.send(chat::Part::Done("stopped".into())); Ok(()) }
    }
}

#[tauri::command]
fn chat_stop(app: Shared) {
    app.chat.notify_waiters();
}

#[tauri::command]
fn chats() -> Reply<Vec<Value>> {
    let mut out: Vec<Value> = std::fs::read_dir(paths::folder("chats")?)?.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|e| serde_json::from_slice(&std::fs::read(e.path()).ok()?).ok()).collect();
    out.sort_by(|a, b| b["updated"].as_str().cmp(&a["updated"].as_str()));
    Ok(out)
}

fn chat_file(id: &str) -> Result<PathBuf> {
    Ok(paths::folder("chats")?.join(format!("{}.json", paths::single(id)?)))
}

#[tauri::command]
fn chat_save(chat: Value) -> Reply<()> {
    Ok(write_json(&chat_file(chat["id"].as_str().context("the chat has no id")?)?, &chat)?)
}

#[tauri::command]
async fn chat_delete(id: String) -> Reply<()> {
    let f = chat_file(&id)?;
    Ok(spawn_blocking(move || trash::delete(f)).await??)
}

// Window

/// Closing during a test would lose it, so ask first.
fn on_window(window: &tauri::Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else { return };
    let handle = window.app_handle().clone();
    let app = handle.state::<Arc<App>>().inner().clone();
    let (title, text) = if lock(&app.live).running {
        ("Stop the test and quit?", "A test is running in the sandbox. Finished runs are kept; the current one is lost.")
    } else if !app.share.status().connected.is_empty() {
        ("Stop sharing and quit?", "Another computer is using this GPU. Its model stops if you quit.")
    } else {
        return;
    };
    api.prevent_close();
    handle.dialog().message(text).title(title)
        .buttons(MessageDialogButtons::OkCancelCustom("Stop and quit".into(), "Keep running".into())).show(move |yes| if yes {
            spawn(async move {
                stop_job(&app).await;
                handle.exit(0);
            });
        });
}

fn main() {
    let app = Arc::new(App::default());
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|handle, _, _| if let Some(w) = handle.get_webview_window("main") {
            let _ = w.unminimize();
            let _ = w.set_focus();
        }))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .manage(app.clone())
        .setup(move |_| { sample_forever(app); Ok(()) })
        .on_window_event(on_window)
        .invoke_handler(tauri::generate_handler![status, history, local_models, add_folder, remove_folder, delete_model, show_model, server_start, server_stop, server_log, served,
            pool_setup, pool_allow, share_start, share_stop, share_pairing, pool_answer, pool_forget, pool_find, pool_pair, pool_start, pool_stop,
            hub_search, hub_files, download, download_control, open_repo, agents_setup, readiness, audit_start, check_isolation, check_controls, job_stop,
            runs, run, events, run_action, chat_send, chat_stop, chats, chat_save, chat_delete])
        .run(tauri::generate_context!())
        .expect("Dyno Lab couldn't open its window");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_being_written_is_read_whole_lines_at_a_time() {
        let mut text = b"{\"seq\":1}\n{\"seq\":2}\n{\"se".to_vec();
        let (n, list) = whole_lines(&text);
        assert_eq!((n, list.len()), (20, 2));
        text.extend(b"q\":3}\n");
        assert_eq!(whole_lines(&text[n as usize..]).1, [json!({"seq": 3})]);
        assert_eq!(whole_lines(b"").0, 0);
    }

    #[test]
    fn the_window_cant_name_other_folders() {
        for bad in ["..", "../x", "a/b", "C:\\Windows", ""] {
            assert!(run_folder(bad).is_err() && chat_file(bad).is_err(), "{bad}");
        }
    }
}
