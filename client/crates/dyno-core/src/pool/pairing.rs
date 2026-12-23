//! Pairing two computers, as `src/dyno/pool/pairing.py` does it.
//!
//! The first connection can't be trusted: anyone on the network could answer it. So both screens show a 128-bit code
//! made from everything exchanged, including the certificate, and nothing is saved until both people say it matches.
use super::{REVISION, ed25519, hex, label, random};
use anyhow::{Context, Result, bail, ensure};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::crypto::{CryptoProvider, aws_lc_rs, verify_tls12_signature, verify_tls13_signature};
use rustls::pki_types::{CertificateDer, PrivatePkcs8KeyDer, ServerName, UnixTime};
use rustls::{DigitallySignedStruct, SignatureScheme, version::TLS13};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::{TlsAcceptor, TlsConnector};

const LIMIT: usize = 8192;
const HELLO: Duration = Duration::from_secs(8);
/// How long either person has to compare the codes.
pub const PATIENCE: Duration = Duration::from_secs(110);

/// JSON as Python's `json.dumps(v, sort_keys=True, separators=(',', ':'))` writes it. Both ends hash this text.
fn canonical(v: &Value) -> String {
    let sorted: BTreeMap<&String, &Value> = v.as_object().into_iter().flatten().collect();
    let mut out = String::new();
    for c in serde_json::to_string(&sorted).expect("JSON values always serialize").chars() {
        if c <= '~' { out.push(c) } else { c.encode_utf16(&mut [0; 2]).iter().for_each(|u| out += &format!("\\u{u:04x}")) }
    }
    out
}

fn code(certificate: &[u8], hello: &Value, challenge: &Value) -> String {
    let mut h = Sha256::new();
    h.update(b"dyno-pair-v1\0");
    h.update(certificate);
    h.update(canonical(hello));
    h.update(canonical(challenge));
    hex(&h.finalize()[..16]).to_uppercase().as_bytes().chunks(4).map(|c| String::from_utf8_lossy(c).into_owned()).collect::<Vec<_>>().join(" ")
}

async fn send(s: &mut (impl AsyncWrite + Unpin), v: &Value) -> Result<()> {
    s.write_all((canonical(v) + "\n").as_bytes()).await?;
    Ok(s.flush().await?)
}

async fn receive(s: &mut (impl AsyncBufRead + Unpin)) -> Result<Value> {
    let mut line = Vec::new();
    s.take(LIMIT as u64 + 1).read_until(b'\n', &mut line).await.context("The other computer closed the connection")?;
    ensure!(!line.is_empty(), "The other computer closed the connection");
    ensure!(line.ends_with(b"\n"), "The other computer sent something unexpected");
    let v: Value = serde_json::from_slice(&line).context("The other computer sent something unexpected")?;
    ensure!(v.is_object(), "The other computer sent something unexpected");
    if let Some(e) = v["error"].as_str() {
        bail!("The other computer said: {}", label(e));
    }
    Ok(v)
}

fn fields(v: &Value, names: &[&str]) -> bool {
    v.as_object().is_some_and(|o| o.len() == names.len() && names.iter().all(|n| o.contains_key(*n)))
}

