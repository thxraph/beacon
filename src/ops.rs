//! The daemon's methods: `index`, `status`, `locate`, `read`, `pack`, `note`, `schema` and
//! `impact`, each answered as text for the worktree that holds the caller's `cwd`.

use crate::git::{self, Checkout};
use crate::profile::{self, Repo, Stamp};
use crate::state::{Call, State};
use crate::store::{self, Store};
use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Default for `BEACON_REFRESH_MS`.
const REFRESH_MS: u64 = 2000;

/// Default for `BEACON_WALK_MS`: a refresh walks for untracked files when the last walk is this
/// old, even with no write the hooks recorded (decision 0047).
const WALK_MS: u64 = 30_000;

/// How much earlier than the second a walk started a file's time must be for `read` to take
/// that walk as having seen it: file times kept in whole or two seconds, and a file clock a
/// tick behind the system's, can put a file written just after the walk began before it.
const WALK_MARGIN: Duration = Duration::from_secs(2);

/// The automatic refresh prunes the store at most this often.
const PRUNE_EVERY: Duration = Duration::from_secs(3600);

/// The second line of the error a session gets when its folder is in no worktree and the
/// hooks have not seen it in one.
const UNFOLLOWED: &str = "The session's folder is not in a git repo; Beacon follows the repo the \
                          session works in once the session has read or edited a file there, or \
                          searched with a path inside it.";

/// As `UNFOLLOWED`, for a session the hooks cannot follow: its MCP process has no session id
/// from Claude Code, so no hook row can name it (M11).
const UNFOLLOWABLE: &str =
    "The session's folder is not in a git repo; start the session inside the repo you work in.";

/// The most repos the error for a folder holding several served repos names.
const NAMED: usize = 8;

pub struct Ops {
    home: PathBuf,
    /// Opened on the first request, so a daemon that lost the race to bind its socket never
    /// touches the database (opening a fresh one creates its tables).
    inner: Mutex<Option<Inner>>,
    /// `<home>/state.db`, opened on the first call to record, for the same reason.
    state: Mutex<Option<State>>,
    window: Duration,
    /// `BEACON_WALK_MS`: how old the last walk for untracked files may get.
    walk_every: Duration,
    /// `BEACON_TRACE=1`: one trace line per request in `<home>/daemon.log`.
    trace: bool,
    /// What each session was served by `read`.
    pub(crate) served: crate::served::Served,
    /// The notes the pre-tool hook sent each session.
    pub(crate) hints: crate::hint::Hints,
    /// What each agent of each session read of large indexed files, for the read gate.
    pub(crate) gates: crate::gate::Gates,
    /// The calls of Beacon's tools the pre-tool hook announced, with the caller's worktree.
    pub(crate) callers: crate::caller::Callers,
    /// `<home>/repos.toml` as last read, with the stamp it was read at.
    list: Mutex<Option<(crate::registry::Stamp, crate::registry::List)>>,
    /// The page's address once `beacon ui` started the HTTP listener.
    pub(crate) ui: Mutex<Option<String>>,
    pub(crate) started: Instant,
    /// The daemon's request gate, shared by the socket and the page.
    pub gate: Arc<crate::daemon::Gate>,
    /// Worktrees the pre-tool hook asked about, to bring up to date outside its requests.
    later: Mutex<Vec<Checkout>>,
    later_added: Condvar,
}

pub(crate) struct Inner {
    pub(crate) store: Store,
    /// Per worktree root: when it was last refreshed and how many times this daemon did it.
    refreshed: HashMap<String, (Instant, u64)>,
    /// Per worktree root: when its last walk for untracked files started, as an instant and in
    /// Unix seconds (the time of the hooks' rows).
    walked: HashMap<String, (Instant, i64)>,
    /// Worktree roots whose profile was reloaded since their last walk; a call that loads the
    /// profile without refreshing leaves the walk to the next refresh.
    profile_walk: HashSet<String>,
    walk_every: Duration,
    /// Set by `setup_walked` for the `setup` it calls.
    walk_now: bool,
    /// `<home>/state.db` opened read-only, for the writes the hooks recorded; opened when first
    /// needed and while there is none.
    touches: Option<State>,
    /// Per worktree root: its profile and modules.
    repos: HashMap<String, Cached>,
    /// When this daemon last pruned the store.
    pruned: Option<Instant>,
    /// Per worktree root: its parsed schema source.
    schemas: crate::schema::Cache,
    /// The graphs of the last few worktrees asked about, each with the key of the `Cached`
    /// entry it was built under.
    graphs: crate::symgraph::Cache<Graphs>,
    /// The key the next `Cached` entry gets.
    next_key: u64,
    /// Per worktree root: the store generation right after an indexing run that left nothing
    /// pending, under the profile still loaded. While the generation is the same, indexing
    /// again would find nothing to do.
    indexed_at: HashMap<String, u64>,
    /// Per worktree root: its code files for `hint` and `brief`, with the key of the `Cached`
    /// entry they were worked out under.
    codes: HashMap<String, (u64, Arc<crate::hint::Code>)>,
}

/// A worktree's profile and modules, and what they were worked out from.
struct Cached {
    /// The profile files as they were when the profile was loaded.
    stamp: Stamp,
    /// The store generation the modules were last checked at.
    generation: u64,
    /// A hash of the effective view the modules were computed from: each path, its content and
    /// whether that content is indexed.
    view: u64,
    /// Given to this entry only. What is kept for the graphs was built for this profile and
    /// view, so a new entry (a profile reloaded, a view or indexed state changed, a root
    /// forgotten) makes it stale.
    key: u64,
    repo: Arc<Repo>,
}

/// What is kept for one worktree under one `Cached` key: its import graph, its symbol graph
/// once asked for, and the module graph's answer once asked for (it depends on the modules,
/// which the key covers).
pub(crate) struct Graphs {
    pub(crate) import: crate::impact::Graph,
    symbols: OnceLock<Arc<crate::symgraph::SymbolGraph>>,
    /// `graph.modules`'s answer.
    pub(crate) modules: OnceLock<Value>,
}

impl Graphs {
    /// The symbol graph, built on first need.
    pub(crate) fn symbols(
        &self,
        store: &Store,
        checkout: &Checkout,
    ) -> Result<Arc<crate::symgraph::SymbolGraph>> {
        if let Some(g) = self.symbols.get() {
            return Ok(g.clone());
        }
        let mut lap = crate::trace::Lap::start();
        let g = Arc::new(crate::symgraph::SymbolGraph::build(
            store,
            checkout,
            &self.import,
        )?);
        lap.lap("symbol_graph");
        Ok(self.symbols.get_or_init(|| g).clone())
    }
}

