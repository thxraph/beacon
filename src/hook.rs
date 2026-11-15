//! The commands Claude Code hooks run. `session_start` hands the branch's handoff to a new
//! session; `post_tool` logs which files a session read, searched and edited, as paths and sizes
//! only. Both write `<home>/state.db` directly, without the daemon. `pre_tool` asks a running
//! daemon for a note beside a search or a whole read, or a brief for a subagent's prompt. None
//! of them ever fails a session.

use crate::budget::DEFAULT_BUDGET;
use crate::filekind::FileKind;
use crate::git::{self, Checkout};
use crate::note;
use crate::report::{n, pct, table};
use crate::state::State;
use crate::transcript::{self, Category};
use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

/// How long `pre_tool` waits for the daemon's answer before giving up.
const PRE_TOOL_WAIT: Duration = Duration::from_millis(150);

/// Options of `grep`, `rg`, `git grep` and `ag` whose value is the next word.
const VALUE_OPTIONS: &[&str] = &[
    "-A",
    "-B",
    "-C",
    "-m",
    "-f",
    "-g",
    "-t",
    "-T",
    "-j",
    "-M",
    "--glob",
    "--iglob",
    "--type",
    "--type-not",
    "--include",
    "--exclude",
    "--exclude-dir",
    "--max-count",
    "--context",
    "--after-context",
    "--before-context",
    "--max-depth",
    "--file",
    "--threads",
];

/// For a `SessionStart` hook input: records the start and returns the JSON that adds the
/// branch's resume block to the session, or `None` when there is none or anything fails. The
/// block is cut to the default budget (3,200 bytes), below Claude Code's 10,000-character cap.
pub fn session_start(home: &Path, input: &str) -> Option<String> {
    let input: Value = serde_json::from_str(input).ok()?;
    let session = input["session_id"].as_str()?;
    let c = git::discover_fast(Path::new(input["cwd"].as_str()?)).ok()?;
    if !served(home, &c) {
        return None;
    }
    // After a clear or a compact the session no longer holds what `read` served it. A clear
    // also gives the hook a new session id, while the MCP process keeps its old one, and a
    // later compact keeps the hook's new id; so both forget every session of this worktree.
    if matches!(input["source"].as_str(), Some("clear" | "compact")) {
        crate::served::forget_in_daemon(home, session, Some(&c.root));
    }
    let state = State::open(&home.join("state.db")).ok()?;
    let _ = record(&state, session, &c, "SessionStart", "start", None, None);
    let block = note::resume_block(&state, &c, DEFAULT_BUDGET, note::now()).ok()??;
    let out = json!({"hookSpecificOutput": {
        "hookEventName": "SessionStart",
        "additionalContext": block,
    }});
    Some(out.to_string())
}

/// Whether Beacon serves the checkout's repo by the repo list; a list that cannot be read
/// counts as not served, since a hook never fails a session.
fn served(home: &Path, c: &Checkout) -> bool {
    crate::registry::load(home).is_ok_and(|l| l.serves(&c.common_dir))
}

/// For a `PostToolUse` hook input: records the file the tool read, searched or edited, if any.
pub fn post_tool(home: &Path, input: &str) {
    let _ = try_post_tool(home, input);
}

fn try_post_tool(home: &Path, input: &str) -> Option<()> {
    let v: Value = serde_json::from_str(input).ok()?;
    let session = v["session_id"].as_str()?;
    let tool = v["tool_name"].as_str()?;
    let cwd = Path::new(v["cwd"].as_str()?);
    let (ti, tr) = (&v["tool_input"], &v["tool_response"]);
    // Classify before finding the worktree, so ignored tools cost no git lookup.
    let action = match tool {
        "Read" => "read",
        "Grep" | "Glob" => "search",
        "Edit" | "Write" => "edit",
        "Bash" | "PowerShell" => match transcript::category(tool, ti) {
            Category::Read => "read",
            Category::Search => "search",
            _ => return None,
        },
        _ => return None,
    };
    let c = git::discover_fast(cwd).ok()?;
    if !served(home, &c) {
        return None;
    }
    let given = |raw: Option<&str>| raw.map(|p| inside(&c, cwd, p));
    let (path, bytes) = match tool {
        // `tool_response.file.content` is what Claude Code sends but the docs do not describe.
        "Read" => (
            given(ti["file_path"].as_str())?,
            len(&tr["file"]["content"]),
        ),
        "Grep" | "Glob" => (given(ti["path"].as_str()).unwrap_or(Some(None)), None),
        "Edit" => (given(ti["file_path"].as_str())?, len(&ti["new_string"])),
        "Write" => (given(ti["file_path"].as_str())?, len(&ti["content"])),
        _ => {
            let words = transcript::first_stage(ti["command"].as_str()?);
            let path = words
                .iter()
                .skip(1)
                .filter(|w| !w.starts_with('-'))
                .find_map(|w| inside(&c, cwd, w.trim_matches(['"', '\''])).flatten());
            (Some(path), len(&tr["stdout"]))
        }
    };
    let state = State::open(&home.join("state.db")).ok()?;
    record(&state, session, &c, tool, action, path?.as_deref(), bytes).ok()
}

