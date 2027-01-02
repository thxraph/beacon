//! The commands Claude Code hooks run. `session_start` hands the branch's handoff to a new
//! session and appends a new logs root to `<home>/logs-roots.txt` (decision 0077); `post_tool`
//! logs which files a session read, searched and edited, as paths and sizes only. Both write
//! `<home>/state.db` directly, without the daemon. `pre_tool` asks a running
//! daemon for a note beside a search or a whole read, the read gate's deny of a read (decision
//! 0048), or a brief for a subagent's prompt; `stop` asks it, once per agent, for the users and
//! tests of what the agent changed that it has not dealt with (decision 0084). None of them
//! ever fails a session.

use crate::budget::DEFAULT_BUDGET;
use crate::filekind::FileKind;
use crate::git::{self, Checkout};
use crate::note;
use crate::report::{n, pct, table};
use crate::rules;
use crate::state::State;
use crate::transcript::{self, Category};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long `pre_tool` waits for the daemon's answer before giving up.
const PRE_TOOL_WAIT: Duration = Duration::from_millis(150);
/// How long `stop` waits for the daemon's answer, which may first work out `impact --changed`
/// (decision 0084); below the hook's timeout in the settings (`settings::STOP_TIMEOUT`).
const STOP_WAIT: Duration = Duration::from_secs(3);
/// Of that wait, what is left for the answer to come back once the daemon is done.
const ANSWER_MARGIN: Duration = Duration::from_millis(10);
/// The largest `logs-roots.txt` the session-start hook reads (audit 40 F7): one line per config
/// folder ever used is far less.
const ROOTS_MAX: u64 = 64 * 1024;

/// For a `SessionStart` hook input: records the start and returns the JSON that adds the
/// branch's resume block to the session, or `None` when there is none or anything fails. The
/// block is cut to the default budget (3,200 bytes), below Claude Code's 10,000-character cap.
pub fn session_start(home: &Path, input: &str) -> Option<String> {
    let input: Value = serde_json::from_str(input).ok()?;
    if let Some(transcript) = input["transcript_path"].as_str() {
        let _ = remember_logs_root(home, transcript);
    }
    let session = input["session_id"].as_str()?;
    let source = input["source"].as_str();
    // After a clear or a compact the session no longer holds what `read` served it. A clear
    // also gives the hook a new session id, while the MCP process keeps its old one, and a
    // later compact keeps the hook's new id; so both forget every session of this worktree.
    let cleared = matches!(source, Some("clear" | "compact"));
    let cwd = input["cwd"].as_str()?;
    let c = match git::discover_fast(Path::new(cwd)) {
        Ok(c) => c,
        // A folder in no repo, served through the follow or the guess (decision 0010, M2): no
        // worktree tells which sessions read through it. The MCP process keeps the id of the
        // session its `/clear` chain began with, so this session and those before it in the
        // chain are forgotten (second look F3), and only when Beacon serves the session there.
        Err(_) => {
            if !cleared && (source.is_none() || claude_pid().is_none()) {
                return None;
            }
            let state = State::open(&home.join("state.db")).ok()?;
            let _ = started(&state, session, source);
            if cleared {
                let chain = cleared_before(&state, session);
                let served = crate::registry::load(home).map_or(true, |list| {
                    crate::ops::offers_tools(&list, cwd, || {
                        chain.iter().any(|s| followed(&state, s).is_some())
                    })
                });
                if served {
                    crate::served::forget_in_daemon(home, &chain, None);
                }
            }
            return None;
        }
    };
    if !served(home, &c) {
        return None;
    }
    if cleared {
        crate::served::forget_in_daemon(home, &[session.to_string()], Some(&c.root));
    }
    let state = State::open(&home.join("state.db")).ok()?;
    let _ = started(&state, session, source);
    let _ = record(
        &state,
        session,
        &c,
        "SessionStart",
        "start",
        None,
        None,
        None,
    );
    let block = note::resume_block(&state, &c, DEFAULT_BUDGET, note::now()).ok()??;
    let out = json!({"hookSpecificOutput": {
        "hookEventName": "SessionStart",
        "additionalContext": block,
    }});
    Some(out.to_string())
}

/// Decision 0077: for a transcript `<root>/projects/<project>/<session>.jsonl`, adds
/// `<root>/projects` to the logs roots the misses report reads (`misses::LOGS_ROOTS` in the
/// home), unless it is there already (by `home::path_key`) or is `~/.claude/projects`, which is
/// always read. One line appended, so hooks running at once at worst write a root twice (read
/// once). Only the folder is kept, never the transcript's name. Nothing is done when the file
/// cannot be read or is over `ROOTS_MAX` (audit 40 F2, F7), nor for a root holding a line
/// break; any failure is nothing to do.
fn remember_logs_root(home: &Path, transcript: &str) -> Option<()> {
    use std::io::Write;
    let path = Path::new(transcript);
    let root = path.parent()?.parent()?;
    if !path.is_absolute()
        || !root.file_name()?.eq_ignore_ascii_case("projects")
        || transcript.contains(['\n', '\r'])
    {
        return None;
    }
    let key = crate::home::path_key(root);
    let known = crate::misses::roots_text(home, ROOTS_MAX)?;
    if crate::misses::roots_in(&known)
        .iter()
        .any(|r| crate::home::path_key(r) == key)
    {
        return None;
    }
    let default = crate::misses::default_root().ok()?;
    if crate::home::path_key(&default) == key || crate::home::same_path(&default, root) {
        return None;
    }
    let root = crate::home::slashed(&root.to_string_lossy());
    let file = home.join(crate::misses::LOGS_ROOTS);
    // A line left without its end (a write cut short) is ended first.
    let sep = if known.is_empty() || known.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&file)
        .ok()?;
    f.write_all(format!("{sep}{root}\n").as_bytes()).ok()
}

