//! `graph.board`: one level of the card map (decision 0080). The repo's modules (or its
//! folders), one module's or folder's files in groups, or one file's top-level symbols, as cards
//! in the middle, with what imports into them (`used_by`) and what they import (`uses`) as pills
//! on either side, the links between them, and what changed against `HEAD`. Everything comes
//! from the worktree's import graph, symbol graph and index; the part that does not depend on
//! `HEAD` is kept per level in `ops::Graphs`, and what changed is worked out on every request
//! and laid over it. See docs/architecture.md#the-graph-methods and docs/ui.md#board.

use crate::describe;
use crate::git::{self, Checkout, SharedReader};
use crate::graph::{is_code, symbol_target};
use crate::impact::{Graph, label};
use crate::note::{Kind, Note};
use crate::ops::Graphs;
use crate::profile::Repo;
use crate::store::{self, File, Store};
use crate::symgraph::SymbolGraph;
use anyhow::{Result, bail};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

/// Most files a level shows as one card each before it groups them by folder.
const GROUP_AT: usize = 24;
/// Most cards in the middle, the `N more` card included.
const MAX_CARDS: usize = 60;
/// Most pills on each side.
const MAX_PILLS: usize = 12;
/// Levels kept per worktree view; past that the kept ones are dropped.
const KEEP: usize = 64;
/// Longest description, in characters.
const TEXT: usize = 160;
/// Symbols on a card's front door.
const FRONT: usize = 3;
/// Most folded cards the `N more` card lists.
const MAX_FOLDED: usize = 1_000;
/// No card or pill there.
const NONE: u32 = u32::MAX;
/// Most test files a file card lists.
const MAX_TESTS: usize = 20;
/// Note lines a card carries.
const NOTE_LINES: usize = 5;
/// Repos and branches whose notes are kept; past that the kept ones are dropped.
const KEEP_NOTES: usize = 64;
/// Times a file was missed (the misses report's `count`) before a card marks it (decision 0081).
const MISSED_AT: u64 = 2;

/// The levels answered for one worktree view, by level, without what changed against `HEAD`;
/// and the tests `impact` names for each code file of the view, worked out once for all of them.
#[derive(Default)]
pub(crate) struct Kept {
    levels: Mutex<HashMap<String, Arc<Level>>>,
    /// By import graph path index, the path indexes of the file's tests (decision 0080, 9.5).
    tests: OnceLock<Vec<Vec<u32>>>,
}

impl Kept {
    fn get(&self, key: &str) -> Option<Arc<Level>> {
        self.levels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(key)
            .cloned()
    }

    fn put(&self, key: String, level: Arc<Level>) {
        let mut kept = self.levels.lock().unwrap_or_else(|e| e.into_inner());
        if kept.len() >= KEEP {
            kept.clear();
        }
        kept.insert(key, level);
    }

    /// How many levels are kept.
    #[cfg(test)]
    fn len(&self) -> usize {
        self.levels.lock().unwrap_or_else(|e| e.into_inner()).len()
    }
}

/// The notes read for the board, per Beacon home, repo and branch, with the stamp
/// (`note::stamp`) they were read at.
type KeptNotes = HashMap<(PathBuf, String, String), ((i64, i64), Arc<Vec<Note>>)>;
static NOTES: LazyLock<Mutex<KeptNotes>> = LazyLock::new(Default::default);

/// One level's answer as kept, and what each of its cards covers, to count what changed.
pub(crate) struct Level {
    answer: Value,
    scope: Cover,
    covers: Vec<Cover>,
}

/// What a level or a card stands for.
#[derive(Clone, Debug)]
enum Cover {
    /// The whole view.
    All,
    /// A module's files.
    Module(String),
    /// The files of a module (none: of no module) under `prefix` (empty, or ending with `/`);
    /// with `direct`, only those right in it.
    Folder {
        module: Option<String>,
        prefix: String,
        direct: bool,
    },
    File(String),
    /// A symbol of the file level, with its members.
    Symbol {
        name: String,
        parent: Option<String>,
        start: usize,
        end: usize,
    },
    /// The cards folded into `N more`.
    Many(Vec<Cover>),
}

impl Cover {
    /// Whether the file `path` of the module `module` is under it.
    fn holds(&self, path: &str, module: Option<&str>) -> bool {
        match self {
            Cover::All => true,
            Cover::Module(m) => module == Some(m.as_str()),
            Cover::Folder {
                module: m,
                prefix,
                direct,
            } => {
                module == m.as_deref()
                    && path.starts_with(prefix.as_str())
                    && !(*direct && path[prefix.len()..].contains('/'))
            }
            Cover::File(p) => p == path,
            Cover::Symbol { .. } => false,
            Cover::Many(list) => list.iter().any(|c| c.holds(path, module)),
        }
    }

    /// The level's key among the kept ones.
    fn key(&self) -> String {
        format!("{self:?}")
    }
}

/// `graph.board {module?, folder?, direct?, file?, session?}`: the level the parameters name
/// (none: the repo), kept per level, with what changed against `HEAD`, the notes of
/// `<home>/state.db` and what sessions did (`lay_activity`; `session` narrows it) laid over it.
/// `activity: false`, which `ui` sets for a LAN peer (audit 48 WO-3), leaves what sessions did
/// out without reading it.
pub(crate) fn answer(
    store: &Store,
    checkout: &Checkout,
    repo: &Repo,
    graphs: &Graphs,
    sg: &SymbolGraph,
    home: &Path,
    params: &Value,
) -> Result<Value> {
    let scope = scope(repo, params)?;
    let view = store::files_shared(store, crate::locate::worktree(store, checkout)?)?;
    let key = scope.key();
    let mut lap = crate::trace::Lap::start();
    // The descriptions' reader, opened on first need while a level is worked out.
    let reader = std::cell::OnceCell::new();
    let level = match graphs.board.get(&key) {
        Some(level) => level,
        None => {
            let tests = match graphs.board.tests.get() {
                Some(t) => t,
                None => {
                    let t = tests_by_path(&view, &graphs.import, sg);
                    lap.lap("board_tests");
                    graphs.board.tests.get_or_init(|| t)
                }
            };
            let cx = Cx::new(checkout, repo, &graphs.import, sg, &view, tests, &reader);
            let level = Arc::new(cx.level(scope)?);
            graphs.board.put(key, level.clone());
            lap.lap("board");
            level
        }
    };
    let mut answer = with_changes(checkout, repo, &view, &level)?;
    lap.lap("board_changed");
    // A note that cannot be read leaves the badges off, not the board.
    if let Ok(notes) = kept_notes(home, checkout) {
        lay_notes(&mut answer, &level, repo, &notes, crate::note::now());
    }
    lap.lap("board_notes");
    if params["activity"] != json!(false) {
        lay_activity(
            &mut answer,
            &level,
            repo,
            checkout,
            &view,
            home,
            params["session"].as_str(),
        );
        lap.lap("board_activity");
    }
    Ok(answer)
}

/// What sessions did, laid on each card (decision 0081): `heat` `{reads, edits, step}`, the
/// read and edit rows of the hooks' log under the card in the last `HEAT_DAYS` days (only
/// `session`'s when given); `missed` `{files, count, best_rank}`, the files under it that the
/// newest misses report counts at least `MISSED_AT` times, their counts summed and the best
/// rank (null: never ranked); with `session`, `edited`, how many files under it the session
/// edited. Only the view's code and test files count, as for what changed (audit 48 WO-1): a
/// README, a doc or a path under a nested worktree lights no card. Null where there is none; a
/// symbol card covers no file. A touch log or report that cannot be read leaves them off, not
/// the board. `ui::strip_source` nulls all three for the LAN.
fn lay_activity(
    v: &mut Value,
    level: &Level,
    repo: &Repo,
    checkout: &Checkout,
    view: &[File],
    home: &Path,
    session: Option<&str>,
) {
    let now = crate::note::now();
    let days = crate::recent::HEAT_DAYS;
    let heat = crate::state::State::open_read_only(&home.join("state.db"))
        .ok()
        .flatten()
        .and_then(|s| crate::recent::heat(&s, home, &checkout.common_dir, days, session, now).ok())
        .unwrap_or_default();
    let missed = crate::recent::missed(home, &checkout.common_dir);
    if heat.is_empty() && missed.is_empty() {
        return;
    }
    let code: HashSet<&str> = view
        .iter()
        .filter(|f| is_code(f))
        .map(|f| f.path.as_str())
        .collect();
    let module = |p: &str| repo.module_of(p).map(|m| m.name.as_str());
    let heat: Vec<(&str, Option<&str>, [u64; 2])> = heat
        .iter()
        .filter(|(p, _)| code.contains(p.as_str()))
        .map(|(p, h)| (p.as_str(), module(p), *h))
        .collect();
    let missed: Vec<(&crate::recent::Missed, Option<&str>)> = missed
        .iter()
        .filter(|m| m.count >= MISSED_AT && code.contains(m.path.as_str()))
        .map(|m| (m, module(&m.path)))
        .collect();
    let Some(cards) = v["inside"].as_array_mut() else {
        return;
    };
    for (card, cover) in cards.iter_mut().zip(&level.covers) {
        let (mut sum, mut edited) = ([0u64; 2], 0usize);
        for (path, m, h) in &heat {
            if cover.holds(path, *m) {
                sum[0] += h[0];
                sum[1] += h[1];
                edited += usize::from(h[1] > 0);
            }
        }
        if sum[0] + sum[1] > 0 {
            let step = crate::recent::heat_step(sum[0] + sum[1]);
            card["heat"] = json!({"reads": sum[0], "edits": sum[1], "step": step});
        }
        if session.is_some() && edited > 0 {
            card["edited"] = json!(edited);
        }
        let under: Vec<&crate::recent::Missed> = missed
            .iter()
            .filter(|(m, module)| cover.holds(&m.path, *module))
            .map(|(m, _)| *m)
            .collect();
        if !under.is_empty() {
            card["missed"] = json!({
                "files": under.len(),
                "count": under.iter().map(|m| m.count).sum::<u64>(),
                "best_rank": under.iter().filter_map(|m| m.best_rank).min(),
            });
        }
    }
}

