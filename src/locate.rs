//! `locate`: ranked pointers for a query, from one worktree's effective view, under a budget.

use crate::budget::cut;
use crate::git::{Checkout, Reader};
use crate::modules::Module;
use crate::pointer;
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSymbol};
use anyhow::{Result, anyhow};
use serde::{Deserialize, Serialize};
use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    #[default]
    Code,
    Tests,
    Docs,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Query {
    pub text: String,
    #[serde(default)]
    pub kind: Option<Kind>,
    #[serde(default)]
    pub module: Option<String>,
    #[serde(default)]
    pub budget: Option<usize>,
    /// The largest budget, after the default is worked out (MCP calls; decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
}

/// Pointers (or docs sections) one file may get from the text stage.
pub(crate) const TEXT_PER_FILE: usize = 3;
/// Longest matching line shown in a text hit, in characters.
const LINE_CHARS: usize = 160;
/// Longest symbol, in lines, whose body counts toward the terms it covers.
const SHORT_LINES: usize = 40;

#[derive(Clone)]
struct Hit {
    stage1: bool,
    score: i32,
    exported: bool,
    file: usize,
    start: usize,
    end: usize,
    body: String,
    /// The hit's own text, as written, besides its path; used to count the terms it covers.
    own: String,
    covered: usize,
}

/// The worktree's row id, or an error saying it was never indexed.
pub(crate) fn worktree(store: &Store, checkout: &Checkout) -> Result<i64> {
    store
        .worktree_id(&checkout.root)?
        .ok_or_else(|| anyhow!("{} was never indexed; run `beacon index`", checkout.root))
}

/// The file's text as indexed; `None` if an overlay file changed since the last refresh.
pub(crate) fn file_text(reader: &Reader, f: &File) -> Result<Option<String>> {
    file_text_in(reader, &mut None, f)
}

/// Like [`file_text`], for reading many: `worktree` keeps what an overlay file is read through
/// (the git index and the filters) for the next one, opened on first need.
pub(crate) fn file_text_in<'r>(
    reader: &'r Reader,
    worktree: &mut Option<crate::git::WorktreeFiles<'r>>,
    f: &File,
) -> Result<Option<String>> {
    let bytes = if f.overlay {
        let files = match worktree {
            Some(w) => w,
            None => worktree.insert(reader.worktree_files()?),
        };
        match files.file(&f.path)? {
            Some((bytes, hash)) if hash == f.hash => bytes,
            _ => return Ok(None),
        }
    } else {
        reader.blob(&f.hash)?
    };
    Ok(Some(String::from_utf8_lossy(&bytes).into_owned()))
}

/// What the profile and the modules make of one query.
pub(crate) struct Scope {
    /// The query's terms (`terms_of`).
    pub terms: Vec<String>,
    pub budget: usize,
    /// The indexed files of the asked kind that the query may return.
    pub files: Vec<File>,
    /// Per blob of `files`: the indices of the files holding it.
    pub by_blob: HashMap<i64, Vec<usize>>,
    /// The terms of 3 or more characters, which the text stage looks for.
    pub long: Vec<String>,
    /// Per file: whether it is inside a module the query picked.
    pub picked: Vec<bool>,
    /// What became of a `module` that names no module (decision 0045), else empty.
    pub note: String,
    /// `note`, then `modules: a, b` when the query picked modules, one per line; else empty.
    pub head: String,
}

/// The files a `module` restricts a query to.
enum Within {
    All,
    Module(String),
    Folder(String),
}

/// Most module names shown when a query is answered for the whole repo.
const NOTE_MODULES: usize = 10;