/// Records a session's start for the follow across `/clear` (decision 0010, fourth audit M3):
/// the Claude Code process it runs in (`CLAUDE_PID`, which Claude Code sets for hooks) and,
/// after a clear, the session that process ran before, whose id its MCP process keeps. Nothing
/// without `CLAUDE_PID` or a source.
fn started(state: &State, session: &str, source: Option<&str>) -> Result<()> {
    let (Some(source), Some(pid)) = (source, claude_pid()) else {
        return Ok(());
    };
    state.conn().execute(
        "INSERT INTO session_start(time, session, pid, source, parent)
         VALUES (?1, ?2, ?3, ?4, CASE WHEN ?4 = 'clear' THEN
             (SELECT session FROM session_start WHERE pid = ?3 AND session != ?2
              ORDER BY id DESC LIMIT 1) END)",
        params![note::now(), session, pid, source],
    )?;
    Ok(())
}

/// `session` and the sessions before it in its `/clear` chain (each the `parent` of its
/// `clear` row), newest first, at most `CHAIN`. The last is the id the MCP process kept.
fn cleared_before(state: &State, session: &str) -> Vec<String> {
    let mut chain = vec![session.to_string()];
    while chain.len() < CHAIN {
        let parent: Option<String> = state
            .conn()
            .query_row(
                "SELECT parent FROM session_start
                 WHERE session = ?1 AND source = 'clear' AND parent IS NOT NULL
                 ORDER BY id DESC LIMIT 1",
                [&chain[chain.len() - 1]],
                |r| r.get(0),
            )
            .optional()
            .ok()
            .flatten();
        match parent {
            Some(p) if !chain.contains(&p) => chain.push(p),
            _ => break,
        }
    }
    chain
}

/// The Claude Code process a hook runs for, from `CLAUDE_PID`.
fn claude_pid() -> Option<i64> {
    std::env::var("CLAUDE_PID").ok()?.trim().parse().ok()
}

/// Whether Beacon serves the checkout's repo by the repo list; a list that cannot be read
/// counts as not served, since a hook never fails a session.
fn served(home: &Path, c: &Checkout) -> bool {
    crate::registry::load(home).is_ok_and(|l| l.serves(&c.common_dir))
}

/// For a `PostToolUse` hook input: records the file the tool read, searched or edited, if any.
/// For a `PostToolUseFailure` one, only a shell command that ran to its end and neither read nor
/// searched: a test run with a failing test is a run (decision 0085). Its `error` is not read.
pub fn post_tool(home: &Path, input: &str) {
    let _ = try_post_tool(home, input);
}

