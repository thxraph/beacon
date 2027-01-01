//! `beacon upgrade` (decision 0053): installs the running build over the installed program in
//! one command, doing the steps docs/install.md used to list by hand. Run from the new build
//! (`target/release/beacon upgrade`), the one command a build under `target/` runs against the
//! user's own home (`home::resolve`, not `home::dir`), and only that home. Everything after the
//! copy runs through the installed program, so the daemon starts from it.

use crate::settings::{self, Doc};
use crate::{client, home, registry};
use anyhow::{Context, Result, anyhow, bail};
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
    // The installed program serves the user's own home: upgrading it from a shell whose
    // `BEACON_HOME` names another one would check, back up and stop the wrong home.
    if !home::is_users(&home) {
        let users = home::user_dir()?.join(".beacon");
        bail!(
            "BEACON_HOME names {}, not your own Beacon home {}, which the installed program uses: \
             run upgrade without BEACON_HOME (or with it naming that folder); nothing installed",
            home.display(),
            users.display()
        );
    }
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
    let reindex = match index {
        Some(v) if v != crate::store::SCHEMA_VERSION => Some(format!(
            "the index format moves from {v} to {}",
            crate::store::SCHEMA_VERSION
        )),
        Some(_) => changed_languages(&home.join("index.db")),
        None => None,
    };

    let mut backed_up = None;
    if let Some(v) = state.filter(|&v| v < steps) {
        let dir = backup_dir(&home, v);
        let why = format!(
            "this build moves it from version {v} to {steps}, which older builds refuse; to go \
             back, put the old program back, stop the daemon, then put this copy in as state.db \
             without state.db-wal and state.db-shm (docs/upgrading.md)"
        );
        if dry {
            println!("- copy state.db to {} ({why})", dir.display());
        } else {
            backup(&home, &dir)?;
            println!("copied state.db to {} ({why})", dir.display());
            backed_up = Some(dir);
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

    // Earlier programs moved aside go first; on Windows one a process still runs cannot be
    // deleted, and is kept.
    for old in old_programs(&target) {
        let name = old.display();
        if dry {
            println!("- delete {name} unless a process still runs it");
        } else if std::fs::remove_file(&old).is_ok() {
            println!("deleted {name}");
        } else {
            println!("kept {name}: a process still runs it");
        }
    }
    let aside = target.is_file().then(|| aside_name(&target));
    if dry {
        if aside.is_some() {
            println!(
                "- rename {} to {} ({}, {}, ... while that one still runs)",
                target.display(),
                old_name(&target, 1),
                old_name(&target, 2),
                old_name(&target, 3)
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
        add_hooks(opts, &target, &before, true);
        name_failure_hook(opts);
        println!("- run {installed_exe} {}", doctor.join(" "));
    }
    let after = match dry {
        true => None,
        false => match run_version(&target) {
            Ok(v) => Some(v),
            Err(e) => {
                let undo = Undo {
                    target: &target,
                    aside: aside.as_deref(),
                    ui,
                    before: &before,
                    backed_up,
                };
                return Err(undo.roll_back(e));
            }
        },
    };
    if !dry {
        add_hooks(opts, &target, &before, false);
        name_failure_hook(opts);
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

    if let Some(why) = reindex {
        let roots = listed_roots(&home);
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
        println!("installed now: {after}");
    }
    Ok(())
}

/// The first version with the stop hook (decision 0084): `upgrade` from an older one adds its
/// entries.
pub const STOP_HOOKS_SINCE: (u64, u64, u64) = (0, 3, 3);

/// The version `--version` printed (`beacon 0.3.2 (abc1234)`), as numbers.
pub fn version_numbers(printed: &str) -> Option<(u64, u64, u64)> {
    printed.split_whitespace().find_map(|w| {
        let mut n = w.split('.').map(|p| p.parse::<u64>().ok());
        match (n.next()??, n.next()??, n.next()??, n.next()) {
            (a, b, c, None) => Some((a, b, c)),
            _ => None,
        }
    })
}

/// When the program replaced (`before`, what its `--version` printed) is older than the stop
/// hook, adds the stop hook's entries to Claude Code's settings, running `exe`, if they hold any
/// of Beacon's hooks (`settings::add_stop_hooks`); never another hook (one the user removed
/// stays removed), never a change to one that is there, nothing for settings without Beacon's
/// hooks, and nothing when the old version is unknown (`beacon init` adds them). Only after the
/// installed program ran. A failure is a note: the program is installed.
fn add_hooks(opts: &Options, exe: &Path, before: &Option<Option<String>>, dry: bool) {
    let older = before
        .as_ref()
        .and_then(|v| v.as_deref())
        .and_then(version_numbers)
        .is_some_and(|v| v < STOP_HOOKS_SINCE);
    if !older {
        return;
    }
    let added = settings::paths(opts.claude_dir.as_deref()).and_then(|paths| {
        let mut doc = Doc::load(&paths.settings)?;
        let lines = settings::add_stop_hooks(&mut doc, &exe.to_string_lossy())?;
        if !dry && !lines.is_empty() {
            doc.save()?;
        }
        Ok((paths.settings, lines))
    });
    match added {
        Ok((file, lines)) => {
            for l in lines {
                match dry {
                    true => println!("- {l} in {}", file.display()),
                    false => println!("{} in {}", l.replacen("add ", "added ", 1), file.display()),
                }
            }
        }
        Err(e) => println!("note: Beacon's new hooks were not added ({e:#}); run beacon init"),
    }
}

/// Decision 0085: only `init` writes the hook for failed commands, since it is the user's
/// settings file; `upgrade` says when it is missing.
fn name_failure_hook(opts: &Options) {
    let doc =
        settings::paths(opts.claude_dir.as_deref()).and_then(|paths| Doc::load(&paths.settings));
    if let Some(note) = doc.ok().and_then(|d| settings::failure_hook_note(&d)) {
        println!("note: {note}");
    }
}

/// The program file to replace and why it was chosen: `--to`, checked; else the program
/// Claude Code's settings run; else Cargo's bin folder when they name no Beacon. Settings that
/// do not parse, or name Beacon by a command that is not an absolute path, are refused: the
/// program the sessions run cannot be told, and installing elsewhere would leave them on the
/// old build behind a daemon of another file.
fn target(opts: &Options) -> Result<(PathBuf, String)> {
    if let Some(to) = &opts.to {
        let to = std::path::absolute(to)?;
        check_to(&to)?;
        return Ok((to, "given with --to".to_string()));
    }
    let paths = settings::paths(opts.claude_dir.as_deref())?;
    let mcp = load(&paths.mcp)?;
    if let Some(entry) = settings::mcp_server(&mcp)
        && settings::runs_beacon(entry, &settings::MCP_ARGS)
    {
        let why = format!(
            "the program the MCP server `beacon` in {} runs",
            paths.mcp.display()
        );
        return Ok((absolute_program(entry, &why)?, why));
    }
    let hooks = load(&paths.settings)?;
    for (event, args) in settings::HOOKS {
        if let Some((_, h)) = settings::beacon_hooks(&hooks, event, &args).first() {
            let why = format!(
                "the program the {event} hook in {} runs",
                paths.settings.display()
            );
            return Ok((absolute_program(h, &why)?, why));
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

/// `--to` names a file called `beacon` (or `beacon.exe`) in an existing folder.
fn check_to(to: &Path) -> Result<()> {
    if to.is_dir() {
        bail!("--to {} is a folder; name the program file", to.display());
    }
    if !to.parent().is_some_and(Path::is_dir) {
        bail!(
            "--to {}: its folder does not exist; nothing installed",
            to.display()
        );
    }
    if !settings::is_beacon_program(&to.to_string_lossy()) {
        bail!(
            "--to {} is not named beacon{}: upgrade replaces only a Beacon program",
            to.display(),
            std::env::consts::EXE_SUFFIX
        );
    }
    Ok(())
}

/// One settings file: empty when it does not exist; refused when it does not parse.
fn load(file: &Path) -> Result<Doc> {
    Doc::load(file).map_err(|e| {
        anyhow!(
            "{} cannot be read ({e:#}), so the program Claude Code runs cannot be told: name it \
             with --to; nothing installed",
            file.display()
        )
    })
}

fn absolute_program(entry: &serde_json::Value, why: &str) -> Result<PathBuf> {
    let command = settings::program(entry).map(|p| p.0).unwrap_or_default();
    let exe = PathBuf::from(&command);
    if !exe.is_absolute() {
        bail!(
            "{why} as `{command}`, not by an absolute path, so which file it is cannot be told: \
             name it with --to; nothing installed"
        );
    }
    Ok(exe)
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
    run_version(exe).ok()
}

/// What `<exe> --version` prints, or why it did not run.
fn run_version(exe: &Path) -> Result<String> {
    let out = Command::new(exe)
        .arg("--version")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("{} does not start", exe.display()))?;
    let text = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !out.status.success() || text.is_empty() {
        bail!(
            "`{} --version` failed ({}): {}",
            exe.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(text)
}

/// What `roll_back` needs to undo an upgrade whose installed program does not run.
struct Undo<'a> {
    target: &'a Path,
    /// Where the old program was moved; `None` when there was none.
    aside: Option<&'a Path>,
    /// Whether the page was on (`ui.json`), so the old daemon is started with it.
    ui: bool,
    /// What `--version` of the old program said before the upgrade.
    before: &'a Option<Option<String>>,
    /// The `state.db` copy the upgrade made, if any.
    backed_up: Option<PathBuf>,
}

impl Undo<'_> {
    /// Puts the old program back and starts it again (its daemon and page, when the page was
    /// on), or removes the new one when there was none; the error saying what happened and what
    /// is installed now. Whether the old program runs is what `--version` said before the
    /// upgrade: a build before 0.2.0 has none and still runs.
    fn roll_back(self, e: anyhow::Error) -> anyhow::Error {
        let target = self.target;
        let now = match self.aside {
            Some(a) => match put_back(target, a) {
                Ok(()) => {
                    let started = self.ui && {
                        println!("starting the old program's daemon and page:");
                        run_shown(target, &["ui", "--no-open"])
                    };
                    let daemon = match started {
                        true => "its daemon and page are running again",
                        false => "the daemon is stopped and starts again on the next call",
                    };
                    format!(
                        "the old program is back at {}; {daemon}; installed now: {}",
                        target.display(),
                        installed(self.before)
                    )
                }
                Err(line) => line,
            },
            None => match std::fs::remove_file(target) {
                Ok(()) => {
                    "there was no program there before, and the new one is removed".to_string()
                }
                Err(r) => format!("there was no program there before; remove the new one ({r})"),
            },
        };
        let state = match self.backed_up {
            Some(dir) => format!(
                "; the new build never opened state.db (its copy is in {})",
                dir.display()
            ),
            None => String::new(),
        };
        anyhow!(
            "the new program does not run ({e:#}): the upgrade is undone. {now}{state}. Check what \
             stops it (an antivirus quarantine, a copy cut short) and run upgrade again"
        )
    }
}

/// Renames the old program at `aside` back to `target`; when that fails, the line naming where
/// it is and the command that puts it back. When `target` still holds the new program (the
/// rollback), the command must replace it, which a plain `mv` in PowerShell refuses.
fn put_back(target: &Path, aside: &Path) -> Result<(), String> {
    let Err(e) = std::fs::rename(aside, target) else {
        return Ok(());
    };
    Err(match target.exists() {
        true => format!(
            "the old program could not be put back ({e}): it is at {}, and the new one, which \
             does not run, is still at {}; put the old one back over it with `{}`",
            aside.display(),
            target.display(),
            crate::desktop::replace_command(aside, target)
        ),
        false => format!(
            "the old program could not be put back ({e}): it is at {a}; put it back with \
             `mv \"{a}\" \"{t}\"` (PowerShell or a POSIX shell)",
            a = aside.display(),
            t = target.display()
        ),
    })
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

/// `PRAGMA user_version` of the SQLite file at `path`; `None` when there is none. Without a
/// `-wal` file beside it every commit is in the file itself, so the version is read from its
/// header (offset 60, big-endian) and SQLite is not opened: opening it would create `-wal` and
/// `-shm` side files, which a scanner holding them at close can leave behind (a dry run must
/// change nothing). With one, a writer may have committed there, so SQLite reads it.
fn user_version(path: &Path) -> Result<Option<i64>> {
    if !path.is_file() {
        return Ok(None);
    }
    let mut wal = path.as_os_str().to_owned();
    wal.push("-wal");
    if !Path::new(&wal).exists() {
        let mut header = [0u8; 64];
        let mut file = std::fs::File::open(path).with_context(|| path.display().to_string())?;
        std::io::Read::read_exact(&mut file, &mut header)
            .with_context(|| format!("{} is no SQLite file", path.display()))?;
        if !header.starts_with(b"SQLite format 3\0") {
            bail!("{} is no SQLite file", path.display());
        }
        let v = i32::from_be_bytes(header[60..64].try_into().expect("4 bytes"));
        return Ok(Some(i64::from(v)));
    }
    Ok(Some(open(path)?.pragma_query_value(
        None,
        "user_version",
        |r| r.get(0),
    )?))
}

/// The languages whose index format this build changes, said as the reason to re-index (only
/// their contents are, decision 0067); `None` when there is none, or the index cannot be read.
fn changed_languages(index: &Path) -> Option<String> {
    let changed = crate::store::stale_languages(&open(index).ok()?).ok()?;
    let said: Vec<String> = changed
        .iter()
        .map(|(l, old)| {
            let old = old.map_or("none".to_string(), |v| v.to_string());
            format!(
                "the index format of {} moves from {old} to {}",
                l.name, l.format
            )
        })
        .collect();
    (!said.is_empty()).then(|| said.join("; "))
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
/// a temp file beside it renamed over it, so a kill never leaves half a program. Windows cannot
/// replace or delete a program a process runs (open sessions run `beacon serve --mcp` from it)
/// but can rename it; on Linux the rename keeps the old program for a rollback, and running
/// processes keep theirs either way. On a failure the temp file is removed and the old program
/// put back, and the error says where things stand.
fn install(own: &Path, target: &Path, aside: Option<&Path>) -> Result<()> {
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
    }
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(format!(".beacon-{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    // Tests only (docs/development.md): a copy that is no program, to check the rollback.
    let copied = match std::env::var_os("BEACON_TEST_BROKEN_COPY") {
        Some(_) => std::fs::write(&tmp, b"not a program"),
        None => std::fs::copy(own, &tmp).map(drop),
    };
    let kept = match aside {
        Some(_) => ", the old program is in place",
        None => "",
    };
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&tmp);
        bail!(
            "cannot write {} ({e}); nothing installed{kept}",
            tmp.display()
        );
    }
    if let Some(aside) = aside
        && let Err(e) = std::fs::rename(target, aside)
    {
        let _ = std::fs::remove_file(&tmp);
        bail!(
            "cannot move {} aside to {} ({e}); nothing installed, the old program is in place",
            target.display(),
            aside.display()
        );
    }
    finish(&tmp, target, aside)
}

/// Renames the copy `tmp` over `target`; on a failure removes it and puts the old program back
/// from `aside`, saying where things stand.
fn finish(tmp: &Path, target: &Path, aside: Option<&Path>) -> Result<()> {
    let Err(e) = std::fs::rename(tmp, target) else {
        return Ok(());
    };
    let _ = std::fs::remove_file(tmp);
    let now = match aside.map(|a| put_back(target, a)) {
        None => "nothing installed".to_string(),
        Some(Ok(())) => format!(
            "nothing installed; the old program is back at {}; the daemon is stopped and starts \
             again on the next call",
            target.display()
        ),
        Some(Err(line)) => format!("nothing installed; {line}"),
    };
    bail!("cannot write {} ({e}); {now}", target.display())
}

/// The name the program at `target` gets when it is moved aside: the first of
/// `<stem>.old.<ext>`, `<stem>.old2.<ext>`, ... (`beacon.old.exe`, `beacon.old` on Linux) that
/// does not exist.
pub fn aside_name(target: &Path) -> PathBuf {
    (1..)
        .map(|n| target.with_file_name(old_name(target, n)))
        .find(|p| std::fs::symlink_metadata(p).is_err())
        .expect("a free name")
}

/// The programs earlier upgrades moved aside beside `target` (`beacon.old*.exe`), by name.
pub fn old_programs(target: &Path) -> Vec<PathBuf> {
    let Some(dir) = target.parent() else {
        return Vec::new();
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let (head, tail) = old_parts(target);
    let mut out: Vec<PathBuf> = entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            let name = e.file_name().to_string_lossy().to_lowercase();
            name.strip_prefix(&head)
                .and_then(|rest| rest.strip_suffix(&tail))
                .is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
        })
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// `<stem>.old<n>.<ext>`, without the `1`.
pub fn old_name(target: &Path, n: u32) -> String {
    let (head, tail) = old_parts(target);
    match n {
        1 => format!("{head}{tail}"),
        n => format!("{head}{n}{tail}"),
    }
}

/// `<stem>.old` and `.<ext>` (empty without one) of a program moved aside, in lower case.
fn old_parts(target: &Path) -> (String, String) {
    let stem = target.file_stem().unwrap_or_default().to_string_lossy();
    let tail = target
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    (format!("{stem}.old").to_lowercase(), tail.to_lowercase())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_numbers_from_the_printed_version() {
        assert_eq!(version_numbers("beacon 0.3.2 (abc1234)"), Some((0, 3, 2)));
        assert_eq!(version_numbers("beacon 1.10.0"), Some((1, 10, 0)));
        assert_eq!(version_numbers("beacon 0.3 (x)"), None);
        assert!(version_numbers("beacon 0.3.2 (x)").unwrap() < STOP_HOOKS_SINCE);
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("beacon-upgrade-unit-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// The names in `dir`, sorted.
    fn names(dir: &Path) -> Vec<String> {
        let mut out: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        out.sort();
        out
    }

    /// G6 and H5: a failed install leaves no temp file, the old program untouched, and says
    /// what is in place: the old program only when there is one. The second case fails after
    /// the temp file was written (the target is a folder the copy cannot be renamed over).
    #[test]
    fn a_failed_install_leaves_no_temp_file_and_says_what_is_in_place() {
        let dir = scratch("copy");
        let target = dir.join("beacon");
        std::fs::write(&target, "old").unwrap();
        let e = install(&dir.join("missing"), &target, Some(&dir.join("beacon.old")))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("nothing installed, the old program is in place"),
            "{e}"
        );
        assert_eq!(names(&dir), ["beacon"]);
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        let _ = std::fs::remove_dir_all(&dir);

        let dir = scratch("tmp");
        let source = dir.join("new");
        std::fs::write(&source, "new").unwrap();
        let target = dir.join("beacon");
        std::fs::create_dir_all(target.join("inside")).unwrap();
        let e = install(&source, &target, None).unwrap_err().to_string();
        assert!(e.contains("nothing installed"), "{e}");
        assert!(!e.contains("old program"), "{e}");
        assert_eq!(names(&dir), ["beacon", "new"]);
        assert!(target.join("inside").is_dir());

        // No old program and nothing to copy: nothing is said about an old program.
        let e = install(&dir.join("missing"), &dir.join("fresh"), None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("nothing installed"), "{e}");
        assert!(!e.contains("old program"), "{e}");
        assert_eq!(names(&dir), ["beacon", "new"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// H2: on the rollback the broken new program is still at the target, so the line says so
    /// and gives a command that replaces it (a plain `mv` in PowerShell refuses).
    #[test]
    fn a_failed_put_back_over_the_new_program_says_it_is_there_and_how_to_replace_it() {
        let dir = scratch("put_back");
        let (target, aside) = (dir.join("beacon"), dir.join("beacon.old"));
        std::fs::write(&target, "broken").unwrap();
        let line = put_back(&target, &aside).unwrap_err();
        assert!(
            line.contains(&format!(
                "the new one, which does not run, is still at {}",
                target.display()
            )),
            "{line}"
        );
        assert!(
            line.contains(&crate::desktop::replace_command(&aside, &target)),
            "{line}"
        );
        let want = match cfg!(windows) {
            true => "Move-Item -Force",
            false => "mv -f",
        };
        assert!(line.contains(want), "{line}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G6: when the copy cannot take the program's name, the old program is put back; when
    /// that fails too, the error names where it is and the command that puts it back.
    #[test]
    fn a_failed_rename_puts_the_old_program_back_or_says_where_it_is() {
        let dir = scratch("rename");
        let (target, aside) = (dir.join("beacon"), dir.join("beacon.old"));
        std::fs::write(&aside, "old").unwrap();
        // The copy is gone, so its rename fails.
        let e = finish(&dir.join("gone.tmp"), &target, Some(&aside))
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("nothing installed; the old program is back at"),
            "{e}"
        );
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        // Now the old program is not where it was put either.
        let elsewhere = dir.join("beacon.old2");
        let e = finish(&dir.join("gone.tmp"), &dir.join("other"), Some(&elsewhere))
            .unwrap_err()
            .to_string();
        assert!(e.contains("the old program could not be put back"), "{e}");
        assert!(
            e.contains(&format!(
                "mv \"{}\" \"{}\"",
                elsewhere.display(),
                dir.join("other").display()
            )),
            "{e}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
