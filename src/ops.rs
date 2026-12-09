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
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Default for `BEACON_REFRESH_MS`.
const REFRESH_MS: u64 = 2000;
/// Longest wait for a busy `state.db` when the daemon reads the hooks' touch log, which it
/// does holding the store's lock; a read that gives up counts as a write (decision 0083).
const TOUCH_BUSY: Duration = Duration::from_millis(50);

/// Default for `BEACON_WALK_MS`: a refresh walks for untracked files when the last walk is this
/// old, even with no write the hooks recorded (decision 0047).
const WALK_MS: u64 = 30_000;

/// How much earlier than the second a walk started a file's time must be for `read` to take
/// that walk as having seen it: file times kept in whole or two seconds, and a file clock a
/// tick behind the system's, can put a file written just after the walk began before it.
const WALK_MARGIN: Duration = Duration::from_secs(2);

/// The automatic refresh prunes the store at most this often.
const PRUNE_EVERY: Duration = Duration::from_secs(3600);

/// A request that takes this long or longer writes its trace line to `daemon.log` even
/// without `BEACON_TRACE=1` (decision 0024).
pub(crate) const SLOW: Duration = Duration::from_millis(250);

/// The background thread waits at most this long for no request to be in progress before it
/// takes the store's lock anyway (decision 0047, audit 14 S2). A burst of calls passes well
/// within it, and the walks it serves fall due only every 30 seconds; past it, requests
/// that keep overlapping wait for one walk on the lock, as they did when the walk ran inside
/// a request, instead of putting it off for as long as they go on.
const IDLE_WAIT: Duration = Duration::from_secs(1);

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

/// The most finished `impact --changed` answers kept, over all worktrees (decision 0055).
const CHANGED_ANSWERS: usize = 32;

/// The most idle read connections kept for the next answers (decision 0062); more are opened
/// while more answers run at once, and closed when they end.
const READERS: usize = 8;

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
    /// `BEACON_TRACE=1`: one trace line per request in `<home>/daemon.log`, not only for the
    /// requests that took `SLOW` or longer.
    trace: bool,
    /// `BEACON_TEST_SLEEP` set (tests only): the method `test.sleep` exists.
    test_sleep: bool,
    /// What each session was served by `read` and `occurrences`.
    pub(crate) served: crate::served::Served,
    /// The contents `occurrences` read, by blob hash (decision 0079).
    pub(crate) texts: crate::occurrences::Texts,
    /// The notes the pre-tool hook sent each session.
    pub(crate) hints: crate::hint::Hints,
    /// The agents of each session the stop hook's note was given to (decision 0084).
    pub(crate) stops: crate::stop::Stops,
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
    /// Worktrees to bring up to date on the background thread, outside the requests.
    later: Arc<Later>,
    /// The worktrees being refreshed now.
    flights: Flights,
    /// The worktrees whose import graph an answer is building now (decision 0062).
    building: Flights,
    /// The worktrees whose `impact --changed` answer an answer is working out now.
    changing: Flights,
    /// The idle read connections answers take their snapshots on (decision 0062). Its lock is
    /// held only to take or give back one.
    readers: Mutex<Vec<rusqlite::Connection>>,
    /// What the page's answers keep between calls (decision 0065).
    pub(crate) page: crate::stats::PageKept,
}

/// An answer's view of the store (decision 0062): a read connection in one read transaction,
/// begun while the store's lock was held (`Ops::release`), so it reads the state the counters
/// it keeps describe, and answered from with the lock released, beside other answers and the
/// writer. Dropping it ends the transaction and gives the connection back.
pub(crate) struct Snapshot<'a> {
    readers: &'a Mutex<Vec<rusqlite::Connection>>,
    store: Option<Store>,
    /// The worktree's `Cached` key and change counter as the snapshot began: what the answer
    /// works out is kept under that key only while both are still the worktree's.
    key: u64,
    generation: u64,
    /// When the worktree's last walk for untracked files began, as the snapshot began.
    walked: Option<(Instant, i64)>,
}

impl Deref for Snapshot<'_> {
    type Target = Store;

    fn deref(&self) -> &Store {
        self.store.as_ref().expect("held until dropped")
    }
}

impl Drop for Snapshot<'_> {
    fn drop(&mut self) {
        if let Some(conn) = self.store.take().and_then(Store::end_snapshot) {
            let mut idle = self.readers.lock().unwrap_or_else(|e| e.into_inner());
            if idle.len() < READERS {
                idle.push(conn);
            }
        }
    }
}

/// How a call brings its worktree up to date before it answers.
#[derive(Clone, Copy, Default)]
struct Fresh {
    /// Refresh when the last refresh ended this long ago or longer; `None`: not for its age.
    window: Option<Duration>,
    /// Refresh, walking for untracked files, unless a walk began after the call did.
    walk: bool,
    /// Refresh itself even when another call's refresh began after it (`beacon index`, which
    /// prints what its refresh did).
    own: bool,
    /// The background thread's refresh, with how many times its root had been dropped when the
    /// thread took it: a walk due by age runs now.
    queued: Option<u64>,
}

impl Fresh {
    /// As the tools refresh: at most once per `window`.
    fn every(window: Duration) -> Fresh {
        Fresh {
            window: Some(window),
            ..Fresh::default()
        }
    }

    /// Now, with the walk for untracked files.
    const WALKED: Fresh = Fresh {
        window: None,
        walk: true,
        own: false,
        queued: None,
    };
}

/// The worktrees whose refresh is in progress, by root: one refresh at a time per worktree
/// (decision 0060). Its lock is held only for a look-up or a change, never while the store's
/// lock is taken.
#[derive(Default)]
struct Flights {
    roots: Mutex<HashSet<String>>,
    done: Condvar,
    /// Tests only: how many times a call waited for another's refresh.
    #[cfg(test)]
    waits: std::sync::atomic::AtomicUsize,
}

/// A refresh in progress. Dropping it, whether the refresh succeeded, failed or panicked, ends
/// it and wakes the calls waiting for it.
struct Flight<'a> {
    flights: &'a Flights,
    root: String,
}

impl Flights {
    fn roots(&self) -> MutexGuard<'_, HashSet<String>> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn running(&self, root: &str) -> bool {
        self.roots().contains(root)
    }

    /// Starts the refresh of `root`; call under the store's lock, once `running` said none runs.
    fn start(&self, root: &str) -> Flight<'_> {
        self.roots().insert(root.to_string());
        Flight {
            flights: self,
            root: root.to_string(),
        }
    }

    /// Waits until no refresh of `root` is in progress.
    fn wait(&self, root: &str) {
        #[cfg(test)]
        self.waits
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mut roots = self.roots();
        while roots.contains(root) {
            roots = self.done.wait(roots).unwrap_or_else(|e| e.into_inner());
        }
    }
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        self.flights.roots().remove(&self.root);
        self.flights.done.notify_all();
    }
}

/// The store and the in-memory caches, locked. The trace's `held` is how long, once per hold
/// (decision 0060).
pub(crate) struct Held<'a> {
    guard: MutexGuard<'a, Option<Inner>>,
    since: Instant,
}

impl Deref for Held<'_> {
    type Target = Inner;

    fn deref(&self) -> &Inner {
        self.guard.as_ref().expect("opened by lock_inner")
    }
}

impl DerefMut for Held<'_> {
    fn deref_mut(&mut self) -> &mut Inner {
        self.guard.as_mut().expect("opened by lock_inner")
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let ms = self.since.elapsed().as_secs_f64() * 1000.0;
        crate::trace::add("held", format_args!("{ms:.1}"));
    }
}

/// Tests only: what `BEFORE_SCAN` runs.
#[cfg(test)]
type ScanHook = Box<dyn FnMut(&str)>;

#[cfg(test)]
thread_local! {
    /// Tests only: run on this thread with the worktree's root when a refresh's scan begins,
    /// without the store's lock.
    static BEFORE_SCAN: std::cell::RefCell<Option<ScanHook>> =
        const { std::cell::RefCell::new(None) };
    /// Tests only: run on this thread, with an empty root, between two batches of a clearing
    /// (`Ops::reformat`), the store's lock released.
    static BEFORE_REFORMAT: std::cell::RefCell<Option<ScanHook>> =
        const { std::cell::RefCell::new(None) };
    /// Tests only: run on this thread with the worktree's root (empty for a snapshot of no
    /// worktree) when an answer's snapshot has begun, the store's lock released.
    static BEFORE_ANSWER: std::cell::RefCell<Option<ScanHook>> =
        const { std::cell::RefCell::new(None) };
}

/// The worktrees `Ops::refresh_queued` brings up to date after the answers: the ones the
/// pre-tool hook asked about, those whose walk for untracked files a request left because it
/// was due only by age, and those whose request found the prune due (decisions 0014 and 0047).
#[derive(Default)]
pub(crate) struct Later {
    queue: Mutex<Queue>,
    added: Condvar,
}

#[derive(Default)]
struct Queue {
    checkouts: Vec<Checkout>,
    /// Per worktree root: how many times `repo forget` or `repo remove` dropped it.
    dropped: HashMap<String, u64>,
}

impl Later {
    /// Queues the worktree, once however often it is asked for before the thread takes it.
    fn push(&self, checkout: &Checkout) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        if !queue.checkouts.iter().any(|c| c.root == checkout.root) {
            queue.checkouts.push(checkout.clone());
            self.added.notify_one();
        }
    }

    /// Waits for the next queued worktree; with how many times its root had been dropped then.
    fn pop(&self) -> (Checkout, u64) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        while queue.checkouts.is_empty() {
            queue = self.added.wait(queue).unwrap_or_else(|e| e.into_inner());
        }
        let checkout = queue.checkouts.remove(0);
        let dropped = queue.dropped.get(&checkout.root).copied().unwrap_or(0);
        (checkout, dropped)
    }

    /// For a worktree `repo forget` or `repo remove` dropped: takes it out of the queue, and
    /// makes the thread skip it if it took it already (audit 14 S1).
    fn drop_root(&self, root: &str) {
        let mut queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.checkouts.retain(|c| c.root != root);
        *queue.dropped.entry(root.to_string()).or_default() += 1;
    }

    /// Whether `root` was dropped since `pop` gave it with `dropped`.
    fn dropped_since(&self, root: &str, dropped: u64) -> bool {
        let queue = self.queue.lock().unwrap_or_else(|e| e.into_inner());
        queue.dropped.get(root).copied().unwrap_or(0) != dropped
    }
}

pub(crate) struct Inner {
    pub(crate) store: Store,
    /// Per worktree root: what this daemon keeps for it.
    worktrees: HashMap<String, Worktree>,
    walk_every: Duration,
    /// Shared with `Ops`: the background thread's queue.
    later: Arc<Later>,
    /// `<home>/state.db` opened read-only, for the writes the hooks recorded; opened when first
    /// needed and while there is none.
    touches: Option<State>,
    /// When this daemon last pruned the store.
    pruned: Option<Instant>,
    /// Per worktree root: its parsed schema source, shared with the answers that use it.
    schemas: Arc<crate::schema::Cache>,
    /// The graphs of the last few worktrees asked about, each with the key of the `Cached`
    /// entry it was built under.
    graphs: crate::symgraph::Cache<Graphs>,
    /// The key the next `Cached` entry or `Worktree` gets.
    next_key: u64,
    /// The last `CHANGED_ANSWERS` finished `impact --changed` answers, most recently used last,
    /// each as its text: a `Value` takes 9 to 10 times as much memory (decision 0055).
    changed: Vec<(ChangedKey, Arc<str>)>,
}

/// What the daemon keeps in memory for one worktree. `Inner::forget_root` drops it whole.
#[derive(Default)]
struct Worktree {
    /// Given to this entry only: a refresh that finds another entry (its root forgotten
    /// meanwhile) writes nothing more (decision 0060).
    born: u64,
    /// When its last refresh ended and how many times this daemon refreshed it.
    refreshed: Option<(Instant, u64)>,
    /// The touch log's last row id when its last refresh began: a write the hooks record in
    /// it after that ends its refresh window (decision 0083).
    writes_seen: i64,
    /// When its last walk for untracked files began, as an instant and in Unix seconds (the
    /// time of the hooks' rows).
    walked: Option<(Instant, i64)>,
    /// Its profile was reloaded since its last walk; a call that loads the profile without
    /// refreshing leaves the walk to the next refresh.
    profile_walk: bool,
    /// Its profile and modules.
    cached: Option<Cached>,
    /// Its change counter right after an indexing run that left nothing pending and that no
    /// other write to its blobs overlapped, under the profile still loaded. While the counter
    /// is the same, indexing again would find nothing to do (decision 0058).
    indexed_at: Option<u64>,
    /// Its code files for `hint` and `brief`, with the key of the `Cached` entry they were
    /// worked out under.
    code: Option<(u64, Arc<crate::hint::Code>)>,
}

