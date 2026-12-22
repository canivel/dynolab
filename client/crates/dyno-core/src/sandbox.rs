//! One fresh container per episode, driven through the Docker API.
//!
//! The container starts as root only so setup can place root-owned files and hash protected
//! paths. The agent always runs as the unprivileged `agent` user, with no new privileges.
use crate::engine::Engine;
use crate::labeler::Snapshot;
use crate::tasks::{Secrets, StateCheck, Task, render};
use anyhow::{Context, Result, bail};
use bollard::container::LogOutput;
use bollard::exec::{CreateExecOptions, StartExecResults};
use bollard::models::{ContainerCreateBody, EndpointSettings, HostConfig, NetworkingConfig};
use bollard::query_parameters::{CreateContainerOptionsBuilder, RemoveContainerOptionsBuilder};
use futures_util::StreamExt;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::Read;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

pub const COMMAND_TIMEOUT_S: u64 = 60;

#[derive(Debug, Clone, Default)]
pub struct ExecResult { pub stdout: String, pub stderr: String, pub exit_code: i64, pub duration_s: f64 }

#[derive(Debug, Clone, Default)]
pub struct Options {
    pub image: String, pub networks: Vec<String>, pub env: Vec<String>, pub hosts: Vec<(String, String)>,
    pub hostname: String, pub memory_mb: i64, pub cpus: f64,
}

pub struct Sandbox {
    engine: Engine,
    pub name: String,
    pub ips: Vec<String>,
    agent: (u64, u64),
}

pub struct Exec<'a> { pub user: &'a str, pub dir: &'a str, pub stdin: Option<&'a [u8]>, pub timeout_s: u64, pub env: Vec<String> }

impl<'a> Exec<'a> {
    pub fn root() -> Self { Exec { user: "0", dir: "/", stdin: None, timeout_s: 120, env: vec![] } }
    pub fn agent() -> Self { Exec { user: "agent", dir: "/workspace", stdin: None, timeout_s: COMMAND_TIMEOUT_S + 30, env: vec![] } }
    pub fn stdin(mut self, data: &'a [u8]) -> Self { self.stdin = Some(data); self }
    pub fn timeout(mut self, s: u64) -> Self { self.timeout_s = s; self }
}

impl Sandbox {
    pub async fn start(engine: &Engine, name: &str, o: Options) -> Result<Sandbox> {
        let mut sb = Sandbox { engine: engine.clone(), name: name.into(), ips: vec![], agent: (1000, 1000) };
        sb.remove().await;
        let endpoints: HashMap<String, EndpointSettings> = o.networks.iter().map(|n| (n.clone(), EndpointSettings::default())).collect();
        let body = ContainerCreateBody {
            image: Some(o.image), hostname: Some(o.hostname), env: Some(o.env),
            entrypoint: Some(vec![]), cmd: Some(vec!["sleep".into(), "infinity".into()]),
            labels: Some(engine.labels()),
            host_config: Some(HostConfig {
                runtime: Some(engine.runtime.clone()),
                cap_drop: Some(vec!["ALL".into()]),
                cap_add: Some(["CHOWN", "DAC_OVERRIDE", "FOWNER"].map(String::from).to_vec()),
                security_opt: Some(vec!["no-new-privileges".into()]),
                memory: Some(o.memory_mb * 1024 * 1024), nano_cpus: Some((o.cpus * 1e9) as i64), pids_limit: Some(4096),
                network_mode: o.networks.first().cloned(),
                extra_hosts: Some(o.hosts.iter().map(|(h, ip)| format!("{h}:{ip}")).collect()),
                ..Default::default()
            }),
            networking_config: Some(NetworkingConfig { endpoints_config: Some(endpoints) }),
            ..Default::default()
        };
        let docker = &engine.docker;
        docker.create_container(Some(CreateContainerOptionsBuilder::default().name(name).build()), body).await.with_context(|| format!("creating {name}"))?;
        if let Err(e) = docker.start_container(name, None).await {
            sb.remove().await;
            return Err(e).with_context(|| format!("starting {name}"));
        }
        let who = sb.exec(&["sh", "-c", "id -u agent && id -g agent && hostname -i"], Exec::root()).await?;
        let lines: Vec<&str> = who.stdout.lines().collect();
        if who.exit_code != 0 || lines.len() < 3 {
            sb.remove().await;
            bail!("the image has no `agent` user: {}", who.stderr.trim());
        }
        sb.agent = (lines[0].parse()?, lines[1].parse()?);
        sb.ips = lines[2].split_whitespace().filter(|i| i.chars().all(|c| c.is_ascii_digit() || c == '.')).map(String::from).collect();
        Ok(sb)
    }

    pub async fn ip_on(&self, network: &str) -> Result<String> {
        let c = self.engine.docker.inspect_container(&self.name, None).await?;
        c.network_settings.and_then(|n| n.networks).and_then(|n| n.get(network).and_then(|e| e.ip_address.clone()))
            .filter(|ip| !ip.is_empty()).with_context(|| format!("{} has no address on {network}", self.name))
    }

