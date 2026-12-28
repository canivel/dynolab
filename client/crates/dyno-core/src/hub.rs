//! Find GGUF models on Hugging Face and download them: resumable, and checked before use.
use crate::models::split_part;
use crate::paths;
use anyhow::{Context, Result, bail, ensure};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const API: &str = "https://huggingface.co/api/models";
/// Speech, image and embedding models that a chat server can't use.
const EXCLUDED: &[&str] = &["automatic-speech-recognition", "text-to-speech", "text-to-audio", "audio-to-audio", "audio-classification", "voice-activity-detection",
    "text-to-image", "image-to-image", "image-classification", "image-segmentation", "object-detection", "depth-estimation", "text-to-video", "video-classification",
    "zero-shot-image-classification", "feature-extraction", "sentence-similarity", "fill-mask", "token-classification", "image-feature-extraction"];

#[derive(Debug, Clone, Serialize)]
pub struct Entry { pub id: String, pub name: String, pub author: String, pub downloads: u64, pub likes: u64, pub vision: bool, pub updated: Option<String> }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Part { pub path: String, pub size: u64, pub sha256: Option<String> }

/// One model to download: a file, or all parts of a split one.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Choice { pub name: String, pub quantization: Option<String>, pub size: u64, pub parts: Vec<Part> }

fn client() -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder().user_agent("dyno").connect_timeout(Duration::from_secs(15)).read_timeout(Duration::from_secs(60)).build()?)
}

fn check_repo(repo: &str) -> Result<()> {
    let ok = repo.split_once('/').is_some_and(|(a, b)| [a, b].iter().all(|s| paths::single(s).is_ok()));
    ensure!(ok, "{repo:?} isn't a model repository");
    Ok(())
}

async fn get(url: reqwest::Url) -> Result<Value> {
    let r = client()?.get(url).timeout(Duration::from_secs(20)).send().await.context("Couldn't reach Hugging Face. Check your connection.")?;
    ensure!(r.status().is_success(), "Hugging Face answered {}", r.status());
    Ok(r.json().await?)
}

pub async fn search(query: &str, sort: &str) -> Result<Vec<Entry>> {
    let sort = match sort { "liked" => "likes", "recent" => "createdAt", "updated" => "lastModified", _ => "downloads" };
    let mut url = reqwest::Url::parse(API)?;
    url.query_pairs_mut().extend_pairs([("filter", "gguf"), ("sort", sort), ("direction", "-1"), ("limit", "80")]);
    if !query.trim().is_empty() {
        url.query_pairs_mut().append_pair("search", query.trim());
    }
    let list = get(url).await?;
    Ok(list.as_array().into_iter().flatten().filter_map(|m| {
        let id = m["id"].as_str()?;
        let kind = m["pipeline_tag"].as_str().unwrap_or("");
        if EXCLUDED.contains(&kind) || check_repo(id).is_err() { return None; }
        let (author, name) = id.split_once('/')?;
        Some(Entry { id: id.into(), name: name.into(), author: author.into(), downloads: m["downloads"].as_u64().unwrap_or(0), likes: m["likes"].as_u64().unwrap_or(0),
            vision: matches!(kind, "image-text-to-text" | "any-to-any"), updated: m["lastModified"].as_str().or(m["createdAt"].as_str()).map(String::from) })
    }).take(50).collect())
}

/// `Q4_K_M` from a file name, where models state their precision.
pub fn quantization(name: &str) -> Option<String> {
    name.split(['-', '.']).rev().map(str::to_uppercase).find(|p| {
        let q = p.strip_prefix("UD_").unwrap_or(p);
        let digit = |s: Option<&str>| s.is_some_and(|s| s.starts_with(|c: char| c.is_ascii_digit()));
        digit(q.strip_prefix("IQ")) || digit(q.strip_prefix('Q')) || matches!(q, "F16" | "BF16" | "F32" | "MXFP4")
    })
}

