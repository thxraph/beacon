use anyhow::{Result, anyhow};
use std::path::PathBuf;

/// Beacon's own state folder: `BEACON_HOME` if set, else `~/.beacon`.
pub fn dir() -> Result<PathBuf> {
    match std::env::var_os("BEACON_HOME") {
        Some(dir) if !dir.is_empty() => Ok(PathBuf::from(dir)),
        _ => Ok(dirs::home_dir()
            .ok_or_else(|| anyhow!("cannot find the home folder"))?
            .join(".beacon")),
    }
}
