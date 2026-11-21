//! Embeds the git commit the binary is built from as `BEACON_BUILD` (`beacon --version`,
//! `beacon status --json`); `unknown` when the source is not in a git checkout.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
}

fn main() {
    let build = git(&["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".to_string());
    println!("cargo:rustc-env=BEACON_BUILD={build}");
    // Run again when HEAD moves: its file, the branch it names, and the packed refs. Only files
    // that exist are named, since a missing one would run this script on every build.
    let mut watched = vec!["HEAD".to_string(), "packed-refs".to_string()];
    watched.extend(git(&["symbolic-ref", "-q", "HEAD"]));
    for name in watched {
        if let Some(path) = git(&["rev-parse", "--git-path", &name])
            && std::path::Path::new(&path).exists()
        {
            println!("cargo:rerun-if-changed={path}");
        }
    }
    if git(&["rev-parse", "--git-dir"]).is_none() {
        println!("cargo:rerun-if-changed=build.rs");
    }
}
