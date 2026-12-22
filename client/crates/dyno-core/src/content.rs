//! Built-in tasks, controls, agents and the sandbox image, compiled into the binary.
//!
//! `content/harness` is copied from dynolab-harness by `tools/sync_harness.py`; never edit it here.
use include_dir::{Dir, include_dir};
use sha2::{Digest, Sha256};

pub static HARNESS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../content/harness");
pub static AUDIT: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../content/audit");
pub static AGENTS: Dir = include_dir!("$CARGO_MANIFEST_DIR/../../content/agents");

/// Every file under a folder as (path relative to it, bytes), sorted by path.
pub fn files_under(root: &'static Dir, folder: &str) -> Vec<(String, &'static [u8])> {
    fn walk(d: &'static Dir, base: &std::path::Path, out: &mut Vec<(String, &'static [u8])>) {
        for f in d.files() {
            let rel = f.path().strip_prefix(base).unwrap_or(f.path());
            out.push((rel.to_string_lossy().replace('\\', "/"), f.contents()));
        }
        for sub in d.dirs() {
            walk(sub, base, out);
        }
    }
    let mut out = Vec::new();
    if let Some(d) = root.get_dir(folder) {
        walk(d, std::path::Path::new(folder), &mut out);
    }
    out.sort();
    out
}

pub fn harness_commit() -> String {
    HARNESS.get_file("SOURCE.json").and_then(|f| serde_json::from_slice::<serde_json::Value>(f.contents()).ok())
        .and_then(|v| v["commit"].as_str().map(String::from)).unwrap_or_else(|| "unknown".into())
}

pub fn sandbox_dockerfile() -> &'static str {
    HARNESS.get_file("sandbox.Dockerfile").and_then(|f| f.contents_utf8()).expect("bundled Dockerfile")
}

pub fn gateway_script() -> &'static [u8] {
    HARNESS.get_file("gateway.py").expect("bundled gateway").contents()
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn sha256(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Named after the Dockerfile's content, so a changed image is rebuilt, never reused.
pub fn image_tag(name: &str, dockerfile: &str) -> String {
    format!("{name}:{}", &sha256(dockerfile.as_bytes())[..12])
}

pub fn sandbox_image() -> String {
    image_tag("dynolab-sandbox", sandbox_dockerfile())
}