fn try_post_tool(home: &Path, input: &str) -> Option<()> {
    let v: Value = serde_json::from_str(input).ok()?;
    let session = v["session_id"].as_str()?;
    let tool = v["tool_name"].as_str()?;
    let cwd = Path::new(v["cwd"].as_str()?);
    let (ti, tr) = (&v["tool_input"], &v["tool_response"]);
    let failed = v["hook_event_name"] == "PostToolUseFailure";
    if failed && (v["is_interrupt"] == true || !matches!(tool, "Bash" | "PowerShell")) {
        return None;
    }
    // Classify before finding the worktree, so ignored tools cost no git lookup.
    let action = match tool {
        "Read" => "read",
        "Grep" | "Glob" => "search",
        "Edit" | "Write" | "MultiEdit" | "NotebookEdit" => "edit",
        "Bash" | "PowerShell" => match transcript::category(tool, ti) {
            // A test run by its leading commands (`transcript::is_test_run`, not a test word in
            // a commit message; some, such as `yarn test`, the reports' categories do not
            // know), kept apart so the stop hook can tell the tests were run after a later
            // `git commit` (decision 0084).
            _ if transcript::is_test_run(ti["command"].as_str().unwrap_or(""), failed) => "test",
            Category::Read => "read",
            Category::Search => "search",
            // Any other command may write files: the daemon walks for untracked files after it
            // (decision 0047).
            _ => "shell",
        },
        _ => return None,
    };
    // A read or search that failed is not one done.
    if failed && matches!(action, "read" | "search") {
        return None;
    }
    // A shell command's arguments, taken from the folder its `cd`-like segments moved to
    // (second look F2); whether it moved.
    let shell = matches!(tool, "Bash" | "PowerShell").then(|| {
        let (moved, mut args) = rules::shell_args(ti["command"].as_str().unwrap_or_default());
        if matches!(action, "shell" | "test") {
            // Any word may be tried as a path below: keep it cheap (eighth audit P3).
            args.retain(|w| pathlike(w));
            args.truncate(SHELL_WORDS);
        }
        let base = moved.iter().fold(cwd.to_path_buf(), |b, d| place(&b, d));
        (base, !moved.is_empty(), args)
    });
    // An edited file's worktree, and the folder a shell command's `cd` moved to, come before the
    // session's folder: a write there is what tells the daemon to walk it (decision 0047).
    let file = ti["file_path"].as_str().or(ti["notebook_path"].as_str());
    let acted = match (action, &shell) {
        ("edit", _) => file.and_then(|f| worktree_of(cwd, f)),
        (_, Some((base, true, _))) => git::discover_fast(base).ok(),
        _ => None,
    };
    let c = match acted.map_or_else(|| git::discover_fast(cwd), Ok) {
        Ok(c) => c,
        // The session's folder is in no repo: the repo of what the tool touched (M1).
        Err(_) => touched(cwd, tool, ti, shell.as_ref())?,
    };
    if !served(home, &c) {
        return None;
    }
    let given = |raw: Option<&str>| raw.map(|p| inside(&c, cwd, p));
    let (path, bytes) = match (tool, &shell) {
        // `tool_response.file.content` is what Claude Code sends but the docs do not describe.
        ("Read", _) => (
            given(ti["file_path"].as_str())?,
            len(&tr["file"]["content"]),
        ),
        ("Grep" | "Glob", _) => (given(ti["path"].as_str()).unwrap_or(Some(None)), None),
        ("Edit", _) => (given(ti["file_path"].as_str())?, len(&ti["new_string"])),
        ("Write", _) => (given(ti["file_path"].as_str())?, len(&ti["content"])),
        ("MultiEdit", _) => (given(file)?, None),
        ("NotebookEdit", _) => (given(file)?, len(&ti["new_source"])),
        (_, Some((base, _, args))) => {
            let path = arguments(args).find_map(|w| inside(&c, base, w).flatten());
            (Some(path), len(&tr["stdout"]))
        }
        _ => return None,
    };
    let state = State::open(&home.join("state.db")).ok()?;
    let agent = v["agent_id"].as_str();
    record(
        &state,
        session,
        &c,
        tool,
        action,
        path?.as_deref(),
        bytes,
        agent,
    )
    .ok()
}

/// For a session whose folder is in no worktree: the worktree of the file or folder the tool
/// names (`place`); for the shell, of the folder its `cd` moved to, else of the first argument
/// that names one, taken from that folder (second look F2). Grep and Glob without a path name
/// nothing.
fn touched(
    cwd: &Path,
    tool: &str,
    ti: &Value,
    shell: Option<&(PathBuf, bool, Vec<String>)>,
) -> Option<Checkout> {
    match (tool, shell) {
        ("Read" | "Edit" | "Write", _) => worktree_of(cwd, ti["file_path"].as_str()?),
        ("Grep" | "Glob", _) => worktree_of(cwd, ti["path"].as_str()?),
        (_, Some((base, moved, args))) => moved
            .then(|| worktree_at(base))
            .flatten()
            .or_else(|| arguments(args).find_map(|w| worktree_of(base, w))),
        _ => None,
    }
}

/// A shell command's arguments that may name a file or folder: not options, not empty, not on
/// a share (`\\host\share`, `//host/share`), since resolving one can wait on the network.
fn arguments(args: &[String]) -> impl Iterator<Item = &str> {
    args.iter().map(String::as_str).filter(|w| {
        let mut lead = w.chars();
        let share = matches!(
            (lead.next(), lead.next()),
            (Some('/' | '\\'), Some('/' | '\\'))
        );
        !w.is_empty() && !w.starts_with('-') && !share
    })
}

/// The most words of a `shell` command (neither a read nor a search) tried as paths.
const SHELL_WORDS: usize = 8;

/// Whether a word of a `shell` command looks like a path: a `/`, `\` or `.` in it, or a
/// leading `~`; not an option.
fn pathlike(w: &str) -> bool {
    !w.starts_with('-') && (w.starts_with('~') || w.contains(['/', '\\', '.']))
}

/// `raw` as an absolute path: `~` and `~/...` from the user's home folder, a Git Bash path
/// `/c/...` as `c:/...` when `cwd` has a drive letter (`rules::absolute`, as the pre-tool hook
/// reads it), a relative one from `cwd` (second look F2).
fn place(cwd: &Path, raw: &str) -> PathBuf {
    let home = (raw == "~" || raw.starts_with("~/") || raw.starts_with("~\\"))
        .then(dirs::home_dir)
        .flatten();
    match home {
        Some(h) => h.join(raw[1..].trim_start_matches(['/', '\\'])),
        None => PathBuf::from(rules::absolute(&cwd.to_string_lossy(), raw)),
    }
}

