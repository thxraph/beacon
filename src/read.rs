//! `read`: the source lines a pointer or a symbol names, from the caller's worktree.

use crate::git::{Checkout, Reader, SharedReader};
use crate::index::md::is_markdown;
use crate::locate::{self, Exact, LINE_CHARS, worktree};
use crate::pointer::{self, Pointer};
use crate::profile::Repo;
use crate::store::{self, File, Store, StoredSymbol};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// A pointer line or `path:start-end[ [hash]]`; a path, read whole; `path#symbol`; with
/// `symbol`, a path; or a symbol name alone (decision 0076).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Target {
    pub target: String,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub budget: Option<usize>,
}

pub fn read(store: &Store, checkout: &Checkout, repo: &Repo, t: &Target) -> Result<String> {
    Ok(match answer(&open(store, checkout)?, repo, t)?.0 {
        Found::Lines(r) => r.render().0,
        Found::Choices(text) => text,
    })
}

/// What one `read` call works on, opened once: the worktree's row and files, and one reader.
struct View<'a> {
    store: &'a Store,
    worktree: i64,
    files: store::SharedFiles,
    reader: Reader,
    /// The worktree's root, for targets given as absolute paths.
    root: String,
}

fn open<'a>(store: &'a Store, checkout: &Checkout) -> Result<View<'a>> {
    let worktree = worktree(store, checkout)?;
    Ok(View {
        store,
        root: checkout.root.clone(),
        worktree,
        files: store::files_shared(store, worktree)?,
        reader: SharedReader::open(checkout)?.reader(),
    })
}

/// A `read` call: `target` (with `symbol`) and then `targets`, at least one between them.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Request {
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub symbol: Option<String>,
    #[serde(default)]
    pub targets: Option<Vec<String>>,
    #[serde(default)]
    pub budget: Option<usize>,
    /// The largest budget for the whole answer, after the default is worked out (MCP calls;
    /// decision 0045).
    #[serde(default)]
    pub cap: Option<usize>,
}

impl Request {
    /// The targets in the order given.
    pub(crate) fn items(&self) -> Result<Vec<Target>> {
        let mut items: Vec<Target> = self
            .target
            .iter()
            .map(|t| Target {
                target: t.clone(),
                symbol: self.symbol.clone(),
                budget: None,
            })
            .collect();
        items.extend(self.targets.iter().flatten().map(|t| Target {
            target: t.clone(),
            ..Target::default()
        }));
        if items.is_empty() {
            bail!("read needs a target or targets");
        }
        Ok(items)
    }
}

/// Largest file `read` serves, in bytes; it reads the whole file to answer.
const MAX_SIZE: u64 = 16 << 20;

/// Ends a line `read` cut because it alone was over the budget.
const CUT: &str = " … (line cut to the budget)";

/// Most targets the left-out line names.
const LEFT_OUT_NAMES: usize = 10;

/// The lines at least shown of a target after the first; with less budget left it is left out.
const LEAST_LINES: usize = 3;

