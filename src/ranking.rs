//! `beacon misses --ranking`: how well `locate` ranked the file a session went on to touch,
//! for the answers in the session logs and for the same queries run again now. Reads the logs,
//! `repos.toml` and `index.db` (read-only, through the library, never the daemon); writes
//! nothing. See docs/benchmark.md#ranking-score and decision 0046.

use crate::git::Checkout;
use crate::locate::{Query, locate};
use crate::misses::{self, Located, Options, Tracked};
use crate::profile::Repo;
use crate::report::{n, pct, rows, s, table, u};
use crate::store::Store;
use crate::transcript::{inside, norm};
use anyhow::Result;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fmt::Write;
use std::path::Path;
use std::time::Instant;

/// Where the file touched next stood in a set of answers.
#[derive(Default, Clone, Copy)]
struct Score {
    calls: u64,
    rank1: u64,
    top3: u64,
    top5: u64,
    anywhere: u64,
    /// The sum of the reciprocal ranks (0 for a missing file).
    rr: f64,
}

impl Score {
    fn add(&mut self, rank: Option<usize>) {
        self.calls += 1;
        if let Some(r) = rank {
            self.anywhere += 1;
            self.rank1 += u64::from(r == 1);
            self.top3 += u64::from(r <= 3);
            self.top5 += u64::from(r <= 5);
            self.rr += 1.0 / r as f64;
        }
    }

    fn sum(&mut self, o: &Score) {
        self.calls += o.calls;
        self.rank1 += o.rank1;
        self.top3 += o.top3;
        self.top5 += o.top5;
        self.anywhere += o.anywhere;
        self.rr += o.rr;
    }

    fn json(&self) -> Value {
        let mrr = (self.calls > 0).then(|| (self.rr / self.calls as f64 * 1000.0).round() / 1000.0);
        json!({
            "calls": self.calls,
            "rank1": self.rank1,
            "top3": self.top3,
            "top5": self.top5,
            "anywhere": self.anywhere,
            "missing": self.calls - self.anywhere,
            "mrr": mrr,
        })
    }
}

/// One repo's `locate` calls: the scores and why calls were skipped.
#[derive(Default, Clone)]
struct Figures {
    calls: u64,
    /// The call failed, or the log holds no answer.
    no_answer: u64,
    /// None of the next file-touching calls named a file the index holds.
    no_follow_up: u64,
    /// The call's folder is gone: no replay.
    worktree_gone: u64,
    /// The call's folder is there, but its worktree is not among the index's synced ones (a
    /// subagent's worktree that no Beacon call ran in, say): no replay.
    not_indexed: u64,
    /// The worktree's setup or the replayed `locate` failed.
    replay_failed: u64,
    /// The logged answers of every scored call.
    logged: Score,
    /// The logged answers of the calls replayed, and the replays.
    logged_replayed: Score,
    replay: Score,
    /// `locate` calls whose next tool call was another `locate`; of those replayed, how many
    /// held the file touched next in the top 5, logged and replayed.
    repeats: u64,
    repeats_replayed: u64,
    repeats_logged_top5: u64,
    repeats_replay_top5: u64,
}

impl Figures {
    fn sum(&mut self, o: &Figures) {
        self.calls += o.calls;
        self.no_answer += o.no_answer;
        self.no_follow_up += o.no_follow_up;
        self.worktree_gone += o.worktree_gone;
        self.not_indexed += o.not_indexed;
        self.replay_failed += o.replay_failed;
        self.logged.sum(&o.logged);
        self.logged_replayed.sum(&o.logged_replayed);
        self.replay.sum(&o.replay);
        self.repeats += o.repeats;
        self.repeats_replayed += o.repeats_replayed;
        self.repeats_logged_top5 += o.repeats_logged_top5;
        self.repeats_replay_top5 += o.repeats_replay_top5;
    }

    fn json(&self) -> Value {
        json!({
            "calls": self.calls,
            "skipped": {
                "no_answer": self.no_answer,
                "no_follow_up": self.no_follow_up,
                "worktree_gone": self.worktree_gone,
                "not_indexed": self.not_indexed,
                "replay_failed": self.replay_failed,
            },
            "logged": self.logged.json(),
            "logged_replayed": self.logged_replayed.json(),
            "replay": self.replay.json(),
            "repeats": {
                "calls": self.repeats,
                "replayed": self.repeats_replayed,
                "logged_top5": self.repeats_logged_top5,
                "replay_top5": self.repeats_replay_top5,
            },
        })
    }
}