/// The tests `impact` names for each code file of the view (in path order), by import graph path
/// index: one pass over the view, kept with the worktree's graphs (decision 0080, 9.5).
fn tests_by_path(view: &[File], graph: &Graph, sg: &SymbolGraph) -> Vec<Vec<u32>> {
    let mut out = vec![Vec::new(); graph.path_count()];
    for f in view.iter().filter(|f| f.kind == "code") {
        let Some(at) = graph.path_index(&f.path) else {
            continue;
        };
        out[at] = crate::impact::file_tests(view, graph, sg, &f.path)
            .iter()
            .filter_map(|t| graph.path_index(t))
            .map(|t| t as u32)
            .collect();
    }
    out
}

/// The repo's notes for the checkout's branch (`note::for_board`), read again only when the
/// largest note id or the count of notes moved.
fn kept_notes(home: &Path, checkout: &Checkout) -> Result<Arc<Vec<Note>>> {
    let Some(state) = crate::state::State::open_read_only(&home.join("state.db"))? else {
        return Ok(Arc::default());
    };
    let stamp = crate::note::stamp(&state)?;
    let key = (
        home.to_path_buf(),
        checkout.common_dir.clone(),
        git::branch(checkout)?,
    );
    if let Some((at, notes)) = NOTES.lock().unwrap_or_else(|e| e.into_inner()).get(&key)
        && *at == stamp
    {
        return Ok(notes.clone());
    }
    let notes = Arc::new(crate::note::for_board(&state, checkout, &key.2)?);
    let mut kept = NOTES.lock().unwrap_or_else(|e| e.into_inner());
    if kept.len() >= KEEP_NOTES {
        kept.clear();
    }
    kept.insert(key, (stamp, notes.clone()));
    Ok(notes)
}

/// Each card's notes (decision 0080, 9.6): the decisions and the live dead ends one of whose
/// pointers names a path under the card, or whose module is the card's module; their counts, and
/// the first line of each (at most `NOTE_LINES`, newest first) in `doc`, which
/// `ui::strip_source` empties for the LAN. Null on a card with none.
fn lay_notes(v: &mut Value, level: &Level, repo: &Repo, notes: &[Note], now: i64) {
    let live: Vec<_> = notes
        .iter()
        .filter(|n| n.expires.is_none_or(|e| e > now))
        .map(|n| {
            let paths: Vec<(String, Option<&str>)> = n
                .pointers
                .iter()
                .map(|p| {
                    // `path`, `path:lines` or `path#symbol`.
                    let path = crate::impact::target_path(p.split('#').next().unwrap_or(p));
                    let module = repo.module_of(&path).map(|m| m.name.as_str());
                    (path, module)
                })
                .collect();
            (n, paths)
        })
        .collect();
    let Some(cards) = v["inside"].as_array_mut() else {
        return;
    };
    for (card, cover) in cards.iter_mut().zip(&level.covers) {
        let mine: Vec<&Note> = live
            .iter()
            .filter(|(n, paths)| {
                paths.iter().any(|(p, m)| cover.holds(p, *m))
                    || matches!((cover, &n.module), (Cover::Module(c), Some(m)) if c == m)
            })
            .map(|(n, _)| *n)
            .collect();
        if mine.is_empty() {
            continue;
        }
        let count = |k: Kind| mine.iter().filter(|n| n.kind == k).count();
        let lines: Vec<Value> = mine
            .iter()
            .take(NOTE_LINES)
            .map(|n| {
                let first = n.text.lines().find(|l| !l.trim().is_empty()).unwrap_or("");
                json!({"kind": n.kind.name(), "text": one_line(first)})
            })
            .collect();
        card["notes"] = json!({
            "decisions": count(Kind::Decision),
            "dead_ends": count(Kind::DeadEnd),
            "doc": lines,
        });
    }
}

/// The level the parameters name.
fn scope(repo: &Repo, params: &Value) -> Result<Cover> {
    let text = |k: &str| params[k].as_str();
    let module = text("module").filter(|m| !m.is_empty());
    if let Some(path) = text("file").filter(|p| !p.is_empty()) {
        if module.is_some() || params["folder"].is_string() {
            bail!("give either a file or a module and folder, not both");
        }
        return Ok(Cover::File(crate::impact::target_path(path)));
    }
    if let Some(m) = module {
        if repo.modules.is_empty() {
            return Err(repo.no_modules());
        }
        if !repo.modules.iter().any(|x| x.name == m) {
            let names: Vec<&str> = repo.modules.iter().map(|x| x.name.as_str()).collect();
            bail!("no module named {m}; modules: {}", names.join(", "));
        }
    }
    match text("folder") {
        Some(folder) => {
            let path = crate::pointer::normalize(folder);
            let path = path.trim_matches('/');
            let prefix = match path {
                "" | "." => String::new(),
                p => format!("{p}/"),
            };
            Ok(Cover::Folder {
                module: module.map(str::to_string),
                prefix,
                direct: params["direct"] == json!(true),
            })
        }
        None => Ok(module.map_or(Cover::All, |m| Cover::Module(m.to_string()))),
    }
}

/// A card while a level is worked out.
struct Card {
    cover: Cover,
    kind: &'static str,
    label: String,
    sub: Option<String>,
    path: Option<String>,
    line: Option<usize>,
    open: Value,
    doc: Option<String>,
    defines: String,
    /// Code and test files (indexes into `Cx::code`); a symbol card's: none.
    files: Vec<usize>,
    /// Its count of files, for a module or folder card.
    nfiles: Option<usize>,
    symbols: Option<usize>,
    lines: usize,
    /// A symbol card's own fields (name, parent, start, end, target), as graph nodes carry them.
    symbol: Option<Map<String, Value>>,
    /// Its test badge (decision 0080, 9.5): a code file's `{count, files, run}`, a group's
    /// `{count, of}`; null for the others.
    tests: Value,
}

/// A pill while a level is worked out: what it stands for and its count on each side.
#[derive(Clone)]
struct Pill {
    key: String,
    kind: &'static str,
    label: String,
    open: Value,
    /// Same module (or folder) as the level first, then the others, then outside packages.
    rank: u8,
    count: [usize; 2],
    /// Whether a file it stands for on that side is not a test file (a package counts as one):
    /// its `tests_only` there is the opposite (decision 0080, Lines).
    code: [bool; 2],
    /// An outside package's `imported by N files` (`in M modules` at the repo level).
    defines: Option<String>,
}

/// Pills by key, and the links of the level: (from, to) to count, a card `C(i)` or a pill
/// `P(side, i)` (side 0: used by, 1: uses).
#[derive(Default)]
struct Wires {
    pills: Vec<Pill>,
    by_key: HashMap<String, usize>,
    links: BTreeMap<(End, End), usize>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum End {
    C(usize),
    P(usize, usize),
}

impl Wires {
    /// The pill's index, added when new.
    fn add(&mut self, pill: Pill) -> usize {
        if let Some(&p) = self.by_key.get(&pill.key) {
            return p;
        }
        self.by_key.insert(pill.key.clone(), self.pills.len());
        self.pills.push(pill);
        self.pills.len() - 1
    }