/// Every target of `req`, in order, each answered by `serve` and separated by an empty line;
/// with the total size in bytes of the distinct files they resolved to. One target answers
/// exactly as [`read`] does, its error failing the call. With several, a target that fails
/// gives its error as one line in its place; the budget (`req.budget`, else the answer budget
/// per target, at most four times it) is for the whole answer, each target served from what is
/// left, and when what is left cannot hold a target's header and [`LEAST_LINES`] lines, a last
/// line names it and the ones after it. The repo-relative path of each target that failed
/// because the view does not hold it ([`NOT_A_FILE`]) is added to `missed`.
pub fn read_many(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    req: &Request,
    missed: &mut Vec<String>,
    mut serve: impl FnMut(&Resolved) -> String,
) -> Result<(String, usize)> {
    let mut items = req.items()?;
    let view = open(store, checkout)?;
    let per = repo.budget();
    let note = |e: &anyhow::Error| {
        e.downcast_ref::<NotAFile>()
            .map(|NotAFile(path, _)| path.clone())
    };
    if items.len() == 1 {
        let mut t = items.remove(0);
        t.budget = Some(crate::budget::capped(req.budget.unwrap_or(per), req.cap));
        let (found, also) = answer(&view, repo, &t).inspect_err(|e| missed.extend(note(e)))?;
        missed.extend(also);
        return Ok(match found {
            Found::Lines(r) => (serve(&r), r.text.len()),
            Found::Choices(text) => (text, 0),
        });
    }
    let budget = crate::budget::capped(
        req.budget
            .unwrap_or_else(|| (per * items.len()).min(4 * per)),
        req.cap,
    );
    let mut out = String::new();
    let mut files: Vec<String> = Vec::new();
    let mut bytes = 0;
    for (i, mut t) in items.iter().cloned().enumerate() {
        let sep = if i == 0 { "" } else { "\n\n" };
        let left = budget.saturating_sub((out.len() + sep.len()).div_ceil(4));
        t.budget = Some(left);
        let piece = match answer(&view, repo, &t) {
            Err(e) => {
                missed.extend(note(&e));
                format!("{e:#}").replace('\n', " ")
            }
            Ok((found, also)) => {
                missed.extend(also);
                let least = match &found {
                    Found::Lines(r) => r.least(),
                    Found::Choices(text) => text.len().div_ceil(4),
                };
                if i > 0 && least > left {
                    // At most ten names, so the line stays inside the room an MCP answer has
                    // past its budget (second look LL2).
                    let left_out = items.len() - i;
                    let mut names: Vec<String> =
                        items[i..].iter().take(LEFT_OUT_NAMES).map(short).collect();
                    if left_out > LEFT_OUT_NAMES {
                        names.push(format!("and {} more", left_out - LEFT_OUT_NAMES));
                    }
                    out.push_str(&format!(
                        "\n… {left_out} more left out (budget {budget}): {}",
                        names.join(", ")
                    ));
                    break;
                }
                match found {
                    Found::Lines(r) => {
                        if !files.contains(&r.file.path) {
                            files.push(r.file.path.clone());
                            bytes += r.text.len();
                        }
                        serve(&r)
                    }
                    Found::Choices(text) => text,
                }
            }
        };
        out.push_str(sep);
        out.push_str(&piece);
    }
    Ok((out, bytes))
}

/// A target as the left-out line names it: `path:start-end` for a pointer, else as given.
fn short(t: &Target) -> String {
    match (&t.symbol, pointer::parse(&t.target)) {
        (Some(s), _) => format!("{}#{s}", pointer::normalize(&t.target)),
        (None, Ok(p)) => format!("{}:{}-{}", p.path, p.start, p.end),
        (None, Err(_)) => t.target.trim().to_string(),
    }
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
    /// The header's body, as `locate` prints it: the symbol's, when it was read by its name
    /// alone; else empty.
    body: String,
}

/// What one target resolves to: lines to serve, or, for a symbol name with several
/// definitions, the line saying so and their pointers (decision 0076).
enum Found {
    Lines(Resolved),
    Choices(String),
}

/// What `read` says after the path of a target that is not in the worktree's view.
const NOT_A_FILE: &str = "is not a file in this worktree";

/// The error of a target whose repo-relative path the view does not hold: `<path>`
/// [`NOT_A_FILE`], with a second line when the target, read as a symbol name, named none
/// either. Typed, so `read_many` can tell which paths it missed and `failure::kind` its kind.
#[derive(Debug)]
pub(crate) struct NotAFile(pub(crate) String, pub(crate) Option<String>);

impl std::fmt::Display for NotAFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {NOT_A_FILE}", self.0)?;
        match &self.1 {
            Some(name) => write!(f, "\nno symbol is named {name} either"),
            None => Ok(()),
        }
    }
}

impl std::error::Error for NotAFile {}

/// Most definitions a name with several lists.
const CHOICES: usize = 10;

