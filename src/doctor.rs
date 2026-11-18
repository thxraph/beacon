//! `beacon doctor`: one line per check of the Beacon home, the daemon, the grammars, the repo's
//! index and profile, Beacon's entries in Claude Code's user settings and its optional section
//! in the user's CLAUDE.md. Changes nothing
//! (apart from starting the daemon). See docs/architecture.md#init-and-doctor.

use crate::claude_md::{self, State};
use crate::daemon::ExeStamp;
use crate::settings::{self, Doc, POST_ARGS, PRE_ARGS, SESSION_ARGS};
use anyhow::Result;
use std::path::Path;

struct Report {
    problems: usize,
}

impl Report {
    fn ok(&self, what: impl std::fmt::Display) {
        println!("ok  {what}");
    }

    /// A line about something optional: never a problem.
    fn note(&self, what: impl std::fmt::Display) {
        println!("note: {what}");
    }

    fn problem(&mut self, what: impl std::fmt::Display, fix: impl std::fmt::Display) {
        self.problems += 1;
        println!("PROBLEM  {what}: {fix}");
    }
}

/// Runs every check; returns whether all passed.
pub fn run(claude_dir: Option<&Path>) -> Result<bool> {
    let mut r = Report { problems: 0 };
    let home = crate::home::dir()?;
    let home_ok = check_home(&mut r, &home);
    if home_ok {
        check_daemon(&mut r, &home);
        check_page(&r, &home);
    }
    check_grammars(&mut r);
    let cwd = std::env::current_dir()?;
    match crate::git::discover(&cwd) {
        Ok(c) if home_ok => check_repo(&mut r, &home, &c),
        Ok(_) => println!("skipped the repo checks: the Beacon home is not usable"),
        Err(_) => println!("skipped the repo checks: not inside a git worktree"),
    }
    let paths = settings::paths(claude_dir)?;
    check_mcp(&mut r, &paths.mcp);
    check_hooks(&mut r, &paths.settings);
    check_claude_md(&r, &claude_md::file(&paths.dir));
    Ok(r.problems == 0)
}

/// Beacon's section in the user's CLAUDE.md is optional (decision 0042), so no state of it is a
/// problem.
fn check_claude_md(r: &Report, file: &Path) {
    let d = file.display();
    match claude_md::check(file) {
        Ok(State::Current) => r.ok(format!("Beacon's section in {d} is current")),
        Ok(State::Older) => r.note(format!(
            "Beacon's section in {d} is older than this build's text: run beacon init to update it"
        )),
        Ok(State::HandWritten) => r.note(format!(
            "{d} has a section headed like Beacon's without Beacon's markers; beacon init offers \
             to replace it with the marked one, or to add the marked one at the end when it \
             holds text that is not Beacon's"
        )),
        Ok(State::Absent) => r.note(format!(
            "no Beacon section in {d} (optional; beacon init offers it)"
        )),
        Err(e) => r.note(format!("cannot check Beacon's section in {d}: {e:#}")),
    }
}

fn check_home(r: &mut Report, home: &Path) -> bool {
    if !home.is_dir() {
        r.problem(
            format!("Beacon home {} does not exist", home.display()),
            "run beacon init",
        );
        return false;
    }
    let probe = home.join(".doctor-probe");
    let writable = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    if !writable {
        r.problem(
            format!("Beacon home {} is not writable", home.display()),
            "fix its permissions",
        );
        return false;
    }
    r.ok(format!("Beacon home {} is writable", home.display()));
    let db = home.join("state.db");
    let opened = crate::state::State::open_read_only(&db).and_then(|s| match s {
        Some(s) => Ok(Some(s.conn().pragma_query_value(
            None,
            "user_version",
            |row| row.get::<_, i64>(0),
        )?)),
        None => Ok(None),
    });
    match opened {
        Ok(Some(v)) => r.ok(format!("state.db opens (version {v})")),
        Ok(None) => r.ok("state.db not created yet (the first call creates it)"),
        Err(e) => r.problem(
            format!("state.db does not open ({e:#})"),
            "move it aside; the notes and ledger in it are lost",
        ),
    }
    true
}

