//! What sessions did in a repo, for the card map (decision 0081): `stats.recent`, the sessions
//! of the last days that edited files, and `stats.heat`, the read and edit rows per file, both
//! from the hooks' `touch` log in `<home>/state.db`, read on the side read-only connection
//! (decision 0030) and kept until the largest `touch.id` moves; and the files agents missed,
//! from the newest misses report's `missed_files` (decision 0034). The board lays the heat, the
//! missed files and a session's edits on its cards (`board::lay_activity`). See docs/ui.md#board.

use crate::profile::same_dir;
use crate::state::State;
use anyhow::Result;
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::Hash;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The days Recent work looks back by default.
pub const RECENT_DAYS: u64 = 7;
/// The days the heat counts by default.
pub const HEAT_DAYS: u64 = 14;
/// Answers kept per map; past that the kept ones are dropped.
const KEEP: usize = 64;

/// Per file, its read and edit rows.
pub(crate) type Heat = HashMap<String, [u64; 2]>;

/// A file of the newest misses report: its path, how often it was touched next after a `locate`
/// answer that did not rank it first, and the best place an answer gave it (none: never named).
pub(crate) struct Missed {
    pub(crate) path: String,
    pub(crate) count: u64,
    pub(crate) best_rank: Option<u64>,
}

type RecentKey = (PathBuf, String, u64);
type HeatKey = (PathBuf, String, u64, Option<String>);
type Stamped<T> = ((i64, (i64, i64)), Arc<T>);
static RECENT: LazyLock<Mutex<HashMap<RecentKey, Stamped<Value>>>> =
    LazyLock::new(Default::default);
static HEAT: LazyLock<Mutex<HashMap<HeatKey, Stamped<Heat>>>> = LazyLock::new(Default::default);
/// The newest misses report read: its file, its time and size, and its missed files per repo.
type KeptReport = (PathBuf, Option<std::time::SystemTime>, u64);
type ByRepo = Arc<Vec<(String, Arc<Vec<Missed>>)>>;
static MISSED: LazyLock<Mutex<Option<(KeptReport, ByRepo)>>> = LazyLock::new(Default::default);

/// The kept value for `key`, read again with `read` when its stamp moved.
fn kept<K: Hash + Eq, T>(
    map: &Mutex<HashMap<K, Stamped<T>>>,
    key: K,
    stamp: (i64, (i64, i64)),
    read: impl FnOnce() -> Result<T>,
) -> Result<Arc<T>> {
    if let Some((at, v)) = map.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *at == stamp
    {
        return Ok(v.clone());
    }
    let v = Arc::new(read()?);
    let mut kept = map.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= KEEP {
        kept.clear();
    }
    kept.insert(key, (stamp, v.clone()));
    Ok(v)
}

/// The largest `touch.id`, 0 with no row or no table.
fn touch_stamp(state: &State) -> Result<i64> {
    if !state.has_table("touch")? {
        return Ok(0);
    }
    Ok(state
        .conn()
        .query_row("SELECT COALESCE(MAX(id), 0) FROM touch", [], |r| r.get(0))?)
}

/// One session's edits while they are gathered.
#[derive(Default)]
struct Session {
    first: i64,
    last: i64,
    worktree: String,
    edits: u64,
    files: BTreeSet<String>,
    agents: BTreeMap<String, Agent>,
}

/// A subagent's first edit's time, its edits and its files.
type Agent = (i64, u64, BTreeSet<String>);

/// `stats.recent`: the sessions that edited files of the repo `repo` (a common dir as the
/// rows store it) in the last `days` days, newest first: when (unix seconds), the worktree when
/// it edited in a linked one (that of its newest edit), every file it edited, its subagents'
/// edits apart, and the first 160 characters of its newest handoff note in the repo. Kept until
/// the largest `touch.id` or the notes move.
pub(crate) fn recent(
    state: &State,
    home: &Path,
    repo: &str,
    days: u64,
    now: i64,
) -> Result<Arc<Value>> {
    let stamp = (touch_stamp(state)?, crate::note::stamp(state)?);
    let key = (home.to_path_buf(), repo.to_string(), days);
    kept(&RECENT, key, stamp, || read_recent(state, repo, days, now))
}

