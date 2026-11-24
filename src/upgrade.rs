//! `beacon upgrade` (decision 0053): installs the running build over the installed program in
//! one command, doing the steps docs/install.md used to list by hand. Run from the new build
//! (`target/release/beacon upgrade`), the one command a build under `target/` runs against the
//! user's own home (`home::resolve`, not `home::dir`). Everything after the copy runs through
//! the installed program, so the daemon starts from it.

use crate::settings::{self, Doc};
use crate::{client, desktop, home, registry};
use anyhow::{Context, Result, bail};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub struct Options {
    /// The program file to replace; default the one Claude Code's settings run, else
    /// `~/.cargo/bin/beacon`.
    pub to: Option<PathBuf>,
    /// The Claude Code configuration folder, as for `beacon init`.
    pub claude_dir: Option<PathBuf>,
    /// Print the steps without doing them.
    pub dry_run: bool,
}

pub fn run(opts: &Options) -> Result<()> {
    let own = std::env::current_exe()?;
    let home = home::resolve()?;
    let (target, why) = target(opts)?;
    if home::same_path(&target, &own) {
        bail!(
            "{} is this program itself; run upgrade from the new build (target/release/beacon \
             upgrade)",
            target.display()
        );
    }
    let dry = opts.dry_run;
    let before = target.is_file().then(|| version_of(&target));
    println!(
        "this build: beacon {} at {}",
        crate::cli::VERSION,
        own.display()
    );
    println!("installs into: {} ({why})", target.display());
    println!("installed: {}", installed(&before));
    println!("Beacon home: {}", home.display());
    if dry {
        println!("dry run: nothing is changed; the steps would be:");
    }

    // Read before anything starts the new build, which moves both files forward.
    let steps = crate::state::STEPS.len() as i64;
    let state = user_version(&home.join("state.db")).context("state.db")?;
    if let Some(v) = state.filter(|&v| v > steps) {
        bail!(
            "state.db is version {v}, newer than this build knows ({steps}); this build is older \
             than the one that last ran, and would refuse it: nothing installed"
        );
    }
    let index = user_version(&home.join("index.db")).unwrap_or(None);
    let reindex = index.filter(|&v| v != crate::store::SCHEMA_VERSION);

    if let Some(v) = state.filter(|&v| v < steps) {
        let dir = backup_dir(&home, v);
        let why = format!(
            "this build moves it from version {v} to {steps}, which older builds refuse; to go \
             back, stop the daemon and put the copy back as state.db, without state.db-wal and \
             state.db-shm"
        );
        if dry {
            println!("- copy state.db to {} ({why})", dir.display());
        } else {
            backup(&home, &dir)?;
            println!("copied state.db to {} ({why})", dir.display());
        }
    }

    if dry {
        match ping_pid(&home) {
            Some(pid) => println!("- stop the daemon (pid {pid})"),
            None => println!("- no daemon to stop (none is running)"),
        }
    } else {
        let (line, stopped) = client::stop(&home)?;
        println!("{line}");
        if !stopped {
            bail!("the daemon did not stop: nothing installed");
        }
    }

    let aside = desktop::KEEPS_OLD_PROGRAM && target.is_file();
    if desktop::KEEPS_OLD_PROGRAM {
        for old in desktop::old_programs(&target) {
            let name = old.display();
            if dry {
                println!("- delete {name} unless a process still runs it");
            } else if std::fs::remove_file(&old).is_ok() {
                println!("deleted {name}");
            } else {
                println!("kept {name}: a process still runs it");
            }
        }
    }
    let aside = aside.then(|| desktop::aside_name(&target));
    if dry {
        if aside.is_some() {
            println!(
                "- rename {} to {} ({}, {}, ... while that one still runs)",
                target.display(),
                desktop::old_name(&target, 1),
                desktop::old_name(&target, 2),
                desktop::old_name(&target, 3)
            );
        }
        println!("- copy this program to {}", target.display());
    } else {
        install(&own, &target, aside.as_deref())?;
        if let Some(a) = &aside {
            println!("moved the old program aside to {}", a.display());
        }
        println!("copied this program to {}", target.display());
        // A session that called a tool meanwhile may have started the old build again.
        if ping_pid(&home).is_some() {
            println!("{}", client::stop(&home)?.0);
        }
    }

    let installed_exe = target.display();
    let ui = crate::ui::remembered(&home).is_file();
    let mut doctor = vec!["doctor".to_string()];
    if let Some(d) = &opts.claude_dir {
        doctor.extend(["--claude-dir".to_string(), d.to_string_lossy().into_owned()]);
    }
    if dry {
        println!("- run {installed_exe} --version (its first start, which the antivirus scans)");
        if ui {
            println!(
                "- run {installed_exe} ui --no-open (the daemon and its page, at its address)"
            );
        }
        println!("- run {installed_exe} {}", doctor.join(" "));
    }
    let after = (!dry).then(|| version_of(&target));
    if !dry {
        if ui {
            println!("starting the daemon and its page:");
            if !run_shown(&target, &["ui", "--no-open"]) {
                println!(
                    "note: `beacon ui --no-open` failed; see {}",
                    home.join("daemon.log").display()
                );
            }
        }
        println!("beacon doctor:");
        if !run_shown(
            &target,
            &doctor.iter().map(String::as_str).collect::<Vec<_>>(),
        ) {
            println!("note: doctor named problems above; the new build is installed");
        }
    }

    if let Some(v) = reindex {
        let roots = listed_roots(&home);
        let why = format!(
            "the index format moves from {v} to {}",
            crate::store::SCHEMA_VERSION
        );
        if dry {
            println!(
                "- re-index the {} listed repos in the background ({why})",
                roots.len()
            );
        } else {
            reindex_in_background(&home, &roots, &why);
        }
    }
    if let Some(after) = after {
        println!("installed before: {}", installed(&before));
        println!("installed now: {}", installed(&Some(after)));
    }
    Ok(())
}

