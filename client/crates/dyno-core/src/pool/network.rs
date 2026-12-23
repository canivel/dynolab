//! The local networks a pool can use, and Windows' permission to be reached on them.
use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Lan { pub name: String, pub address: Ipv4Addr, pub prefix: u8, pub index: u32 }

impl Lan {
    /// Whether `peer` is another computer directly on this network.
    pub fn reaches(&self, peer: Ipv4Addr) -> bool {
        let mask = u32::MAX.checked_shl(32 - u32::from(self.prefix)).unwrap_or(0);
        let (me, it) = (u32::from(self.address), u32::from(peer));
        (peer.is_private() || self.address.is_loopback() && peer.is_loopback()) && me != it && me & mask == it & mask && it & !mask != 0 && it & !mask != !mask
    }
}

/// Private IPv4 networks this computer is on, without those that only join its own virtual machines and containers.
pub fn all() -> Result<Vec<Lan>> {
    let mut v: Vec<Lan> = if_addrs::get_if_addrs()?.into_iter().filter(|i| i.is_oper_up() && !i.is_p2p && !own(&i.name)).filter_map(|i| match i.addr {
        if_addrs::IfAddr::V4(a) if a.ip.is_private() && (8..=30).contains(&a.prefixlen) => Some(Lan { name: i.name, address: a.ip, prefix: a.prefixlen, index: i.index.unwrap_or(0) }),
        _ => None,
    }).collect();
    v.sort_by_key(|l| l.index);
    Ok(v)
}

fn own(name: &str) -> bool {
    ["docker", "br-", "veth", "virbr", "vEthernet", "lxc", "cni", "VirtualBox", "VMware"].iter().any(|p| name.starts_with(p))
}

/// The network with this address, if this computer is still on it.
pub fn at(address: Ipv4Addr) -> Result<Lan> {
    if address.is_loopback() {
        // Both ends on this computer, for trying a pool out. No other computer can reach it.
        return Ok(Lan { name: "This computer".into(), address, prefix: 8, index: 0 });
    }
    all()?.into_iter().find(|l| l.address == address).ok_or_else(|| anyhow::anyhow!("This computer isn't on that network any more. Choose the network again."))
}

/// What Windows says about being reached from the network.
#[derive(Debug, Default, Serialize)]
pub struct Access {
    /// The networks (by index) Windows treats as private. Public ones, like a café's, aren't used.
    pub private: Vec<u32>,
    /// Whether the firewall lets paired computers reach this program.
    pub allowed: bool,
    /// Computers on these networks that were paired with the earlier Windows client. They connect through Windows' SSH server.
    pub earlier: Vec<String>,
}

#[cfg(not(windows))]
pub async fn access() -> Result<Access> {
    // Linux has no such notion that every system shares, and most desktops have no firewall on.
    Ok(Access { private: all()?.iter().map(|l| l.index).collect(), allowed: true, earlier: vec![] })
}

#[cfg(not(windows))]
pub async fn allow(_: &Lan) -> Result<()> {
    bail!("If a firewall is on, allow TCP ports 50053 and 50056 and UDP port 5353 from your local network")
}

#[cfg(windows)]
const RULES: &str = r"HKLM:\SYSTEM\CurrentControlSet\Services\SharedAccess\Parameters\FirewallPolicy\FirewallRules";

#[cfg(windows)]
async fn powershell(script: &str) -> Result<String> {
    const NO_WINDOW: u32 = 0x0800_0000;
    let o = tokio::process::Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-EncodedCommand", &encoded(script)]).creation_flags(NO_WINDOW).kill_on_drop(true).output().await?;
    anyhow::ensure!(o.status.success(), "Windows didn't complete the step");
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// How PowerShell takes a whole script as one argument, so nothing in it needs shell quoting.
#[cfg(windows)]
fn encoded(script: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>())
}

#[cfg(windows)]
fn literal(s: &str) -> String {
    // PowerShell also ends a quoted text at these curly quotes.
    let mut out = String::from("'");
    for c in s.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}'..='\u{201b}') { out.push(c); }
    }
    out + "'"
}