/// The 1-based place of `file` among an answer's files.
fn rank(files: &[String], file: &str) -> Option<usize> {
    files.iter().position(|f| f == file).map(|i| i + 1)
}

/// The synced worktree a call ran in: the one whose root is the longest root of the repo
/// holding the call's folder.
fn worktree<'a>(t: &'a Tracked, cwd: &str) -> Option<&'a (i64, String)> {
    let c = norm(cwd);
    let root = t
        .roots
        .iter()
        .filter(|r| inside(&c, r))
        .max_by_key(|r| r.len())?;
    t.synced.iter().find(|(_, s)| norm(s) == *root)
}

/// The checkout and the profile setup of a synced worktree.
fn setup(home: &Path, store: &Store, root: &str) -> Option<(Checkout, Repo)> {
    let checkout = crate::git::discover(Path::new(root)).ok()?;
    let repo = Repo::load(home, store, &checkout).ok()?;
    Some((checkout, repo))
}

/// The files the current build's `locate` names for the logged input, in order: the library
/// call on the index opened read-only, as `beacon misses` asks for its `locate` answers. No
/// daemon, so no ledger row, no refresh and no session state.
fn replay(store: &Store, c: &Checkout, repo: &Repo, input: &Value) -> Option<Vec<String>> {
    let q: Query = serde_json::from_value(json!({
        "text": input["query"],
        "kind": input["kind"],
        "module": input["module"],
        "budget": input["budget"],
    }))
    .ok()?;
    let answer = locate(store, c, repo, &q).ok()?;
    Some(misses::ranked_files(&misses::pointer_lines(&answer)))
}

