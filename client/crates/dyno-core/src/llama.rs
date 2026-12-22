//! Runs GGUF models with llama.cpp's `llama-server`: getting it, starting it and stopping it.
use crate::hub::{Downloads, Part};
use crate::paths;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

const BUILD: &str = "b13604";
pub const RUNTIME_ID: &str = "llama.cpp";
/// A model with a longer context gets this much, unless asked otherwise: more would fill memory before the first request.
const CONTEXT: u64 = 65536;
const LOG_LINES: usize = 4000;

/// The pinned build for this system. Vulkan runs on NVIDIA, AMD and Intel GPUs, and it includes the CPU version.
fn package() -> Option<(&'static str, u64, &'static str)> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some(("llama-b13604-bin-win-vulkan-x64.zip", WINDOWS_SIZE, "9abf9b95fa803fb9f8a716b9460283511e4ac590310b72685f8b80932af94e27"))
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(("llama-b13604-bin-ubuntu-vulkan-x64.tar.gz", LINUX_SIZE, "ca16e37f13ef9aa99fc2bfc5cddf6ff9fc69f0168c45d0fbb97624de1733b205"))
    } else {
        None
    }
}
const WINDOWS_SIZE: u64 = 31132407;
const LINUX_SIZE: u64 = 29464858;

const PROGRAM: &str = if cfg!(windows) { "llama-server.exe" } else { "llama-server" };

fn runtime_folder() -> Result<PathBuf> {
    Ok(paths::root()?.join("runtimes").join(format!("llama-{BUILD}")))
}

/// `DYNO_LLAMA_SERVER` if set, otherwise the build this app installed.
pub fn find() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("DYNO_LLAMA_SERVER").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    let dir = runtime_folder().ok()?;
    let direct = dir.join(PROGRAM);
    // The Linux archive has one folder inside it.
    std::iter::once(direct).chain(std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path().join(PROGRAM))).find(|p| p.is_file())
}

/// Download, check and unpack the pinned build. Progress shows in the download list.
pub async fn install(downloads: &Downloads) -> Result<PathBuf> {
    if let Some(p) = find() {
        return Ok(p);
    }
    let (name, size, sha256) = package().context("This system needs its own llama.cpp. Set DYNO_LLAMA_SERVER to its llama-server.")?;
    let archive = paths::folder("runtimes")?.join(name);
    let url = format!("https://github.com/ggml-org/llama.cpp/releases/download/{BUILD}/{name}");
    downloads.file(RUNTIME_ID, "llama.cpp", "Runs GGUF models", &url, archive.clone(), Part { path: name.into(), size, sha256: Some(sha256.into()) });
    loop {
        use crate::hub::Phase::*;
        let d = downloads.get(RUNTIME_ID).context("The download was cancelled")?;
        match d.phase {
            Done => break,
            Failed => bail!(d.error.unwrap_or_default()),
            Paused => bail!("The download was paused"),
            _ => tokio::time::sleep(Duration::from_millis(200)).await,
        }
    }
    let dest = runtime_folder()?;
    tokio::task::spawn_blocking(move || unpack(&archive, &dest)).await??;
    downloads.remove(RUNTIME_ID);
    find().context("The llama.cpp package has no llama-server in it")
}