fn check_daemon(r: &mut Report, home: &Path) {
    let ping = crate::client::Client::connect(home)
        .and_then(|mut c| c.call("ping", serde_json::Value::Null));
    match ping {
        Err(e) => r.problem(
            format!("the daemon does not answer ({e:#})"),
            "see <home>/daemon.log, then run beacon daemon --stop",
        ),
        Ok(p) => {
            let theirs: Option<ExeStamp> = serde_json::from_value(p["exe_stamp"].clone()).ok();
            if theirs.is_some() && theirs == ExeStamp::current().ok() {
                r.ok(format!(
                    "the daemon answers (pid {}) and runs this build",
                    p["pid"]
                ));
            } else {
                r.problem(
                    "the daemon runs another build",
                    "run beacon daemon --stop; the next call starts this one",
                );
            }
        }
    }
}

/// Whether the page answers on the machine's LAN address, and on Windows whether the firewall
/// rule docs/ui.md gives allows its port. Other computers cannot be tried from here, so none of
/// it is a problem: the LAN is optional (decision 0043).
fn check_page(r: &Report, home: &Path) {
    let Some(port) = crate::ui::remembered_port(home) else {
        r.note("the page is not served (beacon ui starts it)");
        return;
    };
    let Some(ip) = crate::ui::lan_address() else {
        r.note("this machine has no LAN address: the page is reachable from this machine only");
        return;
    };
    let addr = format!("http://{ip}:{port}/");
    let wait = std::time::Duration::from_secs(2);
    if std::net::TcpStream::connect_timeout(&(ip, port).into(), wait).is_err() {
        r.note(format!("the page does not answer on {addr} (yet)"));
        return;
    }
    let rule = crate::ui::FIREWALL_RULE;
    let names_port = |text: &str| {
        text.split(|c: char| !c.is_ascii_digit())
            .any(|t| t == port.to_string())
    };
    r.note(match crate::desktop::firewall_rule(rule) {
        Ok(Some(text)) if names_port(&text) => format!(
            "the page answers on {addr}, read-only for other computers; the firewall rule \
             {rule:?} allows its port, so they get in unless another rule blocks Beacon"
        ),
        Ok(Some(_)) => format!(
            "the page answers on {addr} from this machine, but the firewall rule {rule:?} is not \
             for port {port}: other computers are probably blocked; docs/ui.md has the commands"
        ),
        Ok(None) => format!(
            "the page answers on {addr} from this machine, but Windows Defender Firewall has no \
             rule {rule:?}: other computers are probably dropped; docs/ui.md has the command to \
             run as administrator"
        ),
        Err(_) => format!(
            "the page answers on {addr} from this machine, read-only for other computers; \
             whether a firewall lets them in cannot be told from here"
        ),
    });
}

fn check_grammars(r: &mut Report) {
    let mut ex = crate::index::Extractor::default();
    for (name, path, src) in [
        (
            "TypeScript",
            "doctor.ts",
            "export function probe(): number { return 1; }\n",
        ),
        (
            "TSX",
            "doctor.tsx",
            "export function Probe() { return <div />; }\n",
        ),
        ("Rust", "doctor.rs", "pub fn probe() -> u32 {\n    1\n}\n"),
        ("Python", "doctor.py", "def probe():\n    return 1\n"),
        (
            "PHP",
            "doctor.php",
            "<?php\nfunction probe() {\n    return 1;\n}\n",
        ),
        ("Shell", "doctor.sh", "probe() {\n  echo 1\n}\n"),
        ("SQL", "doctor.sql", "CREATE TABLE probe (id integer);\n"),
    ] {
        let found = ex
            .extract(path, src.as_bytes())
            .symbols
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case("probe"));
        if found {
            r.ok(format!("the {name} grammar parses"));
        } else {
            r.problem(
                format!("the {name} grammar found nothing in a sample"),
                "rebuild Beacon",
            );
        }
    }
}

