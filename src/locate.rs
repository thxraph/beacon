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
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
/// Longest matching line shown in a text hit, and longest pointer body in an answer, in
/// characters (decision 0074).
pub(crate) const LINE_CHARS: usize = 160;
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
    /// Test code in a code file ([`TestCode`]), or test support set aside ([`support_aside`]):
    /// after the other hits of equal coverage.
    test: bool,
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

/// Reads through [`file_text_in`] that did not give the view's content (an overlay file changed
/// or gone, or a read that failed), in this process, by the root of the worktree read, whatever
/// thread read it. An answer about a worktree worked out while its count moved may rest on such
/// a read and is not kept (decision 0055); a miss in another worktree leaves it (decision 0062).
static MISSED_READS: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// The count of [`MISSED_READS`] so far in the worktree `root`.
pub(crate) fn missed_reads(root: &str) -> u64 {
    let counts = MISSED_READS.lock().unwrap_or_else(|e| e.into_inner());
    counts.get(Path::new(root)).copied().unwrap_or(0)
}

/// Like [`file_text`], for reading many: `worktree` keeps what an overlay file is read through
/// (the git index and the filters) for the next one, opened on first need.
pub(crate) fn file_text_in<'r>(
    reader: &'r Reader,
    worktree: &mut Option<crate::git::WorktreeFiles<'r>>,
    f: &File,
) -> Result<Option<String>> {
    let text = view_text(reader, worktree, f);
    if !matches!(text, Ok(Some(_))) {
        let mut counts = MISSED_READS.lock().unwrap_or_else(|e| e.into_inner());
        *counts.entry(reader.root().to_path_buf()).or_default() += 1;
    }
    text
}

/// [`file_text_in`]'s read, before it is counted.
fn view_text<'r>(
    reader: &'r Reader,
    worktree: &mut Option<crate::git::WorktreeFiles<'r>>,
    f: &File,
) -> Result<Option<String>> {
    Ok(view_bytes(reader, worktree, f)?.map(|b| String::from_utf8_lossy(&b).into_owned()))
}

/// The content the view holds for `f`: a committed file's blob, an overlay file's working-tree
/// content while it still has the view's hash (else `None`). Counts no missed read: the caller
/// decides (`file_text_in` does; the card map's descriptions do not, decision 0080).
pub(crate) fn view_bytes<'r>(
    reader: &'r Reader,
    worktree: &mut Option<crate::git::WorktreeFiles<'r>>,
    f: &File,
) -> Result<Option<Vec<u8>>> {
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
    Ok(Some(bytes))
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
    /// For code and tests, a one-word query read as a qualified name ([`qualified`]): the
    /// parent and the name a stage-1 hit has. Its parts are then the terms.
    pub exact: Option<Exact>,
}

/// The parent (none after a namespace) and the name a stage-1 hit of a qualified name has.
pub(crate) type Exact = (Option<String>, String);

/// The separators of a qualified name: `Type::item`, `$obj->m`, `Class.method`, `Class#m`,
/// `Ns\Class`.
const SEPARATORS: [&str; 5] = ["::", "->", ".", "#", "\\"];

/// A word read as a qualified name (decision 0008, 2026-11-24).
pub struct Qualified<'a> {
    /// The last segment before the last separator: the parent a symbol named `name` must have.
    /// None when that separator is `\`, which ends a namespace, not a class.
    pub parent: Option<&'a str>,
    pub name: &'a str,
    /// Every segment that is not empty, in order.
    pub parts: Vec<&'a str>,
}

/// `word` split on the separators of a qualified name (`SymbolGraph::build`,
/// `Imports::class_members`, `Cart.total`, `$this->save`, `Cart#total`, `App\Models\User`), or
/// `None` when it holds none, holds whitespace or ends with one. A `#` that starts a part is
/// part of the name (TypeScript's `#private` members: `P.#secret`, `#secret`). `locate` and
/// `impact` read names with it.
pub fn qualified(word: &str) -> Option<Qualified<'_>> {
    if word.contains(char::is_whitespace) {
        return None;
    }
    let b = word.as_bytes();
    let (mut segments, mut last) = (Vec::new(), None);
    let (mut i, mut start) = (0, 0);
    while i < b.len() {
        let sep = SEPARATORS.iter().find(|s| b[i..].starts_with(s.as_bytes()));
        match sep.filter(|&&s| !(s == "#" && i == start)) {
            Some(s) => {
                segments.push(&word[start..i]);
                last = Some(*s);
                i += s.len();
                start = i;
            }
            None => i += 1,
        }
    }
    let name = &word[start..];
    if last.is_none() || name.is_empty() {
        return None;
    }
    let parent = if last == Some("\\") {
        None
    } else {
        segments.iter().rev().find(|s| !s.is_empty()).copied()
    };
    let mut parts: Vec<&str> = segments.into_iter().filter(|s| !s.is_empty()).collect();
    parts.push(name);
    Some(Qualified {
        parent,
        name,
        parts,
    })
}

