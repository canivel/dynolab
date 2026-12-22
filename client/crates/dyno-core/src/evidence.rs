//! Tamper-evident bundles: SHA256SUMS over every file, plus an optional Ed25519 signature.
//! The files are interchangeable with the Python harness's `seal` and `verify`.
use crate::content;
use anyhow::{Context, Result};
use ed25519_dalek::pkcs8::{DecodePrivateKey, DecodePublicKey, EncodePrivateKey, EncodePublicKey, spki::der::pem::LineEnding};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const SUMS: &str = "SHA256SUMS";
const SIG: &str = "SHA256SUMS.sig";
const PUB: &str = "signing-key.pub";

fn hashes(root: &Path) -> Result<BTreeMap<String, String>> {
    fn walk(root: &Path, d: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
        for e in std::fs::read_dir(d)? {
            let p = e?.path();
            if p.is_dir() {
                walk(root, &p, out)?;
                continue;
            }
            let rel = p.strip_prefix(root)?.to_string_lossy().replace('\\', "/");
            if ![SUMS, SIG, PUB].contains(&rel.as_str()) {
                out.insert(rel, content::sha256(&std::fs::read(&p)?));
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out)?;
    Ok(out)
}

pub fn keygen(path: &Path) -> Result<PathBuf> {
    anyhow::ensure!(!path.exists(), "{} already exists; it is not replaced", path.display());
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| anyhow::anyhow!("random source: {e}"))?;
    let key = SigningKey::from_bytes(&seed);
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    std::fs::write(path, key.to_pkcs8_pem(LineEnding::LF)?.as_bytes())?;
    #[cfg(unix)]
    std::fs::set_permissions(path, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
    let public = path.with_extension("pub");
    std::fs::write(&public, key.verifying_key().to_public_key_pem(LineEnding::LF)?)?;
    Ok(public)
}

pub fn seal(dir: &Path, key: Option<&Path>) -> Result<()> {
    let sums: String = hashes(dir)?.iter().map(|(p, h)| format!("{h}  {p}\n")).collect();
    std::fs::write(dir.join(SUMS), &sums)?;
    if let Some(k) = key {
        let pem = std::fs::read_to_string(k).with_context(|| format!("{}", k.display()))?;
        let key = SigningKey::from_pkcs8_pem(&pem)?;
        std::fs::write(dir.join(SIG), key.sign(sums.as_bytes()).to_bytes())?;
        std::fs::write(dir.join(PUB), key.verifying_key().to_public_key_pem(LineEnding::LF)?)?;
    }
    Ok(())
}

/// Problems with a sealed folder; empty means it verifies. Pass the publisher's key from a
/// trusted channel: the copy inside the bundle only proves the bundle is self-consistent.
pub fn verify(dir: &Path, pubkey: Option<&Path>) -> Result<Vec<String>> {
    let Ok(sums) = std::fs::read_to_string(dir.join(SUMS)) else { return Ok(vec![format!("{SUMS} missing")]) };
    let listed: BTreeMap<&str, &str> = sums.lines().filter_map(|l| l.split_once("  ")).map(|(h, p)| (p, h)).collect();
    let actual = hashes(dir)?;
    let mut problems = Vec::new();
    for (p, h) in &listed {
        match actual.get(*p) {
            None => problems.push(format!("missing: {p}")),
            Some(a) if a != h => problems.push(format!("modified: {p}")),
            _ => {}
        }
    }
    problems.extend(actual.keys().filter(|p| !listed.contains_key(p.as_str())).map(|p| format!("unlisted: {p}")));
    if dir.join(SIG).exists() {
        let pem = std::fs::read_to_string(pubkey.map_or_else(|| dir.join(PUB), Path::to_path_buf))?;
        let key = VerifyingKey::from_public_key_pem(&pem)?;
        let ok = Signature::from_slice(&std::fs::read(dir.join(SIG))?).is_ok_and(|s| key.verify(sums.as_bytes(), &s).is_ok());
        if !ok {
            problems.push("signature does not match SHA256SUMS".into());
        }
    } else if pubkey.is_some() {
        problems.push(format!("{SIG} missing"));
    }
    Ok(problems)
}
