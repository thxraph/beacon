//! The daemon methods behind `beacon repo` and the page: the repos Beacon knows, adding,
//! removing, pausing and resuming them, their worktrees, their exclusions and folders, the
//! policy for unlisted repos and the read gate's switch. Each answers JSON; `render` turns it
//! into the command's text. See docs/architecture.md#the-repo-list.

use crate::git::{self, Checkout};
use crate::ops::{Inner, Ops};
use crate::profile::{self, same_dir};
use crate::registry::{self, List, Policy, State, Switch};
use crate::store;
use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

/// The daemon methods of this module.
pub const METHODS: &[&str] = &[
    "repo.list",
    "repo.add",
    "repo.remove",
    "repo.pause",
    "repo.resume",
    "repo.worktrees",
    "repo.forget",
    "repo.sync",
    "repo.exclude",
    "repo.folders",
    "repo.unlisted",
    "repo.read_gate",
];

/// Whether `method` is one of this module's.
pub fn is_method(method: &str) -> bool {
    METHODS.contains(&method)
}

/// The repo's name: its profile's `[repo] name`, else the repository's folder name.
pub fn name(home: &Path, checkout: &Checkout) -> String {
    name_from(
        profile::find(home, checkout).ok().flatten().as_ref(),
        checkout,
    )
}

/// `name` from the profile already looked up for the checkout.
pub fn name_from(loaded: Option<&profile::Loaded>, checkout: &Checkout) -> String {
    loaded
        .and_then(|l| l.profile.repo.name.clone())
        .unwrap_or_else(|| profile::repo_name(&checkout.common_dir))
}

/// The repo's name from its common dir alone, looking the profile up from the main worktree.
pub(crate) fn name_of_dir(home: &Path, common_dir: &str) -> String {
    name(home, &dir_checkout(common_dir))
}

/// The checkout `name_of_dir` looks the profile up with: the main worktree's.
fn dir_checkout(common_dir: &str) -> Checkout {
    let root = main_root(common_dir).unwrap_or_else(|| common_dir.to_string());
    Checkout {
        common_dir: common_dir.to_string(),
        index_file: PathBuf::from(&root).join(".git").join("index"),
        root,
    }
}

/// [`name_of_dir`] for the many rows of one answer: the home profiles parsed once, and each
/// common dir looked up once (decision 0065).
pub(crate) struct Names {
    profiles: profile::HomeProfiles,
    seen: HashMap<String, String>,
}

impl Names {
    pub(crate) fn new(home: &Path) -> Names {
        Names {
            profiles: profile::HomeProfiles::load(home),
            seen: HashMap::new(),
        }
    }

    pub(crate) fn of(&mut self, common_dir: &str) -> String {
        if let Some(name) = self.seen.get(common_dir) {
            return name.clone();
        }
        let c = dir_checkout(common_dir);
        let name = name_from(self.profiles.find(&c).ok().flatten().as_ref(), &c);
        self.seen.insert(common_dir.to_string(), name.clone());
        name
    }
}

/// The common dir a `<repo>` argument names: a known repo's name or common dir, else a path
/// inside a repo.
pub(crate) fn resolve(ops: &Ops, cwd: Option<&str>, arg: &str) -> Result<String> {
    ops.with_inner(|inner| {
        Cx {
            ops,
            home: ops.home(),
            cwd,
            inner,
        }
        .resolve(arg)
    })
}

/// The checkout a `<repo>` argument names, as `repo.folders` takes it: the repo's main
/// worktree when it exists, else its first synced one.
pub(crate) fn main_checkout(ops: &Ops, cwd: Option<&str>, arg: &str) -> Result<Checkout> {
    ops.with_inner(|inner| {
        let cx = Cx {
            ops,
            home: ops.home(),
            cwd,
            inner,
        };
        let dir = cx.resolve(arg)?;
        cx.checkout_of(&dir)
    })
}

/// Whether `arg` is the name or common dir of a repo Beacon knows (listed, or in the index),
/// never taking it as a path: what a request from another computer may name (decision 0043).
pub(crate) fn names_known(ops: &Ops, arg: &str) -> Result<bool> {
    ops.with_inner(|inner| {
        let cx = Cx {
            ops,
            home: ops.home(),
            cwd: None,
            inner,
        };
        let known = cx.known(&ops.list()?)?;
        let profiles = profile::HomeProfiles::load(ops.home());
        Ok(known
            .iter()
            .any(|dir| same_dir(dir) == same_dir(arg) || cx.name_with(&profiles, dir) == arg))
    })
}

/// The common dirs of the repos Beacon knows (listed, or in the index), as `repo.list` gives
/// them, compared with [`same_dir`].
pub(crate) fn known_dirs(ops: &Ops) -> Result<Vec<String>> {
    ops.with_inner(|inner| {
        let cx = Cx {
            ops,
            home: ops.home(),
            cwd: None,
            inner,
        };
        Ok(cx
            .known(&ops.list()?)?
            .iter()
            .map(|d| same_dir(d))
            .collect())
    })
}

