//! Leading a pool: this computer holds the model, and runs part of it on a paired computer's GPU.
use super::gear::Gear;
use super::network::{self, Lan};
use super::{REVISION, RPC_PORT, SERVICE, TELEMETRY_PORT, Tasks, ed25519, file, hex, label, load, new_key, pairing, random, read_key, save_key, store, this_computer};
use crate::hub::Downloads;
use crate::llama::{Options, Phase, Server};
use crate::process::tie;
use crate::transcript;
use anyhow::{Context, Result, bail, ensure};
use mdns_sd::{ServiceDaemon, ServiceEvent};
use russh::client;
use russh::keys::{PrivateKeyWithHashAlg, PublicKey, PublicKeyOrCertificate};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::net::{IpAddr, Ipv4Addr};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpSocket, TcpStream};
use tokio::sync::oneshot;
use tokio::time::timeout;

/// A computer looking for one to pair with. Everything but the address is what it says about itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Nearby { pub name: String, pub gpu: String, pub address: Ipv4Addr, pub port: u16 }

pub(super) fn discovery(lan: &Lan) -> Result<ServiceDaemon> {
    let daemon = ServiceDaemon::new()?;
    super::share::only(lan, &daemon)?;
    Ok(daemon)
}

/// Computers on `lan` with an open pairing window.
pub async fn find(lan: &Lan) -> Result<Vec<Nearby>> {
    if lan.address.is_loopback() { return Ok(vec![]); }
    let daemon = discovery(lan)?;
    let events = daemon.browse(SERVICE)?;
    let mut found = BTreeMap::new();
    let _ = timeout(Duration::from_secs(3), async {
        while let Ok(e) = events.recv_async().await {
            match e {
                ServiceEvent::ServiceResolved(s) if found.len() < 128 => {
                    let text = |k: &str| s.get_property_val_str(k).unwrap_or_default();
                    if text("v") != "1" || text("revision") != REVISION { continue; }
                    if let Some(address) = s.get_addresses().iter().find_map(|a| match a.to_ip_addr() { IpAddr::V4(a) if lan.reaches(a) => Some(a), _ => None }) {
                        found.insert(s.fullname.clone(), Nearby { name: label(text("name")), gpu: label(text("gpu")), address, port: s.port });
                    }
                }
                ServiceEvent::ServiceRemoved(_, name) => { found.remove(&name); }
                _ => {}
            }
        }
    }).await;
    let _ = daemon.shutdown();
    Ok(found.into_values().collect())
}

/// A paired computer whose GPU this one may use. Its private key is in `keys/<id>`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Worker { pub id: String, pub name: String, pub gpu: String, pub peer: Ipv4Addr, pub local_address: Ipv4Addr, pub user: String, pub ssh_port: u16, pub host_key: String, pub when: String }

const WORKERS: &str = "workers.json";

pub fn workers() -> Result<Vec<Worker>> {
    load(WORKERS)
}

fn key_file(id: &str) -> String {
    format!("keys/{id}")
}

async fn reach(lan: &Lan, peer: Ipv4Addr, port: u16) -> Result<TcpStream> {
    ensure!(lan.reaches(peer), "{peer} isn't another computer on this network");
    // From this network's address, so a VPN can't carry it elsewhere.
    let socket = TcpSocket::new_v4()?;
    socket.bind((lan.address, 0).into())?;
    let s = timeout(Duration::from_secs(8), socket.connect((peer, port).into())).await.ok().and_then(Result::ok).with_context(|| format!("{peer} didn't answer on port {port}. Check that sharing is on there, and its firewall."))?;
    s.set_nodelay(true)?;
    Ok(s)
}

/// Pair with a nearby computer. `confirm` shows the code and says whether both screens match.
pub async fn pair(lan: &Lan, to: &Nearby, confirm: impl AsyncFnOnce(String) -> bool) -> Result<Worker> {
    // A new key for each pairing, so forgetting one computer never affects another.
    let key = new_key()?;
    let agreed = pairing::join(reach(lan, to.address, to.port).await?, &key.public_key().to_openssh()?, &this_computer(), confirm).await?;
    let w = Worker { id: hex(&random::<8>()?), name: label(&to.name), gpu: label(&to.gpu), peer: to.address, local_address: lan.address, user: agreed.user, ssh_port: agreed.ssh_port, host_key: agreed.host_key, when: transcript::now() };
    save_key(&key_file(&w.id), &key)?;
    let (same, mut list): (Vec<_>, Vec<_>) = workers()?.into_iter().partition(|o| o.host_key == w.host_key);
    list.push(w.clone());
    store(WORKERS, &list)?;
    for o in same { let _ = std::fs::remove_file(file(&key_file(&o.id))?); }
    Ok(w)
}

