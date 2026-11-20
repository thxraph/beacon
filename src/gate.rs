//! The read gate (decision 0048): what each agent of each session read of each large indexed
//! file, kept in the daemon's memory beside session dedup, so the pre-tool hook can hold back
//! the first whole read of such a file (its outline goes back instead) and a repeat read of
//! lines the agent already has from the same version of the file. Each read is held back at
//! most once per agent and file version: the same read tried again passes, so an agent that
//! really needs it loses one turn and never gets stuck.

use crate::rules::{
    Lines, READ_DEFAULT_LINES, READ_MAX_BYTES, READ_MAX_WHOLE_BYTES, SHELL_MAX_CHARS,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// A session not seen for this long is dropped the next time any session is checked.
const IDLE: Duration = Duration::from_secs(24 * 3600);

/// A file's version as the gate tells it apart: its size and modification time on disk.
pub type Stamp = (u64, Option<SystemTime>);

/// The stamp of the file at `path`, if it can be read.
pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    m.is_file().then(|| (m.len(), m.modified().ok()))
}

/// What the gate says about one read.
#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    /// The first whole read of the file by this agent: held back, its outline sent instead.
    DenyWhole,
    /// Lines this agent already read from this version of the file: held back once.
    DenyRepeat,
    /// The read goes ahead. After a held-back whole read, the first read of the file that goes
    /// ahead is named for the log: `gate-then-whole` or `gate-then-ranged`.
    Pass(Option<&'static str>),
}

#[derive(Default)]
pub struct Gates {
    sessions: Mutex<HashMap<String, Session>>,
}

struct Session {
    seen: Instant,
    /// Per agent id ("" for the main agent) and file.
    files: HashMap<(String, String), File>,
}

struct File {
    stamp: Stamp,
    /// The reads that went ahead at this stamp.
    read: Vec<Lines>,
    /// The reads held back at this stamp: each passes when tried again.
    denied: Vec<Lines>,
    /// A whole read was held back and no read of the file has gone ahead since.
    after_whole: bool,
}

impl Gates {
    /// Decides a read of `lines` of `file` (at `stamp`) by `agent` of `session`, and records
    /// it. `whole_gate`: the read is a whole read the gate may hold back for its outline. A
    /// read that would be held back goes ahead instead when `late()` says the hook has stopped
    /// waiting, since it then runs. A read that goes ahead is stored as `recorded`, what the
    /// tool returns of it (a whole `Read` of a long file returns its first 2,000 lines; output
    /// over the tool's limit is cut or refused, `None`: nothing is stored), while `lines`, what
    /// it asked for, is what it is held back as and passes as when tried again.
    #[allow(clippy::too_many_arguments)]
    pub fn check(
        &self,
        session: &str,
        agent: &str,
        file: &str,
        stamp: Stamp,
        lines: Lines,
        recorded: Option<Lines>,
        whole_gate: bool,
        now: Instant,
        late: impl Fn() -> bool,
    ) -> Verdict {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
        let s = sessions
            .entry(session.to_string())
            .or_insert_with(|| Session {
                seen: now,
                files: HashMap::new(),
            });
        s.seen = now;
        let f = s
            .files
            .entry((agent.to_string(), file.to_string()))
            .or_insert_with(|| File {
                stamp,
                read: Vec::new(),
                denied: Vec::new(),
                after_whole: false,
            });
        // The file changed: what the agent read of it before says nothing of it now.
        if f.stamp != stamp {
            *f = File {
                stamp,
                read: Vec::new(),
                denied: Vec::new(),
                after_whole: false,
            };
        }
        let verdict = if f.denied.contains(&lines) {
            None
        } else if covered(&f.read, lines) {
            Some(Verdict::DenyRepeat)
        } else if whole_gate && lines == Lines::Whole {
            Some(Verdict::DenyWhole)
        } else {
            None
        };
        match verdict {
            Some(deny) if !late() => {
                f.denied.push(lines);
                if deny == Verdict::DenyWhole {
                    f.after_whole = true;
                }
                deny
            }
            _ => f.pass(lines, recorded),
        }
    }

