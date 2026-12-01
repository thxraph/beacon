//! Embeds the git commit the binary is built from as `BEACON_BUILD` (`beacon --version`,
//! `beacon status --json`); `unknown` when the source is not in a git checkout.

use std::process::Command;

/// `git <args>`'s output, trimmed; `None` when it fails or prints nothing. Public, as `watched`,
/// for `tests/it/cli.rs`.
pub fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn main() {
    let build = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=BEACON_BUILD={build}");
    for path in watched() {
        println!("cargo:rerun-if-changed={path}");
    }
    if git(&["rev-parse", "--git-dir"]).is_none() {
        println!("cargo:rerun-if-changed=build.rs");
    }
}

/// The files whose change may mean HEAD moved: its file, the branch it names, the packed refs,
/// and the reflogs of HEAD and of that branch, which git appends to on every commit, checkout,
/// reset and merge even once the branch lives only in the packed refs (tenth audit J1). Only
/// files that exist are named, since a missing one would run this script on every build.
pub fn watched() -> Vec<String> {
    let mut names = vec![
        "HEAD".to_string(),
        "packed-refs".to_string(),
        "logs/HEAD".to_string(),
    ];
    if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
        names.push(format!("logs/{branch}"));
        names.push(branch);
    }
    names
        .iter()
        .filter_map(|name| git(&["rev-parse", "--git-path", name]))
        .filter(|path| std::path::Path::new(path).exists())
        .collect()
}