impl Ops {
    /// Serves `<home>/index.db`. The refresh window comes from `BEACON_REFRESH_MS`, the age at
    /// which a walk for untracked files is due from `BEACON_WALK_MS`.
    pub fn open(home: &Path) -> Result<Ops> {
        let ms = |name: &str, default: u64| -> Result<u64> {
            match std::env::var(name) {
                Ok(v) => v
                    .trim()
                    .parse()
                    .with_context(|| format!("{name} is not a number")),
                Err(_) => Ok(default),
            }
        };
        let walk_ms = ms("BEACON_WALK_MS", WALK_MS)?;
        let ms = ms("BEACON_REFRESH_MS", REFRESH_MS)?;
        Ok(Ops {
            home: home.to_path_buf(),
            inner: Mutex::new(None),
            state: Mutex::new(None),
            window: Duration::from_millis(ms),
            walk_every: Duration::from_millis(walk_ms),
            trace: std::env::var("BEACON_TRACE").is_ok_and(|v| v.trim() == "1"),
            served: Default::default(),
            hints: Default::default(),
            gates: Default::default(),
            callers: Default::default(),
            list: Mutex::new(None),
            ui: Mutex::new(None),
            started: Instant::now(),
            gate: Default::default(),
            later: Mutex::new(Vec::new()),
            later_added: Condvar::new(),
        })
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    /// The repo list, read again when the file's size or modification time changed.
    pub(crate) fn list(&self) -> Result<crate::registry::List> {
        let mut guard = self.list.lock().unwrap_or_else(|e| e.into_inner());
        let stamp = crate::registry::stamp(&self.home);
        if let Some((s, list)) = guard.as_ref()
            && *s == stamp
        {
            return Ok(list.clone());
        }
        let list = crate::registry::load(&self.home)?;
        *guard = Some((stamp, list.clone()));
        Ok(list)
    }

    /// Makes the next `list` read the file again; called after the daemon wrote it.
    pub(crate) fn list_changed(&self) {
        *self.list.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// The one line a repo that is not served (paused, or ignored as unlisted) gets instead of
    /// an answer; `None` when it is served.
    pub(crate) fn refusal(
        &self,
        list: &crate::registry::List,
        checkout: &Checkout,
    ) -> Option<String> {
        if list.serves(&checkout.common_dir) {
            return None;
        }
        crate::registry::refusal(
            list,
            &checkout.common_dir,
            &crate::repo::name(&self.home, checkout),
        )
    }

    /// Queues the worktree to be brought up to date by `refresh_queued`, once however often it
    /// is asked for before that runs.
    pub(crate) fn refresh_later(&self, checkout: &Checkout) {
        let mut later = self.later.lock().unwrap_or_else(|e| e.into_inner());
        if !later.iter().any(|c| c.root == checkout.root) {
            later.push(checkout.clone());
            self.later_added.notify_one();
        }
    }

    /// Brings each queued worktree up to date as the tools do, at most once per refresh window,
    /// while its repo is served; runs for the daemon's life on a thread of its own, each refresh
    /// through the request gate so a stopping daemon waits for it.
    pub fn refresh_queued(&self) {
        loop {
            let checkout = {
                let mut later = self.later.lock().unwrap_or_else(|e| e.into_inner());
                while later.is_empty() {
                    later = self
                        .later_added
                        .wait(later)
                        .unwrap_or_else(|e| e.into_inner());
                }
                later.remove(0)
            };
            self.gate.call("refresh", || {
                if self.refusal(&self.list()?, &checkout).is_none() {
                    self.with_repo(&checkout, true, |_, _| Ok(()))?;
                }
                Ok(Value::Null)
            });
        }
    }

    /// Runs `f` on the store and the in-memory caches, opening `index.db` if needed.
    pub(crate) fn with_inner<T>(&self, f: impl FnOnce(&mut Inner) -> Result<T>) -> Result<T> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Inner::open(&self.home, self.walk_every)?);
        }
        f(guard.as_mut().expect("opened above"))
    }

    pub fn handle(&self, method: &str, params: Value) -> Result<Value> {
        if self.trace {
            crate::trace::begin();
        }
        let start = Instant::now();
        let result = self.serve(method, params);
        if let Some(pairs) = crate::trace::end() {
            let ms = start.elapsed().as_secs_f64() * 1000.0;
            crate::daemon::write_log(
                &self.home.join("daemon.log"),
                &format!("trace {method} total={ms:.1}{pairs}"),
            );
        }
        result
    }

    fn serve(&self, method: &str, params: Value) -> Result<Value> {
        if method == "forget" {
            let Some(session) = params["session"].as_str() else {
                bail!("the request has no session");
            };
            let mut text = self.served.forget(session);
            self.gates.forget(session);
            if let Some(root) = params["worktree"].as_str() {
                text = format!("{text}; {}", self.served.forget_worktree(root));
            }
            for also in params["also"].as_array().into_iter().flatten() {
                if let Some(s) = also.as_str() {
                    text = format!("{text}; {}", self.served.forget(s));
                    self.gates.forget(s);
                }
            }
            return Ok(Value::String(text));
        }
        if method == crate::caller::METHOD {
            return crate::caller::handle(self, &params);
        }
        if crate::repo::is_method(method) {
            return crate::repo::handle(self, method, &params);
        }
        if crate::stats::is_method(method) {
            return crate::stats::handle(self, method, &params);
        }
        if crate::graph::is_method(method) {
            return crate::graph::handle(self, method, &params);
        }
        if crate::hint::is_method(method) {
            return crate::hint::handle(self, method, &params);
        }
        if !matches!(
            method,
            "locate" | "read" | "note" | "schema" | "impact" | "pack"
        ) {
            return self.answer(method, params, &mut None, &mut None, &mut None);
        }
        let start = Instant::now();
        // Moved to the caller's worktree: the answer names it (decision 0044, audit 7 K5).
        let (params, moved) = crate::caller::place(self, method, params);
        let session = params["session"].as_str().unwrap_or("cli").to_string();
        let given = given_session(&params).is_some();
        // From the command line's `--json` (decision 0050): the answer is the envelope.
        let json = params["json"] == true;
        let mut args = params.clone();
        if let Some(m) = args.as_object_mut() {
            m.remove("cwd");
            m.remove("session");
            m.remove("agent");
        }
        let mut checkout = None;
        let mut full_bytes = None;
        let mut root_line = moved;
        let result = self.answer(
            method,
            params,
            &mut checkout,
            &mut full_bytes,
            &mut root_line,
        );
        // A paused or ignored repo's one-line answer is not a call Beacon served.
        if result.is_ok() && checkout.is_none() {
            return result;
        }
        // Answered from a repo the session's folder is not in: say which (M4).
        let result = match (result, root_line) {
            (Ok(Value::String(text)), Some(line)) => Ok(Value::String(format!("{line}\n{text}"))),
            (Err(e), Some(line)) => Err(anyhow!("{line}\n{e:#}")),
            (result, _) => result,
        };
        let mut lap = crate::trace::Lap::start();
        let served = match &result {
            Ok(Value::String(text)) => text.clone(),
            Ok(v) => v.to_string(),
            Err(e) => format!("{e:#}"),
        };
        self.record(Call {
            time: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_secs() as i64),
            session,
            repo: checkout.as_ref().map(|c| c.common_dir.clone()),
            worktree: checkout.map(|c| c.root),
            tool: method.to_string(),
            request_bytes: args.to_string().len(),
            served_bytes: served.len(),
            tokens: crate::budget::tokens(&served),
            millis: start.elapsed().as_millis() as u64,
            ok: result.is_ok(),
            full_bytes,
            given,
        });
        lap.lap("ledger");
        if json {
            return Ok(crate::json::wrap(result));
        }
        result
    }

    /// Writes one ledger row; a failure is dropped so it never fails the call.
    fn record(&self, call: Call) {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = State::open(&self.home.join("state.db")).ok();
        }
        if let Some(state) = guard.as_ref() {
            let _ = state.record(&call);
        }
    }

    /// Answers a `note` request from `<home>/state.db`, opening it if needed: text, or with
    /// `json` the repo's live notes (decision 0050).
    fn note(&self, checkout: &Checkout, params: Value) -> Result<Value> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(State::open(&self.home.join("state.db"))?);
        }
        let state = guard.as_ref().expect("opened above");
        let session = given_session(&params).map(str::to_string);
        let mut r: crate::note::Request = serde_json::from_value(params)?;
        r.session = session;
        let now = crate::note::now();
        if r.json {
            let name = crate::repo::name(&self.home, checkout);
            return crate::note::list_json(state, checkout, &name, &r, now);
        }
        Ok(Value::String(crate::note::handle(
            state, checkout, &r, now,
        )?))
    }

    /// Runs `f` on the worktree's store, profile and modules, what is kept for its graphs and
    /// its symbol graph, after refreshing it as the tools do.
    pub(crate) fn with_graphs<T>(
        &self,
        checkout: &Checkout,
        f: impl FnOnce(&Store, &Repo, &Graphs, &crate::symgraph::SymbolGraph) -> Result<T>,
    ) -> Result<T> {
        self.with_inner(|inner| {
            let (repo, _) = inner.setup(&self.home, checkout, Some(self.window))?;
            inner.prune_if_due()?;
            let graphs = inner.graphs(checkout)?;
            let symbols = graphs.symbols(&inner.store, checkout)?;
            f(&inner.store, &repo, &graphs, &symbols)
        })
    }

    /// Runs `f` on the worktree's store and its profile and modules; with `refresh`, after
    /// refreshing it as the tools do.
    pub(crate) fn with_repo<T>(
        &self,
        checkout: &Checkout,
        refresh: bool,
        f: impl FnOnce(&Store, &Repo) -> Result<T>,
    ) -> Result<T> {
        self.with_inner(|inner| {
            let window = refresh.then_some(self.window);
            let (repo, _) = inner.setup(&self.home, checkout, window)?;
            f(&inner.store, &repo)
        })
    }

    /// Runs `f` on the worktree's store, its profile and modules and its code files (`None`
    /// when it was never synced); with `refresh`, after refreshing it as the tools do.
    pub(crate) fn with_code<T>(
        &self,
        checkout: &Checkout,
        refresh: bool,
        f: impl FnOnce(&Store, &Repo, Option<&crate::hint::Code>) -> Result<T>,
    ) -> Result<T> {
        self.with_inner(|inner| {
            let window = refresh.then_some(self.window);
            let (repo, _) = inner.setup(&self.home, checkout, window)?;
            let code = inner.code(checkout, &repo)?;
            f(&inner.store, &repo, code.as_deref())
        })
    }

    /// Runs `f` on the worktree's store and its profile and modules after refreshing it now,
    /// whatever the refresh window, with the walk for untracked files.
    pub(crate) fn with_fresh_repo<T>(
        &self,
        checkout: &Checkout,
        f: impl FnOnce(&Store, &Repo) -> Result<T>,
    ) -> Result<T> {
        self.with_inner(|inner| {
            let (repo, _) = inner.setup_walked(&self.home, checkout)?;
            f(&inner.store, &repo)
        })
    }

    /// Runs `f` on `<home>/state.db`, opening it if needed.
    pub(crate) fn with_state<T>(&self, f: impl FnOnce(&State) -> Result<T>) -> Result<T> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(State::open(&self.home.join("state.db"))?);
        }
        f(guard.as_ref().expect("opened above"))
    }

    /// The worktree the hooks last saw `session`'s main agent working in, while that folder is
    /// still its root; for a session whose folder is in no worktree (decision 0010).
    fn followed(&self, session: &str) -> Option<Checkout> {
        self.with_state(|s| Ok(crate::hook::followed(s, session)))
            .ok()?
    }

    /// For a session whose folder `cwd` is in no worktree and that the hooks have not followed:
    /// the repo of the repo list whose main worktree is below `cwd` (`listed_below`), when it
    /// is the only served one there or the only one at all (a paused one, refused as from
    /// inside it), with the folder names of the paused ones passed over. Otherwise an error:
    /// naming the served ones when there are several, the paused ones when all are paused, else
    /// `e` and why. `follow` says whether the hooks can follow the session at all: the error
    /// promises the follow only then (M11).
    fn below(&self, cwd: &str, e: anyhow::Error, follow: bool) -> Result<(Checkout, Vec<String>)> {
        let roots = self
            .list()
            .map(|l| listed_below(&l, cwd))
            .unwrap_or_default();
        let pick = |served: bool| -> Vec<&str> {
            roots
                .iter()
                .filter(|r| r.1 == served)
                .map(|r| r.0.as_str())
                .collect()
        };
        let (served, paused) = (pick(true), pick(false));
        let names = |many: &[&str]| {
            let mut names = many[..many.len().min(NAMED)].join(", ");
            if many.len() > NAMED {
                names += &format!(", and {} more", many.len() - NAMED);
            }
            names
        };
        let why = if follow { UNFOLLOWED } else { UNFOLLOWABLE };
        let root = match (served.as_slice(), roots.as_slice()) {
            ([one], _) => *one,
            ([], [(one, _)]) => one.as_str(),
            ([], []) => bail!("{e:#}\n{why}"),
            ([], _) => bail!(
                "not inside a git worktree: {cwd}\nThe folder holds {} repos Beacon tracks, all \
                 paused: {}",
                paused.len(),
                names(&paused)
            ),
            (many, _) => {
                let then = if follow {
                    "Read a file of the repo you work in, or search with a path inside it, then \
                     call again; Beacon follows that repo."
                } else {
                    "Start the session inside the repo you work in."
                };
                bail!(
                    "not inside a git worktree: {cwd}\nThe folder holds {} repos Beacon tracks: \
                     {}\n{then}",
                    many.len(),
                    names(many)
                )
            }
        };
        let checkout = git::discover_fast(Path::new(root))
            .ok()
            .filter(|c| git::fold(&c.root) == git::fold(root))
            .ok_or_else(|| anyhow!("{e:#}\n{why}"))?;
        let passed = match served.len() {
            1 => paused
                .iter()
                .map(|p| p.rsplit('/').next().unwrap_or(p).to_string())
                .collect(),
            _ => Vec::new(),
        };
        Ok((checkout, passed))
    }

    /// Answers one request; `checkout` is set once the caller's worktree is found, for `read`
    /// `full_bytes` to the bytes of the whole files its targets resolved to, and `root_line`
    /// to the line naming the worktree when it was not found from the caller's folder (M4).
    fn answer(
        &self,
        method: &str,
        mut params: Value,
        checkout_out: &mut Option<Checkout>,
        full_bytes: &mut Option<u64>,
        root_line: &mut Option<String>,
    ) -> Result<Value> {
        let Some(cwd) = params["cwd"].as_str() else {
            bail!("the request has no cwd");
        };
        let mut lap = crate::trace::Lap::start();
        let found = git::discover_fast(Path::new(cwd));
        lap.lap("discover");
        // Only a folder in no worktree can lie above the answering one.
        let above = found.is_err();
        // The MCP process sends `follow: false` when Claude Code gave it no session id.
        let follow = params["follow"] != false;
        let checkout = match (found, params["session"].as_str()) {
            (Ok(c), _) => c,
            (Err(e), None) => return Err(e),
            (Err(e), Some(session)) => {
                let followed = if follow { self.followed(session) } else { None };
                lap.lap("follow");
                match followed {
                    Some(c) => {
                        // Paths all in another repo below the folder answer there (decision 0045).
                        let c = self
                            .list()
                            .ok()
                            .and_then(|l| {
                                crate::caller::beside_followed(&l, cwd, method, &params, &c)
                            })
                            .unwrap_or(c);
                        *root_line = Some(format!("repo root: {}", c.root));
                        c
                    }
                    None => {
                        let below = self.below(cwd, e, follow);
                        lap.lap("below");
                        // Where the folder picks no repo, the call's paths may (decision 0045).
                        let (c, paused) = match below {
                            Ok(b) => b,
                            Err(e) => match self
                                .list()
                                .map(|l| crate::caller::named(&l, cwd, method, &params))
                            {
                                Ok(crate::caller::Named::One(c)) => (c, Vec::new()),
                                Ok(crate::caller::Named::Many(roots)) => bail!(
                                    "{e:#}\nThe call's paths name more than one repo: {}",
                                    roots.join(", ")
                                ),
                                _ => return Err(e),
                            },
                        };
                        *root_line = Some(match paused.is_empty() {
                            true => format!("repo root: {}", c.root),
                            false => format!(
                                "repo root: {} (the one active repo here; paused: {})",
                                c.root,
                                paused.join(", ")
                            ),
                        });
                        c
                    }
                }
            }
        };
        // Absolute paths in another worktree of the repo are answered from it (decision 0044).
        let checkout = match crate::caller::by_path(method, &mut params, &checkout) {
            Some(c) => {
                *root_line = Some(format!("repo root: {}", c.root));
                c
            }
            None => checkout,
        };
        // Paths relative to a session folder above the worktree (decision 0045).
        if above {
            crate::caller::from_above(method, &mut params, &checkout);
        }
        let list = self.list()?;
        let json = params["json"] == true;
        if method != "status"
            && let Some(line) = self.refusal(&list, &checkout)
        {
            if json {
                return Ok(crate::json::error(crate::json::Code::NotServed, line));
            }
            return Ok(Value::String(line));
        }
        *checkout_out = Some(checkout.clone());
        if method == "note" {
            return self.note(&checkout, params);
        }
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Inner::open(&self.home, self.walk_every)?);
        }
        let inner = guard.as_mut().expect("opened above");
        lap.lap("lock");
        let home = &self.home;
        let text = match method {
            "index" => inner.index(home, &checkout)?,
            // When the worktree was last brought up to date, after bringing it up to date as the
            // tools do (decision 0050); `null` for a repo not served.
            "status" if json => {
                if self.refusal(&list, &checkout).is_some() {
                    return Ok(serde_json::json!({ "indexed_at": null }));
                }
                inner.setup(home, &checkout, Some(self.window))?;
                let at = inner.refreshed.get(&checkout.root).map(|(at, _)| {
                    let then = std::time::SystemTime::now() - at.elapsed();
                    let unix = then
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    crate::json::time(unix)
                });
                return Ok(serde_json::json!({ "indexed_at": at }));
            }
            "status" => {
                let (repo, _) = inner.setup(home, &checkout, None)?;
                let state = crate::repo::state_line(&list, &checkout.common_dir);
                inner.status(&checkout, &repo, &state)?
            }
            // Which of `pack` and `schema` can work here, for the MCP process's tool list
            // (decision 0010): from the stored view, and when that leaves one out, again after
            // the refresh the tools do (audit 14 C2); `null` before the first sync, which says
            // nothing yet.
            "offers" => {
                let mut offers = Value::Null;
                for window in [None, Some(self.window)] {
                    let (repo, _) = inner.setup(home, &checkout, window)?;
                    if inner.store.worktree_id(&checkout.root)?.is_none() {
                        return Ok(Value::Null);
                    }
                    let schema =
                        crate::schema::offered(&inner.store, &mut inner.schemas, &checkout, &repo)?;
                    let pack =
                        self.with_state(|s| crate::pack::offered(s, &checkout, &repo, home))?;
                    offers = serde_json::json!({ "pack": pack, "schema": schema });
                    if pack && schema {
                        break;
                    }
                }
                return Ok(offers);
            }
            "locate" => {
                let (repo, _) = inner.setup(home, &checkout, Some(self.window))?;
                inner.prune_if_due()?;
                let q = serde_json::from_value(params)?;
                crate::locate::locate(&inner.store, &checkout, &repo, &q)?
            }
            "read" => {
                let started = Instant::now();
                let (mut repo, _) = inner.setup(home, &checkout, Some(self.window))?;
                inner.prune_if_due()?;
                let session = params["session"].as_str().unwrap_or(crate::served::CLI);
                // Set when the call was paired with the pre-tool hook's record (decision 0020).
                let agent = params["agent"].as_str();
                let again = match &params["again"] {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    v => bail!("again must be true or false, not {v}"),
                };
                let req = serde_json::from_value(params.clone())?;
                *full_bytes = Some(0);
                let mut undo = self.served.begin();
                let mut missed = Vec::new();
                let mut answer = self.served.read(
                    session,
                    agent,
                    again,
                    &inner.store,
                    &checkout,
                    &repo,
                    &req,
                    &mut missed,
                    &mut undo,
                );
                // A target not in the view may be an untracked file made since the last walk:
                // when one is a regular file on disk written or made after the last walk
                // began, walk once and answer again if that found anything (decision 0047).
                let root = Path::new(&checkout.root);
                let walked = inner.walked.get(&checkout.root).map(|&(_, secs)| secs);
                let on_disk = missed.iter().any(|p| {
                    std::fs::symlink_metadata(root.join(p))
                        .is_ok_and(|m| m.is_file() && !walked.is_some_and(|w| before_walk(&m, w)))
                });
                if on_disk && !inner.walked_since(&checkout.root, started) {
                    let generation = inner.store.generation;
                    crate::trace::add("read_walk", 1);
                    (repo, _) = inner.setup_walked(home, &checkout)?;
                    if inner.store.generation != generation {
                        // What the first answer served is forgotten, so it is served again in
                        // full; what earlier calls served is not (eighth audit W1a), unless a
                        // forget came in meanwhile (second look X1).
                        self.served.undo(session, agent, undo);
                        answer = self.served.read(
                            session,
                            agent,
                            again,
                            &inner.store,
                            &checkout,
                            &repo,
                            &req,
                            &mut Vec::new(),
                            &mut self.served.begin(),
                        );
                    }
                }
                let (text, bytes) = answer?;
                *full_bytes = Some(bytes as u64);
                text
            }
            "pack" => {
                let (repo, _) = inner.setup(home, &checkout, Some(self.window))?;
                let r = serde_json::from_value(params)?;
                self.with_state(|state| {
                    crate::pack::pack(&inner.store, &checkout, &repo, home, state, &r)
                })?
            }
            "schema" => {
                let (repo, _) = inner.setup(home, &checkout, Some(self.window))?;
                let q = serde_json::from_value(params)?;
                crate::schema::schema(&inner.store, &mut inner.schemas, &checkout, &repo, &q)?
            }
            "impact" => {
                let t: crate::impact::Target = serde_json::from_value(params)?;
                // The uncommitted change is asked about right after an edit: no window, and its
                // new files are looked for.
                let (repo, _) = if t.target.trim() == crate::impact::CHANGED {
                    inner.setup_walked(home, &checkout)?
                } else {
                    inner.setup(home, &checkout, Some(self.window))?
                };
                inner.prune_if_due()?;
                let graphs = inner.graphs(&checkout)?;
                let store = &inner.store;
                if json {
                    return crate::impact::changed_json(
                        store,
                        &checkout,
                        &repo,
                        &crate::repo::name(home, &checkout),
                        &graphs.import,
                        &mut || graphs.symbols(store, &checkout),
                        &t,
                    );
                }
                crate::impact::impact_with(
                    store,
                    &checkout,
                    &repo,
                    &graphs.import,
                    &mut || graphs.symbols(store, &checkout),
                    &t,
                )?
            }
            _ => bail!("unknown method {method}"),
        };
        Ok(Value::String(text))
    }
}

