//! `read`: the source lines a pointer or a symbol names, from the caller's worktree.

use crate::git::{Checkout, SharedReader};
use crate::index::md::is_markdown;
use crate::locate::{file_text, worktree};
use crate::pointer::{self, Pointer};
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSymbol};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};

/// A pointer line or `path:start-end[ [hash]]`; or, with `symbol`, a path.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
    pub target: String,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub budget: Option<usize>,
}

pub fn read(store: &Store, checkout: &Checkout, repo: &Repo, t: &Target) -> Result<String> {
    let budget = t.budget.unwrap_or(repo.budget());
    let files = store::files(store, worktree(store, checkout)?)?;
    let find = |path: &str| -> Result<&File> {
        if repo.never_indexed(path) {
            bail!("{path} is excluded by the profile");
        }
        files
            .iter()
            .find(|f| f.path == path)
            .ok_or_else(|| anyhow!("{path} is not a file in this worktree"))
    };

    if let Some(name) = &t.symbol {
        let path = pointer::normalize(&t.target);
        let f = find(&path)?;
        if is_markdown(&path) {
            let found = crate::docs::named(store, f, name)?;
            let Some(s) = found.first() else {
                bail!("no section named {name} in {path}");
            };
            let mut out = render(checkout, f, s.start, s.end, "", budget)?;
            if found.len() > 1 {
                out.push_str(&format!(
                    "
… {} more sections named {name} in this file",
                    found.len() - 1
                ));
            }
            return Ok(out);
        }
        let (parent, base) = match name.rsplit_once('.') {
            Some((p, n)) => (Some(p), n),
            None => (None, name.as_str()),
        };
        let found: Vec<StoredSymbol> = store::symbols_of(store, f.blob_id)?
            .into_iter()
            .filter(|s| s.name == base && (parent.is_none() || s.parent.as_deref() == parent))
            .collect();
        let Some(s) = found.first() else {
            bail!("no symbol named {name} in {path}");
        };
        let mut out = render(checkout, f, s.start, s.end, "", budget)?;
        if found.len() > 1 {
            out.push_str(&format!(
                "\n… {} more symbols named {name} in this file",
                found.len() - 1
            ));
        }
        return Ok(out);
    }

    let p = pointer::parse(&t.target)?;
    let f = find(&p.path)?;
    match &p.hash {
        Some(h) if !pointer::hex(&f.hash).starts_with(h.as_str()) => {
            let (start, end) = if is_markdown(&f.path) {
                crate::docs::moved(store, f, &p, h)?
            } else {
                moved(store, f, &p, h)?
            };
            render(checkout, f, start, end, "  (moved)", budget)
        }
        _ => render(checkout, f, p.start, p.end, "", budget),
    }
}

/// The error for a stale pointer that cannot be followed: `what` says what is missing.
pub(crate) fn stale(path: &str, what: &str) -> anyhow::Error {
    anyhow!("stale pointer: {path} changed and {what}; run locate again")
}

/// The current range of the symbol a stale pointer named.
fn moved(store: &Store, f: &File, p: &Pointer, old_hash: &str) -> Result<(usize, usize)> {
    let stale = |what: String| stale(&p.path, &what);
    let old_blobs = store::blobs_with_prefix(store, old_hash)?;
    if old_blobs.is_empty() {
        return Err(stale("its old version is unknown".into()));
    }
    let mut old = None;
    for blob in old_blobs {
        let mut at: Vec<StoredSymbol> = store::symbols_of(store, blob)?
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
        return Err(stale(format!("no symbol started at line {}", p.start)));
    };
    store::symbols_of(store, f.blob_id)?
        .into_iter()
        .filter(|s| s.name == old.name && s.parent == old.parent)
        .min_by_key(|s| s.start.abs_diff(old.start))
        .map(|s| (s.start, s.end))
        .ok_or_else(|| {
            let name = match &old.parent {
                Some(parent) => format!("{parent}.{}", old.name),
                None => old.name.clone(),
            };
            stale(format!("{name} is no longer in it"))
        })
}

/// The header line and the source lines `start..=end`, cut at the budget.
fn render(
    checkout: &Checkout,
    f: &File,
    start: usize,
    end: usize,
    note: &str,
    budget: usize,
) -> Result<String> {
    let reader = SharedReader::open(checkout)?.reader();
    let text = file_text(&reader, f)?
        .ok_or_else(|| anyhow!("{} changed since the last refresh; try again", f.path))?;
    let lines: Vec<&str> = text.lines().collect();
    if start > lines.len() {
        bail!("{} has only {} lines", f.path, lines.len());
    }
    let end = end.min(lines.len());
    let mut out = format!(
        "{}{note}",
        pointer::format(&f.path, start, end, "", &f.hash)
    );
    let mut bytes = out.len();
    for n in start..=end {
        let line = lines[n - 1];
        bytes += 1 + line.len();
        if n > start && bytes.div_ceil(4) > budget {
            out.push_str(&format!(
                "\n… {} more lines (read {}:{n}-{end} for the rest)",
                end - n + 1,
                f.path
            ));
            break;
        }
        out.push('\n');
        out.push_str(line);
    }
    Ok(out)
}