    /// Counts one edge between the card `c` and `pill`: side 0 the pill imports into the card,
    /// side 1 the card imports from the pill; `test`: the file outside is a test file. The
    /// pill's index.
    fn pill(&mut self, side: usize, c: usize, pill: Pill, test: bool) -> usize {
        let p = self.add(pill);
        self.pills[p].count[side] += 1;
        self.pills[p].code[side] |= !test;
        let link = if side == 0 {
            (End::P(0, p), End::C(c))
        } else {
            (End::C(c), End::P(1, p))
        };
        *self.links.entry(link).or_default() += 1;
        p
    }

    fn cards(&mut self, a: usize, b: usize) {
        *self.links.entry((End::C(a), End::C(b))).or_default() += 1;
    }
}

struct Cx<'a> {
    checkout: &'a Checkout,
    repo: &'a Repo,
    graph: &'a Graph,
    sg: &'a SymbolGraph,
    view: &'a [File],
    /// The view's code and test files.
    code: Vec<&'a File>,
    /// Each one's module.
    module: Vec<Option<&'a str>>,
    /// Each one's index in the import graph.
    at: Vec<Option<usize>>,
    /// Each one's index in the symbol graph.
    sgf: Vec<Option<usize>>,
    /// The tests of each code file, by import graph path index (`tests_by_path`).
    tests: &'a [Vec<u32>],
    /// The reader for the descriptions (`Cx::reader`), held by the caller.
    reader: &'a std::cell::OnceCell<Option<git::Reader>>,
    /// What the descriptions read overlay files through, opened once per level on first need.
    worktree: std::cell::RefCell<describe::Worktree<'a>>,
}