/// The program file to replace and why it was chosen.
fn target(opts: &Options) -> Result<(PathBuf, String)> {
    if let Some(to) = &opts.to {
        return Ok((std::path::absolute(to)?, "given with --to".to_string()));
    }
    let paths = settings::paths(opts.claude_dir.as_deref())?;
    if let Ok(doc) = Doc::load(&paths.mcp)
        && let Some(entry) = settings::mcp_server(&doc)
        && settings::runs_beacon(entry, &settings::MCP_ARGS)
        && let Some(exe) = absolute_program(entry)
    {
        let why = format!(
            "the program the MCP server `beacon` in {} runs",
            paths.mcp.display()
        );
        return Ok((exe, why));
    }
    if let Ok(doc) = Doc::load(&paths.settings) {
        for (event, args) in settings::HOOKS {
            if let Some((_, h)) = settings::beacon_hooks(&doc, event, &args).first()
                && let Some(exe) = absolute_program(h)
            {
                let why = format!(
                    "the program the {event} hook in {} runs",
                    paths.settings.display()
                );
                return Ok((exe, why));
            }
        }
    }
    let exe = home::user_dir()?
        .join(".cargo")
        .join("bin")
        .join(format!("beacon{}", std::env::consts::EXE_SUFFIX));
    Ok((
        exe,
        "Cargo's bin folder; Claude Code's settings name no Beacon".to_string(),
    ))
}

fn absolute_program(entry: &serde_json::Value) -> Option<PathBuf> {
    let exe = PathBuf::from(settings::program(entry)?.0);
    exe.is_absolute().then_some(exe)
}

fn installed(version: &Option<Option<String>>) -> String {
    match version {
        None => "nothing (no program at that path)".to_string(),
        Some(Some(v)) => v.clone(),
        Some(None) => "a build before 0.2.0 (it has no --version)".to_string(),
    }
}

/// What `<exe> --version` prints; `None` if it fails (builds before 0.2.0).
fn version_of(exe: &Path) -> Option<String> {
    let out = Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (out.status.success() && !text.is_empty()).then_some(text)
}