/// `raw` (absolute, or relative to `cwd`) as a repo-relative path: `None` when it does not
/// exist or is outside the worktree, `Some(None)` for the worktree root itself.
pub(crate) fn inside(c: &Checkout, cwd: &Path, raw: &str) -> Option<Option<String>> {
    if raw.is_empty() {
        return None;
    }
    let full = git::identity(&cwd.join(raw)).ok()?;
    if full == c.root {
        return Some(None);
    }
    full.strip_prefix(&format!("{}/", c.root))
        .map(|rel| Some(rel.to_string()))
}

/// For a `PreToolUse` hook input: the JSON that adds a note beside a search for a name Beacon
/// knows or a whole read of a large indexed file, or that extends a subagent's prompt with what
/// Beacon knows about the things it names; `None` when there is nothing to add. A call that is
/// not a candidate returns before any connection; a candidate asks the home's daemon only if
/// one is running, and gives up after `PRE_TOOL_WAIT`.
pub fn pre_tool(home: &Path, input: &str) -> Option<String> {
    let v: Value = serde_json::from_str(input).ok()?;
    let tool = v["tool_name"].as_str()?;
    let ti = &v["tool_input"];
    let cwd = v["cwd"].as_str()?;
    let mut params = match tool {
        "Grep" => json!({ "name": plain_name(ti["pattern"].as_str()?)? }),
        "Read" if ti["offset"].is_null() && ti["limit"].is_null() => {
            whole_read(cwd, ti["file_path"].as_str()?)?
        }
        "Bash" => shell(cwd, ti["command"].as_str()?)?,
        "Agent" | "Task" => {
            let prompt = ti["prompt"].as_str()?;
            if prompt.contains(crate::hint::MARKER) {
                return None;
            }
            json!({ "text": prompt })
        }
        _ => return None,
    };
    params["cwd"] = json!(cwd);
    params["session"] = json!(v["session_id"].as_str()?);
    params["agent"] = v["agent_id"].clone();
    params["tool"] = json!(tool);
    let brief = matches!(tool, "Agent" | "Task");
    let answer = ask_daemon(home, if brief { "brief" } else { "hint" }, params)?;
    let text = answer.as_str()?;
    let out = if brief {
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

/// One request to the home's daemon if one is running, never starting one; `None` on any
/// failure or when it has not answered within `PRE_TOOL_WAIT` (the request is left to a thread
/// that ends with the process).
fn ask_daemon(home: &Path, method: &'static str, params: Value) -> Option<Value> {
    let home = home.to_path_buf();
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let answer = crate::client::Client::connect_existing(&home)
            .ok()
            .flatten()
            .and_then(|mut c| c.call(method, params).ok());
        let _ = done.send(answer);
    });
    wait.recv_timeout(PRE_TOOL_WAIT).ok().flatten()
}

/// The request for a whole read of `raw` (relative to `cwd`): only a file larger than
/// `hint::LARGE` whose name is a code or test file's.
fn whole_read(cwd: &str, raw: &str) -> Option<Value> {
    let path = Path::new(cwd).join(raw);
    let name = path.file_name()?.to_str()?;
    let kind = crate::filekind::classify(name);
    if !matches!(kind, FileKind::Code | FileKind::Test) {
        return None;
    }
    if std::fs::metadata(&path).ok()?.len() <= crate::hint::LARGE {
        return None;
    }
    Some(json!({ "path": path.to_string_lossy() }))
}

/// The request for a shell command: a search (`grep`, `rg`, `git grep`, `ag` leading the
/// command line, as the transcript rules find it) for one plain name, or `cat` of one file
/// with no pipe or redirection.
fn shell(cwd: &str, command: &str) -> Option<Value> {
    let words = transcript::first_stage(command);
    let lead = words.first()?.rsplit(['/', '\\']).next()?.to_lowercase();
    let lead = lead.strip_suffix(".exe").unwrap_or(&lead);
    let args = match lead {
        "grep" | "rg" | "ag" => &words[1..],
        "git" if words.get(1) == Some(&"grep") => &words[2..],
        "cat" if words.len() == 2 && !command.contains(['|', '>', '<']) => {
            return whole_read(cwd, unquote(words[1])?);
        }
        _ => return None,
    };
    let mut i = 0;
    while let Some(&w) = args.get(i) {
        match w {
            "-e" | "--regexp" | "--" => {
                return Some(json!({ "name": plain_name(args.get(i + 1)?)? }));
            }
            _ if VALUE_OPTIONS.contains(&w) => i += 2,
            _ if w.starts_with('-') => i += 1,
            _ => return Some(json!({ "name": plain_name(w)? })),
        }
    }
    None
}