impl<'a> Cx<'a> {
    fn new(
        checkout: &'a Checkout,
        repo: &'a Repo,
        graph: &'a Graph,
        sg: &'a SymbolGraph,
        view: &'a [File],
        tests: &'a [Vec<u32>],
        reader: &'a std::cell::OnceCell<Option<git::Reader>>,
    ) -> Cx<'a> {
        let code: Vec<&File> = view.iter().filter(|f| is_code(f)).collect();
        Cx {
            module: code
                .iter()
                .map(|f| repo.module_of(&f.path).map(|m| m.name.as_str()))
                .collect(),
            at: code.iter().map(|f| graph.path_index(&f.path)).collect(),
            sgf: code.iter().map(|f| sg.file_of(&f.path)).collect(),
            code,
            checkout,
            repo,
            graph,
            sg,
            view,
            tests,
            reader,
            worktree: Default::default(),
        }
    }

    /// The tests of the code file `i` (indexes into `Cx::code`), as import graph path indexes.
    fn tests_of(&self, i: usize) -> &[u32] {
        self.at[i]
            .and_then(|at| self.tests.get(at))
            .map_or(&[], Vec::as_slice)
    }

    /// A code file card's test badge: how many tests `impact` names, the first `MAX_TESTS` and
    /// its `run:` line; null for a test file.
    fn file_tests(&self, i: usize) -> Value {
        let f = self.code[i];
        if f.kind != "code" {
            return Value::Null;
        }
        let tests: Vec<&str> = self
            .tests_of(i)
            .iter()
            .map(|&t| self.graph.path(t as usize))
            .collect();
        let shown: Vec<&str> = tests.iter().take(MAX_TESTS).copied().collect();
        let run = crate::impact::file_run_line(
            self.checkout,
            self.repo,
            self.view,
            self.graph,
            self.sg,
            &f.path,
            &tests,
        );
        json!({"count": tests.len(), "files": shown, "run": run})
    }

    /// A group card's test badge: its code files with at least one test, of its code files; null
    /// without code files.
    fn group_tests(&self, files: &[usize]) -> Value {
        let code: Vec<usize> = files
            .iter()
            .copied()
            .filter(|&i| self.code[i].kind == "code")
            .collect();
        if code.is_empty() {
            return Value::Null;
        }
        let tested = code
            .iter()
            .filter(|&&i| !self.tests_of(i).is_empty())
            .count();
        json!({"count": tested, "of": code.len()})
    }

    /// The first paragraph of the README right in the folder `dir` (empty, or ending with `/`).
    /// None when the profile's `never_index` matches it: such a file is never opened.
    fn readme(&self, dir: &str) -> Option<String> {
        let f =
            describe::readme_in(self.view, dir).filter(|f| !self.repo.never_indexed(&f.path))?;
        let reader = self.reader()?;
        describe::readme_doc(reader, &mut self.worktree.borrow_mut(), f)
    }

    /// A reader of the worktree's contents for the descriptions, opened on first need.
    fn reader(&self) -> Option<&'a git::Reader> {
        self.reader
            .get_or_init(|| SharedReader::open(self.checkout).ok().map(|r| r.reader()))
            .as_ref()
    }

    /// A module's description: its summary, else its folder's README (the first member that is a
    /// folder).
    fn module_doc(&self, m: &crate::modules::Module) -> Option<String> {
        m.summary.as_deref().and_then(one_line).or_else(|| {
            let dir = m.members.iter().find(|p| p.ends_with('/'))?;
            self.readme(dir)
        })
    }

    fn level(&self, scope: Cover) -> Result<Level> {
        match &scope {
            Cover::File(path) => self.file_level(path.clone()),
            _ => self.group_level(scope),
        }
    }

    /// The repo, a module or a folder: its cards, pills and links.
    fn group_level(&self, scope: Cover) -> Result<Level> {
        let members: Vec<usize> = self
            .code
            .iter()
            .zip(&self.module)
            .enumerate()
            .filter(|(_, (f, m))| scope.holds(&f.path, **m))
            .map(|(i, _)| i)
            .collect();
        let (title, doc, kind) = match &scope {
            Cover::All => (self.repo_name(), None, "repo"),
            Cover::Module(m) => {
                let doc = self
                    .repo
                    .modules
                    .iter()
                    .find(|x| &x.name == m)
                    .and_then(|x| self.module_doc(x));
                (m.clone(), doc, "module")
            }
            Cover::Folder {
                module,
                prefix,
                direct,
            } => {
                if members.is_empty() && !prefix.is_empty() {
                    let place = match module {
                        Some(m) => format!(" in module {m}"),
                        None if !self.repo.modules.is_empty() => " in no module".to_string(),
                        None => String::new(),
                    };
                    bail!("no code or test file under {prefix}{place}");
                }
                let title = match (prefix.as_str(), direct) {
                    ("", false) if module.is_none() && !self.repo.modules.is_empty() => {
                        "(no module)".to_string()
                    }
                    ("", false) => self.repo_name(),
                    (p, true) => files_in(p),
                    (p, false) => p.to_string(),
                };
                let doc = (!prefix.is_empty() && !direct)
                    .then(|| self.readme(prefix))
                    .flatten();
                (title, doc, "folder")
            }
            _ => unreachable!("the file level is answered apart"),
        };
        let with_modules = matches!(scope, Cover::All) && !self.repo.modules.is_empty();
        let mut cards = if with_modules {
            self.module_cards()
        } else {
            let module = match &scope {
                Cover::Module(m) => Some(m.as_str()),
                Cover::Folder { module, .. } => module.as_deref(),
                _ => None,
            };
            self.group(&members, module)
        };
        // Each code file's card, by import graph index.
        let mut slot = vec![NONE; self.graph.path_count()];
        let mark = |slot: &mut Vec<u32>, cards: &[Card]| {
            for (c, card) in cards.iter().enumerate() {
                for &i in &card.files {
                    if let Some(at) = self.at[i] {
                        slot[at] = c as u32;
                    }
                }
            }
        };
        mark(&mut slot, &cards);
        let folded = if cards.len() > MAX_CARDS {
            let crossing = |c: usize, card: &Card| -> usize {
                let c = c as u32;
                card.files
                    .iter()
                    .filter_map(|&i| self.at[i])
                    .map(|at| {
                        self.graph
                            .imports_at(at)
                            .iter()
                            .chain(self.graph.importers_at(at))
                            .filter(|&&j| slot[j as usize] != c)
                            .count()
                    })
                    .sum()
            };
            let (folded, _) = self.fold(&mut cards, crossing);
            slot.fill(NONE);
            mark(&mut slot, &cards);
            folded
        } else {
            Vec::new()
        };
        let mut wires = Wires::default();
        let (level_module, level_prefix) = match &scope {
            Cover::Module(m) => (Some(m.as_str()), None),
            Cover::Folder { module, prefix, .. } => (module.as_deref(), Some(prefix.as_str())),
            _ => (None, None),
        };
        // Per package pill, the modules of the files importing it, for the repo level's text.
        let mut package_modules: HashMap<usize, HashSet<Option<&str>>> = HashMap::new();
        for (c, card) in cards.iter().enumerate() {
            for &i in &card.files {
                let Some(at) = self.at[i] else { continue };
                for name in self.graph.packages_at(at) {
                    let p = wires.pill(1, c, package_pill(name), false);
                    package_modules.entry(p).or_default().insert(self.module[i]);
                }
                for side in 0..2 {
                    let near = if side == 0 {
                        self.graph.importers_at(at)
                    } else {
                        self.graph.imports_at(at)
                    };
                    for &j in near {
                        let j = j as usize;
                        match slot[j] {
                            NONE if !matches!(scope, Cover::All) => {
                                let path = self.graph.path(j);
                                let pill = self.pill_of(path, level_module, level_prefix);
                                wires.pill(side, c, pill, is_test(path));
                            }
                            NONE => {}
                            d if side == 1 && d as usize != c => wires.cards(c, d as usize),
                            _ => {}
                        }
                    }
                }
            }
        }
        for (p, modules) in package_modules {
            let pill = &mut wires.pills[p];
            let files = plural(pill.count[1], "file");
            pill.defines = Some(if with_modules {
                format!("imported by {files} in {}", plural(modules.len(), "module"))
            } else {
                format!("imported by {files}")
            });
        }
        let fronts = self.fronts(&cards);
        let defines = match &scope {
            Cover::All if with_modules => format!(
                "{} · {}",
                plural(self.repo.modules.len(), "module"),
                plural(members.len(), "code and test file")
            ),
            Cover::All => format!("{}, by folder", plural(members.len(), "code and test file")),
            _ => self.files_text(&members),
        };
        let head = Head {
            level: kind,
            title,
            doc,
            defines,
            echo: echo(&scope),
        };
        Ok(self.finish(head, scope, cards, fronts, folded, wires))
    }

    /// One card per module, then `(no module)` when files are in none.
    fn module_cards(&self) -> Vec<Card> {
        let mut by_module: HashMap<&str, Vec<usize>> = HashMap::new();
        let mut loose = Vec::new();
        for (i, m) in self.module.iter().enumerate() {
            match m {
                Some(m) => by_module.entry(m).or_default().push(i),
                None => loose.push(i),
            }
        }
        let mut cards: Vec<Card> = self
            .repo
            .modules
            .iter()
            .map(|m| {
                let files = by_module.remove(m.name.as_str()).unwrap_or_default();
                let mut card = self.group_card(files, Cover::Module(m.name.clone()), "module");
                card.label = m.name.clone();
                card.sub = m.kind.clone();
                card.open = json!({"module": m.name});
                card.doc = self.module_doc(m);
                card
            })
            .collect();
        if !loose.is_empty() {
            let cover = Cover::Folder {
                module: None,
                prefix: String::new(),
                direct: false,
            };
            let mut card = self.group_card(loose, cover, "folder");
            card.label = "(no module)".to_string();
            card.open = json!({"folder": ""});
            cards.push(card);
        }
        cards
    }

    /// `members` (of the module `module`, none: of no module) as cards: one per file up to
    /// `GROUP_AT`, else one per folder below their common folder, and one for the files right
    /// in it; a group of one file is that file's card.
    fn group(&self, members: &[usize], module: Option<&str>) -> Vec<Card> {
        if members.len() <= GROUP_AT {
            return members.iter().map(|&i| self.file_card(i)).collect();
        }
        let prefix = common_dir(members.iter().map(|&i| self.code[i].path.as_str()));
        let mut dirs: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        let mut direct = Vec::new();
        for &i in members {
            let rest = &self.code[i].path[prefix.len()..];
            match rest.find('/') {
                Some(at) => dirs.entry(&rest[..at]).or_default().push(i),
                None => direct.push(i),
            }
        }
        if dirs.is_empty() {
            return members.iter().map(|&i| self.file_card(i)).collect();
        }
        let folder = |files: Vec<usize>, prefix: String, direct: bool, label: String| {
            let cover = Cover::Folder {
                module: module.map(str::to_string),
                prefix: prefix.clone(),
                direct,
            };
            let mut card = self.group_card(files, cover, "folder");
            card.label = label;
            let mut open = Map::new();
            if let Some(m) = module {
                open.insert("module".into(), json!(m));
            }
            open.insert("folder".into(), json!(prefix.trim_end_matches('/')));
            if direct {
                open.insert("direct".into(), json!(true));
            }
            card.open = Value::Object(open);
            card.sub = (!prefix.is_empty()).then(|| prefix.clone());
            if !direct {
                card.doc = self.readme(&prefix);
            }
            card.path = Some(prefix);
            card
        };
        let mut cards: Vec<Card> = dirs
            .into_iter()
            .map(|(seg, files)| {
                if files.len() == 1 {
                    self.file_card(files[0])
                } else {
                    folder(files, format!("{prefix}{seg}/"), false, format!("{seg}/"))
                }
            })
            .collect();
        if direct.len() == 1 {
            cards.push(self.file_card(direct[0]));
        } else if direct.len() > 1 {
            let label = files_in(&prefix);
            cards.push(folder(direct, prefix.clone(), true, label));
        }
        cards
    }

    /// A module or folder card's figures over `files`.
    fn group_card(&self, files: Vec<usize>, cover: Cover, kind: &'static str) -> Card {
        Card {
            kind,
            label: String::new(),
            sub: None,
            path: None,
            line: None,
            open: Value::Null,
            doc: None,
            defines: self.largest_text(&files),
            nfiles: Some(files.len()),
            symbols: Some(files.iter().map(|&i| self.symbol_count(i)).sum()),
            lines: files.iter().map(|&i| self.code[i].lines).sum(),
            tests: self.group_tests(&files),
            files,
            cover,
            symbol: None,
        }
    }

    fn file_card(&self, i: usize) -> Card {
        let f = self.code[i];
        let (doc, defines) = self.file_text(i);
        let dir = f.path.rfind('/').map(|at| f.path[..at].to_string());
        Card {
            cover: Cover::File(f.path.clone()),
            kind: if f.kind == "test" { "test" } else { "code" },
            label: f.path[f.path.rfind('/').map_or(0, |at| at + 1)..].to_string(),
            sub: dir,
            path: Some(f.path.clone()),
            line: Some(1),
            open: json!({"file": f.path}),
            doc,
            defines,
            files: vec![i],
            nfiles: None,
            symbols: Some(self.symbol_count(i)),
            lines: f.lines,
            symbol: None,
            tests: self.file_tests(i),
        }
    }

    /// The least connected cards (`crossing`: edges across the card's border; ties by path, the
    /// last folded first) past `MAX_CARDS - 1`, folded into one `N more` card, last; what the
    /// folded ones were, and each card's new index.
    fn fold(
        &self,
        cards: &mut Vec<Card>,
        crossing: impl Fn(usize, &Card) -> usize,
    ) -> (Vec<Value>, Vec<usize>) {
        // Most connected first, ties by path (a symbol's: by name); the tail is folded.
        let mut order: Vec<(std::cmp::Reverse<usize>, String, usize)> = cards
            .iter()
            .enumerate()
            .map(|(c, card)| {
                let name = match &card.path {
                    Some(p) if card.symbol.is_none() => p.clone(),
                    _ => card.label.clone(),
                };
                (std::cmp::Reverse(crossing(c, card)), name, c)
            })
            .collect();
        order.sort();
        let fold: std::collections::HashSet<usize> =
            order[MAX_CARDS - 1..].iter().map(|x| x.2).collect();
        let mut kept = Vec::new();
        let mut folded = Vec::new();
        let mut moved = Vec::with_capacity(cards.len());
        let more = cards.len() - fold.len();
        for (c, card) in std::mem::take(cards).into_iter().enumerate() {
            if fold.contains(&c) {
                folded.push(card);
                moved.push(more);
            } else {
                moved.push(kept.len());
                kept.push(card);
            }
        }
        // A folded symbol carries its name, parent and lines as its card does, so that
        // `ui::strip_source` hides a name written as a literal in its label too.
        let list: Vec<Value> = folded
            .iter()
            .take(MAX_FOLDED)
            .map(|c| {
                let mut v =
                    json!({"label": c.label, "kind": c.kind, "open": c.open, "path": c.path});
                if let Some(symbol) = &c.symbol {
                    for key in ["name", "parent", "start", "end"] {
                        v[key] = symbol[key].clone();
                    }
                }
                v
            })
            .collect();
        let files: Vec<usize> = folded.iter().flat_map(|c| c.files.clone()).collect();
        let at_file_level = folded.iter().any(|c| c.symbol.is_some());
        // At the file level the folded symbols and their members; else the files' symbols.
        let symbols = folded
            .iter()
            .map(|c| c.symbols.unwrap_or(0) + usize::from(c.symbol.is_some()))
            .sum();
        let lines = folded.iter().map(|c| c.lines).sum();
        kept.push(Card {
            kind: "more",
            label: format!("{} more", folded.len()),
            sub: None,
            path: None,
            line: None,
            open: Value::Null,
            doc: None,
            defines: if at_file_level {
                plural(folded.len(), "symbol")
            } else {
                self.largest_text(&files)
            },
            nfiles: (!at_file_level).then_some(files.len()),
            symbols: Some(symbols),
            lines,
            tests: if at_file_level {
                Value::Null
            } else {
                self.group_tests(&files)
            },
            files,
            cover: Cover::Many(folded.into_iter().map(|c| c.cover).collect()),
            symbol: None,
        });
        *cards = kept;
        (list, moved)
    }

    /// The pill a file outside the level belongs to: at a module level its module; at a folder
    /// level, a file of the same module (or of none) is in the folder below the deepest one it
    /// shares with the level's folder (or with the files right in that one), any other its module.
    fn pill_of(&self, path: &str, level_module: Option<&str>, level_prefix: Option<&str>) -> Pill {
        let module = self.repo.module_of(path).map(|m| m.name.as_str());
        match level_prefix {
            Some(prefix) if module == level_module => {
                let shared = prefix
                    .char_indices()
                    .filter(|&(_, ch)| ch == '/')
                    .map(|(at, _)| at + 1)
                    .take_while(|&at| path.starts_with(&prefix[..at]))
                    .last()
                    .unwrap_or(0);
                let shared = &prefix[..shared];
                let rest = &path[shared.len()..];
                let (folder, direct) = match rest.find('/') {
                    Some(at) => (format!("{shared}{}", &rest[..=at]), false),
                    None => (shared.to_string(), true),
                };
                let key = format!("f\0{folder}\0{direct}");
                let label = if direct {
                    files_in(&folder)
                } else {
                    folder.clone()
                };
                let mut open = Map::new();
                if let Some(m) = module {
                    open.insert("module".into(), json!(m));
                }
                open.insert("folder".into(), json!(folder.trim_end_matches('/')));
                if direct {
                    open.insert("direct".into(), json!(true));
                }
                pill(key, "folder", label, Value::Object(open), 0)
            }
            _ => module_pill(module, 1),
        }
    }

    /// The level of one file: its top-level symbols as cards (a member whose holder is not one
    /// of the file's is a card of its own), the files it uses and that use it as pills, the
    /// symbol graph's uses as links.
    fn file_level(&self, path: String) -> Result<Level> {
        let Some(f) = self.view.iter().find(|f| f.path == path) else {
            bail!("no file {path} in {}", self.checkout.root);
        };
        if !is_code(f) {
            bail!(
                "{path} is a {} file; the board shows code and test files",
                f.kind
            );
        }
        let i = self
            .code
            .iter()
            .position(|c| c.path == path)
            .expect("a code file of the view");
        let sg = self.sg;
        let fi = self.sgf[i];
        let file = fi.map(|fi| &sg.files()[fi]);
        let symbols: Vec<&store::StoredSymbol> = file.map_or(Vec::new(), |g| g.symbols().collect());
        // Each symbol's card: a top-level one its own, a member its holder's.
        let mut card_of = vec![usize::MAX; symbols.len()];
        let mut cards: Vec<Card> = Vec::new();
        let mut tops: HashMap<&str, usize> = HashMap::new();
        for (k, s) in symbols.iter().enumerate() {
            if s.parent.is_none() {
                tops.entry(s.name.as_str()).or_insert(k);
            }
        }
        // A member (a method, a Rust `impl` item) is its holder's when the file has it, wherever
        // it stands in the file: the holders' cards first, then the members.
        let holder = |k: usize| {
            symbols[k]
                .parent
                .as_deref()
                .and_then(|p| tops.get(p))
                .copied()
                .filter(|&t| t != k)
        };
        let holders: Vec<Option<usize>> = (0..symbols.len()).map(holder).collect();
        for (k, h) in holders.iter().enumerate() {
            if h.is_none() {
                card_of[k] = cards.len();
                cards.push(self.symbol_card(file.expect("symbols come from it"), k));
            }
        }
        for (k, h) in holders.iter().enumerate() {
            if let Some(t) = *h {
                card_of[k] = card_of[t];
                let card = &mut cards[card_of[t]];
                card.symbols = Some(card.symbols.unwrap_or(0) + 1);
            }
        }
        // Each card's uses and users, in one pass over the symbols.
        let mut crossings = vec![0usize; cards.len()];
        if let Some(fi) = fi {
            for (k, &c) in card_of.iter().enumerate() {
                let n = sg.symbol_node(fi, k);
                crossings[c] += sg.uses(n).len() + sg.used_by(n).len();
            }
        }
        let crossing = |c: usize, _: &Card| crossings[c];
        let folded = if cards.len() > MAX_CARDS {
            let (folded, moved) = self.fold(&mut cards, crossing);
            for c in card_of.iter_mut() {
                *c = moved[*c];
            }
            folded
        } else {
            Vec::new()
        };
        let mut wires = Wires::default();
        let mut file_pills: [std::collections::HashSet<String>; 2] = Default::default();
        if let Some(fi) = fi {
            for (k, &c) in card_of.iter().enumerate() {
                let n = sg.symbol_node(fi, k);
                for (side, near) in [(0, sg.used_by(n)), (1, sg.uses(n))] {
                    for &u in near {
                        let un = sg.node(u);
                        if un.file == fi {
                            if side == 1
                                && let Some(uk) = un.symbol
                                && card_of[uk] != c
                            {
                                wires.cards(c, card_of[uk]);
                            }
                            continue;
                        }
                        let other = sg.files()[un.file].path.clone();
                        file_pills[side].insert(other.clone());
                        let test = is_test(&other);
                        wires.pill(side, c, file_pill(other), test);
                    }
                }
            }
        }
        // Files it imports, or that import it, with no use resolved: a pill counting the import.
        for (side, seen) in file_pills.iter().enumerate() {
            let near = if side == 0 {
                self.graph.importers(&path)
            } else {
                self.graph.imports(&path)
            };
            for other in near {
                if !seen.contains(other) {
                    let p = wires.add(file_pill(other.to_string()));
                    wires.pills[p].count[side] += 1;
                    wires.pills[p].code[side] |= !is_test(other);
                }
            }
        }
        // Past `MAX_PILLS` on a side, the files of each side are grouped per module.
        for side in 0..2 {
            let on_side = wires.pills.iter().filter(|p| p.count[side] > 0).count();
            if on_side > MAX_PILLS {
                wires = self.by_module(wires, side);
            }
        }
        // Then the outside packages it imports, after the files.
        if let Some(at) = self.at[i] {
            for name in self.graph.packages_at(at) {
                let p = wires.add(package_pill(name));
                wires.pills[p].count[1] += 1;
                wires.pills[p].code[1] = true;
                wires.pills[p].defines = Some("imported by 1 file".to_string());
            }
        }
        let module = self.repo.module_of(&path).map(|m| m.name.clone());
        let (doc, defines) = self.file_text(i);
        let mut echo = echo(&Cover::File(path.clone()));
        echo["module"] = json!(module);
        let head = Head {
            level: "file",
            title: path.clone(),
            doc,
            defines,
            echo,
        };
        Ok(self.finish(head, Cover::File(path), cards, Vec::new(), folded, wires))
    }

    fn symbol_card(&self, g: &crate::symgraph::GraphFile, k: usize) -> Card {
        let s = g.symbol(k);
        let name = label(&s.name, s.parent.as_deref());
        let computed = crate::graph::computed_name(&s.name)
            || s.parent.as_deref().is_some_and(crate::graph::computed_name);
        let mut symbol = Map::new();
        symbol.insert("name".into(), json!(s.name));
        symbol.insert("parent".into(), json!(s.parent));
        symbol.insert("start".into(), json!(s.start));
        symbol.insert("end".into(), json!(s.end));
        symbol.insert("target".into(), json!(symbol_target(g, k)));
        Card {
            cover: Cover::Symbol {
                name: s.name.clone(),
                parent: s.parent.clone(),
                start: s.start,
                end: s.end,
            },
            kind: "symbol",
            defines: if computed {
                s.kind.clone()
            } else {
                format!("{} {name}", s.kind)
            },
            label: name,
            sub: Some(s.kind.clone()),
            path: Some(g.path.clone()),
            line: Some(s.start),
            open: Value::Null,
            doc: s.doc.as_deref().and_then(one_line),
            files: Vec::new(),
            nfiles: None,
            symbols: None,
            lines: s.end + 1 - s.start.min(s.end),
            symbol: Some(symbol),
            tests: Value::Null,
        }
    }

    /// The file pills of `side` grouped per module, their counts and links summed; the other
    /// side's pills kept as they are.
    fn by_module(&self, old: Wires, side: usize) -> Wires {
        let mut new = Wires::default();
        let mut moved: HashMap<usize, usize> = HashMap::new();
        for (p, pill) in old.pills.iter().enumerate() {
            if pill.count[side] == 0 {
                continue;
            }
            let path = pill.open["file"].as_str().unwrap_or_default();
            let group = if self.repo.modules.is_empty() {
                self.top_folder_pill(path)
            } else {
                module_pill(self.repo.module_of(path).map(|m| m.name.as_str()), 0)
            };
            let q = new.add(group);
            new.pills[q].count[side] += pill.count[side];
            new.pills[q].code[side] |= pill.code[side];
            moved.insert(p, q);
        }
        let mut kept: HashMap<usize, usize> = HashMap::new();
        for (p, pill) in old.pills.iter().enumerate() {
            let other = 1 - side;
            if pill.count[other] == 0 {
                continue;
            }
            let mut copy = pill.clone();
            copy.key = format!("{}\0{other}", pill.key);
            copy.count[side] = 0;
            kept.insert(p, new.add(copy));
        }
        for ((a, b), n) in old.links {
            let map = |e: End| match e {
                End::P(s, p) if s == side => End::P(s, moved[&p]),
                End::P(s, p) => End::P(s, kept[&p]),
                c => c,
            };
            *new.links.entry((map(a), map(b))).or_default() += n;
        }
        new
    }

    /// In a repo without modules, the pill of the folder `path` is in at the repo's level: the
    /// folder right below the deepest folder holding every code and test file, or the files right
    /// in that one.
    fn top_folder_pill(&self, path: &str) -> Pill {
        let prefix = common_dir(self.code.iter().map(|f| f.path.as_str()));
        let rest = path.strip_prefix(prefix.as_str()).unwrap_or(path);
        match rest.find('/') {
            Some(at) => {
                let folder = format!("{prefix}{}", &rest[..=at]);
                let open = json!({"folder": folder.trim_end_matches('/')});
                pill(format!("f\0{folder}"), "folder", folder, open, 0)
            }
            None => {
                let open = json!({"folder": prefix.trim_end_matches('/'), "direct": true});
                pill(
                    format!("f\0{prefix}\0d"),
                    "folder",
                    files_in(&prefix),
                    open,
                    0,
                )
            }
        }
    }

    /// Up to `FRONT` symbols per card with the most uses from outside it: a file card's
    /// top-level symbols, a module's or folder's over its files; ties by name. A symbol whose
    /// name is written as a literal is left out (not a name, decision 0043 W2).
    fn fronts(&self, cards: &[Card]) -> Vec<Vec<(String, usize)>> {
        let sg = self.sg;
        let mut card_of = vec![NONE; sg.files().len()];
        for (c, card) in cards.iter().enumerate() {
            if card.kind == "more" {
                continue;
            }
            for &i in &card.files {
                if let Some(fi) = self.sgf[i] {
                    card_of[fi] = c as u32;
                }
            }
        }
        let mut counts: Vec<HashMap<(usize, usize), usize>> = vec![HashMap::new(); cards.len()];
        for (fi, &c) in card_of.iter().enumerate() {
            if c == NONE {
                continue;
            }
            let g = &sg.files()[fi];
            let syms: Vec<&store::StoredSymbol> = g.symbols().collect();
            let mut tops: HashMap<&str, usize> = HashMap::new();
            for (k, s) in syms.iter().enumerate() {
                if s.parent.is_none() {
                    tops.entry(s.name.as_str()).or_insert(k);
                }
            }
            for (k, s) in syms.iter().enumerate() {
                let top = s
                    .parent
                    .as_deref()
                    .and_then(|p| tops.get(p).copied())
                    .unwrap_or(k);
                let outside = sg
                    .used_by(sg.symbol_node(fi, k))
                    .iter()
                    .filter(|&&u| card_of[sg.node(u).file] != c)
                    .count();
                if outside > 0 {
                    *counts[c as usize].entry((fi, top)).or_default() += outside;
                }
            }
        }
        counts
            .into_iter()
            .map(|by| {
                let mut list: Vec<(String, usize)> = by
                    .into_iter()
                    .filter_map(|((fi, k), n)| {
                        let s = sg.files()[fi].symbol(k);
                        let computed = crate::graph::computed_name(&s.name)
                            || s.parent.as_deref().is_some_and(crate::graph::computed_name);
                        (!computed).then(|| (label(&s.name, s.parent.as_deref()), n))
                    })
                    .collect();
                list.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
                list.truncate(FRONT);
                list
            })
            .collect()
    }

    /// Whether every file under the card is a test file (a symbol card: its file's), so the page
    /// draws its lines as a test's (decision 0080, Lines). A card with no file has none.
    fn tests_only(&self, card: &Card) -> bool {
        if card.symbol.is_some() {
            return card.path.as_deref().is_some_and(is_test);
        }
        !card.files.is_empty() && card.files.iter().all(|&i| self.code[i].kind == "test")
    }

    /// The answer as kept: the head, the cards, the pills cut to `MAX_PILLS` a side, the links
    /// among what is shown.
    fn finish(
        &self,
        head: Head,
        scope: Cover,
        cards: Vec<Card>,
        fronts: Vec<Vec<(String, usize)>>,
        folded: Vec<Value>,
        wires: Wires,
    ) -> Level {
        let inside_more = match cards.last() {
            Some(c) if c.kind == "more" => c.cover_count(),
            _ => 0,
        };
        let mut covers = Vec::new();
        let inside: Vec<Value> = cards
            .into_iter()
            .enumerate()
            .map(|(c, card)| {
                let front: Vec<Value> = fronts
                    .get(c)
                    .map(|f| {
                        f.iter()
                            .map(|(name, uses)| json!({"name": name, "uses": uses}))
                            .collect()
                    })
                    .unwrap_or_default();
                let tests_only = self.tests_only(&card);
                let mut v = json!({
                    "id": format!("c{c}"), "kind": card.kind, "label": card.label, "sub": card.sub,
                    "doc": card.doc, "defines": card.defines, "files": card.nfiles,
                    "symbols": card.symbols, "lines": card.lines, "change": null, "changed": null,
                    "open": card.open, "path": card.path, "line": card.line, "front": front,
                    "tests": card.tests, "tests_only": tests_only, "notes": null, "heat": null,
                    "missed": null, "edited": null,
                });
                if let Some(symbol) = card.symbol {
                    v.as_object_mut().expect("an object").extend(symbol);
                }
                covers.push(card.cover);
                v
            })
            .collect();
        // Each side's pills: the level's own module or folder first, then by count and name.
        let mut ids: HashMap<(usize, usize), String> = HashMap::new();
        let mut sides: [Vec<Value>; 2] = Default::default();
        let mut more = [0usize; 2];
        for (side, (shown, rest)) in sides.iter_mut().zip(more.iter_mut()).enumerate() {
            let mut order: Vec<usize> = (0..wires.pills.len())
                .filter(|&p| wires.pills[p].count[side] > 0)
                .collect();
            order.sort_by(|&a, &b| {
                let (x, y) = (&wires.pills[a], &wires.pills[b]);
                x.rank
                    .cmp(&y.rank)
                    .then(y.count[side].cmp(&x.count[side]))
                    .then(x.label.cmp(&y.label))
            });
            *rest = order.len().saturating_sub(MAX_PILLS);
            for (n, &p) in order.iter().take(MAX_PILLS).enumerate() {
                let id = format!("{}{n}", if side == 0 { "u" } else { "s" });
                let pill = &wires.pills[p];
                shown.push(json!({
                    "id": id, "kind": pill.kind, "label": pill.label,
                    "count": pill.count[side], "open": pill.open, "defines": pill.defines,
                    "tests_only": !pill.code[side],
                }));
                ids.insert((side, p), id);
            }
        }
        let name = |e: End| -> Option<String> {
            match e {
                End::C(c) => Some(format!("c{c}")),
                End::P(side, p) => ids.get(&(side, p)).cloned(),
            }
        };
        let links: Vec<Value> = wires
            .links
            .iter()
            .filter_map(|(&(a, b), &n)| Some(json!({"from": name(a)?, "to": name(b)?, "count": n})))
            .collect();
        let [used_by, uses] = sides;
        let mut answer = json!({
            "worktree": self.checkout.root,
            "level": head.level,
            "title": head.title,
            "doc": head.doc,
            "defines": head.defines,
            "inside": inside,
            "used_by": used_by,
            "uses": uses,
            "inside_more": inside_more,
            "used_by_more": more[0],
            "uses_more": more[1],
            "folded": folded,
            "links": links,
            "with_modules": !self.repo.modules.is_empty(),
            "changed": {"added": 0, "modified": 0, "deleted": 0},
        });
        answer
            .as_object_mut()
            .expect("an object")
            .extend(head.echo.as_object().cloned().unwrap_or_default());
        Level {
            answer,
            scope,
            covers,
        }
    }

    /// The repo's name, as the page's repo picker gives it.
    fn repo_name(&self) -> String {
        crate::repo::name_from(self.repo.profile.as_ref(), self.checkout)
    }

    fn symbol_count(&self, i: usize) -> usize {
        self.sgf[i].map_or(0, |fi| self.sg.files()[fi].symbols().count())
    }

    /// `N files · largest: a.ts, b.ts`, a level's.
    fn files_text(&self, files: &[usize]) -> String {
        match files.len() {
            0 => "no code or test files".to_string(),
            1 => format!("1 file: {}", self.largest(files).join(", ")),
            n => format!("{n} files · largest: {}", self.largest(files).join(", ")),
        }
    }

    /// `largest: a.ts, b.ts`, a module's or folder's card, whose footer counts its files.
    fn largest_text(&self, files: &[usize]) -> String {
        match files.len() {
            0 => "no code or test files".to_string(),
            _ => format!("largest: {}", self.largest(files).join(", ")),
        }
    }

    /// The names of the two largest of `files`, by lines, ties by path.
    fn largest(&self, files: &[usize]) -> Vec<&str> {
        let mut by_size: Vec<&File> = files.iter().map(|&i| self.code[i]).collect();
        by_size.sort_by(|a, b| b.lines.cmp(&a.lines).then(a.path.cmp(&b.path)));
        by_size
            .iter()
            .take(2)
            .map(|f| &f.path[f.path.rfind('/').map_or(0, |at| at + 1)..])
            .collect()
    }

    /// A file's description: its leading comment (`describe::file_doc`), else the stored doc of
    /// its first exported symbol that has one; and `defines A, B, C` from its three largest
    /// top-level symbols.
    fn file_text(&self, i: usize) -> (Option<String>, String) {
        let f = self.code[i];
        // A file the profile's `never_index` matches is never opened (audit 47).
        let lead = if self.repo.never_indexed(&f.path) {
            None
        } else {
            self.reader()
                .and_then(|r| describe::file_doc(r, &mut self.worktree.borrow_mut(), f))
        };
        let Some(fi) = self.sgf[i] else {
            return (lead, "no symbols".to_string());
        };
        let g = &self.sg.files()[fi];
        let doc = lead.or_else(|| {
            g.symbols()
                .filter(|s| s.exported)
                .find_map(|s| s.doc.as_deref().and_then(one_line))
        });
        let mut tops: Vec<(usize, &store::StoredSymbol)> = g
            .symbols()
            .filter(|s| s.parent.is_none() && !crate::graph::computed_name(&s.name))
            .enumerate()
            .collect();
        tops.sort_by(|a, b| {
            (b.1.end - b.1.start.min(b.1.end))
                .cmp(&(a.1.end - a.1.start.min(a.1.end)))
                .then(a.0.cmp(&b.0))
        });
        let names: Vec<&str> = tops.iter().take(3).map(|(_, s)| s.name.as_str()).collect();
        let defines = if names.is_empty() {
            "no symbols".to_string()
        } else {
            format!("defines {}", names.join(", "))
        };
        (doc, defines)
    }
}

