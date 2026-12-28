//! Runs GGUF models with llama.cpp's `llama-server`: getting it, starting it and stopping it.
use crate::hub::{Downloads, Part};
use crate::paths;
use crate::process::{Log, busy, read_lines, tie};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const RUNTIME_ID: &str = "llama.cpp";
/// A model with a longer context gets this much, unless asked otherwise: more would fill memory before the first request.
const CONTEXT: u64 = 65536;
/// An official llama.cpp build: its release, the folder it's kept in, and its archives with their sizes and checksums.
#[derive(Debug)]
pub struct Package { pub build: &'static str, pub folder: &'static str, pub files: &'static [(&'static str, u64, &'static str)] }

/// The pinned build for this system: CUDA for a recent NVIDIA GPU on Windows, where it's faster and models newer to
/// llama.cpp are more reliable. Vulkan runs on any GPU. Both include the CPU version.
fn package() -> Option<&'static Package> {
    static NVIDIA: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| crate::pool::gear::cards().first().is_some_and(|c| c.cuda));
    if cfg!(all(windows, target_arch = "x86_64")) && *NVIDIA {
        return Some(&Package { build: "b13604", folder: "llama-b13604-cuda", files: &[
            ("llama-b13604-bin-win-cuda-13.5-x64.zip", 239_839_375, "ecafe7f65b38f072e49aa40532f163727fffd5a2a4e89ef3c6dc3935622420c8"),
            ("cudart-llama-bin-win-cuda-13.5-x64.zip", 426_314_199, "c2bf4cc202bfbaaa7a0b75f5082457c3811326947bb216059b72839d844e9cba")] });
    }
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some(&Package { build: "b13604", folder: "llama-b13604", files: &[("llama-b13604-bin-win-vulkan-x64.zip", 31_132_407, "9abf9b95fa803fb9f8a716b9460283511e4ac590310b72685f8b80932af94e27")] })
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some(&Package { build: "b13604", folder: "llama-b13604", files: &[("llama-b13604-bin-ubuntu-vulkan-x64.tar.gz", 29_464_858, "ca16e37f13ef9aa99fc2bfc5cddf6ff9fc69f0168c45d0fbb97624de1733b205")] })
    } else {
        None
    }
}

/// `DYNO_LLAMA_SERVER` if set, otherwise the build this app installed.
pub fn find() -> Option<PathBuf> {
    std::env::var_os("DYNO_LLAMA_SERVER").map(PathBuf::from).filter(|p| p.is_file()).or_else(|| package()?.program("llama-server"))
}

/// Get the pinned build if it isn't here. Progress shows in the download list.
pub async fn install(downloads: &Downloads) -> Result<PathBuf> {
    if let Some(p) = find() {
        return Ok(p);
    }
    let package = package().context("This system needs its own llama.cpp. Set DYNO_LLAMA_SERVER to its llama-server.")?;
    package.install(downloads, RUNTIME_ID, "llama.cpp", "Runs GGUF models").await?;
    find().context("The llama.cpp package has no llama-server in it")
}

impl Package {
    fn home(&self) -> Result<PathBuf> {
        Ok(paths::root()?.join("runtimes").join(self.folder))
    }

    pub fn program(&self, name: &str) -> Option<PathBuf> {
        let (dir, file) = (self.home().ok()?, format!("{name}{}", std::env::consts::EXE_SUFFIX));
        // The Linux archive has one folder inside it.
        std::iter::once(dir.join(&file)).chain(std::fs::read_dir(&dir).ok()?.flatten().map(|e| e.path().join(&file))).find(|p| p.is_file())
    }

