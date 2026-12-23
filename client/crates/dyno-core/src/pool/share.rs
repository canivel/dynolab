//! Sharing this computer's GPU: llama.cpp's RPC server, and the SSH door that only paired computers can open.
use super::gear::Gear;
use super::network::Lan;
use super::pairing::{Host, PATIENCE};
use super::{PAIR_PORT, REVISION, RPC_PORT, SERVICE, SSH_PORT, TELEMETRY_PORT, Tasks, ed25519, hex, label, load, new_key, random, read_key, save_key, store, this_computer};
use crate::hub::Downloads;
use crate::llama::Phase;
use crate::machine::Gpu;
use crate::process::{Log, busy, read_lines, tie};
use crate::transcript;
use anyhow::{Context, Result, bail, ensure};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use russh::keys::PublicKey;
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Session, VerifiedPublicKey};
use russh::{Channel, MethodKind, MethodSet};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::net::{IpAddr, Ipv4Addr};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, watch};
use tokio::task::AbortHandle;

const WINDOW: Duration = Duration::from_secs(300);
/// Connections at once, counting those that haven't shown a key yet.
const CONNECTIONS: usize = 16;

/// A computer that may use this GPU.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Paired { pub id: String, pub name: String, pub key: String, pub address: Ipv4Addr, pub when: String }

const PAIRED: &str = "paired.json";

pub fn paired() -> Result<Vec<Paired>> {
    load(PAIRED)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Status { pub phase: Phase, pub note: String, pub error: Option<String>, pub network: Option<Lan>, pub gpu: String, pub paired: Vec<Paired>, pub connected: Vec<String>, pub pairing: Option<Window>, pub notice: Option<String> }

/// An open pairing window. `code` is there while a computer waits for this one's answer.
#[derive(Debug, Clone, Default, Serialize)]
pub struct Window { pub seconds_left: u64, pub code: Option<String>, pub name: Option<String> }

struct Open { until: Instant, ask: Option<(String, String)>, answer: Option<oneshot::Sender<bool>>, _tasks: Tasks }

struct Connection { number: u64, who: Who, abort: AbortHandle }
/// The paired computer on a connection, once it has shown its key.
type Who = Arc<Mutex<Option<String>>>;

#[derive(Default)]
struct State {
    phase: Phase, note: String, error: Option<String>, notice: Option<String>, network: Option<Lan>, gpu: String, uuid: Option<String>, pid: Option<u32>,
    log: Log, run: u64, tasks: Tasks, connections: Vec<Connection>, count: u64, window: Option<Open>,
}

struct Reading { sequence: u64, at: Instant, gpus: Vec<Gpu> }

struct Inner { state: Mutex<State>, reading: Mutex<Reading>, instance: String }

#[derive(Clone)]
pub struct Share(Arc<Inner>);

impl Default for Share {
    fn default() -> Self {
        let mut b: [u8; 16] = random().unwrap_or_default();
        (b[6], b[8]) = (b[6] & 0x0f | 0x40, b[8] & 0x3f | 0x80);
        let h = hex(&b);
        Share(Arc::new(Inner { state: Mutex::default(), reading: Mutex::new(Reading { sequence: 0, at: Instant::now(), gpus: vec![] }), instance: [&h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]].join("-") }))
    }
}

