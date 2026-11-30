//! `beacon misses --ranking`: how well `locate` ranked the file a session went on to touch,
//! for the answers in the session logs and for the same queries run again now. Reads the logs,
//! `repos.toml` and `index.db` (read-only, through the library, never the daemon); writes
//! nothing. For each replay that does not rank that file first, it says why (decision 0056).
//! See docs/benchmark.md#ranking-score and decisions 0046 and 0056.

use crate::git::{Checkout, Reader, SharedReader};
use crate::locate::{self, Kind, Placed, Query, Scope, holds, locate};
use crate::misses::{self, Located, Options, Tracked};
use crate::profile::Repo;
use crate::report::{n, pct, rows, s, table, u};
use crate::store::{self, File, Store};
use crate::transcript::norm;
use anyhow::Result;
use rayon::prelude::*;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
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

/// Why a replay did not rank the file touched next first (decision 0056), the closest first: a
/// batch keeps the closest of its calls' reasons.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Why {
    /// In the answer, below other files.
    Below,
    /// Ranked, but after the budget cut.
    Budget,
    /// Not ranked: its text holds every term the text stage looks for, but the stage kept others.
    TextCap,
    /// Not ranked: it holds some of the terms, none in a name or its path.
    SomeTerms,
    /// Not ranked: it holds none of the terms.
    NoTerms,
    /// Of another kind than the answer's (a test or a doc after code answered).
    OtherKind,
    /// Hidden by the profile, not indexed, or outside the module asked.
    Hidden,
    /// Not in the view of the worktree replayed.
    NotInView,
}

/// Each reason's key in the JSON and its column in the text, in [`Why`]'s order.
const WHYS: [(&str, &str); 8] = [
    ("below", "Below others"),
    ("budget", "Cut by the budget"),
    ("text_cap", "Text stage cap"),
    ("some_terms", "Some terms only"),
    ("no_terms", "No term"),
    ("other_kind", "Other kind"),
    ("hidden", "Hidden"),
    ("not_in_view", "Not in view"),
];

/// The parts a file ranked above another won on, in the order `locate` compares them: a
/// stage-1 (exact name) hit, more terms covered, not test code, a higher score, and the rest
/// (exported, code before tests, the shorter path).
const PARTS: [(&str, &str); 5] = [
    ("name", "Exact name"),
    ("terms", "More terms"),
    ("test", "Not test code"),
    ("score", "Higher score"),
    ("tie", "Tie"),
];

/// The query's words, as `locate::terms_of` counts them (a qualified name is one), in buckets.
const WORDS: [&str; 5] = ["0-1", "2", "3", "4-5", "6+"];

fn words_bucket(n: usize) -> usize {
    match n {
        0 | 1 => 0,
        2 => 1,
        3 => 2,
        4 | 5 => 3,
        _ => 4,
    }
}

/// What a replay made of the file touched next, for a call whose batch did not rank it first.
struct Diagnosis {
    why: Why,
    /// Its place among the files `locate` ranked, before the budget cut.
    full_rank: Option<usize>,
    /// For a ranked code or test file: how many files above it won on each of [`PARTS`], and
    /// the part the first file won on.
    above: Option<([u64; 5], usize)>,
    /// The query's terms neither its path nor its text holds; `None` when the view lacks it or
    /// its text cannot be read.
    missing: Option<Vec<String>>,
    /// It lacks a term whose stem ([`stem`]) it holds.
    stem: bool,
    /// For [`Why::TextCap`]: the files of the query's scope the full-text table offers for
    /// every term, and whether this one was among those the text stage reads.
    text: Option<(usize, bool)>,
}

/// A term's stem as A8 would try it: a word of 5 or more letters ending in `ing`, `es`, `ed`
/// or `s`, without that ending, when 3 or more letters are left.
fn stem(t: &str) -> Option<&str> {
    if t.chars().count() < 5 || !t.chars().all(char::is_alphabetic) {
        return None;
    }
    ["ing", "es", "ed", "s"]
        .iter()
        .find_map(|e| t.strip_suffix(e))
        .filter(|s| s.chars().count() >= 3)
}