/// A shell word without the quotes around it; `None` when a quote is not closed at its end
/// (the word was split inside quotes).
fn unquote(w: &str) -> Option<&str> {
    match w.chars().next() {
        Some(q @ ('"' | '\'')) => w.strip_prefix(q)?.strip_suffix(q),
        _ if w.contains(['"', '\'']) => None,
        _ => Some(w),
    }
}

/// The identifier a search pattern is, if it is one plain identifier of at least four
/// characters, perhaps quoted and between `\b` word boundaries.
fn plain_name(pattern: &str) -> Option<String> {
    let p = unquote(pattern)?;
    let p = match p.strip_prefix("\\b") {
        Some(inner) => inner.strip_suffix("\\b")?,
        None => p,
    };
    (p.len() >= 4 && crate::hint::is_identifier(p)).then(|| p.to_string())
}

fn len(v: &Value) -> Option<usize> {
    v.as_str().map(str::len)
}

pub(crate) fn record(
    state: &State,
    session: &str,
    c: &Checkout,
    tool: &str,
    action: &str,
    path: Option<&str>,
    bytes: Option<usize>,
) -> Result<()> {
    // A lost row on power failure is acceptable for a log; skipping the sync keeps hooks fast.
    state.conn().pragma_update(None, "synchronous", "NORMAL")?;
    state.conn().execute(
        "INSERT INTO touch(time, session, repo, worktree, tool, action, path, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            note::now(),
            session,
            c.common_dir,
            c.root,
            tool,
            action,
            path,
            bytes.map(|b| b as i64)
        ],
    )?;
    Ok(())
}

/// Rows and known bytes through one route (the built-in tools, or the shell).
#[derive(Clone, Copy, Default)]
pub struct Through {
    pub rows: u64,
    /// `None` when no row of the route had a size.
    pub bytes: Option<u64>,
}

/// What the hooks recorded in a window.
pub struct Figures {
    /// Sessions the hooks saw.
    pub sessions: u64,
    /// Of those, the ones with a ledger row in the window.
    pub used: u64,
    /// `read`, `search` and `edit`, each through the built-in tools and through the shell.
    pub actions: [(&'static str, Through, Through); 3],
}

/// What the hooks recorded at or after `since` (with `repo`, only that common dir's); `None`
/// when they recorded nothing.
pub fn figures(state: &State, since: i64, repo: Option<&str>) -> Result<Option<Figures>> {
    if !state.has_table("touch")? {
        return Ok(None);
    }
    let conn = state.conn();
    let (sessions, used): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COUNT(l.session)
         FROM (SELECT DISTINCT session FROM touch
               WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2)) t
         LEFT JOIN (SELECT DISTINCT session FROM ledger
                    WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2)) l
           ON l.session = t.session",
        params![since, repo],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if sessions == 0 {
        return Ok(None);
    }
    let mut actions = [
        ("read", Through::default(), Through::default()),
        ("search", Through::default(), Through::default()),
        ("edit", Through::default(), Through::default()),
    ];
    let mut stmt = conn.prepare(
        "SELECT action, tool IN ('Bash', 'PowerShell'), COUNT(*), SUM(bytes) FROM touch
         WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND action != 'start' GROUP BY 1, 2",
    )?;
    let rows = stmt.query_map(params![since, repo], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, bool>(1)?,
            Through {
                rows: r.get::<_, i64>(2)? as u64,
                bytes: r.get::<_, Option<i64>>(3)?.map(|b| b as u64),
            },
        ))
    })?;
    for row in rows {
        let (action, shell, through) = row?;
        if let Some(a) = actions.iter_mut().find(|a| a.0 == action) {
            if shell {
                a.2 = through;
            } else {
                a.1 = through;
            }
        }
    }
    Ok(Some(Figures {
        sessions: sessions as u64,
        used: used as u64,
        actions,
    }))
}

/// The part of `beacon ledger` about what the hooks saw since `since`; `None` when they
/// recorded nothing.
pub(crate) fn report(state: &State, since: i64) -> Result<Option<String>> {
    let Some(f) = figures(state, since, None)? else {
        return Ok(None);
    };
    let mut out = format!(
        "sessions seen by the hooks: {}, of which {} ({}) called a Beacon tool

",
        n(f.sessions),
        n(f.used),
        pct(f.used, f.sessions)
    );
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