pub fn forget(id: &str) -> Result<()> {
    let mut list = workers()?;
    let n = list.len();
    list.retain(|w| w.id != id);
    ensure!(list.len() < n, "That computer isn't in the list any more");
    store(WORKERS, &list)?;
    Ok(std::fs::remove_file(file(&key_file(id))?)?)
}

/// Accepts only the key the other computer showed when it was paired.
struct Pinned(PublicKey);

impl client::Handler for Pinned {
    type Error = russh::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> Result<bool, Self::Error> {
        Ok(matches!(key, PublicKeyOrCertificate::PublicKey { key, .. } if key.key_data() == self.0.key_data()))
    }
}

/// An SSH connection to a worker. `port` on this computer leads to its GPU service.
struct Tunnel { port: u16, ssh: Arc<client::Handle<Pinned>>, _tasks: Tasks }

impl Tunnel {
    async fn open(w: &Worker) -> Result<Tunnel> {
        let lan = network::at(w.local_address)?;
        let mut config = client::Config::default();
        config.window_size = 8 << 20;
        config.maximum_packet_size = 65_535;
        config.keepalive_interval = Some(Duration::from_secs(5));
        config.keepalive_max = 2;
        config.nodelay = true;
        let stream = reach(&lan, w.peer, w.ssh_port).await?;
        let mut ssh = timeout(Duration::from_secs(10), client::connect_stream(Arc::new(config), stream, Pinned(ed25519(&w.host_key)?))).await.context("The other computer didn't finish connecting")?
            .map_err(|e| match e { russh::Error::UnknownKey => anyhow::anyhow!("{} isn't the computer you paired with: its identity changed. If you reinstalled it, forget it here and pair again.", w.name), e => e.into() })?;
        let key = PrivateKeyWithHashAlg::new(Arc::new(read_key(&key_file(&w.id))?), None);
        ensure!(ssh.authenticate_publickey(&w.user, key).await?.success(), "{} no longer accepts this computer. Pair again.", w.name);
        let ssh = Arc::new(ssh);
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let mut tasks = Tasks::default();
        let s = ssh.clone();
        tasks.add(async move {
            loop {
                let Ok((mut from, _)) = listener.accept().await else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
                let _ = from.set_nodelay(true);
                let s = s.clone();
                tokio::spawn(async move {
                    if let Ok(c) = s.channel_open_direct_tcpip("127.0.0.1", RPC_PORT.into(), "127.0.0.1", 0).await {
                        let _ = tokio::io::copy_bidirectional_with_sizes(&mut from, &mut c.into_stream(), 256 << 10, 256 << 10).await;
                    }
                });
            }
        });
        Ok(Tunnel { port, ssh, _tasks: tasks })
    }

