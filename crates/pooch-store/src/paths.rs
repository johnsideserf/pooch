//! Where Pooch keeps its data.
//!
//! In order: a `--data-dir` flag, then the `POOCH_DATA_DIR` environment
//! variable (used by tests), then the OS data directory from
//! `directories` (e.g. `~/.local/share/pooch` on Linux,
//! `~/Library/Application Support/chat.pooch.Pooch` on macOS,
//! `%APPDATA%\pooch\Pooch\data` on Windows).
//!
//! ## Layout
//!
//! ```text
//! <data>/
//!   communities/<community-id-hex>/
//!     host/            the community server, if this machine hosts it
//!     me/              this person's member profile
//!     agents/<name>/   agents this person runs (keys stay here, §11.1)
//! ```
//!
//! Each profile directory holds its own `entries.log`, key file and
//! config, so the host and the owner's own member profile on the same
//! machine are separate peers, as protocol-outline §3 separates the server
//! from members.

use std::path::{Path, PathBuf};

use crate::StoreError;

/// The environment variable that overrides the data directory.
pub const DATA_DIR_ENV: &str = "POOCH_DATA_DIR";

/// How the data directory was chosen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataDirSource {
    /// The `--data-dir` flag.
    Flag,
    /// The `POOCH_DATA_DIR` environment variable.
    Env,
    /// The operating system's standard location.
    Os,
}

/// Picks the data directory (it is not created here).
pub fn resolve_data_dir(flag: Option<&Path>) -> Result<(PathBuf, DataDirSource), StoreError> {
    if let Some(p) = flag {
        return Ok((p.to_path_buf(), DataDirSource::Flag));
    }
    if let Some(p) = std::env::var_os(DATA_DIR_ENV).filter(|v| !v.is_empty()) {
        return Ok((PathBuf::from(p), DataDirSource::Env));
    }
    directories::ProjectDirs::from("chat", "pooch", "Pooch")
        .map(|d| (d.data_dir().to_path_buf(), DataDirSource::Os))
        .ok_or(StoreError::NoDataDir)
}

/// The directory of every community this machine knows.
pub fn communities_dir(data: &Path) -> PathBuf {
    data.join("communities")
}

/// One community's directory.
pub fn community_dir(data: &Path, community_hex: &str) -> PathBuf {
    communities_dir(data).join(community_hex)
}

/// The host (server) profile of a community.
pub fn host_dir(data: &Path, community_hex: &str) -> PathBuf {
    community_dir(data, community_hex).join("host")
}

/// This person's member profile in a community.
pub fn me_dir(data: &Path, community_hex: &str) -> PathBuf {
    community_dir(data, community_hex).join("me")
}

/// An agent profile in a community.
pub fn agent_dir(data: &Path, community_hex: &str, agent: &str) -> PathBuf {
    community_dir(data, community_hex)
        .join("agents")
        .join(agent)
}

/// Community IDs (hex directory names) found under `data`, sorted.
pub fn list_communities(data: &Path) -> Result<Vec<String>, StoreError> {
    let dir = communities_dir(data);
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StoreError::io(&dir, "list", e)),
    };
    let mut out = Vec::new();
    for e in rd {
        let e = e.map_err(|err| StoreError::io(&dir, "list", err))?;
        if let Some(name) = e.file_name().to_str()
            && name.len() == 64
            && name.bytes().all(|b| b.is_ascii_hexdigit())
        {
            out.push(name.to_string());
        }
    }
    out.sort();
    Ok(out)
}

/// Agent names in a community, sorted.
pub fn list_agents(data: &Path, community_hex: &str) -> Result<Vec<String>, StoreError> {
    let dir = community_dir(data, community_hex).join("agents");
    let rd = match std::fs::read_dir(&dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(StoreError::io(&dir, "list", e)),
    };
    let mut out = Vec::new();
    for e in rd {
        let e = e.map_err(|err| StoreError::io(&dir, "list", err))?;
        if let Some(name) = e.file_name().to_str() {
            out.push(name.to_string());
        }
    }
    out.sort();
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_wins() {
        let (p, src) = resolve_data_dir(Some(Path::new("/x/y"))).unwrap();
        assert_eq!(p, PathBuf::from("/x/y"));
        assert_eq!(src, DataDirSource::Flag);
    }

    #[test]
    fn layout_and_listing() {
        let d = tempfile::tempdir().unwrap();
        let hex = "ab".repeat(32);
        assert!(list_communities(d.path()).unwrap().is_empty());
        std::fs::create_dir_all(me_dir(d.path(), &hex)).unwrap();
        std::fs::create_dir_all(agent_dir(d.path(), &hex, "helper")).unwrap();
        std::fs::create_dir_all(communities_dir(d.path()).join("not-a-community")).unwrap();
        assert_eq!(list_communities(d.path()).unwrap(), vec![hex.clone()]);
        assert_eq!(list_agents(d.path(), &hex).unwrap(), vec!["helper"]);
        assert!(host_dir(d.path(), &hex).ends_with("host"));
    }
}