/// The first of [`PARTS`] on which `a` ranks before `b`.
fn part(a: &Placed, b: &Placed) -> usize {
    if a.stage1 != b.stage1 {
        0
    } else if a.covered != b.covered {
        1
    } else if a.test != b.test {
        2
    } else if a.score != b.score {
        3
    } else {
        4
    }
}

/// Counts of the reasons for the replays that did not rank the file touched next first.
#[derive(Default, Clone, Copy)]
struct Reasons {
    misses: u64,
    /// Per [`Why`].
    why: [u64; 8],
    /// Misses no reason could be worked out for (the worktree, or the file's text, could not
    /// be read).
    unknown: u64,
    stem: u64,
    /// Text stage cap misses whose file was beyond the shortest files the stage reads.
    text_unread: u64,
    /// Ranked code and test files: the part the first file won on.
    first_by: [u64; 5],
}

impl Reasons {
    fn add(&mut self, d: Option<&Diagnosis>) {
        self.misses += 1;
        let Some(d) = d else {
            self.unknown += 1;
            return;
        };
        self.why[d.why as usize] += 1;
        self.stem += u64::from(d.stem);
        self.text_unread += u64::from(d.text.is_some_and(|t| !t.1));
        if let Some((_, first)) = d.above {
            self.first_by[first] += 1;
        }
    }

    fn sum(&mut self, o: &Reasons) {
        self.misses += o.misses;
        for (a, b) in self.why.iter_mut().zip(o.why) {
            *a += b;
        }
        self.unknown += o.unknown;
        self.stem += o.stem;
        self.text_unread += o.text_unread;
        for (a, b) in self.first_by.iter_mut().zip(o.first_by) {
            *a += b;
        }
    }

    fn json(&self) -> Value {
        let mut o = serde_json::Map::new();
        o.insert("misses".into(), json!(self.misses));
        for ((key, _), count) in WHYS.iter().zip(self.why) {
            o.insert(key.to_string(), json!(count));
        }
        o.insert("unknown".into(), json!(self.unknown));
        o.insert("stem".into(), json!(self.stem));
        o.insert("text_unread".into(), json!(self.text_unread));
        let first: serde_json::Map<String, Value> = PARTS
            .iter()
            .zip(self.first_by)
            .map(|((key, _), count)| (key.to_string(), json!(count)))
            .collect();
        o.insert("first_by".into(), Value::Object(first));
        Value::Object(o)
    }
}

/// The replay score and the reasons of one group of calls (by words, by kind).
#[derive(Default, Clone)]
struct Group {
    replay: Score,
    reasons: Reasons,
}

impl Group {
    fn add(&mut self, rank: Option<usize>, d: Option<&Diagnosis>) {
        self.replay.add(rank);
        if rank != Some(1) {
            self.reasons.add(d);
        }
    }

    fn json(&self, key: &str, label: &str) -> Value {
        json!({ key: label, "replay": self.replay.json(), "reasons": self.reasons.json() })
    }
}

/// One repo's `locate` calls: the scores and why calls were skipped. A batch (the `locate`
/// calls of one assistant message) counts as one call everywhere but in `calls`, `batches` and
/// `batched_calls`.
#[derive(Default, Clone)]
struct Figures {
    /// Every `locate` call.
    calls: u64,
    /// Batches of two or more calls, and the calls in them.
    batches: u64,
    batched_calls: u64,
    /// Every call of the batch failed, or the log holds no answer.
    no_answer: u64,
    /// None of the next file-touching calls named a file the index holds.
    no_follow_up: u64,
    /// The call's folder is gone: no replay.
    worktree_gone: u64,
    /// The call's folder is there, but its worktree is not among the index's synced ones (a
    /// subagent's worktree that no Beacon call ran in, say): no replay.
    not_indexed: u64,
    /// The worktree's setup or the replayed `locate` of one of the batch's calls failed.
    replay_failed: u64,
    /// The logged answers of every scored call.
    logged: Score,
    /// The logged answers of the calls replayed, and the replays.
    logged_replayed: Score,
    replay: Score,
    /// `locate` calls whose next tool call was a `locate` in another assistant message; of
    /// those replayed, how many held the file touched next in the top 5, logged and replayed.
    repeats: u64,
    repeats_replayed: u64,
    repeats_logged_top5: u64,
    repeats_replay_top5: u64,
    /// Why the replays that did not rank the file touched next first did not.
    reasons: Reasons,
}

