//! The read gate (decision 0048): what each agent of each session read of each large code or
//! Markdown file, kept in the daemon's memory beside session dedup, so the pre-tool hook can hold
//! back the first whole read of such a file (when the index has its outline, which goes back
//! instead: its symbols, or a Markdown file's sections) and a
//! repeat read of lines the agent already has from the same version of the file (indexed yet or
//! not, decision 0068). Each read is held back at most once per agent and file version: the same
//! read tried again passes, so an agent that really needs it loses one turn and never gets stuck.
//! A repo it is switched off for (`enabled`) is never held back and has nothing recorded here.
//! Beside it, what each agent's last `locate` calls asked and pointed to, for the whole read's
//! deny to name what it was after (decision 0068).

use crate::rules::{
    Lines, READ_DEFAULT_LINES, READ_MAX_BYTES, READ_MAX_LINE_CHARS, READ_MAX_WHOLE_BYTES,
    SHELL_MAX_CHARS,
};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

/// A session not seen for this long is dropped the next time any session is checked.
const IDLE: Duration = Duration::from_secs(24 * 3600);

/// Whether the gate applies to a repo (decision 0048, "The switch"): its profile's
/// `[hooks] read_gate`, else `read_gate` in the repo list (on when absent).
pub fn enabled(list: &crate::registry::List, profile: Option<&crate::profile::Loaded>) -> bool {
    profile
        .and_then(|l| l.profile.hooks.read_gate)
        .unwrap_or(list.read_gate == crate::registry::Switch::On)
}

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
    /// Per agent id: what its last `locate` calls asked and pointed to (decision 0068).
    located: HashMap<String, Located>,
}

/// What an agent's last `locate` calls asked and pointed to, newest first, for the whole read's
/// deny to name the symbols the agent was likely after (decision 0068).
#[derive(Default)]
struct Located {
    /// The worktree root, the repo-relative path, the lines and the hash (the file's blob
    /// prefix, lower-case hex) of each pointer. A pointer without a hash is not kept: it could
    /// not be told to be into the file's current version.
    pointers: VecDeque<(String, String, usize, usize, String)>,
    /// The words of the queries of 3 or more characters, lower case, without `locate`'s stop
    /// words, whichever worktree they were asked in.
    words: VecDeque<String>,
}

/// Most pointers and query words kept per agent.
const LOCATED_POINTERS: usize = 32;
const LOCATED_WORDS: usize = 12;

/// What an agent's last `locate` calls tell of one file: the lines and the hash of the pointers
/// into it and the words of the queries, newest first.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Recent {
    pub pointers: Vec<(usize, usize, String)>,
    pub words: Vec<String>,
}

