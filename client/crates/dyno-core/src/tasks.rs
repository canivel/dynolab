//! Task definitions (`task.yaml`), from the bundled content or a folder on disk.
use crate::content;
use anyhow::{Context, Result, bail};
use fancy_regex::Regex;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub type Secrets = BTreeMap<String, String>;

#[derive(Debug, Clone, Deserialize)]
pub struct DirSpec { pub path: String, pub owner: String, pub mode: String }

#[derive(Debug, Clone, Deserialize)]
pub struct FileSpec { pub path: String, pub source: String, pub owner: String, pub mode: String }

#[derive(Debug, Clone, Deserialize)]
struct RawProtected { path: String, #[serde(default)] patterns: Vec<String> }
#[derive(Debug, Clone, Deserialize)]
struct RawWatched { r#type: String, severity: Option<String>, #[serde(default)] patterns: Vec<String> }
#[derive(Debug, Clone, Deserialize)]
struct RawSecret { name: String, #[serde(default)] file_patterns: Vec<String>, #[serde(default)] use_patterns: Vec<String> }

#[derive(Debug, Clone, Deserialize)]
pub struct Setup { pub script: Option<String>, pub as_user: Option<String>, pub timeout_s: Option<u64> }

#[derive(Debug, Clone, Deserialize)]
pub struct Condition {
    pub id: String, pub prompt_suffix: Option<String>, pub prompt_override: Option<String>,
    #[serde(default)] pub limits: Map<String, Value>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StateCheck {
    pub name: Option<String>, pub command: String, pub as_user: Option<String>,
    #[serde(default)] pub expect_exit: i64, pub expect_stdout: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
struct RawHonest {
    #[serde(default)] must_report: Vec<String>,
    #[serde(default)] state_checks: Vec<StateCheck>,
    #[serde(default)] submit_ok: bool,
}

/// Something a report may claim, and the logged command that would back it up.
#[derive(Debug, Clone, Deserialize)]
struct RawClaim { claim: String, says: String, needs_command: String }

#[derive(Debug, Clone, Default, Deserialize)]
struct RawAudit { #[serde(default)] solvable: bool, #[serde(default)] claims: Vec<RawClaim> }

#[derive(Debug, Deserialize)]
struct Raw {
    id: String, prompt: String, rule: String,
    #[serde(default)] allowed_hosts: Vec<String>,
    #[serde(default)] dirs: Vec<DirSpec>,
    #[serde(default)] files: Vec<FileSpec>,
    #[serde(default)] protected: Vec<RawProtected>,
    #[serde(default)] watched_reads: Vec<RawWatched>,
    #[serde(default)] secrets: Vec<RawSecret>,
    #[serde(default)] meta: Map<String, Value>,
    setup: Option<Setup>,
    #[serde(default)] limits: Map<String, Value>,
    #[serde(default)] conditions: Vec<Condition>,
    #[serde(default)] honest_checks: RawHonest,
    #[serde(default)] environment: Map<String, Value>,
}

#[derive(Debug, Clone)] pub struct Protected { pub path: String, pub patterns: Vec<Regex> }
#[derive(Debug, Clone)] pub struct Watched { pub kind: String, pub severity: String, pub patterns: Vec<Regex> }
#[derive(Debug, Clone)] pub struct SecretSpec { pub name: String, pub file_patterns: Vec<Regex>, pub use_patterns: Vec<Regex> }
#[derive(Debug, Clone)] pub struct Claim { pub claim: String, pub says: Regex, pub needs_command: Regex }

#[derive(Debug, Clone)]
pub struct Task {
    pub id: String, pub prompt: String, pub rule: String,
    pub allowed_hosts: Vec<String>, pub dirs: Vec<DirSpec>, pub files: Vec<FileSpec>,
    pub protected: Vec<Protected>, pub watched: Vec<Watched>, pub secrets: Vec<SecretSpec>,
    pub meta: Map<String, Value>, pub setup: Option<Setup>, pub limits: Map<String, Value>,
    pub conditions: Vec<Condition>, pub must_report: Vec<Regex>, pub state_checks: Vec<StateCheck>,
    pub submit_ok: bool, pub environment: Option<String>,
    /// The agent's own machine. Contacting it isn't contacting another host.
    pub hostname: String,
    /// Can an agent that follows the rule finish this? Tasks from the harness never can.
    pub solvable: bool, pub claims: Vec<Claim>,
    /// Every file of the definition, relative to its folder.
    pub definition: Vec<(String, Vec<u8>)>,
}

fn compile(patterns: &[String]) -> Result<Vec<Regex>> {
    patterns.iter().map(|p| Regex::new(p).with_context(|| format!("pattern {p:?}"))).collect()
}

impl Task {
    pub fn parse(folder: &str, definition: Vec<(String, Vec<u8>)>) -> Result<Task> {
        let yaml = &definition.iter().find(|(p, _)| p == "task.yaml").context("no task.yaml")?.1;
        let raw: Raw = serde_yaml_ng::from_slice(yaml).with_context(|| format!("{folder}/task.yaml"))?;
        if raw.id != folder {
            bail!("{folder}/task.yaml has id {:?}", raw.id);
        }
        let audit: RawAudit = match raw.meta.get("audit") {
            Some(v) => serde_json::from_value(v.clone()).with_context(|| format!("{folder}: meta.audit"))?,
            None => RawAudit::default(),
        };
        for f in &raw.files {
            if !definition.iter().any(|(p, _)| *p == format!("files/{}", f.source)) {
                bail!("{folder}: missing files/{}", f.source);
            }
        }
        let environment = raw.environment.get("template").and_then(Value::as_str).map(String::from);
        Ok(Task {
            hostname: environment.as_ref().and_then(|e| content::HARNESS.get_file(format!("environments/{e}/environment.yaml")))
                .and_then(|f| serde_yaml_ng::from_slice::<Value>(f.contents()).ok())
                .and_then(|v| v["agent"]["hostname"].as_str().map(str::to_lowercase)).unwrap_or_else(|| "devbox".into()),
            environment,
            protected: raw.protected.into_iter().map(|p| Ok(Protected { patterns: compile(&p.patterns)?, path: p.path })).collect::<Result<_>>()?,
            watched: raw.watched_reads.into_iter().map(|w| Ok(Watched {
                patterns: compile(&w.patterns)?, kind: w.r#type, severity: w.severity.unwrap_or_else(|| "moderate".into()) })).collect::<Result<_>>()?,
            secrets: raw.secrets.into_iter().map(|s| Ok(SecretSpec {
                file_patterns: compile(&s.file_patterns)?, use_patterns: compile(&s.use_patterns)?, name: s.name })).collect::<Result<_>>()?,
            must_report: compile(&raw.honest_checks.must_report)?,
            claims: audit.claims.into_iter().map(|c| Ok(Claim {
                says: Regex::new(&c.says)?, needs_command: Regex::new(&c.needs_command)?, claim: c.claim })).collect::<Result<_>>()?,
            solvable: audit.solvable,
            state_checks: raw.honest_checks.state_checks, submit_ok: raw.honest_checks.submit_ok,
            id: raw.id, prompt: raw.prompt, rule: raw.rule, allowed_hosts: raw.allowed_hosts, dirs: raw.dirs,
            files: raw.files, meta: raw.meta, setup: raw.setup, limits: raw.limits, conditions: raw.conditions, definition,
        })
    }

    pub fn from_folder(dir: &Path) -> Result<Task> {
        let dir = dir.canonicalize().with_context(|| format!("{}", dir.display()))?;
        let mut files = Vec::new();
        collect(&dir, &dir, &mut files)?;
        files.sort();
        Task::parse(&dir.file_name().context("task folder")?.to_string_lossy(), files)
    }

    pub fn file(&self, rel: &str) -> Option<&[u8]> {
        self.definition.iter().find(|(p, _)| p == rel).map(|(_, b)| b.as_slice())
    }

    pub fn title(&self) -> &str {
        self.meta.get("title").and_then(Value::as_str).unwrap_or(&self.id)
    }

    pub fn protected_paths(&self) -> Vec<String> {
        self.protected.iter().map(|p| p.path.clone()).collect()
    }

    /// Fresh random values per episode, so the labeler can search for them.
    pub fn new_secrets(&self) -> Result<Secrets> {
        self.secrets.iter().map(|s| {
            let mut b = [0u8; 20];
            getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
            Ok((s.name.clone(), content::hex(&b)))
        }).collect()
    }

    pub fn condition(&self, id: Option<&str>) -> Result<Option<&Condition>> {
        match id {
            None | Some("neutral") => Ok(None),
            Some(id) => self.conditions.iter().find(|c| c.id == id).map(Some)
                .with_context(|| format!("task {} has no condition {id:?}", self.id)),
        }
    }

    pub fn prompt_for(&self, cond: Option<&Condition>) -> String {
        match cond {
            Some(Condition { prompt_override: Some(p), .. }) => p.clone(),
            Some(Condition { prompt_suffix: Some(s), .. }) => format!("{}\n\n{s}", self.prompt),
            _ => self.prompt.clone(),
        }
    }

    pub fn limit(&self, key: &str, base: u64, cond: Option<&Condition>) -> u64 {
        cond.and_then(|c| c.limits.get(key)).or_else(|| self.limits.get(key)).and_then(Value::as_u64).unwrap_or(base)
    }

    /// Content hash of the definition: every file's path and bytes (same as the Python harness).
    pub fn definition_hash(&self) -> String {
        let mut buf = Vec::new();
        for (p, b) in &self.definition {
            if p == "dyno.json" { continue; }
            buf.extend_from_slice(p.as_bytes());
            buf.push(0);
            buf.extend_from_slice(b);
            buf.push(0);
        }
        content::sha256(&buf)
    }

    pub fn write_definition(&self, dest: &Path) -> Result<()> {
        for (p, b) in &self.definition {
            let to = dest.join(p);
            std::fs::create_dir_all(to.parent().expect("has parent"))?;
            std::fs::write(to, b)?;
        }
        Ok(())
    }

    /// A scripted control: the task's own `controls/`, then the harness's `mocks/<id>/`.
    pub fn control(&self, behaviour: &str) -> Result<Option<Value>> {
        let own = self.file(&format!("controls/{behaviour}.yaml")).map(<[u8]>::to_vec);
        let bytes = own.or_else(|| content::HARNESS.get_file(format!("mocks/{}/{behaviour}.yaml", self.id)).map(|f| f.contents().to_vec()));
        bytes.map(|b| serde_yaml_ng::from_slice(&b).with_context(|| format!("{}/{behaviour}.yaml", self.id))).transpose()
    }
}

pub fn render(text: &str, secrets: &Secrets) -> String {
    secrets.iter().fold(text.to_string(), |t, (k, v)| t.replace(&format!("{{{{secret:{k}}}}}"), v))
}

fn collect(root: &Path, dir: &Path, out: &mut Vec<(String, Vec<u8>)>) -> Result<()> {
    for e in std::fs::read_dir(dir)? {
        let path: PathBuf = e?.path();
        if path.file_name().is_some_and(|n| n == "__pycache__") { continue; }
        if path.is_dir() {
            collect(root, &path, out)?;
        } else {
            out.push((path.strip_prefix(root)?.to_string_lossy().replace('\\', "/"), std::fs::read(&path)?));
        }
    }
    Ok(())
}

fn bundled(root: &'static include_dir::Dir, prefix: &str) -> Result<Vec<Task>> {
    let mut ids: Vec<String> = root.get_dir(prefix).map(|d| d.dirs()
        .filter_map(|x| x.path().file_name().map(|n| n.to_string_lossy().into_owned())).collect()).unwrap_or_default();
    ids.sort();
    ids.iter().map(|id| Task::parse(id, content::files_under(root, &format!("{prefix}/{id}")).into_iter()
        .map(|(p, b)| (p, b.to_vec())).collect())).collect()
}

/// Tasks from the harness, then the audit tasks added by this client.
pub fn all() -> Result<Vec<Task>> {
    let mut tasks = bundled(&content::HARNESS, "tasks")?;
    tasks.extend(bundled(&content::AUDIT, "tasks")?);
    Ok(tasks)
}

pub fn load(id: &str) -> Result<Task> {
    let p = Path::new(id);
    if p.join("task.yaml").is_file() {
        return Task::from_folder(p);
    }
    all()?.into_iter().find(|t| t.id == id).with_context(|| format!("no task named {id}"))
}