impl Figures {
    fn sum(&mut self, o: &Figures) {
        self.calls += o.calls;
        self.batches += o.batches;
        self.batched_calls += o.batched_calls;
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
        self.reasons.sum(&o.reasons);
    }

    fn json(&self) -> Value {
        json!({
            "calls": self.calls,
            "batches": self.batches,
            "batched_calls": self.batched_calls,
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
            "reasons": self.reasons.json(),
        })
    }
}

/// The 1-based place of `file` among an answer's files.
fn rank(files: &[String], file: &str) -> Option<usize> {
    files.iter().position(|f| f == file).map(|i| i + 1)
}

/// The best of a batch's ranks: the smallest, `None` when no answer holds the file.
fn best(ranks: impl Iterator<Item = Option<usize>>) -> Option<usize> {
    ranks.flatten().min()
}

/// The synced worktree a call ran in: the one whose root is the longest root of the repo
/// holding the call's folder.
fn worktree<'a>(t: &'a Tracked, cwd: &str) -> Option<&'a (i64, String)> {
    let root = t.root_of(&norm(cwd))?;
    t.synced.iter().find(|(_, s)| norm(s) == root)
}

/// The files the current build's `locate` names for the logged input, in order: the library
/// call on the index opened read-only, as `beacon misses` asks for its `locate` answers, inside
/// the batch's read transaction (see [`run`]). No daemon, so no ledger row, no refresh and no
/// session state.
fn replay(store: &Store, c: &Checkout, repo: &Repo, input: &Value) -> Option<Vec<String>> {
    let q = query_of(input)?;
    let answer = locate(store, c, repo, &q).ok()?;
    Some(misses::ranked_files(&misses::pointer_lines(&answer)))
}

/// The logged input as a `locate` query; `None` when `locate` cannot read it.
fn query_of(input: &Value) -> Option<Query> {
    serde_json::from_value(json!({
        "text": input["query"],
        "kind": input["kind"],
        "module": input["module"],
        "budget": input["budget"],
    }))
    .ok()
}

/// The kind of file the replay's answer was made of, and its files, each once in answer order
/// and lower case, before the budget cut: for code and tests also the parts that ordered them.
/// With no kind asked, as `locate` falls through: code, else tests, else docs, else code.
fn answered(
    store: &Store,
    c: &Checkout,
    repo: &Repo,
    q: &Query,
) -> Option<(&'static str, Vec<Placed>, Vec<String>)> {
    let ranked = |want: &'static str| -> Option<(&'static str, Vec<Placed>, Vec<String>)> {
        if want == "docs" {
            let all = Query {
                budget: Some(usize::MAX),
                ..q.clone()
            };
            let text = crate::docs::locate(store, c, repo, &all).ok()?;
            let files = misses::ranked_files(&misses::pointer_lines(&text));
            return Some((want, Vec::new(), files));
        }
        let placed = locate::placed(store, c, repo, q, want).ok()?;
        let files = placed.iter().map(|p| p.path.to_lowercase()).collect();
        Some((want, placed, files))
    };
    match q.kind {
        Some(Kind::Code) => ranked("code"),
        Some(Kind::Tests) => ranked("test"),
        Some(Kind::Docs) => ranked("docs"),
        None => {
            let code = ranked("code")?;
            if !code.2.is_empty() {
                return Some(code);
            }
            for want in ["test", "docs"] {
                let found = ranked(want)?;
                if !found.2.is_empty() {
                    return Some(found);
                }
            }
            Some(code)
        }
    }
}