impl Card {
    /// How many cards the `N more` card folded.
    fn cover_count(&self) -> usize {
        match &self.cover {
            Cover::Many(list) => list.len(),
            _ => 0,
        }
    }
}

/// The level's own fields.
struct Head {
    level: &'static str,
    title: String,
    doc: Option<String>,
    defines: String,
    /// `module`, `folder`, `direct` and `file`, as the level was asked for.
    echo: Value,
}

fn echo(scope: &Cover) -> Value {
    match scope {
        Cover::All => json!({"module": null, "folder": null, "direct": false, "file": null}),
        Cover::Module(m) => json!({"module": m, "folder": null, "direct": false, "file": null}),
        Cover::Folder {
            module,
            prefix,
            direct,
        } => json!({
            "module": module, "folder": prefix.trim_end_matches('/'), "direct": direct,
            "file": null,
        }),
        Cover::File(p) => json!({"module": null, "folder": null, "direct": false, "file": p}),
        _ => Value::Null,
    }
}

fn pill(key: String, kind: &'static str, label: String, open: Value, rank: u8) -> Pill {
    Pill {
        key,
        kind,
        label,
        open,
        rank,
        count: [0, 0],
        code: [false, false],
        defines: None,
    }
}

/// Whether `path` is a test file, as the store's `kind` names it.
fn is_test(path: &str) -> bool {
    crate::filekind::classify(path) == crate::filekind::FileKind::Test
}