    /// Download, check and unpack. `id` names it in the download list.
    pub async fn install(&self, downloads: &Downloads, id: &str, title: &str, detail: &str) -> Result<()> {
        let folder = paths::folder("runtimes")?;
        let files = self.files.iter().map(|(name, size, sha256)| (format!("https://github.com/ggml-org/llama.cpp/releases/download/{}/{name}", self.build), folder.join(name),
            Part { path: (*name).into(), size: *size, sha256: Some((*sha256).into()) })).collect::<Vec<_>>();
        let archives: Vec<PathBuf> = files.iter().map(|f| f.1.clone()).collect();
        downloads.files(id, title, detail, files);
        loop {
            use crate::hub::Phase::*;
            let d = downloads.get(id).context("The download was cancelled")?;
            match d.phase {
                Done => break,
                Failed => bail!(d.error.unwrap_or_default()),
                Paused => bail!("The download was paused"),
                _ => tokio::time::sleep(Duration::from_millis(200)).await,
            }
        }
        let home = self.home()?;
        tokio::task::spawn_blocking(move || unpack(&archives, &home)).await??;
        downloads.remove(id);
        Ok(())
    }
}

fn unpack(archives: &[PathBuf], dest: &Path) -> Result<()> {
    let tmp = dest.with_extension("new");
    if tmp.exists() {
        std::fs::remove_dir_all(&tmp)?;
    }
    std::fs::create_dir_all(&tmp)?;
    for archive in archives {
        let file = std::fs::File::open(archive)?;
        // Both unpackers refuse entries that would land outside the folder.
        if archive.extension().is_some_and(|e| e == "zip") {
            zip::ZipArchive::new(file)?.extract(&tmp)?;
        } else {
            tar::Archive::new(flate2::read::GzDecoder::new(file)).unpack(&tmp)?;
        }
    }
    if dest.exists() {
        std::fs::remove_dir_all(dest)?;
    }
    std::fs::rename(&tmp, dest)?;
    for archive in archives { std::fs::remove_file(archive)?; }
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
    /// Draft tokens with the model's own MTP layer: "default" for models tested with it, "on" or "off".
    pub mtp: String,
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
        Options { port: 8971, device: "gpu".into(), thinking: "default".into(), mtp: "default".into(), context: 0, parallel: 1, threads: 0, temperature: None, top_p: None, top_k: None }
    }
}