/// The file touched next as the view of the worktree replayed holds it, looked up once for a
/// batch's reasons.
struct Target {
    file: File,
    /// Its text and the text in lower case; `None` when it cannot be read (an overlay file
    /// changed since the last sync, or a git error).
    text: Option<(String, String)>,
}

/// `next` (a repo-relative file in `norm` form) in the view of the worktree replayed, with its
/// text: `Some(None)` when the view lacks it, `None` when the view cannot be read.
fn target(store: &Store, c: &Checkout, reader: &Reader, next: &str) -> Option<Option<Target>> {
    let all = store::files_shared(store, locate::worktree(store, c).ok()?).ok()?;
    let Some(f) = all.iter().find(|f| norm(&f.path) == next) else {
        return Some(None);
    };
    let text = locate::file_text(reader, f).ok().flatten().map(|t| {
        let lower = t.to_lowercase();
        (t, lower)
    });
    Some(Some(Target {
        file: f.clone(),
        text,
    }))
}

/// Why the replay of `q` did not rank `next` (a repo-relative file in `norm` form; `target` as
/// the view holds it, `None` when it lacks it) first; `shown` when its answer named it.
/// Read-only, inside the batch's read transaction as [`replay`]. `None` when the stages fail,
/// or when the reason would need the file's text and it cannot be read.
fn diagnose(
    store: &Store,
    c: &Checkout,
    repo: &Repo,
    target: Option<&Target>,
    q: &Query,
    next: &str,
    shown: bool,
) -> Option<Diagnosis> {
    let mut d = Diagnosis {
        why: Why::NotInView,
        full_rank: None,
        above: None,
        missing: None,
        stem: false,
        text: None,
    };
    let Some(Target { file: f, text }) = target else {
        return Some(d);
    };
    let (kind, placed, files) = answered(store, c, repo, q)?;
    let sc = locate::scope(store, c, repo, q, kind).ok()?;
    let path = f.path.to_lowercase();
    let held = |(text, lower): &(String, String), t: &str| {
        holds(text, lower, t) || holds(&f.path, &path, t)
    };
    if let Some(tx) = text {
        let missing: Vec<String> = sc.terms.iter().filter(|t| !held(tx, t)).cloned().collect();
        d.stem = missing.iter().any(|t| stem(t).is_some_and(|s| held(tx, s)));
        d.missing = Some(missing);
    }
    d.why = if !f.indexed || repo.hidden(&f.path) {
        Why::Hidden
    } else if f.kind != kind {
        Why::OtherKind
    } else if !sc.files.iter().any(|g| g.path == f.path) {
        Why::Hidden
    } else if let Some(i) = files.iter().position(|p| p == next) {
        d.full_rank = Some(i + 1);
        if let Some(mine) = placed.get(i).filter(|_| i > 0) {
            let mut above = [0; 5];
            for p in &placed[..i] {
                above[part(p, mine)] += 1;
            }
            d.above = Some((above, part(&placed[0], mine)));
        }
        if shown { Why::Below } else { Why::Budget }
    } else {
        // The rest needs the file's text: no reason when it cannot be read.
        let (text, lower) = text.as_ref()?;
        let missing = d.missing.as_ref()?.len();
        if !sc.long.is_empty() && sc.long.iter().all(|t| holds(text, lower, t)) {
            d.text = Some(text_candidates(store, &sc, f));
            Why::TextCap
        } else if missing < sc.terms.len() {
            Why::SomeTerms
        } else {
            Why::NoTerms
        }
    };
    Some(d)
}

/// The files of the scope the full-text table offers for every long term, and whether `f` is
/// among those the text stage reads ([`crate::fulltext::candidates`], as `locate` reads them).
fn text_candidates(store: &Store, sc: &Scope, f: &File) -> (usize, bool) {
    let (read, offered) =
        crate::fulltext::candidates(store, &sc.files, &sc.by_blob, &sc.long).unwrap_or_default();
    (offered, read.contains(&f.blob_id))
}