/// An outside package's pill (decision 0080, section 4): after the files and modules; it opens
/// no level.
fn package_pill(name: &str) -> Pill {
    pill(
        format!("k\0{name}"),
        "package",
        name.to_string(),
        Value::Null,
        3,
    )
}

/// A module's pill (none: the files in no module, after the modules).
fn module_pill(module: Option<&str>, rank: u8) -> Pill {
    match module {
        Some(m) => pill(
            format!("m\0{m}"),
            "module",
            m.to_string(),
            json!({"module": m}),
            rank,
        ),
        None => pill(
            "m\0\0".to_string(),
            "module",
            "(no module)".to_string(),
            json!({"folder": ""}),
            rank + 1,
        ),
    }
}

fn file_pill(path: String) -> Pill {
    let kind = if store::kind_name(&path) == "test" {
        "test"
    } else {
        "code"
    };
    pill(
        format!("p\0{path}"),
        kind,
        path.clone(),
        json!({"file": path}),
        0,
    )
}

/// `(files in a/b)`, or `(files at the root)`.
fn files_in(prefix: &str) -> String {
    match prefix.trim_end_matches('/') {
        "" => "(files at the root)".to_string(),
        p => format!("(files in {p})"),
    }
}

/// The deepest folder (empty, or ending with `/`) holding every path.
fn common_dir<'p>(mut paths: impl Iterator<Item = &'p str>) -> String {
    let Some(first) = paths.next() else {
        return String::new();
    };
    let mut prefix = &first[..first.rfind('/').map_or(0, |at| at + 1)];
    for p in paths {
        while !p.starts_with(prefix) {
            let cut = prefix[..prefix.len() - 1].rfind('/').map_or(0, |at| at + 1);
            prefix = &prefix[..cut];
        }
        if prefix.is_empty() {
            break;
        }
    }
    prefix.to_string()
}