fn check_repo(r: &mut Report, home: &Path, c: &crate::git::Checkout) {
    match crate::registry::load(home) {
        Ok(list) => {
            let name = crate::repo::name(home, c);
            match crate::registry::refusal(&list, &c.common_dir, &name) {
                Some(line) => println!("note: {line}"),
                None => r.ok(format!(
                    "repo state: {}",
                    crate::repo::state_line(&list, &c.common_dir)
                )),
            }
        }
        Err(e) => r.problem(
            format!("the repo list does not parse ({e:#})"),
            "fix that file",
        ),
    }
    // `status` answers from the store without refreshing it.
    let status = crate::client::Client::connect(home)
        .and_then(|mut client| client.call("status", serde_json::json!({"cwd": c.root.as_str()})));
    let status = match status {
        Ok(v) => v.as_str().unwrap_or_default().to_string(),
        Err(e) => {
            r.problem(
                format!("the daemon cannot answer for {} ({e:#})", c.root),
                "fix the error above",
            );
            return;
        }
    };
    let line = |key: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .map(str::to_string)
    };
    if status.contains("never synced") {
        r.problem(format!("{} was never indexed", c.root), "run beacon index");
    } else {
        let pending = line("blobs: ")
            .and_then(|b| {
                b.split(", ")
                    .find_map(|p| p.strip_suffix(" not yet indexed").map(str::to_string))
            })
            .unwrap_or_else(|| "?".to_string());
        r.ok(format!(
            "{} is indexed; {pending} contents not yet indexed",
            c.root
        ));
        for l in status.lines().filter(|l| l.starts_with("left out ")) {
            println!("note: {l}");
        }
    }
    let loaded = match crate::profile::find(home, c) {
        Ok(Some(l)) => l,
        Ok(None) => {
            r.problem("no profile", "run beacon init");
            return;
        }
        Err(e) => {
            r.problem(format!("a profile does not parse ({e:#})"), "fix that file");
            return;
        }
    };
    r.ok(format!("profile {} parses", loaded.file.display()));
    match loaded.profile.modules.adapter {
        None => r.ok("no module adapter"),
        Some(a) => {
            let count = line("modules: ")
                .and_then(|m| m.split(' ').next().and_then(|n| n.parse::<usize>().ok()))
                .unwrap_or(0);
            if count == 0 {
                r.problem(
                    format!("the {} adapter found no modules", a.name()),
                    "fix [modules] in the profile",
                );
            } else {
                r.ok(format!("{count} modules ({})", a.name()));
            }
        }
    }
    if let Some(source) = &loaded.profile.schema.source {
        if Path::new(&c.root).join(source).is_file() {
            r.ok(format!("schema source {source} exists"));
        } else {
            r.problem(
                format!("schema source {source} is not a file of the worktree"),
                "fix [schema] source in the profile",
            );
        }
    }
}

fn load(r: &mut Report, path: &Path) -> Option<Doc> {
    match Doc::load(path) {
        Ok(d) => Some(d),
        Err(e) => {
            r.problem(format!("{} ({e:#})", path.display()), "fix the file");
            None
        }
    }
}

fn check_mcp(r: &mut Report, file: &Path) {
    let Some(doc) = load(r, file) else { return };
    let Some(entry) = settings::mcp_server(&doc) else {
        r.problem(
            format!("no MCP server `beacon` in {}", file.display()),
            "run beacon init",
        );
        return;
    };
    if !settings::runs_beacon(entry, &settings::MCP_ARGS) {
        r.problem(
            format!(
                "the MCP server `beacon` in {} runs `{}`, which does not run Beacon",
                file.display(),
                settings::describe(entry)
            ),
            "rename or remove that entry, then run beacon init",
        );
        return;
    }
    let command = entry["command"].as_str().unwrap_or_default();
    if !Path::new(command).is_file() {
        r.problem(
            format!("the MCP server `beacon` runs {command:?}, which does not exist"),
            "run beacon init from the Beacon you want to use",
        );
        return;
    }
    r.ok(format!("MCP server `beacon` in {}", file.display()));
    let same = std::env::current_exe()
        .ok()
        .and_then(|e| std::fs::canonicalize(e).ok())
        == std::fs::canonicalize(command).ok();
    if !same {
        println!("note: the MCP server `beacon` runs {command}, not this executable");
    }
}

