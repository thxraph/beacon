//! Notes: decisions, dead ends and handoffs, kept in `<home>/state.db` for a repo (the
//! checkout's common dir, shared by its worktrees). Decisions belong to the repo; dead ends and
//! handoffs to the branch they were saved on.

use crate::budget::{DEFAULT_BUDGET, tokens};
use crate::git::{self, Checkout};
use crate::state::{State, utc};
use anyhow::{Result, bail};
use rusqlite::params;
use serde::Deserialize;
use serde_json::{Value, json};

/// Days a dead end is kept after it is saved.
pub const DEAD_END_DAYS: i64 = 14;
/// The longest note text, in characters.
pub const MAX_TEXT: usize = 4000;
/// Characters of a note's text shown by `--list`.
const LIST_TEXT: usize = 120;
/// Most notes `--list --json` gives (decision 0050).
const MAX_JSON_NOTES: usize = 500;
const CUT_MARK: &str = "\n… cut at the budget";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Decision,
    DeadEnd,
    Handoff,
}

impl Kind {
    pub fn parse(s: &str) -> Result<Kind> {
        Ok(match s {
            "decision" => Kind::Decision,
            "dead-end" => Kind::DeadEnd,
            "handoff" => Kind::Handoff,
            _ => bail!("unknown note kind {s:?}; use decision, dead-end or handoff"),
        })
    }