fn read_recent(state: &State, repo: &str, days: u64, now: i64) -> Result<Value> {
    let since = now - days as i64 * 86_400;
    let mut sessions: HashMap<String, Session> = HashMap::new();
    if state.has_table("touch")? {
        // `touch_action` (action, time) finds the window's edits.
        let mut stmt = state.conn().prepare(
            "SELECT session, agent, worktree, path, time FROM touch
             WHERE action = 'edit' AND time >= ?1 AND repo = ?2 AND path IS NOT NULL ORDER BY id",
        )?;
        let rows = stmt.query_map(params![since, repo], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, Option<String>>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
            ))
        })?;
        for row in rows {
            let (session, agent, worktree, path, time) = row?;
            let s = sessions.entry(session).or_insert_with(|| Session {
                first: time,
                ..Session::default()
            });
            s.first = s.first.min(time);
            s.last = s.last.max(time);
            s.worktree = worktree;
            s.edits += 1;
            if let Some(agent) = agent {
                let a = s.agents.entry(agent).or_insert((time, 0, BTreeSet::new()));
                a.1 += 1;
                a.2.insert(path.clone());
            }
            s.files.insert(path);
        }
    }
    // Each session's newest handoff in the repo (decision 0050: a note keeps its session).
    let mut notes: HashMap<String, String> = HashMap::new();
    if !sessions.is_empty() {
        let mut stmt = state.conn().prepare(
            "SELECT session, text FROM note WHERE repo = ?1 AND kind = 'handoff'
               AND session IS NOT NULL ORDER BY time DESC, id DESC",
        )?;
        for row in stmt.query_map([repo], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })? {
            let (session, text) = row?;
            if sessions.contains_key(&session) && !notes.contains_key(&session) {
                notes.insert(session, text);
            }
        }
    }
    let main = same_dir(repo.strip_suffix("/.git").unwrap_or(repo));
    let mut list: Vec<(String, Session)> = sessions.into_iter().collect();
    list.sort_by(|a, b| b.1.last.cmp(&a.1.last).then(a.0.cmp(&b.0)));
    let sessions: Vec<Value> = list
        .into_iter()
        .map(|(id, s)| {
            let mut agents: Vec<(String, Agent)> = s.agents.into_iter().collect();
            agents.sort_by(|a, b| a.1.0.cmp(&b.1.0).then(a.0.cmp(&b.0)));
            json!({
                "session": id,
                "first": s.first,
                "last": s.last,
                "worktree": (same_dir(&s.worktree) != main).then_some(&s.worktree),
                "files": s.files,
                "edits": s.edits,
                "agents": agents.into_iter().map(|(agent, (_, edits, files))| json!({
                    "agent": agent, "edits": edits, "files": files,
                })).collect::<Vec<_>>(),
                "note": notes.get(&id).and_then(|t| crate::board::one_line(t)),
            })
        })
        .collect();
    Ok(json!({"days": days, "since": since, "sessions": sessions}))
}

/// The heat's rows of the window, through `touch(action, time)`.
const HEAT_SQL: &str = "SELECT path, action = 'edit', COUNT(*) FROM touch
     WHERE action IN ('read', 'edit') AND time >= ?1 AND repo = ?2 AND path IS NOT NULL
     GROUP BY 1, 2";
/// One session's heat, through `touch(session)` (audit 48 WO-2): the unary `+` keeps the
/// planner off `touch_action`, which would read every row of the window to keep one session's.
const SESSION_HEAT_SQL: &str = "SELECT path, action = 'edit', COUNT(*) FROM touch
     WHERE session = ?3 AND +action IN ('read', 'edit') AND +time >= ?1 AND repo = ?2
       AND path IS NOT NULL
     GROUP BY 1, 2";