/// Files that go with a model and cannot run alone: image encoders, importance matrices, draft heads.
pub fn helper(file: &str) -> bool {
    let f = file.to_lowercase();
    ["mmproj", "imatrix", "mtp-", "dflash-"].iter().any(|p| f.starts_with(p))
}

fn choices(listing: &Value) -> Vec<Choice> {
    let mut groups: BTreeMap<String, Vec<Part>> = BTreeMap::new();
    for f in listing["siblings"].as_array().into_iter().flatten() {
        let Some(path) = f["rfilename"].as_str().filter(|p| p.ends_with(".gguf")) else { continue };
        let file = path.rsplit('/').next().unwrap_or(path);
        if helper(file) || path.split('/').any(|s| s.is_empty() || s.starts_with("..")) || path.contains(['\\', ':']) { continue; }
        let key = match split_part(file) { Some((stem, ..)) => path[..path.len() - file.len()].to_string() + stem, None => path.trim_end_matches(".gguf").into() };
        groups.entry(key).or_default().push(Part { path: path.into(), size: f["size"].as_u64().unwrap_or(0), sha256: f["lfs"]["sha256"].as_str().map(String::from) });
    }
    let mut out: Vec<Choice> = groups.into_iter().map(|(k, mut parts)| {
        parts.sort_by(|a, b| a.path.cmp(&b.path));
        let name = k.rsplit('/').next().unwrap_or(&k).to_string();
        Choice { quantization: quantization(&name), size: parts.iter().map(|p| p.size).sum(), name, parts }
    }).collect();
    out.sort_by_key(|c| c.size);
    out
}