fn check_hooks(r: &mut Report, file: &Path) {
    let Some(doc) = load(r, file) else { return };
    let fix = "run beacon init";
    match settings::beacon_hooks(&doc, "SessionStart", &SESSION_ARGS).first() {
        None => r.problem(format!("no SessionStart hook in {}", file.display()), fix),
        Some((group, _)) if covers_resume(group["matcher"].as_str().unwrap_or_default()) => r
            .problem(
                "the SessionStart hook also runs on resume",
                "run beacon init to set its matcher",
            ),
        Some(_) => r.ok("SessionStart hook (not on resume)"),
    }
    match settings::beacon_hooks(&doc, "PostToolUse", &POST_ARGS).first() {
        None => r.problem(format!("no PostToolUse hook in {}", file.display()), fix),
        Some((_, h)) if h["async"] != serde_json::Value::Bool(true) => r.problem(
            "the PostToolUse hook does not run in the background",
            "run beacon init to mark it async",
        ),
        Some(_) => r.ok("PostToolUse hook (in the background)"),
    }
    // As `init` sees it: one group exactly as it writes it, else it rewrites it.
    match settings::beacon_hooks(&doc, "PreToolUse", &PRE_ARGS).as_slice() {
        [] => r.problem(format!("no PreToolUse hook in {}", file.display()), fix),
        [_, _, ..] => r.problem(
            "the PreToolUse hook is installed more than once, so each call runs it twice",
            "run beacon init to keep one",
        ),
        [(_, h)] if h["async"] == serde_json::Value::Bool(true) => r.problem(
            "the PreToolUse hook runs in the background, so its answer is never used",
            "run beacon init to set it",
        ),
        [(_, h)] if h["timeout"].as_u64() != Some(settings::PRE_TIMEOUT) => r.problem(
            "the PreToolUse hook has no short timeout",
            "run beacon init to set it",
        ),
        [(group, _)] if group["matcher"].as_str() != Some(settings::PRE_MATCHER) => r.problem(
            format!(
                "the PreToolUse hook's matcher is {}, not {}",
                group["matcher"],
                settings::PRE_MATCHER
            ),
            "run beacon init to set it",
        ),
        [(group, h)] if **group != settings::pre_group(&exe_of(h)) => r.problem(
            "the PreToolUse hook's group is not the one beacon init writes",
            "run beacon init to rewrite it",
        ),
        [_] => r.ok("PreToolUse hook (short timeout)"),
    }
    for (event, args) in settings::HOOKS {
        for (_, h) in settings::beacon_hooks(&doc, event, &args) {
            let exe = exe_of(h);
            if !Path::new(&exe).is_file() {
                r.problem(
                    format!("the {event} hook runs {exe:?}, which does not exist"),
                    "run beacon init from the Beacon you want to use",
                );
            }
        }
    }
}

/// The executable a hook handler runs.
fn exe_of(handler: &serde_json::Value) -> String {
    settings::program(handler)
        .map(|(exe, _)| exe)
        .unwrap_or_default()
}

/// Whether a `SessionStart` matcher lets `resume` through: empty or `*` matches everything,
/// a list matches its items, anything else is treated as a regular expression that does when
/// it names `resume` or uses `.`.
fn covers_resume(matcher: &str) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    let plain = m
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_- ,|".contains(c));
    if plain {
        return m.split(['|', ',']).any(|w| w.trim() == "resume");
    }
    m.contains("resume") || m.contains('.')
}