/// The worktree that holds the existing file or folder `raw` (`place`).
pub(crate) fn worktree_of(cwd: &Path, raw: &str) -> Option<Checkout> {
    if raw.is_empty() {
        return None;
    }
    worktree_at(&place(cwd, raw))
}

/// The worktree that holds the existing file or folder `full`.
fn worktree_at(full: &Path) -> Option<Checkout> {
    let dir = match std::fs::metadata(full).ok()?.is_dir() {
        true => full,
        false => full.parent()?,
    };
    git::discover_fast(dir).ok()
}

/// `raw` (`place`) as a repo-relative path: `None` when it does not exist or is outside the
/// worktree, `Some(None)` for the worktree root itself.
pub(crate) fn inside(c: &Checkout, cwd: &Path, raw: &str) -> Option<Option<String>> {
    if raw.is_empty() {
        return None;
    }
    let full = git::identity(&place(cwd, raw)).ok()?;
    if full == c.root {
        return Some(None);
    }
    full.strip_prefix(&format!("{}/", c.root))
        .map(|rel| Some(rel.to_string()))
}

/// For a `PreToolUse` hook input: the JSON that adds a note beside a search for a name Beacon
/// knows or a whole read of a large indexed file, that holds back the first whole read or a
/// repeat read of such a file (the read gate, decision 0048), or that extends a subagent's
/// prompt with what Beacon knows about the things it names; `None` when there is nothing to
/// add. A call that is not a candidate returns before any connection; a candidate asks the
/// home's daemon only if one is running, and gives up after `PRE_TOOL_WAIT`.
pub fn pre_tool(home: &Path, input: &str) -> Option<String> {
    let started = Instant::now();
    let v: Value = serde_json::from_str(input).ok()?;
    let tool = v["tool_name"].as_str()?;
    let ti = &v["tool_input"];
    let cwd = v["cwd"].as_str()?;
    // A call of Beacon's own tools: tell the daemon which folder it comes from, so the MCP
    // process's forward of it is answered for the caller's worktree (decision 0044), and its
    // `read` deduplicated for the calling agent (decision 0020).
    if let Some(name) = tool.strip_prefix(crate::caller::TOOL_PREFIX) {
        let params = json!({
            "session": v["session_id"].as_str()?,
            "agent": v["agent_id"],
            "id": v["tool_use_id"],
            "tool": name,
            "input": ti,
            "cwd": cwd,
        });
        ask_daemon(
            home,
            crate::caller::METHOD,
            params,
            |_| false,
            started,
            wait(PRE_TOOL_WAIT),
        );
        return None;
    }
    // Checked on the timed thread before the daemon is asked: a folder on a host that does not
    // answer can block for many seconds.
    let mut skip: Box<dyn FnOnce(&mut Value) -> bool + Send> = Box::new(|_| false);
    let mut method = "hint";
    let mut params = match tool {
        "Agent" | "Task" => {
            let prompt = ti["prompt"].as_str()?;
            if prompt.contains(crate::hint::MARKER) {
                return None;
            }
            // A subagent whose definition cannot call Beacon's tools gets no brief.
            if let Some(name) = ti["subagent_type"].as_str() {
                let (cwd, name) = (PathBuf::from(cwd), name.to_string());
                skip = Box::new(move |_| {
                    let user = crate::agents::user_dir(None);
                    crate::agents::lacks_beacon(&cwd, user.as_deref(), &name)
                });
            }
            method = "brief";
            json!({ "text": prompt })
        }
        _ => match rules::search(tool, ti) {
            Some(search) => json!({ "name": search.name, "paths": search_paths(cwd, &search) }),
            None => {
                let read = rules::file_read(tool, ti)?;
                let path = read_path(cwd, &read)?;
                // The whole reads of the shared rules get the gate's outline, or the note; any
                // other read is only checked as a repeat (`rules::whole_read` is this read when it
                // is of all of the file).
                let whole = read.lines == rules::Lines::Whole;
                if !whole {
                    method = "gate";
                }
                let (file, cwd) = (path.clone(), PathBuf::from(cwd));
                let agent_type = v["agent_type"].as_str().map(String::from);
                skip = Box::new(move |params| {
                    if !std::fs::metadata(&file).is_ok_and(|m| m.len() > rules::LARGE_READ_BYTES) {
                        return true;
                    }
                    // A subagent whose definition cannot call Beacon's tools is not told to use
                    // them: no gate, the note as before.
                    let gate = agent_type.is_none_or(|t| {
                        let user = crate::agents::user_dir(None);
                        !crate::agents::lacks_beacon(&cwd, user.as_deref(), &t)
                    });
                    params["gate"] = json!(gate);
                    !gate && !whole
                });
                json!({ "path": path, "range": crate::gate::to_value(read.lines), "plain": read.plain })
            }
        },
    };
    params["cwd"] = json!(cwd);
    params["session"] = json!(v["session_id"].as_str()?);
    params["agent"] = v["agent_id"].clone();
    params["tool"] = json!(tool);
    params["pid"] = json!(claude_pid());
    let answer = ask_daemon(home, method, params, skip, started, wait(PRE_TOOL_WAIT))?;
    if let Some(reason) = answer["deny"].as_str() {
        let out = json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }});
        return Some(out.to_string());
    }
    let text = answer.as_str()?;
    let out = if method == "brief" {
        let mut updated = ti.clone();
        updated["prompt"] = json!(format!("{}\n\n{text}", ti["prompt"].as_str()?));
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "allow",
            "permissionDecisionReason": "Beacon appended what it knows about the files and symbols the prompt names",
            "updatedInput": updated,
        }})
    } else {
        json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "additionalContext": text,
        }})
    };
    Some(out.to_string())
}