/// `stats.heat`: per repo-relative path, the read and edit rows of the repo `repo` in the last
/// `days` days, every worktree's rows by the same path; only the rows of `session` when given.
/// Shell rows name no file and are not counted. Kept until the largest `touch.id` moves.
pub(crate) fn heat(
    state: &State,
    home: &Path,
    repo: &str,
    days: u64,
    session: Option<&str>,
    now: i64,
) -> Result<Arc<Heat>> {
    let stamp = (touch_stamp(state)?, (0, 0));
    let key = (
        home.to_path_buf(),
        repo.to_string(),
        days,
        session.map(str::to_string),
    );
    kept(&HEAT, key, stamp, || {
        let mut heat = Heat::new();
        if !state.has_table("touch")? {
            return Ok(heat);
        }
        let read = |sql: &str, p: &[&dyn rusqlite::ToSql]| -> Result<Vec<(String, bool, i64)>> {
            let mut stmt = state.conn().prepare(sql)?;
            let rows = stmt
                .query_map(p, |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            Ok(rows)
        };
        let since = now - days as i64 * 86_400;
        let rows = match session {
            None => read(HEAT_SQL, params![since, repo])?,
            Some(s) => read(SESSION_HEAT_SQL, params![since, repo, s])?,
        };
        for (path, edit, n) in rows {
            heat.entry(path).or_default()[usize::from(edit)] += n as u64;
        }
        Ok(heat)
    })
}

/// The step of the heat bar for `rows` read and edit rows: none, then 1, up to 3, up to 10, up
/// to 30, more, so a step means the same on every board.
pub(crate) fn heat_step(rows: u64) -> u8 {
    match rows {
        0 => 0,
        1 => 1,
        2..=3 => 2,
        4..=10 => 3,
        11..=30 => 4,
        _ => 5,
    }
}

/// The missed files of the repo `repo` (a common dir) in the newest misses report
/// (`<home>/reports/misses-<date>.json`), as `stats.misses` finds it; none when there is no
/// report, it cannot be read, or it has no `missed_files` (a report written before 0.3.0). Kept
/// until the newest report's file, time or size changes.
pub(crate) fn missed(home: &Path, repo: &str) -> Arc<Vec<Missed>> {
    let Some((file, _)) = crate::stats::reports(&home.join("reports"), "misses-", ".json")
        .into_iter()
        .next()
    else {
        return Arc::default();
    };
    let meta = std::fs::metadata(&file).ok();
    let stamp = (
        file.clone(),
        meta.as_ref().and_then(|m| m.modified().ok()),
        meta.map_or(0, |m| m.len()),
    );
    let mut kept = MISSED.lock().unwrap_or_else(|e| e.into_inner());
    let by_repo = match kept.as_ref() {
        Some((at, v)) if *at == stamp => v.clone(),
        _ => {
            let v = Arc::new(read_missed(&file));
            *kept = Some((stamp, v.clone()));
            v
        }
    };
    drop(kept);
    let key = same_dir(repo);
    by_repo
        .iter()
        .find(|(r, _)| same_dir(r) == key)
        .map_or_else(Arc::default, |(_, files)| files.clone())
}

/// Each repo's `missed_files` in the report at `file`; a repo without the field has none.
fn read_missed(file: &Path) -> Vec<(String, Arc<Vec<Missed>>)> {
    let Some(v) = std::fs::read_to_string(file)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
    else {
        return Vec::new();
    };
    v["repos"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let repo = r["repo"].as_str()?.to_string();
            let files = r["missed_files"]
                .as_array()?
                .iter()
                .filter_map(|m| {
                    Some(Missed {
                        path: m["path"].as_str()?.to_string(),
                        count: m["count"].as_u64()?,
                        best_rank: m["best_rank"].as_u64(),
                    })
                })
                .collect();
            Some((repo, Arc::new(files)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audit 48 WO-2: the window's heat reads `touch_action`, one session's `touch_session`.
    #[test]
    fn heat_reads_through_its_index() {
        let dir = crate::test_folder::fresh(
            std::env::temp_dir().join(format!("beacon-recent-plan-{}", std::process::id())),
        );
        let state = State::open(&dir.join("state.db")).unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = state
                .conn()
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let p = [&0 as &dyn rusqlite::ToSql, &"/r/.git", &"s1"];
            stmt.query_map(&p[..stmt.parameter_count()], |r| r.get::<_, String>(3))
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap()
                .join("; ")
        };
        let window = plan(HEAT_SQL);
        assert!(window.contains("touch_action"), "{window}");
        let session = plan(SESSION_HEAT_SQL);
        assert!(session.contains("touch_session"), "{session}");
        drop(state);
    }

    #[test]
    fn heat_steps_are_fixed() {
        let steps: Vec<u8> = [0, 1, 2, 3, 4, 10, 11, 30, 31, 500]
            .into_iter()
            .map(heat_step)
            .collect();
        assert_eq!(steps, [0, 1, 2, 2, 3, 3, 4, 4, 5, 5]);
    }
}