    /// Takes back a deny `check` gave for `lines` of `file` at `stamp` that the hook never
    /// delivered (it stopped waiting before the answer was sent): the read ran, so it is stored as
    /// gone ahead (`recorded`), as `check` would have with `late()` true. `whole`: the deny was
    /// the whole read's. Returns that read's verdict; nothing when the file has changed since.
    #[allow(clippy::too_many_arguments)]
    pub fn undo(
        &self,
        session: &str,
        agent: &str,
        file: &str,
        stamp: Stamp,
        lines: Lines,
        recorded: Option<Lines>,
        whole: bool,
    ) -> Option<Verdict> {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let f = sessions
            .get_mut(session)?
            .files
            .get_mut(&(agent.to_string(), file.to_string()))
            .filter(|f| f.stamp == stamp)?;
        let i = f.denied.iter().rposition(|d| *d == lines)?;
        f.denied.remove(i);
        // A whole read is held back only when none was since the file changed, so no read was
        // waiting to be named before it.
        if whole {
            f.after_whole = false;
        }
        Some(f.pass(lines, recorded))
    }

    /// Drops everything remembered for `session`: after a clear or a compaction the session no
    /// longer holds what it read.
    pub fn forget(&self, session: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.remove(session);
    }
}

impl File {
    /// The read of `lines` goes ahead: stored as `recorded`, and named for the log when it is
    /// the first since a held-back whole read.
    fn pass(&mut self, lines: Lines, recorded: Option<Lines>) -> Verdict {
        self.read.extend(recorded);
        let follow = std::mem::take(&mut self.after_whole).then_some(match lines {
            Lines::Whole => "gate-then-whole",
            _ => "gate-then-ranged",
        });
        Verdict::Pass(follow)
    }
}

/// Whether the reads in `read` already took every line of `lines`: a whole read takes all; a
/// range is taken by the ranges together; the last N lines by a read of the last N or more.
fn covered(read: &[Lines], lines: Lines) -> bool {
    if read.contains(&Lines::Whole) {
        return true;
    }
    match lines {
        Lines::Whole => false,
        Lines::Tail(n) => read.iter().any(|r| matches!(r, Lines::Tail(m) if *m >= n)),
        Lines::Range(start, end) => {
            let mut ranges: Vec<(u64, u64)> = read
                .iter()
                .filter_map(|r| match r {
                    Lines::Range(a, b) => Some((*a, *b)),
                    _ => None,
                })
                .collect();
            ranges.sort_unstable();
            let mut next = start;
            for (a, b) in ranges {
                if a > next {
                    break;
                }
                if b >= end {
                    return true;
                }
                next = next.max(b.saturating_add(1));
            }
            false
        }
    }
}

/// What a read of `lines` by `tool` that goes ahead returns of a file of `size` bytes and
/// `total` lines, as far as the gate can tell from those (ninth audit G1, G2): a whole `Read` of
/// a file over `READ_DEFAULT_LINES` lines returns its first 2,000; `None` when the tool cuts or
/// refuses it: a `Read` over `READ_MAX_BYTES` (or whole over `READ_MAX_WHOLE_BYTES`), shell
/// output over `SHELL_MAX_CHARS` (a byte is at most a character). A range is taken to hold the
/// file's mean line length. Storing less only lets a repeat through, never holds one back.
pub fn returned(tool: &str, lines: Lines, size: u64, total: u64) -> Option<Lines> {
    let shown = match (tool, lines) {
        ("Read", Lines::Whole) if total > READ_DEFAULT_LINES => Lines::Range(1, READ_DEFAULT_LINES),
        _ => lines,
    };
    let room = match tool {
        "Read" if lines == Lines::Whole && size > READ_MAX_WHOLE_BYTES => return None,
        "Read" => READ_MAX_BYTES,
        "Bash" | "PowerShell" => SHELL_MAX_CHARS,
        _ => return Some(shown),
    };
    (estimate(shown, size, total) <= room).then_some(shown)
}