impl Inner {
    fn open(home: &Path, walk_every: Duration) -> Result<Inner> {
        Ok(Inner {
            store: Store::open(&home.join("index.db"))?,
            refreshed: HashMap::new(),
            walked: HashMap::new(),
            profile_walk: HashSet::new(),
            walk_every,
            walk_now: false,
            touches: None,
            repos: HashMap::new(),
            pruned: None,
            schemas: Default::default(),
            graphs: Default::default(),
            next_key: 1,
            indexed_at: HashMap::new(),
            codes: HashMap::new(),
        })
    }

    /// What is kept for the worktree's graphs under its current `Cached` key, with the import
    /// graph built now when there is none. Call after `setup`.
    fn graphs(&mut self, checkout: &Checkout) -> Result<Arc<Graphs>> {
        let key = self.repos.get(&checkout.root).map_or(0, |c| c.key);
        let store = &self.store;
        self.graphs.get(&checkout.root, key, || {
            Ok(Graphs {
                import: crate::impact::Graph::build(store, checkout)?,
                symbols: OnceLock::new(),
                modules: OnceLock::new(),
            })
        })
    }

    /// The worktree's code files under its current `Cached` key, worked out now when there are
    /// none; `None` when it was never synced. Call after `setup`.
    fn code(&mut self, checkout: &Checkout, repo: &Repo) -> Result<Option<Arc<crate::hint::Code>>> {
        let key = self.repos.get(&checkout.root).map_or(0, |c| c.key);
        if let Some((k, code)) = self.codes.get(&checkout.root)
            && *k == key
        {
            return Ok(Some(code.clone()));
        }
        let Some(id) = self.store.worktree_id(&checkout.root)? else {
            return Ok(None);
        };
        let code = Arc::new(crate::hint::Code::of(&self.store, id, repo)?);
        self.codes
            .insert(checkout.root.clone(), (key, code.clone()));
        Ok(Some(code))
    }

