//! `<home>/state.db`: data that cannot be rebuilt from git (the usage ledger, notes, the hook log
//! and task packs). Never dropped:
//! `PRAGMA user_version` counts the steps applied, and new steps only add.

use crate::report::{n, pct, percentile, table};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, params};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::time::Duration;

/// Step `i` takes the file from version `i` to `i + 1`. Append only; never edit a step.
pub(crate) const STEPS: &[&str] = &[
    "
CREATE TABLE ledger(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    session TEXT NOT NULL,
    repo TEXT,
    worktree TEXT,
    tool TEXT NOT NULL,
    request_bytes INTEGER NOT NULL,
    served_bytes INTEGER NOT NULL,
    tokens INTEGER NOT NULL,
    millis INTEGER NOT NULL,
    ok INTEGER NOT NULL
);
CREATE INDEX ledger_time ON ledger(time);
",
    "
CREATE TABLE note(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    repo TEXT NOT NULL,
    branch TEXT NOT NULL,
    kind TEXT NOT NULL,
    module TEXT,
    text TEXT NOT NULL,
    pointers TEXT NOT NULL,
    expires INTEGER
);
CREATE INDEX note_repo ON note(repo, kind, branch);
",
    "
CREATE TABLE touch(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    session TEXT NOT NULL,
    repo TEXT NOT NULL,
    worktree TEXT NOT NULL,
    tool TEXT NOT NULL,
    action TEXT NOT NULL,
    path TEXT,
    bytes INTEGER
);
CREATE INDEX touch_time ON touch(time);
",
    "
CREATE TABLE task_pack(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    repo TEXT NOT NULL,
    name TEXT NOT NULL,
    note TEXT,
    created INTEGER NOT NULL,
    UNIQUE(repo, name)
);
CREATE TABLE task_pack_item(
    pack_id INTEGER NOT NULL,
    position INTEGER NOT NULL,
    path TEXT NOT NULL,
    symbol TEXT,
    PRIMARY KEY(pack_id, position)
);
",
    "
ALTER TABLE ledger ADD COLUMN full_bytes INTEGER;
",
    "
CREATE INDEX touch_session ON touch(session);
",
    "
ALTER TABLE touch ADD COLUMN agent TEXT;
CREATE TABLE session_start(
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    time INTEGER NOT NULL,
    session TEXT NOT NULL,
    pid INTEGER NOT NULL,
    source TEXT NOT NULL,
    parent TEXT
);
CREATE INDEX session_start_pid ON session_start(pid);
CREATE INDEX session_start_parent ON session_start(parent);
",
    // Decision 0050: the session that wrote a note, and whether a ledger row's session id came
    // from Claude Code; older rows get it from the id's shape (Claude Code's 36 characters
    // against Beacon's own 16 hex and `cli`).
    "
ALTER TABLE note ADD COLUMN session TEXT;
ALTER TABLE ledger ADD COLUMN given INTEGER NOT NULL DEFAULT 0;
UPDATE ledger SET given = 1 WHERE length(session) = 36;
",
    // Decision 0064: why a failed call failed (`failure::KINDS`; NULL for a call that succeeded
    // and for the failed rows written before the step), and the read gate's counts by action
    // without a scan of the whole touch log.
    "
ALTER TABLE ledger ADD COLUMN failure TEXT;
CREATE INDEX touch_action ON touch(action, time);
",
];

pub struct State {
    conn: Connection,
}

/// One `locate` or `read` call. Never holds the query or any content.
pub struct Call {
    pub time: i64,
    pub session: String,
    /// The checkout's common dir and root; `None` when the caller's folder is not in one.
    pub repo: Option<String>,
    pub worktree: Option<String>,
    pub tool: String,
    pub request_bytes: usize,
    pub served_bytes: usize,
    pub tokens: usize,
    pub millis: u64,
    pub ok: bool,
    /// For `read`: the bytes of the whole files its targets resolved to, each file once.
    pub full_bytes: Option<u64>,
    /// Whether `session` is the id Claude Code gave (`CLAUDE_CODE_SESSION_ID`).
    pub given: bool,
    /// For a failed call: why, one of `failure::KINDS`.
    pub failure: Option<&'static str>,
}