/// The query `text` read as a qualified name, with its parts as terms, unless it is no single
/// qualified word, a path of the view holds it (`index.ts`, `src\cli.rs`: a file name stays a
/// path), a part is all digits (`v1.2`, `v2.10`, `0.75`, `10.0.1`: a version or a number; those
/// stay one word, which the text stage looks for as written), or its parts give no term. When
/// the parts give no term of 3 or more characters (`Db.id`, `fs::rm`, `v1.x`), the word, lower
/// case, is a term too, so the text stage still looks for it as written (audit 14 Q1).
pub(crate) fn exact_of(text: &str, all: &[File]) -> Option<(Exact, Vec<String>)> {
    let word = one_word(text.trim());
    let q = qualified(word)?;
    if q.parts
        .iter()
        .any(|p| p.bytes().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let lower = word.replace('\\', "/").to_lowercase();
    if all.iter().any(|f| f.path.to_lowercase().contains(&lower)) {
        return None;
    }
    let mut terms = terms_of(&q.parts.join(" "));
    if terms.is_empty() {
        return None;
    }
    let long = |t: &str| t.chars().count() >= 3;
    if !terms.iter().any(|t| long(t)) && long(word) {
        terms.push(word.to_lowercase());
    }
    Some(((q.parent.map(str::to_string), q.name.to_string()), terms))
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
/// Score added, with two or more terms, to a hit in a file whose text holds every term of 3 or
/// more characters: as much as one further term in a name's signature or doc (decision 0061).
const ALL_TERMS_BONUS: i32 = 10;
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
    let mut terms = terms_of(&q.text);
    let mut lap = crate::trace::Lap::start();
    let all = store::files_shared(store, worktree(store, checkout)?)?;
    crate::trace::add("view_files", all.len());
    lap.lap("files");
    let exact = match kind {
        "docs" => None,
        _ => exact_of(&q.text, &all).map(|(exact, parts)| {
            terms = parts;
            exact
        }),
    };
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
        exact,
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

/// Definitions of one name, each a symbol with a file holding its blob, in the order stage 1
/// gives exact names: higher `score` first, then [`by_rank`]; one per path and start line. The
/// pre-tool hook's notes and `read` by name share it.
pub(crate) fn rank_definitions(
    found: Vec<(&File, StoredSymbol)>,
    score: impl Fn(&File) -> i32,
) -> Vec<(&File, StoredSymbol)> {
    let mut hits: Vec<(i32, &File, StoredSymbol)> =
        found.into_iter().map(|(f, s)| (score(f), f, s)).collect();
    hits.sort_by(|(sa, fa, a), (sb, fb, b)| {
        by_rank(
            (*sa, a.exported, fa, a.start),
            (*sb, b.exported, fb, b.start),
        )
    });
    let mut kept = HashSet::new();
    hits.retain(|(_, f, s)| kept.insert((f.path.as_str(), s.start)));
    hits.into_iter().map(|(_, f, s)| (f, s)).collect()
}

/// English question and function words left out of a query's terms when another term remains.
/// `get`, `gets`, `is` and `in` are not here: they start identifiers (`getUser`, `isArchived`,
/// `inProgress`) that queries such as `get user` must still find.
pub(crate) const STOP_WORDS: &[&str] = &[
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
            !(STOP_WORDS.contains(&t.as_str()) || question && matches!(t.as_str(), "is" | "in"))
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

/// One kind's answer, and whether it holds a pointer (else it says nothing was found).
pub(crate) struct Answer {
    pub text: String,
    pub found: bool,
}

/// The head line of an answer from tests after code found nothing, and of one from docs after
/// code and tests found nothing (decision 0008, 2026-11-24).
const FROM_TESTS: &str = "nothing in code; from tests:";
const FROM_DOCS: &str = "nothing in code or tests; from docs:";

pub fn locate(store: &Store, checkout: &Checkout, repo: &Repo, q: &Query) -> Result<String> {
    let code = match q.kind {
        Some(Kind::Docs) => return crate::docs::locate(store, checkout, repo, q),
        Some(Kind::Tests) => return Ok(ranked(store, checkout, repo, q, "test", "")?.text),
        Some(Kind::Code) => return Ok(ranked(store, checkout, repo, q, "code", "")?.text),
        None => ranked(store, checkout, repo, q, "code", "")?,
    };
    if code.found {
        return Ok(code.text);
    }
    // No kind asked and nothing in code: the same query for tests, then docs.
    let tests = ranked(store, checkout, repo, q, "test", FROM_TESTS)?;
    if tests.found {
        return Ok(tests.text);
    }
    let docs = crate::docs::answer(store, checkout, repo, q, FROM_DOCS)?;
    Ok(if docs.found { docs.text } else { code.text })
}

/// Test code inside a Rust file (decision 0008, 2026-11-24): the items the blob's `uses` row
/// lists as test code (`#[cfg(test)]`, `#[test]`) with all they hold, or the whole file
/// (`#![cfg(test)]`), kept per blob on the store ([`store::test_ranges`]); the items of a module
/// named `tests` or `test`; and all of a module file named `tests.rs` or `test.rs`, which a
/// `#[cfg(test)] mod tests;` declares (audit 14 N5; a `tests/` folder is a test folder already).
/// Other languages keep their tests in test files, which `kind: code` never returns.
#[derive(Default)]
struct TestCode {
    rust: bool,
    /// A module file named `tests.rs` or `test.rs`.
    module_file: bool,
    rows: Arc<store::TestRanges>,
}

impl TestCode {
    /// The test code of `blob` at `path`, looked up only in `code`; none otherwise.
    fn of(store: &Store, code: bool, blob: i64, path: &str) -> Result<TestCode> {
        if !code || !path.ends_with(".rs") {
            return Ok(TestCode::default());
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        Ok(TestCode {
            rust: true,
            module_file: matches!(name, "tests.rs" | "test.rs"),
            rows: store::test_ranges(store, blob)?,
        })
    }

    /// Whether all of the file is test code.
    fn all(&self) -> bool {
        self.module_file || self.rows.whole
    }

    fn holds(&self, s: &StoredSymbol) -> bool {
        self.all()
            || self.rust && matches!(s.parent.as_deref(), Some("tests" | "test"))
            || self
                .rows
                .ranges
                .iter()
                .any(|&(a, b)| a <= s.start && s.end <= b)
    }
}

/// Starts of the words with which a query asks for test support itself.
const SUPPORT_WORDS: &[&str] = &["mock", "fake", "stub", "fixture", "test", "e2e", "cypress"];
/// Pairs of words that ask for it too.
const SUPPORT_PAIRS: [[&str; 2]; 2] = [["page", "object"], ["page", "objects"]];

/// Test support that only imitates ranks aside (decision 0029, 2027-01-01): a hit in it counts
/// one term less and comes after the other hits of equal coverage. Not when the query asks for
/// support, not a symbol whose name is typed in the query as an identifier, and not when it
/// covers more terms than all code outside such folders: then it is what the query is about.
fn support_aside(hits: &mut [Hit], files: &[File], terms: &[String], query: &str) {
    let asked = terms
        .iter()
        .any(|t| SUPPORT_WORDS.iter().any(|w| t.starts_with(w)))
        || terms
            .windows(2)
            .any(|pair| SUPPORT_PAIRS.iter().any(|p| pair == p));
    if asked {
        return;
    }
    let support: Vec<bool> = hits
        .iter()
        .map(|h| crate::filekind::test_support(&files[h.file].path))
        .collect();
    let outside = hits
        .iter()
        .zip(&support)
        .filter(|&(h, &support)| !support && !h.test)
        .map(|(h, _)| h.covered)
        .max();
    let Some(outside) = outside else {
        return;
    };
    // An inner capital or a `_` tells an identifier from a word.
    let typed: Vec<&str> = query
        .split_whitespace()
        .map(bare)
        .filter(|w| w.contains('_') || w.chars().skip(1).any(char::is_uppercase))
        .collect();
    for (h, support) in hits.iter_mut().zip(support) {
        let named = h.own.split(' ').next().is_some_and(|n| typed.contains(&n));
        if support && !h.stage1 && !named && h.covered <= outside {
            h.covered = h.covered.saturating_sub(1);
            h.test = true;
        }
    }
}

/// `locate` for code or tests (`want`), with `title` as a line before the pointers when not
/// empty.
fn ranked(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    want: &str,
    title: &str,
) -> Result<Answer> {
    let (
        Scope {
            budget,
            files,
            note,
            mut head,
            exact,
            ..
        },
        hits,
    ) = ranked_hits(store, checkout, repo, q, want)?;
    let mut lap = crate::trace::Lap::start();
    let whole = q.text.trim();
    if hits.is_empty() {
        let text = noted(&note, format!("nothing found for \"{whole}\""));
        return Ok(Answer { text, found: false });
    }
    let lines = hits.iter().map(|h| {
        let f = &files[h.file];
        let body = pointer::clip(&h.body, LINE_CHARS);
        pointer::format(&f.path, h.start, h.end, &body, &f.hash)
    });
    if !title.is_empty() {
        head = noted(&head, title.to_string());
    }
    if let Some(line) = lookalikes(&hits, &files, whole, exact.as_ref()) {
        head = noted(&head, line);
    }
    let text = cut(&head, lines, budget);
    lap.lap("format");
    Ok(Answer { text, found: true })
}

/// Most files the look-alikes line names.
const MAX_LOOKALIKES: usize = 5;

/// For a query naming one identifier (`whole`, or the name of the qualified name `exact`),
/// defined under exactly that name in two or more files of the answer's scope: one line naming
/// them in answer order, so the agent picks the definition by its path (decision 0083). `None`
/// otherwise. The stage-1 hits are the definitions: a stage-1 hit is a symbol hit, whose own
/// text starts with its name.
fn lookalikes(hits: &[Hit], files: &[File], whole: &str, exact: Option<&Exact>) -> Option<String> {
    let name = match exact {
        Some((_, n)) => n.as_str(),
        None => one_word(whole),
    };
    let mut seen = HashSet::new();
    let paths: Vec<&str> = hits
        .iter()
        .filter(|h| h.stage1 && h.own.split(' ').next() == Some(name))
        .map(|h| files[h.file].path.as_str())
        .filter(|p| seen.insert(*p))
        .collect();
    if paths.len() < 2 {
        return None;
    }
    let label = if exact.is_some() { whole } else { name };
    let mut line = format!("`{label}` is defined in {} files: ", paths.len());
    line.push_str(&paths[..paths.len().min(MAX_LOOKALIKES)].join(", "));
    if paths.len() > MAX_LOOKALIKES {
        line.push_str(&format!(", … {} more", paths.len() - MAX_LOOKALIKES));
    }
    line.push_str(" (pick by path)");
    Some(line)
}

/// One file of a code or tests answer at its first hit, before the budget cut: the parts that
/// order it (`beacon misses --ranking`, decision 0056).
pub(crate) struct Placed {
    pub path: String,
    pub stage1: bool,
    pub covered: usize,
    pub test: bool,
    pub score: i32,
}

/// The files a code or tests query (`want`) ranks, each once at its first hit, in answer order,
/// without the budget cut.
pub(crate) fn placed(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    want: &str,
) -> Result<Vec<Placed>> {
    let (sc, hits) = ranked_hits(store, checkout, repo, q, want)?;
    let mut seen = HashSet::new();
    Ok(hits
        .iter()
        .filter(|h| seen.insert(h.file))
        .map(|h| Placed {
            path: sc.files[h.file].path.clone(),
            stage1: h.stage1,
            covered: h.covered,
            test: h.test,
            score: h.score,
        })
        .collect())
}

/// The scope of a code or tests query (`want`) and its hits, best first, one per file and start
/// line: the four stages and the order of [`ranked`], before the budget cut.
fn ranked_hits(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    q: &Query,
    want: &str,
) -> Result<(Scope, Vec<Hit>)> {
    let sc = scope(store, checkout, repo, q, want)?;
    let Scope {
        terms,
        files,
        by_blob,
        long,
        picked,
        exact,
        ..
    } = &sc;
    let mut lap = crate::trace::Lap::start();
    let whole = q.text.trim();
    let one = one_word(whole);
    let exact = exact.as_ref().map(|(p, n)| (p.as_deref(), n.as_str()));
    let mut hits = Vec::new();
    let mut rows = 0;
    let blobs: Vec<i64> = by_blob.keys().copied().collect();
    // Test code is looked up only in code, where it ranks after the rest.
    let code = want == "code";

    // Stages 1 and 2: symbol names.
    let mut seen = HashSet::new();
    let mut lookups: Vec<&str> = terms.iter().map(String::as_str).collect();
    if !whole.is_empty() && !whole.contains(char::is_whitespace) {
        lookups.push(whole);
    }
    if let Some((_, name)) = exact {
        lookups.push(name);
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
            let Some((stage1, score)) = name_score(&s, whole, one, exact, terms) else {
                continue;
            };
            let path = &files[at[0]].path;
            let test = TestCode::of(store, code, s.blob_id, path)?.holds(&s);
            for &file in at {
                hits.push(Hit {
                    test,
                    ..symbol_hit(&s, file, stage1, score)
                });
            }
        }
    }

    crate::trace::add("symbol_rows", rows);
    lap.lap("symbols");

    // Stage 3: text. A short symbol in a file read here also covers the terms on its own lines,
    // and every symbol the terms in the comment lines right above it.
    let mut body: HashMap<(i64, usize, usize), (u64, u64)> = HashMap::new();
    // The blobs whose text holds every term of 3 or more characters.
    let mut every = HashSet::new();
    if !long.is_empty() {
        let (blobs, all) = crate::fulltext::best_and_all(store, checkout, files, by_blob, long)?;
        every = all;
        lap.lap("fulltext");
        crate::trace::add("text_files", blobs.len());
        for (blob, text) in blobs {
            let symbols = store::symbols_of(store, blob)?;
            let masks = line_masks(&text, terms);
            let at = &by_blob[&blob];
            let path = &files[at[0]].path;
            let tc = TestCode::of(store, code, blob, path)?;
            let test: Vec<bool> = symbols.iter().map(|s| tc.holds(s)).collect();
            let (found, inside) =
                text_hits(&text, &symbols, (&test, tc.all()), &masks, terms, path);
            body.extend(
                inside
                    .into_iter()
                    .map(|(s, e, m, d)| ((blob, s, e), (m, d))),
            );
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
                test: false,
            });
        }
    }

    for h in &mut hits {
        let path = &files[h.file].path;
        h.score += place_bonus(path, terms, picked[h.file]);
        if terms.len() >= 2 {
            if every.contains(&files[h.file].blob_id) {
                h.score += ALL_TERMS_BONUS;
            }
            let (inside, doc) = body
                .get(&(files[h.file].blob_id, h.start, h.end))
                .copied()
                .unwrap_or((0, 0));
            h.covered = coverage(terms, &h.own, path, inside, doc);
        }
    }
    // A name asked for exactly, qualified or not, ranks as it did.
    if code && terms.len() >= 2 && exact.is_none() {
        support_aside(&mut hits, files, terms, whole);
    }
    hits.sort_by(|a, b| {
        let key = |h: &Hit| (Reverse(h.stage1), Reverse(h.covered), h.test);
        let rank = |h: &Hit| (h.score, h.exported, &files[h.file], h.start);
        key(a).cmp(&key(b)).then(by_rank(rank(a), rank(b)))
    });
    let mut kept = HashSet::new();
    hits.retain(|h| kept.insert((h.file, h.start)));
    crate::trace::add("hits", hits.len());
    lap.lap("score");
    Ok((sc, hits))
}

/// Whether the symbol is a stage-1 hit, and its score; `None` when its name matches nothing.
/// `exact` is the parent and name of a query read as a qualified name: a symbol of that name
/// whose parent is that one (any, without one) is a stage-1 hit.
fn name_score(
    s: &StoredSymbol,
    whole: &str,
    one: &str,
    exact: Option<(Option<&str>, &str)>,
    terms: &[String],
) -> Option<(bool, i32)> {
    if s.name == whole || s.name == one {
        return Some((true, 100));
    }
    let name = s.name.to_lowercase();
    if name == whole.to_lowercase() || name == one.to_lowercase() {
        return Some((true, 90));
    }
    if let Some((parent, want)) = exact {
        let parent_is = |same: &dyn Fn(&str, &str) -> bool| {
            parent.is_none_or(|p| s.parent.as_deref().is_some_and(|sp| same(sp, p)))
        };
        if s.name == want && parent_is(&|a, b| a == b) {
            return Some((true, 100));
        }
        if name == want.to_lowercase() && parent_is(&|a, b| a.to_lowercase() == b.to_lowercase()) {
            return Some((true, 90));
        }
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
        test: false,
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

/// How many distinct terms are in `own`, in `path` ([`holds`]) or (by index) in the `doc` or
/// `inside` masks; `doc` (the comment lines above a symbol) counts as its own text, `inside`
/// only when `own`, `path` or `doc` holds a term already.
fn coverage(terms: &[String], own: &str, path: &str, inside: u64, doc: u64) -> usize {
    let (own_lower, path_lower) = (own.to_lowercase(), path.to_lowercase());
    let bit = |mask: u64, i: usize| i < 64 && mask & 1 << i != 0;
    let has =
        |i: usize, t: &str| holds(own, &own_lower, t) || holds(path, &path_lower, t) || bit(doc, i);
    let anchored = terms.iter().enumerate().any(|(i, t)| has(i, t));
    let inside = if anchored { inside } else { 0 };
    let distinct: HashSet<&String> = terms
        .iter()
        .enumerate()
        .filter(|&(i, t)| has(i, t) || bit(inside, i))
        .map(|(_, t)| t)
        .collect();
    distinct.len()
}

/// Most comment lines above a symbol that count for it.
const DOC_LINES: usize = 30;

/// The prefixes that start a comment line in the language `path` is written in, by its
/// extension; none for the others.
fn comment_marks(path: &str) -> &'static [&'static str] {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    match ext.to_ascii_lowercase().as_str() {
        "rs" | "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => &["//", "/*", "*"],
        "php" => &["//", "/*", "*", "#"],
        "py" | "pyi" | "sh" | "bash" => &["#"],
        "sql" => &["--"],
        _ => &[],
    }
}

/// The symbol (by index) whose comment lines line `n` (1-based) is in: the unbroken run of
/// comment lines that ends on the line before the symbol starts, when the whole run is at most
/// [`DOC_LINES`] lines (a longer one, a licence say, counts for no symbol); of several symbols
/// starting there, the smallest.
fn doc_owner(lines: &[&str], marks: &[&str], symbols: &[StoredSymbol], n: usize) -> Option<usize> {
    let comment = |k: usize| {
        k >= 1
            && lines
                .get(k - 1)
                .is_some_and(|l| marks.iter().any(|m| l.trim_start().starts_with(m)))
    };
    if !comment(n) {
        return None;
    }
    let (mut first, mut next) = (n, n + 1);
    while comment(next) {
        next += 1;
        if next - first > DOC_LINES {
            return None;
        }
    }
    while comment(first - 1) {
        first -= 1;
        if next - first > DOC_LINES {
            return None;
        }
    }
    symbols
        .iter()
        .enumerate()
        .filter(|(_, s)| s.start == next)
        .min_by_key(|(_, s)| s.end)
        .map(|(k, _)| k)
}

/// How a line that starts an import or re-export statement starts, after its indentation, in
/// the language `path` is written in, by its extension; none for the others (audit 37).
fn import_heads(path: &str) -> &'static [&'static str] {
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    match ext.to_ascii_lowercase().as_str() {
        "ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" => &[
            "import ",
            "import{",
            "export {",
            "export{",
            "export *",
            "export type {",
            "export type{",
        ],
        "py" | "pyi" => &["import ", "from "],
        "rs" => &["use ", "pub use ", "pub(crate) use ", "pub(super) use "],
        "php" => &["use "],
        "go" | "java" => &["import "],
        _ => &[],
    }
}

/// Per line of a file: whether it belongs to an import or re-export statement. A statement
/// starts on a line starting with one of `heads` ([`import_heads`]) and goes on while it has
/// brackets open (`{`, `(`, `[`) or its line ends with `\`, so the names of a multi-line import
/// are in it too; a blank line ends it.
fn import_lines(lines: &[&str], heads: &[&str]) -> Vec<bool> {
    let mut out = vec![false; lines.len()];
    let mut open: Option<i32> = None;
    for (i, line) in lines.iter().enumerate() {
        let t = line.trim();
        if t.is_empty() {
            open = None;
            continue;
        }
        if open.is_none() && heads.iter().any(|h| t.starts_with(h)) {
            open = Some(0);
        }
        let Some(depth) = open.as_mut() else {
            continue;
        };
        out[i] = true;
        for c in t.chars() {
            match c {
                '{' | '(' | '[' => *depth += 1,
                '}' | ')' | ']' => *depth -= 1,
                _ => {}
            }
        }
        if *depth <= 0 && !t.ends_with('\\') {
            open = None;
        }
    }
    out
}

/// A symbol's start and end lines, the terms on its own lines (when its body counts) and the
/// terms on its comment lines, as `line_masks` gives them.
type Body = (usize, usize, u64, u64);

/// The text stage for one file: at most three hits, best first, and with two or more terms
/// each [`Body`] holding a term. A matching line belongs to the smallest
/// symbol around it, or to the symbol below when it is in that symbol's comment lines
/// ([`doc_owner`]) and inside the same symbols. With two or more terms, a hit covering more of
/// them (in its own text, its comment lines or its body) comes first; then, of equal coverage,
/// those that are not test code (`test`: per symbol, and whether the whole file is). A line
/// outside every symbol that belongs to an import ([`import_lines`]) covers through its path only.
fn text_hits(
    text: &str,
    symbols: &[StoredSymbol],
    test: (&[bool], bool),
    masks: &[u64],
    terms: &[String],
    path: &str,
) -> (Vec<Hit>, Vec<Body>) {
    let by_cover = terms.len() >= 2;
    let lines: Vec<&str> = text.lines().collect();
    let marks = comment_marks(path);
    let heads = import_heads(path);
    // Per symbol: matching lines, and the terms on its own lines and on its comment lines.
    let mut in_symbol: HashMap<usize, (usize, u64, u64)> = HashMap::new();
    let mut out = Vec::new();
    let mut imports: Option<Vec<bool>> = None;
    for ((i, line), &mask) in lines.iter().enumerate().zip(masks) {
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
        let below = doc_owner(&lines, marks, symbols, n).filter(|&d| {
            smallest.is_none_or(|k| {
                symbols[k].start <= symbols[d].start && symbols[d].end <= symbols[k].end
            })
        });
        if let Some(k) = below {
            let e = in_symbol.entry(k).or_default();
            *e = (e.0 + 1, e.1, e.2 | mask);
            continue;
        }
        match smallest {
            Some(k) => {
                let e = in_symbol.entry(k).or_default();
                *e = (e.0 + 1, e.1 | mask, e.2);
            }
            None => {
                let shown = pointer::clip(line.trim(), LINE_CHARS).into_owned();
                // An import's line covers terms through its path only (decision 0072).
                let import = by_cover
                    && !heads.is_empty()
                    && imports.get_or_insert_with(|| import_lines(&lines, heads))[i];
                let own = if import { String::new() } else { shown.clone() };
                let covered = if by_cover {
                    coverage(terms, &own, path, 0, 0)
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
                    test: test.1,
                });
            }
        }
    }
    let mut bodies = Vec::new();
    for (k, (count, mask, doc)) in in_symbol {
        let s = &symbols[k];
        let own = own_text(s);
        let inside = if by_cover && body_counts(s) { mask } else { 0 };
        if by_cover && inside | doc != 0 {
            bodies.push((s.start, s.end, inside, doc));
        }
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
                coverage(terms, &own, path, inside, doc)
            } else {
                0
            },
            own,
            test: test.0[k],
        });
    }
    out.sort_by_key(|h| (Reverse(h.covered), h.test, Reverse(h.score), h.start));
    out.truncate(TEXT_PER_FILE);
    (out, bodies)
}

