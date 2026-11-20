//! The read gate (decision 0048): what each agent of each session read of each large indexed
//! file, kept in the daemon's memory beside session dedup, so the pre-tool hook can hold back
//! the first whole read of such a file (its outline goes back instead) and a repeat read of
//! lines the agent already has from the same version of the file. Each read is held back at
//! most once per agent and file version: the same read tried again passes, so an agent that
//! really needs it loses one turn and never gets stuck.

use crate::rules::Lines;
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
    /// waiting, since it then runs.
    #[allow(clippy::too_many_arguments)]
    pub fn check(
        &self,
        session: &str,
        agent: &str,
        file: &str,
        stamp: Stamp,
        lines: Lines,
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
            _ => {
                f.read.push(lines);
                let follow = std::mem::take(&mut f.after_whole).then_some(match lines {
                    Lines::Whole => "gate-then-whole",
                    _ => "gate-then-ranged",
                });
                Verdict::Pass(follow)
            }
        }
    }

    /// Drops everything remembered for `session`: after a clear or a compaction the session no
    /// longer holds what it read.
    pub fn forget(&self, session: &str) {
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        sessions.remove(session);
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
        let late = |lines| g.check("s", "", "/r/a.ts", V1, lines, true, Instant::now(), || true);
        assert_eq!(late(Lines::Whole), Verdict::Pass(None));
        assert_eq!(check(&g, "", V1, Lines::Whole, true), Verdict::DenyRepeat);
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
