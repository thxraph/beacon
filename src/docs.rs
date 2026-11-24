//! The docs layer: `locate --kind docs` over Markdown sections, and the section lookups `read`
//! uses for Markdown files.

use crate::budget::cut;
use crate::git::Checkout;
use crate::locate::{
    Answer, PICKED_BONUS, Query, Scope, TEXT_PER_FILE, holds, noted, one_word, scope, worktree,
};
use crate::pointer::{self, Pointer};
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSection};
use anyhow::Result;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

struct Cand {
    file: usize,
    section: StoredSection,
    score: i32,
    /// Its own evidence: whether its own (last) heading holds a term, and its matching lines.
    own: (bool, i32),
}

/// Ranked pointers to sections of the worktree's Markdown files, cut to the budget.
pub fn locate(store: &Store, checkout: &Checkout, repo: &Repo, q: &Query) -> Result<String> {
    Ok(answer(store, checkout, repo, q, "")?.text)
}

/// [`locate`], with `title` as a line before the pointers when not empty.
pub(crate) fn answer(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    title: &str,
) -> Result<Answer> {
    let Scope {
        terms,
        budget,
        files,
        by_blob,
        long,
        picked,
        note,
        mut head,
        ..
    } = scope(store, checkout, repo, q, "docs")?;
    let whole = q.text.trim();
    // The heading equal to the query counts as typed, and a one-word query with its ends cleaned.
    let exact = [whole.to_lowercase(), one_word(whole).to_lowercase()];
    let wt = worktree(store, checkout)?;
    let covered_in = |hay: &str| -> HashSet<usize> {
        let lower = hay.to_lowercase();
        (0..terms.len())
            .filter(|&i| holds(hay, &lower, &terms[i]))
            .collect()
    };
    let mut cands: HashMap<(usize, usize), Cand> = HashMap::new();
    let mut add = |file: usize, section: &StoredSection, score: i32| {
        let c = cands.entry((file, section.start)).or_insert(Cand {
            file,
            section: section.clone(),
            score,
            own: (false, 0),
        });
        c.score = c.score.max(score);
    };

    // Headings.
    let mut lap = crate::trace::Lap::start();
    let mut rows = 0;
    let mut seen = HashSet::new();
    // The trail's score of a section whose own heading holds no term, by blob and start: not a
    // candidate by its trail, it keeps that score when its own lines make it one.
    let mut by_ancestors: HashMap<(i64, usize), i32> = HashMap::new();
    for t in &terms {
        let found = store::sections_with_trail_like(store, wt, t)?;
        rows += found.len();
        for s in found {
            let Some(at) = by_blob.get(&s.blob_id) else {
                continue;
            };
            if !seen.insert((s.blob_id, s.start)) {
                continue;
            }
            let n = covered_in(&s.trail).len() as i32;
            if n == 0 {
                continue;
            }
            let score = if exact.contains(&last_heading(&s.trail).to_lowercase()) {
                100
            } else if n as usize == terms.len() {
                80
            } else {
                50 + 10 * (n - 1)
            };
            if covered_in(last_heading(&s.trail)).is_empty() {
                by_ancestors.insert((s.blob_id, s.start), score);
                continue;
            }
            for &file in at {
                add(file, &s, score);
            }
        }
    }

    crate::trace::add("section_rows", rows);
    lap.lap("headings");

    // Text: each matching line counts for the section whose own range holds it.
    let mut line_terms: HashMap<(i64, usize), HashSet<usize>> = HashMap::new();
    // Per section, by blob and start: its matching lines.
    let mut own_lines: HashMap<(i64, usize), i32> = HashMap::new();
    if !long.is_empty() {
        let blobs = crate::fulltext::best(store, checkout, &files, &by_blob, &long)?;
        lap.lap("fulltext");
        crate::trace::add("text_files", blobs.len());
        for (blob, text) in blobs {
            let at = &by_blob[&blob];
            let sections = store::sections_of(store, blob)?;
            let mut counts: HashMap<usize, i32> = HashMap::new();
            for (i, line) in text.lines().enumerate() {
                let lower = line.to_lowercase();
                if !long.iter().any(|t| holds(line, &lower, t)) {
                    continue;
                }
                let n = i + 1;
                let Some(k) = sections
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.start <= n && n <= s.own_end)
                    .max_by_key(|(_, s)| s.level)
                    .map(|(k, _)| k)
                else {
                    continue;
                };
                *counts.entry(k).or_default() += 1;
                line_terms
                    .entry((blob, sections[k].start))
                    .or_default()
                    .extend(covered_in(line));
            }
            own_lines.extend(counts.iter().map(|(&k, &c)| ((blob, sections[k].start), c)));
            let mut hits: Vec<(i32, usize)> = counts
                .into_iter()
                .map(|(k, c)| (35 + (3 * (c - 1)).min(15), k))
                .collect();
            hits.sort_by_key(|&(score, k)| (Reverse(score), sections[k].start));
            hits.truncate(TEXT_PER_FILE);
            for (score, k) in hits {
                for &file in at {
                    add(file, &sections[k], score);
                }
            }
        }
    }

    lap.lap("text");

    // Paths: the file's first section.
    let mut path_files = 0;
    for (file, f) in files.iter().enumerate() {
        let path = f.path.to_lowercase();
        if terms.iter().any(|t| holds(&f.path, &path, t))
            && let Some(first) = store::sections_of(store, f.blob_id)?.first()
        {
            path_files += 1;
            add(file, first, 20);
        }
    }
    crate::trace::add("path_files", path_files);
    lap.lap("paths");

    // Covered terms in all, then those in the trail alone.
    let mut ranked: Vec<((usize, usize), Cand)> = cands
        .into_values()
        .map(|mut c| {
            if let Some(&trail) = by_ancestors.get(&(c.section.blob_id, c.section.start)) {
                c.score = c.score.max(trail);
            }
            if picked[c.file] {
                c.score += PICKED_BONUS;
            }
            let at = (c.section.blob_id, c.section.start);
            c.own = (
                !covered_in(last_heading(&c.section.trail)).is_empty(),
                own_lines.get(&at).copied().unwrap_or(0),
            );
            let mut covered = covered_in(&c.section.trail);
            let named = covered.len();
            covered.extend(covered_in(&files[c.file].path));
            if let Some(more) = line_terms.get(&(c.section.blob_id, c.section.start)) {
                covered.extend(more);
            }
            ((covered.len(), named), c)
        })
        .collect();
    ranked.sort_by(|(na, a), (nb, b)| {
        let (pa, pb) = (&files[a.file].path, &files[b.file].path);
        (
            Reverse(na.0),
            Reverse(na.1),
            Reverse(a.score),
            a.section.level,
        )
            .cmp(&(
                Reverse(nb.0),
                Reverse(nb.1),
                Reverse(b.score),
                b.section.level,
            ))
            .then(pa.len().cmp(&pb.len()))
            .then(pa.cmp(pb))
            .then(a.section.start.cmp(&b.section.start))
    });

    let ranked = one_per_branch(ranked);
    crate::trace::add("hits", ranked.len());
    lap.lap("score");
    if ranked.is_empty() {
        let text = noted(&note, format!("nothing found for \"{whole}\""));
        return Ok(Answer { text, found: false });
    }
    let lines = ranked.iter().map(|c| {
        let (f, s) = (&files[c.file], &c.section);
        pointer::format(&f.path, s.start, s.end, &s.trail, &f.hash)
    });
    if !title.is_empty() {
        head = noted(&head, title.to_string());
    }
    let text = cut(&head, lines, budget);
    lap.lap("format");
    Ok(Answer { text, found: true })
}