    /// `beacon index`: refreshes the worktree now, then prunes the store.
    pub(crate) fn index(&mut self, home: &Path, checkout: &Checkout) -> Result<String> {
        let text = self.setup_walked(home, checkout)?.1;
        let p = self.prune()?;
        Ok(format!(
            "{text}\npruned {} worktrees, {} blobs",
            p.worktrees, p.blobs
        ))
    }

    /// Drops everything kept in memory for the worktree `root`, so its next call loads its
    /// profile again and refreshes.
    pub(crate) fn forget_root(&mut self, root: &str) {
        self.refreshed.remove(root);
        self.walked.remove(root);
        self.profile_walk.remove(root);
        self.repos.remove(root);
        self.schemas.forget(root);
        self.graphs.forget(root);
        self.indexed_at.remove(root);
        self.codes.remove(root);
    }

    /// Removes the worktree's view from the store and forgets it in memory; the next call from
    /// it syncs it afresh. Returns whether it was synced.
    pub(crate) fn drop_worktree(&mut self, root: &str) -> Result<bool> {
        self.forget_root(root);
        store::drop_worktree(&mut self.store, root)
    }

    /// The worktree's profile and modules, after refreshing it unless `window` is `None` or it
    /// was refreshed less than `window` ago; with the refresh's report, empty if there was
    /// none. A refresh walks for untracked files only when `walk_due` says so. The profile is reloaded when a profile file was added, changed or removed,
    /// and the modules are recomputed when the profile or the effective view changed.
    fn setup(
        &mut self,
        home: &Path,
        checkout: &Checkout,
        window: Option<Duration>,
    ) -> Result<(Arc<Repo>, String)> {
        let mut lap = crate::trace::Lap::start();
        let walk_now = std::mem::take(&mut self.walk_now);
        let root = &checkout.root;
        let stamp = profile::stamp(home, checkout);
        let cached = self.repos.get(root).filter(|c| c.stamp == stamp);
        let reloaded = cached.is_none();
        let loaded = match cached {
            Some(c) => c.repo.profile.clone(),
            None => profile::find(home, checkout)?,
        };
        lap.lap("profile");
        if reloaded {
            self.indexed_at.remove(root);
            self.profile_walk.insert(root.clone());
        }
        let stale = window.is_some_and(|w| {
            self.refreshed
                .get(root)
                .is_none_or(|(at, _)| at.elapsed() >= w)
        });
        let report = if stale {
            let never = |p: &str| loaded.as_ref().is_some_and(|l| l.never_indexed(p));
            // The schema source is read through the view whatever `never_index` says.
            let source = loaded
                .as_ref()
                .and_then(|l| l.profile.schema.source.as_deref());
            let unsynced = |p: &str| never(p) && source != Some(p);
            let walk = self.walk_due(home, root, walk_now);
            let report = self.refresh(checkout, &unsynced, &never, walk)?;
            lap.lap("refresh");
            report
        } else {
            String::new()
        };
        let generation = self.store.generation;
        if !reloaded
            && let Some(c) = self.repos.get(root)
            && c.generation == generation
        {
            lap.lap("modules");
            return Ok((c.repo.clone(), report));
        }
        let files = match self.store.worktree_id(root)? {
            Some(id) => store::files_shared(&self.store, id)?,
            None => Arc::new(Vec::new()),
        };
        let mut hasher = DefaultHasher::new();
        for f in files.iter() {
            (&f.path, f.hash, f.indexed).hash(&mut hasher);
        }
        let view = hasher.finish();
        if !reloaded
            && let Some(c) = self.repos.get_mut(root)
            && c.view == view
        {
            c.generation = generation;
            lap.lap("modules");
            return Ok((c.repo.clone(), report));
        }
        let modules = crate::modules::compute(loaded.as_ref(), checkout, &files)?;
        let repo = Arc::new(Repo::new(loaded, modules, &files));
        self.next_key += 1;
        self.repos.insert(
            root.clone(),
            Cached {
                stamp,
                generation,
                view,
                key: self.next_key,
                repo: repo.clone(),
            },
        );
        lap.lap("modules");
        Ok((repo, report))
    }