/// `beacon hook post-tool`: the stop hook for a `Stop` or `SubagentStop` input, or a `PreToolUse`
/// of `SubagentHandback` (its entries run `hook post-tool`, which builds before it accept and,
/// for such an input, ignore: decision 0084, audit 53 H2); else `post_tool`, which prints
/// nothing.
pub fn post_tool_or_stop(home: &Path, input: &str) -> Option<String> {
    let v: Value = serde_json::from_str(input).ok()?;
    let handback =
        v["hook_event_name"] == "PreToolUse" && v["tool_name"] == crate::settings::HANDBACK;
    if handback || matches!(v["hook_event_name"].as_str(), Some("Stop" | "SubagentStop")) {
        return stop(home, input);
    }
    post_tool(home, input);
    None
}

/// For a `Stop` or `SubagentStop` hook input, or a subagent's `PreToolUse` of `SubagentHandback`
/// (decision 0084): the JSON that keeps the agent from stopping, or holds back its report, once,
/// with a note naming the users and tests of what it changed that it has not dealt with; `None`
/// when there is nothing to say, the note was given to this agent already, its handback was
/// checked already (a `SubagentStop` after it), Claude Code is already continuing because of a
/// stop hook (`stop_hook_active`), or anything fails. Asks the home's daemon only if one is
/// running, and gives up after `STOP_WAIT`.
pub fn stop(home: &Path, input: &str) -> Option<String> {
    let started = Instant::now();
    let v: Value = serde_json::from_str(input).ok()?;
    if v["stop_hook_active"] == true {
        return None;
    }
    let handback = v["hook_event_name"] == "PreToolUse";
    if handback && v["tool_name"] != crate::settings::HANDBACK {
        return None;
    }
    let event = match handback {
        true => crate::settings::HANDBACK,
        false => v["hook_event_name"].as_str().unwrap_or("Stop"),
    };
    let params = json!({
        "session": v["session_id"].as_str()?,
        "agent": v["agent_id"],
        "event": event,
    });
    let wait = wait(STOP_WAIT);
    let answer = ask_daemon(home, crate::stop::METHOD, params, |_| false, started, wait)?;
    let reason = answer.as_str()?;
    let out = match handback {
        true => json!({"hookSpecificOutput": {
            "hookEventName": "PreToolUse",
            "permissionDecision": "deny",
            "permissionDecisionReason": reason,
        }}),
        false => json!({"decision": "block", "reason": reason}),
    };
    Some(out.to_string())
}

/// How long the hook waits for the daemon: `default`, or for tests that assert the daemon's
/// answer on a busy machine, the milliseconds in `BEACON_TEST_HOOK_WAIT_MS`.
fn wait(default: Duration) -> Duration {
    std::env::var("BEACON_TEST_HOOK_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .map_or(default, Duration::from_millis)
}

/// One request to the home's daemon if one is running, never starting one; `None` on any
/// failure or when no answer came within `wait` counted from `started` (the request is left
/// to a thread that ends with the process). Not when `skip`, which the thread runs first and
/// within the wait (a read's file not larger than `rules::LARGE_READ_BYTES`, a subagent whose
/// definition cannot call Beacon's tools), says so; it may also add to the request (whether the
/// read gate applies): a path on a host that does not answer can block for many seconds. The
/// daemon is told how long the hook still waits, and answers nothing past it.
fn ask_daemon(
    home: &Path,
    method: &'static str,
    mut params: Value,
    skip: impl FnOnce(&mut Value) -> bool + Send + 'static,
    started: Instant,
    wait: Duration,
) -> Option<Value> {
    let home = home.to_path_buf();
    let (done, answer) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        if skip(&mut params) {
            let _ = done.send(None);
            return;
        }
        let left = wait.saturating_sub(started.elapsed() + ANSWER_MARGIN);
        params["wait_ms"] = json!(left.as_millis() as u64);
        let answer = crate::client::Client::connect_existing(&home)
            .ok()
            .flatten()
            .and_then(|mut c| c.call(method, params).ok());
        let _ = done.send(answer);
    });
    answer
        .recv_timeout(wait.saturating_sub(started.elapsed()))
        .ok()
        .flatten()
}

/// Where a search looks, as absolute paths: its path words taken from the folder its `cd`
/// segments moved to, or that folder when it names none; nothing to check when it neither
/// names one nor moved, or uses a place the hook cannot follow (`cd -`, `~`, a variable).
fn search_paths(cwd: &str, search: &rules::Search) -> Vec<String> {
    let Some(base) = cd_base(cwd, &search.cd) else {
        return Vec::new();
    };
    if search.paths.iter().any(|w| unknown_place(w)) {
        return Vec::new();
    }
    match search.paths.as_slice() {
        [] if search.cd.is_empty() => Vec::new(),
        [] => vec![base],
        paths => paths.iter().map(|p| rules::absolute(&base, p)).collect(),
    }
}