fn unpack(archive: &Path, dest: &Path) -> Result<()> {
    let tmp = dest.with_extension("new");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    let file = std::fs::File::open(archive)?;
    // Both unpackers refuse entries that would land outside the folder.
    if archive.extension().is_some_and(|e| e == "zip") {
        zip::ZipArchive::new(file)?.extract(&tmp)?;
    } else {
        tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&tmp)?;
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    std::fs::rename(&tmp, dest)?;
    std::fs::remove_file(archive)?;
    Ok(())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Options {
    pub port: u16,
    /// "gpu" or "cpu".
    pub device: String,
    /// "default", "on" or "off". Only for models whose chat template supports it.
    pub thinking: String,
    /// Tokens; 0 uses the model's own, up to 65,536.
    pub context: u64,
    pub parallel: u32,
    /// Processor threads; 0 lets llama.cpp choose.
    pub threads: u32,
    pub temperature: Option<f64>,
    pub top_p: Option<f64>,
    pub top_k: Option<u32>,
}

impl Default for Options {
    fn default() -> Self {
        Options { port: 8971, device: "gpu".into(), thinking: "default".into(), context: 0, parallel: 1, threads: 0, temperature: None, top_p: None, top_k: None }
    }
}

impl Options {
    fn arguments(&self, model: &Path, alias: &str, trained: Option<u64>) -> Vec<String> {
        let mut a: Vec<String> = ["--host", "127.0.0.1", "--jinja", "--metrics", "--no-ui", "--kv-unified"].map(String::from).to_vec();
        let mut add = |k: &str, v: String| a.extend([k.to_string(), v]);
        add("--model", model.to_string_lossy().into_owned());
        add("--alias", alias.into());
        add("--port", self.port.to_string());
        add("--parallel", self.parallel.max(1).to_string());
        if self.context > 0 {
            add("--ctx-size", self.context.to_string());
        } else if trained.is_none_or(|t| t > CONTEXT) {
            add("--ctx-size", CONTEXT.to_string());
        }
        if self.device == "cpu" { add("--device", "none".into()); }
        if self.threads > 0 { add("--threads", self.threads.to_string()); }
        if self.thinking != "default" { add("--chat-template-kwargs", format!("{{\"enable_thinking\":{}}}", self.thinking == "on")); }
        if let Some(t) = self.temperature { add("--temp", t.to_string()); }
        if let Some(t) = self.top_p { add("--top-p", t.to_string()); }
        if let Some(t) = self.top_k { add("--top-k", t.to_string()); }
        a
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase { #[default] Stopped, Starting, Running, Failed }

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status { pub phase: Phase, pub model: String, pub path: PathBuf, pub port: u16, pub device: String, pub error: Option<String>, pub load_seconds: Option<f64>, pub stats: Stats }

impl Status {
    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

/// Measured by llama-server itself.
#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Stats { pub active: u64, pub waiting: u64, pub generated: u64, pub prompt: u64, pub tokens_per_second: f64, pub prompt_per_second: f64,
    /// The last speeds that weren't zero: llama-server reports each one only once.
    pub last_tokens_per_second: f64, pub last_prompt_per_second: f64 }

fn stats(text: &str) -> Stats {
    let get = |k: &str| text.lines().filter(|l| !l.starts_with('#')).find_map(|l| l.strip_prefix("llamacpp:")?.strip_prefix(k)?.trim().parse::<f64>().ok()).unwrap_or(0.0);
    Stats { active: get("requests_processing ") as u64, waiting: get("requests_deferred ") as u64, generated: get("tokens_predicted_total ") as u64, prompt: get("prompt_tokens_total ") as u64,
        tokens_per_second: get("predicted_tokens_seconds "), prompt_per_second: get("prompt_tokens_seconds "), ..Default::default() }
}

#[derive(Default)]
struct Inner { status: Status, log: VecDeque<String>, logged: u64, run: u64, stop: Option<tokio::sync::oneshot::Sender<()>> }

/// At most one model runs at a time. It stops when this process does, even after a crash.
#[derive(Clone, Default)]
pub struct Server(Arc<Mutex<Inner>>);

impl Server {
    fn with<T>(&self, f: impl FnOnce(&mut Inner) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn status(&self) -> Status {
        self.with(|i| i.status.clone())
    }

    /// Log lines after number `from`, and the number to ask from next time.
    pub fn log(&self, from: u64) -> (u64, Vec<String>) {
        self.with(|i| {
            let first = i.logged - i.log.len() as u64;
            let skip = from.saturating_sub(first) as usize;
            (i.logged, i.log.iter().skip(if from > i.logged { 0 } else { skip }).cloned().collect())
        })
    }

    pub async fn start(&self, model: &Path, options: &Options) -> Result<()> {
        let program = find().context("llama.cpp isn't installed yet")?;
        ensure!(options.port >= 1024, "Choose a port from 1024 to 65535");
        self.stop().await;
        if busy(options.port) {
            bail!("Port {} is already in use. Choose another one, or stop what's using it.", options.port);
        }
        let head = crate::models::header(&mut std::io::BufReader::new(std::fs::File::open(model).with_context(|| format!("{}", model.display()))?))?;
        let file = model.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = crate::models::split_part(&format!("{file}.gguf")).map_or(file.clone(), |s| s.0.to_string());
        let mut command = tokio::process::Command::new(&program);
        command.args(options.arguments(model, &name, head.context)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        tie::before(&mut command);
        let mut child = command.spawn().with_context(|| format!("starting {}", program.display()))?;
        let tied = tie::after(&child);
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let run = self.with(|i| {
            i.run += 1;
            i.log.clear();
            i.stop = Some(stop);
            i.status = Status { phase: Phase::Starting, model: name, path: model.into(), port: options.port, device: options.device.clone(), ..Default::default() };
            i.run
        });
        if let Err(e) = &tied {
            self.push(run, format!("dyno: this model may keep running if the app crashes: {e:#}"));
        }
        for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn AsyncRead + Send + Unpin>), child.stderr.take().map(|p| Box::new(p) as _)].into_iter().flatten() {
            let me = self.clone();
            tokio::spawn(async move {
                let mut lines = BufReader::new(pipe).split(b'\n');
                while let Ok(Some(l)) = lines.next_segment().await {
                    me.push(run, String::from_utf8_lossy(&l).trim_end().to_string());
                }
            });
        }
        let me = self.clone();
        tokio::spawn(async move {
            let _tied = tied;
            tokio::select! {
                _ = stopped => { let _ = child.kill().await; }
                _ = me.watch(run) => {}
                e = child.wait() => {
                    // Let the last log lines arrive: they say why.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let why = me.with(|i| failure(i.log.make_contiguous())).unwrap_or_else(|| e.map_or_else(|e| e.to_string(), |s| format!("llama-server ended with {s}")));
                    me.set(run, |s| { s.phase = Phase::Failed; s.error = Some(why); s.stats = Stats::default(); });
                }
            }
        });
        Ok(())
    }

    fn push(&self, run: u64, line: String) {
        self.with(|i| if i.run == run && !line.is_empty() {
            if i.log.len() == LOG_LINES { i.log.pop_front(); }
            i.log.push_back(line);
            i.logged += 1;
        });
    }

    fn set(&self, run: u64, f: impl FnOnce(&mut Status)) {
        self.with(|i| if i.run == run && i.stop.is_some() { f(&mut i.status) });
    }

    async fn watch(&self, run: u64) {
        let (http, t0) = (reqwest::Client::builder().timeout(Duration::from_secs(3)).build().expect("HTTP client"), Instant::now());
        let base = format!("http://127.0.0.1:{}", self.status().port);
        let mut ready = false;
        loop {
            if !ready {
                ready = http.get(format!("{base}/health")).send().await.is_ok_and(|r| r.status().is_success());
                if ready {
                    self.set(run, |s| { s.phase = Phase::Running; s.load_seconds = Some(t0.elapsed().as_secs_f64()); });
                }
            } else if let Ok(r) = http.get(format!("{base}/metrics")).send().await
                && let Ok(text) = r.text().await {
                self.set(run, |s| {
                    let (new, old) = (stats(&text), &s.stats);
                    let keep = |now: f64, before: f64| if now > 0.0 { now } else { before };
                    s.stats = Stats { last_tokens_per_second: keep(new.tokens_per_second, old.last_tokens_per_second), last_prompt_per_second: keep(new.prompt_per_second, old.last_prompt_per_second), ..new };
                });
            }
            tokio::time::sleep(Duration::from_millis(if ready { 1000 } else { 250 })).await;
        }
    }

    /// Stop the model and wait until its port is free.
    pub async fn stop(&self) {
        let (stop, port) = self.with(|i| {
            let port = i.status.port;
            i.status = Status::default();
            (i.stop.take(), port)
        });
        if stop.is_some_and(|s| s.send(()).is_ok()) {
            for _ in 0..50 {
                tokio::time::sleep(Duration::from_millis(60)).await;
                if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() { break; }
            }
        }
    }
}

/// Windows lets a second program listen on 127.0.0.1 when the first listens on every address, as
/// Docker does, and would take its connections. So ask whether anything answers as well.
fn busy(port: u16) -> bool {
    let answers = std::net::TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok();
    answers || std::net::TcpListener::bind(("127.0.0.1", port)).is_err()
}

/// Why a model didn't load, from llama-server's log: the cause rather than the last line.
fn failure(log: &[String]) -> Option<String> {
    let mark = "error loading model: ";
    let cause = log.iter().find_map(|l| l.split_once(mark).map(|x| x.1.to_string()))
        .or_else(|| log.iter().rev().find(|l| { let l = l.to_lowercase(); l.contains("error") || l.contains("failed") || l.contains("out of memory") }).cloned())?;
    let newer = ["unknown model architecture", "unknown pre-tokenizer", "wrong number of tensors", "missing tensor", "key not found in model"];
    Some(if newer.iter().any(|n| cause.contains(n)) { format!("{cause}. This model may be newer than the llama.cpp in this version of Dyno.") } else { cause })
}

/// Ties the model server's life to this process.
#[cfg(windows)]
mod tie {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::*;

    pub struct Job(HANDLE);
    // A job handle can be used and closed from any thread.
    unsafe impl Send for Job {}
    unsafe impl Sync for Job {}
    impl Drop for Job {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.0) };
        }
    }

    pub fn before(command: &mut tokio::process::Command) {
        const NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(NO_WINDOW);
    }

    /// Windows ends every process in the job when its last handle closes, which happens however this process ends.
    pub fn after(child: &tokio::process::Child) -> anyhow::Result<Job> {
        let process = child.raw_handle().ok_or_else(|| anyhow::anyhow!("it already ended"))?;
        unsafe {
            let job = Job(CreateJobObjectW(std::ptr::null(), std::ptr::null()));
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let set = SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, (&raw const limits).cast(), size_of_val(&limits) as u32);
            if job.0.is_null() || set == 0 || AssignProcessToJobObject(job.0, process as HANDLE) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
            Ok(job)
        }
    }
}