/// A description on one line: whitespace collapsed, at most `TEXT` characters.
pub(crate) fn one_line(text: &str) -> Option<String> {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    if line.chars().count() <= TEXT {
        return Some(line);
    }
    let mut cut: String = line.chars().take(TEXT - 1).collect();
    cut.push('…');
    Some(cut)
}

fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// The kept level with what changed against `HEAD` laid over it: a file card's `change`
/// (`added` or `modified`), a module's or folder's count of changed files (deleted ones
/// included), a symbol card's `change` at the file level, and the level's counts.
fn with_changes(checkout: &Checkout, repo: &Repo, view: &[File], level: &Level) -> Result<Value> {
    let head = git::head_files(checkout)?;
    let changes: Vec<(&str, &'static str, Option<&File>, Option<&git::Hash>)> =
        crate::impact::against_head(&head, view)
            .into_iter()
            .filter(|(path, _, now)| {
                now.map_or_else(
                    || matches!(store::kind_name(path).as_str(), "code" | "test"),
                    is_code,
                )
            })
            .map(|(path, before, now)| {
                let change = match (before, now) {
                    (None, _) => "added",
                    (_, None) => "deleted",
                    _ => "modified",
                };
                (path, change, now, before)
            })
            .collect();
    let mut v = level.answer.clone();
    if changes.is_empty() {
        return Ok(v);
    }
    let modules: Vec<Option<&str>> = changes
        .iter()
        .map(|c| repo.module_of(c.0).map(|m| m.name.as_str()))
        .collect();
    let mut counts = [0usize; 3];
    for (c, m) in changes.iter().zip(&modules) {
        if level.scope.holds(c.0, *m) {
            counts[match c.1 {
                "added" => 0,
                "modified" => 1,
                _ => 2,
            }] += 1;
        }
    }
    v["changed"] = json!({"added": counts[0], "modified": counts[1], "deleted": counts[2]});
    // At the file level: which of its symbols changed.
    let symbols = match &level.scope {
        Cover::File(path) => changes
            .iter()
            .find(|c| c.0 == path)
            .map(|c| symbol_changes(checkout, c, &level.covers))
            .transpose()?,
        _ => None,
    };
    let Some(cards) = v["inside"].as_array_mut() else {
        return Ok(v);
    };
    for (k, (card, cover)) in cards.iter_mut().zip(&level.covers).enumerate() {
        match cover {
            Cover::File(p) => {
                if let Some(c) = changes.iter().find(|c| c.0 == p) {
                    card["change"] = json!(c.1);
                }
            }
            Cover::Symbol { .. } => {
                if let Some(s) = symbols.as_ref().and_then(|s| s[k]) {
                    card["change"] = json!(s);
                }
            }
            Cover::Many(list) if matches!(list.first(), Some(Cover::Symbol { .. })) => {
                let n = symbols.as_ref().map_or(0, |s| usize::from(s[k].is_some()));
                card["changed"] = json!(n);
            }
            _ => {
                let n = changes
                    .iter()
                    .zip(&modules)
                    .filter(|(c, m)| cover.holds(c.0, **m))
                    .count();
                card["changed"] = json!(n);
            }
        }
    }
    Ok(v)
}

/// Per card of the file level, whether its symbol was added or its lines changed against
/// `HEAD`, by name and parent; the `N more` card, whether any folded one did.
fn symbol_changes(
    checkout: &Checkout,
    change: &(&str, &'static str, Option<&File>, Option<&git::Hash>),
    covers: &[Cover],
) -> Result<Vec<Option<&'static str>>> {
    let &(path, kind, now, before) = change;
    if kind == "added" {
        return Ok(covers.iter().map(|_| Some("added")).collect());
    }
    let (Some(now), Some(before)) = (now, before) else {
        return Ok(vec![None; covers.len()]);
    };
    let reader = SharedReader::open(checkout)?.reader();
    let old_bytes = reader.blob(before)?;
    let old_text = String::from_utf8_lossy(&old_bytes).into_owned();
    let old = crate::index::Extractor::default()
        .extract_within(path, &old_bytes)
        .map(|e| e.symbols)
        .unwrap_or_default();
    let text = crate::locate::file_text_in(&reader, &mut None, now)?.unwrap_or_default();
    let lines = |t: &str, a: usize, b: usize| -> Vec<String> {
        t.lines()
            .skip(a.saturating_sub(1))
            .take((b + 1).saturating_sub(a))
            .map(str::to_string)
            .collect()
    };
    let one = |cover: &Cover| -> Option<&'static str> {
        let Cover::Symbol {
            name,
            parent,
            start,
            end,
        } = cover
        else {
            return None;
        };
        match old.iter().find(|o| &o.name == name && &o.parent == parent) {
            None => Some("added"),
            Some(o) if lines(&text, *start, *end) != lines(&old_text, o.start_line, o.end_line) => {
                Some("modified")
            }
            Some(_) => None,
        }
    };
    Ok(covers
        .iter()
        .map(|c| match c {
            Cover::Many(list) => list.iter().find_map(&one),
            c => one(c),
        })
        .collect())
}