pub async fn files(repo: &str) -> Result<Vec<Choice>> {
    check_repo(repo)?;
    Ok(choices(&get(reqwest::Url::parse(&format!("{API}/{repo}?blobs=true"))?).await?))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase { Downloading, Checking, Paused, Done, Failed }

#[derive(Debug, Clone, Serialize)]
pub struct Download { pub id: String, pub title: String, pub detail: String, pub done: u64, pub total: u64, pub phase: Phase, pub error: Option<String> }

/// What to fetch and where each file goes.
#[derive(Clone)]
struct Job { files: Vec<(String, PathBuf, Part)> }

type Table = BTreeMap<String, (Download, Job, Option<tokio::task::AbortHandle>)>;

#[derive(Clone, Default)]
pub struct Downloads(Arc<Mutex<Table>>);

impl Downloads {
    fn with<T>(&self, f: impl FnOnce(&mut Table) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn list(&self) -> Vec<Download> {
        self.with(|t| t.values().map(|x| x.0.clone()).collect())
    }

    pub fn model(&self, repo: &str, choice: Choice, into: &Path) -> Result<String> {
        check_repo(repo)?;
        let mut files = Vec::new();
        for p in &choice.parts {
            let rel = Path::new(&p.path);
            ensure!(rel.components().all(|c| matches!(c, std::path::Component::Normal(_))), "{:?} isn't a safe file name", p.path);
            files.push((format!("https://huggingface.co/{repo}/resolve/main/{}", p.path), into.join(repo).join(rel), p.clone()));
        }
        Ok(self.start(format!("{repo}/{}", choice.name), choice.name, repo.into(), Job { files }))
    }

    pub fn files(&self, id: &str, title: &str, detail: &str, files: Vec<(String, PathBuf, Part)>) -> String {
        self.start(id.into(), title.into(), detail.into(), Job { files })
    }

    fn start(&self, id: String, title: String, detail: String, job: Job) -> String {
        let busy = self.with(|t| t.get(&id).is_some_and(|x| matches!(x.0.phase, Phase::Downloading | Phase::Checking)));
        if busy {
            return id;
        }
        let total = job.files.iter().map(|f| f.2.size).sum();
        self.with(|t| t.insert(id.clone(), (Download { id: id.clone(), title, detail, done: 0, total, phase: Phase::Downloading, error: None }, job.clone(), None)));
        let (me, key) = (self.clone(), id.clone());
        let task = tokio::spawn(async move {
            let r = me.fetch(&key, &job).await;
            me.with(|t| if let Some(x) = t.get_mut(&key) {
                match r {
                    Ok(()) => { x.0.phase = Phase::Done; x.0.done = x.0.total; }
                    Err(e) => { x.0.phase = Phase::Failed; x.0.error = Some(format!("{e:#}")); }
                }
            });
        });
        self.with(|t| if let Some(x) = t.get_mut(&id) { x.2 = Some(task.abort_handle()); });
        id
    }

    /// Stop, keeping what has arrived so `resume` can continue.
    pub fn pause(&self, id: &str) {
        self.with(|t| if let Some(x) = t.get_mut(id).filter(|x| matches!(x.0.phase, Phase::Downloading | Phase::Checking)) {
            if let Some(h) = &x.2 { h.abort(); }
            x.0.phase = Phase::Paused;
        });
    }

    pub fn resume(&self, id: &str) {
        let again = self.with(|t| t.get(id).filter(|x| matches!(x.0.phase, Phase::Paused | Phase::Failed)).map(|x| (x.0.clone(), x.1.clone())));
        if let Some((d, job)) = again {
            self.start(d.id, d.title, d.detail, job);
        }
    }

    /// Forget it, and delete what was only partly downloaded.
    pub fn remove(&self, id: &str) {
        self.pause(id);
        if let Some((_, job, _)) = self.with(|t| t.remove(id)) {
            for (_, to, _) in job.files {
                let _ = std::fs::remove_file(partial(&to));
            }
        }
    }

    pub fn get(&self, id: &str) -> Option<Download> {
        self.with(|t| t.get(id).map(|x| x.0.clone()))
    }

    async fn fetch(&self, id: &str, job: &Job) -> Result<()> {
        let mut before = 0;
        for (url, to, part) in &job.files {
            if std::fs::metadata(to).is_ok_and(|m| m.len() == part.size) {
                before += part.size;
                continue;
            }
            let set = |done: u64, phase| self.with(|t| if let Some(x) = t.get_mut(id) { x.0.done = before + done; x.0.phase = phase; });
            one(url, to, part, &|done| set(done, Phase::Downloading)).await?;
            set(part.size, Phase::Checking);
            let (from, want) = (partial(to), part.sha256.clone());
            let got = tokio::task::spawn_blocking(move || sha256_file(&from)).await??;
            if want.is_some_and(|w| w != got) {
                std::fs::remove_file(partial(to))?;
                bail!("The download was damaged, so it was deleted. Try again.");
            }
            std::fs::rename(partial(to), to)?;
            before += part.size;
        }
        Ok(())
    }
}

fn partial(to: &Path) -> PathBuf {
    let mut name = to.file_name().unwrap_or_default().to_os_string();
    name.push(".part");
    to.with_file_name(name)
}

async fn one(url: &str, to: &Path, part: &Part, on: &(dyn Fn(u64) + Sync)) -> Result<()> {
    std::fs::create_dir_all(to.parent().context("no folder")?)?;
    let tmp = partial(to);
    let mut have = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
    if have > part.size {
        std::fs::remove_file(&tmp)?;
        have = 0;
    }
    if have == part.size && part.size > 0 {
        return Ok(());
    }
    let r = client()?.get(url).header("range", format!("bytes={have}-")).send().await.context("The download server didn't answer")?;
    ensure!(r.status().is_success(), "The download server answered {}", r.status());
    let append = r.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    if !append { have = 0; }
    let mut f = std::fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&tmp)?;
    let mut body = r.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk.context("The connection dropped. Resume to continue.")?;
        f.write_all(&chunk).context("Couldn't write the download. Is the disk full?")?;
        have += chunk.len() as u64;
        on(have);
    }
    ensure!(have == part.size, "The download ended early. Resume to continue.");
    Ok(())
}

