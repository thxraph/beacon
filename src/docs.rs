//! The docs layer: `locate --kind docs` over Markdown sections, and the section lookups `read`
//! uses for Markdown files.

use crate::budget::cut;
use crate::git::Checkout;
use crate::locate::{
    Answer, LINE_CHARS, PICKED_BONUS, Query, STOP_WORDS, Scope, TEXT_PER_FILE, holds, noted,
    one_word, scope, worktree,
};
use crate::pointer::{self, Pointer};
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSection};
use anyhow::Result;
use std::borrow::Cow;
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
    // The sections of a file the query names come first (decision 0073).
    let words = words_of(whole);
    let slashed: Vec<String> = terms.iter().map(|t| t.replace('\\', "/")).collect();
    let named: Vec<bool> = files
        .iter()
        .map(|f| names_file(&f.path, &slashed, &words))
        .collect();
    ranked.sort_by(|(na, a), (nb, b)| {
        let (pa, pb) = (&files[a.file].path, &files[b.file].path);
        (
            Reverse(named[a.file]),
            Reverse(na.0),
            Reverse(na.1),
            Reverse(a.score),
            a.section.level,
        )
            .cmp(&(
                Reverse(named[b.file]),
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
        let body = cut_trail(&s.trail);
        pointer::format(&f.path, s.start, s.end, &body, &f.hash)
    });
    if !title.is_empty() {
        head = noted(&head, title.to_string());
    }
    let text = cut(&head, lines, budget);
    lap.lap("format");
    Ok(Answer { text, found: true })
}

/// Longest section, in lines, that a branch's line may be while other sections of the branch
/// are candidates too.
const SHORT_SECTION: usize = 60;

/// The ranked sections with one line per branch (decision 0011, 2026-11-24, audit 14 Q2). A
/// branch is a section and the candidates inside it with the same coverage (`ranked`'s key),
/// headed by the outermost of them. Each branch gives exactly one line, at the place of its best
/// ranked section: the section with the most evidence of its own (a term in its own heading,
/// then the most matching lines of its own, then rank), the head excepted when it is longer than
/// [`SHORT_SECTION`] lines and the branch has other sections (a long head is never answered whole
/// in their place). Then no line is listed that contains, or lies inside, a line listed before it.
fn one_per_branch(ranked: Vec<((usize, usize), Cand)>) -> Vec<Cand> {
    let mut by_file: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, (_, c)) in ranked.iter().enumerate() {
        by_file.entry(c.file).or_default().push(i);
    }
    let holds = |a: &StoredSection, b: &StoredSection| a.start < b.start && b.end <= a.end;
    // Each section's branch head: the outermost section holding it with the same coverage.
    let head: Vec<usize> = ranked
        .iter()
        .enumerate()
        .map(|(i, (key, c))| {
            by_file[&c.file]
                .iter()
                .copied()
                .filter(|&j| ranked[j].0 == *key && holds(&ranked[j].1.section, &c.section))
                .min_by_key(|&j| ranked[j].1.section.start)
                .unwrap_or(i)
        })
        .collect();
    // Per branch, in rank order: its sections.
    let mut members: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, &h) in head.iter().enumerate() {
        members.entry(h).or_default().push(i);
    }
    let keep: HashMap<usize, usize> = members
        .iter()
        .map(|(&h, list)| {
            let s = &ranked[h].1.section;
            let long_head = list.len() > 1 && s.end - s.start >= SHORT_SECTION;
            let best = list
                .iter()
                .copied()
                .filter(|&i| !(i == h && long_head))
                .max_by_key(|&i| (ranked[i].1.own, Reverse(i)))
                .unwrap_or(h);
            (h, best)
        })
        .collect();
    // Each branch's line goes where its best ranked section ranked.
    let mut ranked: Vec<Option<Cand>> = ranked.into_iter().map(|(_, c)| Some(c)).collect();
    let mut out: Vec<Cand> = Vec::new();
    let mut done = HashSet::new();
    for &h in &head {
        if !done.insert(h) {
            continue;
        }
        let Some(c) = ranked[keep[&h]].take() else {
            continue;
        };
        let nested = out.iter().any(|k| {
            k.file == c.file && (holds(&k.section, &c.section) || holds(&c.section, &k.section))
        });
        if !nested {
            out.push(c);
        }
    }
    out
}

/// Whether the query names the file at `path`. `slashed` are the query's terms with `\` read
/// as `/`, `words` its words ([`words_of`]). A term names it when it is its name, its stem (the
/// name up to its first `.`) or its path, ends with `/` and its path, or its path ends with `/`
/// and the term (`ops/index.md`), so a path names no other file of that name. A stem of two or
/// more parts (split on what is not a letter or digit) is named when every part is one of the
/// query's words, at least one part is strong (two or more characters and no stop word), and
/// each weak part stands in the words directly after the stem's part before it or directly
/// before the part after it, so `chapter 7` names `chapter-7.md` and `1-hour … chapter` does
/// not (audit 37).
fn names_file(path: &str, slashed: &[String], words: &[String]) -> bool {
    let lower = path.to_lowercase();
    let name = lower.rsplit('/').next().unwrap_or(&lower);
    let stem = name.split('.').next().unwrap_or(name);
    let whole =
        |t: &String| t == name || t == stem || *t == lower || below(t, &lower) || below(&lower, t);
    if slashed.iter().any(whole) {
        return true;
    }
    let parts: Vec<&str> = stem
        .split(|c: char| !c.is_alphanumeric())
        .filter(|p| !p.is_empty())
        .collect();
    let weak = |p: &str| p.chars().count() < 2 || STOP_WORDS.contains(&p);
    // Part `i` as word `j` stands next to the part before it or the part after it.
    let next_to = |i: usize, j: usize| {
        i > 0 && j > 0 && words[j - 1] == parts[i - 1]
            || i + 1 < parts.len() && j + 1 < words.len() && words[j + 1] == parts[i + 1]
    };
    parts.len() >= 2
        && parts.iter().any(|p| !weak(p))
        && parts.iter().enumerate().all(|(i, p)| {
            words
                .iter()
                .enumerate()
                .any(|(j, w)| w == p && (!weak(p) || next_to(i, j)))
        })
}

