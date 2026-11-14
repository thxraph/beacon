//! The commands Claude Code hooks run. `session_start` hands the branch's handoff to a new
//! session; `post_tool` logs which files a session read, searched and edited, as paths and sizes
//! only. Both write `<home>/state.db` directly, without the daemon, and never fail a session.

use crate::budget::DEFAULT_BUDGET;
use crate::git::{self, Checkout};
use crate::note;
use crate::report::{n, pct, table};
use crate::state::State;
use crate::transcript::{self, Category};
use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};
use std::path::Path;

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
    // also gives the hook a new session id, while the MCP process keeps its old one, so there
    // every session of this worktree is forgotten.
    match input["source"].as_str() {
        Some("clear") => crate::served::forget_in_daemon(home, session, Some(&c.root)),
        Some("compact") => crate::served::forget_in_daemon(home, session, None),
        _ => {}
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
fn inside(c: &Checkout, cwd: &Path, raw: &str) -> Option<Option<String>> {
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

fn len(v: &Value) -> Option<usize> {
    v.as_str().map(str::len)
}

fn record(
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

/// The part of `beacon ledger` about what the hooks saw since `since`; `None` when they
/// recorded nothing.
pub(crate) fn report(state: &State, since: i64) -> Result<Option<String>> {
    if !state.has_table("touch")? {
        return Ok(None);
    }
    let conn = state.conn();
    let (sessions, used): (i64, i64) = conn.query_row(
        "SELECT COUNT(*), COUNT(l.session)
         FROM (SELECT DISTINCT session FROM touch WHERE time >= ?1) t
         LEFT JOIN (SELECT DISTINCT session FROM ledger WHERE time >= ?1) l
           ON l.session = t.session",
        [since],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    if sessions == 0 {
        return Ok(None);
    }
    let mut out = format!(
        "sessions seen by the hooks: {}, of which {} ({}) called a Beacon tool\n\n",
        n(sessions as u64),
        n(used as u64),
        pct(used as u64, sessions as u64)
    );
    // Per action: rows and known bytes through the built-in tools, then through the shell.
    let mut counts = [[(0u64, None::<u64>); 2]; 3];
    let mut stmt = conn.prepare(
        "SELECT action, tool IN ('Bash', 'PowerShell'), COUNT(*), SUM(bytes) FROM touch
         WHERE time >= ?1 AND action != 'start' GROUP BY 1, 2",
    )?;
    let rows = stmt.query_map([since], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, bool>(1)?,
            r.get::<_, i64>(2)? as u64,
            r.get::<_, Option<i64>>(3)?.map(|b| b as u64),
        ))
    })?;
    const ACTIONS: [&str; 3] = ["read", "search", "edit"];
    for row in rows {
        let (action, shell, rows, bytes) = row?;
        if let Some(i) = ACTIONS.iter().position(|a| *a == action) {
            counts[i][usize::from(shell)] = (rows, bytes);
        }
    }
    let bytes = |b: Option<u64>| b.map_or("-".to_string(), n);
    let rows = ACTIONS
        .iter()
        .zip(counts)
        .map(|(a, [built_in, shell])| {
            vec![
                a.to_string(),
                n(built_in.0),
                bytes(built_in.1),
                n(shell.0),
                bytes(shell.1),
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