/// A target resolved as [`resolve`] does; one that names no file of the view and looks like a
/// symbol name ([`symbol_name`]) is looked up by that name (decision 0076). With the path such
/// a target missed, so `read`'s walk still finds an untracked file of that name made since the
/// last walk (audit 39 F3).
fn answer(v: &View, repo: &Repo, t: &Target) -> Result<(Found, Option<String>)> {
    let e = match resolve(v, repo, t) {
        Ok(r) => return Ok((Found::Lines(r), None)),
        Err(e) => e,
    };
    let Some(NotAFile(path, _)) = e.downcast_ref::<NotAFile>() else {
        return Err(e);
    };
    // A trailing `()`, which `locate` strips too.
    let word = t.target.trim();
    let word = word.strip_suffix("()").unwrap_or(word);
    let Some(exact) = t
        .symbol
        .is_none()
        .then(|| symbol_name(word, &v.files))
        .flatten()
    else {
        return Err(e);
    };
    let budget = t.budget.unwrap_or(repo.budget());
    match by_name(v, repo, &exact, word, budget)? {
        Some(found) => Ok((found, Some(path.clone()))),
        None => Err(NotAFile(path.clone(), Some(word.to_string())).into()),
    }
}

/// `word` as a symbol name: an identifier, or a qualified name as `locate` reads one
/// (`Cart.total`, `Cart::total`, `cart.Cart.total`; `locate::exact_of`, so a word a path of the
/// view holds, such as `cart.ts`, is none), each part an identifier. A word holding `\` is a
/// path, never a name (audit 39 F1).
fn symbol_name(word: &str, files: &[File]) -> Option<Exact> {
    if word.contains('\\') {
        return None;
    }
    let ident = |s: &str| {
        s.chars().next().is_some_and(|c| !c.is_ascii_digit())
            && s.chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
    };
    if ident(word) {
        return Some((None, word.to_string()));
    }
    // A `#` that starts the name is part of it (`P.#secret`).
    let q = locate::qualified(word)?;
    if !q
        .parts
        .iter()
        .all(|p| ident(p.strip_prefix('#').unwrap_or(p)))
    {
        return None;
    }
    locate::exact_of(word, files).map(|(exact, _)| exact)
}

/// The module a file's top-level symbols are named under (`util::parse_it`, `models.User`):
/// its file name without the extension, or, for `mod.rs`, `__init__.py` and `index.*`, its
/// folder's name.
pub(crate) fn module_name(path: &str) -> Option<&str> {
    let (folder, file) = path
        .rsplit_once('/')
        .map_or((None, path), |(d, f)| (Some(d), f));
    let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
    if file == "mod.rs" || file == "__init__.py" || stem == "index" {
        folder.map(|d| d.rsplit('/').next().unwrap_or(d))
    } else {
        Some(stem)
    }
}

