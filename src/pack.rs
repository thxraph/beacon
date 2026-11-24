//! `beacon pack`: the module list, a module's pack, a module's interface card, task packs, and
//! hand-written contract cards. See docs/architecture.md, "Packs and cards".

use crate::git::{Checkout, Reader, SharedReader};
use crate::impact;
use crate::imports::Imports;
use crate::locate::file_text;
use crate::modules::{MANIFEST, Module, parse_ts, read_manifest};
use crate::note::{self, Note};
use crate::pointer;
use crate::profile::{Adapter, Repo};
use crate::report::n;
use crate::state::State;
use crate::store::{self, File, Store, StoredSymbol};
use crate::taskpack::{self, Item, TASK_BUDGET};
use anyhow::{Result, bail};
use serde::Deserialize;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

/// The budget of the module list and of a pack when the profile gives none.
pub const PACK_BUDGET: usize = 1500;
/// The budget of a card when the profile gives none.
pub const CARD_BUDGET: usize = 400;
/// The surface file names when the profile gives none.
const SURFACE: &str = "index.ts";
/// Characters kept of a decision in a pack.
const DECISION_CHARS: usize = 200;
/// Characters kept of a summary in the module list's first shortening step.
const SHORT_SUMMARY: usize = 60;
/// A member folder's sub-folders listed in a pack: at most this many, each holding at least
/// `SUBFOLDER_FILES` files.
const SUBFOLDERS: usize = 8;
const SUBFOLDER_FILES: usize = 3;
const CUT_MARK: &str = "… cut at the budget";

/// The daemon's `pack` request. No name: the module list. `save`, `remove`, `proposals` and
/// `approve` (with `name` as the new task pack's name) manage task packs; the MCP tool never
/// sends them.
#[derive(Debug, Default, Deserialize)]
pub struct Request {
    pub name: Option<String>,
    pub card: Option<bool>,
    pub budget: Option<usize>,
    pub save: Option<String>,
    pub note: Option<String>,
    pub items: Option<Vec<String>>,
    pub remove: Option<String>,
    pub proposals: Option<bool>,
    pub approve: Option<usize>,
    /// The largest budget, after the defaults are worked out (MCP calls; decision 0045).
    pub cap: Option<usize>,
}

/// Answers one `pack` request; task packs and a module's decisions come from `state`.
pub fn pack(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    home: &Path,
    state: &State,
    r: &Request,
) -> Result<String> {
    let budgets = repo.profile.as_ref().map(|l| &l.profile.budgets);
    let budget = |kind: Option<usize>, default: usize| {
        crate::budget::capped(r.budget.or(kind).unwrap_or(default), r.cap)
    };
    let pack_budget = budget(budgets.and_then(|b| b.pack), PACK_BUDGET);
    let card_budget = budget(budgets.and_then(|b| b.card), CARD_BUDGET);
    let task_budget = budget(budgets.and_then(|b| b.task), TASK_BUDGET);
    let cards = cards_dir(home, repo);
    let mut ctx = Ctx::new(store, checkout, repo)?;
    let now = note::now();
    let note = r.note.as_deref();
    if let Some(name) = &r.save {
        let items = r
            .items
            .iter()
            .flatten()
            .map(|i| Item::parse(i))
            .collect::<Result<Vec<_>>>()?;
        return taskpack::save(state, checkout, &ctx.view(), name, note, &items, now);
    }
    if let Some(name) = &r.remove {
        return taskpack::remove(state, checkout, name);
    }
    if r.proposals.unwrap_or(false) {
        let view = ctx.view();
        let found = taskpack::proposals(state, checkout, &view, now)?;
        return Ok(taskpack::render_proposals(&view, found.as_deref()));
    }
    if let Some(n) = r.approve {
        let Some(name) = &r.name else {
            bail!("approving a proposal needs the task pack's name");
        };
        return taskpack::approve(state, checkout, &ctx.view(), n, name, note, now);
    }
    let Some(name) = r.name.as_deref() else {
        let tasks = taskpack::names(state, checkout)?;
        // A card named like a module or a task pack is never served, so not listed.
        let mut contract = contract_cards(cards.as_deref());
        contract.retain(|c| !repo.modules.iter().any(|m| &m.name == c) && !tasks.contains(c));
        return list(&ctx, &tasks, &contract, pack_budget);
    };
    let serve = |ctx: &mut Ctx, m: &Module| {
        if r.card.unwrap_or(false) {
            card(ctx, m, card_budget)
        } else {
            let decisions = note::module_decisions(state, checkout, &m.name)?;
            module_pack(ctx, m, &decisions, pack_budget)
        }
    };
    if let Some(m) = repo.modules.iter().find(|m| m.name == name) {
        return serve(&mut ctx, m);
    }
    if let Some(task) = taskpack::get(state, checkout, name)? {
        return taskpack::serve(&ctx.view(), &task, task_budget);
    }
    if let Some(text) = contract_card(cards.as_deref(), name) {
        return Ok(cut_text(&text, card_budget));
    }
    // A module folder or a close name gets that module, saying so (decision 0045).
    let near = crate::modules::folder(name)
        .and_then(|dir| crate::modules::with_folder(&repo.modules, &dir))
        .or_else(|| crate::modules::close(&repo.modules, name));
    if let Some(m) = near {
        let answer = serve(&mut ctx, m)?;
        return Ok(format!(
            "no module named {name}; answered for the module {}\n{answer}",
            m.name
        ));
    }
    if repo.modules.is_empty() {
        return Err(repo.no_modules());
    }
    bail!("no module named {name}; run beacon pack for the list")
}

