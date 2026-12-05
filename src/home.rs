use anyhow::{Result, anyhow, bail};
use std::path::{Component, Path, PathBuf};

/// Beacon's own state folder: `BEACON_HOME` if set, else `~/.beacon`. A `BEACON_HOME` that is
/// not an absolute path (`state`, or `D:state` on Windows) is an error: it would name a folder
/// inside whatever folder Beacon runs in, a repo it indexes included, and the daemon, which runs
/// in its home, would resolve it again to another folder. A development build is refused the
/// user's own home (`guard`).
pub fn dir() -> Result<PathBuf> {
    let dir = resolve()?;
    check(&dir)?;
    Ok(dir)
}

/// `dir` without the development-build guard: for `beacon upgrade`, the one command a build
/// under `target/` runs against the user's own home.
pub fn resolve() -> Result<PathBuf> {
    match std::env::var_os("BEACON_HOME") {
        Some(dir) if !dir.is_empty() => {
            let dir = PathBuf::from(dir);
            if !dir.is_absolute() {
                bail!("BEACON_HOME must be an absolute path: {}", dir.display());
            }
            Ok(dir)
        }
        _ => Ok(user_dir()?.join(".beacon")),
    }
}

/// The user's home folder: `BEACON_TEST_USER_HOME` when set (tests only, docs/development.md:
/// on Windows the system's answer does not follow `USERPROFILE`), else the system's.
pub fn user_dir() -> Result<PathBuf> {
    if let Some(dir) = std::env::var_os("BEACON_TEST_USER_HOME").filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    dirs::home_dir().ok_or_else(|| anyhow!("cannot find the home folder"))
}

/// Whether `home` is the user's own Beacon home, `~/.beacon`, whether `BEACON_HOME` is unset or
/// names that folder.
pub fn is_users(home: &Path) -> bool {
    user_dir().is_ok_and(|u| same_path(&u.join(".beacon"), home))
}

/// The guard against development builds (decision 0053): an error holding the one line to print
/// when the running program lies under a `target/debug` or `target/release` folder and the home
/// is the user's own. A home that does not resolve is left to the command.
pub fn guard() -> Result<()> {
    match resolve() {
        Ok(home) => check(&home),
        Err(_) => Ok(()),
    }
}

fn check(home: &Path) -> Result<()> {
    let Ok(exe) = std::env::current_exe() else {
        return Ok(());
    };
    if is_dev_build(&exe) && is_users(home) {
        bail!(
            "{} is a development build and would use your own Beacon home {}: set BEACON_HOME to \
             a scratch absolute path, or install this build with `{} upgrade`",
            exe.display(),
            home.display(),
            exe.display()
        );
    }
    Ok(())
}

/// Whether `exe` lies under a Cargo build folder: a `target` folder directly holding `debug` or
/// `release` among its parent folders.
pub fn is_dev_build(exe: &Path) -> bool {
    let names: Vec<&std::ffi::OsStr> = exe
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n),
            _ => None,
        })
        .collect();
    names.windows(2).any(|w| {
        let is =
            |n: &std::ffi::OsStr, s: &str| n.to_str().is_some_and(|n| n.eq_ignore_ascii_case(s));
        is(w[0], "target") && (is(w[1], "debug") || is(w[1], "release"))
    })
}

/// Whether two paths name the same file or folder: compared canonical when both exist, else by
/// their text without regard to separators or a trailing separator, and to case only where the
/// system ignores it (Windows).
pub fn same_path(a: &Path, b: &Path) -> bool {
    if let (Ok(a), Ok(b)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return a == b;
    }
    path_key(a) == path_key(b)
}

/// How a path is compared by its text: made absolute, with `/` (`slashed`), without a trailing
/// `/`, and in lower case where the system ignores case.
pub fn path_key(p: &Path) -> String {
    let p = std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf());
    let text = slashed(&p.to_string_lossy());
    let text = text.trim_end_matches('/');
    match crate::desktop::PATHS_IGNORE_CASE {
        true => text.to_lowercase(),
        false => text.to_string(),
    }
}

