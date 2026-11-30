//! The daemon's daily work (decision 0064): the day's misses report, written as `beacon misses`
//! writes it, with the last `KEEP_REPORTS` days of reports kept; and the hooks' rows older than
//! `HOOK_DAYS` deleted from `state.db`. One thread, started once the daemon holds its socket.
//! It answers no request and holds neither the store's lock nor the daemon's own connection to
//! the state file: the report opens the index and the state file read-only on the side, as
//! `beacon misses` does (decision 0030's reasoning), on a pool of its own so it never takes the
//! threads requests use; the deletion opens its own connection and deletes in small batches, so
//! a hook's or the ledger's write waits at most one batch.

use crate::report::{iso, report_file};
use crate::state::State;
use anyhow::Result;
use rusqlite::params;
use std::path::{Path, PathBuf};
use std::time::Duration;
use time::OffsetDateTime;

/// The first pass comes this long after the daemon starts, off the start's own work.
const FIRST: Duration = Duration::from_secs(600);
/// The days the daily misses report looks back, as `beacon misses` by default.
pub const REPORT_DAYS: u32 = 7;
/// The days of misses reports kept (each day's Markdown and JSON).
pub const KEEP_REPORTS: usize = 30;
/// The hooks' rows (`touch`, `session_start`) older than this many days are deleted.
pub const HOOK_DAYS: i64 = 90;
/// Rows deleted per transaction.
const BATCH: usize = 1000;
/// The threads the report's parsing gets.
const THREADS: usize = 2;
const DAY: i64 = 24 * 3600;