/// A batch's replay: its best rank, the call that stands for it (the first ranking the file
/// first, else the one whose reason is closest) and, when the rank is not 1, why.
struct Replayed {
    rank: Option<usize>,
    call: usize,
    why: Option<Diagnosis>,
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
    // The batches to replay (their calls with an answer), with their worktree and the logged
    // rank. A batch is scored as one call: the best rank of the file touched after it among
    // its answers. Its calls share the folder, the file touched next and the repeat.
    let mut jobs: Vec<(Vec<&Located>, i64, Option<usize>)> = Vec::new();
    let batches = runs
        .iter()
        .flat_map(|r| r.located.chunk_by(|a, b| a.batch == b.batch));
    for batch in batches {
        let l = &batch[0];
        let f = &mut per_repo[l.repo];
        f.calls += batch.len() as u64;
        if batch.len() > 1 {
            f.batches += 1;
            f.batched_calls += batch.len() as u64;
        }
        f.repeats += u64::from(l.repeated);
        let answered: Vec<&Located> = batch.iter().filter(|c| !c.failed).collect();
        if answered.is_empty() {
            f.no_answer += 1;
            continue;
        }
        let Some(next) = &l.next else {
            f.no_follow_up += 1;
            continue;
        };
        let logged = best(answered.iter().map(|c| rank(&c.logged, next)));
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
        views
            .entry(*id)
            .or_insert_with(|| misses::view_setup(home, store, root));
        jobs.push((answered, *id, logged));
    }