/// What `module` restricts the query to, and the line saying what was made of a name that is
/// no module: a folder of the view, else the one module named close to it, else the whole repo
/// (decision 0045).
fn within(repo: &Repo, all: &[File], name: &str) -> (Within, String) {
    if repo.modules.iter().any(|m| m.name == name) {
        return (Within::Module(name.to_string()), String::new());
    }
    let missing = if repo.modules.is_empty() {
        format!("{:#}", repo.no_modules())
    } else {
        format!("no module named {name}")
    };
    // A module's member folder is that module, as `pack` reads it: its other folders and test
    // files belong to it too (seventh audit L6).
    let dir = crate::modules::folder(name);
    if let Some(m) = dir
        .as_deref()
        .and_then(|d| crate::modules::with_folder(&repo.modules, d))
    {
        let note = format!("{missing}; answered for the module {}", m.name);
        return (Within::Module(m.name.clone()), note);
    }
    if let Some(dir) = dir
        && all.iter().any(|f| crate::modules::under(&f.path, &dir))
    {
        let note = format!("{missing}; answered for the folder {dir}");
        return (Within::Folder(dir), note);
    }
    if let Some(m) = crate::modules::close(&repo.modules, name) {
        let note = format!("{missing}; answered for the module {}", m.name);
        return (Within::Module(m.name.clone()), note);
    }
    if repo.modules.is_empty() {
        return (
            Within::All,
            format!("{missing}; answered for the whole repo"),
        );
    }
    let mut names: Vec<&str> = repo
        .modules
        .iter()
        .take(NOTE_MODULES)
        .map(|m| m.name.as_str())
        .collect();
    if repo.modules.len() > NOTE_MODULES {
        names.push("…");
    }
    let note = format!(
        "{missing}; answered for the whole repo (modules: {})",
        names.join(", ")
    );
    (Within::All, note)
}

/// `answer`, after the line `note` when there is one.
pub(crate) fn noted(note: &str, answer: String) -> String {
    if note.is_empty() {
        answer
    } else {
        format!("{note}\n{answer}")
    }
}

/// Score added to a hit inside a picked module.
pub(crate) const PICKED_BONUS: i32 = 30;
/// Most module names shown in the `modules:` line.
const HEAD_MODULES: usize = 5;

/// The files a query of `kind` (`code`, `test` or `docs`) may return: indexed, not excluded by
/// the profile and, with `--module`, inside that module (or what [`within`] makes of a name
/// that is no module). Otherwise, the modules the query picks.
pub(crate) fn scope(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    kind: &str,
) -> Result<Scope> {
    let terms = terms_of(&q.text);
    let mut lap = crate::trace::Lap::start();
    let all = store::files_shared(store, worktree(store, checkout)?)?;
    crate::trace::add("view_files", all.len());
    lap.lap("files");
    let (within, note) = match &q.module {
        Some(name) => within(repo, &all, name),
        None => (Within::All, String::new()),
    };
    let files: Vec<File> = all
        .iter()
        .filter(|f| visible(f, repo, kind))
        .filter(|f| match &within {
            Within::All => true,
            Within::Module(name) => repo.module_of(&f.path).is_some_and(|m| m.name == *name),
            Within::Folder(dir) => crate::modules::under(&f.path, dir),
        })
        .cloned()
        .collect();
    let chosen: Vec<&Module> = if matches!(within, Within::All) {
        repo.modules.iter().filter(|m| picks(m, &terms)).collect()
    } else {
        Vec::new()
    };
    let picked = files
        .iter()
        .map(|f| {
            repo.module_of(&f.path)
                .is_some_and(|m| chosen.iter().any(|c| c.name == m.name))
        })
        .collect();
    let head = if chosen.is_empty() {
        note.clone()
    } else {
        let names: Vec<&str> = chosen
            .iter()
            .take(HEAD_MODULES)
            .map(|m| m.name.as_str())
            .collect();
        noted(&note, format!("modules: {}", names.join(", ")))
    };
    let mut by_blob: HashMap<i64, Vec<usize>> = HashMap::new();
    for (i, f) in files.iter().enumerate() {
        by_blob.entry(f.blob_id).or_default().push(i);
    }
    let long = terms
        .iter()
        .filter(|t| t.chars().count() >= 3)
        .cloned()
        .collect();
    lap.lap("scope");
    Ok(Scope {
        terms,
        budget: crate::budget::capped(q.budget.unwrap_or(repo.budget()), q.cap),
        files,
        by_blob,
        long,
        picked,
        note,
        head,
    })
}

/// Whether `locate` may return the file for a query of `kind`: of that kind, indexed and not
/// hidden by the profile.
pub(crate) fn visible(f: &File, repo: &Repo, kind: &str) -> bool {
    f.kind == kind && f.indexed && !repo.hidden(&f.path)
}

/// Longest term, in characters, that counts only as a whole word when made of letters and digits
/// (decision 0029, 2026-11-20).
pub(crate) const SHORT_WORD: usize = 2;