/// The symbols of the view's code and test files named `name`: for a qualified name, those
/// whose parent is `parent`, else, when none has it, the top-level ones of a file whose module
/// ([`module_name`]) it is; and the symbols whose whole name is `word` (a Shell function
/// `log::info`). Code before tests, then `locate`'s tie order. One, or one in code beside tests,
/// is read as `path#symbol` reads it, with its pointer line as the header; several answer a line
/// counting them and the first [`CHOICES`] pointers; none is `None`.
fn by_name(
    v: &View,
    repo: &Repo,
    (parent, name): &Exact,
    word: &str,
    budget: usize,
) -> Result<Option<Found>> {
    let rows = store::symbols_named(v.store, name)?;
    let whole = if word != name {
        store::symbols_named(v.store, word)?
    } else {
        Vec::new()
    };
    if rows.is_empty() && whole.is_empty() {
        return Ok(None);
    }
    // Only the files holding one of the rows' blobs (audit 39 F6).
    let blobs: HashSet<i64> = rows.iter().chain(&whole).map(|s| s.blob_id).collect();
    let mut files: HashMap<i64, Vec<&File>> = HashMap::new();
    for f in v.files.iter().filter(|f| blobs.contains(&f.blob_id)) {
        if locate::visible(f, repo, "code") || locate::visible(f, repo, "test") {
            files.entry(f.blob_id).or_default().push(f);
        }
    }
    let with_files = |rows: Vec<StoredSymbol>| {
        let mut out: Vec<(&File, StoredSymbol)> = Vec::new();
        for s in rows {
            for &f in files.get(&s.blob_id).into_iter().flatten() {
                out.push((f, s.clone()));
            }
        }
        out
    };
    let mut found = with_files(rows);
    let whole = with_files(whole);
    if let Some(p) = parent {
        // A module-qualified name only when no symbol has the parent (audit 39 F2) and none's
        // whole name is the word (N3: `log::info` beside an `info` in `log.sh`).
        let has = found.iter().any(|(_, s)| s.parent.as_ref() == Some(p));
        let module = !has && whole.is_empty();
        found.retain(|(f, s)| {
            if has {
                s.parent.as_ref() == Some(p)
            } else {
                module && s.parent.is_none() && module_name(&f.path) == Some(p.as_str())
            }
        });
    }
    found.extend(whole);
    let found = locate::rank_definitions(found, |f| i32::from(f.kind == "code"));
    let body = |s: &StoredSymbol| {
        let body =
            pointer::symbol_body(&s.signature, &s.name, s.parent.as_deref(), s.doc.as_deref());
        pointer::clip(&body, LINE_CHARS).into_owned()
    };
    // Sorted code first, so with one code definition beside tests it is the first.
    let one = found.len() == 1 || found.iter().filter(|(f, _)| f.kind == "code").count() == 1;
    match found.first() {
        None => Ok(None),
        Some((f, s)) if one => {
            let mut r = load(v, f, s.start, s.end, "", None, budget)?;
            r.body = body(s);
            Ok(Some(Found::Lines(r)))
        }
        _ => {
            let n = found.len();
            let mut text = if n > CHOICES {
                format!("{word} has {n} definitions, the first {CHOICES}:")
            } else {
                format!("{word} has {n} definitions:")
            };
            for (f, s) in found.iter().take(CHOICES) {
                text.push('\n');
                text.push_str(&pointer::format(&f.path, s.start, s.end, &body(s), &f.hash));
            }
            Ok(Some(Found::Choices(text)))
        }
    }
}

/// Resolves the pointer or symbol against the caller's current file and loads its text.
fn resolve(v: &View, repo: &Repo, t: &Target) -> Result<Resolved> {
    let store = v.store;
    let budget = t.budget.unwrap_or(repo.budget());
    // `.` and `..` parts are resolved inside the worktree (second look F5).
    let find = |path: &str| -> Result<&File> {
        let Some(path) = tidy(path) else {
            bail!("{path} is outside this worktree ({})", v.root);
        };
        let path = path.as_str();
        if repo.never_indexed(path) {
            bail!("{path} is excluded by the profile");
        }
        v.files
            .iter()
            .find(|f| f.path == path)
            .ok_or_else(|| NotAFile(path.to_string(), None).into())
    };

    let listed = |path: &str| tidy(path).is_some_and(|p| v.files.iter().any(|f| f.path == p));

    // An absolute path inside the worktree, as the built-in tools write paths, is read as its
    // repo-relative path (fourth audit M8).
    let rel;
    let t = match relative(&v.root, &t.target)? {
        Some(target) => {
            rel = Target {
                target,
                symbol: t.symbol.clone(),
                budget: t.budget,
            };
            &rel
        }
        None => t,
    };

    // `path#symbol`, as task packs write it, unless the whole target names a file.
    let split;
    let t = if t.symbol.is_none()
        && t.target.contains('#')
        && pointer::parse(&t.target).is_err()
        && !listed(&pointer::normalize(&t.target))
    {
        let item = crate::taskpack::Item::parse(&t.target)?;
        split = Target {
            target: item.path,
            symbol: item.symbol,
            budget: t.budget,
        };
        &split
    } else {
        t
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
        return load(v, f, s.start, s.end, "", more, budget);
    }

    let p = match pointer::parse(&t.target) {
        Ok(p) => p,
        // A plain path: the pointer to its whole file, `path:1-<last line>`.
        Err(e) => {
            let path = pointer::normalize(&t.target);
            let path = tidy(&path).unwrap_or(path);
            let path = path.trim_end_matches('/');
            if path.is_empty() {
                return Err(e);
            }
            let folder = format!("{path}/");
            if listed(path) {
                whole(path)
            } else if let Some(p) = line(&t.target)? {
                p
            } else if v.files.iter().any(|f| f.path.starts_with(&folder)) {
                bail!("{path} is a folder, not a file");
            } else {
                whole(path)
            }
        }
    };
    let f = find(&p.path)?;
    match &p.hash {
        Some(h) if !pointer::hex(&f.hash).starts_with(h.as_str()) => {
            let (start, end) = if is_markdown(&f.path) {
                crate::docs::moved(store, f, &p, h)?
            } else {
                moved(store, f, &p, h)?
            };
            load(v, f, start, end, "  (moved)", None, budget)
        }
        _ => load(v, f, p.start, p.end, "", None, budget),
    }
}