/// The `state:` line of `beacon status`.
pub fn state_line(list: &List, common_dir: &str) -> String {
    match (list.state(common_dir), list.unlisted) {
        (State::Unlisted, Policy::Track) => "unlisted (tracked on use)".to_string(),
        (State::Unlisted, Policy::Ignore) => "unlisted (ignored)".to_string(),
        (s, _) => s.name().to_string(),
    }
}

pub fn handle(ops: &Ops, method: &str, params: &Value) -> Result<Value> {
    let cwd = params["cwd"].as_str();
    let home = ops.home();
    // Read before the store's lock is taken, on the side (decision 0030).
    let last_calls =
        (method == "repo.list" && params["counts"] != json!(false)).then(|| last_calls(home));
    // Every method runs under the one lock, so no two write the list file at once; the indexing
    // `repo.add` and `repo.sync` ask for runs after it, as every refresh does (decision 0060).
    let (mut out, index) = ops.with_inner(|inner| {
        let mut cx = Cx {
            ops,
            home,
            cwd,
            inner,
        };
        let out = match method {
            "repo.add" => return cx.add(params),
            "repo.sync" => return cx.sync(params),
            "repo.unlisted" => {
                if let Some(p) = params["policy"].as_str() {
                    registry::set_policy(home, Policy::parse(p)?)?;
                    ops.list_changed();
                }
                Ok(json!({
                    "policy": ops.list()?.unlisted.name(),
                    "file": registry::file(home).to_string_lossy(),
                }))
            }
            "repo.read_gate" => {
                if let Some(v) = params["value"].as_str() {
                    registry::set_read_gate(home, Switch::parse(v)?)?;
                    ops.list_changed();
                }
                cx.read_gate()
            }
            "repo.list" => cx.list(last_calls),
            "repo.remove" => cx.remove(params),
            "repo.pause" => cx.pause(params, true),
            "repo.resume" => cx.pause(params, false),
            "repo.worktrees" => cx.worktrees(params),
            "repo.forget" => cx.forget(params),
            "repo.exclude" => cx.exclude(params),
            "repo.folders" => cx.folders(params),
            _ => bail!("unknown method {method}"),
        }?;
        Ok((out, None))
    })?;
    if let Some(checkout) = index {
        out["index"] = json!(ops.index(&checkout)?);
    }
    Ok(out)
}

struct Cx<'a> {
    ops: &'a Ops,
    home: &'a Path,
    cwd: Option<&'a str>,
    inner: &'a mut Inner,
}

/// A worktree row of the store.
struct Synced {
    id: i64,
    root: String,
}

pub(crate) fn str_param<'v>(params: &'v Value, key: &str) -> Result<&'v str> {
    params[key]
        .as_str()
        .filter(|s| !s.is_empty())
        .with_context(|| format!("the request has no {key}"))
}