impl Share {
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        f(&mut self.0.state.lock().unwrap_or_else(|e| e.into_inner()))
    }

    pub fn status(&self) -> Status {
        let paired = paired();
        self.with(|s| Status {
            phase: s.phase, note: s.note.clone(), error: s.error.clone().or(paired.as_ref().err().map(|e| format!("{e:#}"))), network: s.network.clone(), gpu: s.gpu.clone(), notice: s.notice.clone(),
            connected: s.connections.iter().filter_map(|c| c.who.lock().ok()?.clone()).collect(), paired: paired.unwrap_or_default(),
            pairing: s.window.as_ref().map(|w| Window { seconds_left: w.until.saturating_duration_since(Instant::now()).as_secs(), code: w.ask.as_ref().map(|a| a.0.clone()), name: w.ask.as_ref().map(|a| a.1.clone()) }),
        })
    }

    pub fn log(&self, from: u64) -> (u64, Vec<String>) {
        self.with(|s| s.log.since(from))
    }

    /// The latest GPU sample, once a second, for paired computers to read.
    pub fn observe(&self, gpus: &[Gpu]) {
        let mut r = self.0.reading.lock().unwrap_or_else(|e| e.into_inner());
        *r = Reading { sequence: r.sequence + 1, at: Instant::now(), gpus: gpus.to_vec() };
    }

    /// Share `gpu` with paired computers on `lan`. See [`Gear::pick`] for what `gpu` can be.
    pub async fn start(&self, lan: Lan, gpu: &str, downloads: &Downloads) -> Result<()> {
        let run = self.with(|s| {
            ensure!(!matches!(s.phase, Phase::Starting | Phase::Running), "This GPU is already shared");
            s.log.clear();
            *s = State { phase: Phase::Starting, note: "Getting the pool runtime".into(), network: Some(lan.clone()), run: s.run + 1, log: std::mem::take(&mut s.log), count: s.count, ..Default::default() };
            Ok(s.run)
        })?;
        let result = self.begin(run, lan, gpu, downloads).await;
        if let Err(e) = &result {
            self.end(run, Some(format!("{e:#}")));
        }
        result
    }

    /// Everything `run` started ends. With `why`, it failed.
    fn end(&self, run: u64, why: Option<String>) {
        self.with(|s| if s.run == run {
            for c in s.connections.drain(..) { c.abort.abort(); }
            (s.tasks, s.window, s.pid, s.uuid) = (Tasks::default(), None, None, None);
            s.note.clear();
            s.phase = if why.is_some() { Phase::Failed } else { Phase::Stopped };
            s.error = why;
        });
    }

    async fn begin(&self, run: u64, lan: Lan, gpu: &str, downloads: &Downloads) -> Result<()> {
        let gear = Gear::pick(gpu)?;
        gear.install(downloads).await?;
        for (port, what) in [(RPC_PORT, "GPU service"), (TELEMETRY_PORT, "GPU readings")] {
            ensure!(!busy(port), "Port {port}, for the {what}, is in use. If the earlier Dyno Worker app is open, close it first.");
        }
        let door = TcpListener::bind((lan.address, SSH_PORT)).await.with_context(|| format!("Port {SSH_PORT} on {} is in use", lan.address))?;
        let readings = TcpListener::bind(("127.0.0.1", TELEMETRY_PORT)).await?;
        let config = Arc::new(ssh_config()?);
        // Stopped while downloading?
        self.with(|s| { ensure!(s.run == run && s.phase == Phase::Starting, "Sharing was stopped"); s.note = "Starting the GPU service".into(); Ok(()) })?;

        let mut command = gear.command("ggml-rpc-server")?;
        command.args(["--host", "127.0.0.1", "--port", &RPC_PORT.to_string(), "--device", gear.device]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
        tie::before(&mut command);
        let mut child = command.spawn().context("The GPU service didn't start")?;
        let tied = tie::after(&child).context("The GPU service couldn't be tied to this app")?;
        let me = self.clone();
        read_lines(&mut child, move |l| me.with(|s| if s.run == run { s.log.push(l) }));
        let pid = child.id();
        let (ready, mut wait) = watch::channel(false);
        let me = self.clone();
        let process = async move {
            let _tied = tied;
            let e = child.wait().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let last = me.with(|s| s.log.lines().iter().rev().find(|l| { let l = l.to_lowercase(); l.contains("error") || l.contains("fail") || l.contains("invalid") || l.contains("unknown") }).cloned());
            drop(ready);
            me.end(run, Some(format!("The GPU service stopped: {}", last.unwrap_or_else(|| e.map_or_else(|e| e.to_string(), |s| s.to_string())))));
        };
        // From here, ending the run stops the process.
        self.with(|s| { ensure!(s.run == run && s.phase == Phase::Starting, "Sharing was stopped"); s.tasks.add(process); s.pid = pid; Ok(()) })?;
        let t0 = Instant::now();
        while TcpStream::connect(("127.0.0.1", RPC_PORT)).await.is_err() {
            if wait.has_changed().is_err() || self.with(|s| s.run != run || s.phase != Phase::Starting) {
                bail!(self.with(|s| s.error.clone()).unwrap_or_else(|| "Sharing was stopped".into()));
            }
            ensure!(t0.elapsed() < Duration::from_secs(60), "The GPU service didn't answer within a minute");
            let _ = tokio::time::timeout(Duration::from_millis(100), wait.changed()).await;
        }
        let me = self.clone();
        let app = axum::Router::new().route("/v1/telemetry", axum::routing::get(move || { let me = me.clone(); async move { ([("cache-control", "no-store")], axum::Json(me.telemetry())) } }));
        let me = self.clone();
        self.with(|s| {
            ensure!(s.run == run && s.phase == Phase::Starting, "Sharing was stopped");
            s.tasks.add(async move { let _ = axum::serve(readings, app).await; });
            s.tasks.add(async move { me.serve(run, door, lan, config).await });
            s.uuid = gear.card.as_ref().map(|c| c.id.clone());
            // Without an NVIDIA driver, the service itself knows the GPU's name.
            s.gpu = gear.card.as_ref().map(|c| c.name.clone()).or_else(|| s.log.lines().iter().find_map(|l| device_name(l, gear.device))).unwrap_or_else(|| gear.device.into());
            s.phase = Phase::Running;
            s.note.clear();
            Ok(())
        })
    }

    pub fn stop(&self) {
        let run = self.with(|s| s.run);
        self.end(run, None);
    }

    /// The Mac's telemetry format, version 1.
    fn telemetry(&self) -> Value {
        let (pid, uuid) = self.with(|s| (s.pid, s.uuid.clone()));
        let r = self.0.reading.lock().unwrap_or_else(|e| e.into_inner());
        let age = r.at.elapsed().as_millis() as u64;
        let fresh = age <= 5000;
        let gpus: Vec<Value> = r.gpus.iter().take(16).filter_map(|g| Some(json!({
            "id": g.id.as_ref()?, "name": label(&g.name), "selected": uuid.as_ref().map(|u| Some(u) == g.id.as_ref()),
            "utilization_percent": fresh.then_some(g.use_percent.min(100)), "memory_used_bytes": fresh.then_some(g.memory_used), "memory_total_bytes": fresh.then_some(g.memory_total),
            "temperature_c": g.celsius.filter(|_| fresh), "power_watts": g.watts.filter(|_| fresh)}))).collect();
        json!({"schema_version": 1, "instance_id": self.0.instance, "sequence": r.sequence, "sample_age_ms": age, "collector_status": if gpus.is_empty() { "unavailable" } else { "ok" },
            "rpc": {"running": pid.is_some(), "pid": pid, "device_id": uuid, "revision": REVISION, "transport": "tcp", "port": RPC_PORT}, "gpus": gpus})
    }

    // The door

    async fn serve(&self, run: u64, door: TcpListener, lan: Lan, config: Arc<server::Config>) {
        loop {
            let Ok((stream, from)) = door.accept().await else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
            let IpAddr::V4(peer) = from.ip() else { continue };
            if !lan.reaches(peer) { continue; }
            let _ = stream.set_nodelay(true);
            let (who, me, config) = (Who::default(), self.clone(), config.clone());
            self.with(|s| {
                if s.run != run || s.connections.len() >= CONNECTIONS { return; }
                s.count += 1;
                let (number, seen) = (s.count, who.clone());
                let task = tokio::spawn(async move {
                    let session = async {
                        if let Ok((_, session)) = server::start_stream(config, stream, Door { who: seen.clone() }).await { let _ = session.await; }
                    };
                    // A connection that shows no key is closed.
                    let idle = async {
                        tokio::time::sleep(Duration::from_secs(15)).await;
                        if seen.lock().is_ok_and(|w| w.is_some()) { std::future::pending::<()>().await }
                    };
                    tokio::select! { _ = session => {} _ = idle => {} }
                    me.with(|s| s.connections.retain(|c| c.number != number));
                });
                s.connections.push(Connection { number, who, abort: task.abort_handle() });
            });
        }
    }

    /// Stop sharing with one computer, now and later.
    pub fn forget(&self, id: &str) -> Result<()> {
        let mut list = paired()?;
        list.retain(|p| p.id != id);
        store(PAIRED, &list)?;
        self.with(|s| s.connections.retain(|c| {
            let same = c.who.lock().is_ok_and(|w| w.as_deref() == Some(id));
            if same { c.abort.abort(); }
            !same
        }));
        Ok(())
    }

    // Pairing

    /// For five minutes, other computers on the network can find this one and ask to pair.
    pub async fn open_window(&self) -> Result<()> {
        let (run, lan, gpu) = self.with(|s| { ensure!(s.phase == Phase::Running, "Share this GPU first"); Ok((s.run, s.network.clone().context("no network")?, s.gpu.clone())) })?;
        self.close_window();
        let (host, listener) = (Host::new()?, TcpListener::bind((lan.address, PAIR_PORT)).await.with_context(|| format!("Port {PAIR_PORT} is in use. If the earlier Dyno Worker app is open, close it first."))?);
        let shown = if lan.address.is_loopback() { None } else { Some(Advertisement::new(&lan, &gpu)?) };
        let me = self.clone();
        let mut tasks = Tasks::default();
        tasks.add(async move {
            let _shown = shown;
            let notice = match tokio::time::timeout(WINDOW, me.wait(run, &host, &listener, &lan)).await { Ok(name) => format!("Paired with {name}. It can use this GPU while sharing is on."), Err(_) => "The pairing window closed.".into() };
            me.with(|s| if s.run == run { s.notice = Some(notice); s.window = None; });
        });
        self.with(|s| if s.run == run { s.notice = None; s.window = Some(Open { until: Instant::now() + WINDOW, ask: None, answer: None, _tasks: tasks }); });
        Ok(())
    }

    /// Take one computer at a time until one is paired.
    async fn wait(&self, run: u64, host: &Host, listener: &TcpListener, lan: &Lan) -> String {
        loop {
            let Ok((stream, from)) = listener.accept().await else { tokio::time::sleep(Duration::from_millis(100)).await; continue };
            let IpAddr::V4(peer) = from.ip() else { continue };
            if !lan.reaches(peer) { continue; }
            let result = host.pair(stream, async |code, name| {
                let (tx, rx) = oneshot::channel();
                self.with(|s| if s.run == run && let Some(w) = &mut s.window { (w.ask, w.answer) = (Some((code, name)), Some(tx)); s.notice = None; });
                let yes = tokio::time::timeout(PATIENCE, rx).await.is_ok_and(|r| r.unwrap_or(false));
                self.with(|s| if s.run == run && let Some(w) = &mut s.window { (w.ask, w.answer) = (None, None); });
                yes
            }, |key, name| accept(key, name, peer)).await;
            match result {
                Ok(name) => return name,
                Err(e) => self.with(|s| if s.run == run { s.notice = Some(format!("{e:#}")) }),
            }
        }
    }

    pub fn close_window(&self) {
        self.with(|s| s.window = None);
    }

    /// Whether the code on this screen is the one on the other. `code` is the one the person saw.
    pub fn answer(&self, code: &str, yes: bool) -> Result<()> {
        self.with(|s| {
            let w = s.window.as_mut().filter(|w| w.ask.as_ref().is_some_and(|a| a.0 == code)).context("That pairing request has ended")?;
            if let Some(a) = w.answer.take() { let _ = a.send(yes); }
            Ok(())
        })
    }
}