/// Whether `hay` holds `term` (lower case), `lower` being `hay` lower-cased: a term longer than
/// [`SHORT_WORD`], or with a character other than a cased letter or digit (`_x`, `用户`),
/// anywhere in `lower`; a shorter one only as a word of `hay`, starting and ending at a word
/// edge ([`edge`]). So `hr` is in `hr-module`, `HR`, `hrModule` and `the hr spec` but not in
/// `three`, and `s1` is in `S1`, `s1-spec` and `stageS1` but not in `class1` or `S10`.
pub(crate) fn holds(hay: &str, lower: &str, term: &str) -> bool {
    if !lower.contains(term) {
        return false;
    }
    if !short(term) {
        return true;
    }
    let want: Vec<char> = term.chars().collect();
    let chars: Vec<char> = hay.chars().collect();
    // `str::to_lowercase` gives a word-final `Σ` as `ς`, `char::to_lowercase` as `σ`.
    let sigma = |c: char| if c == 'ς' { 'σ' } else { c };
    let same =
        |c: char, w: char| c == w || c.to_lowercase().map(sigma).eq(std::iter::once(sigma(w)));
    chars.windows(want.len()).enumerate().any(|(i, at)| {
        at.iter().zip(&want).all(|(&c, &w)| same(c, w))
            && edge(&chars, i)
            && edge(&chars, i + want.len())
    })
}

/// Whether [`holds`] reads `term` as a whole word: at most [`SHORT_WORD`] cased letters (lower
/// case, as terms are) and digits. Scripts without case (Chinese, Japanese, Korean) write words
/// without spaces, so their terms match anywhere.
fn short(term: &str) -> bool {
    term.chars().count() <= SHORT_WORD && term.chars().all(|c| c.is_lowercase() || c.is_numeric())
}

/// Whether a word may start or end between `chars[j - 1]` and `chars[j]`: at either end of the
/// text, beside a character other than a letter or digit, between a letter and a digit, between
/// a cased letter and one without case (`hr模块`), from lower to upper case (`hrModule`), before
/// the last capital of a run followed by a lower-case letter (`HRModule`) unless that is a plural
/// `s` ending the word, and then before that `s` (`IDs`, `APIs`).
fn edge(chars: &[char], j: usize) -> bool {
    let (Some(&p), Some(&c)) = (j.checked_sub(1).and_then(|i| chars.get(i)), chars.get(j)) else {
        return true;
    };
    let cased = |c: char| c.is_lowercase() || c.is_uppercase();
    // An `s` at `k` with no lower-case letter after it.
    let plural = |k: usize| {
        chars.get(k) == Some(&'s') && !chars.get(k + 1).is_some_and(|n| n.is_lowercase())
    };
    !p.is_alphanumeric()
        || !c.is_alphanumeric()
        || p.is_alphabetic() != c.is_alphabetic()
        || cased(p) != cased(c)
        || p.is_lowercase() && c.is_uppercase()
        || p.is_uppercase()
            && plural(j)
            && j.checked_sub(2)
                .and_then(|i| chars.get(i))
                .is_some_and(|b| b.is_uppercase())
        || p.is_uppercase()
            && c.is_uppercase()
            && !plural(j + 1)
            && chars.get(j + 1).is_some_and(|n| n.is_lowercase())
}

/// What the place of a hit adds to its score: 8 when its path holds a term ([`holds`]), and
/// [`PICKED_BONUS`] inside a module the query picked.
pub(crate) fn place_bonus(path: &str, terms: &[String], picked: bool) -> i32 {
    let mut score = 0;
    let lower = path.to_lowercase();
    if terms.iter().any(|t| holds(path, &lower, t)) {
        score += 8;
    }
    if picked {
        score += PICKED_BONUS;
    }
    score
}

/// How two hits of equal stage and coverage are ordered: higher score, exported, a code file,
/// shorter path, path, earlier line.
pub(crate) fn by_rank(a: (i32, bool, &File, usize), b: (i32, bool, &File, usize)) -> Ordering {
    let ((sa, ea, fa, la), (sb, eb, fb, lb)) = (a, b);
    (Reverse(sa), Reverse(ea))
        .cmp(&(Reverse(sb), Reverse(eb)))
        .then((fa.kind != "code").cmp(&(fb.kind != "code")))
        .then(fa.path.len().cmp(&fb.path.len()))
        .then(fa.path.cmp(&fb.path))
        .then(la.cmp(&lb))
}

