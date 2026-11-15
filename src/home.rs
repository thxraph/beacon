use anyhow::{Result, anyhow, bail};
use std::path::PathBuf;

/// Beacon's own state folder: `BEACON_HOME` if set, else `~/.beacon`. A `BEACON_HOME` that is
/// not an absolute path (`state`, or `D:state` on Windows) is an error: it would name a folder
/// inside whatever folder Beacon runs in, a repo it indexes included, and the daemon, which runs
/// in its home, would resolve it again to another folder.
pub fn dir() -> Result<PathBuf> {
    match std::env::var_os("BEACON_HOME") {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                bail!("BEACON_HOME must be an absolute path: {}", dir.display());
            }
            Ok(dir)
        }
        _ => Ok(dirs::home_dir()
            .ok_or_else(|| anyhow!("cannot find the home folder"))?
            .join(".beacon")),
    }
}