impl Cx<'_> {
    /// A path argument, relative to the caller's folder when it has one.
    fn path(&self, arg: &str) -> PathBuf {
        match self.cwd {
            Some(c) => Path::new(c).join(arg),
            None => PathBuf::from(arg),
        }
    }

    /// Every repo Beacon knows: the listed ones, then the others in the index.
    fn known(&self, list: &List) -> Result<Vec<String>> {
        let mut out: Vec<String> = list.repos.iter().map(|e| e.path.clone()).collect();
        let stored: Vec<String> = self
            .inner
            .store
            .conn
            .prepare("SELECT common_dir FROM repo ORDER BY common_dir")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for dir in stored {
            if !out.iter().any(|d| same_dir(d) == same_dir(&dir)) {
                out.push(dir);
            }
        }
        Ok(out)
    }

    /// The repo's synced worktrees, by root.
    fn synced(&self, common_dir: &str) -> Result<Vec<Synced>> {
        let rows: Vec<(i64, String, String)> = self
            .inner
            .store
            .conn
            .prepare(
                "SELECT w.id, w.root, r.common_dir FROM worktree w JOIN repo r ON r.id = w.repo_id
                 ORDER BY w.root",
            )?
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        let key = same_dir(common_dir);
        Ok(rows
            .into_iter()
            .filter(|(_, _, dir)| same_dir(dir) == key)
            .map(|(id, root, _)| Synced { id, root })
            .collect())
    }

    /// The `<repo>` argument: a known repo's name or common dir; only when none matches, a path
    /// inside a repo (relative to the caller's folder).
    fn resolve(&self, arg: &str) -> Result<String> {
        let list = self.ops.list()?;
        let mut known = self.known(&list)?;
        // The repo the caller is in counts as known, synced or not.
        if let Some(c) = self.cwd.and_then(|c| git::discover_fast(Path::new(c)).ok())
            && !known.iter().any(|d| same_dir(d) == same_dir(&c.common_dir))
        {
            known.push(c.common_dir);
        }
        let profiles = profile::HomeProfiles::load(self.home);
        let found: Vec<&String> = known
            .iter()
            .filter(|dir| same_dir(dir) == same_dir(arg) || self.name_with(&profiles, dir) == arg)
            .collect();
        match found.as_slice() {
            [one] => Ok(one.to_string()),
            [] => {
                let path = self.path(arg);
                if path.exists()
                    && let Ok(c) = git::discover_fast(&path)
                {
                    return Ok(c.common_dir);
                }
                let names: Vec<String> =
                    known.iter().map(|d| self.name_with(&profiles, d)).collect();
                bail!(
                    "no repo named {arg}; known repos: {}",
                    if names.is_empty() {
                        "none".to_string()
                    } else {
                        names.join(", ")
                    }
                )
            }
            many => bail!(
                "several repos are named {arg}: {}; give a path instead",
                many.iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        }
    }

    /// A checkout to look the repo's profile up with: the main worktree when it exists, else
    /// its first synced worktree.
    fn checkout_of(&self, common_dir: &str) -> Result<Checkout> {
        let main = main_root(common_dir);
        let root = match main.as_deref() {
            Some(m) if Path::new(m).is_dir() => m.to_string(),
            _ => match self.synced(common_dir)?.into_iter().next() {
                Some(s) => s.root,
                None => main.unwrap_or_else(|| common_dir.to_string()),
            },
        };
        Ok(Checkout {
            common_dir: common_dir.to_string(),
            index_file: PathBuf::from(&root).join(".git").join("index"),
            root,
        })
    }

    fn name_of(&self, common_dir: &str) -> String {
        self.name_with(&profile::HomeProfiles::load(self.home), common_dir)
    }

    /// `name_of` with the home profiles already parsed.
    fn name_with(&self, profiles: &profile::HomeProfiles, common_dir: &str) -> String {
        match self.checkout_of(common_dir) {
            Ok(c) => name_from(profiles.find(&c).ok().flatten().as_ref(), &c),
            Err(_) => profile::repo_name(common_dir),
        }
    }

    /// The worktree whose view `files`, `symbols` and `folders` describe: the main one if it
    /// was synced, else the first synced one.
    fn main_synced(&self, common_dir: &str) -> Result<Option<Synced>> {
        let mut all = self.synced(common_dir)?;
        let main = main_root(common_dir).map(|m| same_dir(&m));
        let i = all
            .iter()
            .position(|s| Some(same_dir(&s.root)) == main)
            .unwrap_or(0);
        Ok((!all.is_empty()).then(|| all.swap_remove(i)))
    }

    /// Unix seconds of the latest agent call with `column` equal to `value`: the command line's
    /// rows (`served::CLI`) are no agent's, as in the ledger (decision 0030).
    fn last_call(&self, column: &str, value: &str) -> Option<i64> {
        let sql = format!("SELECT MAX(time) FROM ledger WHERE {column} = ?1 AND session != ?2");
        self.ops
            .with_state(|s| {
                Ok(s.conn()
                    .query_row(&sql, [value, crate::served::CLI], |r| r.get(0))?)
            })
            .ok()
            .flatten()
    }

    /// The symbols of the worktree's effective view, as `worktree_info` counts them (those of
    /// each distinct indexed content once), kept while the worktree's change counter stays the
    /// same (decision 0065): counting them is most of a large repo's time in `repo.list`. The
    /// root is kept too, since a removed worktree's id can be given to a new one.
    fn symbols(&self, worktree: &Synced) -> Result<u64> {
        let store = &self.inner.store;
        let worktree_id = worktree.id;
        let generation = store.generation(worktree_id);
        let mut kept = self
            .ops
            .page
            .symbols
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((at, root, n)) = kept.get(&worktree_id)
            && (*at, root) == (generation, &worktree.root)
        {
            return Ok(*n);
        }
        let n: i64 = store.conn.query_row(
            "SELECT COUNT(*) FROM symbol WHERE blob_id IN (
                 SELECT id FROM blob WHERE state = ?2 AND hash IN (
                     SELECT hash FROM view WHERE worktree_id = ?1 AND source = 1 AND hash IS NOT NULL
                     UNION
                     SELECT hash FROM view i WHERE worktree_id = ?1 AND source = 0 AND NOT EXISTS
                         (SELECT 1 FROM view o WHERE o.worktree_id = ?1 AND o.source = 1 AND o.path = i.path)))",
            rusqlite::params![worktree_id, store::INDEXED],
            |r| r.get(0),
        )?;
        kept.insert(worktree_id, (generation, worktree.root.clone(), n as u64));
        Ok(n as u64)
    }

    /// Forgets the repo's worktrees in memory, so the next call reloads and refreshes.
    fn forget_in_memory(&mut self, common_dir: &str) -> Result<()> {
        for s in self.synced(common_dir)? {
            self.inner.forget_root(&s.root);
        }
        Ok(())
    }

    /// `repo.list`, with the time of each repo's latest agent call (`last_calls`). Without them
    /// (`stats.overview`'s attention-only form), a repo's files, symbols and last call are null:
    /// counting a large view's files is most of the answer's time.
    fn list(&mut self, last_calls: Option<HashMap<String, i64>>) -> Result<Value> {
        let counts = last_calls.is_some();
        let list = self.ops.list()?;
        let profiles = profile::HomeProfiles::load(self.home);
        let mut repos = Vec::new();
        for dir in self.known(&list)? {
            let checkout = self.checkout_of(&dir)?;
            let found = profiles.find(&checkout);
            let name = name_from(found.as_ref().ok().and_then(Option::as_ref), &checkout);
            let (profile, profile_error, read_gate) = match found {
                Ok(l) => (
                    l.as_ref().map(|l| l.file.to_string_lossy().into_owned()),
                    None,
                    l.and_then(|l| l.profile.hooks.read_gate),
                ),
                Err(e) => (None, Some(format!("{e:#}")), None),
            };
            let synced = self.synced(&dir)?;
            let (files, symbols) = match counts.then(|| self.main_synced(&dir)).transpose()? {
                Some(Some(s)) => (
                    json!(store::files_shared(&self.inner.store, s.id)?.len()),
                    json!(self.symbols(&s)?),
                ),
                Some(None) => (json!(0), json!(0)),
                None => (Value::Null, Value::Null),
            };
            repos.push(json!({
                "name": name,
                "repo": dir,
                "state": list.state(&dir).name(),
                "exists": Path::new(&dir).is_dir(),
                "profile": profile,
                "profile_error": profile_error,
                "read_gate": read_gate,
                "worktrees": synced.len(),
                "files": files,
                "symbols": symbols,
                "last_call": last_calls.as_ref().map(|m| m.get(&dir)),
            }));
        }
        Ok(json!({
            "unlisted": list.unlisted.name(),
            "read_gate": list.read_gate.name(),
            "repos": repos,
        }))
    }

    /// The read gate's switch in the list, and the known repos whose profile sets their own
    /// (`[hooks] read_gate`), by their main worktree's profile; a profile that does not parse
    /// is left out.
    fn read_gate(&mut self) -> Result<Value> {
        let list = self.ops.list()?;
        let mut overrides = Vec::new();
        for dir in self.known(&list)? {
            let checkout = self.checkout_of(&dir)?;
            if let Ok(Some(l)) = profile::find(self.home, &checkout)
                && let Some(on) = l.profile.hooks.read_gate
            {
                overrides.push(json!({
                    "name": name_from(Some(&l), &checkout),
                    "repo": dir,
                    "read_gate": on,
                }));
            }
        }
        Ok(json!({
            "read_gate": list.read_gate.name(),
            "file": registry::file(self.home).to_string_lossy(),
            "overrides": overrides,
        }))
    }

    /// `repo.add`, with the checkout to index once the lock is released (its `index`), unless it
    /// was a dry run.
    fn add(&mut self, params: &Value) -> Result<(Value, Option<Checkout>)> {
        let path = match params["path"].as_str().filter(|p| !p.is_empty()) {
            Some(p) => self.path(p),
            None => PathBuf::from(self.cwd.context("the request has no path")?),
        };
        let checkout = git::discover_fast(&path)?;
        let dir = checkout.common_dir.clone();
        let list = self.ops.list()?;
        let was = list.state(&dir).name();
        let applies = profile::find(self.home, &checkout)?;
        let date = crate::init::today();
        let base = json!({
            "name": name(self.home, &checkout),
            "repo": dir,
            "worktree": checkout.root,
            "was": was,
        });
        if params["dry_run"].as_bool().unwrap_or(false) {
            let profile = match &applies {
                Some(l) => json!({"file": l.file.to_string_lossy(), "exists": true}),
                None => {
                    let n = profile::repo_name(&dir);
                    json!({
                        "file": crate::init::proposed_file(self.home, &n).to_string_lossy(),
                        "exists": false,
                        "text": crate::init::propose(&checkout, &n, &date)?,
                    })
                }
            };
            let mut out = base;
            out["dry_run"] = json!(true);
            out["profile"] = profile;
            return Ok((out, None));
        }
        let message = crate::init::profile_step(self.home, &checkout, &date)?;
        registry::set(self.home, &dir, false)?;
        self.ops.list_changed();
        self.forget_in_memory(&dir)?;
        let file = profile::find(self.home, &checkout)?.map(|l| l.file);
        let mut out = base;
        out["name"] = json!(name(self.home, &checkout));
        out["profile"] = json!({
            "file": file.map(|f| f.to_string_lossy().into_owned()),
            "written": applies.is_none(),
            "message": message,
        });
        Ok((out, Some(checkout)))
    }

    fn remove(&mut self, params: &Value) -> Result<Value> {
        let dir = self.resolve(str_param(params, "repo")?)?;
        let checkout = self.checkout_of(&dir)?;
        let repo_name = name(self.home, &checkout);
        let applies = profile::find(self.home, &checkout).ok().flatten();
        let mut roots = Vec::new();
        for s in self.synced(&dir)? {
            self.inner.drop_worktree(&s.root)?;
            self.ops.served.forget_worktree(&s.root);
            roots.push(s.root);
        }
        let listed = registry::remove(self.home, &dir)?;
        self.ops.list_changed();
        let pruned = self.inner.prune()?;
        let profiles = self.home.join("profiles");
        let profile = match applies {
            Some(l) if params["profile"].as_bool() == Some(true) => {
                // Only a home profile made for this repo alone: one without `[repo] path`
                // also applies to other repos of the same folder name.
                let own = l
                    .profile
                    .repo
                    .path
                    .as_deref()
                    .is_some_and(|p| same_dir(p) == same_dir(&dir));
                if own && l.file.starts_with(&profiles) {
                    std::fs::remove_file(&l.file).with_context(|| l.file.display().to_string())?;
                    json!({"file": l.file.to_string_lossy(), "deleted": true})
                } else {
                    let why = if !l.file.starts_with(&profiles) {
                        "it is not in the Beacon home"
                    } else {
                        "its [repo] path is not this repo's, so it can apply to other repos of the same name"
                    };
                    json!({"file": l.file.to_string_lossy(), "deleted": false, "why": why})
                }
            }
            Some(l) => json!({"file": l.file.to_string_lossy(), "deleted": false}),
            None => Value::Null,
        };
        let list = self.ops.list()?;
        Ok(json!({
            "name": repo_name,
            "repo": dir,
            "listed": listed,
            "worktrees": roots,
            "blobs_pruned": pruned.blobs,
            "profile": profile,
            "tracked_again": list.unlisted == Policy::Track,
        }))
    }

    fn pause(&mut self, params: &Value, paused: bool) -> Result<Value> {
        let dir = self.resolve(str_param(params, "repo")?)?;
        let listed = registry::set(self.home, &dir, paused)?;
        self.ops.list_changed();
        self.forget_in_memory(&dir)?;
        Ok(json!({
            "name": self.name_of(&dir),
            "repo": dir,
            "state": self.ops.list()?.state(&dir).name(),
            "was_listed": listed,
        }))
    }

    fn worktrees(&mut self, params: &Value) -> Result<Value> {
        let dir = self.resolve(str_param(params, "repo")?)?;
        let synced = self.synced(&dir)?;
        let mut rows = Vec::new();
        for s in &synced {
            let info = store::worktree_info(&self.inner.store, s.id)?;
            rows.push(json!({
                "root": s.root,
                "exists": Path::new(&s.root).is_dir(),
                "tracked": info.tracked,
                "uncommitted": info.overlay,
                "left_out": info.left_out,
                "last_call": self.last_call("worktree", &s.root),
            }));
        }
        let unsynced = git_worktrees(&dir).map(|all| {
            all.iter()
                .filter(|r| !synced.iter().any(|s| same_dir(&s.root) == same_dir(r)))
                .count()
        });
        Ok(json!({
            "name": self.name_of(&dir),
            "repo": dir,
            "worktrees": rows,
            "unsynced": unsynced,
        }))
    }

    fn forget(&mut self, params: &Value) -> Result<Value> {
        let arg = str_param(params, "root")?;
        let path = self.path(arg);
        let given = git::identity(&path).unwrap_or_else(|_| path.to_string_lossy().into_owned());
        let rows: Vec<String> = self
            .inner
            .store
            .conn
            .prepare("SELECT root FROM worktree")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let Some(root) = rows.into_iter().find(|r| same_dir(r) == same_dir(&given)) else {
            bail!("{given} is not a synced worktree; `beacon repo worktrees <repo>` lists them");
        };
        self.inner.drop_worktree(&root)?;
        self.ops.served.forget_worktree(&root);
        let pruned = self.inner.prune()?;
        Ok(json!({"root": root, "blobs_pruned": pruned.blobs}))
    }

    /// Syncs and indexes the worktree holding `root` now, as `beacon index` there would (the
    /// checkout returned, indexed once the lock is released); with `later`, queues it for the
    /// background thread and answers at once (`beacon upgrade`'s re-index, decision 0053).
    fn sync(&mut self, params: &Value) -> Result<(Value, Option<Checkout>)> {
        let checkout = git::discover_fast(&self.path(str_param(params, "root")?))?;
        let list = self.ops.list()?;
        if let Some(line) =
            registry::refusal(&list, &checkout.common_dir, &name(self.home, &checkout))
        {
            bail!(line);
        }
        if params["later"] == json!(true) {
            self.ops.refresh_later(&checkout);
            return Ok((json!({"root": checkout.root, "queued": true}), None));
        }
        Ok((json!({"root": checkout.root}), Some(checkout)))
    }

    fn exclude(&mut self, params: &Value) -> Result<Value> {
        let dir = self.resolve(str_param(params, "repo")?)?;
        let checkout = self.checkout_of(&dir)?;
        let (search, never, remove) = (
            lines(&params["search"]),
            lines(&params["never"]),
            lines(&params["remove"]),
        );
        let mut note = None;
        if !(search.is_empty() && never.is_empty() && remove.is_empty()) {
            let (file, text, copied) = self.home_profile(&checkout)?;
            let edited = edit_exclude(&text, &search, &never, &remove)?;
            write_profile(&file, &edited)?;
            note = copied;
            self.forget_in_memory(&dir)?;
        }
        let loaded = profile::find(self.home, &checkout)?;
        let left_out = match self.main_synced(&dir)? {
            Some(s) => store::worktree_info(&self.inner.store, s.id)?.left_out,
            None => Vec::new(),
        };
        let text = loaded
            .as_ref()
            .and_then(|l| std::fs::read_to_string(&l.file).ok());
        let (file, search, never) = match &loaded {
            Some(l) => (
                Some(l.file.to_string_lossy().into_owned()),
                l.profile.exclude.search.clone(),
                l.profile.exclude.never_index.clone(),
            ),
            None => (None, Vec::new(), Vec::new()),
        };
        Ok(json!({
            "name": name(self.home, &checkout),
            "repo": dir,
            "profile": file,
            "text": text,
            "note": note,
            "search": search,
            "never_index": never,
            "left_out": left_out,
            "left_out_limit": git::UNTRACKED_FOLDER_LIMIT,
        }))
    }

    /// The home profile to edit for the checkout, its current text, and a note when it was
    /// copied from the in-repo profile or newly proposed. Nothing is written here.
    fn home_profile(&self, checkout: &Checkout) -> Result<(PathBuf, String, Option<String>)> {
        let profiles = self.home.join("profiles");
        let n = profile::repo_name(&checkout.common_dir);
        match profile::find(self.home, checkout)? {
            Some(l) if l.file.starts_with(&profiles) => {
                let text = std::fs::read_to_string(&l.file)
                    .with_context(|| l.file.display().to_string())?;
                Ok((l.file, text, None))
            }
            Some(l) => {
                let file = crate::init::proposed_file(self.home, &n);
                let text = std::fs::read_to_string(&l.file)
                    .with_context(|| l.file.display().to_string())?;
                let mut doc: toml_edit::DocumentMut = text
                    .parse()
                    .with_context(|| format!("profile {}", l.file.display()))?;
                let repo = doc
                    .entry("repo")
                    .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
                let Some(repo) = repo.as_table_like_mut() else {
                    bail!("[repo] in {} is not a table", l.file.display());
                };
                repo.insert("path", toml_edit::value(&checkout.common_dir));
                let note = format!(
                    "copied {} to {} with [repo] path set, and edited the copy; the in-repo file is unchanged",
                    l.file.display(),
                    file.display()
                );
                Ok((file, doc.to_string(), Some(note)))
            }
            None => {
                let file = crate::init::proposed_file(self.home, &n);
                let text = crate::init::propose(checkout, &n, &crate::init::today())?;
                let note = format!("no profile applied; proposed one at {}", file.display());
                Ok((file, text, Some(note)))
            }
        }
    }

    fn folders(&mut self, params: &Value) -> Result<Value> {
        let dir = self.resolve(str_param(params, "repo")?)?;
        let checkout = self.checkout_of(&dir)?;
        let prefix = params["path"]
            .as_str()
            .unwrap_or_default()
            .replace('\\', "/")
            .trim_start_matches("./")
            .trim_matches('/')
            .to_string();
        let Some(main) = self.main_synced(&dir)? else {
            bail!("{} has no synced worktree yet", self.name_of(&dir));
        };
        let loaded = profile::find(self.home, &checkout)?;
        let files = store::files_shared(&self.inner.store, main.id)?;
        let left_out = store::worktree_info(&self.inner.store, main.id)?.left_out;
        let under = |path: &str| -> Option<String> {
            if prefix.is_empty() {
                Some(path.to_string())
            } else {
                path.strip_prefix(&prefix)?
                    .strip_prefix('/')
                    .map(str::to_string)
            }
        };
        // Per folder: its file count and the states seen.
        let mut folders: BTreeMap<String, (usize, [bool; 4])> = BTreeMap::new();
        for f in files.iter() {
            let Some(rest) = under(&f.path) else { continue };
            let Some((first, _)) = rest.split_once('/') else {
                continue;
            };
            let state = match &loaded {
                Some(l) if l.never_indexed(&f.path) => 2,
                Some(l) if l.hidden(&f.path) => 1,
                _ => 0,
            };
            let entry = folders.entry(first.to_string()).or_default();
            entry.0 += 1;
            entry.1[state] = true;
        }
        for lo in &left_out {
            let Some(rest) = under(lo) else { continue };
            let first = rest.split('/').next().unwrap_or_default().to_string();
            folders.entry(first).or_default().1[3] = true;
        }
        const NAMES: [&str; 4] = ["indexed", "search-excluded", "never-indexed", "left-out"];
        let rows: Vec<Value> = folders
            .into_iter()
            .map(|(folder, (files, seen))| {
                let states: Vec<&str> = NAMES
                    .iter()
                    .zip(seen)
                    .filter(|(_, s)| *s)
                    .map(|(n, _)| *n)
                    .collect();
                let path = if prefix.is_empty() {
                    folder.clone()
                } else {
                    format!("{prefix}/{folder}")
                };
                let reason = left_out.iter().any(|lo| lo == &path).then(left_out_reason);
                json!({
                    "name": folder,
                    "pattern": profile::folder_pattern(&path),
                    "path": path,
                    "files": files,
                    "state": if states.len() == 1 { states[0] } else { "mixed" },
                    "reason": reason,
                })
            })
            .collect();
        Ok(json!({
            "name": name(self.home, &checkout),
            "repo": dir,
            "worktree": main.root,
            "path": prefix,
            "folders": rows,
        }))
    }
}