/// English question and function words left out of a query's terms when another term remains.
/// `get`, `gets`, `is` and `in` are not here: they start identifiers (`getUser`, `isArchived`,
/// `inProgress`) that queries such as `get user` must still find.
const STOP_WORDS: &[&str] = &[
    "where", "what", "which", "who", "how", "why", "when", "are", "was", "does", "do", "the", "an",
    "of", "on", "to", "for", "and", "or", "with", "that", "this", "it", "be",
];

/// Question words: when the query starts with one, `is` and `in` are dropped too.
const QUESTION_WORDS: &[&str] = &["where", "what", "which", "who", "how", "why", "when"];

/// The query as stage 1 compares it besides as typed: a one-word query with its ends cleaned
/// (`budgetStop?`), else the query itself.
pub(crate) fn one_word(whole: &str) -> &str {
    if whole.contains(char::is_whitespace) {
        whole
    } else {
        bare(whole)
    }
}

/// A word with its ends cleaned: characters other than letters, digits, `_` and `$` stripped
/// from both ends, then a possessive `'s` or `’s`. Characters inside the word stay.
fn bare(word: &str) -> &str {
    let keep = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let w = word.trim_matches(|c: char| !keep(c));
    w.strip_suffix("'s")
        .or_else(|| w.strip_suffix("’s"))
        .unwrap_or(w)
        .trim_end_matches(|c: char| !keep(c))
}

/// A query's terms: whitespace-separated words with their ends cleaned (`bare`), at least 2
/// characters, lower case, without the stop words (and, in a question, `is` and `in`) unless
/// only such words are left.
pub(crate) fn terms_of(text: &str) -> Vec<String> {
    let all: Vec<String> = text
        .split_whitespace()
        .map(|w| bare(w).to_lowercase())
        .filter(|t| t.chars().count() >= 2)
        .collect();
    let question = all
        .first()
        .is_some_and(|t| QUESTION_WORDS.contains(&t.as_str()));
    let kept: Vec<String> = all
        .iter()
        .filter(|t| {
            !STOP_WORDS.contains(&t.as_str()) && !(question && matches!(t.as_str(), "is" | "in"))
        })
        .cloned()
        .collect();
    if kept.is_empty() { all } else { kept }
}

/// Whether the query picks the module: its name, lower case without `_`, `-` and spaces,
/// equals one term or several consecutive terms joined; or every term is in its name or
/// summary ([`holds`]).
pub(crate) fn picks(m: &Module, terms: &[String]) -> bool {
    if terms.is_empty() {
        return false;
    }
    let squash = |s: &str| -> String {
        s.to_lowercase()
            .chars()
            .filter(|c| !matches!(c, '_' | '-' | ' '))
            .collect()
    };
    let name = squash(&m.name);
    for i in 0..terms.len() {
        let mut joined = String::new();
        for t in &terms[i..] {
            joined.push_str(&squash(t));
            if joined == name {
                return true;
            }
        }
    }
    let hay = format!("{} {}", m.name, m.summary.as_deref().unwrap_or(""));
    let lower = hay.to_lowercase();
    terms.iter().all(|t| holds(&hay, &lower, t))
}

