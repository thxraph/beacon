//! The text stage's blobs: the ones the full-text table says may hold every term, read, checked
//! and ordered by what reading them finds.

use crate::git::{Checkout, SharedReader};
use crate::locate::file_text;
use crate::store::{self, File, Store};
use anyhow::Result;
use rayon::prelude::*;
use std::cmp::Reverse;
use std::collections::HashMap;

/// Most candidates read to order them; beyond this, the ones with the fewest lines are read.
const READ_MAX: usize = 500;

/// How a read candidate sorts: lines holding every term (most first), lines holding some term
/// (most first), lines (fewest first), blob id.
type Key = (Reverse<usize>, Reverse<usize>, usize, i64);

/// Up to `keep` blobs of `files` (indexed by `by_blob`) that hold every one of `terms` (lower
/// case, at least 3 characters each), best first: most lines holding every term, then most lines
/// holding some term, then fewest lines, then blob id.
pub fn best(
    store: &Store,
    checkout: &Checkout,
    files: &[File],
    by_blob: &HashMap<i64, Vec<usize>>,
    terms: &[String],
    keep: usize,
) -> Result<Vec<i64>> {
    let mut cands: Vec<i64> = store::blobs_containing(store, terms)?
        .into_iter()
        .filter(|b| by_blob.contains_key(b))
        .collect();
    if cands.is_empty() {
        return Ok(cands);
    }
    if cands.len() > READ_MAX {
        cands.sort_by_key(|b| (files[by_blob[b][0]].lines, *b));
        cands.truncate(READ_MAX);
    }
    let shared = SharedReader::open(checkout)?;
    let found: Vec<Option<Key>> = cands
        .par_iter()
        .map_init(
            || shared.reader(),
            |reader, &blob| -> Result<_> {
                let f = &files[by_blob[&blob][0]];
                let Some(text) = file_text(reader, f)? else {
                    return Ok(None);
                };
                let lower = text.to_lowercase();
                if !terms.iter().all(|t| lower.contains(t.as_str())) {
                    return Ok(None);
                }
                let (mut every, mut some) = (0, 0);
                for line in lower.lines() {
                    let n = terms.iter().filter(|t| line.contains(t.as_str())).count();
                    every += usize::from(n == terms.len());
                    some += usize::from(n > 0);
                }
                Ok(Some((Reverse(every), Reverse(some), f.lines, blob)))
            },
        )
        .collect::<Result<_>>()?;
    let mut found: Vec<_> = found.into_iter().flatten().collect();
    found.sort();
    Ok(found.into_iter().take(keep).map(|k| k.3).collect())
}