fn left_out_reason() -> String {
    format!(
        "left out for size: more than {} untracked files",
        git::UNTRACKED_FOLDER_LIMIT
    )
}

/// The time of each repo's latest agent call (the `repo` its rows store; the command line's rows,
/// `served::CLI`, are no agent's, as in the ledger), read through a read-only connection of its
/// own (decision 0030); none when the file or its ledger cannot be read, as a repo with no row.
fn last_calls(home: &Path) -> HashMap<String, i64> {
    let read = || -> Result<HashMap<String, i64>> {
        let Some(state) = crate::state::State::open_read_only(&home.join("state.db"))? else {
            return Ok(HashMap::new());
        };
        let mut stmt = state.conn().prepare(
            "SELECT repo, MAX(time) FROM ledger WHERE repo IS NOT NULL AND session != ?1
             GROUP BY repo",
        )?;
        let rows = stmt.query_map([crate::served::CLI], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    };
    read().unwrap_or_default()
}

/// The main worktree's root of a non-bare repo: the folder holding `.git`.
pub(crate) fn main_root(common_dir: &str) -> Option<String> {
    common_dir
        .trim_end_matches('/')
        .strip_suffix("/.git")
        .map(str::to_string)
}

/// Every worktree git knows for the repo, main and linked, as canonical roots; `None` when
/// the repository cannot be opened.
fn git_worktrees(common_dir: &str) -> Option<Vec<String>> {
    let repo = gix::open_opts(common_dir, gix::open::Options::isolated()).ok()?;
    let mut roots = Vec::new();
    if let Some(main) = main_root(common_dir)
        && Path::new(&main).is_dir()
    {
        roots.push(main);
    }
    for proxy in repo.worktrees().ok()? {
        if let Ok(base) = proxy.base()
            && let Ok(id) = git::identity(&base)
        {
            roots.push(id);
        }
    }
    Some(roots)
}

/// Adds and removes exclusion patterns in a profile's text, keeping its comments and order.
fn edit_exclude(
    text: &str,
    search: &[String],
    never: &[String],
    remove: &[String],
) -> Result<String> {
    let mut doc: toml_edit::DocumentMut = text.parse().context("the profile does not parse")?;
    let exclude = doc
        .entry("exclude")
        .or_insert(toml_edit::Item::Table(toml_edit::Table::new()));
    let Some(exclude) = exclude.as_table_like_mut() else {
        bail!("[exclude] in the profile is not a table");
    };
    for (key, add) in [("search", search), ("never_index", never)] {
        if add.is_empty() {
            continue;
        }
        let item = exclude
            .entry(key)
            .or_insert(toml_edit::value(toml_edit::Array::new()));
        let Some(array) = item.as_array_mut() else {
            bail!("exclude.{key} in the profile is not a list");
        };
        for pattern in add {
            if !array.iter().any(|v| v.as_str() == Some(pattern)) {
                array.push(pattern.as_str());
            }
        }
    }
    for pattern in remove {
        let mut found = false;
        for key in ["search", "never_index"] {
            if let Some(array) = exclude.get_mut(key).and_then(|i| i.as_array_mut()) {
                let before = array.len();
                array.retain(|v| v.as_str() != Some(pattern));
                found |= array.len() != before;
            }
        }
        if !found {
            bail!("{pattern} is in neither exclude list of the profile");
        }
    }
    Ok(doc.to_string())
}

/// Writes a profile only if it parses, atomically. A profile that does not parse is not
/// written, and the error says why.
fn write_profile(file: &Path, text: &str) -> Result<()> {
    profile::from_text(file, text)
        .context("the edited profile would not parse, so nothing was written")?;
    registry::write_atomic(file, text)
}

/// Seconds since the epoch as `YYYY-MM-DD HH:MM` UTC, or `never`.
fn when(v: &Value) -> String {
    let Some(t) = v
        .as_i64()
        .and_then(|t| time::OffsetDateTime::from_unix_timestamp(t).ok())
    else {
        return "never".to_string();
    };
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02} UTC",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute()
    )
}