pub fn locate(store: &Store, checkout: &Checkout, repo: &Repo, q: &Query) -> Result<String> {
    let want = match q.kind.unwrap_or_default() {
        Kind::Code => "code",
        Kind::Tests => "test",
        Kind::Docs => return crate::docs::locate(store, checkout, repo, q),
    };
    let Scope {
        terms,
        budget,
        files,
        by_blob,
        long,
        picked,
        note,
        head,
    } = scope(store, checkout, repo, q, want)?;
    let mut lap = crate::trace::Lap::start();
    let whole = q.text.trim();
    let one = one_word(whole);
    let mut hits = Vec::new();
    let mut rows = 0;
    let blobs: Vec<i64> = by_blob.keys().copied().collect();

    // Stages 1 and 2: symbol names.
    let mut seen = HashSet::new();
    let mut lookups: Vec<&str> = terms.iter().map(String::as_str).collect();
    if !whole.is_empty() && !whole.contains(char::is_whitespace) {
        lookups.push(whole);
    }
    for text in lookups {
        let found = store::symbols_named_like_in(store, &blobs, text)?;
        rows += found.len();
        for s in found {
            let Some(at) = by_blob.get(&s.blob_id) else {
                continue;
            };
            if !seen.insert((s.blob_id, s.start, s.name.clone(), s.parent.clone())) {
                continue;
            }
            let Some((stage1, score)) = name_score(&s, whole, one, &terms) else {
                continue;
            };
            for &file in at {
                hits.push(symbol_hit(&s, file, stage1, score));
            }
        }
    }

    crate::trace::add("symbol_rows", rows);
    lap.lap("symbols");

    // Stage 3: text. A short symbol in a file read here also covers the terms on its own lines.
    let mut body: HashMap<(i64, usize, usize), u64> = HashMap::new();
    if !long.is_empty() {
        let blobs = crate::fulltext::best(store, checkout, &files, &by_blob, &long)?;
        lap.lap("fulltext");
        crate::trace::add("text_files", blobs.len());
        for (blob, text) in blobs {
            let symbols = store::symbols_of(store, blob)?;
            let masks = line_masks(&text, &terms);
            let at = &by_blob[&blob];
            let path = &files[at[0]].path;
            let (found, inside) = text_hits(&text, &symbols, &masks, &terms, path);
            body.extend(inside.into_iter().map(|(s, e, m)| ((blob, s, e), m)));
            for &file in at {
                hits.extend(found.iter().map(|h| Hit { file, ..h.clone() }));
            }
        }
    }

    lap.lap("text");

    // Stage 4: paths; a file whose name's stem is the query or a term scores higher.
    let whole_lower = whole.to_lowercase();
    for (file, f) in files.iter().enumerate() {
        let path = f.path.to_lowercase();
        if terms.iter().any(|t| holds(&f.path, &path, t)) {
            let name = path.rsplit('/').next().unwrap_or(&path);
            let stem = name.split('.').next().unwrap_or(name);
            let named = stem == whole_lower || terms.iter().any(|t| t == stem);
            hits.push(Hit {
                stage1: false,
                score: if named { 70 } else { 20 },
                exported: false,
                file,
                start: 1,
                end: f.lines.max(1),
                body: "file".to_string(),
                own: String::new(),
                covered: 0,
            });
        }
    }

    for h in &mut hits {
        let path = &files[h.file].path;
        h.score += place_bonus(path, &terms, picked[h.file]);
        if terms.len() >= 2 {
            let inside = body
                .get(&(files[h.file].blob_id, h.start, h.end))
                .copied()
                .unwrap_or(0);
            h.covered = coverage(&terms, &h.own, path, inside);
        }
    }
    hits.sort_by(|a, b| {
        let key = |h: &Hit| (Reverse(h.stage1), Reverse(h.covered));
        let rank = |h: &Hit| (h.score, h.exported, &files[h.file], h.start);
        key(a).cmp(&key(b)).then(by_rank(rank(a), rank(b)))
    });
    let mut kept = HashSet::new();
    hits.retain(|h| kept.insert((h.file, h.start)));
    crate::trace::add("hits", hits.len());
    lap.lap("score");

    if hits.is_empty() {
        return Ok(noted(&note, format!("nothing found for \"{whole}\"")));
    }
    let lines = hits.iter().map(|h| {
        let f = &files[h.file];
        pointer::format(&f.path, h.start, h.end, &h.body, &f.hash)
    });
    let out = cut(&head, lines, budget);
    lap.lap("format");
    Ok(out)
}

/// Whether the symbol is a stage-1 hit, and its score; `None` when its name matches nothing.
fn name_score(s: &StoredSymbol, whole: &str, one: &str, terms: &[String]) -> Option<(bool, i32)> {
    if s.name == whole || s.name == one {
        return Some((true, 100));
    }
    let name = s.name.to_lowercase();
    if name == whole.to_lowercase() || name == one.to_lowercase() {
        return Some((true, 90));
    }
    let chars: Vec<char> = s.name.chars().collect();
    let (best, base) = terms
        .iter()
        .enumerate()
        .map(|(i, t)| {
            let score = if name == *t {
                80
            } else if !holds(&s.name, &name, t) {
                0
            } else if name.starts_with(t.as_str()) && (!short(t) || edge(&chars, t.chars().count()))
            {
                60
            } else {
                45
            };
            (i, score)
        })
        .max_by_key(|&(i, score)| (score, Reverse(i)))?;
    if base == 0 {
        return None;
    }
    let hay = format!(
        "{} {} {}",
        s.name,
        s.signature,
        s.doc.as_deref().unwrap_or("")
    );
    let lower = hay.to_lowercase();
    let further = terms
        .iter()
        .enumerate()
        .filter(|&(i, t)| i != best && holds(&hay, &lower, t))
        .count() as i32;
    Some((false, base + 10 * further))
}

