//! GGUF models already on this computer, and what their headers say about them.
use crate::paths;
use anyhow::{Result, bail, ensure};
use serde::Serialize;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize)]
pub struct LocalModel {
    pub path: PathBuf, pub name: String, pub publisher: String, pub size: u64,
    pub architecture: Option<String>, pub context: Option<u64>, pub mtp: bool, pub problem: Option<String>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Header { pub architecture: Option<String>, pub context: Option<u64>,
    /// It has a layer that drafts the next tokens (multi-token prediction).
    pub mtp: bool }

/// Read what a GGUF header says about the model itself. That comes before the tokenizer's long arrays, so this reads a few kilobytes of a file that may be many gigabytes.
pub fn header(r: &mut (impl Read + Seek)) -> Result<Header> {
    fn bytes<const N: usize>(r: &mut impl Read) -> Result<[u8; N]> {
        let mut b = [0; N];
        r.read_exact(&mut b)?;
        Ok(b)
    }
    fn text(r: &mut impl Read) -> Result<String> {
        let n = u64::from_le_bytes(bytes(r)?);
        ensure!(n < 1 << 24, "a text value is too long to be real");
        let mut b = vec![0; n as usize];
        r.read_exact(&mut b)?;
        Ok(String::from_utf8_lossy(&b).into_owned())
    }
    fn width(kind: u32) -> Option<i64> {
        Some(match kind { 0 | 1 | 7 => 1, 2 | 3 => 2, 4..=6 => 4, 10..=12 => 8, _ => return None })
    }
    ensure!(&bytes::<4>(r)? == b"GGUF", "not a GGUF file");
    ensure!(u32::from_le_bytes(bytes(r)?) >= 2, "this GGUF version is too old");
    let _tensors = u64::from_le_bytes(bytes(r)?);
    let count = u64::from_le_bytes(bytes(r)?);
    let mut out = Header::default();
    for _ in 0..count {
        let key = text(r)?;
        if key.starts_with("tokenizer.") && out.architecture.is_some() && out.context.is_some() { break; }
        let kind = u32::from_le_bytes(bytes(r)?);
        match kind {
            8 => {
                let v = text(r)?;
                if key == "general.architecture" { out.architecture = Some(v); }
            }
            9 => {
                let inner = u32::from_le_bytes(bytes(r)?);
                let n = u64::from_le_bytes(bytes(r)?);
                if let Some(w) = width(inner) {
                    r.seek(SeekFrom::Current(w * i64::try_from(n)?))?;
                } else if inner == 8 {
                    for _ in 0..n {
                        let len = u64::from_le_bytes(bytes(r)?);
                        r.seek(SeekFrom::Current(i64::try_from(len)?))?;
                    }
                } else {
                    bail!("unknown array type {inner}");
                }
            }
            4 if key.ends_with(".context_length") => out.context = Some(u32::from_le_bytes(bytes(r)?).into()),
            10 if key.ends_with(".context_length") => out.context = Some(u64::from_le_bytes(bytes(r)?)),
            4 if key.ends_with(".nextn_predict_layers") => out.mtp = u32::from_le_bytes(bytes(r)?) > 0,
            k => match width(k) {
                Some(w) => { r.seek(SeekFrom::Current(w))?; }
                None => bail!("unknown value type {k}"),
            },
        }
    }
    Ok(out)
}

/// `model-00002-of-00005.gguf` as (stem, part, parts).
pub fn split_part(file: &str) -> Option<(&str, u32, u32)> {
    let stem = file.strip_suffix(".gguf")?;
    let (rest, total) = stem.rsplit_once("-of-")?;
    let (name, part) = rest.rsplit_once('-')?;
    (part.len() == 5 && total.len() == 5).then_some(())?;
    Some((name, part.parse().ok()?, total.parse().ok()?))
}

/// Where models are looked for: this app's folder, then the Hugging Face, LM Studio and ~/models folders.
pub fn folders(extra: &[PathBuf]) -> Result<Vec<PathBuf>> {
    let home = paths::home()?;
    let hub = std::env::var_os("HF_HUB_CACHE").map(PathBuf::from).or_else(|| std::env::var_os("HF_HOME").map(|d| PathBuf::from(d).join("hub")))
        .unwrap_or_else(|| home.join(".cache/huggingface/hub"));
    let mut out = vec![paths::root()?.join("models"), hub, home.join(".lmstudio/models"), home.join(".cache/lm-studio/models"), home.join("models")];
    out.extend(extra.iter().cloned());
    Ok(out)
}

pub fn scan(extra: &[PathBuf]) -> Result<Vec<LocalModel>> {
    let mut files = Vec::new();
    for d in folders(extra)? {
        walk(&d, 0, &mut files);
    }
    let mut out: Vec<LocalModel> = Vec::new();
    for path in files {
        let file = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        // Helper files cannot run by themselves, and a split model is listed once, by its first part.
        if crate::hub::helper(&file) { continue; }
        let split = split_part(&file);
        if split.is_some_and(|s| s.1 != 1) { continue; }
        let mut size = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        let mut problem = None;
        if let Some((stem, _, total)) = split {
            for i in 2..=total {
                match std::fs::metadata(path.with_file_name(format!("{stem}-{i:05}-of-{total:05}.gguf"))) {
                    Ok(m) => size += m.len(),
                    Err(_) => problem = Some(format!("part {i} of {total} is missing")),
                }
            }
        }
        let head = std::fs::File::open(&path).map_err(Into::into).and_then(|f| header(&mut BufReader::new(f)));
        let head = head.unwrap_or_else(|e| { problem = Some(format!("can't be read: {e}")); Header::default() });
        let name = split.map_or(file.trim_end_matches(".gguf"), |s| s.0).to_string();
        out.push(LocalModel { publisher: publisher(&path), path, name, size, architecture: head.architecture, context: head.context, mtp: head.mtp, problem });
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()).then(a.path.cmp(&b.path)));
    out.dedup_by(|a, b| a.path == b.path);
    Ok(out)
}