/// The view a pack is built from.
struct Ctx<'a> {
    store: &'a Store,
    checkout: &'a Checkout,
    repo: &'a Repo,
    files: Vec<File>,
    by_path: HashMap<String, usize>,
    reader: Option<Reader>,
}

impl<'a> Ctx<'a> {
    fn new(store: &'a Store, checkout: &'a Checkout, repo: &'a Repo) -> Result<Ctx<'a>> {
        let files = store::files(store, crate::locate::worktree(store, checkout)?)?;
        let by_path = files
            .iter()
            .enumerate()
            .map(|(i, f)| (f.path.clone(), i))
            .collect();
        Ok(Ctx {
            store,
            checkout,
            repo,
            files,
            by_path,
            reader: None,
        })
    }

    fn view(&self) -> taskpack::View<'_> {
        taskpack::View::new(self.store, self.repo, &self.files)
    }

    fn text(&mut self, file: usize) -> Result<Option<String>> {
        if self.reader.is_none() {
            self.reader = Some(SharedReader::open(self.checkout)?.reader());
        }
        file_text(
            self.reader.as_ref().expect("opened above"),
            &self.files[file],
        )
    }

    /// Indexes of the module's files of the view.
    fn module_files(&self, m: &Module) -> Vec<usize> {
        (0..self.files.len())
            .filter(|&i| {
                self.repo
                    .module_of(&self.files[i].path)
                    .is_some_and(|o| o.name == m.name)
            })
            .collect()
    }

    /// The module's surface files: each configured name directly inside each member folder.
    fn surface_files(&self, m: &Module) -> Vec<usize> {
        let mut out = Vec::new();
        for dir in m.members.iter().filter(|d| d.ends_with('/')) {
            for name in surface_names(self.repo) {
                let path = format!("{dir}{name}");
                if let Some(&i) = self.by_path.get(&path)
                    && !self.repo.never_indexed(&path)
                {
                    out.push(i);
                }
            }
        }
        out
    }

    /// The file a relative specifier written in the file `from` resolves to, by `impact`'s
    /// rules (workspace package names are not followed).
    fn resolve(&self, paths: &HashSet<&str>, from: &str, spec: &str) -> Option<usize> {
        if !(spec.starts_with("./") || spec.starts_with("../")) {
            return None;
        }
        let packages = HashMap::new();
        let hit = impact::resolve(from, spec, paths, &packages, &mut String::new())?;
        (!self.repo.never_indexed(hit)).then(|| self.by_path[hit])
    }

    /// A blob's exported top-level symbols, in line order.
    fn exported(&self, file: usize) -> Result<Vec<StoredSymbol>> {
        let mut symbols = store::symbols_of(self.store, self.files[file].blob_id)?;
        symbols.retain(|s| s.exported && s.parent.is_none());
        Ok(symbols)
    }