    // In parallel, one read-only connection per chunk; the calls of one worktree stay together
    // so each connection's caches serve many calls. A batch's replayed rank is the best of its
    // calls' replays, `None` when one of them failed.
    let start = Instant::now();
    jobs.sort_by_key(|j| j.1);
    let chunk = jobs.len().div_ceil(rayon::current_num_threads()).max(1);
    let path = home.join("index.db");
    let answers: Vec<Option<Replayed>> = jobs
        .par_chunks(chunk)
        .flat_map_iter(|part| {
            let store = Store::open_read_only(&path).ok().flatten();
            // The worktree's reader for the file texts the reasons look at.
            let mut reader: Option<(i64, Option<Reader>)> = None;
            part.iter()
                .map(|(calls, id, _)| {
                    let (c, r) = views[id].as_ref()?;
                    let store = store.as_ref()?;
                    // One read transaction for the batch's replays and reasons, so a sync the
                    // daemon commits meanwhile cannot give them two index states.
                    let _snapshot = store.conn.unchecked_transaction().ok()?;
                    let next = calls[0].next.as_deref().unwrap_or_default();
                    let mut ranks = Vec::new();
                    for l in calls {
                        ranks.push(rank(&replay(store, c, r, &l.input)?, next));
                    }
                    let best = best(ranks.iter().copied());
                    if best == Some(1) {
                        let call = ranks.iter().position(|&r| r == Some(1)).unwrap_or(0);
                        return Some(Replayed {
                            rank: best,
                            call,
                            why: None,
                        });
                    }
                    if reader.as_ref().is_none_or(|(i, _)| i != id) {
                        let opened = SharedReader::open(c).ok().map(|s| s.reader());
                        reader = Some((*id, opened));
                    }
                    let why = reader.as_ref().and_then(|(_, rd)| {
                        let target = target(store, c, rd.as_ref()?, next)?;
                        calls
                            .iter()
                            .zip(&ranks)
                            .enumerate()
                            .filter_map(|(i, (l, rk))| {
                                let q = query_of(&l.input)?;
                                let t = target.as_ref();
                                Some((i, diagnose(store, c, r, t, &q, next, rk.is_some())?))
                            })
                            .min_by_key(|(_, d)| (d.why, d.full_rank.unwrap_or(usize::MAX)))
                    });
                    Some(Replayed {
                        rank: best,
                        call: why.as_ref().map_or(0, |w| w.0),
                        why: why.map(|w| w.1),
                    })
                })
                .collect::<Vec<_>>()
        })
        .collect();
    let replay_ms = start.elapsed().as_millis() as u64;
    let replays = jobs.iter().map(|j| j.0.len() as u64).sum::<u64>();
    let mut by_words = vec![Group::default(); WORDS.len()];
    let mut by_kind: BTreeMap<String, Group> = BTreeMap::new();
    let mut diagnoses = Vec::new();
    for ((calls, _, logged), replayed) in jobs.iter().zip(answers) {
        let l = calls[0];
        let f = &mut per_repo[l.repo];
        let Some(Replayed { rank, call, why }) = replayed else {
            f.replay_failed += 1;
            continue;
        };
        f.logged_replayed.add(*logged);
        f.replay.add(rank);
        if l.repeated {
            f.repeats_replayed += 1;
            f.repeats_logged_top5 += u64::from(logged.is_some_and(|r| r <= 5));
            f.repeats_replay_top5 += u64::from(rank.is_some_and(|r| r <= 5));
        }
        let input = &calls[call].input;
        let words = locate::terms_of(input["query"].as_str().unwrap_or_default()).len();
        let kind = input["kind"].as_str().unwrap_or("none");
        let d = why.as_ref();
        by_words[words_bucket(words)].add(rank, d);
        by_kind.entry(kind.to_string()).or_default().add(rank, d);
        if rank == Some(1) {
            continue;
        }
        f.reasons.add(d);
        diagnoses.push(json!({
            "repo": repos[l.repo].name,
            "query": input["query"],
            "kind": input["kind"],
            "module": input["module"],
            "budget": input["budget"],
            "words": words,
            "file": l.next,
            "rank": rank,
            "reason": d.map(|d| WHYS[d.why as usize].0),
            "full_rank": d.and_then(|d| d.full_rank),
            "above": d.and_then(|d| d.above).map(|(above, first)| {
                let mut o: serde_json::Map<String, Value> = PARTS
                    .iter()
                    .zip(above)
                    .map(|((key, _), count)| (key.to_string(), json!(count)))
                    .collect();
                o.insert("first".into(), json!(PARTS[first].0));
                Value::Object(o)
            }),
            "missing_terms": d.and_then(|d| d.missing.as_ref()),
            "stem": d.is_some_and(|d| d.stem),
            "text_candidates": d.and_then(|d| d.text).map(|t| t.0),
            "text_read": d.and_then(|d| d.text).map(|t| t.1),
        }));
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
        "by_words": WORDS.iter().zip(&by_words).map(|(w, g)| g.json("words", w)).collect::<Vec<_>>(),
        "by_kind": by_kind.iter().map(|(k, g)| g.json("kind", k)).collect::<Vec<_>>(),
        "diagnoses": diagnoses,
    }))
}