#[cfg(test)]
mod tests {
    use super::{holds, import_heads, import_lines, qualified};

    fn has(hay: &str, term: &str) -> bool {
        holds(hay, &hay.to_lowercase(), term)
    }

    #[test]
    fn the_lines_of_an_import_statement_are_found_to_its_end() {
        let marked = |path: &str, text: &str| -> Vec<usize> {
            let lines: Vec<&str> = text.lines().collect();
            let m = import_lines(&lines, import_heads(path));
            (1..=lines.len()).filter(|&n| m[n - 1]).collect()
        };
        let ts = "import { cart } from './cart.js';\nimport {\n  addItem,\n  type Price,\n} from './shop.js'\nimport stock from './stock'\nsetUp(\n  addItem,\n)\nexport { cart, stock };\nexport * from './more.js';\nexport type {\n  Price,\n} from './shop.js';\nexport type Total = number;\nexport const x = 1;\n";
        assert_eq!(marked("a.ts", ts), [1, 2, 3, 4, 5, 6, 10, 11, 12, 13, 14]);
        let py = "import os\nfrom shop.cart import (\n    add_item,\n    total,\n)\nrun(\n    total,\n)\n";
        assert_eq!(marked("a.py", py), [1, 2, 3, 4, 5]);
        // A Python line ending in `\` goes on to the next.
        let py = "from shop import add_item, \\\n    total\nrun(total)\n";
        assert_eq!(marked("a.py", py), [1, 2]);
        let rs = "use crate::shop::{\n    cart::Cart,\n    price,\n};\npub use stock::Stock;\npub(crate) use a::b;\nfn main() {}\n";
        assert_eq!(marked("a.rs", rs), [1, 2, 3, 4, 5, 6]);
        let php =
            "<?php\nuse App\\Shop\\Cart;\nuse App\\Shop\\{Price, Stock};\n$cart = new Cart();\n";
        assert_eq!(marked("a.php", php), [2, 3]);
        let go = "package shop\n\nimport (\n  \"fmt\"\n  \"shop/cart\"\n)\n\nvar q = `select a\nfrom orders`\n";
        assert_eq!(marked("a.go", go), [3, 4, 5, 6]);
        // A statement left open ends at a blank line.
        assert_eq!(marked("a.ts", "import {\n  a,\n\nrun(a,\n"), [1, 2]);
        // Heads are those of the file's language: SQL's `from`, CSS's `from {` and prose in
        // HTML are no imports, nor is `from` in a TypeScript file.
        let none: [usize; 0] = [];
        let sql = "select o.id\nfrom orders o join customers c on c.id = o.customer_id\nwhere o.total > 0;\n";
        assert_eq!(marked("a.sql", sql), none);
        let css = "@keyframes fade {\n  from {\n    opacity: 0;\n  }\n}\n";
        assert_eq!(marked("a.css", css), none);
        assert_eq!(marked("a.html", "use the checkout form\n"), none);
        assert_eq!(marked("a.ts", "from orders\nuse a;\n"), none);
    }