    fn pointer(&self, file: usize, s: &StoredSymbol) -> String {
        let f = &self.files[file];
        let body = pointer::symbol_body(
            &shorten(&s.signature, SIGNATURE_CHARS),
            &s.name,
            s.parent.as_deref(),
            s.doc.as_deref().map(|d| shorten(d, DOC_CHARS)).as_deref(),
        );
        pointer::format(&f.path, s.start, s.end, &body, &f.hash)
    }
}

/// The profile's `[modules] surface`, or `index.ts`.
fn surface_names(repo: &Repo) -> Vec<String> {
    repo.profile
        .as_ref()
        .and_then(|l| l.profile.modules.surface.clone())
        .unwrap_or_else(|| vec![SURFACE.to_string()])
}

/// Whether `pack` has anything to serve in the worktree: a module, a task pack or a contract
/// card; without one every call fails. The MCP process leaves the tool out then (decision 0010).
pub fn offered(state: &State, checkout: &Checkout, repo: &Repo, home: &Path) -> Result<bool> {
    Ok(!repo.modules.is_empty()
        || !taskpack::names(state, checkout)?.is_empty()
        || !contract_cards(cards_dir(home, repo).as_deref()).is_empty())
}

/// `<home>/cards/<profile file stem>`, when there is a profile.
fn cards_dir(home: &Path, repo: &Repo) -> Option<PathBuf> {
    let stem = repo.profile.as_ref()?.file.file_stem()?.to_owned();
    Some(home.join("cards").join(stem))
}

/// The names of the contract cards, sorted: the stems of the `.md` files (that extension
/// exactly) whose stem is a plain name.
fn contract_cards(dir: Option<&Path>) -> Vec<String> {
    let Some(Ok(entries)) = dir.map(std::fs::read_dir) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "md") && p.is_file())
        .filter_map(|p| Some(p.file_stem()?.to_str()?.to_string()))
        .filter(|n| taskpack::plain(n))
        .collect();
    names.sort();
    names
}

/// The contract card's text, if `contract_cards` names it.
fn contract_card(dir: Option<&Path>, name: &str) -> Option<String> {
    if !contract_cards(dir).iter().any(|n| n == name) {
        return None;
    }
    let text = std::fs::read_to_string(dir?.join(format!("{name}.md"))).ok()?;
    Some(text.trim_end().to_string())
}