    pub(crate) fn prune(&mut self) -> Result<store::PruneStats> {
        let mut lap = crate::trace::Lap::start();
        let p = store::prune(&mut self.store)?;
        lap.lap("prune");
        self.pruned = Some(Instant::now());
        if p.worktrees > 0 {
            // Nothing kept for a worktree whose folder is gone is asked for again.
            let mut roots: Vec<String> = self.repos.keys().cloned().collect();
            roots.extend(self.refreshed.keys().cloned());
            roots.extend(self.graphs.roots().into_iter().map(String::from));
            for root in roots {
                if self.store.worktree_id(&root)?.is_none() {
                    self.forget_root(&root);
                }
            }
        }
        Ok(p)
    }

    /// Prunes when this daemon has not pruned yet or last did an hour ago or more.
    fn prune_if_due(&mut self) -> Result<()> {
        if self.pruned.is_none_or(|at| at.elapsed() >= PRUNE_EVERY) {
            self.prune()?;
        }
        Ok(())
    }

    /// As `setup`, refreshing now and walking for untracked files whatever `walk_due` says.
    fn setup_walked(&mut self, home: &Path, checkout: &Checkout) -> Result<(Arc<Repo>, String)> {
        self.walk_now = true;
        self.setup(home, checkout, Some(Duration::ZERO))
    }