/// Runs `<exe> <args>` with its output shown; whether it succeeded.
fn run_shown(exe: &Path, args: &[&str]) -> bool {
    Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The running daemon's pid, without starting one.
fn ping_pid(home: &Path) -> Option<u64> {
    let mut c = client::Client::connect_existing(home).ok()??;
    c.call("ping", serde_json::Value::Null).ok()?["pid"].as_u64()
}

/// `PRAGMA user_version` of the SQLite file at `path`; `None` when there is none.
fn user_version(path: &Path) -> Result<Option<i64>> {
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(open(path)?.pragma_query_value(
        None,
        "user_version",
        |r| r.get(0),
    )?))
}

/// Opens an existing SQLite file to read it. Read-write, though nothing is written: a read-only
/// connection to a file in WAL mode leaves its `-wal` and `-shm` files behind, which the last
/// read-write connection to close removes.
fn open(path: &Path) -> Result<rusqlite::Connection> {
    let conn = rusqlite::Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .with_context(|| path.display().to_string())?;
    conn.busy_timeout(Duration::from_secs(5))?;
    Ok(conn)
}

/// `<home>/state-<version>-backup-<UTC date>`, or with `-2`, `-3`, ... when that exists.
fn backup_dir(home: &Path, version: i64) -> PathBuf {
    let date = &crate::report::iso(time::OffsetDateTime::now_utc())[..10];
    let base = format!("state-{version}-backup-{date}");
    (1..)
        .map(|n| match n {
            1 => home.join(&base),
            n => home.join(format!("{base}-{n}")),
        })
        .find(|p| !p.exists())
        .expect("a free name")
}

/// Copies `<home>/state.db` into `dir` as one file, consistent while hooks write to it
/// (`VACUUM INTO`, which keeps its `user_version`).
fn backup(home: &Path, dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    open(&home.join("state.db"))?
        .execute("VACUUM INTO ?1", [dir.join("state.db").to_string_lossy()])
        .context("cannot copy state.db")?;
    Ok(())
}

/// Moves the old program to `aside` (when given) and puts a copy of `own` at `target`, through
/// a temp file beside it renamed over it, so a kill never leaves half a program; on a failure
/// the old program is put back.
fn install(own: &Path, target: &Path, aside: Option<&Path>) -> Result<()> {
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    }
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(format!(".beacon-{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    std::fs::copy(own, &tmp).with_context(|| format!("cannot write {}", tmp.display()))?;
    if let Some(aside) = aside
        && let Err(e) = std::fs::rename(target, aside)
    {
        let _ = std::fs::remove_file(&tmp);
        return Err(e).with_context(|| format!("cannot rename {}", target.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, target) {
        let _ = std::fs::remove_file(&tmp);
        if let Some(aside) = aside {
            let _ = std::fs::rename(aside, target);
        }
        return Err(e).with_context(|| format!("cannot write {}", target.display()));
    }
    Ok(())
}

/// The main worktree of each listed repo that is not paused and still exists.
fn listed_roots(home: &Path) -> Vec<String> {
    let Ok(list) = registry::load(home) else {
        return Vec::new();
    };
    list.repos
        .iter()
        .filter(|e| !e.paused)
        .filter_map(|e| crate::repo::main_root(&e.path))
        .filter(|r| Path::new(r).is_dir())
        .collect()
}

/// Asks the new daemon to bring each of `roots` up to date on its background thread, without
/// waiting for it.
fn reindex_in_background(home: &Path, roots: &[String], why: &str) {
    if roots.is_empty() {
        println!("{why}: no listed repo to re-index; each index rebuilds on its first call");
        return;
    }
    let Ok(Some(mut c)) = client::Client::connect_existing(home) else {
        println!("{why}: no daemon is running, so each index rebuilds on its first call");
        return;
    };
    let mut queued = 0;
    for root in roots {
        match c.call("repo.sync", json!({"root": root, "later": true})) {
            Ok(_) => queued += 1,
            Err(e) => println!("note: cannot re-index {root}: {e:#}"),
        }
    }
    println!("{why}: started re-indexing {queued} listed repos in the background");
}
