//! `<home>/state.db`: data that cannot be rebuilt from git (the usage ledger, notes, the hook log
//! and task packs). Never dropped:
//! `PRAGMA user_version` counts the steps applied, and new steps only add.

use crate::report::{n, pct, percentile, table};
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, params};
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// Step `i` takes the file from version `i` to `i + 1`. Append only; never edit a step.
const STEPS: &[&str] = &[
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
                 tokens, millis, ok, full_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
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
                c.full_bytes.map(|b| b as i64)
            ],
        )?;
        Ok(())
    }

    /// What `beacon ledger` prints for the calls at or after `since` (unix seconds);
    /// `overhead` is the fixed token cost of one session.
    pub fn report(&self, since: i64, days: u32, overhead: usize) -> Result<String> {
        let mut out = self.ledger_report(since, days, overhead)?;
        if let Some(hooks) = crate::hook::report(self, since)? {
            out.push_str(
                "

",
            );
            out.push_str(&hooks);
        }
        Ok(out)
    }

    fn ledger_report(&self, since: i64, days: u32, overhead: usize) -> Result<String> {
        if !self.has_table("ledger")? {
            return Ok("no calls recorded".into());
        }
        let mut stmt = self.conn.prepare(
            "SELECT tool, served_bytes, tokens, millis, ok FROM ledger WHERE time >= ?1 ORDER BY id",
        )?;
        let rows = stmt.query_map([since], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u64,
                r.get::<_, i64>(2)? as u64,
                r.get::<_, i64>(3)? as u64,
                r.get::<_, bool>(4)?,
            ))
        })?;
        // Per tool: calls, failed, bytes, tokens, each call's millis.
        let mut tools: HashMap<String, (u64, u64, u64, u64, Vec<u64>)> = HashMap::new();
        for row in rows {
            let (tool, bytes, tokens, millis, ok) = row?;
            let t = tools.entry(tool).or_default();
            t.0 += 1;
            t.1 += u64::from(!ok);
            t.2 += bytes;
            t.3 += tokens;
            t.4.push(millis);
        }
        if tools.is_empty() {
            return Ok("no calls recorded".into());
        }
        let calls: u64 = tools.values().map(|t| t.0).sum();
        let tokens: u64 = tools.values().map(|t| t.3).sum();
        let mut out = format!(
            "{} calls, {} tokens served in the last {days} days\n\n",
            n(calls),
            n(tokens)
        );
        let mut names: Vec<&String> = tools.keys().collect();
        names.sort();
        let rows = names
            .into_iter()
            .map(|name| {
                let t = &tools[name];
                vec![
                    name.clone(),
                    n(t.0),
                    n(t.1),
                    n(t.2),
                    n(t.3),
                    n(percentile(t.4.clone(), 50)),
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
        if let Some(line) = self.read_line(since)? {
            out.push_str(&line);
            out.push_str("\n\n");
        }

        let mut stmt = self.conn.prepare(
            "SELECT session, MIN(time), MAX(time), COUNT(*), SUM(tokens) FROM ledger
             WHERE time >= ?1 GROUP BY session ORDER BY MAX(id) DESC LIMIT 20",
        )?;
        let rows = stmt
            .query_map([since], |r| {
                Ok(vec![
                    r.get::<_, String>(0)?,
                    utc(r.get(1)?),
                    utc(r.get(2)?),
                    n(r.get::<_, i64>(3)? as u64),
                    n(r.get::<_, i64>(4)? as u64),
                ])
            })?
            .collect::<rusqlite::Result<_>>()?;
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

    /// What `read` served against the whole files its targets named, when some row has the
    /// figure (state step 5 and later).
    fn read_line(&self, since: i64) -> Result<Option<String>> {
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
             WHERE time >= ?1 AND full_bytes IS NOT NULL",
            [since],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if rows == 0 {
            return Ok(None);
        }
        let tokens = tokens.unwrap_or(0) as u64;
        let whole = (full.unwrap_or(0) as u64).div_ceil(4);
        Ok(Some(format!(
            "read served {} tokens; reading the same files whole would be {} tokens ({} of that)",
            n(tokens),
            n(whole),
            pct(tokens, whole)
        )))
    }

    /// Whether the table exists (a read-only open cannot create it).
    pub(crate) fn has_table(&self, name: &str) -> Result<bool> {
        Ok(self.conn.query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )? > 0)
    }
}

/// `YYYY-MM-DD HH:MM:SS` for unix seconds.
pub(crate) fn utc(t: i64) -> String {
    let t =
        time::OffsetDateTime::from_unix_timestamp(t).unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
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
        }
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
        assert_eq!(version, 5);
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
        let report = ro.report(0, 14, 500).unwrap();
        assert!(
            report.starts_with("2 calls, 200 tokens served in the last 14 days"),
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
            ro.report(1_800_000_000, 14, 500).unwrap(),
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
        assert_eq!(version, 5);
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
        assert_eq!(count("PRAGMA user_version"), 5);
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
        assert_eq!(count("PRAGMA user_version"), 5);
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
        assert!(!old.report(0, 14, 500).unwrap().contains("whole"));
        drop(old);

        let state = State::open(&path).unwrap();
        let count = |sql: &str| -> i64 { state.conn.query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("PRAGMA user_version"), 5);
        assert_eq!(
            count("SELECT COUNT(*) FROM ledger WHERE full_bytes IS NULL"),
            1
        );
        assert_eq!(count("SELECT COUNT(*) FROM task_pack"), 1);
        // Old rows have no figure, so there is still no read line.
        assert!(!state.report(0, 14, 500).unwrap().contains("whole"));
        let mut read = call("s1", "read", true);
        read.full_bytes = Some(3999);
        state.record(&read).unwrap();
        let report = state.report(0, 14, 500).unwrap();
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