#[cfg(windows)]
pub async fn access() -> Result<Access> {
    let text = powershell(&format!(r#"$p = @(Get-NetConnectionProfile | Where-Object NetworkCategory -ne 'Public' | ForEach-Object {{ [int]$_.InterfaceIndex }})
$k = Get-Item -LiteralPath '{RULES}'
$r = @($k.Property | Where-Object {{ $_ -like 'Dyno-*' }} | ForEach-Object {{ @{{ name = $_; rule = [string]$k.GetValue($_) }} }})
ConvertTo-Json -Compress -Depth 3 @{{ private = $p; rules = $r }}"#)).await?;
    #[derive(Deserialize)]
    struct Rule { name: String, rule: String }
    #[derive(Deserialize)]
    struct Found { private: Vec<u32>, rules: Vec<Rule> }
    let f: Found = serde_json::from_str(text.trim())?;
    let program = std::env::current_exe()?.to_string_lossy().to_lowercase();
    let on = |name: &str| f.rules.iter().any(|r| r.name == name && r.rule.contains("|Active=TRUE|") && r.rule.to_lowercase().contains(&format!("|app={program}|")));
    let lans = all()?;
    let near = |a: &&str| a.parse().is_ok_and(|a| lans.iter().any(|l| l.reaches(a)));
    let mut earlier: Vec<String> = f.rules.iter().filter(|r| r.rule.contains("|Active=TRUE|")).filter_map(|r| r.name.strip_prefix("Dyno-Worker-SSH-")).filter(near).map(String::from).collect();
    earlier.sort();
    Ok(Access { private: f.private, allowed: on("Dyno-Lab-Pool-Discovery") && on("Dyno-Lab-Pool"), earlier })
}

/// Ask Windows, which asks the person, to let computers on this network reach this program: only on private
/// networks, only from the same network, and only on the pool's ports.
#[cfg(windows)]
pub async fn allow(lan: &Lan) -> Result<()> {
    let elevated = rules(&std::env::current_exe()?.to_string_lossy(), lan);
    let done = powershell(&format!("$ErrorActionPreference = 'Stop'; $p = Start-Process powershell.exe -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{}'; exit $p.ExitCode", encoded(&elevated))).await;
    // The rules themselves are the answer, whatever the step reported.
    if !access().await?.allowed {
        bail!("Windows didn't add the firewall rule{}", if done.is_err() { ". The approval may have been cancelled." } else { "" });
    }
    Ok(())
}

#[cfg(windows)]
fn rules(program: &str, lan: &Lan) -> String {
    let (program, name) = (literal(program), literal(&lan.name));
    format!(r"$ErrorActionPreference = 'Stop'
# Left by refusing Windows' own question about this program. A block beats any permission.
Get-NetFirewallApplicationFilter -Program {program} -ErrorAction SilentlyContinue | Get-NetFirewallRule | Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' }} | Remove-NetFirewallRule
foreach ($r in @(@{{ n = 'Dyno-Lab-Pool-Discovery'; p = 'UDP'; l = @(5353) }}, @{{ n = 'Dyno-Lab-Pool'; p = 'TCP'; l = @({PAIR}, {SSH}) }})) {{
    Get-NetFirewallRule -Name $r.n -ErrorAction SilentlyContinue | Remove-NetFirewallRule
    New-NetFirewallRule -Name $r.n -DisplayName 'Dyno Lab pool' -Direction Inbound -Action Allow -Protocol $r.p -LocalPort $r.l -Profile Private -RemoteAddress LocalSubnet -InterfaceAlias {name} -Program {program} | Out-Null
}}", PAIR = super::PAIR_PORT, SSH = super::SSH_PORT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_other_computers_on_the_same_private_network() {
        let l = Lan { name: "x".into(), address: [192, 168, 50, 20].into(), prefix: 24, index: 1 };
        assert!(l.reaches([192, 168, 50, 113].into()));
        for bad in [[192, 168, 50, 20], [192, 168, 50, 0], [192, 168, 50, 255], [192, 168, 51, 1], [8, 8, 8, 8], [127, 0, 0, 1], [100, 90, 1, 2]] {
            assert!(!l.reaches(bad.into()), "{bad:?}");
        }
        let here = at([127, 0, 0, 1].into()).unwrap();
        assert!(here.reaches([127, 0, 0, 2].into()) && !here.reaches([192, 168, 50, 113].into()));
    }

    /// Everything but the change itself, which needs a person's approval.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_firewall_step_is_valid() {
        let l = Lan { name: "It's Wi-Fi".into(), address: [192, 168, 50, 20].into(), prefix: 24, index: 1 };
        let script = rules(r"C:\It's here\dyno-lab.exe", &l);
        let check = format!("$e = $null; [void][Management.Automation.Language.Parser]::ParseInput({}, [ref]$null, [ref]$e); $e.Count", literal(&script));
        assert_eq!(powershell(&check).await.unwrap().trim(), "0", "{script}");
    }

    #[cfg(windows)]
    #[test]
    fn names_cant_leave_their_quotes() {
        assert_eq!(literal("Wi-Fi 'x'; calc \u{2019}"), "'Wi-Fi ''x''; calc \u{2019}\u{2019}'");
    }
}