/// The bytes `lines` of a file of `size` bytes and `total` lines hold at its mean line length;
/// `size` when the line count is unknown.
fn estimate(lines: Lines, size: u64, total: u64) -> u64 {
    let n = match lines {
        _ if total == 0 => return size,
        Lines::Whole => return size,
        Lines::Range(a, b) => (b.min(total) + 1).saturating_sub(a.max(1)),
        Lines::Tail(n) => n.min(total),
    };
    size.saturating_mul(n) / total
}

/// `lines` as the hook sends it: `"whole"`, `{"from": a, "to": b}` (`to` null for the end) or
/// `{"tail": n}`.
pub fn to_value(lines: Lines) -> Value {
    match lines {
        Lines::Whole => json!("whole"),
        Lines::Range(a, b) => json!({"from": a, "to": (b != u64::MAX).then_some(b)}),
        Lines::Tail(n) => json!({"tail": n}),
    }
}

/// The lines `to_value` wrote.
pub fn from_value(v: &Value) -> Option<Lines> {
    if v.as_str() == Some("whole") {
        return Some(Lines::Whole);
    }
    if let Some(n) = v["tail"].as_u64() {
        return Some(Lines::Tail(n));
    }
    let from = v["from"].as_u64()?;
    let to = match &v["to"] {
        Value::Null => u64::MAX,
        t => t.as_u64()?,
    };
    Some(Lines::Range(from, to))
}