/// `text` with `/` for the system's `\` separator; unchanged where `\` is no separator but a
/// character a file name may hold (Linux).
pub fn slashed(text: &str) -> String {
    match std::path::MAIN_SEPARATOR {
        '\\' => text.replace('\\', "/"),
        _ => text.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_program_under_target_debug_or_release_is_a_development_build() {
        for dev in [
            "/work/beacon/target/release/beacon",
            "/work/beacon/target/debug/beacon",
            "/work/beacon/target/debug/deps/cli-0123",
            "/work/beacon/target/debug/examples/daemon_client",
            "/tmp/run.x/target/release/beacon",
            "/work/beacon/Target/Release/beacon",
        ] {
            assert!(is_dev_build(Path::new(dev)), "{dev}");
        }
        if cfg!(windows) {
            assert!(is_dev_build(Path::new(
                "C:\\work\\beacon\\target\\release\\beacon.exe"
            )));
            assert!(!is_dev_build(Path::new(
                "C:\\Users\\u\\.cargo\\bin\\beacon.exe"
            )));
        }
        for installed in [
            "/home/u/.cargo/bin/beacon",
            "/work/target/beacon",
            "/work/release/target/beacon",
            "/work/targets/release/beacon",
            "/work/beacon/target/release",
        ] {
            assert!(!is_dev_build(Path::new(installed)), "{installed}");
        }
    }

    /// G8: two files whose names differ only in case are two files where the system tells case
    /// apart, whether they exist or not.
    #[test]
    fn paths_that_differ_in_case_are_the_same_only_where_case_is_ignored() {
        let dir = std::env::temp_dir().join(format!("beacon-home-case-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (upper, lower) = (dir.join("Beacon"), dir.join("beacon"));
        assert_eq!(same_path(&upper, &lower), crate::desktop::PATHS_IGNORE_CASE);
        std::fs::write(&lower, "a").unwrap();
        if !crate::desktop::PATHS_IGNORE_CASE {
            std::fs::write(&upper, "b").unwrap();
        }
        assert_eq!(same_path(&upper, &lower), crate::desktop::PATHS_IGNORE_CASE);
        assert!(same_path(&lower, &dir.join(".").join("beacon")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 40 (decision 0077): on Linux `\` is a character of a folder's name, not a
    /// separator, so `slashed` and `path_key` keep it, and case still tells paths apart.
    #[cfg(not(windows))]
    #[test]
    fn a_backslash_in_a_linux_name_is_kept() {
        assert_eq!(slashed("/home/u/a\\b/projects"), "/home/u/a\\b/projects");
        assert_eq!(
            path_key(Path::new("/home/u/a\\b/Projects/")),
            "/home/u/a\\b/Projects"
        );
        assert_ne!(
            path_key(Path::new("/home/u/a\\b/projects")),
            path_key(Path::new("/home/u/a/b/projects"))
        );
        assert_ne!(
            path_key(Path::new("/home/u/.claude/projects")),
            path_key(Path::new("/home/u/.Claude/projects"))
        );
    }

    /// Audit 40 (decision 0077): on Windows `\` is a separator, so `slashed` makes it `/`, and
    /// `path_key` also folds case and drops a trailing separator: every spelling of one folder
    /// gets one key.
    #[cfg(windows)]
    #[test]
    fn a_windows_path_key_has_slashes_and_lower_case() {
        assert_eq!(
            slashed("C:\\Users\\U\\.claude/projects"),
            "C:/Users/U/.claude/projects"
        );
        let key = "c:/users/u/.claude/projects";
        for spelling in [
            "C:\\Users\\U\\.claude\\projects",
            "C:\\USERS\\u\\.Claude\\Projects\\",
            "c:/users/u/.claude/projects/",
            "C:/Users/U/.claude\\projects",
        ] {
            assert_eq!(path_key(Path::new(spelling)), key, "{spelling}");
        }
        assert_ne!(path_key(Path::new("C:\\Users\\U\\.claude\\project")), key);
    }
}