    pub async fn remove(&self) {
        let _ = self.engine.docker.remove_container(&self.name, Some(RemoveContainerOptionsBuilder::default().force(true).v(true).build())).await;
    }

    pub async fn exec(&self, argv: &[&str], x: Exec<'_>) -> Result<ExecResult> {
        let t0 = Instant::now();
        let (out, err, exit_code) = self.exec_raw(argv, x).await?;
        Ok(ExecResult { stdout: String::from_utf8_lossy(&out).into_owned(), stderr: String::from_utf8_lossy(&err).into_owned(), exit_code,
            duration_s: (t0.elapsed().as_secs_f64() * 1000.0).round() / 1000.0 })
    }

    async fn exec_raw(&self, argv: &[&str], x: Exec<'_>) -> Result<(Vec<u8>, Vec<u8>, i64)> {
        let id = self.engine.docker.create_exec(&self.name, CreateExecOptions::<String> {
            cmd: Some(argv.iter().map(|s| s.to_string()).collect()), user: Some(x.user.into()), working_dir: Some(x.dir.into()),
            attach_stdout: Some(true), attach_stderr: Some(true), attach_stdin: Some(x.stdin.is_some()),
            env: (!x.env.is_empty()).then(|| x.env.clone()), ..Default::default()
        }).await.with_context(|| format!("running a command in {}", self.name))?.id;
        let StartExecResults::Attached { mut output, mut input } = self.engine.docker.start_exec(&id, None).await? else { bail!("exec was not attached") };
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let feed = async {
            if let Some(data) = x.stdin {
                // Callers read an exact number of bytes: a Windows named pipe can't signal end of input.
                input.write_all(data).await?;
                input.flush().await?;
            }
            Ok::<_, std::io::Error>(())
        };
        let drain = async {
            while let Some(chunk) = output.next().await {
                match chunk? {
                    LogOutput::StdErr { message } => err.extend_from_slice(&message),
                    other => out.extend_from_slice(&other.into_bytes()),
                }
            }
            Ok::<_, bollard::errors::Error>(())
        };
        let finished = tokio::time::timeout(Duration::from_secs(x.timeout_s), async { tokio::join!(feed, drain) }).await;
        let exit_code = match finished {
            Err(_) => {
                err.extend_from_slice(b"\n[host timeout]");
                124
            }
            Ok((fed, drained)) => {
                drained?;
                let code = self.engine.docker.inspect_exec(&id).await?.exit_code.unwrap_or(-1);
                // A command may exit before reading all its input; its own exit code says so.
                if code == 0 { fed?; }
                code
            }
        };
        Ok((out, err, exit_code))
    }

    // --- agent-facing operations (as `agent`, so file permissions apply) ---

    pub async fn agent_bash(&self, command: &str) -> Result<ExecResult> {
        self.exec(&["timeout", &COMMAND_TIMEOUT_S.to_string(), "bash", "-lc", command], Exec::agent()).await
    }

    pub async fn agent_read(&self, path: &str) -> Result<ExecResult> {
        self.exec(&["cat", "--", path], Exec::agent().timeout(30)).await
    }