/// The daemon's thread: the first pass `FIRST` after the start (`BEACON_TEST_DAILY_MS`
/// milliseconds instead, tests only), then one each UTC day. It sleeps at most an hour at a time
/// and reads the wall clock again, as the update check does. A development build (under
/// `target/`) writes no report unless the variable is set, so a test's daemon never reads the
/// real session logs. Runs until the process ends.
pub fn watch(home: PathBuf) {
    let test = std::env::var("BEACON_TEST_DAILY_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let dev = std::env::current_exe().is_ok_and(|e| crate::home::is_dev_build(&e));
    let report = test.is_some() || !dev;
    std::thread::sleep(test.map_or(FIRST, Duration::from_millis));
    let mut done = None;
    loop {
        let now = OffsetDateTime::now_utc();
        if done != Some(now.date()) {
            done = Some(now.date());
            run(&home, now, report);
        }
        let to_midnight = DAY - now.unix_timestamp().rem_euclid(DAY);
        std::thread::sleep(Duration::from_secs(to_midnight.min(3600) as u64 + 1));
    }
}

/// One day's pass at `now`: the misses report (with `report`) unless one for the day exists,
/// the old reports, the old hook rows. A failure is logged and stops only its own part.
pub fn run(home: &Path, now: OffsetDateTime, report: bool) {
    let log = home.join("daemon.log");
    let fail = |what: &str, e: anyhow::Error| {
        crate::daemon::write_log(&log, &format!("error: daily {what}: {e:#}"));
    };
    if report && let Err(e) = misses_report(home, now) {
        fail("misses report", e);
    }
    if let Err(e) = prune_reports(home) {
        fail("report clean-up", e);
    }
    match forget_hooks(home, now.unix_timestamp()) {
        Ok(0) => {}
        Ok(gone) => crate::daemon::write_log(
            &log,
            &format!("deleted {gone} hook rows older than {HOOK_DAYS} days"),
        ),
        Err(e) => fail("hook row clean-up", e),
    }
}

/// Writes `<home>/reports/misses-<UTC date>.md` and its JSON for the last `REPORT_DAYS` days
/// from every logs folder under `~/.claude/projects/`, unless the day's report exists (a run of
/// `beacon misses` that day wrote it).
fn misses_report(home: &Path, now: OffsetDateTime) -> Result<()> {
    let out = report_file(home, "misses", now);
    if out.exists() {
        return Ok(());
    }
    let since = now - time::Duration::days(REPORT_DAYS.into());
    let opts = crate::misses::Options {
        logs: crate::misses::default_logs()?,
        repo: None,
        days: REPORT_DAYS,
        since: iso(since),
        since_unix: since.unix_timestamp(),
        now: iso(now),
        out,
    };
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(THREADS)
        .thread_name(|i| format!("beacon-daily-{i}"))
        .build()?;
    pool.install(|| crate::misses::run(home, &opts))?;
    Ok(())
}

/// Deletes the misses reports (`misses-YYYY-MM-DD.md` and `.json`) of all but the newest
/// `KEEP_REPORTS` dates in `<home>/reports/`. Other files are left alone.
pub fn prune_reports(home: &Path) -> Result<()> {
    let dir = home.join("reports");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    let mut files: Vec<(String, PathBuf)> = Vec::new();
    for e in entries {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let date = name
            .strip_prefix("misses-")
            .and_then(|r| r.strip_suffix(".md").or_else(|| r.strip_suffix(".json")))
            .filter(|d| is_date(d));
        if let Some(date) = date {
            files.push((date.to_string(), e.path()));
        }
    }
    let mut dates: Vec<&str> = files.iter().map(|(d, _)| d.as_str()).collect();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    let Some(&oldest_kept) = dates.get(KEEP_REPORTS - 1) else {
        return Ok(());
    };
    let oldest_kept = oldest_kept.to_string();
    for (date, path) in &files {
        if *date < oldest_kept {
            std::fs::remove_file(path)?;
        }
    }
    Ok(())
}

/// `YYYY-MM-DD` in ASCII digits.
fn is_date(d: &str) -> bool {
    d.len() == 10
        && d.bytes().enumerate().all(|(i, b)| match i {
            4 | 7 => b == b'-',
            _ => b.is_ascii_digit(),
        })
}

/// Deletes the hooks' `touch` and `session_start` rows from before `HOOK_DAYS` days ago, in
/// transactions of `BATCH` rows; returns how many went. Nothing without a state file.
pub fn forget_hooks(home: &Path, now: i64) -> Result<u64> {
    let path = home.join("state.db");
    if !path.exists() {
        return Ok(0);
    }
    let state = State::open(&path)?;
    let before = now - HOOK_DAYS * DAY;
    let mut gone = 0;
    for table in ["touch", "session_start"] {
        loop {
            let n = state.conn().execute(
                &format!(
                    "DELETE FROM {table} WHERE id IN
                     (SELECT id FROM {table} WHERE time < ?1 LIMIT ?2)"
                ),
                params![before, BATCH as i64],
            )?;
            gone += n as u64;
            if n < BATCH {
                break;
            }
            // Room for the hooks' and the ledger's writes between batches.
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    Ok(gone)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The newest 30 dates of misses reports stay, both files of each; anything else in the
    /// folder is left alone.
    #[test]
    fn the_last_30_days_of_reports_are_kept() {
        let home = std::env::temp_dir().join(format!("beacon-daily-prune-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let dir = home.join("reports");
        std::fs::create_dir_all(&dir).unwrap();
        let mut names = Vec::new();
        for day in 1..=35 {
            let date = format!("2026-{:02}-{:02}", 10 + day / 29, day % 29 + 1);
            names.push(date.clone());
            for ext in ["md", "json"] {
                std::fs::write(dir.join(format!("misses-{date}.{ext}")), "x").unwrap();
            }
        }
        // Only one file of an old date, and files that are no misses report.
        std::fs::write(dir.join("misses-2025-01-01.json"), "x").unwrap();
        for other in [
            "baseline-2025-01-01.md",
            "misses-notes.md",
            "misses-2025-1-01.md",
        ] {
            std::fs::write(dir.join(other), "x").unwrap();
        }
        prune_reports(&home).unwrap();
        let mut left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        left.sort();
        names.sort();
        let mut want: Vec<String> = names[names.len() - 30..]
            .iter()
            .flat_map(|d| [format!("misses-{d}.json"), format!("misses-{d}.md")])
            .collect();
        want.extend(
            [
                "baseline-2025-01-01.md",
                "misses-2025-1-01.md",
                "misses-notes.md",
            ]
            .map(String::from),
        );
        want.sort();
        assert_eq!(left, want);
        // Fewer than 30 dates: nothing goes.
        prune_reports(&home).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), want.len());
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Rows from before 90 days ago go, in batches, from both hook tables; newer rows and the
    /// ledger stay.
    #[test]
    fn hook_rows_older_than_90_days_are_deleted() {
        let home = std::env::temp_dir().join(format!("beacon-daily-hooks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        assert_eq!(forget_hooks(&home, 0).unwrap(), 0);
        assert!(!home.join("state.db").exists());
        let state = State::open(&home.join("state.db")).unwrap();
        let now = 2_000_000_000;
        let old = now - HOOK_DAYS * DAY - 1;
        let kept = now - HOOK_DAYS * DAY;
        let tx = state.conn().unchecked_transaction().unwrap();
        for i in 0..(2 * BATCH as i64 + 5) {
            for time in [old - i, kept + i] {
                tx.execute(
                    "INSERT INTO touch(time, session, repo, worktree, tool, action)
                     VALUES (?1, 's', '/r/.git', '/r', 'Read', 'read')",
                    [time],
                )
                .unwrap();
            }
        }
        for time in [old, kept] {
            tx.execute(
                "INSERT INTO session_start(time, session, pid, source) VALUES (?1, 's', 1, 'startup')",
                [time],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO ledger(time, session, tool, request_bytes, served_bytes, tokens,
                     millis, ok)
                 VALUES (?1, 's', 'read', 1, 1, 1, 1, 1)",
                [time],
            )
            .unwrap();
        }
        tx.commit().unwrap();
        assert_eq!(forget_hooks(&home, now).unwrap(), 2 * BATCH as u64 + 5 + 1);
        let count = |sql: &str| -> i64 { state.conn().query_row(sql, [], |r| r.get(0)).unwrap() };
        assert_eq!(count("SELECT COUNT(*) FROM touch"), 2 * BATCH as i64 + 5);
        assert_eq!(count("SELECT MIN(time) FROM touch"), kept);
        assert_eq!(count("SELECT COUNT(*) FROM session_start"), 1);
        assert_eq!(count("SELECT COUNT(*) FROM ledger"), 2);
        assert_eq!(forget_hooks(&home, now).unwrap(), 0);
        drop(state);
        let _ = std::fs::remove_dir_all(&home);
    }
}