fn nonce(v: &Value) -> bool {
    v.as_str().is_some_and(|s| s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
}

fn provider() -> Arc<CryptoProvider> {
    Arc::new(aws_lc_rs::default_provider())
}

/// A certificate for one pairing window. Its key exists only in memory.
pub struct Host { acceptor: TlsAcceptor, certificate: Vec<u8> }

impl Host {
    pub fn new() -> Result<Host> {
        let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P256_SHA256)?;
        let certificate = rcgen::CertificateParams::new(vec!["dyno-pairing".into()])?.self_signed(&key)?;
        let config = rustls::ServerConfig::builder_with_provider(provider()).with_protocol_versions(&[&TLS13])?.with_no_client_auth()
            .with_single_cert(vec![certificate.der().clone()], PrivatePkcs8KeyDer::from(key.serialize_der()).into())?;
        Ok(Host { acceptor: TlsAcceptor::from(Arc::new(config)), certificate: certificate.der().to_vec() })
    }

    /// Pair with the computer on `stream`. `confirm` shows the code and that computer's name; `accept` saves its key
    /// and says how to connect. Returns the name.
    pub async fn pair(&self, stream: TcpStream, confirm: impl AsyncFnOnce(String, String) -> bool, accept: impl FnOnce(&str, &str) -> Result<Value>) -> Result<String> {
        let mut s = BufReader::new(timeout(HELLO, self.acceptor.accept(stream)).await.context("The other computer didn't finish connecting")??);
        let hello = timeout(HELLO, receive(&mut s)).await.context("The other computer didn't say who it is")??;
        let name = hello["name"].as_str().filter(|n| n.chars().count() <= 80);
        ensure!(fields(&hello, &["v", "revision", "public_key", "nonce", "name"]) && hello["v"] == 1 && nonce(&hello["nonce"]), "The other computer sent something unexpected");
        let name = label(name.context("The other computer sent something unexpected")?);
        if hello["revision"] != REVISION {
            send(&mut s, &json!({"error": "The two computers have different pool versions. Update Dyno Lab on both."})).await?;
            bail!("The other computer has a different pool version. Update Dyno Lab on both.");
        }
        let key = ed25519(hello["public_key"].as_str().unwrap_or_default())?.to_openssh()?;
        let challenge = json!({"nonce": hex(&random::<32>()?)});
        send(&mut s, &challenge).await?;
        // Listen while this person decides: the other one may refuse or leave first.
        let (mut answer, mut early) = (Box::pin(timeout(PATIENCE, receive(&mut s))), None);
        let yes = {
            let mut decide = std::pin::pin!(confirm(code(&self.certificate, &hello, &challenge), name.clone()));
            loop {
                tokio::select! {
                    yes = &mut decide => break yes,
                    a = &mut answer, if early.is_none() => early = Some(confirmed(a)?),
                }
            }
        };
        if yes && early.is_none() {
            confirmed(answer.await)?;
        } else {
            drop(answer);
        }
        if !yes {
            send(&mut s, &json!({"error": "Pairing rejected on worker"})).await?;
            bail!("Pairing was refused on this computer");
        }
        send(&mut s, &json!({"paired": accept(&key, &name)?})).await?;
        let _ = s.shutdown().await;
        Ok(name)
    }
}

fn confirmed(answer: Result<Result<Value>, tokio::time::error::Elapsed>) -> Result<()> {
    ensure!(answer.context("The other computer didn't confirm in time")?? == json!({"confirm": true}), "The code was refused on the other computer");
    Ok(())
}

/// How to connect to a computer that agreed to share its GPU.
#[derive(Debug, Clone, PartialEq)]
pub struct Agreed { pub user: String, pub host_key: String, pub ssh_port: u16 }

/// Pair with the computer listening on `stream`, giving it `public_key`.
pub async fn join(stream: TcpStream, public_key: &str, name: &str, confirm: impl AsyncFnOnce(String) -> bool) -> Result<Agreed> {
    let config = rustls::ClientConfig::builder_with_provider(provider()).with_protocol_versions(&[&TLS13])?.dangerous()
        .with_custom_certificate_verifier(Arc::new(ShownToPeople(provider()))).with_no_client_auth();
    let tls = timeout(HELLO, TlsConnector::from(Arc::new(config)).connect(ServerName::try_from("dyno-pairing")?, stream)).await.context("The other computer didn't answer")??;
    let certificate = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).context("no certificate")?.to_vec();
    let mut s = BufReader::new(tls);
    let hello = json!({"v": 1, "revision": REVISION, "public_key": public_key, "nonce": hex(&random::<32>()?), "name": label(name)});
    send(&mut s, &hello).await?;
    let challenge = timeout(HELLO, receive(&mut s)).await.context("The other computer didn't answer")??;
    ensure!(fields(&challenge, &["nonce"]) && nonce(&challenge["nonce"]), "The other computer sent something unexpected");
    // Nothing should arrive before this person answers, except that the other one refused or left.
    let yes = tokio::select! {
        yes = confirm(code(&certificate, &hello, &challenge)) => yes,
        r = receive(&mut s) => { r?; bail!("The other computer sent something unexpected") }
    };
    send(&mut s, &json!({"confirm": yes})).await?;
    ensure!(yes, "Pairing was cancelled. Nothing was saved.");
    // The other person still has to agree, and an earlier Windows client then sets up Windows' SSH server.
    let reply = timeout(Duration::from_secs(600), receive(&mut s)).await.context("The other computer didn't finish pairing")??;
    let r = &reply["paired"];
    ensure!(r["revision"] == REVISION, "The other computer has a different pool version. Update Dyno Lab on both.");
    let user = r["user"].as_str().filter(|u| u.len() <= 64 && u.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && u.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)));
    let port = match &r["ssh_port"] { Value::Null => Some(22), p => p.as_u64().and_then(|p| u16::try_from(p).ok()).filter(|p| *p > 0) };
    Ok(Agreed { user: user.context("The other computer sent an account name this version can't use")?.into(), host_key: ed25519(r["host_key"].as_str().unwrap_or_default())?.to_openssh()?,
        ssh_port: port.context("The other computer sent something unexpected")? })
}