/// The strings of a JSON array; nothing for anything else.
fn lines(v: &Value) -> Vec<String> {
    v.as_array()
        .map(|a| {
            a.iter()
                .filter_map(|s| s.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// The text a `beacon repo` command prints for a method's JSON answer.
pub fn render(method: &str, v: &Value) -> String {
    let s = |key: &str| v[key].as_str().unwrap_or_default().to_string();
    match method {
        "repo.list" => {
            let mut out = vec![format!("unlisted repos: {}", s("unlisted"))];
            let repos = v["repos"].as_array().cloned().unwrap_or_default();
            if repos.is_empty() {
                out.push("no repos known yet".to_string());
            }
            for r in repos {
                let mut state = r["state"].as_str().unwrap_or_default().to_string();
                if r["exists"] == json!(false) {
                    state.push_str(", folder missing");
                }
                out.push(format!(
                    "{}  {}  {state}\n  profile: {}\n  {} worktrees, {} files, {} symbols, last call {}",
                    r["name"].as_str().unwrap_or_default(),
                    r["repo"].as_str().unwrap_or_default(),
                    r["profile"]
                        .as_str()
                        .or(r["profile_error"].as_str())
                        .unwrap_or("none"),
                    r["worktrees"],
                    r["files"],
                    r["symbols"],
                    when(&r["last_call"])
                ));
            }
            out.join("\n")
        }
        "repo.add" if v["dry_run"] == json!(true) => {
            let p = &v["profile"];
            let mut out = format!(
                "would track {} ({}), now {}\nwould sync and index {}",
                s("name"),
                s("repo"),
                s("was"),
                s("worktree")
            );
            if p["exists"] == json!(true) {
                out.push_str(&format!(
                    "\nprofile: {} applies; left unchanged",
                    p["file"].as_str().unwrap_or_default()
                ));
            } else {
                out.push_str(&format!(
                    "\nwould write the profile {}:\n{}",
                    p["file"].as_str().unwrap_or_default(),
                    p["text"].as_str().unwrap_or_default().trim_end()
                ));
            }
            out
        }
        "repo.add" => format!(
            "tracking {} ({})\n{}\n{}",
            s("name"),
            s("repo"),
            v["profile"]["message"].as_str().unwrap_or_default(),
            s("index")
        ),
        "repo.remove" => {
            let mut out = format!("removed {} ({})", s("name"), s("repo"));
            out.push_str(if v["listed"] == json!(true) {
                "\nremoved its entry from the repo list"
            } else {
                "\nit was not in the repo list"
            });
            for root in lines(&v["worktrees"]) {
                out.push_str(&format!("\nremoved the index data of {root}"));
            }
            out.push_str(&format!("\npruned {} blobs", v["blobs_pruned"]));
            match v["profile"]["file"].as_str() {
                Some(f) if v["profile"]["deleted"] == json!(true) => {
                    out.push_str(&format!("\ndeleted the profile {f}"));
                }
                Some(f) => {
                    out.push_str(&format!("\nkept the profile {f}"));
                    if let Some(why) = v["profile"]["why"].as_str() {
                        out.push_str(&format!(": {why}"));
                    }
                }
                None => {}
            }
            out.push_str("\nkept its notes, ledger rows and task packs");
            if v["tracked_again"] == json!(true) {
                out.push_str(
                    "\nunlisted repos are tracked, so it is tracked again on the next call from it",
                );
            }
            out
        }
        "repo.pause" | "repo.resume" => {
            format!("{} ({}) is {}", s("name"), s("repo"), s("state"))
        }
        "repo.worktrees" => {
            let mut out = vec![format!("{} ({})", s("name"), s("repo"))];
            for w in v["worktrees"].as_array().cloned().unwrap_or_default() {
                let missing = if w["exists"] == json!(false) {
                    "  folder missing"
                } else {
                    ""
                };
                out.push(format!(
                    "{}{missing}\n  {} tracked, {} uncommitted, last call {}",
                    w["root"].as_str().unwrap_or_default(),
                    w["tracked"],
                    w["uncommitted"],
                    when(&w["last_call"])
                ));
                for lo in lines(&w["left_out"]) {
                    out.push(format!("  left out {lo}/: {}", left_out_reason()));
                }
            }
            if v["worktrees"].as_array().is_none_or(|a| a.is_empty()) {
                out.push("no synced worktrees".to_string());
            }
            if let Some(n) = v["unsynced"].as_u64()
                && n > 0
            {
                out.push(format!("{n} more git worktrees are not synced yet"));
            }
            out.join("\n")
        }
        "repo.sync" => s("index"),
        "repo.forget" => format!(
            "forgot {}; pruned {} blobs\nit is synced again on the next call from it",
            s("root"),
            v["blobs_pruned"]
        ),
        "repo.exclude" => {
            let mut out = vec![format!("{} ({})", s("name"), s("repo"))];
            if let Some(note) = v["note"].as_str() {
                out.push(note.to_string());
            }
            out.push(format!(
                "profile: {}",
                v["profile"].as_str().unwrap_or("none")
            ));
            out.push(format!("search: {}", lines(&v["search"]).join(", ")));
            out.push(format!(
                "never_index: {}",
                lines(&v["never_index"]).join(", ")
            ));
            for lo in lines(&v["left_out"]) {
                out.push(format!("left out {lo}/: {}", left_out_reason()));
            }
            out.join("\n")
        }
        "repo.folders" => {
            let mut out = vec![format!(
                "{}/{}",
                s("worktree"),
                v["path"].as_str().unwrap_or_default()
            )];
            for f in v["folders"].as_array().cloned().unwrap_or_default() {
                let mut line = format!(
                    "{}/  {} files  {}",
                    f["name"].as_str().unwrap_or_default(),
                    f["files"],
                    f["state"].as_str().unwrap_or_default()
                );
                if let Some(r) = f["reason"].as_str() {
                    line.push_str(&format!("  ({r})"));
                }
                out.push(line);
            }
            if out.len() == 1 {
                out.push("no folders".to_string());
            }
            out.join("\n")
        }
        "repo.unlisted" => format!("unlisted repos: {}  ({})", s("policy"), s("file")),
        "repo.read_gate" => {
            let mut out = vec![format!("read gate: {}  ({})", s("read_gate"), s("file"))];
            for o in v["overrides"].as_array().into_iter().flatten() {
                out.push(format!(
                    "  {} for {} (its profile's [hooks] read_gate)",
                    if o["read_gate"] == json!(true) {
                        "on"
                    } else {
                        "off"
                    },
                    o["name"].as_str().unwrap_or_default(),
                ));
            }
            out.join("\n")
        }
        _ => v.to_string(),
    }
}