impl Options {
    /// Not for pools: their older build has less support for it.
    fn drafting(&self, model: &crate::models::Header) -> &'static [&'static str] {
        let tested = model.architecture.as_deref().is_some_and(|a| a.starts_with("qwen4"));
        if model.mtp && (self.mtp == "on" || self.mtp == "default" && tested) { &["--spec-type", "draft-mtp", "--spec-draft-n-max", "3"] } else { &[] }
    }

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
        // By default llama.cpp keeps up to 8 GB of old prompts and 32 snapshots of each conversation in ordinary memory.
        add("--cache-ram", "1024".into());
        add("--ctx-checkpoints", "4".into());
        if self.device == "cpu" {
            add("--device", "none".into());
        } else {
            // The model goes to the GPU. Mapping its file as well fills ordinary memory with a second copy.
            add("--load-mode", "none".into());
        }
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
struct Inner { status: Status, log: Log, run: u64, stop: Option<tokio::sync::oneshot::Sender<()>> }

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
        self.with(|i| i.log.since(from))
    }

    pub async fn start(&self, model: &Path, options: &Options) -> Result<()> {
        let mut command = tokio::process::Command::new(find().context("llama.cpp isn't installed yet")?);
        command.args(options.drafting(&read(model)?));
        self.launch(command, model, options).await
    }

    /// Start with `command`, which can add its own arguments: a pool uses another build.
    pub async fn launch(&self, mut command: tokio::process::Command, model: &Path, options: &Options) -> Result<()> {
        ensure!(options.port >= 1024, "Choose a port from 1024 to 65535");
        self.stop().await;
        if busy(options.port) {
            bail!("Port {} is already in use. Choose another one, or stop what's using it.", options.port);
        }
        let head = read(model)?;
        let file = model.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let name = crate::models::split_part(&format!("{file}.gguf")).map_or(file.clone(), |s| s.0.to_string());
        command.args(options.arguments(model, &name, head.context)).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        tie::before(&mut command);
        let mut child = command.spawn().with_context(|| format!("starting {:?}", command.as_std().get_program()))?;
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
        let me = self.clone();
        read_lines(&mut child, move |l| me.push(run, l));
        let me = self.clone();
        tokio::spawn(async move {
            let _tied = tied;
            tokio::select! {
                _ = stopped => { let _ = child.kill().await; }
                _ = me.watch(run) => {}
                e = child.wait() => {
                    // Let the last log lines arrive: they say why.
                    tokio::time::sleep(Duration::from_millis(200)).await;
                    let why = me.with(|i| failure(i.log.lines())).unwrap_or_else(|| e.map_or_else(|e| e.to_string(), |s| format!("llama-server ended with {s}")));
                    me.set(run, |s| { s.phase = Phase::Failed; s.error = Some(why); s.stats = Stats::default(); });
                }
            }
        });
        Ok(())
    }

    fn push(&self, run: u64, line: String) {
        self.with(|i| if i.run == run { i.log.push(line) });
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

    /// Stop, and say why: something it depends on is gone.
    pub async fn fail(&self, why: String) {
        let status = self.status();
        self.stop().await;
        self.with(|i| i.status = Status { phase: Phase::Failed, error: Some(why), stats: Stats::default(), ..status });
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

fn read(model: &Path) -> Result<crate::models::Header> {
    crate::models::header(&mut std::io::BufReader::new(std::fs::File::open(model).with_context(|| format!("{}", model.display()))?))
}

/// Why a model didn't load, from llama-server's log: the cause rather than the last line.
fn failure(log: &[String]) -> Option<String> {
    let mark = "error loading model: ";
    let cause = log.iter().find_map(|l| l.split_once(mark).map(|x| x.1.to_string()))
        .or_else(|| log.iter().rev().find(|l| { let l = l.to_lowercase(); l.contains("error") || l.contains("failed") || l.contains("out of memory") }).cloned())?;
    let newer = ["unknown model architecture", "unknown pre-tokenizer", "wrong number of tensors", "missing tensor", "key not found in model"];
    Some(if newer.iter().any(|n| cause.contains(n)) { format!("{cause}. This model may be newer than the llama.cpp in this version of Dyno.") } else { cause })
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
        assert!(!a.contains("--load-mode"), "{a}");
        assert!(a.contains("--host 127.0.0.1") && a.contains("--ctx-size 65536") && a.contains("--device none") && a.contains(r#"{"enable_thinking":false}"#), "{a}");
        let a = Options::default().arguments(Path::new("m.gguf"), "m", Some(40_960)).join(" ");
        assert!(a.contains("--load-mode none") && !a.contains("--ctx-size") && !a.contains("--device") && !a.contains("kwargs"), "{a}");
    }

    #[test]
    fn drafts_only_with_an_mtp_layer() {
        let model = |a: &str, mtp| crate::models::Header { architecture: Some(a.into()), context: None, mtp };
        let with = |mtp: &str| Options { mtp: mtp.into(), ..Default::default() };
        assert_eq!(with("default").drafting(&model("qwen4exp", true)).len(), 4);
        for (o, m) in [("default", model("qwen35", true)), ("off", model("qwen4exp", true)), ("on", model("qwen4exp", false))] {
            assert!(with(o).drafting(&m).is_empty(), "{o} {m:?}");
        }
        assert!(!with("on").drafting(&model("qwen35", true)).is_empty());
    }

    #[test]
    fn reads_metrics_and_failures() {
        let s = stats("# HELP llamacpp:prompt_tokens_total x\nllamacpp:prompt_tokens_total 120\nllamacpp:predicted_tokens_seconds 10.5\nllamacpp:requests_processing 1\n");
        assert_eq!((s.prompt, s.tokens_per_second, s.active), (120, 10.5, 1));
        let log = ["loading".to_string(), "llama_model_load: error loading model: unknown model architecture: 'x'".into(), "exiting due to error".into()];
        assert!(failure(&log).unwrap().starts_with("unknown model architecture: 'x'. This model may be newer"));
    }
}