/// The text `beacon graph board` prints.
pub fn render(v: &Value) -> String {
    let s = |v: &Value, k: &str| v[k].as_str().unwrap_or_default().to_string();
    let n = |v: &Value, k: &str| v[k].as_u64().unwrap_or(0);
    let mut out = vec![format!(
        "{} {}: {}",
        s(v, "level"),
        s(v, "title"),
        s(v, "defines")
    )];
    if let Some(doc) = v["doc"].as_str() {
        out.push(format!("  {doc}"));
    }
    let ch = &v["changed"];
    if n(ch, "added") + n(ch, "modified") + n(ch, "deleted") > 0 {
        out.push(format!(
            "changed against HEAD: {} modified, {} added, {} deleted",
            n(ch, "modified"),
            n(ch, "added"),
            n(ch, "deleted")
        ));
    }
    let names: HashMap<String, String> = ["inside", "used_by", "uses"]
        .iter()
        .flat_map(|k| crate::stats::arr(&v[*k]))
        .map(|x| (s(&x, "id"), s(&x, "label")))
        .collect();
    let inside = crate::stats::arr(&v["inside"]);
    if inside.is_empty() {
        out.push("nothing inside: no code or test files".to_string());
    } else {
        out.push(format!("inside ({}):", inside.len()));
    }
    for c in &inside {
        let mut facts = vec![s(c, "kind")];
        if let Some(f) = c["files"].as_u64() {
            facts.push(plural(f as usize, "file"));
        }
        if let Some(x) = c["symbols"].as_u64() {
            facts.push(plural(x as usize, "symbol"));
        }
        facts.push(plural(n(c, "lines") as usize, "line"));
        match (c["change"].as_str(), c["changed"].as_u64()) {
            (Some(change), _) => facts.push(change.to_string()),
            (_, Some(k)) if k > 0 => facts.push(format!("{k} changed")),
            _ => {}
        }
        let tests = &c["tests"];
        match (tests["count"].as_u64(), tests["of"].as_u64()) {
            (Some(k), Some(of)) => facts.push(format!("tests {k}/{of}")),
            (Some(0), None) => facts.push("no tests".to_string()),
            (Some(k), None) => facts.push(plural(k as usize, "test")),
            _ => {}
        }
        let notes = &c["notes"];
        for (key, word) in [("decisions", "decision"), ("dead_ends", "dead end")] {
            if let Some(k) = notes[key].as_u64().filter(|&k| k > 0) {
                facts.push(plural(k as usize, word));
            }
        }
        out.push(format!("  {}  ({})", s(c, "label"), facts.join(", ")));
        out.push(format!(
            "    {}",
            c["doc"]
                .as_str()
                .map_or_else(|| s(c, "defines"), str::to_string)
        ));
        let front = crate::stats::arr(&c["front"]);
        if !front.is_empty() {
            let chips: Vec<String> = front
                .iter()
                .map(|f| format!("{} ({})", s(f, "name"), n(f, "uses")))
                .collect();
            out.push(format!("    front door: {}", chips.join(", ")));
        }
    }
    for (key, more, title) in [
        ("used_by", "used_by_more", "used by"),
        ("uses", "uses_more", "uses"),
    ] {
        let pills = crate::stats::arr(&v[key]);
        if pills.is_empty() {
            continue;
        }
        let list: Vec<String> = pills
            .iter()
            .map(|p| format!("{} · {}", s(p, "label"), n(p, "count")))
            .collect();
        let rest = match n(v, more) {
            0 => String::new(),
            k => format!(", +{k} more"),
        };
        out.push(format!("{title}: {}{rest}", list.join(", ")));
    }
    let links = crate::stats::arr(&v["links"]);
    if !links.is_empty() {
        out.push(format!("links ({}):", links.len()));
        for l in &links {
            let end = |k: &str| names.get(&s(l, k)).cloned().unwrap_or_default();
            out.push(format!(
                "  {} -> {}  {}",
                end("from"),
                end("to"),
                n(l, "count")
            ));
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn at_most_sixty_four_levels_are_kept() {
        let kept = Kept::default();
        let level = || {
            Arc::new(Level {
                answer: Value::Null,
                scope: Cover::All,
                covers: Vec::new(),
            })
        };
        for i in 0..KEEP {
            kept.put(format!("l{i}"), level());
        }
        assert_eq!(kept.len(), KEEP);
        assert!(kept.get("l0").is_some());
        kept.put("one more".to_string(), level());
        assert_eq!(kept.len(), 1);
        assert!(kept.get("l0").is_none() && kept.get("one more").is_some());
    }

    #[test]
    fn folders_texts_and_keys() {
        assert_eq!(common_dir(["a/b/c.ts", "a/b/d/e.ts"].into_iter()), "a/b/");
        assert_eq!(common_dir(["a/b/c.ts", "a/x.ts"].into_iter()), "a/");
        assert_eq!(common_dir(["a/b.ts", "c.ts"].into_iter()), "");
        assert_eq!(common_dir(["ab/c.ts", "a/c.ts"].into_iter()), "");
        assert_eq!(files_in("src/"), "(files in src)");
        assert_eq!(files_in(""), "(files at the root)");
        assert_eq!(
            one_line(
                "  a
	 b  "
            ),
            Some("a b".to_string())
        );
        assert_eq!(
            one_line(
                " 
 "
            ),
            None
        );
        let long = one_line(&"x".repeat(200)).unwrap();
        assert_eq!(long.chars().count(), TEXT);
        assert!(long.ends_with('…'));
        let folder = Cover::Folder {
            module: Some("m".into()),
            prefix: "a/".into(),
            direct: true,
        };
        assert!(folder.holds("a/x.ts", Some("m")));
        assert!(!folder.holds("a/b/x.ts", Some("m")));
        assert!(!folder.holds("a/x.ts", None));
        assert_ne!(folder.key(), Cover::Module("m".into()).key());
    }
}
