//! The OS-specific pieces of `beacon ui`: opening an address in the default browser, the
//! folders the page's folder browser starts from (the home folder and, on Windows, the
//! drives), and writing the file that remembers the page's token readable by the user only.

use anyhow::{Result, bail};
use std::path::{Path, PathBuf};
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

/// Replaces `path` with `bytes` through a temporary file beside it. On Linux the file is
/// readable and writable by the user only (mode 600); on Windows it takes the folder's access
/// rules, which under the user's profile are the user's, the administrators' and the system's.
pub fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".{}.tmp", std::process::id()));
    let tmp = PathBuf::from(name);
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let written = options
        .open(&tmp)
        .and_then(|mut f| f.write_all(bytes))
        .and_then(|()| std::fs::rename(&tmp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written
}