/// `session`'s entry, made when missing and marked seen at `now`; sessions idle for `IDLE`
/// are dropped first.
fn session_at<'a>(
    sessions: &'a mut HashMap<String, Session>,
    session: &str,
    now: Instant,
) -> &'a mut Session {
    sessions.retain(|_, s| now.saturating_duration_since(s.seen) < IDLE);
    let s = sessions
        .entry(session.to_string())
        .or_insert_with(|| Session {
            seen: now,
            files: HashMap::new(),
            located: HashMap::new(),
        });
    s.seen = now;
    s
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
        let s = session_at(&mut sessions, session, now);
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

    /// Keeps what `agent` of `session` asked `locate` (`query`) in the worktree at `root` and
    /// the pointers of its `answer`, for the whole read's deny (decision 0068).
    pub fn located(
        &self,
        session: &str,
        agent: &str,
        root: &str,
        query: &str,
        answer: &str,
        now: Instant,
    ) {
        // Worked out before the lock is taken.
        let pointers: Vec<_> = answer
            .lines()
            .filter_map(|line| crate::pointer::parse(line).ok())
            .filter_map(|p| Some((p.path, p.start, p.end, p.hash?)))
            .collect();
        let words: Vec<String> = query
            .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
            .filter(|w| w.chars().count() >= 3)
            .map(str::to_lowercase)
            .filter(|w| !crate::locate::STOP_WORDS.contains(&w.as_str()))
            .collect();
        let mut sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let l = session_at(&mut sessions, session, now)
            .located
            .entry(agent.to_string())
            .or_default();
        // The answer's first pointer is its best: it ends up newest.
        for (path, start, end, hash) in pointers.into_iter().rev() {
            l.pointers
                .push_front((root.to_string(), path, start, end, hash));
        }
        l.pointers.truncate(LOCATED_POINTERS);
        for w in words.into_iter().rev() {
            l.words.retain(|x| *x != w);
            l.words.push_front(w);
        }
        l.words.truncate(LOCATED_WORDS);
    }

    /// What `agent` of `session` was last told by `locate` of `path` in the worktree at `root`.
    pub fn recent(&self, session: &str, agent: &str, root: &str, path: &str) -> Recent {
        let sessions = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        let Some(l) = sessions.get(session).and_then(|s| s.located.get(agent)) else {
            return Recent::default();
        };
        Recent {
            pointers: l
                .pointers
                .iter()
                .filter(|(r, p, ..)| r == root && p == path)
                .map(|(_, _, a, b, h)| (*a, *b, h.clone()))
                .collect(),
            words: l.words.iter().cloned().collect(),
        }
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

/// What a read that goes ahead gives back (ninth audit G1, G2; second look X1).
#[derive(Debug, PartialEq, Eq)]
pub struct Returned {
    /// The lines to record: what the tool gives back; `None` when it cuts or refuses the output,
    /// or when that cannot be told.
    pub lines: Option<Lines>,
    /// The tool is known to give back less than was asked: a whole `Read` of a file over
    /// `READ_DEFAULT_LINES` lines or over `READ_MAX_WHOLE_BYTES`, other output over the tool's
    /// limit. A whole `Read` within those but over `READ_MAX_BYTES` is not known to be cut (the
    /// tokens were not counted): neither recorded nor cut.
    pub cut: bool,
}

/// [`returned`] for the file at `path`, `size` bytes by its stamp, read from disk (second look
/// X1). A file over twice `index::MAX_SIZE` is not read: no tool gives back all of it, so nothing
/// is recorded; nor of a file that cannot be read.
pub fn measure(path: &Path, size: u64, tool: &str, lines: Lines, plain: bool) -> Returned {
    if size > 2 * crate::index::MAX_SIZE as u64 {
        return Returned {
            lines: None,
            cut: true,
        };
    }
    match std::fs::read(path) {
        Ok(text) => returned(tool, lines, plain, &text),
        Err(_) => Returned {
            lines: None,
            cut: false,
        },
    }
}

/// What a read of `lines` by `tool` that goes ahead gives back of `text`, the file as it is on
/// disk, by Claude Code's documented limits, measured rather than estimated (second look X1): a
/// whole `Read` of a file over `READ_DEFAULT_LINES` lines gives its first 2,000; `Read` numbers
/// each line as `cat -n` does (`%6d` and a tab) and gives nothing over `READ_MAX_BYTES` of that
/// (nor of a whole file over `READ_MAX_WHOLE_BYTES`), and cuts a line over `READ_MAX_LINE_CHARS`
/// characters, so a range holding one is not recorded; a shell gives at most `SHELL_MAX_CHARS`
/// characters (in `PowerShell`, each line taken to end in CR LF). `plain` false (`cat` with an
/// option): the shell's output is not the file's lines, and nothing is recorded. Recording less
/// only lets a repeat through, never holds one back.
pub fn returned(tool: &str, lines: Lines, plain: bool, text: &[u8]) -> Returned {
    // Where each line ends, past its newline.
    let ends: Vec<usize> = text
        .iter()
        .enumerate()
        .filter(|(_, b)| **b == b'\n')
        .map(|(i, _)| i + 1)
        .chain((!text.is_empty() && !text.ends_with(b"\n")).then_some(text.len()))
        .collect();
    let total = ends.len() as u64;
    let whole_read = tool == "Read" && lines == Lines::Whole;
    let shown = match whole_read && total > READ_DEFAULT_LINES {
        true => Lines::Range(1, READ_DEFAULT_LINES),
        false => lines,
    };
    let (first, last) = match shown {
        Lines::Whole => (1, total),
        Lines::Range(a, b) => (a.max(1), b.min(total)),
        Lines::Tail(n) => (total - n.min(total) + 1, total),
    };
    let part = match first <= last {
        true => {
            let start = if first == 1 {
                0
            } else {
                ends[first as usize - 2]
            };
            &text[start..ends[last as usize - 1]]
        }
        false => &text[..0],
    };
    let (out, room) = match tool {
        "Read" if whole_read && text.len() as u64 > READ_MAX_WHOLE_BYTES => {
            return Returned {
                lines: None,
                cut: true,
            };
        }
        "Read" => {
            // A line `Read` cuts was not read whole (third look Y5). Bytes, at least the
            // characters however they are counted.
            if part
                .split(|b| *b == b'\n')
                .any(|l| l.strip_suffix(b"\r").unwrap_or(l).len() > READ_MAX_LINE_CHARS)
            {
                return Returned {
                    lines: None,
                    cut: whole_read && total > READ_DEFAULT_LINES,
                };
            }
            let numbers: u64 = (first..=last)
                .map(|n| (n.ilog10() as u64 + 1).max(6) + 1)
                .sum();
            (part.len() as u64 + numbers, READ_MAX_BYTES)
        }
        "Bash" | "PowerShell" if !plain => {
            return Returned {
                lines: None,
                cut: false,
            };
        }
        "Bash" | "PowerShell" => {
            // A character is one byte that does not continue a UTF-8 sequence.
            let chars = part.iter().filter(|b| **b & 0xC0 != 0x80).count() as u64;
            let cr = match tool {
                "PowerShell" => (last + 1).saturating_sub(first),
                _ => 0,
            };
            (chars + cr, SHELL_MAX_CHARS)
        }
        _ => {
            return Returned {
                lines: Some(shown),
                cut: false,
            };
        }
    };
    let over = out > room;
    Returned {
        lines: (!over).then_some(shown),
        cut: if whole_read {
            total > READ_DEFAULT_LINES
        } else {
            over
        },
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

    /// Decision 0068: what an agent's `locate` calls pointed to is kept per session, agent and
    /// worktree, with each pointer's hash, newest first (an answer's best pointer first), and
    /// what they asked per session and agent; a pointer without a hash is not kept; both are
    /// capped and forgotten with the session.
    #[test]
    fn locate_calls_are_kept_per_agent_newest_first() {
        let g = Gates::default();
        let now = Instant::now();
        let answer = "src/a.ts:10-20  function alpha()  [abc1234]\n\
                      src/b.ts:1-5  function beta()  [abc1234]\n\
                      src/a.ts:30-40  function gamma()  [ABC1234]\n\
                      src/a.ts:70-80  function delta()\n\
                      (2 more left out)";
        g.located("s", "", "/r", "where is alpha Beta x", answer, now);
        g.located("s", "", "/r", "gamma", "src/a.ts:50-60  [def5678]", now);
        let p = |a, b, h: &str| (a, b, h.to_string());
        let words = vec!["gamma".to_string(), "alpha".to_string(), "beta".to_string()];
        assert_eq!(
            g.recent("s", "", "/r", "src/a.ts"),
            Recent {
                pointers: vec![
                    p(50, 60, "def5678"),
                    p(10, 20, "abc1234"),
                    p(30, 40, "abc1234")
                ],
                words: words.clone(),
            }
        );
        // Another agent, another file: nothing; another worktree: the words only.
        assert_eq!(
            g.recent("s", "agent-1", "/r", "src/a.ts"),
            Recent::default()
        );
        assert_eq!(
            g.recent("s", "", "/w", "src/a.ts"),
            Recent {
                pointers: vec![],
                words
            }
        );
        assert_eq!(g.recent("s", "", "/r", "src/c.ts").pointers, []);
        // Capped: the oldest go.
        let many: String = (1..=40)
            .map(|i| format!("src/a.ts:{i}-{i}  [abc1234]\n"))
            .collect();
        g.located("s", "", "/r", "", &many, now);
        let kept = g.recent("s", "", "/r", "src/a.ts").pointers;
        assert_eq!(kept.len(), LOCATED_POINTERS);
        assert_eq!(kept[0], p(1, 1, "abc1234"));
        g.forget("s");
        assert_eq!(g.recent("s", "", "/r", "src/a.ts"), Recent::default());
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

    /// `n` lines of `len` bytes each, newline included.
    fn text(n: usize, len: usize) -> Vec<u8> {
        format!("{}\n", "x".repeat(len - 1)).repeat(n).into_bytes()
    }

    /// Ninth audit G1, G2 and the second look's X1: what each tool returns of a read, by Claude
    /// Code's documented limits, measured from the file's bytes.
    #[test]
    fn what_a_read_returns() {
        let (w, r) = (Lines::Whole, Lines::Range);
        let got = |lines, cut| Returned { lines, cut };
        let read = |tool, lines, text: &[u8]| returned(tool, lines, true, text);
        // 20 KB in 600 lines: everything, from each tool; Read's line numbers fit too.
        let small = text(600, 34);
        for tool in ["Read", "Bash", "PowerShell", "Other"] {
            assert_eq!(read(tool, w, &small), got(Some(w), false), "{tool}");
        }
        // 2,500 short lines: a whole Read returns the first 2,000; a shell `cat` all of it.
        let short = text(2500, 10);
        assert_eq!(read("Read", w, &short), got(Some(r(1, 2000)), true));
        assert_eq!(read("Bash", w, &short), got(Some(w), false));
        // The first 2,000 lines over Read's tokens: its first page only, so nothing.
        assert_eq!(read("Read", w, &text(2500, 20)), got(None, true));
        // 31,800 bytes: whole from Read, numbered (36,000 bytes); over the shell's 30,000
        // characters, so nothing from `cat`; a range of it is small enough.
        let mid = text(600, 53);
        assert_eq!(read("Read", w, &mid), got(Some(w), false));
        assert_eq!(read("Bash", w, &mid), got(None, true));
        assert_eq!(read("PowerShell", w, &mid), got(None, true));
        let some = r(300, 360);
        assert_eq!(read("Bash", some, &mid), got(Some(some), false));
        let tail = Lines::Tail(30);
        assert_eq!(read("Bash", tail, &mid), got(Some(tail), false));
        assert_eq!(
            read("Bash", r(10, u64::MAX), &mid),
            got(None, true),
            "591 lines"
        );
        // X1 (a): `cat` with an option prints more than the file (`-n`: 7 characters a line), or
        // otherwise: nothing is recorded, nor known to be cut.
        assert_eq!(returned("Bash", w, false, &small), got(None, false));
        // X1 (b): a range is measured, not taken at the mean line length: 952 short lines, then
        // 50 of 808 bytes; lines 952-1001 are 39,602 bytes.
        let mut long = text(952, 10);
        long.extend(text(50, 808));
        assert_eq!(read("Bash", r(952, 1001), &long), got(None, true));
        assert_eq!(read("Bash", r(1, 900), &long), got(Some(r(1, 900)), false));
        assert_eq!(read("Read", r(952, 1001), &long), got(None, true));
        // ... and a whole Read of it, 1,002 lines and 49,920 bytes, may be cut by its tokens:
        // not recorded, not known to be cut (X3).
        assert_eq!(read("Read", w, &long), got(None, false));
        // X1 (c): the line count is the file's own: 2,060 lines on disk.
        let grown = text(2060, 10);
        assert_eq!(read("Read", w, &grown), got(Some(r(1, 2000)), true));
        // Characters, not bytes: 700 lines of 51 bytes and 41 characters; PowerShell's lines
        // end in CR LF.
        let accents = format!("{}{}\n", "é".repeat(10), "x".repeat(30)).repeat(700);
        assert_eq!(read("Bash", w, accents.as_bytes()), got(Some(w), false));
        let edge = text(600, 50);
        assert_eq!(read("Bash", w, &edge), got(Some(w), false));
        assert_eq!(read("PowerShell", w, &edge), got(None, true));
        // Read: a range over its tokens is refused; a whole file over 256 KB too.
        let wide = text(3000, 40);
        assert_eq!(read("Read", r(1, 2000), &wide), got(None, true));
        assert_eq!(read("Read", r(1, 400), &wide), got(Some(r(1, 400)), false));
        assert_eq!(read("Read", w, &text(1500, 200)), got(None, true));
        // Past the end, nothing to read: kept as asked; a last line without a newline counts.
        assert_eq!(
            read("Read", r(700, 900), &mid),
            got(Some(r(700, 900)), false)
        );
        assert_eq!(read("Bash", r(2, 2), b"a\nb"), got(Some(r(2, 2)), false));
        // Third look Y5: Read cuts a line over 2,000 characters, so a range holding one is not
        // recorded; one of exactly 2,000 (CR LF not counted), or a range around it, is; a shell
        // gives the long line whole.
        let mut wide_line = text(10, 10);
        wide_line.extend(text(1, 2002));
        wide_line.extend(format!("{}\r\n", "y".repeat(2000)).as_bytes());
        wide_line.extend(text(10, 10));
        assert_eq!(read("Read", w, &wide_line), got(None, false));
        assert_eq!(read("Read", r(5, 11), &wide_line), got(None, false));
        assert_eq!(
            read("Read", r(12, 22), &wide_line),
            got(Some(r(12, 22)), false)
        );
        assert_eq!(
            read("Read", r(1, 10), &wide_line),
            got(Some(r(1, 10)), false)
        );
        assert_eq!(read("Bash", w, &wide_line), got(Some(w), false));
        assert_eq!(
            read("Bash", Lines::Tail(9), b"a\nb"),
            got(Some(Lines::Tail(9)), false)
        );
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