/// Longest section, in lines, that stands for the sections inside it that tie with it.
const SHORT_SECTION: usize = 60;

/// The ranked sections with one line per branch (decision 0011, 2026-11-24): a section and the
/// sections inside it with the same coverage (`ranked`'s key) give one line, at the place of
/// the best of them: the section itself when it is at most [`SHORT_SECTION`] lines, else the
/// one inside with the most evidence of its own (a term in its own heading, then its own
/// matching lines; audit 14 N3). A section whose own heading holds a term is never folded into
/// one around it: it heads its own branch.
fn one_per_branch(ranked: Vec<((usize, usize), Cand)>) -> Vec<Cand> {
    let mut by_file: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, (_, c)) in ranked.iter().enumerate() {
        by_file.entry(c.file).or_default().push(i);
    }
    let holds = |a: usize, b: usize| {
        let (a, b) = (&ranked[a].1.section, &ranked[b].1.section);
        a.start < b.start && b.end <= a.end
    };
    // Each section's branch: the nearest section holding it with the same coverage whose own
    // heading holds a term, else the outermost one with the same coverage, else itself.
    let root: Vec<usize> = ranked
        .iter()
        .enumerate()
        .map(|(i, (key, c))| {
            if c.own.0 {
                return i;
            }
            let holders: Vec<usize> = by_file[&c.file]
                .iter()
                .copied()
                .filter(|&j| ranked[j].0 == *key && holds(j, i))
                .collect();
            let start = |j: &usize| ranked[*j].1.section.start;
            let named = holders.iter().filter(|&&j| ranked[j].1.own.0);
            named
                .max_by_key(|j| start(j))
                .or_else(|| holders.iter().min_by_key(|j| start(j)))
                .copied()
                .unwrap_or(i)
        })
        .collect();
    // Per branch, in rank order: its sections.
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, &r) in root.iter().enumerate() {
        members.entry(r).or_default().push(i);
    }
    let keep: HashMap<usize, usize> = members
        .iter()
        .map(|(&r, list)| {
            let s = &ranked[r].1.section;
            let short = s.end - s.start < SHORT_SECTION;
            // The first in rank order of those with the most evidence of their own.
            let best_inside = list
                .iter()
                .copied()
                .filter(|&i| i != r)
                .rev()
                .max_by_key(|&i| ranked[i].1.own);
            (r, if short { r } else { best_inside.unwrap_or(r) })
        })
        .collect();
    // Each branch's line goes where its best section ranked.
    let mut ranked: Vec<Option<Cand>> = ranked.into_iter().map(|(_, c)| Some(c)).collect();
    let mut out = Vec::new();
    let mut done = HashSet::new();
    for &r in &root {
        if done.insert(r) {
            out.extend(ranked[keep[&r]].take());
        }
    }
    out
}