/// How the repeat read's reason names `lines`: `lines 10-20`, `lines 300 to the end`, `all`,
/// `the last 30 lines`.
pub fn describe(lines: Lines) -> String {
    match lines {
        Lines::Whole => "all".to_string(),
        Lines::Range(a, u64::MAX) => format!("lines {a} to the end"),
        Lines::Range(a, b) => format!("lines {a}-{b}"),
        Lines::Tail(n) => format!("the last {n} lines"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const V1: Stamp = (100, None);
    const V2: Stamp = (101, None);

    fn check(g: &Gates, agent: &str, stamp: Stamp, lines: Lines, whole_gate: bool) -> Verdict {
        g.check(
            "s",
            agent,
            "/r/a.ts",
            stamp,
            lines,
            Some(lines),
            whole_gate,
            Instant::now(),
            || false,
        )
    }

    #[test]
    fn the_first_whole_read_is_held_back_once_per_agent() {
        let g = Gates::default();
        let w = Lines::Whole;
        assert_eq!(check(&g, "", V1, w, true), Verdict::DenyWhole);
        assert_eq!(
            check(&g, "", V1, w, true),
            Verdict::Pass(Some("gate-then-whole"))
        );
        // Read whole already, and held back once: it goes ahead from now on.
        assert_eq!(check(&g, "", V1, w, true), Verdict::Pass(None));
        assert_eq!(check(&g, "", V1, w, true), Verdict::Pass(None));
        // Another agent of the session has its own context.
        assert_eq!(check(&g, "a1", V1, w, true), Verdict::DenyWhole);
        // A whole read the gate may not hold back for its outline is only checked as a repeat.
        let g = Gates::default();
        assert_eq!(check(&g, "", V1, w, false), Verdict::Pass(None));
        assert_eq!(check(&g, "", V1, w, false), Verdict::DenyRepeat);
        assert_eq!(check(&g, "", V1, w, false), Verdict::Pass(None));
    }

    #[test]
    fn a_ranged_read_after_a_held_back_whole_read_is_named() {
        let g = Gates::default();
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyWhole);
        let r = Lines::Range(1, 40);
        assert_eq!(
            check(&g, "", V1, r, true),
            Verdict::Pass(Some("gate-then-ranged"))
        );
        assert_eq!(
            check(&g, "", V1, Lines::Range(41, 80), true),
            Verdict::Pass(None)
        );
        // The same lines again: held back once, then they go ahead.
        assert_eq!(
            check(&g, "", V1, Lines::Range(10, 70), true),
            Verdict::DenyRepeat
        );
        assert_eq!(
            check(&g, "", V1, Lines::Range(10, 70), true),
            Verdict::Pass(None)
        );
        assert_eq!(
            check(&g, "", V1, Lines::Range(10, 70), true),
            Verdict::Pass(None)
        );
        assert_eq!(
            check(&g, "", V1, Lines::Range(70, 90), true),
            Verdict::Pass(None)
        );
    }

    #[test]
    fn a_changed_file_starts_over() {
        let g = Gates::default();
        let r = Lines::Range(5, 9);
        assert_eq!(check(&g, "", V1, r, true), Verdict::Pass(None));
        assert_eq!(check(&g, "", V2, r, true), Verdict::Pass(None));
        assert_eq!(check(&g, "", V2, r, true), Verdict::DenyRepeat);
        assert_eq!(check(&g, "", V2, Lines::Whole, true), Verdict::DenyWhole);
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyWhole);
    }

    #[test]
    fn forget_and_late_answers_hold_nothing_back() {
        let g = Gates::default();
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyWhole);
        g.forget("s");
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyWhole);
        // A verdict the hook no longer waits for: the read runs, and is recorded as read.
        let g = Gates::default();
        let late = |lines| {
            let now = Instant::now();
            g.check(
                "s",
                "",
                "/r/a.ts",
                V1,
                lines,
                Some(lines),
                true,
                now,
                || true,
            )
        };
        assert_eq!(late(Lines::Whole), Verdict::Pass(None));
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyRepeat);
    }

    /// Ninth audit G1 and S1: a whole `Read` of a file over 2,000 lines returns its first 2,000,
    /// and is stored as those; it still passes as the held-back whole read when tried again.
    /// G2: a read whose output the tool cuts or refuses is stored as nothing.
    #[test]
    fn a_read_is_stored_as_what_the_tool_returned() {
        let g = Gates::default();
        let first = Some(Lines::Range(1, 2000));
        let read = |lines, recorded| {
            let now = Instant::now();
            g.check("s", "", "/r/a.ts", V1, lines, recorded, true, now, || false)
        };
        assert_eq!(read(Lines::Whole, first), Verdict::DenyWhole);
        assert_eq!(
            read(Lines::Whole, first),
            Verdict::Pass(Some("gate-then-whole"))
        );
        assert_eq!(read(Lines::Whole, first), Verdict::Pass(None));
        // Lines past 2,000 were never returned.
        let past = Lines::Range(2001, 2100);
        assert_eq!(read(past, Some(past)), Verdict::Pass(None));
        assert_eq!(read(Lines::Range(1, 100), None), Verdict::DenyRepeat);
        // Nothing stored: the same lines go ahead, every time.
        let g = Gates::default();
        let read = |lines| {
            let now = Instant::now();
            g.check("s", "", "/r/a.ts", V1, lines, None, false, now, || false)
        };
        let r = Lines::Range(300, 360);
        for _ in 0..3 {
            assert_eq!(read(Lines::Whole), Verdict::Pass(None));
            assert_eq!(read(r), Verdict::Pass(None));
        }
    }

    /// Ninth audit S3b: a deny the hook never delivered is taken back: the read ran, so it is
    /// stored as gone ahead, and the next identical read is a repeat.
    #[test]
    fn an_undelivered_deny_is_taken_back() {
        let g = Gates::default();
        let w = Lines::Whole;
        let undo = |lines, whole| g.undo("s", "", "/r/a.ts", V1, lines, Some(lines), whole);
        assert_eq!(check(&g, "", V1, w, true), Verdict::DenyWhole);
        assert_eq!(undo(w, true), Some(Verdict::Pass(None)));
        assert_eq!(check(&g, "", V1, w, true), Verdict::DenyRepeat);
        // A repeat deny taken back, after a held-back whole read: the read that ran is named.
        let g = Gates::default();
        let undo = |lines, whole| g.undo("s", "", "/r/a.ts", V1, lines, Some(lines), whole);
        let r = Lines::Range(1, 40);
        assert_eq!(check(&g, "", V1, r, true), Verdict::Pass(None));
        assert_eq!(check(&g, "", V1, w, true), Verdict::DenyWhole);
        assert_eq!(check(&g, "", V1, r, true), Verdict::DenyRepeat);
        assert_eq!(
            undo(r, false),
            Some(Verdict::Pass(Some("gate-then-ranged")))
        );
        assert_eq!(check(&g, "", V1, r, true), Verdict::DenyRepeat);
        // Nothing to take back: no such deny, another version of the file, another session.
        assert_eq!(undo(Lines::Range(5, 9), false), None);
        assert_eq!(g.undo("s", "", "/r/a.ts", V2, w, Some(w), true), None);
        assert_eq!(g.undo("t", "", "/r/a.ts", V1, w, Some(w), true), None);
    }

    /// Ninth audit G1, G2: what each tool returns of a read, by Claude Code's documented limits.
    #[test]
    fn what_a_read_returns() {
        let (w, r) = (Lines::Whole, Lines::Range);
        // 20 KB in 600 lines: everything, from each tool.
        for tool in ["Read", "Bash", "PowerShell", "Other"] {
            assert_eq!(returned(tool, w, 20_000, 600), Some(w), "{tool}");
        }
        // 2,500 short lines: a whole Read returns the first 2,000; a shell `cat` all of it.
        assert_eq!(returned("Read", w, 25_000, 2500), Some(r(1, 2000)));
        assert_eq!(returned("Bash", w, 25_000, 2500), Some(w));
        // The first 2,000 lines over Read's tokens: its first page only, so nothing.
        assert_eq!(returned("Read", w, 50_000, 2500), None);
        // 32 KB: whole from Read; over the shell's 30,000 characters, so nothing from `cat`; a
        // range of it is small enough.
        assert_eq!(returned("Read", w, 32_000, 600), Some(w));
        assert_eq!(returned("Bash", w, 32_000, 600), None);
        assert_eq!(returned("PowerShell", w, 32_000, 600), None);
        assert_eq!(
            returned("Bash", r(300, 360), 32_000, 600),
            Some(r(300, 360))
        );
        assert_eq!(
            returned("Bash", Lines::Tail(30), 32_000, 600),
            Some(Lines::Tail(30))
        );
        assert_eq!(
            returned("Bash", r(10, u64::MAX), 32_000, 600),
            None,
            "591 of 600 lines"
        );
        // Read: a range over its tokens is refused; a whole file over 256 KB too.
        assert_eq!(returned("Read", r(1, 2000), 120_000, 3000), None);
        assert_eq!(returned("Read", r(1, 400), 120_000, 3000), Some(r(1, 400)));
        assert_eq!(returned("Read", w, 300_000, 1500), None);
        // Past the end, nothing to read: kept as asked.
        assert_eq!(
            returned("Read", r(700, 900), 32_000, 600),
            Some(r(700, 900))
        );
        // An unknown line count: the whole size.
        assert_eq!(returned("Bash", r(1, 5), 40_000, 0), None);
    }

    #[test]
    fn what_covers_what() {
        let r = |a, b| Lines::Range(a, b);
        assert!(covered(&[Lines::Whole], r(1, 9)));
        assert!(covered(&[Lines::Whole], Lines::Tail(5)));
        assert!(!covered(&[r(1, u64::MAX)], Lines::Whole));
        assert!(covered(&[r(1, 10), r(11, 20)], r(5, 15)));
        assert!(covered(&[r(11, 20), r(1, 12)], r(1, 20)));
        assert!(!covered(&[r(1, 10), r(12, 20)], r(5, 15)));
        assert!(covered(&[r(100, u64::MAX)], r(200, u64::MAX)));
        assert!(!covered(&[r(1, 10)], Lines::Tail(5)));
        assert!(covered(&[Lines::Tail(30)], Lines::Tail(10)));
        assert!(!covered(&[Lines::Tail(10)], Lines::Tail(30)));
        assert!(!covered(&[], r(1, 1)));
    }

    #[test]
    fn lines_go_through_json_and_text() {
        for lines in [
            Lines::Whole,
            Lines::Range(3, 9),
            Lines::Range(300, u64::MAX),
            Lines::Tail(7),
        ] {
            assert_eq!(from_value(&to_value(lines)), Some(lines));
        }
        assert_eq!(from_value(&json!({"from": "x"})), None);
        assert_eq!(describe(Lines::Range(3, 9)), "lines 3-9");
        assert_eq!(
            describe(Lines::Range(300, u64::MAX)),
            "lines 300 to the end"
        );
        assert_eq!(describe(Lines::Tail(7)), "the last 7 lines");
    }
}