/// The absolute path of the file a read names, taken from the folder its `cd`-like segments
/// moved to, when its name is a code, test or Markdown file's; `None` for a place the hook cannot
/// follow (`cd -`, `~`, a variable).
fn read_path(cwd: &str, read: &rules::FileRead) -> Option<String> {
    gated_file(&cd_base(cwd, &read.cd)?, &read.path)
}

/// The folder that `cd`, the targets of a command line's `cd`-like segments in order, moves to
/// from `cwd`; `None` when one is a place the hook cannot follow.
fn cd_base<S: AsRef<str>>(cwd: &str, cd: &[S]) -> Option<String> {
    if cd.iter().any(|d| unknown_place(d.as_ref())) {
        return None;
    }
    Some(cd.iter().fold(cwd.to_string(), |base, d| {
        rules::absolute(&base, d.as_ref())
    }))
}

/// Whether a shell word names a place the hook cannot follow: an option or `cd -`, `~`, a
/// variable, a substitution or a quote left in it.
fn unknown_place(w: &str) -> bool {
    w.starts_with(['-', '~']) || w.contains(['$', '%', '`', '"', '\''])
}

/// The path of `raw` (relative to `cwd`) when its name is a code, test or Markdown file's (the
/// files the read gate checks).
fn gated_file(cwd: &str, raw: &str) -> Option<String> {
    let path = rules::absolute(cwd, raw);
    let name = path.rsplit('/').next()?;
    let kind = crate::filekind::classify(name);
    matches!(kind, FileKind::Code | FileKind::Test | FileKind::Docs).then_some(path)
}

fn len(v: &Value) -> Option<usize> {
    v.as_str().map(str::len)
}

/// Writes one `touch` row; `agent` is the hook input's `agent_id`, `None` for the main agent.
#[allow(clippy::too_many_arguments)]
pub(crate) fn record(
    state: &State,
    session: &str,
    c: &Checkout,
    tool: &str,
    action: &str,
    path: Option<&str>,
    bytes: Option<usize>,
    agent: Option<&str>,
) -> Result<()> {
    state.conn().execute(
        "INSERT INTO touch(time, session, repo, worktree, tool, action, path, bytes, agent)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            note::now(),
            session,
            c.common_dir,
            c.root,
            tool,
            action,
            path,
            bytes.map(|b| b as i64),
            agent
        ],
    )?;
    Ok(())
}

/// The most sessions a chain of `/clear`s is followed through.
const CHAIN: usize = 64;

/// `session` and the sessions that `/clear`s started after it in the same Claude Code process,
/// oldest first (M3): the hooks get each new id, while the MCP process keeps `session`. A
/// session followed by two such sessions stops the chain there, since only one of them can be
/// this MCP process's. Each step reads one row through an index.
pub(crate) fn cleared_after(state: &State, session: &str) -> Result<Vec<String>> {
    let mut chain = vec![session.to_string()];
    let mut next = state.conn().prepare_cached(
        "SELECT DISTINCT session FROM session_start
         WHERE parent = ?1 AND source = 'clear' LIMIT 2",
    )?;
    while chain.len() < CHAIN {
        let after: Vec<String> = next
            .query_map([&chain[chain.len() - 1]], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        match after.as_slice() {
            [one] if !chain.contains(one) => chain.push(one.clone()),
            _ => break,
        }
    }
    Ok(chain)
}

/// The worktree root the hooks last recorded the main agent of `session` working in, if any.
/// Subagents' rows are left out (M5): one with worktree isolation works in another checkout.
/// The rows of a session that a `/clear` started after `session` in the same Claude Code
/// process count too, the newest session first (M3): the hooks get the new id, while the MCP
/// process asking keeps `session`. A session followed by two such sessions stops the chain
/// there, since only one of them can be this MCP process's. Each step reads one row through
/// an index.
pub(crate) fn last_worktree(state: &State, session: &str) -> Result<Option<String>> {
    let conn = state.conn();
    let chain = cleared_after(state, session)?;
    for s in chain.iter().rev() {
        let found = conn
            .query_row(
                "SELECT worktree FROM touch WHERE session = ?1 AND agent IS NULL
                 ORDER BY id DESC LIMIT 1",
                [s],
                |r| r.get(0),
            )
            .optional()?;
        if found.is_some() {
            return Ok(found);
        }
    }
    Ok(None)
}

/// The worktree the hooks last saw `session`'s main agent working in (`last_worktree`), while
/// that folder is still its root.
pub(crate) fn followed(state: &State, session: &str) -> Option<Checkout> {
    let root = last_worktree(state, session).ok()??;
    git::discover_fast(Path::new(&root))
        .ok()
        .filter(|c| c.root == root)
}

/// Whether the MCP process of the Claude Code process `pid`, whose hooks now run as `session`,
/// found the session followed when it started (`mcp::serves`, M6), as far as the hooks can
/// tell (second look F1). A session `pid` started afresh, itself or through the `/clear`s that
/// led to it, gave its MCP process a new id that no hook row could name yet: no, whatever the
/// hooks have recorded since. Otherwise (a resumed session) the follow as it is now. Without
/// `pid` this cannot be told: no.
pub(crate) fn followed_at_start(state: &State, session: &str, pid: Option<i64>) -> bool {
    let Some(pid) = pid else {
        return false;
    };
    let mut s = session.to_string();
    for _ in 0..CHAIN {
        let first = state
            .conn()
            .query_row(
                "SELECT source, parent FROM session_start
                 WHERE session = ?1 AND pid = ?2 AND source IN ('startup', 'clear')
                 ORDER BY id LIMIT 1",
                params![s, pid],
                |r| Ok((r.get::<_, String>(0)?, r.get::<_, Option<String>>(1)?)),
            )
            .optional();
        match first {
            Ok(Some((source, _))) if source == "startup" => return false,
            Ok(Some((_, Some(parent)))) => s = parent,
            Ok(_) => break,
            Err(_) => return false,
        }
    }
    followed(state, session).is_some()
}

/// Rows and known bytes through one route (the built-in tools, or the shell).
#[derive(Clone, Copy, Default)]
pub struct Through {
    pub rows: u64,
    /// `None` when no row of the route had a size.
    pub bytes: Option<u64>,
}

/// How Beacon treats a repo the hooks recorded rows in.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Served {
    /// Listed and active in the repo list.
    Listed,
    /// Not listed, while unlisted repos are tracked (the default policy).
    Tracked,
    /// Paused, or not listed while unlisted repos are ignored.
    Not,
}

