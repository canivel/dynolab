//! Which llama.cpp build and which GPU a pool uses on this computer.
use crate::hub::Downloads;
use crate::llama::Package;
use anyhow::{Context, Result, ensure};
use nvml_wrapper::Nvml;
use serde::Serialize;
use std::path::PathBuf;
use tokio::process::Command;

pub const RUNTIME_ID: &str = "pool-runtime";

// b10917 is the first release after the Mac's pinned revision. Between the two, llama.cpp changed no RPC code and no
// header, only one check in how a leading computer schedules work. Newer builds speak another protocol version.
static CUDA: Package = Package { build: "b10917", folder: "llama-b10917-cuda", files: &[
    ("llama-b10917-bin-win-cuda-13.3-x64.zip", 149_700_694, "cc22cc55e00c01294f611730682e76afe8b515a8da7da56ef6673340d870e51e"),
    ("cudart-llama-bin-win-cuda-13.3-x64.zip", 390_970_417, "1462a050eb4c684921ba51dcc4cc488a036674c3e73e9945ee705b854808d03e")] };
static VULKAN: Package = if cfg!(windows) {
    Package { build: "b10917", folder: "llama-b10917-vulkan", files: &[("llama-b10917-bin-win-vulkan-x64.zip", 31_669_204, "0c85f0e6bba7368250a5e4bb3936f3933d2e42ef66b632b96185a3a006c34683")] }
} else {
    Package { build: "b10917", folder: "llama-b10917-vulkan", files: &[("llama-b10917-bin-ubuntu-vulkan-x64.tar.gz", 30_128_720, "a83b786c92c90ba57c94933fea96b18cc5aa45955d5df31eb3a41b75274cbdc8")] }
};

#[derive(Debug, Clone, Serialize)]
pub struct Card { pub id: String, pub name: String, pub memory: u64, pub(crate) cuda: bool }

/// This computer's NVIDIA GPUs, the largest first.
pub fn cards() -> Vec<Card> {
    let Ok(n) = Nvml::init() else { return vec![] };
    // The CUDA 13 build needs a driver from its generation and a GPU from 2018 or later.
    let driver = n.sys_cuda_driver_version().is_ok_and(|v| v >= 13_000);
    let mut v: Vec<Card> = (0..n.device_count().unwrap_or(0)).filter_map(|i| {
        let d = n.device_by_index(i).ok()?;
        let new = d.cuda_compute_capability().is_ok_and(|c| (c.major, c.minor) >= (7, 5));
        Some(Card { id: d.uuid().ok()?, name: d.name().ok()?, memory: d.memory_info().ok()?.total, cuda: cfg!(windows) && driver && new })
    }).collect();
    v.sort_by_key(|c| std::cmp::Reverse(c.memory));
    v
}

/// A build and the one device it will use.
#[derive(Debug, Clone)]
pub struct Gear { package: &'static Package, pub device: &'static str, pub card: Option<Card> }

impl Gear {
    /// `gpu` is an NVIDIA GPU's id, "cpu", or empty to choose.
    pub fn pick(gpu: &str) -> Result<Gear> {
        ensure!(cfg!(target_arch = "x86_64"), "Pools need a 64-bit Intel or AMD processor for now");
        if gpu == "cpu" {
            return Ok(Gear { package: &VULKAN, device: "CPU", card: None });
        }
        let cards = cards();
        let one = cards.len() == 1;
        let card = if gpu.is_empty() { cards.into_iter().next() } else { Some(cards.into_iter().find(|c| c.id == gpu).context("That GPU isn't here any more")?) };
        Ok(match card {
            Some(c) if c.cuda => Gear { package: &CUDA, device: "CUDA0", card: Some(c) },
            // Vulkan numbers GPUs its own way, so with several we can't say which NVIDIA one it uses.
            c => Gear { package: &VULKAN, device: "Vulkan0", card: c.filter(|_| one) },
        })
    }

    pub async fn install(&self, downloads: &Downloads) -> Result<()> {
        // Sharing and leading may ask at the same moment.
        static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let _one = ONE.lock().await;
        if self.program("llama-server").is_none() {
            self.package.install(downloads, RUNTIME_ID, "Pool runtime", "llama.cpp for shared GPUs").await?;
        }
        Ok(())
    }

    fn program(&self, name: &str) -> Option<PathBuf> {
        self.package.program(name)
    }

    /// One of the build's programs, limited to the chosen GPU and without settings from the environment.
    pub fn command(&self, name: &str) -> Result<Command> {
        let mut c = Command::new(self.program(name).with_context(|| format!("The pool runtime has no {name}"))?);
        for (k, _) in std::env::vars_os() {
            let name = k.to_string_lossy();
            if name.starts_with("LLAMA_ARG_") || name.starts_with("GGML_") || name == "CUDA_VISIBLE_DEVICES" { c.env_remove(&k); }
        }
        c.env("GGML_RPC_NO_RDMA", "1").env("CUDA_DEVICE_ORDER", "PCI_BUS_ID");
        if let (Some(card), "CUDA0") = (&self.card, self.device) { c.env("CUDA_VISIBLE_DEVICES", &card.id); }
        Ok(c)
    }
}