/// The pointer to the whole file `path`, `path:1-<last line>`.
fn whole(path: &str) -> Pointer {
    Pointer {
        path: path.to_string(),
        start: 1,
        end: usize::MAX,
        hash: None,
    }
}

/// `target` with the worktree `root` taken off when it starts with an absolute path inside the
/// worktree (`absolute_form`); `None` when it does not start with an absolute path; an error
/// when that path lies outside the worktree. Drive-letter and UNC paths compare ignoring case
/// (`git::fold`). A path outside by its text that exists on a drive is compared again as the
/// system resolves it (an 8.3 short name, a junction: second look F5); a share is not, since
/// resolving it can wait on the network.
pub(crate) fn relative(root: &str, target: &str) -> Result<Option<String>> {
    let (loc, rest) = location(target.trim());
    let Some(abs) = absolute_form(root, loc) else {
        return Ok(None);
    };
    let prefix = format!("{}/", root.trim_end_matches('/'));
    let n = prefix.len();
    let within = |p: &str| {
        (p.len() > n
            && p.is_char_boundary(n)
            && crate::git::fold(&p[..n]) == crate::git::fold(&prefix))
        .then(|| format!("{}{rest}", &p[n..]))
    };
    if let Some(rel) = within(&abs) {
        return Ok(Some(rel));
    }
    let drive = abs.as_bytes().get(1) == Some(&b':');
    if let Some(rel) = drive.then(|| real(&abs)).flatten().and_then(|r| within(&r)) {
        return Ok(Some(rel));
    }
    if crate::git::fold(abs.trim_end_matches('/')) == crate::git::fold(&prefix[..n - 1]) {
        bail!("{abs} is the worktree's root folder, not a file");
    }
    bail!("{abs} is outside this worktree ({root})")
}

/// A target split where its path ends for the path cleanup: before a Markdown file's heading
/// (`.md#`, `.mdx#`, `.markdown#`, any case, before the target's first two spaces), which may
/// hold `/`, `//`, `\` or two spaces and is kept as written (audit 38 W2); else before a pointer
/// line's two spaces.
fn location(t: &str) -> (&str, &str) {
    let place = t.find("  ").unwrap_or(t.len());
    // Only a heading in the place: a pointer line's body may name a Markdown file too (audit 39
    // N1).
    let lower = t[..place].to_ascii_lowercase();
    let heading = [".md#", ".mdx#", ".markdown#"]
        .iter()
        .filter_map(|e| lower.find(e).map(|i| i + e.len() - 1))
        .min();
    t.split_at(heading.unwrap_or(place))
}