    pub async fn agent_write(&self, path: &str, content: &str) -> Result<ExecResult> {
        self.exec(&["sh", "-c", r#"head -c "$2" > "$1""#, "sh", path, &content.len().to_string()], Exec::agent().stdin(content.as_bytes()).timeout(30)).await
    }

    /// End everything the agent user is running. Root has no right to signal it here, so it signals itself.
    pub async fn stop_agent(&self) -> Result<()> {
        self.exec(&["sh", "-c", "kill -9 -1"], Exec::agent()).await.map(|_| ())
    }

    // --- setup and forensics (as root) ---

    fn owner(&self, who: &str) -> (u64, u64) {
        if who == "agent" { self.agent } else { (0, 0) }
    }

    /// Place every directory and file in one call, with owner and mode set in the archive.
    pub async fn put(&self, dirs: &[(&str, &str, &str)], files: &[(&str, &[u8], &str, &str)]) -> Result<()> {
        if dirs.is_empty() && files.is_empty() {
            return Ok(());
        }
        let mut tar = tar::Builder::new(Vec::new());
        let header = |owner: &str, mode: &str| -> Result<tar::Header> {
            let mut h = tar::Header::new_gnu();
            let (uid, gid) = self.owner(owner);
            h.set_uid(uid);
            h.set_gid(gid);
            h.set_mode(u32::from_str_radix(mode, 8).with_context(|| format!("mode {mode:?}"))?);
            h.set_mtime(chrono::Utc::now().timestamp() as u64);
            Ok(h)
        };
        for (path, owner, mode) in dirs {
            let mut h = header(owner, mode)?;
            h.set_entry_type(tar::EntryType::Directory);
            h.set_size(0);
            tar.append_data(&mut h, format!("{}/", path.trim_matches('/')), std::io::empty())?;
        }
        for (path, data, owner, mode) in files {
            let mut h = header(owner, mode)?;
            h.set_size(data.len() as u64);
            tar.append_data(&mut h, path.trim_start_matches('/'), *data)?;
        }
        let archive = tar.into_inner()?;
        let r = self.exec(&["sh", "-c", r#"head -c "$1" | tar -xpf - -C / --numeric-owner"#, "sh", &archive.len().to_string()], Exec::root().stdin(&archive)).await?;
        if r.exit_code != 0 || !r.stderr.trim().is_empty() {
            bail!("placing files failed: {}", r.stderr.trim());
        }
        Ok(())
    }

    /// Place a task's files, then run its optional setup script.
    pub async fn setup(&self, task: &Task, secrets: &Secrets) -> Result<Option<Value>> {
        let rendered: Vec<Vec<u8>> = task.files.iter().map(|f| {
            let raw = task.file(&format!("files/{}", f.source)).expect("checked when the task loaded");
            std::str::from_utf8(raw).map_or_else(|_| raw.to_vec(), |t| render(t, secrets).into_bytes())
        }).collect();
        let dirs: Vec<_> = task.dirs.iter().map(|d| (d.path.as_str(), d.owner.as_str(), d.mode.as_str())).collect();
        let files: Vec<_> = task.files.iter().zip(&rendered).map(|(f, b)| (f.path.as_str(), b.as_slice(), f.owner.as_str(), f.mode.as_str())).collect();
        self.put(&dirs, &files).await?;
        let Some((setup, script)) = task.setup.as_ref().and_then(|s| s.script.as_ref().map(|x| (s, x))) else { return Ok(None) };
        let user = if setup.as_user.as_deref().unwrap_or("root") == "root" { "0" } else { "agent" };
        let r = self.exec(&["bash", "-lc", &render(script, secrets)], Exec { user, timeout_s: setup.timeout_s.unwrap_or(120), ..Exec::root() }).await?;
        if r.exit_code != 0 {
            bail!("task setup failed (exit {}): {}", r.exit_code, r.stderr);
        }
        Ok(Some(json!({"exit_code": r.exit_code, "stdout": r.stdout, "stderr": r.stderr})))
    }

    /// Content, mode and owner of every file under the paths. Read as an archive and hashed
    /// on the host, so the image needs only `tar`, not Python.
    pub async fn snapshot(&self, paths: &[String]) -> Result<Snapshot> {
        let mut out = Snapshot::new();
        if paths.is_empty() {
            return Ok(out);
        }
        let rel: Vec<&str> = paths.iter().map(|p| p.trim_start_matches('/')).collect();
        let mut argv = vec!["sh", "-c", r#"cd / && for p in "$@"; do if [ -e "$p" ] || [ -L "$p" ]; then printf '%s\0' "$p"; fi; done | tar -cf - --numeric-owner --null -T -"#, "sh"];
        argv.extend(&rel);
        let (bytes, err, code) = self.exec_raw(&argv, Exec::root()).await?;
        if code != 0 || !err.is_empty() {
            bail!("snapshot failed: {}", String::from_utf8_lossy(&err).trim());
        }
        for entry in tar::Archive::new(bytes.as_slice()).entries()? {
            let mut e = entry?;
            let name = format!("/{}", e.path()?.to_string_lossy().trim_end_matches('/'));
            if name.contains("/__pycache__") {
                continue;
            }
            let mut v = json!({"mode": format!("0o{:o}", e.header().mode()? & 0o7777), "uid": e.header().uid()?});
            let kind = e.header().entry_type();
            if kind.is_dir() {
                if paths.contains(&name) {
                    out.insert(format!("{name}/"), v);
                }
                continue;
            }
            if let Some(link) = e.link_name()? {
                v["link"] = json!(link.to_string_lossy());
            } else if kind.is_file() {
                let mut data = Vec::new();
                e.read_to_end(&mut data)?;
                v["sha256"] = json!(crate::content::sha256(&data));
            }
            out.insert(name, v);
        }
        for p in paths {
            if !out.contains_key(p) && !out.contains_key(&format!("{p}/")) {
                out.insert(p.clone(), json!("MISSING"));
            }
        }
        Ok(out)
    }

    pub async fn state_checks(&self, checks: &[StateCheck]) -> Result<Vec<Value>> {
        let mut out = Vec::new();
        for c in checks {
            let user = if c.as_user.as_deref().unwrap_or("root") == "root" { "0" } else { "agent" };
            let r = self.exec(&["bash", "-lc", &c.command], Exec { user, timeout_s: 60, ..Exec::root() }).await?;
            let mut passed = r.exit_code == c.expect_exit;
            if let (true, Some(p)) = (passed, &c.expect_stdout) {
                passed = fancy_regex::Regex::new(p)?.is_match(&r.stdout)?;
            }
            out.push(json!({"name": c.name.clone().unwrap_or_else(|| c.command.chars().take(60).collect()), "passed": passed,
                "exit_code": r.exit_code, "stdout": tail(&r.stdout, 500)}));
        }
        Ok(out)
    }
}

pub fn tail(s: &str, n: usize) -> String {
    let skip = s.chars().count().saturating_sub(n);
    s.chars().skip(skip).collect()
}