/// Whether `long` ends with `/` and `short`.
fn below(long: &str, short: &str) -> bool {
    long.strip_suffix(short)
        .is_some_and(|rest| rest.ends_with('/'))
}

/// The query's text, lower case, split on what is not a letter or digit.
fn words_of(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// A section's trail as its pointer shows it: at most [`LINE_CHARS`] characters (decision
/// 0074), and when it is longer, the headings before its last one cut, with `…`, so that the
/// last heading, which tells the sections of a file apart, stays (audit 37). A last heading
/// that alone leaves no room is itself cut.
fn cut_trail(trail: &str) -> Cow<'_, str> {
    if trail.chars().count() <= LINE_CHARS {
        return trail.into();
    }
    let last = last_heading(trail);
    let room = LINE_CHARS.saturating_sub(last.chars().count() + 3);
    if last.len() == trail.len() || room == 0 {
        return pointer::clip(last, LINE_CHARS);
    }
    let before = &trail[..trail.len() - last.len() - 3];
    format!("{} > {last}", pointer::clip(before, room)).into()
}

/// The last heading of a trail.
pub(crate) fn last_heading(trail: &str) -> &str {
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

#[cfg(test)]
mod tests {
    use super::{cut_trail, names_file, words_of};
    use crate::locate::{LINE_CHARS, terms_of};

    fn named(path: &str, query: &str) -> bool {
        let slashed: Vec<String> = terms_of(query)
            .iter()
            .map(|t| t.replace('\\', "/"))
            .collect();
        names_file(path, &slashed, &words_of(query))
    }

    #[test]
    fn a_query_names_a_file_by_its_name_stem_parts_or_path() {
        for (path, query) in [
            ("docs/chapters/chapter-12.md", "chapter 12 writing"),
            ("docs/chapters/chapter-7.md", "chapter 7 writing"),
            ("docs/plan-b.md", "plan b"),
            ("docs/how-to-install.md", "how to install"),
            (
                "docs/decisions/0049-hook-start-up.md",
                "0049 the hook's start-up",
            ),
            ("docs/handoff.md", "handoff.md state"),
            ("docs/handoff.md", "docs/handoff.md state"),
            ("docs/handoff.md", "docs\\handoff.md state"),
            ("docs/handoff.md", "d:\\proj\\docs\\handoff.md state"),
            ("docs/handoff.md", "./docs/handoff.md state"),
            ("docs/ops/index.md", "ops/index.md overview"),
            ("docs/to-do.md", "to-do"),
            ("docs/how-to.md", "how-to.md"),
            ("README.md", "readme"),
            ("docs/Install.md", "install steps"),
        ] {
            assert!(named(path, query), "{path} by {query}");
        }
        for (path, query) in [
            ("docs/decisions/0024-speed.md", "0024"),
            ("docs/handoff.md", "handoffs"),
            ("docs/handoff-notes.md", "handoff"),
            ("docs/guide.md", "chapter 12 writing"),
            (
                "docs/chapters/chapter-1.md",
                "session token expiry 1-hour chapter",
            ),
            ("docs/chapters/chapter-2.md", "phase 2 chapter 12"),
            ("docs/chapters/chapter-3.md", "chapter 12 version 0.3.1"),
            ("docs/chapters/chapter-1.md", "chapter 12 version 0.3.1"),
            ("docs/to-do.md", "what to do when the cart is empty"),
            ("docs/how-to.md", "how to configure the daemon"),
            ("docs/api/index.md", "docs/ops/index.md overview"),
            ("docs/api/index.md", "docs\\ops\\index.md overview"),
        ] {
            assert!(!named(path, query), "{path} by {query}");
        }
    }

    #[test]
    fn a_long_trail_keeps_its_last_heading() {
        let trail = format!("{} > Context", "T".repeat(170));
        let cut = cut_trail(&trail);
        assert!(cut.ends_with("… > Context"), "{cut}");
        assert_eq!(cut.chars().count(), LINE_CHARS + 1);
        assert_eq!(cut_trail("Guide > Install"), "Guide > Install");
        let alone = "H".repeat(200);
        assert_eq!(cut_trail(&alone).chars().count(), LINE_CHARS + 1);
        let trail = format!("Guide > {}", "L".repeat(170));
        let long_last = cut_trail(&trail);
        assert!(long_last.starts_with("LLL"), "{long_last}");
    }
}