    /// The name stored and listed.
    pub fn name(self) -> &'static str {
        match self {
            Kind::Decision => "decision",
            Kind::DeadEnd => "dead-end",
            Kind::Handoff => "handoff",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Kind::DeadEnd => "dead end",
            k => k.name(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub id: i64,
    pub time: i64,
    pub branch: String,
    pub kind: Kind,
    pub module: Option<String>,
    pub text: String,
    pub pointers: Vec<String>,
    pub expires: Option<i64>,
    /// The Claude Code session that wrote it, when Claude Code gave its id (state step 8).
    pub session: Option<String>,
}

/// The daemon's `note` request.
#[derive(Debug, Default, Deserialize)]
pub struct Request {
    pub kind: Option<String>,
    pub text: Option<String>,
    pub module: Option<String>,
    pub pointers: Option<Vec<String>>,
    #[serde(default)]
    pub list: bool,
    pub delete: Option<i64>,
    pub budget: Option<usize>,
    /// With `list`: every live note as JSON, filtered by `branch` and `since` (unix seconds).
    #[serde(default)]
    pub json: bool,
    pub branch: Option<String>,
    pub since: Option<i64>,
    /// The session id Claude Code gave the caller, set by the daemon; saved with the note.
    #[serde(skip)]
    pub session: Option<String>,
}

/// Answers one `note` request for the checkout at unix time `now`.
pub fn handle(state: &State, c: &Checkout, r: &Request, now: i64) -> Result<String> {
    let budget = r.budget.unwrap_or(DEFAULT_BUDGET);
    if let Some(id) = r.delete {
        return delete(state, c, id);
    }
    if r.list {
        return list(state, c, r.module.as_deref(), budget, now);
    }
    let Some(kind) = &r.kind else {
        bail!("a note needs a kind (decision, dead-end or handoff), list or delete");
    };
    let kind = Kind::parse(kind)?;
    let mut module = r.module.as_deref().map(str::trim).filter(|m| !m.is_empty());
    // A handoff is for the branch: a module given with it is dropped, saying so (decision 0045).
    let dropped = match module.take_if(|_| kind == Kind::Handoff) {
        Some(m) => format!("a handoff is for the whole branch; module {m} left out\n"),
        None => String::new(),
    };
    let answer = match (&r.text, kind) {
        (None, Kind::Handoff) => match resume_block(state, c, budget, now)? {
            Some(block) => block,
            None => format!("no handoff saved for branch {}", git::branch(c)?),
        },
        (text, _) => save(
            state,
            c,
            kind,
            text.as_deref().unwrap_or_default(),
            module,
            r.pointers.as_deref().unwrap_or_default(),
            budget,
            now,
            r.session.as_deref(),
        )?,
    };
    Ok(dropped + &answer)
}

/// Saves a note, with the Claude Code `session` that wrote it when known, and returns what
/// `beacon note` prints: a confirmation, or for a handoff the branch's resume block. Expired
/// notes are deleted first.
#[allow(clippy::too_many_arguments)]
pub fn save(
    state: &State,
    c: &Checkout,
    kind: Kind,
    text: &str,
    module: Option<&str>,
    pointers: &[String],
    budget: usize,
    now: i64,
    session: Option<&str>,
) -> Result<String> {
    let module = module.map(str::trim).filter(|m| !m.is_empty());
    if kind == Kind::Handoff && module.is_some() {
        bail!("a handoff has no module");
    }
    let text = text.trim();
    if text.is_empty() {
        bail!("a {} needs text", kind.label());
    }
    let chars = text.chars().count();
    if chars > MAX_TEXT {
        bail!(
            "the text is {} characters; a note holds at most 4,000",
            crate::report::n(chars as u64)
        );
    }
    let branch = git::branch(c)?;
    let expires = (kind == Kind::DeadEnd).then_some(now + DEAD_END_DAYS * 86_400);
    let conn = state.conn();
    conn.execute("DELETE FROM note WHERE expires <= ?1", [now])?;
    conn.execute(
        "INSERT INTO note(time, repo, branch, kind, module, text, pointers, expires, session)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            now,
            c.common_dir,
            branch,
            kind.name(),
            module,
            text,
            serde_json::to_string(pointers)?,
            expires,
            session
        ],
    )?;
    let id = conn.last_insert_rowid();
    Ok(match (kind, expires) {
        (Kind::Decision, _) => match module {
            Some(m) => format!("saved decision #{id} for module {m}"),
            None => format!("saved decision #{id}"),
        },
        (Kind::DeadEnd, Some(until)) => {
            format!("saved dead end #{id}, kept until {}", &utc(until)[..10])
        }
        _ => resume_block(state, c, budget, now)?.unwrap_or_default(),
    })
}

/// The repo's live notes, newest first, one line each, cut to `budget`: decisions of every
/// branch, and the current branch's dead ends and newest handoff.
pub fn list(
    state: &State,
    c: &Checkout,
    module: Option<&str>,
    budget: usize,
    now: i64,
) -> Result<String> {
    let branch = git::branch(c)?;
    let notes = query(
        state,
        "WHERE repo = ?1 AND (expires IS NULL OR expires > ?2)
           AND (kind = 'decision'
                OR (kind = 'dead-end' AND branch = ?3)
                OR id = (SELECT id FROM note WHERE repo = ?1 AND branch = ?3 AND kind = 'handoff'
                         ORDER BY time DESC, id DESC LIMIT 1))
           AND (?4 IS NULL OR module = ?4)
         ORDER BY time DESC, id DESC",
        params![c.common_dir, now, branch, module],
    )?;
    if notes.is_empty() {
        return Ok("no notes".into());
    }
    Ok(crate::budget::cut(
        "",
        notes.iter().map(list_line).collect::<Vec<_>>(),
        budget,
    ))
}

/// The notes the card map counts (decision 0080): the repo's decisions of every branch and
/// `branch`'s dead ends, newest first, expired ones included (the caller drops them by the time
/// it asks at).
pub(crate) fn for_board(state: &State, c: &Checkout, branch: &str) -> Result<Vec<Note>> {
    query(
        state,
        "WHERE repo = ?1 AND (kind = 'decision' OR (kind = 'dead-end' AND branch = ?2))
         ORDER BY time DESC, id DESC",
        params![c.common_dir, branch],
    )
}

/// The largest note id and the count of notes of every repo: what the card map's kept notes
/// were read at (decision 0080).
pub(crate) fn stamp(state: &State) -> Result<(i64, i64)> {
    Ok(state
        .conn()
        .query_row("SELECT COALESCE(MAX(id), 0), COUNT(*) FROM note", [], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })?)
}

/// `note --list --json` (decision 0050): every live note of the repo `name`, newest first,
/// only those of `r.branch` and written at or after `r.since` when given, at most 500.
pub fn list_json(state: &State, c: &Checkout, name: &str, r: &Request, now: i64) -> Result<Value> {
    let notes = query(
        state,
        "WHERE repo = ?1 AND (expires IS NULL OR expires > ?2)
           AND (?3 IS NULL OR branch = ?3) AND (?4 IS NULL OR time >= ?4)
         ORDER BY time DESC, id DESC LIMIT ?5",
        params![
            c.common_dir,
            now,
            r.branch,
            r.since,
            MAX_JSON_NOTES as i64 + 1
        ],
    )?;
    let truncated = notes.len() > MAX_JSON_NOTES;
    let notes: Vec<Value> = notes
        .iter()
        .take(MAX_JSON_NOTES)
        .map(|n| {
            json!({
                "id": n.id,
                "kind": n.kind.name(),
                "branch": n.branch,
                "module": n.module,
                "text": n.text,
                "pointers": n.pointers,
                "time": crate::json::time(n.time),
                "expires": n.expires.map(crate::json::time),
                "session": n.session,
            })
        })
        .collect();
    Ok(json!({"repo": name, "notes": notes, "truncated": truncated}))
}