/// Save a computer's key, and say how it can connect. Pairing the same computer again replaces its entry.
fn accept(key: &str, name: &str, address: Ipv4Addr) -> Result<Value> {
    let mut list = paired()?;
    list.retain(|p| p.key != key && !(p.address == address && p.name == name));
    list.push(Paired { id: hex(&random::<8>()?), name: name.into(), key: key.into(), address, when: transcript::now() });
    store(PAIRED, &list)?;
    Ok(json!({"user": "dyno", "host_key": host_key()?.public_key().to_openssh()?, "ssh_port": SSH_PORT, "revision": REVISION}))
}

const HOST_KEY: &str = "host_key";

/// This computer's identity. Losing it means pairing again, so it's made once.
fn host_key() -> Result<russh::keys::PrivateKey> {
    if !super::file(HOST_KEY)?.exists() {
        save_key(HOST_KEY, &new_key()?)?;
    }
    read_key(HOST_KEY)
}

fn ssh_config() -> Result<server::Config> {
    let mut preferred = russh::Preferred::DEFAULT;
    // The fastest one here, and every OpenSSH since 2013 has it.
    preferred.cipher = vec![russh::cipher::AES_256_GCM].into();
    let mut c = server::Config::default();
    c.methods = MethodSet::from(&[MethodKind::PublicKey][..]);
    c.auth_rejection_time = Duration::from_secs(1);
    c.auth_rejection_time_initial = Some(Duration::ZERO);
    c.keys = vec![host_key()?];
    c.preferred = preferred;
    c.max_auth_attempts = 3;
    c.max_channels = 16;
    c.window_size = 8 << 20;
    c.maximum_packet_size = 65_535;
    c.inactivity_timeout = None;
    c.keepalive_interval = Some(Duration::from_secs(10));
    c.keepalive_max = 3;
    c.nodelay = true;
    Ok(c)
}

