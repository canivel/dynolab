//! Where the client keeps its files: everything under `~/.dynolab`.
use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

pub fn home() -> Result<PathBuf> {
    std::env::home_dir().context("no home folder")
}

/// `DYNO_HOME` moves everything, for tests and portable installs.
pub fn root() -> Result<PathBuf> {
    Ok(match std::env::var_os("DYNO_HOME") { Some(d) => d.into(), None => home()?.join(".dynolab") })
}

/// A folder under the root, created if needed.
pub fn folder(name: &str) -> Result<PathBuf> {
    let d = root()?.join(name);
    std::fs::create_dir_all(&d).with_context(|| format!("{}", d.display()))?;
    Ok(d)
}

/// `name` as a single file or folder name, so an id from the window can't point anywhere else.
pub fn single(name: &str) -> Result<&str> {
    let plain = !name.is_empty() && !name.starts_with('.') && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c));
    anyhow::ensure!(plain && Path::new(name).components().count() == 1, "{name:?} isn't a valid name");
    Ok(name)
}

#[cfg(test)]
mod tests {
    #[test]
    fn names_stay_inside_their_folder() {
        assert!(super::single("20261222-155601-goose").is_ok());
        for bad in ["", "..", ".hidden", "a/b", "a\\b", "C:", "../x"] {
            assert!(super::single(bad).is_err(), "{bad}");
        }
    }
}