fn symbol_hit(s: &StoredSymbol, file: usize, stage1: bool, score: i32) -> Hit {
    Hit {
        stage1,
        score,
        exported: s.exported,
        file,
        start: s.start,
        end: s.end,
        body: pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref()),
        own: own_text(s),
        covered: 0,
    }
}

/// A symbol's name, parent, signature and doc.
fn own_text(s: &StoredSymbol) -> String {
    format!(
        "{} {} {} {}",
        s.name,
        s.parent.as_deref().unwrap_or(""),
        s.signature,
        s.doc.as_deref().unwrap_or("")
    )
}

/// Per line of `text`: bit `i` set when `terms[i]` (3+ characters, among the first 64) is on it.
fn line_masks(text: &str, terms: &[String]) -> Vec<u64> {
    text.lines()
        .map(|line| {
            let lower = line.to_lowercase();
            terms
                .iter()
                .take(64)
                .enumerate()
                .filter(|(_, t)| t.chars().count() >= 3 && holds(line, &lower, t))
                .fold(0, |m, (i, _)| m | 1 << i)
        })
        .collect()
}

/// Whether a symbol's body counts toward the terms it covers: at most `SHORT_LINES` lines, and
/// not a `const` or `static` holding a value (its body is a list of rows that each say something
/// else).
fn body_counts(s: &StoredSymbol) -> bool {
    s.end - s.start < SHORT_LINES && s.kind != "const" && s.kind != "static"
}

/// How many distinct terms are in `own`, in `path` ([`holds`]) or (by index) in the `inside`
/// mask; the mask counts only when `own` or `path` holds a term already.
fn coverage(terms: &[String], own: &str, path: &str, inside: u64) -> usize {
    let (own_lower, path_lower) = (own.to_lowercase(), path.to_lowercase());
    let has = |t: &str| holds(own, &own_lower, t) || holds(path, &path_lower, t);
    let anchored = terms.iter().any(|t| has(t));
    let inside = if anchored { inside } else { 0 };
    let distinct: HashSet<&String> = terms
        .iter()
        .enumerate()
        .filter(|&(i, t)| has(t) || (i < 64 && inside & 1 << i != 0))
        .map(|(_, t)| t)
        .collect();
    distinct.len()
}

/// The text stage for one file: at most three hits, best first, and with two or more terms the
/// body of each symbol whose body counts: (start, end, terms on its own lines). A matching line
/// belongs to the smallest symbol around it. With two or more terms, a hit covering more of them
/// (in its own text, or in its body) comes first.
fn text_hits(
    text: &str,
    symbols: &[StoredSymbol],
    masks: &[u64],
    terms: &[String],
    path: &str,
) -> (Vec<Hit>, Vec<(usize, usize, u64)>) {
    let by_cover = terms.len() >= 2;
    let mut in_symbol: HashMap<usize, (usize, u64)> = HashMap::new();
    let mut out = Vec::new();
    for ((i, line), &mask) in text.lines().enumerate().zip(masks) {
        if mask == 0 {
            continue;
        }
        let n = i + 1;
        let smallest = symbols
            .iter()
            .enumerate()
            .filter(|(_, s)| s.start <= n && n <= s.end)
            .min_by_key(|(_, s)| (s.end - s.start, Reverse(s.start)))
            .map(|(k, _)| k);
        match smallest {
            Some(k) => {
                let e = in_symbol.entry(k).or_default();
                *e = (e.0 + 1, e.1 | mask);
            }
            None => {
                let shown: String = line.trim().chars().take(LINE_CHARS).collect();
                let own = shown.clone();
                let covered = if by_cover {
                    coverage(terms, &own, path, 0)
                } else {
                    0
                };
                out.push(Hit {
                    stage1: false,
                    score: 25,
                    exported: false,
                    file: 0,
                    start: n,
                    end: n,
                    body: shown,
                    own,
                    covered,
                });
            }
        }
    }
    let mut bodies = Vec::new();
    for (k, (count, mask)) in in_symbol {
        let s = &symbols[k];
        let own = own_text(s);
        let inside = if by_cover && body_counts(s) {
            bodies.push((s.start, s.end, mask));
            mask
        } else {
            0
        };
        out.push(Hit {
            stage1: false,
            score: 35 + (3 * (count as i32 - 1)).min(15),
            exported: s.exported,
            file: 0,
            start: s.start,
            end: s.end,
            body: pointer::symbol_body(
                &s.signature,
                &s.name,
                s.parent.as_deref(),
                s.doc.as_deref(),
            ),
            covered: if by_cover {
                coverage(terms, &own, path, inside)
            } else {
                0
            },
            own,
        });
    }
    out.sort_by_key(|h| (Reverse(h.covered), Reverse(h.score), h.start));
    out.truncate(TEXT_PER_FILE);
    (out, bodies)
}