/// `  Vulkan0: AMD Radeon RX 9070 (16304 MiB, 15210 MiB free)`
fn device_name(line: &str, device: &str) -> Option<String> {
    let rest = line.trim().strip_prefix(device)?.strip_prefix(':')?;
    let (name, _) = rest.rsplit_once(" (")?;
    Some(label(name))
}

/// One SSH connection. It can reach the GPU service and its readings, and nothing else: no shell, files or other ports.
struct Door { who: Who }

impl server::Handler for Door {
    type Error = russh::Error;

    async fn auth_publickey(&mut self, _: &str, key: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        // Read each time, so a forgotten computer is refused at once.
        let same = |p: &Paired| ed25519(&p.key).is_ok_and(|k: PublicKey| k.key_data() == key.public_key.key_data());
        let Some(p) = paired().unwrap_or_default().into_iter().find(same) else { return Ok(Auth::reject()) };
        *self.who.lock().unwrap_or_else(|e| e.into_inner()) = Some(p.id);
        Ok(Auth::Accept)
    }

    async fn channel_open_direct_tcpip(&mut self, channel: Channel<Msg>, host: &str, port: u32, _: &str, _: u32, reply: ChannelOpenHandle, _: &mut Session) -> Result<(), Self::Error> {
        let port = match u16::try_from(port) { Ok(p @ (RPC_PORT | TELEMETRY_PORT)) if host == "127.0.0.1" => p, _ => return Ok(()) };
        // In its own task, so a slow start doesn't hold up the connection. Dropping `reply` refuses.
        tokio::spawn(async move {
            let Ok(mut to) = TcpStream::connect(("127.0.0.1", port)).await else { return };
            let _ = to.set_nodelay(true);
            reply.accept().await;
            let _ = tokio::io::copy_bidirectional_with_sizes(&mut channel.into_stream(), &mut to, 256 << 10, 256 << 10).await;
        });
        Ok(())
    }
}

/// Lets the Mac's "Find workers" see this computer. It's a hint, never proof of who this is.
struct Advertisement { daemon: ServiceDaemon, name: String }

impl Advertisement {
    fn new(lan: &Lan, gpu: &str) -> Result<Self> {
        let daemon = super::lead::discovery(lan)?;
        let id = hex(&random::<16>()?);
        let info = ServiceInfo::new(SERVICE, &id, &format!("dyno-{id}.local."), IpAddr::V4(lan.address), PAIR_PORT,
            &[("v", "1"), ("name", &this_computer()), ("gpu", &label(gpu)), ("revision", REVISION)][..])?;
        let name = info.get_fullname().to_string();
        daemon.register(info)?;
        Ok(Advertisement { daemon, name })
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        let _ = self.daemon.unregister(&self.name);
        let _ = self.daemon.shutdown();
    }
}

pub(super) fn only(lan: &Lan, daemon: &ServiceDaemon) -> Result<()> {
    daemon.disable_interface(IfKind::All)?;
    Ok(daemon.enable_interface(IpAddr::V4(lan.address))?)
}