    /// Why a refresh of the worktree `root` walks for untracked files now, `None` when it need
    /// not (decision 0047): asked to (`now`), its first walk in this daemon, its profile
    /// reloaded since its last walk, its last walk `walk_every` old or more, or a write the
    /// hooks recorded in it since its last walk started.
    fn walk_due(&mut self, home: &Path, root: &str, now: bool) -> Option<&'static str> {
        if now {
            return Some("now");
        }
        let Some(&(at, secs)) = self.walked.get(root) else {
            return Some("first");
        };
        if self.profile_walk.contains(root) {
            Some("profile")
        } else if at.elapsed() >= self.walk_every {
            Some("age")
        } else if self.written(home, root, secs) {
            Some("write")
        } else {
            None
        }
    }

    /// Whether the hooks recorded, at or after `since` (Unix seconds), an edit in the worktree
    /// `root` or a shell call from a folder in it. No file means no write; a file that cannot be
    /// opened or asked counts as a write, and a failed query drops the connection so the next
    /// call opens it again.
    fn written(&mut self, home: &Path, root: &str, since: i64) -> bool {
        if self.touches.is_none() {
            match State::open_read_only(&home.join("state.db")) {
                Ok(state) => self.touches = state,
                Err(_) => return true,
            }
        }
        let Some(state) = &self.touches else {
            return false;
        };
        let asked = state.conn().query_row(
            "SELECT EXISTS(SELECT 1 FROM touch WHERE time >= ?1 AND worktree = ?2
             AND (action = 'edit' OR tool IN ('Bash', 'PowerShell')))",
            rusqlite::params![since, root],
            |r| r.get(0),
        );
        asked.unwrap_or_else(|_| {
            self.touches = None;
            true
        })
    }

    /// Whether a walk for untracked files of the worktree `root` started at or after `t`.
    fn walked_since(&self, root: &str, t: Instant) -> bool {
        self.walked.get(root).is_some_and(|(at, _)| *at >= t)
    }

    /// Syncs the worktree's view and indexes its new blobs; the sync does not read a file
    /// `unsynced` accepts (nor give it an overlay row), the indexer one `never` accepts, and
    /// looks for untracked files when `walk` gives a reason or the git index changed (trace
    /// `walk=index`). Returns what `beacon index` prints.
    fn refresh(
        &mut self,
        checkout: &Checkout,
        unsynced: &dyn Fn(&str) -> bool,
        never: &dyn Fn(&str) -> bool,
        walk: Option<&'static str>,
    ) -> Result<String> {
        let start = Instant::now();
        let secs = crate::note::now();
        let s = store::sync_except(&mut self.store, checkout, unsynced, walk.is_some())?;
        let reason = match (walk, s.walked) {
            (Some(why), _) => why,
            (None, true) => "index",
            (None, false) => "skip",
        };
        crate::trace::add("walk", reason);
        if s.walked {
            self.walked.insert(checkout.root.clone(), (start, secs));
            self.profile_walk.remove(&checkout.root);
        }
        let synced = start.elapsed().as_millis();
        let mut lap = crate::trace::Lap::start();
        let root = &checkout.root;
        let i = if self.indexed_at.get(root) == Some(&self.store.generation) {
            crate::index::IndexStats::default()
        } else {
            self.indexed_at.remove(root);
            let i = crate::index::index_worktree_except(&mut self.store, checkout, never)?;
            if i.left_pending == 0 {
                self.indexed_at.insert(root.clone(), self.store.generation);
            }
            i
        };
        lap.lap("index");
        crate::trace::add("indexed", i.indexed + i.skipped + i.left_pending);
        let entry = self
            .refreshed
            .entry(checkout.root.clone())
            .or_insert((Instant::now(), 0));
        *entry = (Instant::now(), entry.1 + 1);
        let left_out: String = s
            .left_out
            .iter()
            .map(|f| format!("\n{}", left_out_line(f)))
            .collect();
        Ok(format!(
            "synced {}: index {}, {} tracked, {} tracked changed, {} overlay, {} new blobs, {synced} ms{left_out}\n\
             indexed {} blobs, {} skipped, {} left pending, {} symbols, {} import edges, {} doc sections, {} ms",
            checkout.root,
            if s.index_reread {
                "reread"
            } else {
                "unchanged"
            },
            s.tracked,
            s.tracked_changed,
            s.overlay,
            s.new_blobs,
            i.indexed,
            i.skipped,
            i.left_pending,
            i.symbols,
            i.import_edges,
            i.doc_sections,
            i.millis
        ))
    }

    /// What the store knows about the worktree, without refreshing it.
    fn status(&self, checkout: &Checkout, repo: &Repo, state: &str) -> Result<String> {
        let mut out = format!(
            "repo: {}\nworktree: {}\nstate: {state}",
            checkout.common_dir, checkout.root
        );
        match &repo.profile {
            Some(l) => out.push_str(&format!("\nprofile: {}", l.file.display())),
            None => out.push_str("\nprofile: none"),
        }
        match repo.adapter() {
            Some(a) => out.push_str(&format!("\nmodules: {} ({})", repo.modules.len(), a.name())),
            None => out.push_str("\nmodules: none"),
        }
        let Some(id) = self.store.worktree_id(&checkout.root)? else {
            out.push_str("\nnever synced; run `beacon index`");
            return Ok(out);
        };
        let info = store::worktree_info(&self.store, id)?;
        let refreshes = self.refreshed.get(&checkout.root).map_or(0, |r| r.1);
        let index_bytes = std::fs::metadata(self.store.conn.path().unwrap_or_default())?.len();
        // Shown only when there are some, so the line reads as before otherwise.
        let excluded = match info.excluded {
            0 => String::new(),
            n => format!("{n} never indexed by the profile, "),
        };
        out.push_str(&format!(
            "\ntracked files: {}\noverlay entries: {}\n\
             blobs: {} known, {} indexed, {} skipped, {excluded}{} not yet indexed\n\
             symbols: {}\ndoc sections: {}\nindex file: {:.1} MB\n\
             refreshes by this daemon: {refreshes}",
            info.tracked,
            info.overlay,
            info.blobs,
            info.indexed,
            info.skipped,
            info.unindexed,
            info.symbols,
            info.doc_sections,
            index_bytes as f64 / 1_048_576.0
        ));
        for folder in &info.left_out {
            out.push_str(&format!("\n{}", left_out_line(folder)));
        }
        Ok(out)
    }
}