pub fn sha256_file(p: &Path) -> Result<String> {
    let (mut f, mut h, mut buf) = (std::fs::File::open(p)?, Sha256::new(), vec![0; 1 << 20]);
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 { return Ok(crate::content::hex(&h.finalize())); }
        h.update(&buf[..n]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn groups_files_and_ignores_unsafe_names() {
        let v = json!({"siblings": [
            {"rfilename": "README.md", "size": 1}, {"rfilename": "M-Q8_0.gguf", "size": 90, "lfs": {"sha256": "aa"}},
            {"rfilename": "Q4/M-Q4_K_M-00002-of-00002.gguf", "size": 20}, {"rfilename": "Q4/M-Q4_K_M-00001-of-00002.gguf", "size": 30},
            {"rfilename": "mmproj-F16.gguf", "size": 5}, {"rfilename": "imatrix_unsloth.gguf", "size": 5}, {"rfilename": "mtp-M-Q4_0.gguf", "size": 5}, {"rfilename": "MTP/dflash-M-Q4_0.gguf", "size": 5}, {"rfilename": "../evil.gguf", "size": 5}, {"rfilename": "C:\\x.gguf", "size": 5}]});
        let c = choices(&v);
        assert_eq!(c.iter().map(|c| (c.name.as_str(), c.quantization.as_deref(), c.size, c.parts.len())).collect::<Vec<_>>(),
            [("M-Q4_K_M", Some("Q4_K_M"), 50, 2), ("M-Q8_0", Some("Q8_0"), 90, 1)]);
        assert_eq!(c[1].parts[0].sha256.as_deref(), Some("aa"));
        assert_eq!(quantization("Qwen4-35B-A3B-UD-Q4_K_XL").as_deref(), Some("Q4_K_XL"));
        assert_eq!(quantization("Qwen3-4B"), None);
    }

    /// Serves a file with range support, but cuts the first answer short.
    #[tokio::test]
    async fn resumes_and_checks_downloads() {
        use axum::{Router, http::HeaderMap, response::IntoResponse, routing::get};
        let data: Vec<u8> = (0..50_000u32).map(|i| i as u8).collect();
        let sum = crate::content::sha256(&data);
        let served = data.clone();
        let app = Router::new().route("/f", get(move |h: HeaderMap| async move {
            let from: usize = h["range"].to_str().unwrap().trim_start_matches("bytes=").trim_end_matches('-').parse().unwrap();
            let to = if from == 0 { 20_000 } else { served.len() };
            (axum::http::StatusCode::PARTIAL_CONTENT, served[from..to].to_vec()).into_response()
        }));
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/f", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await });
        let dir = std::env::temp_dir().join(format!("dyno-dl-{}", std::process::id()));
        let d = Downloads::default();
        let wait = async |id: &str| loop {
            let x = d.get(id).unwrap();
            if matches!(x.phase, Phase::Done | Phase::Failed) { return x; }
            tokio::time::sleep(Duration::from_millis(10)).await;
        };
        let part = |sum: &str| Part { path: "f".into(), size: 50_000, sha256: Some(sum.into()) };
        d.files("a", "a", "", vec![(url.clone(), dir.join("a"), part(&sum))]);
        assert_eq!(wait("a").await.phase, Phase::Failed);
        assert!(!dir.join("a").exists(), "an incomplete file never gets its final name");
        d.resume("a");
        assert_eq!((wait("a").await.phase, std::fs::read(dir.join("a")).unwrap() == data), (Phase::Done, true));
        d.files("b", "b", "", vec![(url.clone(), dir.join("b"), part("00"))]);
        wait("b").await;
        d.resume("b");
        let b = wait("b").await;
        assert!(b.error.unwrap().contains("damaged") && !dir.join("b").exists() && !dir.join("b.part").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