/// What decides an `impact --changed` answer (decision 0055): the worktree, its `Cached` key
/// after the call's own refresh (its profile, and every path of its view with its content and
/// indexed state), `HEAD`'s commit, the base's commit, and the call's options.
#[derive(PartialEq)]
struct ChangedKey {
    root: String,
    view: u64,
    head: Option<String>,
    base: Option<String>,
    target: crate::impact::Target,
    json: bool,
}

/// A worktree's profile and modules, and what they were worked out from.
struct Cached {
    /// The profile files as they were when the profile was loaded.
    stamp: Stamp,
    /// The worktree's change counter when the modules were last checked (decision 0058).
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
/// once asked for, the module graph's answer once asked for (it depends on the modules, which
/// the key covers), and the card map's answers per level asked for (decision 0080).
pub(crate) struct Graphs {
    pub(crate) import: crate::impact::Graph,
    symbols: OnceLock<Arc<crate::symgraph::SymbolGraph>>,
    /// `graph.modules`'s answer.
    pub(crate) modules: OnceLock<Value>,
    /// `graph.board`'s answers by level, without what changed against `HEAD`.
    pub(crate) board: crate::board::Kept,
}

impl Graphs {
    /// The symbol graph, built on first need; kept only when no read of a view file of the
    /// worktree missed while it was built (audit 20 N1). `store` is a snapshot at the key these
    /// graphs were built for (decision 0062): any snapshot at that key holds the same view,
    /// profile and indexed state.
    pub(crate) fn symbols(
        &self,
        store: &Store,
        checkout: &Checkout,
    ) -> Result<Arc<crate::symgraph::SymbolGraph>> {
        if let Some(g) = self.symbols.get() {
            return Ok(g.clone());
        }
        let mut lap = crate::trace::Lap::start();
        let missed = crate::locate::missed_reads(&checkout.root);
        let g = Arc::new(crate::symgraph::SymbolGraph::build(
            store,
            checkout,
            &self.import,
        )?);
        lap.lap("symbol_graph");
        if crate::locate::missed_reads(&checkout.root) != missed {
            return Ok(g);
        }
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
            test_sleep: std::env::var_os("BEACON_TEST_SLEEP").is_some(),
            served: Default::default(),
            texts: Default::default(),
            hints: Default::default(),
            stops: Default::default(),
            gates: Default::default(),
            callers: Default::default(),
            list: Mutex::new(None),
            ui: Mutex::new(None),
            started: Instant::now(),
            gate: Default::default(),
            later: Default::default(),
            flights: Default::default(),
            building: Default::default(),
            changing: Default::default(),
            readers: Mutex::new(Vec::new()),
            page: Default::default(),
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
        self.later.push(checkout);
    }

    /// Brings each queued worktree up to date as the tools do, at most once per refresh window
    /// except that a walk for untracked files due by age runs whatever the window, then prunes
    /// the store when that is due; while its repo is served. Runs for the daemon's life on a
    /// thread of its own, each refresh once no request is in progress (so it starts after the
    /// answer of the request that queued it) or `IDLE_WAIT` has passed, and through the request
    /// gate, so a stopping daemon waits for it. A worktree `repo forget` or `repo remove`
    /// dropped after it was queued is skipped; a failure is written to `daemon.log`.
    pub fn refresh_queued(&self) {
        loop {
            let (checkout, dropped) = self.later.pop();
            let waited = Instant::now();
            while !self.gate.idle() && waited.elapsed() < IDLE_WAIT {
                std::thread::sleep(Duration::from_millis(10));
            }
            let result = self.gate.call("refresh", || {
                self.traced("refresh", || {
                    if self.refusal(&self.list()?, &checkout).is_none() {
                        self.setup_queued(&checkout, dropped)?;
                    }
                    Ok(Value::Null)
                })
            });
            if let Some(Err(e)) = result {
                crate::daemon::write_log(
                    &self.home.join("daemon.log"),
                    &format!("error: background refresh {}: {e:#}", checkout.root),
                );
            }
        }
    }

