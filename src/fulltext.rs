//! The text stage's blobs: the ones the full-text table says may hold every term, read, checked
//! and ordered by what reading them finds.

use crate::git::{Checkout, SharedReader};
use crate::locate::{file_text, holds};
use crate::store::{self, File, Store};
use anyhow::Result;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

/// Most candidates read to order them; beyond this, the ones with the fewest lines are read.
pub(crate) const READ_MAX: usize = 500;
/// Blobs kept for the text stage.
const KEEP: usize = 30;

/// How a read candidate sorts: lines holding every term (most first), lines holding some term
/// (most first), lines (fewest first), blob id.
type Key = (Reverse<usize>, Reverse<usize>, usize, i64);

/// The blobs [`best`] keeps, each with its text, and every blob holding all the terms.
type BestAndAll = (Vec<(i64, String)>, HashSet<i64>);

/// Up to `KEEP` (30) blobs of `files` (indexed by `by_blob`) that hold every one of `terms` (lower
/// case, at least 3 characters each), best first: most lines holding every term, then most lines
/// holding some term, then fewest lines, then blob id. Each with the text read from it.
pub fn best(
    store: &Store,
    checkout: &Checkout,
    files: &[File],
    by_blob: &HashMap<i64, Vec<usize>>,
    terms: &[String],
) -> Result<Vec<(i64, String)>> {
    Ok(best_and_all(store, checkout, files, by_blob, terms)?.0)
}

/// [`best`], and every blob of `files` that holds all of `terms`: the ones the full-text table
/// offers, less those read that do not (beyond [`READ_MAX`], the ones not read are taken on the
/// table's word).
pub(crate) fn best_and_all(
    store: &Store,
    checkout: &Checkout,
    files: &[File],
    by_blob: &HashMap<i64, Vec<usize>>,
    terms: &[String],
) -> Result<BestAndAll> {
    let (cands, offered, mut all) = candidates_and_all(store, files, by_blob, terms)?;
    crate::trace::add("fts_rows", offered);
    if cands.is_empty() {
        return Ok((Vec::new(), all));
    }
    crate::trace::add("fulltext_read", cands.len());
    let shared = SharedReader::open(checkout)?;
    // A read blob gives its key and text when it holds every term, else its id.
    let found: Vec<Option<std::result::Result<(Key, String), i64>>> = cands
        .par_iter()
        .map_init(
            || shared.reader(),
            |reader, &blob| -> Result<_> {
                let f = &files[by_blob[&blob][0]];
                // A file that cannot be read is left out, not the whole answer.
                let Ok(Some(text)) = file_text(reader, f) else {
                    return Ok(None);
                };
                let lower = text.to_lowercase();
                if !terms.iter().all(|t| holds(&text, &lower, t)) {
                    return Ok(Some(Err(blob)));
                }
                let (mut every, mut some) = (0, 0);
                for (line, low) in text.lines().zip(lower.lines()) {
                    let n = terms.iter().filter(|t| holds(line, low, t)).count();
                    every += usize::from(n == terms.len());
                    some += usize::from(n > 0);
                }
                Ok(Some(Ok((
                    (Reverse(every), Reverse(some), f.lines, blob),
                    text,
                ))))
            },
        )
        .collect::<Result<_>>()?;
    let mut kept = Vec::new();
    for read in found.into_iter().flatten() {
        match read {
            Ok(k) => kept.push(k),
            Err(blob) => {
                all.remove(&blob);
            }
        }
    }
    kept.sort_by_key(|f| f.0);
    let kept = kept
        .into_iter()
        .take(KEEP)
        .map(|(k, text)| (k.3, text))
        .collect();
    Ok((kept, all))
}

/// The blobs of `files` (indexed by `by_blob`) the full-text table offers for every one of
/// `terms`, the ones [`best`] reads: all of them, or beyond `READ_MAX` the `READ_MAX` with the
/// fewest lines (then blob id). With how many it offered before that cut.
pub(crate) fn candidates(
    store: &Store,
    files: &[File],
    by_blob: &HashMap<i64, Vec<usize>>,
    terms: &[String],
) -> Result<(Vec<i64>, usize)> {
    let (cands, offered, _) = candidates_and_all(store, files, by_blob, terms)?;
    Ok((cands, offered))
}

/// [`candidates`], and every blob it was cut from.
fn candidates_and_all(
    store: &Store,
    files: &[File],
    by_blob: &HashMap<i64, Vec<usize>>,
    terms: &[String],
) -> Result<(Vec<i64>, usize, HashSet<i64>)> {
    let mut cands: Vec<i64> = store::blobs_containing(store, terms)?
        .into_iter()
        .filter(|b| by_blob.contains_key(b))
        .collect();
    let offered = cands.len();
    let all = cands.iter().copied().collect();
    if offered > READ_MAX {
        cands.sort_by_key(|b| (files[by_blob[b][0]].lines, *b));
        cands.truncate(READ_MAX);
    }
    Ok((cands, offered, all))
}