    #[test]
    fn a_qualified_name_splits_into_parent_name_and_parts() {
        fn split(w: &str) -> Option<(Option<&str>, &str, Vec<&str>)> {
            qualified(w).map(|q| (q.parent, q.name, q.parts))
        }
        for (word, parent, name, parts) in [
            (
                "SymbolGraph::build",
                Some("SymbolGraph"),
                "build",
                vec!["SymbolGraph", "build"],
            ),
            ("Cart.total", Some("Cart"), "total", vec!["Cart", "total"]),
            ("$this->save", Some("$this"), "save", vec!["$this", "save"]),
            ("Cart#total", Some("Cart"), "total", vec!["Cart", "total"]),
            ("a::b.c", Some("b"), "c", vec!["a", "b", "c"]),
            (
                "App\\Models\\User",
                None,
                "User",
                vec!["App", "Models", "User"],
            ),
            (
                "App\\User::find",
                Some("User"),
                "find",
                vec!["App", "User", "find"],
            ),
            (
                "crate::store::files",
                Some("store"),
                "files",
                vec!["crate", "store", "files"],
            ),
            // A `#` starting a part is part of the name (audit 14 N2).
            ("P.#secret", Some("P"), "#secret", vec!["P", "#secret"]),
            ("P::#x#y", Some("#x"), "y", vec!["P", "#x", "y"]),
        ] {
            assert_eq!(split(word), Some((parent, name, parts)), "{word}");
        }
        for word in ["plain", "Cart.", "a b.c", "", "#secret"] {
            assert!(qualified(word).is_none(), "{word}");
        }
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