/// How Beacon treats the repo with the common dir `dir` under `list`.
pub fn served_as(list: &crate::registry::List, dir: &str) -> Served {
    use crate::registry::{Policy, State};
    match list.state(dir) {
        State::Active => Served::Listed,
        State::Unlisted if list.unlisted == Policy::Track => Served::Tracked,
        _ => Served::Not,
    }
}

/// What the hooks recorded in a window. A session the hooks saw in repos of several kinds
/// counts in the first of listed, tracked and not served; a subagent's rows carry its
/// session's id, so it counts with its session.
pub struct Figures {
    /// Sessions the hooks saw in a repo listed and active, and of those the ones with a ledger
    /// row in the window.
    pub sessions: u64,
    pub used: u64,
    /// The same for unlisted repos Beacon serves (unlisted repos tracked).
    pub tracked: u64,
    pub tracked_used: u64,
    /// The same for repos Beacon does not serve (paused, or unlisted while ignored).
    pub unserved: u64,
    pub unserved_used: u64,
    /// The repos the headline line, the action table and the page's panels count: with a repo
    /// filter, that repo's kind, so a paused repo asked for still shows its figures; else those
    /// listed and active, unless the hooks saw no session there and some in unlisted repos
    /// Beacon serves (a repo list with no entry, say).
    pub scope: Served,
    /// `read`, `search` and `edit`, each through the built-in tools and through the shell, in
    /// the repos of `scope`.
    pub actions: [(&'static str, Through, Through); 3],
}

impl Figures {
    /// The sessions of one kind, and of those the ones that called a Beacon tool.
    fn of(&self, kind: Served) -> (u64, u64) {
        match kind {
            Served::Listed => (self.sessions, self.used),
            Served::Tracked => (self.tracked, self.tracked_used),
            Served::Not => (self.unserved, self.unserved_used),
        }
    }

    /// The repos of `scope`, in words.
    pub fn scope_words(&self) -> &'static str {
        words(self.scope)
    }
}

/// Repos of one kind, in words.
fn words(kind: Served) -> &'static str {
    match kind {
        Served::Listed => "repos listed and active",
        Served::Tracked => "unlisted repos Beacon serves",
        Served::Not => "repos Beacon does not serve",
    }
}

