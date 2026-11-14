//! The docs layer: `locate --kind docs` over Markdown sections, and the section lookups `read`
//! uses for Markdown files.

use crate::budget::{DEFAULT_BUDGET, tokens};
use crate::git::{Checkout, SharedReader};
use crate::locate::{Query, file_text, worktree};
use crate::pointer::{self, Pointer};
use crate::store::{self, File, Store, StoredSection};
use anyhow::{Result, anyhow};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Blobs read for the text stage.
const TEXT_BLOBS: usize = 30;
/// Sections one file may get from the text stage.
const TEXT_PER_FILE: usize = 3;

struct Cand {
    file: usize,
    section: StoredSection,
    score: i32,
}

/// Ranked pointers to sections of the worktree's Markdown files, cut to the budget.
pub fn locate(store: &Store, checkout: &Checkout, q: &Query) -> Result<String> {
    let budget = q.budget.unwrap_or(DEFAULT_BUDGET);
    let whole = q.text.trim();
    let terms: Vec<String> = whole
        .split_whitespace()
        .filter(|t| t.chars().count() >= 2)
        .map(str::to_lowercase)
        .collect();
    let files: Vec<File> = store::files(store, worktree(store, checkout)?)?
        .into_iter()
        .filter(|f| f.kind == "docs" && f.indexed)
        .collect();
    let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    let covered_in = |hay: &str| -> HashSet<usize> {
        let hay = hay.to_lowercase();
        (0..terms.len())
            .filter(|&i| hay.contains(terms[i].as_str()))
            .collect()
    };
    let mut cands: HashMap<(usize, usize), Cand> = HashMap::new();
    let mut add = |file: usize, section: &StoredSection, score: i32| {
        let c = cands.entry((file, section.start)).or_insert(Cand {
            file,
            section: section.clone(),
            score,
        });
        c.score = c.score.max(score);
    };

    // Headings.
    let mut seen = HashSet::new();
    for t in &terms {
        for s in store::sections_with_trail_like(store, t)? {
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
            let score = if last_heading(&s.trail).to_lowercase() == whole.to_lowercase() {
                100
            } else if n as usize == terms.len() {
                80
            } else {
                50 + 10 * (n - 1)
            };
            for &file in at {
                add(file, &s, score);
            }
        }
    }

    // Text: each matching line counts for the section whose own range holds it.
    let mut line_terms: HashMap<(i64, usize), HashSet<usize>> = HashMap::new();
    let long: Vec<String> = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .cloned()
        .collect();
    if !long.is_empty() {
        let blobs: Vec<i64> = store::blobs_containing(store, &long)?
            .into_iter()
            .filter(|b| by_blob.contains_key(b))
            .take(TEXT_BLOBS)
            .collect();
        if !blobs.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            for blob in blobs {
                let at = &by_blob[&blob];
                let Some(text) = file_text(&reader, &files[at[0]])? else {
                    continue;
                };
                let sections = store::sections_of(store, blob)?;
                let mut counts: HashMap<usize, i32> = HashMap::new();
                for (i, line) in text.lines().enumerate() {
                    let lower = line.to_lowercase();
                    if !long.iter().any(|t| lower.contains(t.as_str())) {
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
    }

    // Paths: the file's first section.
    for (file, f) in files.iter().enumerate() {
        let path = f.path.to_lowercase();
        if terms.iter().any(|t| path.contains(t.as_str()))
            && let Some(first) = store::sections_of(store, f.blob_id)?.first()
        {
            add(file, first, 20);
        }
    }

    let mut ranked: Vec<(usize, Cand)> = cands
        .into_values()
        .map(|c| {
            let mut covered = covered_in(&c.section.trail);
            covered.extend(covered_in(&files[c.file].path));
            if let Some(more) = line_terms.get(&(c.section.blob_id, c.section.start)) {
                covered.extend(more);
            }
            (covered.len(), c)
        })
        .collect();
    ranked.sort_by(|(na, a), (nb, b)| {
        let (pa, pb) = (&files[a.file].path, &files[b.file].path);
        (Reverse(*na), Reverse(a.score), a.section.level)
            .cmp(&(Reverse(*nb), Reverse(b.score), b.section.level))
            .then(pa.len().cmp(&pb.len()))
            .then(pa.cmp(pb))
            .then(a.section.start.cmp(&b.section.start))
    });

    if ranked.is_empty() {
        return Ok(format!("nothing found for \"{whole}\""));
    }
    let mut out = String::new();
    let mut shown = 0;
    for (_, c) in &ranked {
        let f = &files[c.file];
        let s = &c.section;
        let line = pointer::format(&f.path, s.start, s.end, &s.trail, &f.hash);
        let next = if out.is_empty() {
            line
        } else {
            format!("{out}\n{line}")
        };
        if shown > 0 && tokens(&next) > budget {
            break;
        }
        out = next;
        shown += 1;
    }
    if shown < ranked.len() {
        out.push_str(&format!(
            "\n… {} more left out (budget {budget})",
            ranked.len() - shown
        ));
    }
    Ok(out)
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
    let stale = |what: String| {
        anyhow!(
            "stale pointer: {} changed and {what}; run locate again",
            p.path
        )
    };
    let old_blobs = store::blobs_with_prefix(store, old_hash)?;
    if old_blobs.is_empty() {
        return Err(stale("its old version is unknown".into()));
    }
    let mut old = None;
    for blob in old_blobs {
        let mut at: Vec<StoredSection> = store::sections_of(store, blob)?
            .into_iter()
            .filter(|s| s.start == p.start)
            .collect();
        at.sort_by_key(|s| s.end != p.end);
        if let Some(s) = at.into_iter().next() {
            old = Some(s);
            break;
        }
    }
    let Some(old) = old else {
        return Err(stale(format!("no section started at line {}", p.start)));
    };
    store::sections_of(store, f.blob_id)?
        .into_iter()
        .filter(|s| s.trail == old.trail)
        .min_by_key(|s| s.start.abs_diff(old.start))
        .map(|s| (s.start, s.end))
        .ok_or_else(|| stale(format!("{} is no longer in it", old.trail)))
}