/// `loc` as an absolute path with `/` and its `.` and `..` resolved, when it is one (`/...`,
/// `C:/...`, either slash), read as Windows and Git Bash write paths (second look F5): without
/// a verbatim or device prefix (`//?/`, `//./`; `//?/UNC/host/share` is `//host/share`), this
/// machine's administrative share (`//localhost/c$/`, `//127.0.0.1/c$/`) as `c:/`, and a Git
/// Bash path `/c/...` as `c:/...` when `root` has a drive letter (`rules::absolute`, as the
/// hooks read it).
fn absolute_form(root: &str, loc: &str) -> Option<String> {
    let t = loc.replace('\\', "/");
    let t = if let Some(unc) = t.strip_prefix("//?/UNC/") {
        format!("//{unc}")
    } else if let Some(rest) = t.strip_prefix("//?/").or_else(|| t.strip_prefix("//./")) {
        rest.to_string()
    } else {
        t
    };
    let mut parts = t.strip_prefix("//").map(|r| r.splitn(3, '/'));
    let share = parts
        .as_mut()
        .and_then(|p| Some((p.next()?, p.next()?, p.next().unwrap_or_default())));
    let t = match share {
        Some((host, share, rest))
            if ["localhost", "127.0.0.1"]
                .iter()
                .any(|h| host.eq_ignore_ascii_case(h))
                && share.len() == 2
                && share.as_bytes()[0].is_ascii_alphabetic()
                && share.ends_with('$') =>
        {
            format!("{}:/{rest}", &share[..1])
        }
        _ => t.clone(),
    };
    let b = t.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    if !drive && !t.starts_with('/') {
        return None;
    }
    let t = crate::rules::absolute(root, &t);
    Some(tidy(&t).unwrap_or(t))
}

/// A target's absolute path as `absolute_form` reads it, without what follows the path (`:lines`,
/// `#symbol`, a pointer's signature), which comes second; `None` when the target does not start
/// with an absolute path. For `caller::by_path` (decision 0044).
pub(crate) fn absolute_target(root: &str, target: &str) -> Option<(String, String)> {
    let (loc, rest) = location(target.trim());
    let abs = absolute_form(root, loc)?;
    // The path ends at a `:` or `#` in its last part; a drive's colon is in the first.
    let name = abs.rfind('/').map_or(0, |i| i + 1);
    let end = abs[name..].find([':', '#']).map_or(abs.len(), |i| name + i);
    Some((abs[..end].to_string(), format!("{}{rest}", &abs[end..])))
}

/// The path the system resolves `abs` to (`git::identity`), a trailing `:line`, `:start-end`
/// or `:line:column` kept; `None` when it does not exist.
fn real(abs: &str) -> Option<String> {
    if let Ok(p) = crate::git::identity(std::path::Path::new(abs)) {
        return Some(p);
    }
    let (cut, _) = abs.char_indices().skip(2).find(|&(i, c)| {
        c == ':'
            && abs[i..]
                .bytes()
                .all(|b| b.is_ascii_digit() || b == b'-' || b == b':')
    })?;
    let path = crate::git::identity(std::path::Path::new(&abs[..cut])).ok()?;
    Some(format!("{path}{}", &abs[cut..]))
}

/// `path` (with `/`) with its `.` and `..` parts resolved and empty parts dropped; `None` when
/// a `..` climbs above its start.
fn tidy(path: &str) -> Option<String> {
    let lead = if path.starts_with("//") {
        "//"
    } else if path.starts_with('/') {
        "/"
    } else {
        ""
    };
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    Some(format!("{lead}{}", parts.join("/")))
}