#[cfg(target_os = "linux")]
mod tie {
    pub struct Job;

    pub fn before(command: &mut tokio::process::Command) {
        // The kernel stops it when the thread that started it ends; runtime threads last as long as the app.
        unsafe { command.pre_exec(|| if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    }

    pub fn after(_: &tokio::process::Child) -> anyhow::Result<Job> { Ok(Job) }
}

#[cfg(not(any(windows, target_os = "linux")))]
mod tie {
    pub struct Job;
    pub fn before(_: &mut tokio::process::Command) {}
    pub fn after(_: &tokio::process::Child) -> anyhow::Result<Job> { Ok(Job) }
}

/// The names of the models a server offers.
pub async fn served(base_url: &str) -> Result<Vec<String>> {
    let r = reqwest::Client::builder().timeout(Duration::from_secs(5)).build()?.get(format!("{}/models", base_url.trim_end_matches('/'))).send().await
        .context("No model server answered at that address")?;
    let v: Value = r.error_for_status()?.json().await?;
    Ok(v["data"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str().map(String::from)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_safe_arguments() {
        let o = Options { device: "cpu".into(), thinking: "off".into(), ..Default::default() };
        let a = o.arguments(Path::new("m.gguf"), "m", Some(262_144)).join(" ");
        assert!(a.contains("--host 127.0.0.1") && a.contains("--ctx-size 65536") && a.contains("--device none") && a.contains(r#"{"enable_thinking":false}"#), "{a}");
        let a = Options::default().arguments(Path::new("m.gguf"), "m", Some(40_960)).join(" ");
        assert!(!a.contains("--ctx-size") && !a.contains("--device") && !a.contains("kwargs"), "{a}");
    }

    #[test]
    fn notices_a_port_used_on_every_address() {
        let l = std::net::TcpListener::bind("0.0.0.0:0").unwrap();
        let port = l.local_addr().unwrap().port();
        assert!(busy(port));
        drop(l);
        assert!(!busy(port));
    }

    #[test]
    fn reads_metrics_and_failures() {
        let s = stats("# HELP llamacpp:prompt_tokens_total x\nllamacpp:prompt_tokens_total 120\nllamacpp:predicted_tokens_seconds 10.5\nllamacpp:requests_processing 1\n");
        assert_eq!((s.prompt, s.tokens_per_second, s.active), (120, 10.5, 1));
        let log = ["loading".to_string(), "llama_model_load: error loading model: unknown model architecture: 'x'".into(), "exiting due to error".into()];
        assert!(failure(&log).unwrap().starts_with("unknown model architecture: 'x'. This model may be newer"));
    }
}