/// What the hooks recorded at or after `since` (with `repo`, only that common dir's), with
/// the sessions split by `list`; `None` when they recorded nothing.
pub fn figures(
    state: &State,
    since: i64,
    repo: Option<&str>,
    list: &crate::registry::List,
) -> Result<Option<Figures>> {
    if !state.has_table("touch")? {
        return Ok(None);
    }
    let conn = state.conn();
    let mut seen: std::collections::HashMap<String, Served> = std::collections::HashMap::new();
    let mut stmt = conn.prepare(
        "SELECT DISTINCT session, repo FROM touch WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2)",
    )?;
    for row in stmt.query_map(params![since, repo], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
    })? {
        let (session, dir) = row?;
        let kind = served_as(list, &dir);
        seen.entry(session)
            .and_modify(|k| *k = (*k).min(kind))
            .or_insert(kind);
    }
    if seen.is_empty() {
        return Ok(None);
    }
    let mut stmt = conn.prepare(
        "SELECT DISTINCT session FROM ledger WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2)",
    )?;
    let called: HashSet<String> = stmt
        .query_map(params![since, repo], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let count = |kind: Served| {
        let of: Vec<&String> = seen
            .iter()
            .filter(|(_, k)| **k == kind)
            .map(|(s, _)| s)
            .collect();
        let used = of.iter().filter(|s| called.contains(s.as_str())).count();
        (of.len() as u64, used as u64)
    };
    let (sessions, used) = count(Served::Listed);
    let (tracked, tracked_used) = count(Served::Tracked);
    let (unserved, unserved_used) = count(Served::Not);
    let scope = match repo {
        Some(r) => served_as(list, r),
        None if sessions == 0 && tracked > 0 => Served::Tracked,
        None => Served::Listed,
    };
    let mut f = Figures {
        sessions,
        used,
        tracked,
        tracked_used,
        unserved,
        unserved_used,
        scope,
        actions: [
            ("read", Through::default(), Through::default()),
            ("search", Through::default(), Through::default()),
            ("edit", Through::default(), Through::default()),
        ],
    };
    let mut stmt = conn.prepare(
        "SELECT repo, action, tool IN ('Bash', 'PowerShell'), COUNT(*), SUM(bytes) FROM touch
         WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND action != 'start' GROUP BY 1, 2, 3",
    )?;
    let rows = stmt.query_map(params![since, repo], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
            Through {
                rows: r.get::<_, i64>(3)? as u64,
                bytes: r.get::<_, Option<i64>>(4)?.map(|b| b as u64),
            },
        ))
    })?;
    for row in rows {
        let (dir, action, shell, t) = row?;
        if served_as(list, &dir) != scope {
            continue;
        }
        if let Some(a) = f.actions.iter_mut().find(|a| a.0 == action) {
            let into = if shell { &mut a.2 } else { &mut a.1 };
            into.rows += t.rows;
            into.bytes = match (into.bytes, t.bytes) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(0) + b.unwrap_or(0)),
            };
        }
    }
    Ok(Some(f))
}

/// The lines of `beacon ledger` and `beacon stats activity` on the sessions the hooks saw: the
/// headline for the repos of `scope`, then, when there are any, the sessions seen only in repos
/// of the other kinds.
pub fn sessions_lines(f: &Figures) -> String {
    let line = |what: String, (seen, used): (u64, u64), note: &str| {
        format!(
            "sessions the hooks saw {what}: {}, of which {} ({}) called a Beacon tool{note}\n",
            n(seen),
            n(used),
            pct(used, seen)
        )
    };
    // What each kind is, beyond its name.
    let more = |kind: Served| match kind {
        Served::Listed => "",
        Served::Tracked => " (unlisted repos tracked)",
        Served::Not => " (paused, or unlisted while unlisted repos are ignored)",
    };
    let head = match f.scope {
        Served::Tracked if f.sessions == 0 => " (none in repos listed and active)",
        kind => more(kind),
    };
    let mut out = line(
        format!("in {}{head}", words(f.scope)),
        f.of(f.scope),
        " (a subagent counts with its session)",
    );
    for kind in [Served::Listed, Served::Tracked, Served::Not] {
        if kind != f.scope && f.of(kind).0 > 0 {
            out.push_str(&line(
                format!("only in {}{}", words(kind), more(kind)),
                f.of(kind),
                "",
            ));
        }
    }
    out.push('\n');
    out
}

/// The part of `beacon ledger` about what the hooks saw since `since`; `None` when they
/// recorded nothing.
pub(crate) fn report(
    state: &State,
    since: i64,
    list: &crate::registry::List,
) -> Result<Option<String>> {
    let Some(f) = figures(state, since, None, list)? else {
        return Ok(None);
    };
    let mut out = sessions_lines(&f);
    out.push_str(&format!(
        "what the hooks recorded in {}:\n\n",
        f.scope_words()
    ));
    let bytes = |b: Option<u64>| b.map_or("-".to_string(), n);
    let rows = f
        .actions
        .iter()
        .map(|(a, built_in, shell)| {
            vec![
                a.to_string(),
                n(built_in.rows),
                bytes(built_in.bytes),
                n(shell.rows),
                bytes(shell.bytes),
            ]
        })
        .collect();
    table(
        &mut out,
        &[
            "action",
            "built-in tools",
            "bytes",
            "through the shell",
            "bytes",
        ],
        rows,
    );
    Ok(Some(out.trim_end().to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Eighth audit P3: words on a share are never tried, and a `shell` command's words only
    /// when they look like a path.
    #[test]
    fn shell_words_tried_as_paths_skip_shares_and_plain_words() {
        let args: Vec<String> = [r"\\host\share\x", "//host/share", "-o", "src/a.ts", r"C:\r"]
            .map(String::from)
            .to_vec();
        assert_eq!(arguments(&args).collect::<Vec<_>>(), ["src/a.ts", r"C:\r"]);
        for w in ["src/a.ts", "a.ts", r"..\b", "~", "~/x"] {
            assert!(pathlike(w), "{w}");
        }
        for w in ["build", "test", "--out=dist/x", "-f"] {
            assert!(!pathlike(w), "{w}");
        }
    }
}