/// `path:N` (as `grep -n` and editors name a line) as the pointer `path:N-N` (fourth audit
/// M7); for another target ending in `:` and only digits or `-` (`path:10-`, `path:`), an
/// error naming the forms `read` takes; `None` for anything else.
fn line(target: &str) -> Result<Option<Pointer>> {
    let location = target.trim().split("  ").next().unwrap_or("");
    let location = location.split(" [").next().unwrap_or("").trim();
    let Some((path, range)) = location.rsplit_once(':') else {
        return Ok(None);
    };
    // `path:L:C`, a line and a column as compilers print them, is line L (second look F5).
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let (path, range) = match path.rsplit_once(':') {
        Some((p, l)) if !p.is_empty() && digits(l) && digits(range) => (p, l),
        _ => (path, range),
    };
    if path.is_empty() || !range.chars().all(|c| c.is_ascii_digit() || c == '-') {
        return Ok(None);
    }
    match range.parse::<usize>() {
        Ok(n) if n >= 1 => Ok(Some(Pointer {
            path: pointer::normalize(path),
            start: n,
            end: n,
            hash: None,
        })),
        _ => bail!(
            "not a pointer or a file: {:?}; read takes path:start-end, path:line, a path or \
             path#symbol",
            target.trim()
        ),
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
    // The whole name (a Shell function may be named `foo.bar`: fourth audit L8), or
    // `Parent.member`.
    let split = name.rsplit_once('.');
    Ok(store::symbols_of(store, f.blob_id)?
        .into_iter()
        .filter(|s| {
            s.name == name
                || split.is_some_and(|(p, n)| s.name == n && s.parent.as_deref() == Some(p))
        })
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
        // The whole range must match: a `file` pointer starts where a symbol may start too.
        if let Some(s) = store::symbols_of(store, blob)?
            .into_iter()
            .find(|s| s.start == p.start && s.end == p.end)
        {
            old = Some(s);
            break;
        }
    }
    let Some(old) = old else {
        return Err(stale(format!(
            "no symbol spanned lines {}-{}",
            p.start, p.end
        )));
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
    v: &View,
    f: &File,
    start: usize,
    end: usize,
    note: &'static str,
    more: Option<String>,
    budget: usize,
) -> Result<Resolved> {
    // The working file, whatever the view's source, so a tracked file edited since the last
    // refresh is not served at its old hash. A tracked file missing from the working tree
    // (sparse, or deleted since the refresh) is served from its blob, which is its hash's text.
    // Sizes are checked before a file is read whole.
    let too_big = || {
        anyhow!(
            "{} is larger than read serves ({} MiB)",
            f.path,
            MAX_SIZE >> 20
        )
    };
    let bytes = match (v.reader.worktree_file_within(&f.path, MAX_SIZE)?, f.overlay) {
        (Some(c), _) if c.hash == f.hash => c.content.ok_or_else(too_big)?,
        (None, false) if v.reader.blob_size(&f.hash)? > MAX_SIZE => return Err(too_big()),
        (None, false) => v.reader.blob(&f.hash)?,
        _ => {
            // A hash the sync reused by size and time may be stale: hash the file next time.
            if f.overlay {
                store::forget_stat(v.store, v.worktree, &f.path)?;
            }
            bail!("{} changed since the last refresh; try again", f.path);
        }
    };
    // A plain path, read whole: not a file with NUL bytes (M10), and an empty one is no error
    // (M9). Text that is not UTF-8 is served with its odd bytes replaced, as by pointer (second
    // look F5).
    let whole = start == 1 && end == usize::MAX;
    if whole && bytes[..bytes.len().min(8192)].contains(&0) {
        bail!("{} is not a text file (it holds NUL bytes)", f.path);
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    let count = text.lines().count();
    let empty = whole && count == 0;
    if start > count && !empty {
        bail!("{} has only {count} lines", f.path);
    }
    Ok(Resolved {
        file: f.clone(),
        start,
        end: end.min(count),
        note: if empty { "  (empty file)" } else { note },
        more,
        budget,
        text,
        body: String::new(),
    })
}

impl Resolved {
    /// The header line: the pointer without a body, and the note.
    fn header(&self) -> String {
        let f = &self.file;
        format!(
            "{}{}",
            pointer::format(&f.path, self.start, self.end, &self.body, &f.hash),
            self.note
        )
    }

    /// Estimated tokens of the header and the first [`LEAST_LINES`] lines.
    fn least(&self) -> usize {
        let lines: usize = self
            .text
            .lines()
            .skip(self.start - 1)
            .take((self.end + 1 - self.start).min(LEAST_LINES))
            .map(|l| 1 + l.len())
            .sum();
        (self.header().len() + lines).div_ceil(4)
    }

    /// The header line and the source lines `start..=end`, cut at the budget; with the last
    /// line printed.
    pub fn render(&self) -> (String, usize) {
        let (f, start, end) = (&self.file, self.start, self.end);
        let lines: Vec<&str> = self.text.lines().collect();
        let mut out = self.header();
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
            if bytes.div_ceil(4) > self.budget {
                // The first line alone is over the budget: cut it.
                let mut keep = (4 * self.budget)
                    .saturating_sub(out.len() + CUT.len())
                    .min(line.len());
                while !line.is_char_boundary(keep) {
                    keep -= 1;
                }
                out.push_str(&line[..keep]);
                out.push_str(CUT);
                bytes = out.len();
            } else {
                out.push_str(line);
            }
        }
        if let Some(more) = &self.more {
            out.push('\n');
            out.push_str(more);
        }
        (out, last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "C:/shop";

    #[test]
    fn a_markdown_heading_after_an_absolute_path_is_kept_as_written() {
        // Audit 38 W2: the heading is not cleaned as a path.
        for heading in [
            "#Build / Test",
            "#Windows/Linux",
            "#See https://example.org",
            "#A\\B or C",
            "#Two  spaces",
        ] {
            for path in [
                "C:/shop/docs/a.md",
                "C:\\shop\\docs\\a.md",
                "c:/shop/docs/./a.md",
            ] {
                assert_eq!(
                    relative(ROOT, &format!("{path}{heading}")).unwrap(),
                    Some(format!("docs/a.md{heading}")),
                    "{path}{heading}"
                );
            }
            assert_eq!(
                absolute_target(ROOT, &format!("C:/shop/docs/a.md{heading}")),
                Some(("C:/shop/docs/a.md".to_string(), heading.to_string())),
                "{heading}"
            );
        }
        for name in ["A.MD", "a.mdx", "a.Markdown"] {
            assert_eq!(
                relative(ROOT, &format!("C:/shop/docs/{name}#x//y")).unwrap(),
                Some(format!("docs/{name}#x//y"))
            );
        }
    }

    #[test]
    fn other_absolute_targets_are_split_as_before() {
        for (target, rel) in [
            ("C:/shop/src/cart.ts", "src/cart.ts"),
            ("C:/shop/src/cart.ts#Cart.total", "src/cart.ts#Cart.total"),
            ("C:/shop/src/c#/cart.ts", "src/c#/cart.ts"),
            (
                "C:/shop/src/cart.ts:8-10  Cart.total(): number  [abc1234]",
                "src/cart.ts:8-10  Cart.total(): number  [abc1234]",
            ),
            ("C:\\shop\\docs\\a.md:3-9", "docs/a.md:3-9"),
        ] {
            assert_eq!(relative(ROOT, target).unwrap(), Some(rel.to_string()));
        }
        // A pointer line whose body names a Markdown heading is split at its two spaces (audit
        // 39 N1).
        for (path, rest) in [
            (
                "src/x.rs",
                ":1-3  fn up()  # see a/../docs/b.md#x  [abc1234]",
            ),
            (
                "src/lib.rs",
                ":9-9  pub fn linked()  # See docs/a.md#Build / Test for how.  [733bf61]",
            ),
        ] {
            let target = format!("C:/shop/{path}{rest}");
            assert_eq!(
                relative(ROOT, &target).unwrap(),
                Some(format!("{path}{rest}"))
            );
            assert_eq!(
                absolute_target(ROOT, &target),
                Some((format!("C:/shop/{path}"), rest.to_string()))
            );
        }
        assert_eq!(relative(ROOT, "docs/a.md#Build / Test").unwrap(), None);
        assert_eq!(
            absolute_target(ROOT, "C:/shop/src/cart.ts#Cart.total"),
            Some(("C:/shop/src/cart.ts".to_string(), "#Cart.total".to_string()))
        );
    }
}