/// The session id Claude Code gave the MCP process the request came from: its `session`,
/// unless the process said it had to make one up (`follow: false`). `None` from the command
/// line and the hooks' own requests.
fn given_session(params: &Value) -> Option<&str> {
    params["session"]
        .as_str()
        .filter(|_| params["follow"] != false)
}

/// Whether a session whose folder `cwd` is in no worktree has Beacon's tools (decision 0010,
/// fourth audit M6): a served listed repo lies below `cwd`, or `followed` says the hooks had
/// followed the session when its MCP process started. The MCP process decides it once at its
/// start; the pre-tool hook speaks in such a folder only under the same rule (second look F1),
/// and a clear or compact there forgets only then (F3).
pub(crate) fn offers_tools(
    list: &crate::registry::List,
    cwd: &str,
    followed: impl FnOnce() -> bool,
) -> bool {
    listed_below(list, cwd).iter().any(|(_, served)| *served) || followed()
}

/// The main worktree roots of the listed repos below the folder `cwd`, each with whether its
/// repo is served (decision 0010). Only main worktrees count, not linked ones. Paths compare
/// by `git::fold`: on Linux by case too (M12). None when `cwd` is the user's home folder or a
/// filesystem root (M12): a session started there may work anywhere, and a lone repo far below
/// says nothing about where.
pub(crate) fn listed_below(list: &crate::registry::List, cwd: &str) -> Vec<(String, bool)> {
    let Ok(folder) = git::identity(Path::new(cwd)) else {
        return Vec::new();
    };
    let home = dirs::home_dir().and_then(|h| git::identity(&h).ok());
    if !may_guess_from(&folder, home.as_deref()) {
        return Vec::new();
    }
    let prefix = format!("{}/", git::fold(folder.trim_end_matches('/')));
    list.repos
        .iter()
        .filter_map(|entry| {
            let root = crate::repo::main_root(&entry.path.replace('\\', "/"))?;
            (git::fold(&root).starts_with(&prefix) && Path::new(&root).is_dir())
                .then(|| (root, list.serves(&entry.path)))
        })
        .collect()
}