    /// The store and the in-memory caches, locked, with `index.db` opened if needed and the
    /// overlay stats answers found stale dropped; the trace's `lock` is the wait for the lock
    /// and the opening.
    fn lock_inner(&self) -> Result<Held<'_>> {
        let mut lap = crate::trace::Lap::start();
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Inner::open(
                &self.home,
                self.walk_every,
                self.later.clone(),
            )?);
        }
        lap.lap("lock");
        let held = Held {
            guard,
            since: Instant::now(),
        };
        held.store.drop_stale_stats()?;
        Ok(held)
    }

    /// Clears what is left of the contents indexed under another format of their language than
    /// this build's (decision 0067), one batch per hold of the store's lock, so that an answer
    /// meanwhile waits for one batch at most; the end is written to `daemon.log`.
    fn reformat<'a>(&'a self, mut held: Held<'a>) -> Result<Held<'a>> {
        while held.store.reformatting() {
            if let Some(done) = held.store.reformat_batch()? {
                crate::daemon::write_log(&self.home.join("daemon.log"), &done.to_string());
            }
            drop(held);
            #[cfg(test)]
            BEFORE_REFORMAT.with(|h| {
                if let Some(h) = h.borrow_mut().as_mut() {
                    h("")
                }
            });
            std::thread::yield_now();
            held = self.lock_inner()?;
        }
        Ok(held)
    }

    /// Begins a snapshot of the store for an answer about the worktree `root` (empty for none)
    /// on a read connection, then releases the store's lock: no write commits between the
    /// snapshot and the counters and keys it keeps (decision 0062).
    fn release<'a>(&'a self, held: Held<'a>, root: &str) -> Result<Snapshot<'a>> {
        let idle = self.readers.lock().unwrap_or_else(|e| e.into_inner()).pop();
        let conn = match idle {
            Some(conn) => conn,
            None => Store::read_connection(&self.home.join("index.db"))?,
        };
        let store = held.store.snapshot(conn)?;
        let id = held.store.worktree_id(root)?;
        let snapshot = Snapshot {
            readers: &self.readers,
            store: Some(store),
            key: held.cached(root).map_or(0, |c| c.key),
            generation: id.map_or(0, |id| held.store.generation(id)),
            walked: held.worktrees.get(root).and_then(|w| w.walked),
        };
        drop(held);
        #[cfg(test)]
        BEFORE_ANSWER.with(|h| {
            if let Some(h) = h.borrow_mut().as_mut() {
                h(root)
            }
        });
        Ok(snapshot)
    }

    /// The worktree's profile and modules and a snapshot for the answer, after bringing it up
    /// to date as `how` asks (`setup`), the store's lock released; with `prune`, the worktree
    /// is queued for the cleanup when it is due.
    fn answer_setup(
        &self,
        checkout: &Checkout,
        how: Fresh,
        prune: bool,
    ) -> Result<(Snapshot<'_>, Arc<Repo>)> {
        let (held, repo, _) = self.setup(checkout, how)?;
        if prune {
            held.prune_later(checkout);
        }
        Ok((self.release(held, &checkout.root)?, repo))
    }

    /// Runs `f` on a snapshot of the store, for an answer about no one worktree.
    pub(crate) fn with_snapshot<T>(&self, f: impl FnOnce(&Store) -> Result<T>) -> Result<T> {
        let held = self.lock_inner()?;
        let snapshot = self.release(held, "")?;
        f(&snapshot)
    }

    /// Runs `keep` with the store's lock held when the worktree `root` is still at the key and
    /// counter `snapshot` began at, so what was worked out from the snapshot is kept only under
    /// the state it describes (decision 0062).
    fn keep(&self, snapshot: &Snapshot, root: &str, keep: impl FnOnce(&mut Inner)) -> Result<()> {
        let mut held = self.lock_inner()?;
        if held.cached(root).is_some_and(|c| c.key == snapshot.key)
            && held.generation(root)? == snapshot.generation
        {
            keep(&mut held);
        }
        Ok(())
    }

    /// What is kept for the worktree's graphs under the snapshot's key, with the import graph
    /// built on the snapshot now when there is none, one build at a time per worktree (a call
    /// finding one in progress waits for it, holding no lock, and looks again). A graph is kept
    /// only while the worktree is still at the snapshot's key and counter (decision 0062), and
    /// only when no read of a view file of the worktree missed while it was built (a config
    /// file rewritten since the refresh, or unreadable): it is returned either way (audit 20
    /// N1). The profile's `never_index` files are never opened for the import graph's outside
    /// packages (decision 0080, audit 47).
    fn graphs(&self, snapshot: &Snapshot, checkout: &Checkout, repo: &Repo) -> Result<Arc<Graphs>> {
        let root = &checkout.root;
        loop {
            let mut held = self.lock_inner()?;
            if let Some(g) = held.graphs.peek(root, snapshot.key) {
                return Ok(g);
            }
            if self.building.running(root) {
                drop(held);
                self.building.wait(root);
                continue;
            }
            let _flight = self.building.start(root);
            drop(held);
            let missed = crate::locate::missed_reads(root);
            let graphs = Arc::new(Graphs {
                import: crate::impact::Graph::build_with(snapshot, checkout, &|p| {
                    repo.never_indexed(p)
                })?,
                symbols: OnceLock::new(),
                modules: OnceLock::new(),
                board: Default::default(),
            });
            if crate::locate::missed_reads(root) == missed {
                self.keep(snapshot, root, |inner| {
                    inner.graphs.put(root, snapshot.key, graphs.clone())
                })?;
            }
            return Ok(graphs);
        }
    }

    /// Runs `f` on the store and the in-memory caches, opening `index.db` if needed.
    pub(crate) fn with_inner<T>(&self, f: impl FnOnce(&mut Inner) -> Result<T>) -> Result<T> {
        f(&mut *self.lock_inner()?)
    }

    /// Releases the store's lock until the refresh of `root` in progress ends, then takes it
    /// again; the trace's `waited` is how long.
    fn wait_for<'a>(&'a self, held: Held<'a>, root: &str) -> Result<Held<'a>> {
        drop(held);
        let mut lap = crate::trace::Lap::start();
        self.flights.wait(root);
        lap.lap("waited");
        self.lock_inner()
    }

    /// The worktree's profile and modules, after bringing it up to date as `how` asks, with the
    /// store's lock held and the refresh's report (empty if this call made none). A refresh of
    /// the worktree in progress is waited for, and its result used when it satisfies `how`;
    /// otherwise this call refreshes, one at a time per worktree (decision 0060). A refresh
    /// walks for untracked files only when `walk_due` says so, and a walk due only by age is
    /// queued for the background thread instead, unless this is that thread's refresh or
    /// `walk_every` is zero (decision 0047). The profile is reloaded when a profile file was
    /// added, changed or removed, never while the worktree is being refreshed, and the modules
    /// are recomputed when the profile or the effective view changed.
    fn setup(&self, checkout: &Checkout, how: Fresh) -> Result<(Held<'_>, Arc<Repo>, String)> {
        let called = Instant::now();
        let home = &self.home;
        let root = &checkout.root;
        let mut held = self.lock_inner()?;
        let (loaded, stamp, reloaded, report) = loop {
            if how
                .queued
                .is_some_and(|d| self.later.dropped_since(root, d))
            {
                bail!("{root} was dropped");
            }
            let mut lap = crate::trace::Lap::start();
            let stamp = profile::stamp(home, checkout);
            let cached = held.cached(root).filter(|c| c.stamp == stamp);
            let reloaded = cached.is_none();
            let loaded = match cached {
                Some(c) => c.repo.profile.clone(),
                None => profile::find(home, checkout)?,
            };
            lap.lap("profile");
            let running = self.flights.running(root);
            // A refresh scans and writes under the one profile it began with.
            if reloaded && running {
                held = self.wait_for(held, root)?;
                continue;
            }
            if reloaded {
                held.reload(root, loaded.as_ref())?;
            }
            // A walk recorded since the call began counts only once its refresh ended: until
            // then that refresh may still be indexing what the walk found (audit 22 L2).
            if !how.own && !(how.walk && running) && !held.stale(home, root, how, called) {
                break (loaded, stamp, reloaded, String::new());
            }
            if running {
                held = self.wait_for(held, root)?;
                continue;
            }
            let flight = self.flights.start(root);
            let refreshed = self.refresh(held, checkout, loaded.as_ref(), how)?;
            drop(flight);
            match refreshed {
                Some((h, report)) => {
                    held = h;
                    break (loaded, stamp, reloaded, report);
                }
                // The worktree was forgotten, or its stored view changed, under the scan.
                None => {
                    held = self.lock_inner()?;
                    // `repo remove` or `repo pause` forgets it too: a repo no longer served is
                    // not synced again (audit 22 L1).
                    if let Some(line) = self.refusal(&self.list()?, checkout) {
                        bail!("{line}");
                    }
                    crate::trace::add("again", 1);
                }
            }
        };
        let mut lap = crate::trace::Lap::start();
        let id = held.store.worktree_id(root)?;
        let generation = id.map_or(0, |id| held.store.generation(id));
        if !reloaded
            && let Some(c) = held.cached(root)
            && c.generation == generation
        {
            let repo = c.repo.clone();
            lap.lap("modules");
            return Ok((held, repo, report));
        }
        let files = match id {
            Some(id) => store::files_shared(&held.store, id)?,
            None => Arc::new(Vec::new()),
        };
        let mut hasher = DefaultHasher::new();
        for f in files.iter() {
            (&f.path, f.hash, f.indexed).hash(&mut hasher);
        }
        let view = hasher.finish();
        if !reloaded
            && let Some(c) = held.worktree(root).cached.as_mut()
            && c.view == view
        {
            c.generation = generation;
            let repo = c.repo.clone();
            lap.lap("modules");
            return Ok((held, repo, report));
        }
        let modules = crate::modules::compute(loaded.as_ref(), checkout, &files)?;
        let repo = Arc::new(Repo::new(loaded, modules, &files));
        held.next_key += 1;
        let key = held.next_key;
        held.worktree(root).cached = Some(Cached {
            stamp,
            generation,
            view,
            key,
            repo: repo.clone(),
        });
        lap.lap("modules");
        Ok((held, repo, report))
    }

    /// Syncs the worktree's view and indexes its new blobs, holding the store's lock only to
    /// read what the store knows, to write the sync, and to write each batch of indexing: git's
    /// status, the walk, hashing, reading and parsing run without it (decision 0060). The sync
    /// does not read a file `never_index` keeps out (but the schema source) nor walk an
    /// untracked folder it covers whole, the indexer does not read a file it keeps out, and the
    /// sync looks for untracked files when `walk_due` gives a reason or the git index changed
    /// (trace `walk=index`); a walk due by age queued instead is `walk=later`. Returns the lock
    /// and what `beacon index` prints; `None`, the lock released, when the worktree was
    /// forgotten or its stored view changed while it ran, so nothing stale was written and the
    /// caller starts again, or stops when the repo is no longer served. Contents indexed under
    /// another format of their language are cleared first (`reformat`).
    fn refresh<'a>(
        &'a self,
        mut held: Held<'a>,
        checkout: &Checkout,
        loaded: Option<&profile::Loaded>,
        how: Fresh,
    ) -> Result<Option<(Held<'a>, String)>> {
        let mut lap = crate::trace::Lap::start();
        let root = &checkout.root;
        let born = held.worktree(root).born;
        held = self.reformat(held)?;
        // Forgotten between two batches of the clearing: not synced again (audit 31 F1).
        if !held.is_born(root, born) {
            return Ok(None);
        }
        let never = |p: &str| loaded.is_some_and(|l| l.never_indexed(p));
        // The schema source is read through the view whatever `never_index` says.
        let source = loaded.and_then(|l| l.profile.schema.source.as_deref());
        let unsynced = |p: &str| never(p) && source != Some(p);
        let covered = |f: &str| {
            loaded.is_some_and(|l| l.never_covers(f))
                && !source.is_some_and(|s| s.starts_with(&format!("{f}/")))
        };
        let mut walk = held.walk_due(&self.home, root, how.walk);
        // Left to the background thread, which starts once this request has answered.
        let later = walk == Some("age") && how.queued.is_none() && !held.walk_every.is_zero();
        if later {
            held.later.push(checkout);
            walk = None;
        }
        let start = Instant::now();
        let secs = crate::note::now();
        // A write recorded from here on ends the window of this refresh (decision 0083).
        let mark = held.touch_mark(&self.home);
        let mut plan = store::plan_sync(&held.store, checkout, walk.is_some())?;
        drop(held);
        #[cfg(test)]
        BEFORE_SCAN.with(|h| {
            if let Some(h) = h.borrow_mut().as_mut() {
                h(root)
            }
        });
        let scan = store::scan_sync(&mut plan, checkout, &unsynced, &covered)?;
        let mut held = self.lock_inner()?;
        if !held.is_born(root, born) {
            return Ok(None);
        }
        let Some(s) = store::apply_sync(&mut held.store, checkout, &plan, scan)? else {
            return Ok(None);
        };
        let reason = match (walk, s.walked) {
            (Some(why), _) => why,
            (None, true) => "index",
            (None, false) if later => "later",
            (None, false) => "skip",
        };
        crate::trace::add("walk", reason);
        if s.walked {
            let w = held.worktree(root);
            w.walked = Some((start, secs));
            w.profile_walk = false;
        }
        let synced = start.elapsed().as_millis();
        let mut index_lap = crate::trace::Lap::start();
        let generation = held.generation(root)?;
        let i = if held.worktree(root).indexed_at == Some(generation) {
            crate::index::IndexStats::default()
        } else {
            held.worktree(root).indexed_at = None;
            // The sync's write and the indexing's plan each take the lock on their own.
            drop(held);
            held = self.lock_inner()?;
            if !held.is_born(root, born) {
                return Ok(None);
            }
            let mut run = crate::index::Run::plan(&mut held.store, checkout, &never)?;
            // The counter as this run left it: another write to the worktree's blobs between
            // two batches moves it, and then this run does not prove there is nothing to do.
            let mut seen = held.generation(root)?;
            let mut overlapped = false;
            // Nothing to read: the run ends under the hold that planned it (audit 22 L5).
            if !run.is_empty() {
                drop(held);
                let shared = git::SharedReader::open(checkout)?;
                while let Some(batch) = run.extract(&shared) {
                    let mut held = self.lock_inner()?;
                    if !held.is_born(root, born) {
                        return Ok(None);
                    }
                    overlapped |= held.generation(root)? != seen;
                    run.write(&mut held.store, batch)?;
                    seen = held.generation(root)?;
                }
                held = self.lock_inner()?;
                if !held.is_born(root, born) {
                    return Ok(None);
                }
            }
            let i = run.finish();
            if i.left_pending == 0 && !overlapped && held.generation(root)? == seen {
                held.worktree(root).indexed_at = Some(seen);
            }
            i
        };
        index_lap.lap("index");
        crate::trace::add("indexed", i.indexed + i.skipped + i.left_pending);
        let w = held.worktree(root);
        w.refreshed = Some((Instant::now(), w.refreshed.map_or(0, |r| r.1) + 1));
        w.writes_seen = mark;
        lap.lap("refresh");
        let left_out: String = s
            .left_out
            .iter()
            .map(|f| format!("\n{}", left_out_line(f)))
            .collect();
        let report = format!(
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
        );
        Ok(Some((held, report)))
    }

    /// The background thread's refresh of a queued worktree (`refresh_queued`): as the tools
    /// do, except that a walk due by age runs now whatever the window, and not at all when
    /// `repo forget` or `repo remove` dropped the worktree since the thread took it with
    /// `dropped`; then the prune when it is due, even when the refresh failed.
    fn setup_queued(&self, checkout: &Checkout, dropped: u64) -> Result<()> {
        let refreshed = if self.later.dropped_since(&checkout.root, dropped) {
            Ok(())
        } else {
            let how = Fresh {
                queued: Some(dropped),
                ..Fresh::every(self.window)
            };
            match self.setup(checkout, how) {
                Err(_) if self.later.dropped_since(&checkout.root, dropped) => Ok(()),
                r => r.map(|_| ()),
            }
        };
        let mut held = self.lock_inner()?;
        let pruned = match held.prune_due() {
            true => held.prune().map(|_| ()),
            false => Ok(()),
        };
        refreshed.and(pruned)
    }

    /// `beacon index`: refreshes the worktree now, with the walk, then prunes the store.
    pub(crate) fn index(&self, checkout: &Checkout) -> Result<String> {
        let how = Fresh {
            own: true,
            ..Fresh::WALKED
        };
        let (mut held, _, text) = self.setup(checkout, how)?;
        let p = held.prune()?;
        Ok(format!(
            "{text}\npruned {} worktrees, {} blobs",
            p.worktrees, p.blobs
        ))
    }

    pub fn handle(&self, method: &str, params: Value) -> Result<Value> {
        self.traced(method, || self.serve(method, params))
    }

    /// Runs `f`, collecting its trace, and writes the line `trace <what> total=<ms>…` to
    /// `daemon.log` when `f` took `SLOW` or longer, or always with `BEACON_TRACE=1`.
    fn traced<T>(&self, what: &str, f: impl FnOnce() -> T) -> T {
        crate::trace::begin();
        let start = Instant::now();
        let out = f();
        let took = start.elapsed();
        if let Some(pairs) = crate::trace::end()
            && (self.trace || took >= SLOW)
        {
            let ms = took.as_secs_f64() * 1000.0;
            crate::daemon::write_log(
                &self.home.join("daemon.log"),
                &format!("trace {what} total={ms:.1}{pairs}"),
            );
        }
        out
    }

    fn serve(&self, method: &str, params: Value) -> Result<Value> {
        // Tests only: holds the request `ms` long, with `lock: true` holding the store's lock.
        if method == "test.sleep" && self.test_sleep {
            let ms = Duration::from_millis(params["ms"].as_u64().unwrap_or_default());
            if params["lock"] == true {
                self.with_inner(|_| {
                    std::thread::sleep(ms);
                    Ok(())
                })?;
            } else {
                std::thread::sleep(ms);
            }
            return Ok(Value::Null);
        }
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
        if method == crate::stop::METHOD {
            return crate::stop::handle(self, &params);
        }
        if !matches!(
            method,
            "locate" | "read" | "note" | "schema" | "impact" | "pack" | "occurrences"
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
            m.remove("caller_session");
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
        // Decision 0064: the failure's kind for the ledger, read before the root line below
        // rewrites the error into text.
        let failure = result.as_ref().err().map(crate::failure::kind);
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
            failure,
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

    /// Runs `f` on a snapshot of the worktree's store, its profile and modules, what is kept for
    /// its graphs and its symbol graph, after refreshing it as the tools do.
    pub(crate) fn with_graphs<T>(
        &self,
        checkout: &Checkout,
        f: impl FnOnce(&Store, &Repo, &Graphs, &crate::symgraph::SymbolGraph) -> Result<T>,
    ) -> Result<T> {
        let (snapshot, repo) = self.answer_setup(checkout, Fresh::every(self.window), true)?;
        let graphs = self.graphs(&snapshot, checkout, &repo)?;
        let symbols = graphs.symbols(&snapshot, checkout)?;
        f(&snapshot, &repo, &graphs, &symbols)
    }

    /// Runs `f` on a snapshot of the worktree's store, its profile and modules and, with
    /// `code`, its code files (`None` when it was never synced, or not asked for); with
    /// `refresh`, after refreshing it as the tools do. The code files are worked out on the
    /// snapshot when none are kept for its key, and kept only while the worktree is still at
    /// that key and counter (decision 0062).
    pub(crate) fn with_code<T>(
        &self,
        checkout: &Checkout,
        refresh: bool,
        code: bool,
        f: impl FnOnce(&Store, &Repo, Option<&crate::hint::Code>) -> Result<T>,
    ) -> Result<T> {
        let how = match refresh {
            true => Fresh::every(self.window),
            false => Fresh::default(),
        };
        let root = &checkout.root;
        let (held, repo, _) = self.setup(checkout, how)?;
        let key = held.cached(root).map_or(0, |c| c.key);
        let kept = held
            .worktrees
            .get(root)
            .and_then(|w| w.code.clone())
            .filter(|(k, _)| *k == key)
            .map(|(_, code)| code);
        let snapshot = self.release(held, root)?;
        let code = match kept {
            _ if !code => None,
            Some(code) => Some(code),
            None => match snapshot.worktree_id(root)? {
                None => None,
                Some(id) => {
                    let code = Arc::new(crate::hint::Code::of(&snapshot, id, &repo)?);
                    self.keep(&snapshot, root, |inner| {
                        inner.worktree(root).code = Some((snapshot.key, code.clone()))
                    })?;
                    Some(code)
                }
            },
        };
        f(&snapshot, &repo, code.as_deref())
    }

    /// Runs `f` on a snapshot of the worktree's store and its profile and modules after
    /// refreshing it now, whatever the refresh window, with the walk for untracked files.
    pub(crate) fn with_fresh_repo<T>(
        &self,
        checkout: &Checkout,
        f: impl FnOnce(&Store, &Repo) -> Result<T>,
    ) -> Result<T> {
        let (snapshot, repo) = self.answer_setup(checkout, Fresh::WALKED, false)?;
        f(&snapshot, &repo)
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
    pub(crate) fn answer(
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
        let home = &self.home;
        let window = Fresh::every(self.window);
        let text = match method {
            "index" => self.index(&checkout)?,
            // When the worktree was last brought up to date, after bringing it up to date as the
            // tools do (decision 0050); `null` for a repo not served.
            "status" if json => {
                if self.refusal(&list, &checkout).is_some() {
                    return Ok(serde_json::json!({ "indexed_at": null }));
                }
                let (held, _, _) = self.setup(&checkout, window)?;
                let refreshed = held.worktrees.get(&checkout.root).and_then(|w| w.refreshed);
                let at = refreshed.map(|(at, _)| {
                    let then = std::time::SystemTime::now() - at.elapsed();
                    let unix = then
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs() as i64);
                    crate::json::time(unix)
                });
                return Ok(serde_json::json!({ "indexed_at": at }));
            }
            "status" => {
                let (held, repo, _) = self.setup(&checkout, Fresh::default())?;
                let state = crate::repo::state_line(&list, &checkout.common_dir);
                held.status(&checkout, &repo, &state)?
            }
            // Which of `pack` and `schema` can work here, for the MCP process's tool list
            // (decision 0010): from the stored view, and when that leaves one out, again after
            // the refresh the tools do (audit 14 C2); `null` before the first sync, which says
            // nothing yet.
            "offers" => {
                let mut offers = Value::Null;
                for how in [Fresh::default(), window] {
                    let (mut held, repo, _) = self.setup(&checkout, how)?;
                    if held.store.worktree_id(&checkout.root)?.is_none() {
                        return Ok(Value::Null);
                    }
                    let inner = &mut *held;
                    let schema =
                        crate::schema::offered(&inner.store, &inner.schemas, &checkout, &repo)?;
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
                let (snapshot, repo) = self.answer_setup(&checkout, window, true)?;
                // Paired with the pre-tool hook's record by its id, the calling agent and its
                // session as the hook knows it are known: the read gate's deny names what it
                // looked for (decision 0068). The hook's session, not the MCP process's, which
                // keeps the id it was started with across a `/clear` (audit 30 G1).
                let caller = params["caller_session"]
                    .as_str()
                    .zip(params["agent"].as_str())
                    .map(|(s, a)| (s.to_string(), a.to_string()));
                let q: crate::locate::Query = serde_json::from_value(params)?;
                let text = crate::locate::locate(&snapshot, &checkout, &repo, &q)?;
                if let Some((session, agent)) = caller {
                    let now = Instant::now();
                    self.gates
                        .located(&session, &agent, &checkout.root, &q.text, &text, now);
                }
                text
            }
            "read" => {
                let started = Instant::now();
                let (mut snapshot, mut repo) = self.answer_setup(&checkout, window, true)?;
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
                    &snapshot,
                    &checkout,
                    &repo,
                    &req,
                    &mut missed,
                    &mut undo,
                );
                // A target not in the view may be an untracked file made since the last walk:
                // when one is a regular file on disk written or made after the last walk
                // began, walk once and answer again if that found anything (decision 0047).
                // The last walk is the one the snapshot's state came from.
                let root = Path::new(&checkout.root);
                let walked = snapshot.walked.map(|(_, secs)| secs);
                let on_disk = missed.iter().any(|p| {
                    std::fs::symlink_metadata(root.join(p))
                        .is_ok_and(|m| m.is_file() && !walked.is_some_and(|w| before_walk(&m, w)))
                });
                if on_disk && !snapshot.walked.is_some_and(|(at, _)| at >= started) {
                    let generation = snapshot.generation;
                    crate::trace::add("read_walk", 1);
                    drop(snapshot);
                    (snapshot, repo) = self.answer_setup(&checkout, Fresh::WALKED, false)?;
                    if snapshot.generation != generation {
                        // What the first answer served is forgotten, so it is served again in
                        // full; what earlier calls served is not (eighth audit W1a), unless a
                        // forget came in meanwhile (second look X1).
                        self.served.undo(session, agent, undo);
                        answer = self.served.read(
                            session,
                            agent,
                            again,
                            &snapshot,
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
            "occurrences" => {
                let (snapshot, repo) = self.answer_setup(&checkout, window, true)?;
                let q: crate::occurrences::Query = serde_json::from_value(params.clone())?;
                // The snapshot is dropped before the files are read (audit 45 F6).
                let view = crate::occurrences::view(&snapshot, &checkout)?;
                drop(snapshot);
                let found = crate::occurrences::find(&view, &checkout, &repo, &self.texts, &q)?;
                if json {
                    return Ok(found.json());
                }
                let mut lap = crate::trace::Lap::start();
                let text = found.text();
                lap.lap("format");
                // The same answer to the same call, again for the same agent: one line
                // (decision 0020, as for `read`).
                let session = params["session"].as_str().unwrap_or(crate::served::CLI);
                let again = match &params["again"] {
                    Value::Null => false,
                    Value::Bool(b) => *b,
                    v => bail!("again must be true or false, not {v}"),
                };
                let mut call = params.clone();
                if let Some(m) = call.as_object_mut() {
                    for volatile in ["cwd", "session", "agent", "caller_session", "again"] {
                        m.remove(volatile);
                    }
                }
                let agent = params["agent"].as_str();
                match self
                    .served
                    .repeat(session, agent, again, &checkout.root, &call, &text)
                {
                    true => crate::served::SAME_ANSWER.to_string(),
                    false => text,
                }
            }
            "pack" => {
                let (snapshot, repo) = self.answer_setup(&checkout, window, false)?;
                let r = serde_json::from_value(params)?;
                self.with_state(|state| {
                    crate::pack::pack(&snapshot, &checkout, &repo, home, state, &r)
                })?
            }
            "schema" => {
                let (held, repo, _) = self.setup(&checkout, window)?;
                let schemas = held.schemas.clone();
                let snapshot = self.release(held, &checkout.root)?;
                let q = serde_json::from_value(params)?;
                crate::schema::schema(&snapshot, &schemas, &checkout, &repo, &q)?
            }
            "impact" => {
                let t: crate::impact::Target = serde_json::from_value(params)?;
                // The uncommitted change is asked about right after an edit: no window, and its
                // new files are looked for.
                let changed = t.target.trim() == crate::impact::CHANGED;
                let how = if changed { Fresh::WALKED } else { window };
                let (snapshot, repo) = self.answer_setup(&checkout, how, true)?;
                // The same question about the same state gets the answer worked out for it
                // last time (decision 0055).
                let key = changed
                    .then(|| changed_key(&checkout, snapshot.key, &t, json))
                    .flatten();
                let mut lap = crate::trace::Lap::start();
                // One answer worked out at a time per worktree: a call finding one in progress
                // waits for it, holding no lock, and is served what it kept (decision 0062).
                let mut _flight = None;
                if let Some(key) = &key {
                    loop {
                        let mut held = self.lock_inner()?;
                        if let Some(kept) = held.changed_answer(key) {
                            // The answer is rebuilt from its text after the lock is released.
                            drop(held);
                            let answer = if json {
                                serde_json::from_str(&kept)?
                            } else {
                                Value::String(kept.to_string())
                            };
                            crate::trace::add("cached", 1);
                            lap.lap("changed");
                            return Ok(answer);
                        }
                        if self.changing.running(&checkout.root) {
                            drop(held);
                            self.changing.wait(&checkout.root);
                            continue;
                        }
                        _flight = Some(self.changing.start(&checkout.root));
                        break;
                    }
                }
                // A view file of this worktree read while the answer is worked out that is not
                // the content the view holds (rewritten since the refresh, or unreadable) moves
                // this count.
                let missed = crate::locate::missed_reads(&checkout.root);
                let graphs = self.graphs(&snapshot, &checkout, &repo)?;
                let store: &Store = &snapshot;
                let mut symbols = || graphs.symbols(store, &checkout);
                let answer = if json {
                    crate::impact::changed_json(
                        store,
                        &checkout,
                        &repo,
                        &crate::repo::name(home, &checkout),
                        &graphs.import,
                        &mut symbols,
                        &t,
                    )?
                } else {
                    Value::String(crate::impact::impact_with(
                        store,
                        &checkout,
                        &repo,
                        &graphs.import,
                        &mut symbols,
                        &self.texts,
                        &t,
                    )?)
                };
                if let Some(key) = key {
                    crate::trace::add("cached", 0);
                    lap.lap("changed");
                    // Kept only when `HEAD` and the base did not move while it was worked out:
                    // an answer against a later commit must not be served under the key of the
                    // earlier one, which a reset can bring back; nor when a view file it read
                    // was rewritten meanwhile, which a later refresh may not see (decision 0055).
                    // A count moved by another request in this worktree only leaves this answer
                    // unkept; so does a worktree no longer at the snapshot's key and counter
                    // (decision 0062).
                    let ids = git::commit_ids(&checkout, t.base.as_deref());
                    if crate::locate::missed_reads(&checkout.root) == missed
                        && matches!(ids, Ok((head, base)) if head == key.head && base == key.base)
                    {
                        let text = match &answer {
                            Value::String(s) => Arc::from(s.as_str()),
                            _ => Arc::from(answer.to_string()),
                        };
                        self.keep(&snapshot, &checkout.root, |inner| {
                            inner.keep_changed(key, text)
                        })?;
                    }
                }
                return Ok(answer);
            }
            _ => bail!("unknown method {method}"),
        };
        Ok(Value::String(text))
    }
}

/// The key of the worktree's `impact --changed` answer to `t` at the `Cached` key `view` (the
/// snapshot's, after its refresh). `None` when `HEAD` or the base cannot be read: the answer is
/// then worked out, and says why.
fn changed_key(
    checkout: &Checkout,
    view: u64,
    t: &crate::impact::Target,
    json: bool,
) -> Option<ChangedKey> {
    let (head, base) = git::commit_ids(checkout, t.base.as_deref()).ok()?;
    Some(ChangedKey {
        root: checkout.root.clone(),
        view,
        head,
        base,
        target: t.clone(),
        json,
    })
}

impl Inner {
    fn open(home: &Path, walk_every: Duration, later: Arc<Later>) -> Result<Inner> {
        Ok(Inner {
            // The contents of a language whose format changed are cleared by the first
            // refresh, batch by batch (`Ops::reformat`).
            store: Store::open_deferred(&home.join("index.db"))?,
            worktrees: HashMap::new(),
            walk_every,
            later,
            touches: None,
            pruned: None,
            schemas: Arc::default(),
            graphs: Default::default(),
            next_key: 1,
            changed: Vec::new(),
        })
    }

    /// The text of the `impact --changed` answer kept under `key`, now the most recently used.
    fn changed_answer(&mut self, key: &ChangedKey) -> Option<Arc<str>> {
        let i = self.changed.iter().position(|(k, _)| k == key)?;
        let entry = self.changed.remove(i);
        let answer = entry.1.clone();
        self.changed.push(entry);
        Some(answer)
    }

    /// Keeps the text of an answer under `key`, in place of the worktree's answer to the same
    /// options in an earlier state, and drops the least recently used past `CHANGED_ANSWERS`.
    fn keep_changed(&mut self, key: ChangedKey, answer: Arc<str>) {
        self.changed
            .retain(|(k, _)| k.root != key.root || k.target != key.target || k.json != key.json);
        self.changed.push((key, answer));
        if self.changed.len() > CHANGED_ANSWERS {
            self.changed.remove(0);
        }
    }

    /// The change counter of the worktree `root`, 0 when it was never synced (decision 0058).
    fn generation(&self, root: &str) -> Result<u64> {
        Ok(self
            .store
            .worktree_id(root)?
            .map_or(0, |id| self.store.generation(id)))
    }

    /// What is kept for the worktree `root`, made now when there is nothing.
    fn worktree(&mut self, root: &str) -> &mut Worktree {
        let next = &mut self.next_key;
        self.worktrees.entry(root.to_string()).or_insert_with(|| {
            *next += 1;
            Worktree {
                born: *next,
                ..Worktree::default()
            }
        })
    }

    /// The worktree's profile and modules as last worked out.
    fn cached(&self, root: &str) -> Option<&Cached> {
        self.worktrees.get(root)?.cached.as_ref()
    }

    /// Whether what is kept for `root` is still the entry given `born`: not forgotten since.
    fn is_born(&self, root: &str, born: u64) -> bool {
        self.worktrees.get(root).is_some_and(|w| w.born == born)
    }

    /// Notes a reload of the worktree's profile, which is now `loaded`: what was kept for the
    /// worktree was worked out under the old one, and its next refresh walks.
    fn reload(&mut self, root: &str, loaded: Option<&profile::Loaded>) -> Result<()> {
        // A left-out folder's proof holds for the count under the `never_index` (and schema
        // source) it was made with, which may have left out less of it (decision 0023): the
        // proofs go when those changed, or when nothing was kept to compare with. Another
        // profile written in the home changes the stamp only, and keeps them.
        fn what(p: Option<&profile::Loaded>) -> Option<(&Vec<String>, &Option<String>)> {
            p.map(|l| (&l.profile.exclude.never_index, &l.profile.schema.source))
        }
        let same = self
            .cached(root)
            .is_some_and(|c| what(c.repo.profile.as_ref()) == what(loaded));
        let w = self.worktree(root);
        w.indexed_at = None;
        w.profile_walk = true;
        if let Some(id) = self.store.worktree_id(root)? {
            self.store.bump(id);
            if !same {
                self.store.proofs.remove(&id);
            }
        }
        Ok(())
    }

    /// Whether the worktree `root` needs a refresh before a call made at `called` answers, as
    /// `how` asks: its last refresh ended `how.window` ago or longer (or it has none), or the
    /// hooks recorded a write in it since that refresh began (decision 0083); for the
    /// background thread, its last walk is `walk_every` old or more; for `how.walk`, no walk
    /// began at or after `called`.
    fn stale(&mut self, home: &Path, root: &str, how: Fresh, called: Instant) -> bool {
        let last = self
            .worktrees
            .get(root)
            .and_then(|w| w.refreshed.map(|(at, _)| (at, w.writes_seen)));
        let old = how.window.is_some_and(|window| match last {
            None => true,
            Some((at, seen)) => at.elapsed() >= window || self.written_after(home, root, seen),
        });
        let w = self.worktrees.get(root);
        // A walk due by age that a request left for the background thread; with `walk_every`
        // zero none is left.
        let aged = how.queued.is_some()
            && !self.walk_every.is_zero()
            && w.and_then(|w| w.walked)
                .is_some_and(|(at, _)| at.elapsed() >= self.walk_every);
        old || aged || (how.walk && !self.walked_since(root, called))
    }

    /// Drops everything kept in memory for the worktree `root`, so its next call loads its
    /// profile again and refreshes; a refresh of it in progress writes nothing more.
    pub(crate) fn forget_root(&mut self, root: &str) {
        self.worktrees.remove(root);
        self.schemas.forget(root);
        self.graphs.forget(root);
        self.changed.retain(|(k, _)| k.root != root);
    }

    /// Removes the worktree's view from the store and forgets it in memory, and out of the
    /// background thread's queue; the next call from it syncs it afresh. Returns whether it
    /// was synced.
    pub(crate) fn drop_worktree(&mut self, root: &str) -> Result<bool> {
        self.forget_root(root);
        self.later.drop_root(root);
        store::drop_worktree(&mut self.store, root)
    }

    pub(crate) fn prune(&mut self) -> Result<store::PruneStats> {
        let mut lap = crate::trace::Lap::start();
        let p = store::prune(&mut self.store)?;
        lap.lap("prune");
        self.pruned = Some(Instant::now());
        if p.worktrees > 0 {
            // Nothing kept for a worktree whose folder is gone is asked for again.
            // Not a worktree whose first refresh is still scanning: it has no row yet.
            let mut roots: Vec<String> = self
                .worktrees
                .iter()
                .filter(|(_, w)| w.refreshed.is_some() || w.cached.is_some())
                .map(|(root, _)| root.clone())
                .collect();
            roots.extend(self.graphs.roots().into_iter().map(String::from));
            for root in roots {
                if self.store.worktree_id(&root)?.is_none() {
                    self.forget_root(&root);
                }
            }
        }
        Ok(p)
    }

    /// Whether this daemon has not pruned yet or last did an hour ago or more.
    fn prune_due(&self) -> bool {
        self.pruned.is_none_or(|at| at.elapsed() >= PRUNE_EVERY)
    }

    /// Queues the worktree for the background thread when the prune is due, so it runs after
    /// the answer (decision 0014).
    fn prune_later(&self, checkout: &Checkout) {
        if self.prune_due() {
            self.later.push(checkout);
        }
    }

    /// Why a refresh of the worktree `root` walks for untracked files now, `None` when it need
    /// not (decision 0047): asked to (`now`), its first walk in this daemon, its profile
    /// reloaded since its last walk, a write the hooks recorded in it since its last walk
    /// started, or its last walk `walk_every` old or more. A write comes before the age, since
    /// a walk due only by age may wait for the background thread.
    fn walk_due(&mut self, home: &Path, root: &str, now: bool) -> Option<&'static str> {
        if now {
            return Some("now");
        }
        let Some(w) = self.worktrees.get(root) else {
            return Some("first");
        };
        let Some((at, secs)) = w.walked else {
            return Some("first");
        };
        if w.profile_walk {
            Some("profile")
        } else if self.written(home, root, secs) {
            Some("write")
        } else if at.elapsed() >= self.walk_every {
            Some("age")
        } else {
            None
        }
    }

    /// Whether the hooks recorded, at or after `since` (Unix seconds), an edit in the worktree
    /// `root` or a shell call from a folder in it. No file means no write; a file that cannot be
    /// opened or asked counts as a write, and a failed query drops the connection so the next
    /// call opens it again.
    fn written(&mut self, home: &Path, root: &str, since: i64) -> bool {
        self.ask_touches(
            home,
            "SELECT EXISTS(SELECT 1 FROM touch WHERE time >= ?1 AND worktree = ?2
             AND (action = 'edit' OR tool IN ('Bash', 'PowerShell')))",
            rusqlite::params![since, root],
            (false, true),
        )
    }

    /// Whether the hooks recorded, in a touch log row after the row id `seen`, a write in the
    /// worktree `root`: an edit, or a shell call the post-tool hook recorded (its actions
    /// `read`, `search`, `shell` and `test`), not a row the daemon writes before a command runs
    /// (its notes, briefs and read gate answers to the pre-tool hook; decision 0083, audit 52).
    /// Row ids only grow, so a write is seen once, whatever second it was made in.
    fn written_after(&mut self, home: &Path, root: &str, seen: i64) -> bool {
        self.ask_touches(
            home,
            "SELECT EXISTS(SELECT 1 FROM touch WHERE id > ?1 AND worktree = ?2
             AND (action = 'edit'
                  OR (tool IN ('Bash', 'PowerShell')
                      AND action IN ('read', 'search', 'shell', 'test'))))",
            rusqlite::params![seen, root],
            (false, true),
        )
    }

    /// The touch log's last row id, 0 when there is none or it cannot be asked.
    fn touch_mark(&mut self, home: &Path) -> i64 {
        self.ask_touches(home, "SELECT COALESCE(MAX(id), 0) FROM touch", [], (0, 0))
    }

    /// One value from the hooks' touch log, through the daemon's read-only connection to
    /// `state.db`, opened when first needed: `none.0` when there is no file, `none.1` when it
    /// cannot be opened or asked; a failed query drops the connection so the next call opens
    /// it again. A busy file is waited for [`TOUCH_BUSY`] at most, since the store's lock is
    /// held meanwhile (audit 52).
    fn ask_touches<T: rusqlite::types::FromSql>(
        &mut self,
        home: &Path,
        sql: &str,
        params: impl rusqlite::Params,
        none: (T, T),
    ) -> T {
        if self.touches.is_none() {
            let opened = State::open_read_only(&home.join("state.db")).and_then(|state| {
                if let Some(state) = &state {
                    state.conn().busy_timeout(TOUCH_BUSY)?;
                }
                Ok(state)
            });
            match opened {
                Ok(state) => self.touches = state,
                Err(_) => return none.1,
            }
        }
        let Some(state) = &self.touches else {
            return none.0;
        };
        state
            .conn()
            .query_row(sql, params, |r| r.get(0))
            .unwrap_or_else(|_| {
                self.touches = None;
                none.1
            })
    }

    /// Whether a walk for untracked files of the worktree `root` started at or after `t`.
    fn walked_since(&self, root: &str, t: Instant) -> bool {
        self.worktrees
            .get(root)
            .and_then(|w| w.walked)
            .is_some_and(|(at, _)| at >= t)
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
        let refreshes = self
            .worktrees
            .get(&checkout.root)
            .and_then(|w| w.refreshed)
            .map_or(0, |r| r.1);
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
        let dir = crate::test_folder::fresh(
            std::env::temp_dir().join(format!("beacon-ops-keep-{}", std::process::id())),
        );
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

    /// At most `CHANGED_ANSWERS` `impact --changed` answers are kept, the least recently used
    /// goes first, a new answer to the same options replaces the earlier one, and `forget_root`
    /// drops one worktree's answers only (decision 0055).
    #[test]
    fn changed_answers_are_bounded_and_least_recently_used_goes_first() {
        let dir = std::env::temp_dir().join(format!("beacon-ops-changed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut inner = Inner::open(&dir, Duration::from_secs(30), Arc::default()).unwrap();
        let key = |root: &str, view: u64, base: Option<&str>| ChangedKey {
            root: root.to_string(),
            view,
            head: Some("h".into()),
            base: None,
            target: crate::impact::Target {
                target: crate::impact::CHANGED.into(),
                base: base.map(String::from),
                ..Default::default()
            },
            json: false,
        };
        let kept = |inner: &mut Inner, root: &str, view: u64, base: Option<&str>| {
            inner
                .changed_answer(&key(root, view, base))
                .map(|a| a.to_string())
        };
        // One answer per base, in worktree `a`: the first kept is the least recently used.
        let bases: Vec<String> = (0..CHANGED_ANSWERS).map(|i| format!("b{i}")).collect();
        for b in &bases {
            inner.keep_changed(key("a", 1, Some(b)), Arc::from(b.as_str()));
        }
        assert_eq!(inner.changed.len(), CHANGED_ANSWERS);
        // A hit makes `b0` the most recently used, so the next answer pushes `b1` out.
        assert_eq!(kept(&mut inner, "a", 1, Some("b0")).as_deref(), Some("b0"));
        inner.keep_changed(key("b", 1, None), Arc::from("b"));
        assert_eq!(inner.changed.len(), CHANGED_ANSWERS);
        assert_eq!(kept(&mut inner, "a", 1, Some("b1")), None);
        assert_eq!(kept(&mut inner, "a", 1, Some("b0")).as_deref(), Some("b0"));
        assert_eq!(kept(&mut inner, "a", 1, Some("b2")).as_deref(), Some("b2"));
        // A new state of worktree `b` replaces its earlier answer to the same options.
        inner.keep_changed(key("b", 2, None), Arc::from("b2"));
        assert_eq!(inner.changed.len(), CHANGED_ANSWERS);
        assert_eq!(kept(&mut inner, "b", 1, None), None);
        assert_eq!(kept(&mut inner, "b", 2, None).as_deref(), Some("b2"));
        // Forgetting worktree `b` leaves `a`'s answers.
        inner.forget_root("b");
        assert_eq!(inner.changed.len(), CHANGED_ANSWERS - 1);
        assert!(inner.changed.iter().all(|(k, _)| k.root == "a"));
        assert_eq!(kept(&mut inner, "a", 1, Some("b3")).as_deref(), Some("b3"));
        drop(inner);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh folder `beacon-ops-<name>-<pid>` holding `repo/` with `files` committed.
    fn repo_with(name: &str, files: &[(&str, &str)]) -> (PathBuf, PathBuf) {
        let dir = crate::test_folder::fresh(
            std::env::temp_dir().join(format!("beacon-ops-{name}-{}", std::process::id())),
        );
        let repo = dir.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        for (k, v) in [
            ("core.autocrlf", "false"),
            ("user.name", "t"),
            ("user.email", "t@example.com"),
        ] {
            git(&repo, &["config", k, v]);
        }
        for (path, content) in files {
            let full = repo.join(path);
            std::fs::create_dir_all(full.parent().unwrap()).unwrap();
            std::fs::write(full, content).unwrap();
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "one"]);
        (dir, repo)
    }

    /// Decision 0058: an edit refreshed in one worktree moves its counter only, so the other
    /// worktree's next call skips its indexing and its module check; a prune that removes only
    /// dead blobs moves no counter (audit 18).
    #[test]
    fn an_edit_in_one_worktree_leaves_the_other_s_caches() {
        let (dir, repo) = repo_with("counters", &[("src/a.ts", "export const a = 1;\n")]);
        let wt = dir.join("wt");
        git(
            &repo,
            &["worktree", "add", "-q", "-b", "wt", wt.to_str().unwrap()],
        );
        let ops = Ops::open(&dir.join("home")).unwrap();
        let (a, b) = (git::discover(&repo).unwrap(), git::discover(&wt).unwrap());
        let now = Fresh {
            own: true,
            ..Fresh::default()
        };
        let setup = |c: &Checkout| drop(ops.setup(c, now).unwrap());
        let generation = |c: &Checkout| ops.with_inner(|i| i.generation(&c.root)).unwrap();
        // The worktree's indexed counter, and its modules' counter and key.
        let kept = |c: &Checkout| {
            ops.with_inner(|i| {
                let w = &i.worktrees[&c.root];
                let cached = w.cached.as_ref().unwrap();
                Ok((w.indexed_at, cached.generation, cached.key))
            })
            .unwrap()
        };
        for c in [&a, &b] {
            setup(c);
        }
        let gb = generation(&b);
        let (indexed_at, modules_at, key) = kept(&b);
        assert_eq!((indexed_at, modules_at), (Some(gb), gb));
        for k in 2..4 {
            let ga = generation(&a);
            std::fs::write(repo.join("src/a.ts"), format!("export const a = {k};\n")).unwrap();
            setup(&a);
            assert_ne!(generation(&a), ga);
            assert_eq!(generation(&b), gb);
            setup(&b);
            assert_eq!(generation(&b), gb);
            assert_eq!(kept(&b), (Some(gb), gb, key));
        }
        // The content `a = 2` is in no view now.
        let ga = generation(&a);
        let before = kept(&a);
        assert_eq!(before.1, ga);
        let p = ops.with_inner(|i| i.prune()).unwrap();
        assert_eq!((p.worktrees, p.blobs), (0, 1));
        assert_eq!((generation(&a), generation(&b)), (ga, gb));
        // So the next call after the prune keeps its modules, checked at the same counter, and
        // its skipped indexing (audit 18).
        setup(&a);
        assert_eq!(kept(&a), before);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0055 (audit 17 P2): a changed file rewritten after the refresh and before its
    /// text is compared makes an answer with every symbol of the file changed; it is returned
    /// but not kept, so the next call, the file back as the view has it, is worked out again.
    #[test]
    fn a_changed_answer_read_from_a_rewritten_file_is_not_kept() {
        let head =
            "export function a() {\n  return 1;\n}\n\nexport function b() {\n  return 2;\n}\n";
        let (dir, repo) = repo_with("changed-race", &[("src/a.ts", head)]);
        let file = repo.join("src/a.ts");
        let edited = head.replace("return 1;", "return 10;");
        std::fs::write(&file, &edited).unwrap();
        let ops = Ops::open(&dir.join("home")).unwrap();
        let cwd = repo.to_string_lossy().into_owned();
        let ask = || -> Vec<String> {
            let answer = ops
                .handle(
                    "impact",
                    serde_json::json!({"cwd": cwd, "target": crate::impact::CHANGED, "json": true}),
                )
                .unwrap();
            let names = answer["symbols"].as_array().expect("symbols");
            names
                .iter()
                .map(|s| s["name"].as_str().unwrap().to_string())
                .collect()
        };
        let rewritten = file.clone();
        crate::impact::BEFORE_TEXT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |_: &str| {
                std::fs::write(&rewritten, "export function a() {\n  return 99;\n}\n").unwrap()
            }))
        });
        assert_eq!(ask(), ["a", "b"]);
        std::fs::write(&file, &edited).unwrap();
        assert_eq!(ask(), ["a"]);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0055 (audit 20 G1): a user of a changed method, itself an uncommitted file, read
    /// while it is rewritten drops out of the method's users; that answer is returned but not
    /// kept, so the next call, the user back as the view has it, lists it again. Here the user's
    /// own comparison read sees the view's content; only the read of its text for the method's
    /// users does not.
    #[test]
    fn a_changed_answer_that_read_a_rewritten_user_is_not_kept() {
        let shape = "export class Shape {\n  area() {\n    return 1;\n  }\n}\n";
        let app = "import { Shape } from \"./shape\";\n\nexport function total() {\n  return new Shape().area();\n}\n";
        let (dir, repo) = repo_with(
            "changed-user-race",
            &[("src/shape.ts", shape), ("src/app.ts", app)],
        );
        std::fs::write(
            repo.join("src/shape.ts"),
            shape.replace("return 1;", "return 10;"),
        )
        .unwrap();
        // The user, modified too (an overlay file), still calls the method.
        let user = repo.join("src/app.ts");
        let modified = format!("{app}\nexport const one = 1;\n");
        std::fs::write(&user, &modified).unwrap();
        let ops = Ops::open(&dir.join("home")).unwrap();
        let cwd = repo.to_string_lossy().into_owned();
        let users_of_area = || -> Vec<String> {
            let answer = ops
                .handle(
                    "impact",
                    serde_json::json!({"cwd": cwd, "target": crate::impact::CHANGED, "json": true}),
                )
                .unwrap();
            let symbols = answer["symbols"].as_array().expect("symbols");
            let area = symbols
                .iter()
                .find(|s| s["name"] == "Shape.area")
                .unwrap_or_else(|| panic!("no Shape.area in {answer}"));
            area["users"]
                .as_array()
                .expect("users")
                .iter()
                .map(|u| u["path"].as_str().unwrap().to_string())
                .collect()
        };
        // The changed files are compared in path order, `src/app.ts` first: the user is
        // rewritten just before `src/shape.ts` is read, after its own comparison read.
        let rewritten = user.clone();
        crate::impact::BEFORE_TEXT.with(|h| {
            *h.borrow_mut() = Some(Box::new(move |_: &str| {
                crate::impact::BEFORE_TEXT.with(|h| {
                    *h.borrow_mut() = Some(Box::new(move |_: &str| {
                        std::fs::write(&rewritten, "export const two = 2;\n").unwrap()
                    }))
                })
            }))
        });
        assert_eq!(users_of_area(), Vec::<String>::new());
        std::fs::write(&user, &modified).unwrap();
        assert_eq!(users_of_area(), ["src/app.ts"]);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// How long a test waits for another thread before it fails.
    const PATIENCE: Duration = Duration::from_secs(30);

    /// One request, answered as text.
    fn ask(ops: &Ops, method: &str, root: &Path, text: Option<&str>) -> String {
        let mut params = serde_json::json!({"cwd": root.to_string_lossy()});
        if let Some(t) = text {
            params["text"] = t.into();
        }
        match ops.handle(method, params).unwrap() {
            Value::String(s) => s,
            v => v.to_string(),
        }
    }

    /// Runs `f` with the worktree's root at each refresh's scan on this thread.
    fn on_scan(f: impl FnMut(&str) + 'static) {
        BEFORE_SCAN.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }

    /// Runs `f` between each two batches of a clearing on this thread.
    fn on_reformat(f: impl FnMut(&str) + 'static) {
        BEFORE_REFORMAT.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }

    /// A scan hook that counts every scan in `scans` and holds the first until `go` gives a
    /// message, saying through `entered` that it began; `released` is set when `go` did.
    fn hold_first(
        scans: Arc<std::sync::atomic::AtomicUsize>,
        entered: std::sync::mpsc::Sender<()>,
        go: std::sync::mpsc::Receiver<()>,
        released: Arc<std::sync::atomic::AtomicBool>,
    ) -> impl FnMut(&str) {
        move |_| {
            use std::sync::atomic::Ordering::SeqCst;
            if scans.fetch_add(1, SeqCst) == 0 {
                entered.send(()).unwrap();
                released.store(go.recv_timeout(PATIENCE).is_ok(), SeqCst);
            }
        }
    }

    /// Waits until calls waited for another's refresh `n` times in all.
    fn until_waited(ops: &Ops, n: usize) {
        let start = Instant::now();
        while ops.flights.waits.load(std::sync::atomic::Ordering::SeqCst) < n {
            assert!(start.elapsed() < PATIENCE, "no call waited for the refresh");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Decision 0060: a refresh scans without the store's lock, so while the scan of one
    /// worktree is held, another worktree's calls are answered, its own refresh included.
    #[test]
    fn a_slow_scan_in_one_worktree_does_not_delay_another() {
        let (dir_a, a) = repo_with("slow-a", &[("src/a.ts", "export function alpha() {}\n")]);
        let (dir_b, b) = repo_with("slow-b", &[("src/b.ts", "export function beta() {}\n")]);
        let ops = Ops::open(&dir_a.join("home")).unwrap();
        ask(&ops, "index", &b, None);
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let (scans, released) = (scans.clone(), released.clone());
            let slow = s.spawn(|| {
                on_scan(hold_first(scans, entered_tx, go_rx, released));
                ask(&ops, "locate", &a, Some("alpha"))
            });
            entered.recv_timeout(PATIENCE).expect("the scan of A began");
            // Answered while A's scan is held: B's `locate`, and B's own refresh and walk.
            let located = ask(&ops, "locate", &b, Some("beta"));
            let indexed = ask(&ops, "index", &b, None);
            go.send(()).unwrap();
            assert!(located.contains("src/b.ts"), "{located}");
            assert!(indexed.starts_with("synced "), "{indexed}");
            let answer = slow.join().unwrap();
            assert!(answer.contains("src/a.ts"), "{answer}");
        });
        assert!(
            released.load(std::sync::atomic::Ordering::SeqCst),
            "B's calls waited for A's scan"
        );
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    /// Decision 0060: a second call that finds its worktree being refreshed waits for that
    /// refresh and uses it: the worktree is scanned once. Both calls find the profile loaded
    /// and the worktree stale by the window, so the second waits as a stale call, not for a
    /// profile reload (audit 22 L4).
    #[test]
    fn two_refreshes_of_one_worktree_scan_once() {
        let (dir, a) = repo_with("once", &[("src/a.ts", "export function alpha() {}\n")]);
        let mut ops = Ops::open(&dir.join("home")).unwrap();
        ops.window = Duration::from_secs(3600);
        ask(&ops, "index", &a, None);
        let root = git::discover(&a).unwrap().root;
        ops.with_inner(|i| {
            i.worktrees.get_mut(&root).unwrap().refreshed = None;
            Ok(())
        })
        .unwrap();
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let ops = &ops;
        let a = &a;
        let (first, second) = std::thread::scope(|s| {
            let (held_scans, held_released) = (scans.clone(), released.clone());
            let first = s.spawn(move || {
                on_scan(hold_first(held_scans, entered_tx, go_rx, held_released));
                ask(ops, "locate", a, Some("alpha"))
            });
            entered
                .recv_timeout(PATIENCE)
                .expect("the first scan began");
            let counted = scans.clone();
            let second = s.spawn(move || {
                on_scan(move |_| {
                    counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                });
                ask(ops, "locate", a, Some("alpha"))
            });
            until_waited(ops, 1);
            go.send(()).unwrap();
            (first.join().unwrap(), second.join().unwrap())
        });
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert!(first.contains("src/a.ts"), "{first}");
        assert_eq!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 22 L2: a call that asks for the walk does not answer from a walk that began after
    /// it while that walk's refresh still runs (it may still be indexing what the walk found):
    /// it waits for the refresh. The walk is recorded here by hand while a refresh's scan is
    /// held, as a walking refresh records it right after its sync's write.
    #[test]
    fn a_walk_call_waits_for_the_refresh_that_walked() {
        let (dir, a) = repo_with("walked", &[("src/a.ts", "export function alpha() {}\n")]);
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let checkout = git::discover(&a).unwrap();
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let (ops, a, checkout) = (&ops, &a, &checkout);
        let after_the_refresh = std::thread::scope(|s| {
            let (held_scans, held_released) = (scans.clone(), released.clone());
            let slow = s.spawn(move || {
                on_scan(hold_first(held_scans, entered_tx, go_rx, held_released));
                ask(ops, "index", a, None)
            });
            entered.recv_timeout(PATIENCE).expect("the scan began");
            ops.with_inner(|i| {
                let w = i.worktrees.get_mut(&checkout.root).unwrap();
                w.walked = Some((Instant::now() + PATIENCE, crate::note::now()));
                Ok(())
            })
            .unwrap();
            let seen = released.clone();
            let walker = s.spawn(move || {
                ops.with_fresh_repo(checkout, |_, _| Ok(())).unwrap();
                seen.load(std::sync::atomic::Ordering::SeqCst)
            });
            until_waited(ops, 1);
            go.send(()).unwrap();
            slow.join().unwrap();
            walker.join().unwrap()
        });
        assert!(
            after_the_refresh,
            "the walk call answered during the refresh"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0060: a worktree forgotten (`repo forget`) while its refresh scans gets nothing
    /// from that scan; the refresh starts again and syncs it afresh.
    #[test]
    fn a_forget_during_a_scan_starts_the_refresh_again() {
        let (dir, a) = repo_with("forget", &[("src/a.ts", "export function alpha() {}\n")]);
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        std::fs::write(a.join("src/a.ts"), "export function gamma() {}\n").unwrap();
        let root = git::discover(&a).unwrap().root;
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let indexed = std::thread::scope(|s| {
            let (scans, released) = (scans.clone(), released.clone());
            let slow = s.spawn(|| {
                on_scan(hold_first(scans, entered_tx, go_rx, released));
                ask(&ops, "index", &a, None)
            });
            entered.recv_timeout(PATIENCE).expect("the scan began");
            assert!(ops.with_inner(|i| i.drop_worktree(&root)).unwrap());
            go.send(()).unwrap();
            slow.join().unwrap()
        });
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(indexed.contains(" 1 tracked,"), "{indexed}");
        let found = ask(&ops, "locate", &a, Some("gamma"));
        assert!(found.contains("src/a.ts"), "{found}");
        let status = ask(&ops, "status", &a, None);
        assert!(status.contains("tracked files: 1\n"), "{status}");
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 22 L1: a repo removed while a call's refresh scans, with unlisted repos ignored,
    /// is no longer served: the call stops with the refusal instead of syncing it again.
    #[test]
    fn a_remove_during_a_scan_does_not_sync_the_repo_again() {
        let (dir, a) = repo_with("remove", &[("src/a.ts", "export function alpha() {}\n")]);
        let home = dir.join("home");
        let checkout = git::discover(&a).unwrap();
        crate::registry::set(&home, &checkout.common_dir, false).unwrap();
        crate::registry::set_policy(&home, crate::registry::Policy::Ignore).unwrap();
        let ops = Ops::open(&home).unwrap();
        ops.list_changed();
        ask(&ops, "index", &a, None);
        std::fs::write(a.join("src/a.ts"), "export function gamma() {}\n").unwrap();
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let indexed = std::thread::scope(|s| {
            let (scans, released) = (scans.clone(), released.clone());
            let slow = s.spawn(|| {
                on_scan(hold_first(scans, entered_tx, go_rx, released));
                ops.handle("index", serde_json::json!({"cwd": a.to_string_lossy()}))
            });
            entered.recv_timeout(PATIENCE).expect("the scan began");
            crate::repo::handle(
                &ops,
                "repo.remove",
                &serde_json::json!({"repo": checkout.common_dir, "cwd": a.to_string_lossy()}),
            )
            .unwrap();
            go.send(()).unwrap();
            slow.join().unwrap()
        });
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
        let error = format!("{:#}", indexed.expect_err("the held call answered"));
        assert!(error.contains("does not track this repository"), "{error}");
        let id = ops.with_inner(|i| i.store.worktree_id(&checkout.root));
        assert_eq!(id.unwrap(), None);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 31 F1: a repo removed while the first refresh after a format change clears the
    /// old contents is not synced again either.
    #[test]
    fn a_remove_during_a_clearing_does_not_sync_the_repo_again() {
        let (dir, a) = repo_with(
            "remove-clearing",
            &[("src/a.ts", "export function alpha() {}\n")],
        );
        let home = dir.join("home");
        let checkout = git::discover(&a).unwrap();
        crate::registry::set(&home, &checkout.common_dir, false).unwrap();
        crate::registry::set_policy(&home, crate::registry::Policy::Ignore).unwrap();
        let ops = Ops::open(&home).unwrap();
        ops.list_changed();
        ask(&ops, "index", &a, None);
        drop(ops);
        rusqlite::Connection::open(home.join("index.db"))
            .unwrap()
            .execute_batch("UPDATE lang_format SET format = format - 1 WHERE lang = 'TypeScript'")
            .unwrap();
        let ops = Ops::open(&home).unwrap();
        ops.list_changed();
        let batches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let indexed = std::thread::scope(|s| {
            let (batches, released) = (batches.clone(), released.clone());
            let slow = s.spawn(|| {
                on_reformat(hold_first(batches, entered_tx, go_rx, released));
                ops.handle("index", serde_json::json!({"cwd": a.to_string_lossy()}))
            });
            entered.recv_timeout(PATIENCE).expect("the clearing began");
            crate::repo::handle(
                &ops,
                "repo.remove",
                &serde_json::json!({"repo": checkout.common_dir, "cwd": a.to_string_lossy()}),
            )
            .unwrap();
            go.send(()).unwrap();
            slow.join().unwrap()
        });
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
        let error = format!("{:#}", indexed.expect_err("the held call answered"));
        assert!(error.contains("does not track this repository"), "{error}");
        let id = ops.with_inner(|i| i.store.worktree_id(&checkout.root));
        assert_eq!(id.unwrap(), None);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0060: a write to the worktree's stored view while its refresh scans (here
    /// `read` dropping a kept stat) makes the scan stale: nothing of it is written, and the
    /// refresh scans again from the newer rows.
    #[test]
    fn a_view_written_during_a_scan_starts_the_refresh_again() {
        let (dir, a) = repo_with("rows", &[("src/a.ts", "export function alpha() {}\n")]);
        // Untracked, and older than git's racy window, so its row keeps its stat.
        let notes = a.join("notes.md");
        std::fs::write(&notes, "# Notes\n").unwrap();
        std::fs::File::options()
            .write(true)
            .open(&notes)
            .unwrap()
            .set_modified(std::time::SystemTime::now() - Duration::from_secs(60))
            .unwrap();
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let root = git::discover(&a).unwrap().root;
        let stat = || {
            ops.with_inner(|i| {
                let id = i.store.worktree_id(&root)?.unwrap();
                store::overlay_stat(&i.store, id, "notes.md")
            })
            .unwrap()
        };
        assert!(stat().is_some());
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        std::thread::scope(|s| {
            let (scans, released) = (scans.clone(), released.clone());
            let slow = s.spawn(|| {
                on_scan(hold_first(scans, entered_tx, go_rx, released));
                ask(&ops, "index", &a, None)
            });
            entered.recv_timeout(PATIENCE).expect("the scan began");
            ops.with_inner(|i| {
                let id = i.store.worktree_id(&root)?.unwrap();
                store::forget_stat(&i.store, id, "notes.md")
            })
            .unwrap();
            go.send(()).unwrap();
            slow.join().unwrap();
        });
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 2);
        // The second scan hashed the file again and kept its stat.
        assert!(stat().is_some());
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0060: a profile changed while the worktree's refresh scans is loaded only once
    /// that refresh ended, so the refresh writes under the profile it began with; a call that
    /// needs the new profile waits for it, and the next refresh applies the new profile.
    #[test]
    fn a_profile_reload_waits_for_the_scan_in_progress() {
        let (dir, a) = repo_with(
            "reload",
            &[
                ("src/a.ts", "export function alpha() {}\n"),
                ("src/secret.ts", "export function hiddenThing() {}\n"),
            ],
        );
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let ops = &ops;
        let a = &a;
        let (text, after_the_scan) = std::thread::scope(|s| {
            let (held_scans, held_released) = (scans.clone(), released.clone());
            let slow = s.spawn(move || {
                on_scan(hold_first(held_scans, entered_tx, go_rx, held_released));
                ask(ops, "index", a, None)
            });
            entered.recv_timeout(PATIENCE).expect("the scan began");
            std::fs::write(
                a.join(".beacon.toml"),
                "[exclude]\nnever_index = [\"src/secret.ts\"]\n",
            )
            .unwrap();
            let seen = released.clone();
            let status = s.spawn(move || {
                let text = ask(ops, "status", a, None);
                (text, seen.load(std::sync::atomic::Ordering::SeqCst))
            });
            until_waited(ops, 1);
            go.send(()).unwrap();
            slow.join().unwrap();
            status.join().unwrap()
        });
        assert!(after_the_scan, "the reload did not wait for the scan");
        assert!(text.contains(".beacon.toml"), "{text}");
        ask(ops, "index", a, None);
        let found = ask(ops, "locate", a, Some("hiddenThing"));
        assert!(!found.contains("src/secret.ts"), "{found}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Audit 20 N1: an import graph built while a config file it reads does not match the view
    /// (rewritten since the refresh) resolves without that config; it is returned but not
    /// kept, so the next call, the file back as the view has it, resolves the alias again.
    #[test]
    fn an_import_graph_built_from_a_missed_read_is_not_kept() {
        let config =
            "{\"compilerOptions\": {\"baseUrl\": \".\", \"paths\": {\"@/*\": [\"src/*\"]}}}\n";
        let (dir, a) = repo_with(
            "missed-config",
            &[
                ("tsconfig.json", config),
                (
                    "src/a.ts",
                    "import { b } from \"@/b\";\nexport const a = b;\n",
                ),
                ("src/b.ts", "export const b = 1;\n"),
            ],
        );
        // An overlay file, read from the working tree by the graph.
        let edited = format!("{config}\n");
        std::fs::write(a.join("tsconfig.json"), &edited).unwrap();
        let ops = Ops::open(&dir.join("home")).unwrap();
        let checkout = git::discover(&a).unwrap();
        ops.index(&checkout).unwrap();
        let importers = || -> Vec<String> {
            let (snapshot, repo) = ops
                .answer_setup(&checkout, Fresh::default(), false)
                .unwrap();
            let graphs = ops.graphs(&snapshot, &checkout, &repo).unwrap();
            graphs
                .import
                .importers("src/b.ts")
                .into_iter()
                .map(String::from)
                .collect()
        };
        std::fs::write(a.join("tsconfig.json"), "{}\n").unwrap();
        assert_eq!(importers(), Vec::<String>::new());
        std::fs::write(a.join("tsconfig.json"), &edited).unwrap();
        assert_eq!(importers(), ["src/a.ts"]);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Runs `f` with the worktree's root each time an answer's snapshot begins on this thread.
    fn on_answer(f: impl FnMut(&str) + 'static) {
        BEFORE_ANSWER.with(|h| *h.borrow_mut() = Some(Box::new(f)));
    }

    /// A request answered as text or an error's text.
    fn try_ask(ops: &Ops, method: &str, params: Value) -> String {
        match ops.handle(method, params) {
            Ok(Value::String(s)) => s,
            Ok(v) => v.to_string(),
            Err(e) => format!("{e:#}"),
        }
    }

    /// Runs `slow` on a thread whose first answer is held once its snapshot began, then `meanwhile`
    /// on this one, then lets the held answer go. Returns both results and whether the held
    /// answer was let go by this test, not by `PATIENCE` running out (which `meanwhile` waiting
    /// for it would cause).
    fn while_an_answer_is_held<A: Send, B>(
        slow: impl FnOnce() -> A + Send,
        meanwhile: impl FnOnce() -> B,
    ) -> (A, B, bool) {
        let scans = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel();
        let (a, b) = std::thread::scope(|s| {
            let (scans, held_released) = (scans.clone(), released.clone());
            let slow = s.spawn(move || {
                on_answer(hold_first(scans, entered_tx, go_rx, held_released));
                slow()
            });
            entered.recv_timeout(PATIENCE).expect("the answer began");
            let b = meanwhile();
            go.send(()).unwrap();
            (slow.join().unwrap(), b)
        });
        (a, b, released.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Decision 0062: answers run on snapshots without the store's lock, so while one answer
    /// is held, others are answered: in the same worktree and in another, the hooks' outline
    /// lookup and a refresh with its writes included.
    #[test]
    fn answers_run_at_once_in_one_worktree_and_in_two() {
        let big = (0..600)
            .map(|i| format!("export function part{i}() {{\n  return {i};\n}}\n"))
            .collect::<String>();
        let (dir_a, a) = repo_with(
            "at-once-a",
            &[
                ("src/a.ts", "export function alpha() {}\n"),
                ("src/big.ts", &big),
            ],
        );
        let (dir_b, b) = repo_with("at-once-b", &[("src/b.ts", "export function beta() {}\n")]);
        let ops = Ops::open(&dir_a.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        ask(&ops, "index", &b, None);
        let hint = serde_json::json!({"cwd": a.to_string_lossy(), "path": "src/big.ts",
            "session": "s", "agent": "", "tool": "Read"});
        let (slow, (same, other, hinted, indexed), released) = while_an_answer_is_held(
            || ask(&ops, "locate", &a, Some("alpha")),
            || {
                (
                    ask(&ops, "locate", &a, Some("alpha")),
                    ask(&ops, "locate", &b, Some("beta")),
                    try_ask(&ops, "hint", hint.clone()),
                    ask(&ops, "index", &a, None),
                )
            },
        );
        assert!(released, "the other answers waited for the held one");
        assert!(slow.contains("src/a.ts"), "{slow}");
        assert_eq!(slow, same);
        assert!(other.contains("src/b.ts"), "{other}");
        assert!(hinted.contains("part0"), "{hinted}");
        assert!(indexed.starts_with("synced "), "{indexed}");
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    /// Decision 0062: an answer held on its snapshot while an edit is synced and indexed
    /// answers from the state it began at, whole; the lists and symbols it read are not served
    /// to the calls after the write, which see the new state.
    #[test]
    fn an_answer_beside_a_sync_and_an_index_reads_one_state() {
        let (dir, a) = repo_with("one-state", &[("src/a.ts", "export function alpha() {}\n")]);
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let (slow, after, _) = while_an_answer_is_held(
            || ask(&ops, "locate", &a, Some("alpha")),
            || {
                std::fs::write(a.join("src/a.ts"), "export function gamma() {}\n").unwrap();
                std::fs::write(a.join("src/c.ts"), "export function alphaToo() {}\n").unwrap();
                ask(&ops, "index", &a, None);
                ask(&ops, "locate", &a, Some("gamma"))
            },
        );
        // The old state: `alpha` in `src/a.ts`, no `src/c.ts`.
        assert!(slow.contains("src/a.ts"), "{slow}");
        assert!(!slow.contains("src/c.ts"), "{slow}");
        assert!(after.contains("src/a.ts"), "{after}");
        // After the held answer filled what it could: the new state only.
        let alpha = ask(&ops, "locate", &a, Some("alpha"));
        assert!(alpha.contains("src/c.ts"), "{alpha}");
        assert!(!alpha.contains("src/a.ts"), "{alpha}");
        let gamma = ask(&ops, "locate", &a, Some("gamma"));
        assert!(gamma.contains("src/a.ts"), "{gamma}");
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The roots whose graphs are kept, and how many `impact --changed` answers.
    fn kept(ops: &Ops) -> (Vec<String>, usize) {
        ops.with_inner(|i| {
            let roots = i.graphs.roots().into_iter().map(String::from).collect();
            Ok((roots, i.changed.len()))
        })
        .unwrap()
    }

    /// Decision 0062: a graph built on a snapshot the worktree has moved past while it was
    /// built (an edit synced and indexed) is used for its answer but not kept; built on a
    /// current snapshot, it is.
    #[test]
    fn a_graph_built_during_a_write_is_not_kept() {
        let (dir, a) = repo_with(
            "graph-race",
            &[
                (
                    "src/a.ts",
                    "import { b } from \"./b\";\nexport const a = b;\n",
                ),
                ("src/b.ts", "export const b = 1;\n"),
            ],
        );
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let impact = || {
            try_ask(
                &ops,
                "impact",
                serde_json::json!({"cwd": a.to_string_lossy(), "target": "src/b.ts"}),
            )
        };
        let (slow, _, released) = while_an_answer_is_held(impact, || {
            std::fs::write(a.join("src/b.ts"), "export const b = 2;\n").unwrap();
            ask(&ops, "index", &a, None)
        });
        assert!(released);
        assert!(slow.contains("src/a.ts"), "{slow}");
        assert_eq!(kept(&ops).0, Vec::<String>::new());
        assert!(impact().contains("src/a.ts"));
        assert_eq!(kept(&ops).0, [git::discover(&a).unwrap().root]);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0062: an `impact --changed` answer worked out on a snapshot the worktree moved
    /// past meanwhile (another file edited, synced and indexed: the answer reads none of it)
    /// is returned but not kept; the next call answers for the new state, keeps it, and serves
    /// it again to the call after.
    #[test]
    fn a_changed_answer_from_a_passed_snapshot_is_not_kept() {
        let c = "export function c() {\n  return 3;\n}\n";
        let (dir, repo) = repo_with(
            "changed-snapshot",
            &[
                ("src/a.ts", "export function a() {\n  return 1;\n}\n"),
                ("src/c.ts", c),
            ],
        );
        std::fs::write(
            repo.join("src/a.ts"),
            "export function a() {\n  return 10;\n}\n",
        )
        .unwrap();
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &repo, None);
        let changed = || -> Vec<String> {
            let answer = ops
                .handle(
                    "impact",
                    serde_json::json!({"cwd": repo.to_string_lossy(),
                        "target": crate::impact::CHANGED, "json": true}),
                )
                .unwrap();
            let names = answer["symbols"].as_array().expect("symbols");
            names
                .iter()
                .map(|s| s["name"].as_str().unwrap().to_string())
                .collect()
        };
        let (slow, _, released) = while_an_answer_is_held(changed, || {
            std::fs::write(repo.join("src/c.ts"), c.replace("return 3;", "return 30;")).unwrap();
            ask(&ops, "index", &repo, None)
        });
        assert!(released);
        assert_eq!(slow, ["a"]);
        assert_eq!(kept(&ops).1, 0);
        assert_eq!(changed(), ["a", "c"]);
        assert_eq!(kept(&ops).1, 1);
        assert_eq!(changed(), ["a", "c"]);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decisions 0055 and 0062: a read of a view file that misses in another worktree, made
    /// while an `impact --changed` answer is worked out, leaves that answer kept; the other
    /// worktree's answer, resting on its own missed read, is not.
    #[test]
    fn a_missed_read_in_another_worktree_leaves_a_changed_answer_kept() {
        let head = "export function a() {\n  return 1;\n}\n";
        let edited = head.replace("return 1;", "return 10;");
        let (dir_a, a) = repo_with("missed-elsewhere-a", &[("src/a.ts", head)]);
        let (dir_b, b) = repo_with("missed-elsewhere-b", &[("src/a.ts", head)]);
        for repo in [&a, &b] {
            std::fs::write(repo.join("src/a.ts"), &edited).unwrap();
        }
        let ops = Ops::open(&dir_a.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        ask(&ops, "index", &b, None);
        let changed = |repo: &Path| -> Vec<String> {
            let answer = ops
                .handle(
                    "impact",
                    serde_json::json!({"cwd": repo.to_string_lossy(),
                        "target": crate::impact::CHANGED, "json": true}),
                )
                .unwrap();
            let names = answer["symbols"].as_array().expect("symbols");
            names
                .iter()
                .map(|s| s["name"].as_str().unwrap().to_string())
                .collect()
        };
        let (entered_tx, entered) = std::sync::mpsc::channel();
        let (go, go_rx) = std::sync::mpsc::channel::<()>();
        let (slow, other) = std::thread::scope(|s| {
            // `a`'s answer is held just before it reads its changed file's text.
            let slow = s.spawn(|| {
                crate::impact::BEFORE_TEXT.with(|h| {
                    *h.borrow_mut() = Some(Box::new(move |_: &str| {
                        entered_tx.send(()).unwrap();
                        go_rx.recv_timeout(PATIENCE).unwrap();
                    }))
                });
                changed(&a)
            });
            entered.recv_timeout(PATIENCE).expect("the answer began");
            // Meanwhile `b`'s changed file is rewritten after its refresh, before it is read.
            let rewritten = b.join("src/a.ts");
            crate::impact::BEFORE_TEXT.with(|h| {
                *h.borrow_mut() = Some(Box::new(move |_: &str| {
                    std::fs::write(&rewritten, "export function z() {}\n").unwrap()
                }))
            });
            let other = changed(&b);
            go.send(()).unwrap();
            (slow.join().unwrap(), other)
        });
        assert_eq!(slow, ["a"]);
        assert_eq!(other, ["a"]);
        // `a`'s answer only: `b`'s read missed.
        assert_eq!(kept(&ops).1, 1);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir_a);
        let _ = std::fs::remove_dir_all(&dir_b);
    }

    /// Decision 0062: a repo removed or paused while an answer about it runs on its snapshot:
    /// the answer is the snapshot's, and nothing it worked out is kept for the forgotten
    /// worktree.
    #[test]
    fn a_remove_or_pause_during_an_answer_keeps_nothing_of_it() {
        for method in ["repo.remove", "repo.pause"] {
            remove_or_pause_during_an_answer(method);
        }
    }

    fn remove_or_pause_during_an_answer(method: &str) {
        let (dir, a) = repo_with(
            &method.replace('.', "-"),
            &[
                (
                    "src/a.ts",
                    "import { b } from \"./b\";\nexport const a = b;\n",
                ),
                ("src/b.ts", "export const b = 1;\n"),
            ],
        );
        let home = dir.join("home");
        let checkout = git::discover(&a).unwrap();
        crate::registry::set(&home, &checkout.common_dir, false).unwrap();
        crate::registry::set_policy(&home, crate::registry::Policy::Ignore).unwrap();
        let ops = Ops::open(&home).unwrap();
        ops.list_changed();
        ask(&ops, "index", &a, None);
        let impact = || {
            try_ask(
                &ops,
                "impact",
                serde_json::json!({"cwd": a.to_string_lossy(), "target": "src/b.ts"}),
            )
        };
        let (slow, _, released) = while_an_answer_is_held(impact, || {
            crate::repo::handle(
                &ops,
                method,
                &serde_json::json!({"repo": checkout.common_dir, "cwd": a.to_string_lossy()}),
            )
            .unwrap()
        });
        assert!(released, "{method}");
        assert!(slow.contains("src/a.ts"), "{method}: {slow}");
        assert_eq!(kept(&ops).0, Vec::<String>::new(), "{method}");
        let (id, known) = ops
            .with_inner(|i| {
                Ok((
                    i.store.worktree_id(&checkout.root)?,
                    i.worktrees.contains_key(&checkout.root),
                ))
            })
            .unwrap();
        assert!(!known, "{method}");
        if method == "repo.remove" {
            assert_eq!(id, None);
        }
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0062: a kept stat that `read` finds stale on its snapshot, which cannot write,
    /// is dropped by the writer at its next hold, so the next sync hashes the file again.
    #[test]
    fn a_stale_stat_a_read_finds_is_dropped_by_the_writer() {
        let (dir, a) = repo_with("stale-stat", &[("src/a.ts", "export const a = 1;\n")]);
        let notes = a.join("notes.md");
        let old = std::time::SystemTime::now() - Duration::from_secs(60);
        let write_old = |text: &str| {
            std::fs::write(&notes, text).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&notes)
                .unwrap()
                .set_modified(old)
                .unwrap();
        };
        write_old("# Notes A\n");
        let ops = Ops::open(&dir.join("home")).unwrap();
        ask(&ops, "index", &a, None);
        let root = git::discover(&a).unwrap().root;
        let stat = || {
            ops.with_inner(|i| {
                let id = i.store.worktree_id(&root)?.unwrap();
                store::overlay_stat(&i.store, id, "notes.md")
            })
            .unwrap()
        };
        assert!(stat().is_some());
        // Same size and time: the kept stat still matches, the content does not.
        write_old("# Notes B\n");
        let read = try_ask(
            &ops,
            "read",
            serde_json::json!({"cwd": a.to_string_lossy(), "target": "notes.md"}),
        );
        assert!(read.contains("changed since the last refresh"), "{read}");
        assert!(stat().is_none());
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Decision 0083, audit 52: the touch log is read under the store's lock, so a busy
    /// `state.db` is waited for briefly, not for the 5 seconds of other read-only connections,
    /// and the read that gives up counts as a write.
    #[test]
    fn a_busy_touch_log_is_waited_for_briefly_and_counts_as_a_write() {
        let (dir, _) = repo_with("busy-touch", &[("src/a.ts", "export const a = 1;\n")]);
        let home = dir.join("home");
        let ops = Ops::open(&home).unwrap();
        drop(State::open(&home.join("state.db")).unwrap());
        // Another connection holding the file exclusively: readers get `SQLITE_BUSY`.
        let hold = rusqlite::Connection::open(home.join("state.db")).unwrap();
        hold.execute_batch("PRAGMA locking_mode = EXCLUSIVE; BEGIN EXCLUSIVE; DELETE FROM touch;")
            .unwrap();
        let started = Instant::now();
        let written = ops
            .with_inner(|i| Ok(i.written_after(&home, "root", 0)))
            .unwrap();
        let took = started.elapsed();
        assert!(written);
        assert!(took < Duration::from_secs(2), "{took:?}");
        drop(hold);
        drop(ops);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