#[cfg(test)]
mod tests {
    use super::holds;

    fn has(hay: &str, term: &str) -> bool {
        holds(hay, &hay.to_lowercase(), term)
    }

    #[test]
    fn a_short_word_counts_only_as_a_whole_word() {
        for hay in [
            "hr-module",
            "HR",
            "Hr",
            "hrModule",
            "HRModule",
            "the hr spec",
            "user_hr",
        ] {
            assert!(has(hay, "hr"), "{hay}");
        }
        for hay in ["three", "through", "chrome", "hrs", "HRS"] {
            assert!(!has(hay, "hr"), "{hay}");
        }
        for hay in ["src/ui.rs", "UiServer", "UIKit", "shared-ui-spec"] {
            assert!(has(hay, "ui"), "{hay}");
        }
        for hay in ["build", "guide", "Guide"] {
            assert!(!has(hay, "ui"), "{hay}");
        }
        for hay in ["userId", "user_id", "ID"] {
            assert!(has(hay, "id"), "{hay}");
        }
        for hay in ["uuid", "identity", "Identity"] {
            assert!(!has(hay, "id"), "{hay}");
        }
    }

    #[test]
    fn letters_and_digits_meet_at_a_word_edge() {
        for hay in ["S1", "s1-spec", "stageS1", "S1S9", "S1b", "stages S1 to S9"] {
            assert!(has(hay, "s1"), "{hay}");
        }
        for hay in ["class1", "items1", "S10", "S11"] {
            assert!(!has(hay, "s1"), "{hay}");
        }
        assert!(has("apiV2Client", "v2"));
        assert!(has("graph3d.js", "3d"));
        assert!(!has("v20", "v2"));
    }

    #[test]
    fn longer_terms_and_other_characters_match_anywhere() {
        assert!(has("three", "thr"));
        assert!(has("hrModule", "module"));
        assert!(has("Specs", "spec"));
        assert!(has("a_xy", "_x"));
        assert!(!has("three", "four"));
    }

    #[test]
    fn terms_without_case_match_anywhere() {
        assert!(has("用户管理", "用户"));
        assert!(has("ユーザー管理", "管理"));
        assert!(has("모듈은", "모듈"));
        assert!(has("hr模块", "hr"));
        assert!(has("模块hr", "hr"));
        // Cyrillic and Greek have case: a two-letter term is still a whole word there.
        assert!(!has("потом", "то"));
        assert!(has("то есть", "то"));
        assert!(has("ΟΣ", "ος"));
        assert!(has("ος", "ος"));
        assert!(!has("ΧΟΣ", "ος"));
    }

    #[test]
    fn a_plural_s_after_capitals_stays_with_its_word() {
        for (hay, term) in [
            ("IDs", "id"),
            ("getUserIDs", "id"),
            ("UIs list", "ui"),
            ("PRs", "pr"),
            ("IDsList", "id"),
            ("HRModule", "hr"),
            ("UIKit", "ui"),
            ("IOParser", "io"),
            ("UIState", "ui"),
        ] {
            assert!(has(hay, term), "{term} in {hay}");
        }
        for (hay, term) in [
            ("APIs", "is"),
            ("getUserIDs", "ds"),
            ("UIs list", "is"),
            ("PRs", "rs"),
            ("URLs", "ls"),
            ("getAPIsList", "is"),
        ] {
            assert!(!has(hay, term), "{term} in {hay}");
        }
    }
}