fn list_line(n: &Note) -> String {
    let mut line = format!("#{}  {}  {}", n.id, n.kind.name(), &utc(n.time)[..10]);
    if let Some(m) = &n.module {
        line.push_str(&format!("  {m}"));
    }
    if n.kind != Kind::Decision {
        line.push_str(&format!("  branch {}", n.branch));
    }
    let flat = n.text.split_whitespace().collect::<Vec<_>>().join(" ");
    let text = if flat.chars().count() <= LIST_TEXT {
        flat
    } else {
        flat.chars().take(LIST_TEXT - 1).collect::<String>() + "…"
    };
    line.push_str(&format!("  {text}"));
    line
}

/// Deletes a note of the checkout's repo.
pub fn delete(state: &State, c: &Checkout, id: i64) -> Result<String> {
    let deleted = state.conn().execute(
        "DELETE FROM note WHERE id = ?1 AND repo = ?2",
        params![id, c.common_dir],
    )?;
    if deleted == 0 {
        bail!("no note #{id} in this repo");
    }
    Ok(format!("deleted #{id}"))
}

/// The resume block for the checkout's branch at unix time `now` (see [`now`]), cut to
/// `budget`: its newest handoff with its pointers and the branch's live dead ends. `None` when
/// the branch has no handoff.
pub fn resume_block(
    state: &State,
    c: &Checkout,
    budget: usize,
    now: i64,
) -> Result<Option<String>> {
    let branch = git::branch(c)?;
    let Some(handoff) = query(
        state,
        "WHERE repo = ?1 AND branch = ?2 AND kind = 'handoff' ORDER BY time DESC, id DESC LIMIT 1",
        params![c.common_dir, branch],
    )?
    .pop() else {
        return Ok(None);
    };
    let mut out = format!(
        "handoff for branch {branch}, saved {} UTC\n{}",
        utc(handoff.time),
        handoff.text
    );
    if !handoff.pointers.is_empty() {
        out.push_str("\npointers:");
        for p in &handoff.pointers {
            out.push('\n');
            out.push_str(p);
        }
    }
    let dead_ends = query(
        state,
        "WHERE repo = ?1 AND branch = ?2 AND kind = 'dead-end' AND expires > ?3
         ORDER BY time DESC, id DESC",
        params![c.common_dir, branch, now],
    )?;
    if !dead_ends.is_empty() {
        out.push_str("\ndead ends on this branch:");
        for d in &dead_ends {
            out.push_str(&format!("\n- {} (#{})", d.text, d.id));
        }
    }
    Ok(Some(cut(out, budget)))
}

/// The repo's live decisions tagged with `module`, newest first.
pub fn module_decisions(state: &State, c: &Checkout, module: &str) -> Result<Vec<Note>> {
    query(
        state,
        "WHERE repo = ?1 AND kind = 'decision' AND module = ?2
           AND (expires IS NULL OR expires > ?3)
         ORDER BY time DESC, id DESC",
        params![c.common_dir, module, now()],
    )
}

/// `text` if it fits `budget`, else its start with a last line saying it was cut.
fn cut(text: String, budget: usize) -> String {
    if tokens(&text) <= budget {
        return text;
    }
    let mut end = (budget * 4).saturating_sub(CUT_MARK.len()).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{CUT_MARK}", text[..end].trim_end())
}

/// Notes matching `clause` (a `WHERE ...` with its `ORDER BY`).
fn query(state: &State, clause: &str, p: impl rusqlite::Params) -> Result<Vec<Note>> {
    let mut stmt = state.conn().prepare(&format!(
        "SELECT id, time, branch, kind, module, text, pointers, expires, session FROM note {clause}"
    ))?;
    let rows = stmt
        .query_map(p, |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, Option<i64>>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    rows.into_iter()
        .map(
            |(id, time, branch, kind, module, text, pointers, expires, session)| {
                Ok(Note {
                    id,
                    time,
                    branch,
                    kind: Kind::parse(&kind)?,
                    module,
                    text,
                    pointers: serde_json::from_str(&pointers)?,
                    expires,
                    session,
                })
            },
        )
        .collect()
}

/// Unix seconds now.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}