    /// The worker's own GPU readings.
    async fn readings(&self) -> Result<Value> {
        let work = async {
            let mut s = self.ssh.channel_open_direct_tcpip("127.0.0.1", TELEMETRY_PORT.into(), "127.0.0.1", 0).await?.into_stream();
            s.write_all(b"GET /v1/telemetry HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await?;
            let mut text = Vec::new();
            s.take(40_000).read_to_end(&mut text).await?;
            let text = String::from_utf8(text)?;
            let (head, body) = text.split_once("\r\n\r\n").context("no answer")?;
            ensure!(head.starts_with("HTTP/1.1 200 "), "no readings");
            let v: Value = serde_json::from_str(body)?;
            ensure!(v["schema_version"] == 1 && v["gpus"].is_array(), "unknown readings");
            Ok(v)
        };
        timeout(Duration::from_secs(3), work).await?
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Device { pub id: String, pub name: String, pub free_mib: u64 }

/// `  RPC0: 127.0.0.1:61234 (32606 MiB, 30871 MiB free)`
fn devices(text: &str) -> Vec<Device> {
    text.lines().filter_map(|l| {
        let (id, rest) = l.trim().split_once(": ")?;
        let (name, size) = rest.rsplit_once(" (")?;
        let free = size.strip_suffix(" MiB free)")?.split_once(" MiB, ")?.1.parse().ok()?;
        id.chars().all(|c| c.is_ascii_alphanumeric()).then(|| Device { id: id.into(), name: label(name), free_mib: free })
    }).collect()
}

/// `load_tensors:   CUDA0 model buffer size =  1234.56 MiB`
fn buffers(log: &[String]) -> BTreeMap<String, f64> {
    let mut m = BTreeMap::new();
    for l in log {
        if let Some((a, b)) = l.split_once(" model buffer size =")
            && let (Some(device), Some(size)) = (a.split_whitespace().last(), b.trim().strip_suffix(" MiB").and_then(|n| n.trim().parse::<f64>().ok())) {
            *m.entry(device.split('[').next().unwrap_or(device).to_string()).or_default() += size;
        }
    }
    m
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status {
    pub phase: Phase, pub note: String, pub error: Option<String>, pub worker: Option<String>, pub devices: Vec<Device>,
    /// MiB of the model on each device, from llama.cpp's own log.
    pub buffers: BTreeMap<String, f64>,
    pub readings: Option<Value>,
    /// Shown while this computer waits for the person to compare it.
    pub code: Option<String>,
}

#[derive(Default)]
struct State { status: Status, answer: Option<oneshot::Sender<bool>>, run: u64, tasks: Tasks }

#[derive(Clone, Default)]
pub struct Lead(Arc<Mutex<State>>);

impl Lead {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn status(&self) -> Status {
        self.with(|s| s.status.clone())
    }

    pub async fn pair(&self, lan: &Lan, to: &Nearby) -> Result<Worker> {
        ensure!(self.with(|s| s.status.code.is_none()), "Finish the other pairing first");
        let r = pair(lan, to, async |code| {
            let (tx, rx) = oneshot::channel();
            self.with(|s| (s.status.code, s.answer) = (Some(code), Some(tx)));
            timeout(pairing::PATIENCE, rx).await.is_ok_and(|r| r.unwrap_or(false))
        }).await;
        self.with(|s| (s.status.code, s.answer) = (None, None));
        r
    }

    pub fn answer(&self, code: &str, yes: bool) -> Result<()> {
        self.with(|s| {
            ensure!(s.status.code.as_deref() == Some(code), "That pairing request has ended");
            if let Some(a) = s.answer.take() { let _ = a.send(yes); }
            s.status.code = None;
            Ok(())
        })
    }

    fn note(&self, run: u64, text: &str) -> Result<()> {
        self.with(|s| { ensure!(s.run == run && s.status.phase == Phase::Starting, "The pool was stopped"); s.status.note = text.into(); Ok(()) })
    }

    /// Run `model` on this computer's GPU and the worker's. With no model, only check that both answer.
    pub async fn start(&self, server: &Server, downloads: &Downloads, worker: &str, gpu: &str, model: Option<(PathBuf, u64)>, options: &Options) -> Result<()> {
        let w = workers()?.into_iter().find(|w| w.id == worker).context("That computer isn't in the list any more")?;
        let run = self.with(|s| {
            ensure!(!matches!(s.status.phase, Phase::Starting | Phase::Running), "The pool is already running");
            s.run += 1;
            s.tasks = Tasks::default();
            s.status = Status { phase: Phase::Starting, note: "Getting the pool runtime".into(), worker: Some(w.id.clone()), code: s.status.code.take(), ..Default::default() };
            Ok(s.run)
        })?;
        let r = self.begin(run, server, downloads, &w, gpu, model, options).await;
        if let Err(e) = &r {
            self.end(run, Some(format!("{e:#}")));
        }
        r
    }

    fn end(&self, run: u64, why: Option<String>) {
        self.with(|s| if s.run == run {
            s.tasks = Tasks::default();
            s.status.phase = if why.is_some() { Phase::Failed } else { Phase::Stopped };
            (s.status.error, s.status.readings) = (why, None);
            s.status.note.clear();
        });
    }

    #[allow(clippy::too_many_arguments)]
    async fn begin(&self, run: u64, server: &Server, downloads: &Downloads, w: &Worker, gpu: &str, model: Option<(PathBuf, u64)>, options: &Options) -> Result<()> {
        let gear = Gear::pick(gpu)?;
        gear.install(downloads).await?;
        self.note(run, &format!("Connecting to {}", w.name))?;
        let tunnel = Tunnel::open(w).await?;
        self.note(run, "Checking both GPUs")?;
        let rpc = format!("127.0.0.1:{}", tunnel.port);
        let mut list = gear.command("llama-server")?;
        list.args(["--rpc", &rpc, "--list-devices"]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        tie::before(&mut list);
        let out = timeout(Duration::from_secs(45), list.output()).await.with_context(|| format!("{}'s GPU service didn't answer", w.name))??;
        let all = devices(&(String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr)));
        let far = all.iter().find(|d| d.id.starts_with("RPC")).with_context(|| format!("{}'s GPU service didn't answer. Check that sharing is on there.", w.name))?;
        // On a processor there is no device to list; the model's other half stays in memory.
        let near = all.iter().find(|d| d.id == gear.device);
        ensure!(near.is_some() || gear.device == "CPU", "llama.cpp found no GPU on this computer");
        // llama.cpp only knows the tunnel's address for it.
        let far = Device { name: w.gpu.clone(), ..far.clone() };
        let used: Vec<Device> = [Some(&far), near].into_iter().flatten().cloned().collect();
        self.with(|s| if s.run == run { s.status.devices = used.clone() });
        ensure!(far.free_mib > 0, "{}'s GPU reports no free memory. Close what uses it there, then stop and start sharing.", w.name);
        let Some((path, size)) = model else {
            self.end(run, None);
            return Ok(());
        };
        let free: u64 = used.iter().map(|d| d.free_mib).sum();
        if near.is_some() && size > free << 20 {
            bail!("This model is {:.1} GB and the two GPUs have {:.1} GB free. Choose a smaller one.", size as f64 / 1e9, (free << 20) as f64 / 1e9);
        }
        self.note(run, "Loading. The other GPU's part goes over the network, so this can take a while.")?;
        // At this level llama.cpp also says how much of the model each device holds.
        let mut command = gear.command("llama-server")?;
        command.args(["--rpc", &rpc, "--split-mode", "layer", "--n-gpu-layers", "999", "--verbosity", "4", "--device", &used.iter().map(|d| d.id.as_str()).collect::<Vec<_>>().join(",")]);
        server.launch(command, &path, &Options { device: "pool".into(), ..options.clone() }).await?;
        let (me, server, name) = (self.clone(), server.clone(), w.name.clone());
        let ours = server.clone();
        let watch = async move { me.watch(run, tunnel, server, path, name).await };
        if !self.with(|s| { let on = s.run == run && s.status.phase == Phase::Starting; if on { s.tasks.add(watch); } on }) {
            // Stopped while it was starting.
            ours.stop().await;
        }
        Ok(())
    }

    /// Follow the pool until the model stops, or the other computer is gone.
    async fn watch(&self, run: u64, tunnel: Tunnel, server: Server, model: PathBuf, name: String) {
        loop {
            tokio::time::sleep(Duration::from_secs(1)).await;
            if tunnel.ssh.is_closed() {
                let why = format!("The connection to {name} was lost, so the model stopped. Start the pool again when it's back.");
                server.fail(why.clone()).await;
                return self.end(run, Some(why));
            }
            let s = server.status();
            match s.phase {
                Phase::Stopped => return self.end(run, None),
                // The person started another model, or this one without the pool.
                _ if s.path != model || s.device != "pool" => return self.end(run, None),
                Phase::Failed => return self.end(run, Some(s.error.unwrap_or_default())),
                phase => {
                    let (readings, log) = (tunnel.readings().await.ok(), server.log(0).1);
                    self.with(|s| if s.run == run {
                        s.status.phase = phase;
                        s.status.readings = readings;
                        s.status.buffers = buffers(&log);
                        if phase == Phase::Running { s.status.note.clear(); }
                    });
                }
            }
        }
    }

    pub async fn stop(&self, server: &Server) {
        let (run, on) = self.with(|s| (s.run, matches!(s.status.phase, Phase::Starting | Phase::Running)));
        if on {
            if server.status().device == "pool" { server.stop().await; }
            self.end(run, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_llama_cpp_reports() {
        let d = devices("Available devices:\n  CUDA0: NVIDIA GeForce RTX 5090 (32606 MiB, 30871 MiB free)\n  RPC0: 127.0.0.1:50052 (16304 MiB, 0 MiB free)\nerror: x (y)\n");
        assert_eq!(d.iter().map(|d| (d.id.as_str(), d.free_mib)).collect::<Vec<_>>(), [("CUDA0", 30871), ("RPC0", 0)]);
        assert_eq!(d[0].name, "NVIDIA GeForce RTX 5090");
        let b = buffers(&["load_tensors:   CPU_Mapped model buffer size =    10.50 MiB".into(), "load_tensors: RPC0[127.0.0.1:5] model buffer size =  99.25 MiB".into(), "x".into()]);
        assert_eq!((b["CPU_Mapped"], b["RPC0"]), (10.5, 99.25));
    }
}