fn walk(d: &Path, depth: u32, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
        let p = e.path();
        // `metadata` follows links: the Hugging Face cache links to its files.
        let Ok(m) = std::fs::metadata(&p) else { continue };
        if m.is_dir() && depth < 5 {
            walk(&p, depth + 1, out);
        } else if m.is_file() && p.extension().is_some_and(|x| x.eq_ignore_ascii_case("gguf")) {
            out.push(p);
        }
    }
}

fn publisher(path: &Path) -> String {
    let names: Vec<String> = path.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if let Some(n) = names.iter().find_map(|n| n.strip_prefix("models--")) {
        return n.split("--").next().unwrap_or("").into();
    }
    // Our own folder and LM Studio's both use publisher/repository/file.
    let at = names.iter().rposition(|n| n == "models").map(|i| i + 1);
    at.filter(|i| i + 2 < names.len()).map(|i| names[i].clone()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn string(s: &str) -> Vec<u8> {
        [&(s.len() as u64).to_le_bytes()[..], s.as_bytes()].concat()
    }

    #[test]
    fn reads_what_it_needs_from_a_header() {
        let mut f = b"GGUF".to_vec();
        f.extend(3u32.to_le_bytes());
        f.extend(0u64.to_le_bytes());
        f.extend(6u64.to_le_bytes());
        for part in [string("general.architecture"), 8u32.to_le_bytes().into(), string("qwen3"),
            string("tags"), 9u32.to_le_bytes().into(), 8u32.to_le_bytes().into(), 2u64.to_le_bytes().into(), string("a"), string("bcd"),
            string("qwen3.block_count"), 4u32.to_le_bytes().into(), 36u32.to_le_bytes().into(),
            string("qwen3.context_length"), 4u32.to_le_bytes().into(), 40960u32.to_le_bytes().into(),
            string("qwen3.nextn_predict_layers"), 4u32.to_le_bytes().into(), 1u32.to_le_bytes().into(),
            // It stops here, so nothing after this name is needed.
            string("tokenizer.ggml.model")] {
            f.extend(part);
        }
        assert_eq!(header(&mut std::io::Cursor::new(&f)).unwrap(), Header { architecture: Some("qwen3".into()), context: Some(40960), mtp: true });
        assert!(header(&mut std::io::Cursor::new(&f[..60])).is_err());
        assert!(header(&mut std::io::Cursor::new(b"PK\x03\x04 not a model")).is_err());
    }

    #[test]
    fn recognises_split_models() {
        assert_eq!(split_part("Big-Q4_K_M-00002-of-00005.gguf"), Some(("Big-Q4_K_M", 2, 5)));
        assert_eq!(split_part("Qwen3-4B-Q4_K_M.gguf"), None);
    }
}
