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
    Ok(resolve(store, checkout, repo, t)?.render().0)
}

/// What a `read` names in the current file, with the file's text, before the budget cut.
pub struct Resolved {
    pub file: File,
    pub start: usize,
    /// At most the file's last line.
    pub end: usize,
    note: &'static str,
    /// A last line counting other symbols or sections of the same name.
    more: Option<String>,
    budget: usize,
    text: String,
}

/// Resolves the pointer or symbol against the caller's current file and loads its text.
pub fn resolve(store: &Store, checkout: &Checkout, repo: &Repo, t: &Target) -> Result<Resolved> {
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
        let (one, many) = if is_markdown(&path) {
            ("section", "sections")
        } else {
            ("symbol", "symbols")
        };
        let found = named(store, f, name)?;
        let Some(s) = found.first() else {
            bail!("no {one} named {name} in {path}");
        };
        let more = (found.len() > 1).then(|| {
            format!(
                "… {} more {many} named {name} in this file",
                found.len() - 1
            )
        });
        return load(checkout, f, s.start, s.end, "", more, budget);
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
            load(checkout, f, start, end, "  (moved)", None, budget)
        }
        _ => load(checkout, f, p.start, p.end, "", None, budget),
    }
}

/// What `read <path> <name>` finds in `f`, in the order it takes them: a Markdown file's
/// sections by heading, else symbols by name (`Class.method` for a method). Each is its range
/// and the body of its pointer line as `locate` prints it.
pub(crate) fn named(store: &Store, f: &File, name: &str) -> Result<Vec<Named>> {
    if is_markdown(&f.path) {
        return Ok(crate::docs::named(store, f, name)?
            .into_iter()
            .map(|s| Named {
                start: s.start,
                end: s.end,
                body: s.trail,
            })
            .collect());
    }
    let (parent, base) = match name.rsplit_once('.') {
        Some((p, n)) => (Some(p), n),
        None => (None, name),
    };
    Ok(store::symbols_of(store, f.blob_id)?
        .into_iter()
        .filter(|s| s.name == base && (parent.is_none() || s.parent.as_deref() == parent))
        .map(|s| Named {
            start: s.start,
            end: s.end,
            body: pointer::symbol_body(
                &s.signature,
                &s.name,
                s.parent.as_deref(),
                s.doc.as_deref(),
            ),
        })
        .collect())
}

/// A section or symbol found by name.
pub(crate) struct Named {
    pub start: usize,
    pub end: usize,
    pub body: String,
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

/// Reads the file's text and checks the range against it.
fn load(
    checkout: &Checkout,
    f: &File,
    start: usize,
    end: usize,
    note: &'static str,
    more: Option<String>,
    budget: usize,
) -> Result<Resolved> {
    let reader = SharedReader::open(checkout)?.reader();
    let text = file_text(&reader, f)?
        .ok_or_else(|| anyhow!("{} changed since the last refresh; try again", f.path))?;
    let count = text.lines().count();
    if start > count {
        bail!("{} has only {count} lines", f.path);
    }
    Ok(Resolved {
        file: f.clone(),
        start,
        end: end.min(count),
        note,
        more,
        budget,
        text,
    })
}

impl Resolved {
    /// The header line and the source lines `start..=end`, cut at the budget; with the last
    /// line printed.
    pub fn render(&self) -> (String, usize) {
        let (f, start, end) = (&self.file, self.start, self.end);
        let lines: Vec<&str> = self.text.lines().collect();
        let mut out = format!(
            "{}{}",
            pointer::format(&f.path, start, end, "", &f.hash),
            self.note
        );
        let mut bytes = out.len();
        let mut last = end;
        for n in start..=end {
            let line = lines[n - 1];
            bytes += 1 + line.len();
            if n > start && bytes.div_ceil(4) > self.budget {
                out.push_str(&format!(
                    "\n… {} more lines (read {}:{n}-{end} for the rest)",
                    end - n + 1,
                    f.path
                ));
                last = n - 1;
                break;
            }
            out.push('\n');
            out.push_str(line);
        }
        if let Some(more) = &self.more {
            out.push('\n');
            out.push_str(more);
        }
        (out, last)
    }
}