/// The ranking score's figures as JSON; see docs/benchmark.md#ranking-score-json.
pub fn run(home: &Path, opts: &Options) -> Result<Value> {
    let mut files = Vec::new();
    for dir in &opts.logs {
        crate::baseline::find_transcripts(dir, &mut files)?;
    }
    let store = Store::open_read_only(&home.join("index.db"))?;
    let repos = misses::tracked(home, store.as_ref(), opts.repo.as_deref())?;
    let (runs, files_skipped, files_skipped_old) =
        misses::parse_all(&files, &repos, &opts.since, opts.since_unix);

    let mut per_repo = vec![Figures::default(); repos.len()];
    let mut views: HashMap<i64, Option<(Checkout, Repo)>> = HashMap::new();
    // The calls to replay, with their worktree and the logged rank.
    let mut jobs: Vec<(&Located, i64, Option<usize>)> = Vec::new();
    for l in runs.iter().flat_map(|r| &r.located) {
        let f = &mut per_repo[l.repo];
        f.calls += 1;
        f.repeats += u64::from(l.repeated);
        if l.failed {
            f.no_answer += 1;
            continue;
        }
        let Some(next) = &l.next else {
            f.no_follow_up += 1;
            continue;
        };
        let logged = rank(&l.logged, next);
        f.logged.add(logged);
        if !Path::new(&l.cwd).is_dir() {
            f.worktree_gone += 1;
            continue;
        }
        // A repo with synced worktrees has an index.
        let (Some(store), Some((id, root))) = (&store, worktree(&repos[l.repo], &l.cwd)) else {
            f.not_indexed += 1;
            continue;
        };
        views.entry(*id).or_insert_with(|| setup(home, store, root));
        jobs.push((l, *id, logged));
    }

    // In parallel, one read-only connection per chunk; the calls of one worktree stay together
    // so each connection's caches serve many calls.
    let start = Instant::now();
    jobs.sort_by_key(|j| j.1);
    let chunk = jobs.len().div_ceil(rayon::current_num_threads()).max(1);
    let path = home.join("index.db");
    let answers: Vec<Option<Vec<String>>> = jobs
        .par_chunks(chunk)
        .flat_map_iter(|part| {
            let store = Store::open_read_only(&path).ok().flatten();
            part.iter()
                .map(|(l, id, _)| {
                    let (c, r) = views[id].as_ref()?;
                    replay(store.as_ref()?, c, r, &l.input)
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let replay_ms = start.elapsed().as_millis() as u64;
    let replays = jobs.len() as u64;
    for ((l, _, logged), files) in jobs.iter().zip(answers) {
        let f = &mut per_repo[l.repo];
        let Some(files) = files else {
            f.replay_failed += 1;
            continue;
        };
        let replayed = rank(&files, l.next.as_deref().unwrap_or_default());
        f.logged_replayed.add(*logged);
        f.replay.add(replayed);
        if l.repeated {
            f.repeats_replayed += 1;
            f.repeats_logged_top5 += u64::from(logged.is_some_and(|r| r <= 5));
            f.repeats_replay_top5 += u64::from(replayed.is_some_and(|r| r <= 5));
        }
    }
    let mut total = Figures::default();
    for f in &per_repo {
        total.sum(f);
    }
    Ok(json!({
        "since": opts.since,
        "now": opts.now,
        "days": opts.days,
        "logs": opts.logs.iter().map(|p| p.display().to_string()).collect::<Vec<_>>(),
        "repo_filter": opts.repo,
        "follow_window": misses::FOLLOW_WINDOW,
        "files_parsed": runs.len(),
        "files_skipped": files_skipped,
        "files_skipped_old": files_skipped_old,
        "lines_skipped": runs.iter().map(|r| r.skipped).sum::<u64>(),
        "replays": replays,
        "replay_ms": replay_ms,
        "repos": repos.iter().zip(&per_repo).map(|(r, f)| {
            let mut v = f.json();
            let o = v.as_object_mut().expect("an object");
            o.insert("name".into(), json!(r.name));
            o.insert("repo".into(), json!(r.common_dir));
            v
        }).collect::<Vec<_>>(),
        "total": total.json(),
    }))
}

/// The rows of each repo with `locate` calls and then the total's (with more than one such
/// repo), as `cells` makes them.
fn per_repo(d: &Value, cells: impl Fn(&str, &Value) -> Vec<Vec<String>>) -> Vec<Vec<String>> {
    let repos: Vec<&Value> = rows(&d["repos"])
        .iter()
        .filter(|r| u(&r["calls"]) > 0)
        .collect();
    let mut out: Vec<Vec<String>> = repos.iter().flat_map(|r| cells(s(&r["name"]), r)).collect();
    if repos.len() > 1 {
        out.extend(cells("Total", &d["total"]));
    }
    out
}

/// A count and its share of `whole`.
fn share(part: u64, whole: u64) -> String {
    format!("{} ({})", n(part), pct(part, whole))
}

/// The text report, rendered from the figures `run` worked out.
pub fn render(d: &Value) -> String {
    let mut o = String::new();
    let _ = writeln!(o, "# Beacon ranking score\n");
    let _ = writeln!(
        o,
        "- Window: {} → {} (the last {} days)",
        s(&d["since"]),
        s(&d["now"]),
        u(&d["days"])
    );
    let logs: Vec<&str> = rows(&d["logs"]).iter().map(s).collect();
    if logs.len() > 3 {
        let _ = writeln!(
            o,
            "- Logs folders: {} under `{}`",
            n(logs.len() as u64),
            misses::common_parent(&logs)
        );
    } else {
        let list: Vec<String> = logs.iter().map(|l| format!("`{l}`")).collect();
        let _ = writeln!(o, "- Logs folders: {}", list.join(", "));
    }
    let names: Vec<&str> = rows(&d["repos"]).iter().map(|r| s(&r["name"])).collect();
    let _ = writeln!(
        o,
        "- Tracked repos counted: {}",
        if names.is_empty() {
            "none".to_string()
        } else {
            names.join(", ")
        }
    );
    let _ = writeln!(
        o,
        "- Files parsed: {}; files skipped: {} that could not be read, {} last written before the window; lines skipped: {}\n",
        n(u(&d["files_parsed"])),
        n(u(&d["files_skipped"])),
        n(u(&d["files_skipped_old"])),
        n(u(&d["lines_skipped"]))
    );
    let window = u(&d["follow_window"]);
    let _ = writeln!(
        o,
        "For each `locate` call, the file the session touched next stands for the file it was looking for: the first file the index holds that one of the next {window} calls that touch a file (Read, a shell read or search, Edit, Beacon's `read`) names. That is an approximation, not the right answer: a session may open a file for another reason, or get what it needed from the pointer line alone. Logged is the answer the session got; replay is the same query, kind and module run now by this build's `locate` against the current index of the worktree the call ran in. Rank counts files, each once, in the order the answer names them; MRR is the mean of 1/rank, 0 when the file is missing. Repos with no `locate` call in the window are left out of the tables.\n"
    );

    let _ = writeln!(o, "## Ranks\n");
    if u(&d["total"]["logged"]["calls"]) == 0 {
        let _ = writeln!(o, "No `locate` call to score in the period.\n");
    } else {
        table(
            &mut o,
            &[
                "Repo", "Answers", "Calls", "Rank 1", "Top 3", "Top 5", "Anywhere", "Missing",
                "MRR",
            ],
            per_repo(d, |name, f| {
                [
                    ("logged, every scored call", "logged"),
                    ("logged, the calls replayed", "logged_replayed"),
                    ("replay now", "replay"),
                ]
                .iter()
                .map(|(label, key)| {
                    let c = &f[*key];
                    let calls = u(&c["calls"]);
                    vec![
                        name.to_string(),
                        label.to_string(),
                        n(calls),
                        share(u(&c["rank1"]), calls),
                        share(u(&c["top3"]), calls),
                        share(u(&c["top5"]), calls),
                        share(u(&c["anywhere"]), calls),
                        share(u(&c["missing"]), calls),
                        c["mrr"]
                            .as_f64()
                            .map_or("-".to_string(), |m| format!("{m:.3}")),
                    ]
                })
                .collect()
            }),
        );
    }

    let _ = writeln!(o, "## Calls not scored or not replayed\n");
    table(
        &mut o,
        &[
            "Repo",
            "locate calls",
            "Failed or no answer",
            "No file touched after",
            "Worktree gone",
            "Worktree not indexed",
            "Replay failed",
        ],
        per_repo(d, |name, f| {
            let k = &f["skipped"];
            vec![vec![
                name.to_string(),
                n(u(&f["calls"])),
                n(u(&k["no_answer"])),
                n(u(&k["no_follow_up"])),
                n(u(&k["worktree_gone"])),
                n(u(&k["not_indexed"])),
                n(u(&k["replay_failed"])),
            ]]
        }),
    );
    let _ = writeln!(
        o,
        "Failed or no answer and no file touched after are not scored; worktree gone (the call's folder no longer exists), worktree not indexed (the folder is there, but the index holds no synced worktree for it: a subagent's worktree whose Beacon calls the session's own folder answered, say) and replay failed are scored as logged only.\n"
    );

    let _ = writeln!(o, "## locate straight after locate\n");
    let _ = writeln!(
        o,
        "A `locate` call whose next tool call was another `locate`; of those replayed, how many answers held the file touched next in the top 5.\n"
    );
    table(
        &mut o,
        &[
            "Repo",
            "Repeats",
            "Replayed",
            "Logged top 5",
            "Replay top 5",
        ],
        per_repo(d, |name, f| {
            let r = &f["repeats"];
            vec![vec![
                name.to_string(),
                n(u(&r["calls"])),
                n(u(&r["replayed"])),
                share(u(&r["logged_top5"]), u(&r["replayed"])),
                share(u(&r["replay_top5"]), u(&r["replayed"])),
            ]]
        }),
    );
    let _ = writeln!(
        o,
        "Replayed {} calls in {:.1} s.",
        n(u(&d["replays"])),
        u(&d["replay_ms"]) as f64 / 1000.0
    );
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranks_and_scores() {
        let files: Vec<String> = ["a", "b", "c", "d", "e", "f"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(rank(&files, "a"), Some(1));
        assert_eq!(rank(&files, "f"), Some(6));
        assert_eq!(rank(&files, "z"), None);
        let mut sc = Score::default();
        for r in [Some(1), Some(2), Some(4), Some(6), None] {
            sc.add(r);
        }
        assert_eq!(
            sc.json(),
            json!({"calls": 5, "rank1": 1, "top3": 2, "top5": 3, "anywhere": 4, "missing": 1,
                   "mrr": 0.383})
        );
        assert_eq!(Score::default().json()["mrr"], Value::Null);
    }
}