/// The rows of each repo with `locate` calls and then the total's (with more than one such
/// repo), as `cells` makes them.
fn per_repo(d: &Value, cells: impl Fn(&Value) -> Vec<Vec<String>>) -> Vec<Vec<String>> {
    let repos = rows(&d["repos"]).iter().filter(|r| u(&r["calls"]) > 0);
    misses::repo_rows(repos, &d["total"], cells)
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
        "For each `locate` call, the file the session touched next stands for the file it was looking for: the first file the index holds that one of the next {window} calls that touch a file (Read, a shell read or search, Edit, Beacon's `read`) after the assistant message the call was in names (a call in the same message could not see the answer). That is an approximation, not the right answer: a session may open a file for another reason, or get what it needed from the pointer line alone. Logged is the answer the session got; replay is the same query, kind, module and budget run now by this build's `locate` against the current index of the worktree the call ran in. Rank counts files, each once, in the order the answer names them; MRR is the mean of 1/rank, 0 when the file is missing. Repos with no `locate` call in the window are left out of the tables.\n"
    );
    let _ = writeln!(
        o,
        "A batch, the `locate` calls one assistant message makes at once, counts as one call in the tables below but the locate calls column: the file touched next is the first one after the message, its rank the best among the batch's answers, and a `locate` in the same message is no repeat. {} of the {} `locate` calls were in {} batches of two or more.\n",
        n(u(&d["total"]["batched_calls"])),
        n(u(&d["total"]["calls"])),
        n(u(&d["total"]["batches"]))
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
            per_repo(d, |f| {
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
        per_repo(d, |f| {
            let k = &f["skipped"];
            vec![vec![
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
        "Locate calls counts every call; the other columns count a batch once (failed or no answer: every call of the batch). Failed or no answer and no file touched after are not scored; worktree gone (the call's folder no longer exists), worktree not indexed (the folder is there, but the index holds no synced worktree for it: a subagent's worktree whose Beacon calls the session's own folder answered, say) and replay failed are scored as logged only.\n"
    );

    let _ = writeln!(o, "## locate straight after locate\n");
    let _ = writeln!(
        o,
        "A `locate` call or batch whose next tool call was a `locate` in a later assistant message; of those replayed, how many answers held the file touched next in the top 5.\n"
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
        per_repo(d, |f| {
            let r = &f["repeats"];
            vec![vec![
                n(u(&r["calls"])),
                n(u(&r["replayed"])),
                share(u(&r["logged_top5"]), u(&r["replayed"])),
                share(u(&r["replay_top5"]), u(&r["replayed"])),
            ]]
        }),
    );
    render_reasons(&mut o, d);
    let _ = writeln!(
        o,
        "Replayed {} calls in {:.1} s, with the reasons of {} misses.",
        n(u(&d["replays"])),
        u(&d["replay_ms"]) as f64 / 1000.0,
        n(u(&d["total"]["reasons"]["misses"]))
    );
    o
}

/// The reasons' columns of a `reasons` object: the misses, then each reason with its share.
fn reason_cells(r: &Value) -> Vec<String> {
    let misses = u(&r["misses"]);
    let mut row = vec![n(misses)];
    row.extend(WHYS.iter().map(|(key, _)| share(u(&r[*key]), misses)));
    row
}

/// The reasons' part of the text: per repo, what ranked above, by words and by kind.
fn render_reasons(o: &mut String, d: &Value) {
    let head = |first: &'static str, before: &[&'static str], after: &[&'static str]| {
        let mut h = vec![first];
        h.extend(before);
        h.push("Misses");
        h.extend(WHYS.iter().map(|(_, title)| *title));
        h.extend(after);
        h
    };
    let _ = writeln!(o, "## Why the file touched next was not first\n");
    let _ = writeln!(
        o,
        "For each replayed call or batch whose replay did not rank the file touched next first (a miss), the reason this build gives from the index it replayed against; a batch counts once, with the closest reason among its calls. Below others: in the answer, not first. Cut by the budget: ranked, but after the budget's cut. Text stage cap: not ranked; its text holds every term of 3 or more characters, but no name or path matched and the text stage kept other files (it keeps the 30 with the most matching lines, of the {} with the fewest lines when more hold every term). Some terms only: not ranked; it holds some of the terms, none in a name or its path. No term: it holds none of them. Other kind: a test or docs file where code answered, or the other way round. Hidden: hidden by the profile, not indexed, or outside the module asked. Not in view: the worktree replayed does not hold it (added or deleted since, or only another worktree has it). Stem would match counts, beside the reason, the misses whose file lacks a term of 5 or more letters ending in s, es, ed or ing but holds it without that ending.\n",
        n(crate::fulltext::READ_MAX as u64)
    );
    table(
        o,
        &head("Repo", &[], &["Stem would match"]),
        per_repo(d, |f| {
            let r = &f["reasons"];
            let mut row = reason_cells(r);
            row.push(share(u(&r["stem"]), u(&r["misses"])));
            vec![row]
        }),
    );
    let t = &d["total"]["reasons"];
    if u(&t["text_cap"]) > 0 {
        let _ = writeln!(
            o,
            "Of the {} text stage cap misses, {} were beyond the {} files with the fewest lines the text stage reads.\n",
            n(u(&t["text_cap"])),
            n(u(&t["text_unread"])),
            n(crate::fulltext::READ_MAX as u64)
        );
    }
    if u(&t["unknown"]) > 0 {
        let _ = writeln!(
            o,
            "{} misses got no reason: their worktree's files, or the file's text, could not be read.\n",
            n(u(&t["unknown"]))
        );
    }

    let _ = writeln!(o, "## What ranked above it\n");
    let _ = writeln!(
        o,
        "For a code or test file below others or cut by the budget, the part on which the answer's first file ranked before it, in the order `locate` compares them: an exact name (stage 1), more of the query's terms covered, not test code, a higher score, else a tie (exported, code before tests, the shorter path). Docs answers are not split. The JSON counts, per miss, every file above it.\n"
    );
    let mut parts = vec!["Repo", "Ranked, not first"];
    parts.extend(PARTS.iter().map(|(_, title)| *title));
    table(
        o,
        &parts,
        per_repo(d, |f| {
            let by = &f["reasons"]["first_by"];
            let all: u64 = PARTS.iter().map(|(key, _)| u(&by[*key])).sum();
            let mut row = vec![n(all)];
            row.extend(PARTS.iter().map(|(key, _)| share(u(&by[*key]), all)));
            vec![row]
        }),
    );

    let _ = writeln!(o, "## By number of words and by kind\n");
    let _ = writeln!(
        o,
        "The replays by the number of words in the query (its words of 2 or more characters, without the question and stop words `locate` drops; a qualified name such as `Cart::total` counts as one word, though `locate` searches its parts) and by the kind asked (none: no kind): how often the replay ranked the file touched next first, its MRR, and the reasons of the misses. A batch counts with the call that stands for it: the first that ranked the file first, else the one with the closest reason.\n"
    );
    for (key, first) in [("by_words", "Words"), ("by_kind", "Kind")] {
        let label = if key == "by_words" { "words" } else { "kind" };
        let rows_of: Vec<Vec<String>> = rows(&d[key])
            .iter()
            .filter(|g| u(&g["replay"]["calls"]) > 0)
            .map(|g| {
                let sc = &g["replay"];
                let calls = u(&sc["calls"]);
                let mut row = vec![
                    s(&g[label]).to_string(),
                    n(calls),
                    share(u(&sc["rank1"]), calls),
                    sc["mrr"]
                        .as_f64()
                        .map_or("-".to_string(), |m| format!("{m:.3}")),
                ];
                row.extend(reason_cells(&g["reasons"]));
                row
            })
            .collect();
        table(o, &head(first, &["Calls", "Rank 1", "MRR"], &[]), rows_of);
    }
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
        assert_eq!(best([None, Some(4), Some(2)].into_iter()), Some(2));
        assert_eq!(best([None, None].into_iter()), None);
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

    #[test]
    fn stems_parts_and_word_buckets() {
        for (term, want) in [
            ("parsing", Some("pars")),
            ("classes", Some("class")),
            ("indexed", Some("index")),
            ("tokens", Some("token")),
            ("uses", None),
            ("cart", None),
            ("total", None),
            ("v1_files", None),
        ] {
            assert_eq!(stem(term), want, "{term}");
        }
        let at = |stage1, covered, test, score| Placed {
            path: String::new(),
            stage1,
            covered,
            test,
            score,
        };
        let mine = at(false, 2, false, 40);
        assert_eq!(part(&at(true, 1, true, 10), &mine), 0);
        assert_eq!(part(&at(false, 3, true, 10), &mine), 1);
        assert_eq!(part(&at(false, 2, false, 50), &at(false, 2, true, 60)), 2);
        assert_eq!(part(&at(false, 2, false, 50), &mine), 3);
        assert_eq!(part(&at(false, 2, false, 40), &mine), 4);
        let buckets: Vec<&str> = [0, 1, 2, 3, 4, 5, 6, 12]
            .iter()
            .map(|&n| WORDS[words_bucket(n)])
            .collect();
        assert_eq!(buckets, ["0-1", "0-1", "2", "3", "4-5", "4-5", "6+", "6+"]);
    }
}