/// Accepts any certificate, because the code people compare covers it. It still checks that the other end holds the
/// certificate's key, or someone in the middle could show the real certificate and pass.
#[derive(Debug)]
struct ShownToPeople(Arc<CryptoProvider>);

impl ServerCertVerifier for ShownToPeople {
    fn verify_server_cert(&self, _: &CertificateDer<'_>, _: &[CertificateDer<'_>], _: &ServerName<'_>, _: &[u8], _: UnixTime) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(&self, m: &[u8], c: &CertificateDer<'_>, d: &DigitallySignedStruct) -> Result<HandshakeSignatureValid, rustls::Error> {
        verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use tokio::net::TcpListener;

    #[test]
    fn hashes_the_same_text_as_python() {
        let hello = json!({"v": 1, "name": "Zoë \"x\" 😀\u{7f}", "nonce": "00"});
        // json.dumps(..., sort_keys=True, separators=(',', ':')) in Python 3.13
        assert_eq!(canonical(&hello), r#"{"name":"Zo\u00eb \"x\" \ud83d\ude00\u007f","nonce":"00","v":1}"#);
        assert_eq!(code(b"cert", &json!({"v": 1}), &json!({"nonce": "00"})).len(), 39);
    }

    async fn attempt(here: bool, there: bool) -> (Result<String>, Result<Agreed>, Vec<String>, bool) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let to = l.local_addr().unwrap();
        let (codes, saved) = (Mutex::new(vec![]), Mutex::new(false));
        let host_key = super::super::new_key().unwrap().public_key().to_openssh().unwrap();
        let mine = super::super::new_key().unwrap().public_key().to_openssh().unwrap();
        let host = async {
            let (s, _) = l.accept().await.unwrap();
            Host::new().unwrap().pair(s, async |c, n| { assert_eq!(n, "Mac"); codes.lock().unwrap().push(c); here }, |key, _| {
                assert_eq!(key, mine);
                *saved.lock().unwrap() = true;
                Ok(json!({"user": "dyno", "host_key": host_key, "ssh_port": 50056, "revision": REVISION}))
            }).await
        };
        let guest = async { join(TcpStream::connect(to).await.unwrap(), &mine, "Mac", async |c| { codes.lock().unwrap().push(c); there }).await };
        let (a, b) = tokio::join!(host, guest);
        let saved = *saved.lock().unwrap();
        (a, b, codes.into_inner().unwrap(), saved)
    }

    #[tokio::test]
    async fn pairs_only_when_both_agree() {
        let (a, b, codes, saved) = attempt(true, true).await;
        assert_eq!(a.unwrap(), "Mac");
        assert_eq!(b.unwrap().ssh_port, 50056);
        assert!(codes[0] == codes[1] && codes[0].len() == 39 && saved);
        for (here, there) in [(false, true), (true, false)] {
            let (a, b, _, saved) = attempt(here, there).await;
            assert!(a.is_err() && b.is_err() && !saved, "{here} {there}");
        }
    }

    #[tokio::test]
    async fn one_refusal_ends_the_question_on_both() {
        async fn never<T>(_: T) -> bool { std::future::pending().await }
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let key = super::super::new_key().unwrap().public_key().to_openssh().unwrap();
        for here_refuses in [true, false] {
            let to = l.local_addr().unwrap();
            let host = async {
                let h = Host::new().unwrap();
                let s = l.accept().await.unwrap().0;
                if here_refuses { h.pair(s, async |_, _| false, |_, _| panic!("saved")).await } else { h.pair(s, async |c, _| never(c).await, |_, _| panic!("saved")).await }
            };
            let guest = async {
                let s = TcpStream::connect(to).await.unwrap();
                if here_refuses { join(s, &key, "Mac", never).await } else { join(s, &key, "Mac", async |_| false).await }
            };
            let (a, b) = timeout(Duration::from_secs(5), async { tokio::join!(host, guest) }).await.expect("both end");
            assert!(a.is_err() && b.is_err());
        }
    }

    #[tokio::test]
    async fn refuses_oversized_and_malformed_messages() {
        for bad in ["[1]\n".to_string(), "{\n".into(), format!("{{\"a\":\"{}\"}}\n", "x".repeat(LIMIT)), "{}".into(), String::new()] {
            assert!(receive(&mut bad.as_bytes()).await.is_err());
        }
        assert!(receive(&mut "{\"error\":\"no\"}\n".as_bytes()).await.unwrap_err().to_string().ends_with("said: no"));
    }
}