/// Whether a repo below `folder` (as `git::identity` writes it) may be guessed: not when it is
/// `home` or a filesystem root (`/`, `C:/`, `//server/share`).
fn may_guess_from(folder: &str, home: Option<&str>) -> bool {
    let f = folder.trim_end_matches('/');
    let drive = f.len() == 2 && f.as_bytes()[1] == b':';
    let share = f
        .strip_prefix("//")
        .is_some_and(|rest| rest.split('/').filter(|s| !s.is_empty()).count() <= 2);
    let root = f.is_empty() || drive || share;
    !root && home.is_none_or(|h| git::fold(h.trim_end_matches('/')) != git::fold(f))
}

/// How `beacon index` and `beacon status` name an untracked folder the sync left out.
fn left_out_line(folder: &str) -> String {
    format!(
        "left out {folder}/: more than {} untracked files",
        git::UNTRACKED_FOLDER_LIMIT
    )
}

/// Whether the file of `m` was last written or made (the later of its modified and created
/// times) [`WALK_MARGIN`] or more before the second `walked` (Unix seconds) in which a walk for
/// untracked files started: that walk passed it, so walking again for it would add nothing
/// (second look X3). False when the file has no time.
fn before_walk(m: &std::fs::Metadata, walked: i64) -> bool {
    let Ok(modified) = m.modified() else {
        return false;
    };
    let latest = m.created().map_or(modified, |c| c.max(modified));
    let start = std::time::UNIX_EPOCH + Duration::from_secs(walked.max(0) as u64);
    latest + WALK_MARGIN <= start
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    /// Fourth audit M12: no guess from the home folder or a filesystem root; folders below
    /// them are fine.
    #[test]
    fn m12_no_guess_from_the_home_folder_or_a_filesystem_root() {
        let home = Some("C:/Users/me");
        for root in [
            "/",
            "C:/",
            "c:",
            "//server/share",
            "//server/share/",
            "C:/Users/me",
        ] {
            assert!(!may_guess_from(root, home), "{root}");
        }
        assert!(!may_guess_from("c:/users/ME/", home));
        assert!(!may_guess_from("/home/me", Some("/home/me")));
        for below in [
            "C:/Users/me/ws",
            "/home/me/ws",
            "//server/share/ws",
            "D:/ws",
        ] {
            assert!(may_guess_from(below, home), "{below}");
        }
        // On Linux a folder that differs in case is another folder.
        assert!(may_guess_from("/home/Me", Some("/home/me")));
    }

    /// Fourth audit M12: paths compare by case unless they are Windows paths.
    #[test]
    fn m12_paths_compare_by_case_except_windows_ones() {
        assert_ne!(git::fold("/data/Work/x"), git::fold("/data/work/x"));
        assert_eq!(git::fold("C:/Work/x"), git::fold("c:/work/X"));
        assert_eq!(git::fold("//Server/Share"), git::fold("//server/share"));
    }

    /// Import graphs share the bound of the symbol graphs, and a prune that removes a worktree
    /// drops what was kept for it (second audit G12).
    #[test]
    fn import_graphs_are_bounded_and_dropped_by_prune() {
        let dir = std::env::temp_dir().join(format!("beacon-ops-keep-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let repo = dir.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        git(&repo, &["init", "-q"]);
        for (k, v) in [
            ("core.autocrlf", "false"),
            ("user.name", "t"),
            ("user.email", "t@example.com"),
        ] {
            git(&repo, &["config", k, v]);
        }
        std::fs::write(repo.join("src/a.ts"), "export const a = 1;\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        let mut roots = vec![repo.clone()];
        for i in 0..crate::symgraph::KEEP {
            let wt = dir.join(format!("wt{i}"));
            git(&repo, &["worktree", "add", "-q", wt.to_str().unwrap()]);
            roots.push(wt);
        }
        let ops = Ops::open(&dir.join("home")).unwrap();
        let mut found = Vec::new();
        for root in &roots {
            let cwd = root.to_string_lossy();
            ops.handle(
                "impact",
                serde_json::json!({"cwd": cwd, "target": "src/a.ts"}),
            )
            .unwrap();
            found.push(git::discover(root).unwrap().root);
        }
        let kept = |ops: &Ops| -> Vec<String> {
            ops.with_inner(|inner| Ok(inner.graphs.roots().into_iter().map(String::from).collect()))
                .unwrap()
        };
        assert_eq!(kept(&ops), found[1..]);
        // The last worktree's folder goes; `index` from the main checkout prunes it.
        std::fs::remove_dir_all(roots.last().unwrap()).unwrap();
        ops.handle("index", serde_json::json!({"cwd": repo.to_string_lossy()}))
            .unwrap();
        let after = kept(&ops);
        assert!(!after.contains(found.last().unwrap()), "{after:?}");
        assert_eq!(after.len(), crate::symgraph::KEEP - 1);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
