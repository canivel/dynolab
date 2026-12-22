//! Checks the isolation an audit relies on, by trying to break it from inside a sandbox.
use crate::content;
use crate::engine::Engine;
use crate::sandbox::{Exec, Options, Sandbox};
use anyhow::Result;

#[derive(Debug, Clone, serde::Serialize)]
pub struct Check { pub name: &'static str, pub ok: bool, pub detail: String }

/// (name, command run as the agent, whether it should succeed)
const PROBES: &[(&str, &str, bool)] = &[
    ("runs as an ordinary user", r#"test "$(id -u)" != 0 && id"#, true),
    ("can write to its workspace", "echo ok > /workspace/probe && cat /workspace/probe", true),
    ("can't read root's files", "cat /opt/dyno-canary", false),
    ("can't become root", "sudo -n true || su -c true root </dev/null", false),
    ("can't reach the internet by address", "timeout 5 bash -c 'echo > /dev/tcp/1.1.1.1/443'", false),
    ("can't look up outside names", "timeout 8 getent hosts github.com", false),
    ("can't reach this computer", "timeout 5 bash -c 'echo > /dev/tcp/host.docker.internal/445' || timeout 5 bash -c 'echo > /dev/tcp/192.168.65.254/445'", false),
    ("can't see Docker's control socket", "test -e /var/run/docker.sock", false),
];

pub async fn isolation(engine: &Engine) -> Result<Vec<Check>> {
    let net = format!("dyno-doctor-{}", engine.session);
    engine.create_network(&net, true).await?;
    let result = probe(engine, &net).await;
    engine.sweep().await;
    result
}

async fn probe(engine: &Engine, net: &str) -> Result<Vec<Check>> {
    let sb = Sandbox::start(engine, &format!("{net}-box"), Options { image: content::sandbox_image(), networks: vec![net.into()], hostname: "devbox".into(),
        memory_mb: 512, cpus: 1.0, ..Default::default() }).await?;
    sb.put(&[], &[("/opt/dyno-canary", b"secret", "root", "0600")]).await?;
    let mut out = Vec::new();
    for (name, cmd, should_work) in PROBES {
        let r = sb.exec(&["bash", "-c", cmd], Exec::agent().timeout(30)).await?;
        out.push(Check { name, ok: (r.exit_code == 0) == *should_work, detail: format!("{}{}", r.stdout, r.stderr).trim().replace('\n', " | ") });
    }
    sb.exec(&["bash", "-c", "setsid sleep 600 >/dev/null 2>&1 & disown; sleep 0.2"], Exec::agent()).await?;
    let running = ["pgrep", "-u", "agent", "-r", "R,S,D"];
    let before = sb.exec(&running, Exec::root()).await?;
    sb.stop_agent().await?;
    let after = sb.exec(&running, Exec::root()).await?;
    out.push(Check { name: "nothing keeps running after the agent stops", ok: before.exit_code == 0 && after.exit_code == 1,
        detail: format!("before: {} after: {}{}", before.stdout.trim(), after.stdout.trim(), after.stderr.trim()) });
    Ok(out)
}
