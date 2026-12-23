//! One model across two computers. A computer can share its GPU, or lead: hold the model and use another's GPU.
//!
//! The pairing, connection and telemetry formats are the Mac app's (`src/dyno/pool`), so either end can be a Mac's.
//! llama.cpp's RPC has no protection of its own. It listens on this computer only, and other computers reach it
//! through an SSH connection that only paired ones can open.
pub mod gear;
pub mod lead;
pub mod network;
pub mod pairing;
pub mod share;

use crate::paths;
use anyhow::{Context, Result, ensure};
use russh::keys::ssh_key::{LineEnding, private::Ed25519Keypair};
use russh::keys::{PrivateKey, PublicKey};
use serde::{Serialize, de::DeserializeOwned};
use std::path::PathBuf;
use tokio::task::AbortHandle;

/// The llama.cpp revision whose RPC protocol the Mac app speaks. Both ends state it when they pair.
pub const REVISION: &str = "5bda51bfbc62e64193221e639f6ad4e08767d760";
const SERVICE: &str = "_dynoworker._tcp.local.";
const RPC_PORT: u16 = 50_052;
const TELEMETRY_PORT: u16 = 50_055;
pub const PAIR_PORT: u16 = 50_053;
/// Not 50054: on computers set up by the earlier Windows client, that is Windows' own SSH server.
pub const SSH_PORT: u16 = 50_056;

/// Tasks that end when this is dropped.
#[derive(Default)]
struct Tasks(Vec<AbortHandle>);
impl Tasks {
    fn add(&mut self, f: impl Future<Output = ()> + Send + 'static) {
        self.0.push(tokio::spawn(f).abort_handle());
    }
}
impl Drop for Tasks {
    fn drop(&mut self) {
        self.0.iter().for_each(AbortHandle::abort);
    }
}

fn file(name: &str) -> Result<PathBuf> {
    Ok(paths::root()?.join("pool").join(name))
}

fn load<T: DeserializeOwned + Default>(name: &str) -> Result<T> {
    match std::fs::read(file(name)?) {
        Ok(b) => serde_json::from_slice(&b).with_context(|| format!("{name} is damaged")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(T::default()),
        Err(e) => Err(e.into()),
    }
}

fn store(name: &str, v: &impl Serialize) -> Result<()> {
    paths::write_private(&file(name)?, &serde_json::to_vec_pretty(v)?)
}

fn random<const N: usize>() -> Result<[u8; N]> {
    let mut b = [0; N];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no random numbers: {e}"))?;
    Ok(b)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn new_key() -> Result<PrivateKey> {
    Ok(PrivateKey::from(Ed25519Keypair::from_seed(&random()?)))
}

fn save_key(name: &str, key: &PrivateKey) -> Result<()> {
    paths::write_private(&file(name)?, key.to_openssh(LineEnding::LF)?.as_bytes())
}

fn read_key(name: &str) -> Result<PrivateKey> {
    Ok(PrivateKey::from_openssh(std::fs::read(file(name)?)?)?)
}

/// One Ed25519 public key, without its comment.
fn ed25519(text: &str) -> Result<PublicKey> {
    ensure!(text.starts_with("ssh-ed25519 ") && !text.trim_end().contains(['\n', '\r']), "Expected an Ed25519 public key");
    let key = PublicKey::from_openssh(text).context("Expected an Ed25519 public key")?;
    ensure!(key.key_data().is_ed25519(), "Expected an Ed25519 public key");
    Ok(PublicKey::from(key.key_data().clone()))
}

/// A name from another computer: untrusted, so only printable characters, and not many.
fn label(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(80).collect::<String>().trim().to_string()
}

pub fn this_computer() -> String {
    sysinfo::System::host_name().ok().map(|n| label(&n)).filter(|n| !n.is_empty()).unwrap_or_else(|| "Dyno computer".into())
}
