//! `dyno pool`: share this computer's GPU, or run a model across this one and another's.
use anyhow::{Context, Result, ensure};
use clap::Subcommand;
use dyno_core::hub::Downloads;
use dyno_core::llama::{Options, Phase, Server};
use dyno_core::machine::Machine;
use dyno_core::pool::lead::{self, Lead, Nearby};
use dyno_core::pool::network::{self, Lan};
use dyno_core::pool::share::{self, Share};
use dyno_core::pool::{PAIR_PORT, SSH_PORT};
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Subcommand)]
pub enum Pool {
    /// List this computer's networks and the computers it is paired with
    List,
    /// Share this computer's GPU with paired computers until Ctrl+C
    Share {
        /// This computer's address on the network to use. Needed when it is on several.
        #[arg(long)] network: Option<Ipv4Addr>,
        /// An NVIDIA GPU's UUID, or "cpu". Default: the largest GPU
        #[arg(long, default_value = "")] gpu: String,
        /// Also let a new computer pair, for five minutes
        #[arg(long)] pair: bool,
    },
    /// Find computers that are waiting to pair
    Find { #[arg(long)] network: Option<Ipv4Addr> },
    /// Pair with a computer that is waiting, to use its GPU
    Pair { address: Ipv4Addr, #[arg(long)] network: Option<Ipv4Addr> },
    /// Run a model on this computer's GPU and a paired computer's, until Ctrl+C
    Run {
        /// The other computer: its name, address or id from `dyno pool list`
        worker: String,
        /// A GGUF file. Without one, only check that both GPUs answer
        model: Option<PathBuf>,
        #[arg(long, default_value = "")] gpu: String,
        #[arg(long, default_value_t = 8971)] port: u16,
        /// Tokens. Default: the model's own, up to 65,536
        #[arg(long, default_value_t = 0)] context: u64,
    },
    /// Stop trusting a computer, by its id from `dyno pool list`
    Forget { id: String },
}

fn on(address: Option<Ipv4Addr>) -> Result<Lan> {
    if let Some(a) = address { return network::at(a); }
    let mut all = network::all()?;
    ensure!(!all.is_empty(), "This computer isn't on a private network");
    ensure!(all.len() == 1, "This computer is on several networks. Choose one with --network: {}", all.iter().map(|l| format!("{} ({})", l.address, l.name)).collect::<Vec<_>>().join(", "));
    Ok(all.remove(0))
}

async fn same(code: &str, name: &str) -> bool {
    println!("\n{name}\n\n    {code}\n\nIs the same code on the other computer? Type yes to pair: ");
    tokio::task::spawn_blocking(|| { let mut s = String::new(); std::io::stdin().read_line(&mut s).is_ok() && matches!(s.trim().to_lowercase().as_str(), "y" | "yes") }).await.unwrap_or(false)
}

pub async fn run(command: Pool) -> Result<bool> {
    match command {
        Pool::List => {
            for l in network::all()? { println!("network  {:<16} {}", l.address, l.name); }
            for w in lead::workers()? { println!("use      {}  {} · {} · {}", w.id, w.name, w.gpu, w.peer); }
            for p in share::paired()? { println!("share    {}  {} · {}", p.id, p.name, p.address); }
        }
        Pool::Share { network, gpu, pair } => return stoppable(share(on(network)?, gpu, pair)).await,
        Pool::Find { network } => {
            let found = lead::find(&on(network)?).await?;
            for f in &found { println!("{:<16} {} · {}", f.address, f.name, f.gpu); }
            if found.is_empty() { println!("None found. Open pairing on the other computer, or check its firewall."); }
            return Ok(!found.is_empty());
        }
        Pool::Pair { address, network } => {
            let lan = on(network)?;
            let near = lead::find(&lan).await?.into_iter().find(|n| n.address == address).unwrap_or(Nearby { name: address.to_string(), gpu: "GPU".into(), address, port: PAIR_PORT });
            let w = lead::pair(&lan, &near, async |code| same(&code, &format!("Pairing with {}", near.name)).await).await?;
            println!("Paired with {}. Run a model with: dyno pool run {} <model.gguf>", w.name, w.id);
        }
        Pool::Run { worker, model, gpu, port, context } => return lead_until_stopped(worker, model, gpu, Options { port, context, ..Default::default() }).await,
        Pool::Forget { id } => {
            let uses = lead::workers()?.iter().any(|w| w.id == id);
            ensure!(uses || share::paired()?.iter().any(|p| p.id == id), "No paired computer has that id");
            if uses { lead::forget(&id)? } else { Share::default().forget(&id)? }
            println!("Forgotten. A `dyno pool share` that is running refuses its next connection.");
        }
    }
    Ok(true)
}

async fn stoppable(work: impl Future<Output = Result<()>>) -> Result<bool> {
    tokio::select! { r = work => r.map(|()| true), _ = tokio::signal::ctrl_c() => { println!("Stopped"); Ok(true) } }
}

async fn share(lan: Lan, gpu: String, pair: bool) -> Result<()> {
    let s = Share::default();
    println!("Starting. The first time, this downloads the pool runtime.");
    s.start(lan.clone(), &gpu, &Downloads::default()).await?;
    println!("Sharing {} on {}:{SSH_PORT} with {} paired computer(s)", s.status().gpu, lan.address, s.status().paired.len());
    if pair {
        s.open_window().await?;
        println!("Waiting up to five minutes for a computer to pair");
    }
    let me = s.clone();
    std::thread::spawn(move || { let mut m = Machine::default(); loop { me.observe(&m.sample().gpus); std::thread::sleep(Duration::from_secs(1)); } });
    let (mut notice, mut connected) = (None, vec![]);
    loop {
        let now = s.status();
        ensure!(now.phase == Phase::Running, now.error.unwrap_or_else(|| "Sharing stopped".into()));
        if now.notice != notice { notice = now.notice; if let Some(n) = &notice { println!("{n}"); } }
        if now.connected != connected {
            connected = now.connected;
            let names: Vec<&str> = connected.iter().filter_map(|id| now.paired.iter().find(|p| p.id == *id)).map(|p| p.name.as_str()).collect();
            println!("Connected: {}", if names.is_empty() { "none".into() } else { names.join(", ") });
        }
        if let Some((code, name)) = now.pairing.and_then(|w| w.code.zip(w.name)) {
            let yes = same(&code, &format!("{name} wants to use this GPU")).await;
            if let Err(e) = s.answer(&code, yes) { println!("{e:#}"); }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn lead_until_stopped(worker: String, model: Option<PathBuf>, gpu: String, options: Options) -> Result<bool> {
    let w = lead::workers()?.into_iter().find(|w| w.id == worker || w.name == worker || w.peer.to_string() == worker).context("No paired computer has that name, address or id. See `dyno pool list`.")?;
    let check = model.is_none();
    let model = model.map(|m| -> Result<_> { let size = std::fs::metadata(&m).with_context(|| m.display().to_string())?.len(); Ok((std::path::absolute(m)?, size)) }).transpose()?;
    let (l, server) = (Lead::default(), Server::default());
    let work = async {
        println!("Connecting to {}", w.name);
        l.start(&server, &Downloads::default(), &w.id, &gpu, model, &options).await?;
        for d in l.status().devices { println!("{:<8} {} · {} MiB free", d.id, d.name, d.free_mib); }
        if check { return Ok(()); }
        println!("Loading the model");
        let mut ready = false;
        loop {
            let s = l.status();
            ensure!(matches!(s.phase, Phase::Starting | Phase::Running), s.error.unwrap_or_else(|| "The model stopped".into()));
            if s.phase == Phase::Running && !ready {
                ready = true;
                for (d, mib) in &s.buffers { println!("{d:<12} holds {mib:.0} MiB of the model"); }
                println!("Ready: OpenAI API on {}", server.status().base_url());
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    };
    let r = stoppable(work).await;
    l.stop(&server).await;
    r
}
