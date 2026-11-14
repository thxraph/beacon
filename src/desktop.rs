//! The two OS-specific pieces of `beacon ui`: opening an address in the default browser, and
//! the folders the page's folder browser starts from (the home folder and, on Windows, the
//! drives).

use anyhow::{Result, bail};
use std::path::PathBuf;
use std::process::{Command, Stdio};

/// Starts the default browser on `url` without waiting for it.
pub fn open(url: &str) -> Result<()> {
    #[cfg(windows)]
    let mut cmd = {
        let mut c = Command::new("cmd");
        // The empty title keeps `start` from taking the address as the window title.
        c.args(["/c", "start", "", url]);
        c
    };
    #[cfg(not(windows))]
    let mut cmd = {
        let mut c = Command::new("xdg-open");
        c.arg(url);
        c
    };
    let status = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if !status.success() {
        bail!("the browser opener exited with {status}");
    }
    Ok(())
}

/// The home folder, then every drive letter that exists on Windows, the root folder elsewhere.
pub fn roots() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = dirs::home_dir().into_iter().collect();
    if cfg!(windows) {
        out.extend(
            (b'A'..=b'Z')
                .map(|d| PathBuf::from(format!("{}:\\", d as char)))
                .filter(|p| p.is_dir()),
        );
    } else {
        out.push(PathBuf::from("/"));
    }
    out
}