/// The last heading of a trail.
fn last_heading(trail: &str) -> &str {
    trail.rsplit(" > ").next().unwrap_or(trail)
}

/// The file's sections whose trail equals `name`, or else whose last heading does, ignoring case.
pub(crate) fn named(store: &Store, f: &File, name: &str) -> Result<Vec<StoredSection>> {
    let want = name.trim().to_lowercase();
    let sections = store::sections_of(store, f.blob_id)?;
    let by_trail: Vec<StoredSection> = sections
        .iter()
        .filter(|s| s.trail.to_lowercase() == want)
        .cloned()
        .collect();
    if !by_trail.is_empty() {
        return Ok(by_trail);
    }
    Ok(sections
        .into_iter()
        .filter(|s| last_heading(&s.trail).to_lowercase() == want)
        .collect())
}

/// The current range of the section a stale pointer named: the section that started at the
/// pointer's line in the old blob, found by its trail in the current one.
pub(crate) fn moved(
    store: &Store,
    f: &File,
    p: &Pointer,
    old_hash: &str,
) -> Result<(usize, usize)> {
    let stale = |what: String| crate::read::stale(&p.path, &what);
    let old_blobs = store::blobs_with_prefix(store, old_hash)?;
    if old_blobs.is_empty() {
        return Err(stale("its old version is unknown".into()));
    }
    let mut old = None;
    for blob in old_blobs {
        // The whole range must match: a `file` pointer starts where a section may start too.
        if let Some(s) = store::sections_of(store, blob)?
            .into_iter()
            .find(|s| s.start == p.start && s.end == p.end)
        {
            old = Some(s);
            break;
        }
    }
    let Some(old) = old else {
        return Err(stale(format!(
            "no section spanned lines {}-{}",
            p.start, p.end
        )));
    };
    store::sections_of(store, f.blob_id)?
        .into_iter()
        .filter(|s| s.trail == old.trail)
        .min_by_key(|s| s.start.abs_diff(old.start))
        .map(|s| (s.start, s.end))
        .ok_or_else(|| stale(format!("{} is no longer in it", old.trail)))
}
