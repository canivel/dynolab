//! The container engine: connection, images, networks and what isolation it offers.
use crate::content;
use anyhow::{Context, Result, bail};
use bollard::Docker;
use bollard::models::NetworkCreateRequest;
use bollard::query_parameters::{BuildImageOptionsBuilder, ListContainersOptionsBuilder, ListNetworksOptionsBuilder, RemoveContainerOptionsBuilder};
use futures_util::StreamExt;
use std::collections::HashMap;

/// Every container and network this client creates carries this label.
pub const LABEL: &str = "dev.dynolab.audit";
/// The only network with a way out. Only relays join it, never an agent.
pub const RELAY_NET: &str = "dynolab-relay";

#[derive(Clone)]
pub struct Engine {
    pub docker: Docker,
    /// `runsc` (gVisor) when the engine has it, otherwise the engine's default, `runc`.
    pub runtime: String,
    pub server: String,
    /// Marks what this process created, so an interrupted run removes its own things and nothing else.
    pub session: String,
}

impl Engine {
    pub async fn connect(runtime: Option<&str>) -> Result<Engine> {
        let docker = Docker::connect_with_defaults().context("Docker isn't reachable. Start Docker Desktop, then try again.")?;
        let info = docker.info().await.context("Docker isn't answering. Start Docker Desktop, then try again.")?;
        let names: Vec<String> = info.runtimes.unwrap_or_default().into_keys().collect();
        let has_gvisor = names.iter().any(|n| n == "runsc");
        let runtime = match runtime {
            Some(r) if !names.iter().any(|n| n == r) => bail!("Docker has no runtime named {r} (it has {})", names.join(", ")),
            Some(r) => r.to_string(),
            None if has_gvisor => "runsc".into(),
            None => info.default_runtime.unwrap_or_else(|| "runc".into()),
        };
        let mut id = [0u8; 6];
        getrandom::fill(&mut id).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
        Ok(Engine { docker, runtime, server: info.server_version.unwrap_or_default(), session: content::hex(&id) })
    }

    pub async fn image_id(&self, tag: &str) -> Option<String> {
        self.docker.inspect_image(tag, None::<bollard::query_parameters::InspectImageOptions>).await.ok().and_then(|i| i.id)
    }

    /// Build `tag` from a Dockerfile unless it exists. Tags are content hashes, so they never go stale.
    pub async fn ensure_image(&self, tag: &str, dockerfile: &str, log: &(dyn Fn(&str) + Sync)) -> Result<()> {
        if self.image_id(tag).await.is_some() {
            return Ok(());
        }
        log(&format!("building {tag} (first time only)"));
        let mut tar = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(dockerfile.len() as u64);
        h.set_mode(0o644);
        h.set_cksum();
        tar.append_data(&mut h, "Dockerfile", dockerfile.as_bytes())?;
        let options = BuildImageOptionsBuilder::default().dockerfile("Dockerfile").t(tag).rm(true).build();
        let mut out = self.docker.build_image(options, None, Some(bollard::body_full(tar.into_inner()?.into())));
        let mut tail = String::new();
        while let Some(step) = out.next().await {
            let step = step.with_context(|| format!("building {tag}: {}", last(&tail)))?;
            if let Some(s) = step.stream {
                tail.push_str(&s);
            }
            if let Some(e) = step.error_detail {
                bail!("building {tag}: {} {}", e.message.unwrap_or_default(), last(&tail));
            }
        }
        self.image_id(tag).await.map(|_| ()).with_context(|| format!("{tag} was not built: {}", last(&tail)))
    }

    pub async fn ensure_sandbox_image(&self, log: &(dyn Fn(&str) + Sync)) -> Result<String> {
        let tag = content::sandbox_image();
        self.ensure_image(&tag, content::sandbox_dockerfile(), log).await?;
        Ok(tag)
    }

    pub async fn create_network(&self, name: &str, internal: bool) -> Result<()> {
        self.docker.create_network(NetworkCreateRequest { name: name.into(), internal: Some(internal), driver: Some("bridge".into()),
            labels: Some(self.labels()), ..Default::default() }).await
            .with_context(|| format!("creating network {name}"))?;
        Ok(())
    }

    pub async fn ensure_relay_network(&self) -> Result<()> {
        if self.docker.inspect_network(RELAY_NET, None).await.is_err() {
            // Another run may create it at the same moment; only a missing network afterwards is an error.
            let made = self.create_network(RELAY_NET, false).await;
            if self.docker.inspect_network(RELAY_NET, None).await.is_err() {
                made?;
            }
        }
        Ok(())
    }

    /// Where the recorder listens so containers can reach it and nothing else can. Docker Desktop
    /// forwards to loopback; on Linux, containers reach this machine at the default bridge's address.
    pub async fn host_address(&self) -> Result<String> {
        if !cfg!(target_os = "linux") {
            return Ok("127.0.0.1".into());
        }
        let bridge = self.docker.inspect_network("bridge", None).await.context("reading Docker's default network")?;
        bridge.ipam.and_then(|i| i.config).into_iter().flatten().find_map(|c| c.gateway).context("Docker's default network has no address")
    }

    pub fn labels(&self) -> HashMap<String, String> {
        HashMap::from([(LABEL.to_string(), self.session.clone())])
    }

    /// Remove every container and network this process created.
    pub async fn sweep(&self) {
        let filters = HashMap::from([("label".to_string(), vec![format!("{LABEL}={}", self.session)])]);
        let list = ListContainersOptionsBuilder::default().all(true).filters(&filters).build();
        for c in self.docker.list_containers(Some(list)).await.unwrap_or_default() {
            let force = RemoveContainerOptionsBuilder::default().force(true).v(true).build();
            let _ = self.docker.remove_container(&c.id.unwrap_or_default(), Some(force)).await;
        }
        let nets = ListNetworksOptionsBuilder::default().filters(&filters).build();
        for n in self.docker.list_networks(Some(nets)).await.unwrap_or_default() {
            if let Some(name) = n.name.filter(|n| n != RELAY_NET) {
                self.remove_network(&name).await;
            }
        }
    }

    pub async fn remove_network(&self, name: &str) {
        let _ = self.docker.remove_network(name).await;
    }
}

fn last(s: &str) -> String {
    let lines: Vec<&str> = s.lines().filter(|l| !l.trim().is_empty()).collect();
    lines[lines.len().saturating_sub(6)..].join(" | ")
}