impl State {
    /// Opens or creates the file and applies the steps it has not had yet.
    pub fn open(path: &Path) -> Result<State> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).with_context(|| dir.display().to_string())?;
        }
        let mut conn = Connection::open(path).with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        // A power loss may drop the last rows, a crash cannot (decision 0010); skipping the
        // fsync keeps the hooks' rows and the ledger fast.
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        let version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if version > STEPS.len() as i64 {
            bail!(
                "{} is version {version}, newer than this build knows ({})",
                path.display(),
                STEPS.len()
            );
        }
        for (i, step) in STEPS.iter().enumerate().skip(version as usize) {
            // Hooks open the file concurrently: take the write lock, then skip a step another
            // process applied meanwhile.
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let now: i64 = tx.pragma_query_value(None, "user_version", |r| r.get(0))?;
            if now > i as i64 {
                continue;
            }
            tx.execute_batch(step)?;
            tx.pragma_update(None, "user_version", i as i64 + 1)?;
            tx.commit()?;
        }
        Ok(State { conn })
    }

    /// Opens an existing file read-only; `None` if there is none.
    pub fn open_read_only(path: &Path) -> Result<Option<State>> {
        if !path.exists() {
            return Ok(None);
        }
        let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .with_context(|| path.display().to_string())?;
        conn.busy_timeout(Duration::from_secs(5))?;
        Ok(Some(State { conn }))
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.conn
    }

    pub fn record(&self, c: &Call) -> Result<()> {
        self.conn.execute(
            "INSERT INTO ledger(time, session, repo, worktree, tool, request_bytes, served_bytes,
                 tokens, millis, ok, full_bytes, given, failure)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            params![
                c.time,
                c.session,
                c.repo,
                c.worktree,
                c.tool,
                c.request_bytes as i64,
                c.served_bytes as i64,
                c.tokens as i64,
                c.millis as i64,
                c.ok,
                c.full_bytes.map(|b| b as i64),
                c.given,
                c.failure
            ],
        )?;
        Ok(())
    }

    /// What `beacon ledger` prints for the calls at or after `since` (unix seconds);
    /// `overhead` is the fixed token cost of one session; `list` is the repo list, which
    /// splits the sessions the hooks saw.
    pub fn report(
        &self,
        since: i64,
        days: u32,
        overhead: usize,
        list: &crate::registry::List,
    ) -> Result<String> {
        let mut out = self.ledger_report(since, days, overhead)?;
        if let Some(hooks) = crate::hook::report(self, since, list)? {
            out.push_str(
                "

",
            );
            out.push_str(&hooks);
        }
        Ok(out)
    }

    fn ledger_report(&self, since: i64, days: u32, overhead: usize) -> Result<String> {
        let (cli, agents): (Vec<CallRow>, Vec<CallRow>) =
            self.calls(since, None)?.into_iter().partition(|r| r.cli);
        let (tools, cli) = (by_tool(&agents), by_tool(&cli));
        if tools.is_empty() && cli.is_empty() {
            return Ok("no calls recorded".into());
        }
        let calls: u64 = tools.values().map(|t| t.calls).sum();
        let tokens: u64 = tools.values().map(|t| t.tokens).sum();
        let mut out = format!(
            "{} calls, {} tokens served to agents in the last {days} days\n\n",
            n(calls),
            n(tokens)
        );
        if tools.is_empty() {
            out.push_str("no agent calls recorded\n\n");
        } else {
            let rows = tools
                .iter()
                .map(|(name, t)| {
                    vec![
                        name.clone(),
                        n(t.calls),
                        n(t.failed),
                        n(t.bytes),
                        n(t.tokens),
                        n(percentile(t.millis.clone(), 50)),
                    ]
                })
                .collect();
            table(
                &mut out,
                &[
                    "tool",
                    "calls",
                    "failed",
                    "bytes served",
                    "tokens",
                    "median ms",
                ],
                rows,
            );
        }
        let failures = self.failures(since, None)?;
        if !failures.is_empty() {
            let rows = failures
                .into_iter()
                .map(|(tool, kind, calls)| vec![tool, kind, n(calls)])
                .collect();
            table(&mut out, &["tool", "failed because", "calls"], rows);
        }
        if let Some(w) = self.read_whole(since, None)? {
            out.push_str(&format!(
                "read served {} tokens; reading the same files whole would be {} tokens ({} of that)",
                n(w.tokens),
                n(w.whole_tokens),
                pct(w.tokens, w.whole_tokens)
            ));
            out.push_str("\n\n");
        }
        if !cli.is_empty() {
            out.push_str(&cli_line(
                cli.values().map(|t| t.calls).sum(),
                cli.values().map(|t| t.tokens).sum(),
            ));
            out.push_str("\n\n");
            let rows = cli
                .iter()
                .map(|(name, t)| {
                    vec![
                        name.clone(),
                        n(t.calls),
                        n(t.failed),
                        n(t.tokens),
                        n(percentile(t.millis.clone(), 50)),
                    ]
                })
                .collect();
            table(
                &mut out,
                &["tool", "calls", "failed", "tokens", "median ms"],
                rows,
            );
        }

        let rows = self
            .sessions(since, None, 20)?
            .into_iter()
            .map(|s| {
                vec![
                    s.session,
                    utc(s.first),
                    utc(s.last),
                    n(s.calls),
                    n(s.tokens),
                ]
            })
            .collect();
        table(
            &mut out,
            &["session", "first (UTC)", "last (UTC)", "calls", "tokens"],
            rows,
        );
        out.push_str(&format!(
            "fixed overhead per session: {} tokens (tool definitions and routing rule)",
            n(overhead as u64)
        ));
        Ok(out)
    }

    /// The ledger rows at or after `since` (unix seconds), in call order; with `repo`, only
    /// that common dir's. Empty when the file has no ledger. The command line's rows are among
    /// them, marked `cli`.
    pub fn calls(&self, since: i64, repo: Option<&str>) -> Result<Vec<CallRow>> {
        if !self.has_table("ledger")? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT time, tool, served_bytes, tokens, millis, ok, session FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) ORDER BY id",
        )?;
        let rows = stmt.query_map(params![since, repo], |r| {
            Ok(CallRow {
                time: r.get(0)?,
                tool: r.get(1)?,
                served_bytes: r.get::<_, i64>(2)? as u64,
                tokens: r.get::<_, i64>(3)? as u64,
                millis: r.get::<_, i64>(4)? as u64,
                ok: r.get(5)?,
                cli: r.get::<_, String>(6)? == crate::served::CLI,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The failed agent calls at or after `since` (unix seconds), with `repo` only that common
    /// dir's, counted per tool and failure kind (decision 0064): by tool, then most calls first.
    /// A failed row with no kind (written before state step 9, or by an older build) is
    /// `failure::UNKNOWN`. The command line's calls (`cli`) are left out.
    pub fn failures(&self, since: i64, repo: Option<&str>) -> Result<Vec<(String, String, u64)>> {
        if !self.has_table("ledger")? {
            return Ok(Vec::new());
        }
        let kind = self.failure_sql()?;
        let mut stmt = self.conn.prepare(&format!(
            "SELECT tool, {kind}, COUNT(*) FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli' AND NOT ok
             GROUP BY 1, 2 ORDER BY 1, 3 DESC, 2"
        ))?;
        let rows = stmt.query_map(params![since, repo], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get::<_, i64>(2)? as u64))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// What `read` served agents against the whole files its targets named, when some row has
    /// the figure (state step 5 and later). A comparison, not a measured saving.
    pub fn read_whole(&self, since: i64, repo: Option<&str>) -> Result<Option<ReadWhole>> {
        if !self.has_table("ledger")? {
            return Ok(None);
        }
        let has_column: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM pragma_table_info('ledger') WHERE name = 'full_bytes'",
            [],
            |r| r.get(0),
        )?;
        if has_column == 0 {
            return Ok(None);
        }
        let (rows, tokens, full): (i64, Option<i64>, Option<i64>) = self.conn.query_row(
            "SELECT COUNT(*), SUM(tokens), SUM(full_bytes) FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'
               AND full_bytes IS NOT NULL",
            params![since, repo],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if rows == 0 {
            return Ok(None);
        }
        Ok(Some(ReadWhole {
            tokens: tokens.unwrap_or(0) as u64,
            whole_tokens: (full.unwrap_or(0) as u64).div_ceil(4),
        }))
    }

    /// The `limit` sessions with the most recent calls at or after `since`, newest first; the
    /// command line's calls (`cli`) are no session.
    pub fn sessions(&self, since: i64, repo: Option<&str>, limit: usize) -> Result<Vec<Session>> {
        if !self.has_table("ledger")? {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT session, MIN(time), MAX(time), COUNT(*), SUM(tokens) FROM ledger
             WHERE time >= ?1 AND (?2 IS NULL OR repo = ?2) AND session != 'cli'
             GROUP BY session ORDER BY MAX(id) DESC LIMIT ?3",
        )?;
        let rows = stmt.query_map(params![since, repo, limit as i64], |r| {
            Ok(Session {
                session: r.get(0)?,
                first: r.get(1)?,
                last: r.get(2)?,
                calls: r.get::<_, i64>(3)? as u64,
                tokens: r.get::<_, i64>(4)? as u64,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// `beacon ledger --json` (decision 0050): each session with calls at or after `since`,
    /// newest first, only those of `only` when it names any; the command line's calls (`cli`)
    /// are no session. A file before step 8 has no `given`: it is read from the id's shape.
    pub fn ledger_json(&self, home: &Path, since: i64, only: &[String]) -> Result<Value> {
        if !self.has_table("ledger")? {
            return Ok(json!({ "sessions": [] }));
        }
        let column = |name: &str| -> Result<bool> {
            Ok(self.conn.query_row(
                "SELECT COUNT(*) FROM pragma_table_info('ledger') WHERE name = ?1",
                [name],
                |r| r.get::<_, i64>(0),
            )? > 0)
        };
        // A row an older build's daemon writes after step 8 has no `given`: its id's shape
        // tells it then too (tenth audit J7).
        let given = match column("given")? {
            true => "MAX(given OR length(session) = 36)",
            false => "MAX(length(session) = 36)",
        };
        let full = match column("full_bytes")? {
            true => "SUM(full_bytes)",
            false => "NULL",
        };
        let mut stmt = self.conn.prepare(&format!(
            "SELECT session, {given}, MIN(time), MAX(time), COUNT(*), SUM(tokens),
                    SUM(served_bytes), {full}
             FROM ledger WHERE time >= ?1 AND session != 'cli'
             GROUP BY session ORDER BY MAX(id) DESC"
        ))?;
        let rows = stmt
            .query_map([since], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)? != 0,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut tools: BTreeMap<String, serde_json::Map<String, Value>> = BTreeMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT session, tool, COUNT(*), SUM(tokens) FROM ledger
             WHERE time >= ?1 AND session != 'cli' GROUP BY session, tool ORDER BY tool",
        )?;
        let by_tool = stmt.query_map([since], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in by_tool {
            let (session, tool, calls, tokens) = row?;
            tools
                .entry(session)
                .or_default()
                .insert(tool, json!({"calls": calls, "tokens": tokens}));
        }
        // Each session's failed calls by kind (decision 0064; added to contract v1, nothing
        // renamed).
        let kind = self.failure_sql()?;
        let mut failures: HashMap<String, serde_json::Map<String, Value>> = HashMap::new();
        let mut stmt = self.conn.prepare(&format!(
            "SELECT session, {kind}, COUNT(*) FROM ledger
             WHERE time >= ?1 AND session != 'cli' AND NOT ok GROUP BY 1, 2 ORDER BY 3 DESC, 2"
        ))?;
        let failed = stmt.query_map([since], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
            ))
        })?;
        for row in failed {
            let (session, kind, calls) = row?;
            failures
                .entry(session)
                .or_default()
                .insert(kind, json!(calls));
        }
        // Each session's repo: that of its latest call with one.
        let mut repos: HashMap<String, String> = HashMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT session, repo FROM ledger
             WHERE time >= ?1 AND session != 'cli' AND repo IS NOT NULL ORDER BY id",
        )?;
        let latest = stmt.query_map([since], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in latest {
            let (session, repo) = row?;
            repos.insert(session, repo);
        }
        let mut names: HashMap<String, String> = HashMap::new();
        let mut sessions = Vec::new();
        for (session, given, first, last, calls, tokens, served, full) in rows {
            let repo = repos.remove(&session);
            if !only.is_empty() && !only.contains(&session) {
                continue;
            }
            let repo = repo.map(|dir| {
                names
                    .entry(dir.clone())
                    .or_insert_with(|| crate::repo::name_of_dir(home, &dir))
                    .clone()
            });
            let by_tool = tools.remove(&session).unwrap_or_default();
            let failures = failures.remove(&session).unwrap_or_default();
            sessions.push(json!({
                "session": session,
                "given": given,
                "repo": repo,
                "first": crate::json::time(first),
                "last": crate::json::time(last),
                "calls": calls,
                "tokens": tokens,
                "served_bytes": served,
                "full_bytes": full,
                "by_tool": by_tool,
                "failures": failures,
            }));
        }
        Ok(json!({ "sessions": sessions }))
    }

    /// Whether the table exists (a read-only open cannot create it).
    pub(crate) fn has_table(&self, name: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )? > 0)
    }

    /// A ledger row's failure kind as SQL: `failure`, or `failure::UNKNOWN` where it is NULL or
    /// the column is absent (a read-only open of a file before step 9).
    fn failure_sql(&self) -> Result<String> {
        let has: bool = self.conn.query_row(
            "SELECT COUNT(*) > 0 FROM pragma_table_info('ledger') WHERE name = 'failure'",
            [],
            |r| r.get(0),
        )?;
        let unknown = crate::failure::UNKNOWN;
        Ok(match has {
            true => format!("COALESCE(failure, '{unknown}')"),
            false => format!("'{unknown}'"),
        })
    }
}

/// One ledger row as the reports read it.
pub struct CallRow {
    pub time: i64,
    pub tool: String,
    pub served_bytes: u64,
    pub tokens: u64,
    pub millis: u64,
    pub ok: bool,
    /// A command-line call (session `served::CLI`), which no agent saw.
    pub cli: bool,
}

/// One tool's calls: counts, sums, and each call's milliseconds.
#[derive(Default)]
pub struct ToolFigures {
    pub calls: u64,
    pub failed: u64,
    pub bytes: u64,
    pub tokens: u64,
    pub millis: Vec<u64>,
}

/// The ledger rows summed per tool, by tool name.
pub fn by_tool(rows: &[CallRow]) -> BTreeMap<String, ToolFigures> {
    let mut tools: BTreeMap<String, ToolFigures> = BTreeMap::new();
    for r in rows {
        let t = tools.entry(r.tool.clone()).or_default();
        t.calls += 1;
        t.failed += u64::from(!r.ok);
        t.bytes += r.served_bytes;
        t.tokens += r.tokens;
        t.millis.push(r.millis);
    }
    tools
}

/// The line `beacon ledger` and `beacon stats activity` print for the command line's calls
/// (session `served::CLI`), which their other figures leave out.
pub fn cli_line(calls: u64, tokens: u64) -> String {
    format!(
        "command line: {} calls, {} tokens served to `beacon` commands run from a shell or a program (such as `--json` callers), not counted above",
        n(calls),
        n(tokens)
    )
}

/// `read`'s tokens served, and the tokens of the whole files its targets resolved to.
pub struct ReadWhole {
    pub tokens: u64,
    pub whole_tokens: u64,
}

/// One session's calls in a window.
pub struct Session {
    pub session: String,
    pub first: i64,
    pub last: i64,
    pub calls: u64,
    pub tokens: u64,
}

/// `YYYY-MM-DD HH:MM:SS` for unix seconds.
pub(crate) fn utc(t: i64) -> String {
    crate::report::unix_ymd_hms(t, ' ')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(session: &str, tool: &str, ok: bool) -> Call {
        Call {
            time: 1_700_000_000,
            session: session.into(),
            repo: Some("/r/.git".into()),
            worktree: Some("/r".into()),
            tool: tool.into(),
            request_bytes: 20,
            served_bytes: 400,
            tokens: 100,
            millis: 7,
            ok,
            full_bytes: None,
            given: false,
            failure: None,
        }
    }

    /// WAL with `synchronous=NORMAL` (1): a ledger row does not fsync the WAL (decision 0010).
    #[test]
    fn the_state_file_is_opened_with_synchronous_normal() {
        let dir = std::env::temp_dir().join(format!("beacon-state-sync-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let state = State::open(&dir.join("state.db")).unwrap();
        let mode: i64 = state
            .conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        let journal: String = state
            .conn
            .pragma_query_value(None, "journal_mode", |r| r.get(0))
            .unwrap();
        assert_eq!((mode, journal.as_str()), (1, "wal"));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Writes a ledger row as a build before step 5 did, without `full_bytes`.
    fn record_v4(state: &State, c: &Call) {
        state
            .conn
            .execute(
                "INSERT INTO ledger(time, session, repo, worktree, tool, request_bytes,
                     served_bytes, tokens, millis, ok)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    c.time,
                    c.session,
                    c.repo,
                    c.worktree,
                    c.tool,
                    c.request_bytes as i64,
                    c.served_bytes as i64,
                    c.tokens as i64,
                    c.millis as i64,
                    c.ok
                ],
            )
            .unwrap();
    }

    #[test]
    fn opening_twice_keeps_rows_and_does_not_rerun_the_step() {
        let dir = std::env::temp_dir().join(format!("beacon-state-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.db");
        State::open(&path)
            .unwrap()
            .record(&call("s1", "locate", true))
            .unwrap();
        let state = State::open(&path).unwrap();
        state.record(&call("s1", "read", false)).unwrap();
        let version: i64 = state
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        let ids: Vec<i64> = state
            .conn
            .prepare("SELECT id FROM ledger ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(ids, [1, 2]);
        drop(state);

        let ro = State::open_read_only(&path).unwrap().unwrap();
        let report = ro.report(0, 14, 500, &Default::default()).unwrap();
        assert!(
            report.starts_with("2 calls, 200 tokens served to agents in the last 14 days"),
            "{report}"
        );
        assert!(
            report.contains("| read | 1 | 1 | 400 | 100 | 7 |"),
            "{report}"
        );
        assert!(
            report.contains("| s1 | 2023-11-14 22:13:20 | 2023-11-14 22:13:20 | 2 | 200 |"),
            "{report}"
        );
        assert!(report.ends_with(
            "fixed overhead per session: 500 tokens (tool definitions and routing rule)"
        ));
        assert_eq!(
            ro.report(1_800_000_000, 14, 500, &Default::default())
                .unwrap(),
            "no calls recorded"
        );
        drop(ro);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_2_adds_notes_and_keeps_the_ledger() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        // A file as a version-1 build left it.
        let v1 = Connection::open(&path).unwrap();
        v1.execute_batch(STEPS[0]).unwrap();
        v1.pragma_update(None, "user_version", 1).unwrap();
        drop(v1);
        let old = State {
            conn: Connection::open(&path).unwrap(),
        };
        record_v4(&old, &call("s1", "locate", true));
        record_v4(&old, &call("s1", "read", true));
        drop(old);

        let state = State::open(&path).unwrap();
        let version: i64 = state
            .conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(version, 9);
        let rows: i64 = state
            .conn
            .query_row("SELECT COUNT(*) FROM ledger", [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 2);
        let notes: i64 = state
            .conn
            .query_row("SELECT COUNT(*) FROM note", [], |r| r.get(0))
            .unwrap();
        assert_eq!(notes, 0);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_3_adds_touch_and_keeps_ledger_and_notes() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        // A file as a version-2 build left it.
        let v2 = Connection::open(&path).unwrap();
        v2.execute_batch(STEPS[0]).unwrap();
        v2.execute_batch(STEPS[1]).unwrap();
        v2.pragma_update(None, "user_version", 2).unwrap();
        v2.execute(
            "INSERT INTO note(time, repo, branch, kind, text, pointers)
             VALUES (1, '/r/.git', 'main', 'handoff', 'next: tests', '[]')",
            [],
        )
        .unwrap();
        let old = State { conn: v2 };
        record_v4(&old, &call("s1", "locate", true));
        drop(old);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(count("SELECT COUNT(*) FROM ledger"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM note WHERE text = 'next: tests'"),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM touch"), 0);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_4_adds_task_packs_and_keeps_ledger_notes_and_touch() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        // A file as a version-3 build left it.
        let v3 = Connection::open(&path).unwrap();
        for step in &STEPS[..3] {
            v3.execute_batch(step).unwrap();
        }
        v3.pragma_update(None, "user_version", 3).unwrap();
        v3.execute(
            "INSERT INTO note(time, repo, branch, kind, text, pointers)
             VALUES (1, '/r/.git', 'main', 'decision', 'keep it', '[]')",
            [],
        )
        .unwrap();
        v3.execute(
            "INSERT INTO touch(time, session, repo, worktree, tool, action, path)
             VALUES (1, 's1', '/r/.git', '/r', 'Read', 'read', 'a.ts')",
            [],
        )
        .unwrap();
        let old = State { conn: v3 };
        record_v4(&old, &call("s1", "locate", true));
        drop(old);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(count("SELECT COUNT(*) FROM ledger"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM note WHERE text = 'keep it'"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM touch WHERE path = 'a.ts'"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM task_pack"), 0);
        assert_eq!(count("SELECT COUNT(*) FROM task_pack_item"), 0);
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_5_adds_full_bytes_and_keeps_the_rows() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v4-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        // A file as a version-4 build left it.
        let v4 = Connection::open(&path).unwrap();
        for step in &STEPS[..4] {
            v4.execute_batch(step).unwrap();
        }
        v4.pragma_update(None, "user_version", 4).unwrap();
        v4.execute(
            "INSERT INTO task_pack(repo, name, created) VALUES ('/r/.git', 'fix', 1)",
            [],
        )
        .unwrap();
        let old = State { conn: v4 };
        record_v4(&old, &call("s1", "read", true));
        // A step-4 file reports without the read line.
        assert!(
            !old.report(0, 14, 500, &Default::default())
                .unwrap()
                .contains("whole")
        );
        drop(old);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(
            count("SELECT COUNT(*) FROM ledger WHERE full_bytes IS NULL"),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM task_pack"), 1);
        // Old rows have no figure, so there is still no read line.
        assert!(
            !state
                .report(0, 14, 500, &Default::default())
                .unwrap()
                .contains("whole")
        );
        let mut read = call("s1", "read", true);
        read.full_bytes = Some(3999);
        state.record(&read).unwrap();
        let report = state.report(0, 14, 500, &Default::default()).unwrap();
        assert!(
            report.contains(
                "read served 100 tokens; reading the same files whole would be 1,000 tokens (10.0% of that)\n"
            ),
            "{report}"
        );
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn step_6_indexes_touch_by_session_for_the_latest_worktree() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        // A file as a version-5 build left it.
        let v5 = Connection::open(&path).unwrap();
        for step in &STEPS[..5] {
            v5.execute_batch(step).unwrap();
        }
        v5.pragma_update(None, "user_version", 5).unwrap();
        for (session, worktree) in [("s1", "/a"), ("s2", "/b"), ("s1", "/c"), ("s2", "/a")] {
            v5.execute(
                "INSERT INTO touch(time, session, repo, worktree, tool, action)
                 VALUES (1, ?1, '/r/.git', ?2, 'Read', 'read')",
                [session, worktree],
            )
            .unwrap();
        }
        drop(v5);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(count("SELECT COUNT(*) FROM touch"), 4);
        let last = |s: &str| crate::hook::last_worktree(&state, s).unwrap();
        assert_eq!(last("s1").as_deref(), Some("/c"));
        assert_eq!(last("s2").as_deref(), Some("/a"));
        assert_eq!(last("s3"), None);
        // One row read through the index, newest first, without a sort.
        let plan: Vec<String> = state
            .conn
            .prepare(
                "EXPLAIN QUERY PLAN
                 SELECT worktree FROM touch WHERE session = 's1' AND agent IS NULL
                 ORDER BY id DESC LIMIT 1",
            )
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(plan.iter().any(|p| p.contains("touch_session")), "{plan:?}");
        assert!(!plan.iter().any(|p| p.contains("TEMP B-TREE")), "{plan:?}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Step 7 (fourth audit M3, M5): `touch.agent` and `session_start`. The follow takes the
    /// main agent's rows only, and the rows of the sessions a `/clear` started after it in the
    /// same Claude Code process, newest first.
    #[test]
    fn step_7_follows_the_main_agent_and_sessions_after_a_clear() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v6-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        let v6 = Connection::open(&path).unwrap();
        for step in &STEPS[..6] {
            v6.execute_batch(step).unwrap();
        }
        v6.pragma_update(None, "user_version", 6).unwrap();
        v6.execute(
            "INSERT INTO touch(time, session, repo, worktree, tool, action)
             VALUES (1, 'old', '/r/.git', '/old', 'Read', 'read')",
            [],
        )
        .unwrap();
        drop(v6);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        let last = |s: &str| crate::hook::last_worktree(&state, s).unwrap();
        // A row written before the step counts as the main agent's.
        assert_eq!(last("old").as_deref(), Some("/old"));
        let touch = |session: &str, worktree: &str, agent: Option<&str>| {
            state
                .conn
                .execute(
                    "INSERT INTO touch(time, session, repo, worktree, tool, action, agent)
                     VALUES (1, ?1, '/r/.git', ?2, 'Read', 'read', ?3)",
                    params![session, worktree, agent],
                )
                .unwrap();
        };
        let start = |session: &str, pid: i64, source: &str, parent: Option<&str>| {
            state
                .conn
                .execute(
                    "INSERT INTO session_start(time, session, pid, source, parent)
                     VALUES (1, ?1, ?2, ?3, ?4)",
                    params![session, pid, source, parent],
                )
                .unwrap();
        };
        // M5: a subagent's newer row does not take over the main agent's.
        touch("s1", "/main", None);
        touch("s1", "/isolated", Some("agent-1"));
        assert_eq!(last("s1").as_deref(), Some("/main"));
        // M3: after a clear, the new session's rows win; before it has any, the old ones.
        start("s1", 7, "startup", None);
        start("s2", 7, "clear", Some("s1"));
        assert_eq!(last("s1").as_deref(), Some("/main"));
        touch("s2", "/after", None);
        assert_eq!(last("s1").as_deref(), Some("/after"));
        start("s3", 7, "clear", Some("s2"));
        touch("s3", "/third", None);
        assert_eq!(last("s1").as_deref(), Some("/third"));
        // The new session itself does not look back.
        assert_eq!(last("s2").as_deref(), Some("/third"));
        assert_eq!(last("s3").as_deref(), Some("/third"));
        // Two sessions after one: which is this MCP process's cannot be told; stop before.
        start("t1", 9, "startup", None);
        touch("t1", "/t", None);
        start("t2", 9, "clear", Some("t1"));
        start("u2", 9, "clear", Some("t1"));
        touch("t2", "/t2", None);
        assert_eq!(last("t1").as_deref(), Some("/t"));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The ledger's hook lines split the sessions the hooks saw by the repo list: on
    /// 2026-11-19 one line said 12 of 483 sessions called Beacon, 464 of them in throwaway repos
    /// no list named, which a test harness ran headless sessions in. Repos listed and active
    /// lead; unlisted repos Beacon serves (the default policy) come next, and lead when the
    /// hooks saw no session in a listed repo; paused and ignored repos last. The action table
    /// counts the leading line's repos.
    #[test]
    fn the_hook_line_splits_sessions_by_the_repo_list() {
        let dir = std::env::temp_dir().join(format!("beacon-state-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.db");
        let state = State::open(&path).unwrap();
        let rows = [
            ("a", "/r/.git", None, "start", None),
            ("a", "/r/.git", Some("agent-1"), "start", None),
            ("a", "/r/.git", None, "read", Some(100)),
            ("b", "/R/.git/", None, "start", None),
            ("f", "/r/.git", None, "start", None),
            ("f", "/tmp/x/.git", None, "start", None),
            ("c", "/tmp/x/.git", None, "read", Some(7)),
            ("d", "/tmp/y/.git", None, "start", None),
            ("e", "/p/.git", None, "start", None),
        ];
        for (session, repo, agent, action, bytes) in rows {
            state
                .conn
                .execute(
                    "INSERT INTO touch(time, session, repo, worktree, tool, action, agent, bytes)
                     VALUES (1700000000, ?1, ?2, '/w', 'Read', ?3, ?4, ?5)",
                    params![session, repo, action, agent, bytes],
                )
                .unwrap();
        }
        for session in ["a", "c", "cli"] {
            state.record(&call(session, "locate", true)).unwrap();
        }
        let listed =
            "[[repo]]\npath = \"/r/.git\"\n\n[[repo]]\npath = \"/p/.git\"\npaused = true\n";
        let report = |list: &str| {
            let list = crate::registry::parse(list).unwrap();
            state.report(0, 14, 500, &list).unwrap()
        };
        let r = report(listed);
        assert!(
            r.contains(
                "sessions the hooks saw in repos listed and active: 3, of which 1 (33.3%) called a Beacon tool (a subagent counts with its session)\n\
                 sessions the hooks saw only in unlisted repos Beacon serves (unlisted repos tracked): 2, of which 1 (50.0%) called a Beacon tool\n\
                 sessions the hooks saw only in repos Beacon does not serve (paused, or unlisted while unlisted repos are ignored): 1, of which 0 (0.0%) called a Beacon tool\n\n\
                 what the hooks recorded in repos listed and active:\n\n"
            ),
            "{r}"
        );
        // The read in the unlisted repo is not in the listed repos' table.
        assert!(r.contains("| read | 1 | 100 | 0 | - |"), "{r}");
        // Unlisted repos ignored: they join the paused one.
        let r = report(&format!("unlisted = \"ignore\"\n{listed}"));
        assert!(
            r.contains(
                "sessions the hooks saw in repos listed and active: 3, of which 1 (33.3%) called a Beacon tool (a subagent counts with its session)\n\
                 sessions the hooks saw only in repos Beacon does not serve (paused, or unlisted while unlisted repos are ignored): 3, of which 1 (33.3%) called a Beacon tool\n\n"
            ),
            "{r}"
        );
        // No repo listed, unlisted repos tracked (a fresh `beacon init`): every session is
        // served, and leads.
        let r = report("");
        assert!(
            r.contains(
                "sessions the hooks saw in unlisted repos Beacon serves (none in repos listed and active): 6, of which 2 (33.3%) called a Beacon tool (a subagent counts with its session)\n\n\
                 what the hooks recorded in unlisted repos Beacon serves:\n\n"
            ),
            "{r}"
        );
        assert!(r.contains("| read | 2 | 107 | 0 | - |"), "{r}");
        assert!(!r.contains("only in"), "{r}");
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Step 8 (decision 0050): notes get `session`, ledger rows `given`, which rows written
    /// before the step take from the id's shape: Claude Code's 36 characters, not Beacon's own
    /// 16 hex or `cli`. Before the step is applied, a read-only open reads it the same way.
    #[test]
    fn step_8_adds_note_sessions_and_infers_given_for_old_rows() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v7-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        let v7 = Connection::open(&path).unwrap();
        for step in &STEPS[..7] {
            v7.execute_batch(step).unwrap();
        }
        v7.pragma_update(None, "user_version", 7).unwrap();
        v7.execute(
            "INSERT INTO note(time, repo, branch, kind, text, pointers)
             VALUES (1, '/r/.git', 'main', 'decision', 'keep it', '[]')",
            [],
        )
        .unwrap();
        let old = State { conn: v7 };
        let claude = "58843f75-578d-4897-b98e-5859350d9bf7";
        for session in [claude, "0123456789abcdef", "cli"] {
            record_v4(&old, &call(session, "locate", true));
        }
        drop(old);
        let given = |state: &State| -> Vec<(String, bool)> {
            let v = state.ledger_json(&dir, 0, &[]).unwrap();
            v["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    (
                        s["session"].as_str().unwrap().to_string(),
                        s["given"].as_bool().unwrap(),
                    )
                })
                .collect()
        };
        let expected = vec![
            ("0123456789abcdef".to_string(), false),
            (claude.to_string(), true),
        ];
        let ro = State::open_read_only(&path).unwrap().unwrap();
        assert_eq!(given(&ro), expected);
        drop(ro);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(count("SELECT COUNT(*) FROM ledger WHERE given = 1"), 1);
        assert_eq!(
            count("SELECT COUNT(*) FROM note WHERE text = 'keep it' AND session IS NULL"),
            1
        );
        assert_eq!(given(&state), expected);
        // A row recorded now keeps what the daemon said, whatever the id's shape.
        let mut short = call("given-but-short", "read", true);
        short.given = true;
        state.record(&short).unwrap();
        assert_eq!(given(&state)[0], ("given-but-short".to_string(), true));
        // A daemon of the older build still running writes rows without `given` after the step:
        // a Claude Code id is given all the same (tenth audit J7).
        let late = "11111111-2222-3333-4444-555555555555";
        record_v4(&state, &call(late, "read", true));
        assert_eq!(given(&state)[0], (late.to_string(), true));
        drop(state);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Step 9 (decision 0064): a failed call keeps its kind; a failed row from before the step
    /// (or from an older build) is `unknown`, also when read before the step; the read gate's
    /// counts go through the new index on `touch(action, time)`.
    #[test]
    fn step_9_adds_failure_kinds_and_indexes_touch_by_action() {
        let dir = std::env::temp_dir().join(format!("beacon-state-v8-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("state.db");
        let v8 = Connection::open(&path).unwrap();
        for step in &STEPS[..8] {
            v8.execute_batch(step).unwrap();
        }
        v8.pragma_update(None, "user_version", 8).unwrap();
        let old = State { conn: v8 };
        let claude = "58843f75-578d-4897-b98e-5859350d9bf7";
        record_v4(&old, &call(claude, "read", false));
        record_v4(&old, &call(claude, "read", true));
        drop(old);
        let ro = State::open_read_only(&path).unwrap().unwrap();
        assert_eq!(
            ro.failures(0, None).unwrap(),
            [("read".to_string(), "unknown".to_string(), 1)]
        );
        assert_eq!(
            ro.ledger_json(&dir, 0, &[]).unwrap()["sessions"][0]["failures"],
            json!({"unknown": 1})
        );
        drop(ro);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 9);
        assert_eq!(
            count("SELECT COUNT(*) FROM ledger WHERE failure IS NULL"),
            2
        );
        for (tool, kind) in [
            ("pack", "no-modules"),
            ("read", "no-such-file"),
            ("read", "no-such-file"),
            ("read", "stale-pointer"),
        ] {
            let mut c = call(claude, tool, false);
            c.failure = Some(kind);
            state.record(&c).unwrap();
        }
        assert_eq!(
            state.failures(0, None).unwrap(),
            [
                ("pack".to_string(), "no-modules".to_string(), 1),
                ("read".to_string(), "no-such-file".to_string(), 2),
                ("read".to_string(), "stale-pointer".to_string(), 1),
                ("read".to_string(), "unknown".to_string(), 1),
            ]
        );
        assert!(state.failures(0, Some("/other/.git")).unwrap().is_empty());
        let report = state.report(0, 14, 500, &Default::default()).unwrap();
        assert!(
            report.contains(
                "| tool | failed because | calls |\n|---|---|---|\n\
                 | pack | no-modules | 1 |\n| read | no-such-file | 2 |\n\
                 | read | stale-pointer | 1 |\n| read | unknown | 1 |\n"
            ),
            "{report}"
        );
        let v = state.ledger_json(&dir, 0, &[]).unwrap();
        assert_eq!(
            v["sessions"][0]["failures"],
            json!({"no-such-file": 2, "no-modules": 1, "stale-pointer": 1, "unknown": 1})
        );
        // The read gate's counts (`stats.savings`) read the index, not the whole log: the
        // statements it runs, for every repo and for one.
        let [first, counts] = crate::stats::gate_sql();
        let plan = |sql: &str, params: &[&dyn rusqlite::ToSql]| -> Vec<String> {
            state
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap()
                .query_map(params, |r| r.get(3))
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap()
        };
        let repo: Option<&str> = Some("/r/.git");
        for p in [
            plan(&first, &[&None::<&str>]),
            plan(&first, &[&repo]),
            plan(&counts, &[&0, &None::<&str>]),
            plan(&counts, &[&0, &repo]),
        ] {
            assert!(p.iter().any(|p| p.contains("touch_action")), "{p:?}");
        }
        drop(state);
        // A session that never failed has an empty object.
        let fine = State::open(&path).unwrap();
        fine.record(&call("0123456789abcdef", "locate", true))
            .unwrap();
        let v = fine.ledger_json(&dir, 0, &[]).unwrap();
        assert_eq!(v["sessions"][0]["failures"], json!({}));
        drop(fine);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_file_is_refused_not_dropped() {
        let dir = std::env::temp_dir().join(format!("beacon-state-new-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("state.db");
        State::open(&path)
            .unwrap()
            .conn
            .pragma_update(None, "user_version", 99)
            .unwrap();
        assert!(State::open(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