/// `text` if it fits `budget`, else the lines that fit and a last line saying it was cut.
fn cut_text(text: &str, budget: usize) -> String {
    let max = budget * 4;
    if text.len() <= max {
        return text.to_string();
    }
    let room = max.saturating_sub(CUT_MARK.len() + 1);
    let mut out = String::new();
    for line in text.lines() {
        let len = if out.is_empty() { 0 } else { 1 } + line.len();
        if out.len() + len > room {
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(line);
    }
    if out.is_empty() {
        let mut end = room.min(text.len());
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        out.push_str(&text[..end]);
        out.push('\n');
    } else {
        out.push('\n');
    }
    out.push_str(CUT_MARK);
    out
}

/// A card line shows at most this much of a signature and of a doc line, so that a card
/// holds more symbols; `read` gives the whole symbol.
const SIGNATURE_CHARS: usize = 100;
const DOC_CHARS: usize = 60;

/// At most `chars` characters, the last one `…` when cut, on one line.
fn shorten(text: &str, chars: usize) -> String {
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= chars {
        return text;
    }
    let mut out: String = text.chars().take(chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// `<word> <name> (<kind>)  # <summary>`, empty parts left out.
fn title(word: &str, m: &Module) -> String {
    let mut out = format!("{word} {}", m.name);
    if let Some(k) = &m.kind {
        out.push_str(&format!(" ({k})"));
    }
    if let Some(s) = &m.summary {
        out.push_str(&format!("  # {s}"));
    }
    out
}

// --- The module list ---

/// One line per module, always every module: when the lines do not fit the budget, summaries
/// are cut to 60 characters, then left out, then `requires` and `uses` are left out. Last lines
/// name the task packs and the contract cards. A repo without modules lists only those.
fn list(ctx: &Ctx, tasks: &[String], cards: &[String], budget: usize) -> Result<String> {
    let repo = ctx.repo;
    if repo.modules.is_empty() && tasks.is_empty() {
        return Err(repo.no_modules());
    }
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for f in &ctx.files {
        if let Some(m) = repo.module_of(&f.path) {
            *counts.entry(m.name.as_str()).or_default() += 1;
        }
    }
    let render = |step: u8| {
        let mut lines: Vec<String> = repo
            .modules
            .iter()
            .map(|m| {
                let mut parts = vec![m.name.clone()];
                parts.extend(m.kind.clone());
                if step < 3 && !m.requires.is_empty() {
                    parts.push(format!("requires: {}", m.requires.join(", ")));
                }
                if step < 3 && !m.uses.is_empty() {
                    parts.push(format!("uses: {}", m.uses.join(", ")));
                }
                let count = counts.get(m.name.as_str()).copied().unwrap_or(0);
                parts.push(format!("{count} files"));
                let mut line = parts.join("  ");
                match (&m.summary, step) {
                    (Some(s), 0) => line.push_str(&format!("  # {s}")),
                    (Some(s), 1) => line.push_str(&format!("  # {}", shorten(s, SHORT_SUMMARY))),
                    _ => {}
                }
                line
            })
            .collect();
        if !tasks.is_empty() {
            lines.push(format!("task packs: {}", tasks.join(", ")));
        }
        if !cards.is_empty() {
            lines.push(format!("contract cards: {}", cards.join(", ")));
        }
        lines.join("\n")
    };
    let mut out = String::new();
    for step in 0..4 {
        out = render(step);
        if out.len() <= budget * 4 {
            break;
        }
    }
    Ok(out)
}

// --- Cards ---

/// One exported symbol of a module's surface.
struct Entry {
    /// 0 functions, classes and structs, 1 types, interfaces and traits, 2 the rest.
    group: u8,
    /// Its full pointer line.
    line: String,
    /// The file it is defined in (after following a re-export) and its name.
    file: usize,
    name: String,
}

/// The module's exported symbols in surface-file order, or `None` without a surface file.
fn surface(ctx: &mut Ctx, m: &Module) -> Result<Option<Vec<Entry>>> {
    let files = ctx.surface_files(m);
    if files.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for file in files {
        // (line in the surface file, order within it, the symbol's file, the symbol)
        let mut found: Vec<(usize, usize, usize, StoredSymbol)> = ctx
            .exported(file)?
            .into_iter()
            .map(|s| (s.start, 0, file, s))
            .collect();
        if let Some(text) = ctx.text(file)? {
            let paths: HashSet<&str> = ctx.files.iter().map(|f| f.path.as_str()).collect();
            let path = &ctx.files[file].path;
            for (line, spec, names) in re_exports(path, &text) {
                let Some(target) = ctx.resolve(&paths, path, &spec) else {
                    continue;
                };
                let symbols = ctx.exported(target)?;
                // `default` is the target's `export default` symbol, whatever its name.
                let named = |s: &StoredSymbol, n: &str| match n {
                    "default" => s.signature.starts_with("export default"),
                    n => s.name == n,
                };
                let picked: Vec<StoredSymbol> = match names {
                    None => symbols,
                    Some(names) => names
                        .iter()
                        .filter_map(|n| symbols.iter().find(|s| named(s, n)).cloned())
                        .collect(),
                };
                for (i, s) in picked.into_iter().enumerate() {
                    found.push((line, i + 1, target, s));
                }
            }
        }
        found.sort_by_key(|(line, order, _, _)| (*line, *order));
        for (_, _, f, s) in found {
            if !seen.insert((f, s.start)) {
                continue;
            }
            let group = match s.kind.as_str() {
                "function" | "class" | "struct" => 0,
                "interface" | "type" | "enum" | "trait" => 1,
                _ => 2,
            };
            out.push(Entry {
                group,
                line: ctx.pointer(f, &s),
                file: f,
                name: s.name.clone(),
            });
        }
    }
    Ok(Some(out))
}

/// The surface file's re-export statements with a source: (line, specifier, the names given,
/// or `None` for `export *`).
fn re_exports(path: &str, text: &str) -> Vec<(usize, String, Option<Vec<String>>)> {
    let src = text.as_bytes();
    let Some(tree) = parse_ts(path, text) else {
        return Vec::new();
    };
    let unquote = |node: tree_sitter::Node| {
        crate::modules::string(node, src)
            .unwrap_or_else(|| String::from_utf8_lossy(&src[node.byte_range()]).into_owned())
    };
    let root = tree.root_node();
    let mut out = Vec::new();
    let mut cursor = root.walk();
    for stmt in root.named_children(&mut cursor) {
        if stmt.kind() != "export_statement" {
            continue;
        }
        let Some(source) = stmt.child_by_field_name("source") else {
            continue;
        };
        let mut c = stmt.walk();
        let clause = stmt
            .named_children(&mut c)
            .find(|n| n.kind() == "export_clause");
        let names = clause.map(|clause| {
            let mut c = clause.walk();
            clause
                .named_children(&mut c)
                .filter(|s| s.kind() == "export_specifier")
                .filter_map(|s| s.child_by_field_name("name").map(unquote))
                .collect()
        });
        out.push((stmt.start_position().row + 1, unquote(source), names));
    }
    out
}

/// The slot names the module's manifests declare (manifest adapter only).
fn slots(ctx: &mut Ctx, m: &Module) -> Result<Vec<String>> {
    let Some(loaded) = ctx.repo.profile.as_ref() else {
        return Ok(Vec::new());
    };
    if loaded.profile.modules.adapter != Some(Adapter::Manifest) {
        return Ok(Vec::new());
    }
    let manifest = loaded
        .profile
        .modules
        .manifest
        .clone()
        .unwrap_or_else(|| MANIFEST.to_string());
    let mut out: Vec<String> = Vec::new();
    for dir in m.members.iter().filter(|d| d.ends_with('/')) {
        let path = format!("{dir}{manifest}");
        let Some(&file) = ctx.by_path.get(&path) else {
            continue;
        };
        if ctx.repo.never_indexed(&path) {
            continue;
        }
        if let Some(text) = ctx.text(file)? {
            for s in read_manifest(&path, &text).slots {
                if !out.contains(&s) {
                    out.push(s);
                }
            }
        }
    }
    Ok(out)
}

/// The surface's lines within `room` bytes, each costing its length plus a newline, and how
/// many symbols were left out. A full pointer line per symbol when they all fit; else the
/// compact form, one line per defining file (in the order the files first appear) listing its
/// symbols' names, functions and classes first, then types, then the rest. When even that does
/// not fit, names are cut from the end and `mark(left out, whole)` (plus its newline) is
/// reserved, `whole` being the bytes of the whole compact form.
fn fit(
    files: &[File],
    entries: &[Entry],
    room: usize,
    mark: &dyn Fn(usize, usize) -> String,
) -> Surface {
    let total: usize = entries.iter().map(|e| e.line.len() + 1).sum();
    if total <= room {
        return Surface {
            lines: entries.iter().map(|e| e.line.clone()).collect(),
            left: 0,
            whole: total,
        };
    }
    // Each name once per file: `export const User` and `export type User` are one name.
    let mut by_file: Vec<(usize, Vec<&Entry>)> = Vec::new();
    for e in entries {
        match by_file.iter_mut().find(|(f, _)| *f == e.file) {
            Some((_, names)) if names.iter().any(|n| n.name == e.name) => {}
            Some((_, names)) => names.push(e),
            None => by_file.push((e.file, vec![e])),
        }
    }
    let count: usize = by_file.iter().map(|(_, names)| names.len()).sum();
    for (_, names) in &mut by_file {
        names.sort_by_key(|e| e.group);
    }
    // The names that fit in `room`, file by file, stopping at the first that does not.
    let compact = |room: usize| {
        let mut lines = Vec::new();
        let mut used = 0;
        let mut shown = 0;
        'files: for (file, names) in &by_file {
            let f = &files[*file];
            let mut line = format!("{}  [{}]: ", f.path, &pointer::hex(&f.hash)[..7]);
            let mut first = true;
            for e in names {
                let cost = if first {
                    line.len() + e.name.len() + 1
                } else {
                    2 + e.name.len()
                };
                if used + cost > room {
                    if !first {
                        lines.push(line);
                    }
                    break 'files;
                }
                if !first {
                    line.push_str(", ");
                }
                line.push_str(&e.name);
                used += cost;
                shown += 1;
                first = false;
            }
            lines.push(line);
        }
        (lines, shown, used)
    };
    let (lines, shown, whole) = compact(room);
    if shown == count {
        return Surface {
            lines,
            left: 0,
            whole,
        };
    }
    let whole = compact(usize::MAX).2;
    // The mark with the most digits it can have.
    let (lines, shown, _) = compact(room.saturating_sub(mark(count, whole).len() + 1));
    Surface {
        lines,
        left: count - shown,
        whole,
    }
}

/// The lines `fit` chose, how many symbols they leave out, and the bytes of the form they were
/// taken from, uncut (each line with its newline).
struct Surface {
    lines: Vec<String>,
    left: usize,
    whole: usize,
}

/// The last line of a compact card.
const OPEN_ONE: &str = "open one with: read <path> <name>";

/// `beacon pack <module> --card`.
fn card(ctx: &mut Ctx, m: &Module, budget: usize) -> Result<String> {
    let Some(entries) = surface(ctx, m)? else {
        return Ok(format!(
            "card {}: no public surface file ({})",
            m.name,
            surface_names(ctx.repo).join(", ")
        ));
    };
    let head = title("card", m);
    let slots = slots(ctx, m)?;
    let mut tail: Vec<String> = Vec::new();
    if !slots.is_empty() {
        tail.push(format!("slots: {}", slots.join(", ")));
    }
    // The tail of a compact card that shows everything.
    let whole_tail: Vec<String> = tail.iter().cloned().chain([OPEN_ONE.to_string()]).collect();
    let max = budget * 4;
    let len = |tail: &[String]| head.len() + tail.iter().map(|t| t.len() + 1).sum::<usize>();
    if len(&tail) > max {
        tail.clear();
    }
    let full: usize = entries.iter().map(|e| e.line.len() + 1).sum();
    if len(&tail) + full > max {
        // The compact form names symbols without their lines; say how to open one.
        tail.push(OPEN_ONE.to_string());
        if len(&tail) > max {
            tail.pop();
        }
    }
    let room = max.saturating_sub(len(&tail));
    // With the budget at which the whole compact card fits, rounded up to the next 50.
    let around = len(&whole_tail);
    let mark = |left: usize, whole: usize| {
        let all = (around + whole).div_ceil(4).div_ceil(50) * 50;
        format!("… {left} more left out (budget {budget}; all fit in {all})")
    };
    let surface = fit(&ctx.files, &entries, room, &mark);
    let mut out = vec![head];
    out.extend(surface.lines);
    if surface.left > 0 {
        out.push(mark(surface.left, surface.whole));
    }
    out.extend(tail);
    Ok(out.join("\n"))
}

// --- Module packs ---

/// `files:`: each member folder's code, test and docs files and lines, with its biggest direct
/// sub-folders.
fn files_section(ctx: &Ctx, m: &Module, mine: &[usize]) -> Option<String> {
    let folders: Vec<&String> = m.members.iter().filter(|d| d.ends_with('/')).collect();
    // Per folder: files, lines, and per direct sub-folder files and lines.
    type Counts<'a> = (usize, usize, BTreeMap<&'a str, (usize, usize)>);
    let mut counts: Vec<Counts> = vec![(0, 0, BTreeMap::new()); folders.len()];
    for &i in mine {
        let f = &ctx.files[i];
        if !matches!(f.kind.as_str(), "code" | "test" | "docs") {
            continue;
        }
        let Some((k, dir)) = folders
            .iter()
            .enumerate()
            .filter(|(_, d)| f.path.starts_with(d.as_str()))
            .max_by_key(|(_, d)| d.len())
        else {
            continue;
        };
        let c = &mut counts[k];
        c.0 += 1;
        c.1 += f.lines;
        if let Some((sub, _)) = f.path[dir.len()..].split_once('/') {
            let s = c.2.entry(sub).or_default();
            s.0 += 1;
            s.1 += f.lines;
        }
    }
    let total_files: usize = counts.iter().map(|c| c.0).sum();
    if total_files == 0 {
        return None;
    }
    let total_lines: usize = counts.iter().map(|c| c.1).sum();
    let mut out = format!(
        "files: {} files, {} lines",
        n(total_files as u64),
        n(total_lines as u64)
    );
    for (dir, (files, lines, subs)) in folders.iter().zip(counts) {
        if files == 0 {
            continue;
        }
        out.push_str(&format!(
            "\n  {dir}  {} files, {} lines",
            n(files as u64),
            n(lines as u64)
        ));
        let mut subs: Vec<(&str, (usize, usize))> = subs
            .into_iter()
            .filter(|(_, (f, _))| *f >= SUBFOLDER_FILES)
            .collect();
        subs.sort_by(|a, b| (b.1.0, b.1.1).cmp(&(a.1.0, a.1.1)).then(a.0.cmp(b.0)));
        for (sub, (f, l)) in subs.into_iter().take(SUBFOLDERS) {
            out.push_str(&format!(
                "\n    {sub}/  {} files, {} lines",
                n(f as u64),
                n(l as u64)
            ));
        }
    }
    Some(out)
}

/// `needs:`: each module named in `requires` and `uses`, with its kind and summary.
fn needs_section(ctx: &Ctx, m: &Module) -> Option<String> {
    let mut names: Vec<&String> = Vec::new();
    for name in m.requires.iter().chain(&m.uses) {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return None;
    }
    let mut out = "needs:".to_string();
    for name in names {
        out.push_str(&format!("\n  {name}"));
        let Some(other) = ctx.repo.modules.iter().find(|o| &o.name == name) else {
            continue;
        };
        if let Some(k) = &other.kind {
            out.push_str(&format!("  {k}"));
        }
        if let Some(s) = &other.summary {
            out.push_str(&format!("  # {s}"));
        }
        if !ctx.surface_files(other).is_empty() {
            out.push_str(&format!("  (pack {name} --card)"));
        }
    }
    Some(out)
}

/// `tests:`: the module's test files by member folder, single-file members by their folder,
/// and the profile's test command over those folders (Rust's tests as `impact` runs them).
fn tests_section(ctx: &Ctx, m: &Module, mine: &[usize]) -> Option<String> {
    let folders: Vec<&String> = m.members.iter().filter(|d| d.ends_with('/')).collect();
    let mut in_folders = vec![0; folders.len()];
    let mut elsewhere: BTreeMap<&str, usize> = BTreeMap::new();
    // Rust test files by path, and the groups holding other tests with their languages (fifth
    // audit V8, sixth audit H2).
    let mut rust: Vec<&str> = Vec::new();
    let mut others: HashSet<(&str, Option<Imports>)> = HashSet::new();
    let mut total = 0;
    for &i in mine {
        let f = &ctx.files[i];
        if f.kind != "test" {
            continue;
        }
        total += 1;
        let group = match folders
            .iter()
            .enumerate()
            .filter(|(_, d)| f.path.starts_with(d.as_str()))
            .max_by_key(|(_, d)| d.len())
        {
            Some((k, d)) => {
                in_folders[k] += 1;
                d.as_str()
            }
            None => {
                let dir = &f.path[..f.path.rfind('/').map_or(0, |i| i + 1)];
                *elsewhere.entry(dir).or_default() += 1;
                dir
            }
        };
        match crate::imports::of(&f.path) {
            Some(Imports::Rust) => rust.push(&f.path),
            lang => {
                others.insert((group, lang));
            }
        }
    }
    if total == 0 {
        return None;
    }
    let groups: Vec<(&str, usize)> = folders
        .iter()
        .map(|d| d.as_str())
        .zip(in_folders)
        .filter(|(_, c)| *c > 0)
        .chain(elsewhere)
        .collect();
    let mut out = format!("tests: {} files", n(total as u64));
    for (dir, count) in &groups {
        let shown = if dir.is_empty() { "./" } else { dir };
        out.push_str(&format!("\n  {shown}  {} files", n(*count as u64)));
    }
    let command = ctx
        .repo
        .profile
        .as_ref()
        .and_then(|l| l.profile.tests.command.as_deref());
    if let Some(command) = command {
        // The folders of the tests that are not Rust's, once per language of their tests, then
        // the Rust test files, which Cargo takes as `--test <name>` or a module filter, never as
        // a folder (`impact::run_lines`).
        let mut tests: Vec<(&str, Option<Imports>)> = Vec::new();
        for (d, _) in &groups {
            let shown = match d.trim_end_matches('/') {
                "" => ".",
                d => d,
            };
            for lang in [
                None,
                Some(Imports::TypeScript),
                Some(Imports::Python),
                Some(Imports::Php),
            ] {
                if others.contains(&(*d, lang)) {
                    tests.push((shown, lang));
                }
            }
        }
        tests.extend(rust.into_iter().map(|p| (p, Some(Imports::Rust))));
        for line in impact::run_lines(ctx.checkout, command, &tests, &ctx.files) {
            out.push_str(&format!("\n  {line}"));
        }
    }
    Some(out)
}

/// `decisions:`: the module's decision notes, newest first, within `room` bytes: all of them,
/// or the newest that fit and a line `… N more`; `None` when not one fits.
fn decisions_section(decisions: &[Note], room: usize) -> Option<String> {
    let lines: Vec<String> = decisions
        .iter()
        .map(|d| format!("\n  - {} (#{})", shorten(&d.text, DECISION_CHARS), d.id))
        .collect();
    (1..=lines.len()).rev().find_map(|k| {
        let mut out = format!("decisions:{}", lines[..k].concat());
        if k < lines.len() {
            out.push_str(&format!("\n  … {} more", lines.len() - k));
        }
        (out.len() <= room).then_some(out)
    })
}

/// `beacon pack <module>`: the title, `requires` and `uses` lines, then the sections `files`,
/// `surface`, `needs`, `tests` and `decisions`, those with nothing to say left out. The surface
/// gets up to half of what the other sections leave of the budget; when they do not fit,
/// sections are left out from the bottom and a last line says so.
fn module_pack(ctx: &mut Ctx, m: &Module, decisions: &[Note], budget: usize) -> Result<String> {
    let mut head = title("module", m);
    if !m.requires.is_empty() {
        head.push_str(&format!("\nrequires: {}", m.requires.join(", ")));
    }
    if !m.uses.is_empty() {
        head.push_str(&format!("\nuses: {}", m.uses.join(", ")));
    }
    let mine = ctx.module_files(m);
    let entries = surface(ctx, m)?.filter(|e| !e.is_empty());
    let more = |left: usize| format!("… {left} more (pack {} --card)", m.name);
    // The smallest surface section: its heading and the line saying how many are left out.
    let surface_min = entries
        .as_ref()
        .map(|e| "\n\nsurface:".len() + 1 + more(e.len()).len());
    // In order; `None` for the surface, which is rendered once the room for it is known.
    let mut sections: Vec<Option<String>> = vec![
        files_section(ctx, m, &mine),
        None,
        needs_section(ctx, m),
        tests_section(ctx, m, &mine),
        decisions_section(decisions, usize::MAX),
    ];
    let present: Vec<bool> = sections
        .iter()
        .enumerate()
        .map(|(i, s)| {
            if i == 1 {
                entries.is_some()
            } else {
                s.is_some()
            }
        })
        .collect();
    let mut kept = present.clone();
    let max = budget * 4;
    let mut surface_room = 0;
    loop {
        let cut = kept != present;
        let mut used = head.len() + if cut { 1 + CUT_MARK.len() } else { 0 };
        for (i, s) in sections.iter().enumerate() {
            if kept[i] {
                used += match s {
                    Some(s) => 2 + s.len(),
                    None => surface_min.unwrap_or(0),
                };
            }
        }
        if used <= max {
            if kept[1] {
                surface_room = surface_min.unwrap_or(0) + (max - used) / 2;
            }
            break;
        }
        match (0..kept.len()).rev().find(|&i| kept[i]) {
            // The decisions, last, give up their oldest before going whole.
            Some(4) => {
                let len = sections[4].as_ref().map_or(0, |s| s.len());
                let room = (max + len).saturating_sub(used);
                match decisions_section(decisions, room) {
                    Some(s) if s.len() < len => sections[4] = Some(s),
                    _ => kept[4] = false,
                }
            }
            Some(i) => kept[i] = false,
            None => break,
        }
    }
    let mut out = head;
    for (i, s) in sections.iter().enumerate() {
        if !kept[i] {
            continue;
        }
        out.push_str("\n\n");
        match s {
            Some(s) => out.push_str(s),
            None => {
                let entries = entries.as_deref().unwrap_or_default();
                let room = surface_room.saturating_sub("\n\nsurface:".len());
                let surface = fit(&ctx.files, entries, room, &|left, _| more(left));
                out.push_str("surface:");
                for l in surface.lines {
                    out.push('\n');
                    out.push_str(&l);
                }
                if surface.left > 0 {
                    out.push('\n');
                    out.push_str(&more(surface.left));
                }
            }
        }
    }
    if kept != present {
        out.push('\n');
        out.push_str(CUT_MARK);
    }
    Ok(out)
}
