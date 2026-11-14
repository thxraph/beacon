//! The daemon's methods: `index`, `status`, `locate` and `read`, each answered as text for the
//! worktree that holds the caller's `cwd`.

use crate::git::{self, Checkout};
use crate::store::{self, Store};
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Default for `BEACON_REFRESH_MS`.
const REFRESH_MS: u64 = 2000;

pub struct Ops {
    home: PathBuf,
    /// Opened on the first request, so a daemon that lost the race to bind its socket never
    /// touches the database (opening a fresh one creates its tables).
    inner: Mutex<Option<Inner>>,
    window: Duration,
}

struct Inner {
    store: Store,
    /// Per worktree root: when it was last refreshed and how many times this daemon did it.
    refreshed: HashMap<String, (Instant, u64)>,
}

impl Ops {
    /// Serves `<home>/index.db`. The refresh window comes from `BEACON_REFRESH_MS`.
    pub fn open(home: &Path) -> Result<Ops> {
        let ms = match std::env::var("BEACON_REFRESH_MS") {
            Ok(v) => v
                .trim()
                .parse()
                .context("BEACON_REFRESH_MS is not a number")?,
            Err(_) => REFRESH_MS,
        };
        Ok(Ops {
            home: home.to_path_buf(),
            inner: Mutex::new(None),
            window: Duration::from_millis(ms),
        })
    }

    pub fn handle(&self, method: &str, params: Value) -> Result<Value> {
        let Some(cwd) = params["cwd"].as_str() else {
            bail!("the request has no cwd");
        };
        let checkout = git::discover(Path::new(cwd))?;
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_none() {
            *guard = Some(Inner {
                store: Store::open(&self.home.join("index.db"))?,
                refreshed: HashMap::new(),
            });
        }
        let inner = guard.as_mut().expect("opened above");
        let text = match method {
            "index" => inner.refresh(&checkout)?,
            "status" => inner.status(&checkout)?,
            "locate" => {
                inner.refresh_within(&checkout, self.window)?;
                crate::locate::locate(&inner.store, &checkout, &serde_json::from_value(params)?)?
            }
            "read" => {
                inner.refresh_within(&checkout, self.window)?;
                crate::read::read(&inner.store, &checkout, &serde_json::from_value(params)?)?
            }
            _ => bail!("unknown method {method}"),
        };
        Ok(Value::String(text))
    }
}

impl Inner {
    /// Refreshes unless the worktree was refreshed less than `window` ago.
    fn refresh_within(&mut self, checkout: &Checkout, window: Duration) -> Result<()> {
        let fresh = self
            .refreshed
            .get(&checkout.root)
            .is_some_and(|(at, _)| at.elapsed() < window);
        if !fresh {
            self.refresh(checkout)?;
        }
        Ok(())
    }

    /// Syncs the worktree's view and indexes its new blobs; returns what `beacon index` prints.
    fn refresh(&mut self, checkout: &Checkout) -> Result<String> {
        let start = Instant::now();
        let s = store::sync(&mut self.store, checkout)?;
        let synced = start.elapsed().as_millis();
        let i = crate::index::index_worktree(&mut self.store, checkout)?;
        let entry = self
            .refreshed
            .entry(checkout.root.clone())
            .or_insert((Instant::now(), 0));
        *entry = (Instant::now(), entry.1 + 1);
        Ok(format!(
            "synced {}: index {}, {} tracked, {} tracked changed, {} overlay, {} new blobs, {synced} ms\n\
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
    fn status(&self, checkout: &Checkout) -> Result<String> {
        let mut out = format!("repo: {}\nworktree: {}", checkout.common_dir, checkout.root);
        let Some(id) = self.store.worktree_id(&checkout.root)? else {
            out.push_str("\nnever synced; run `beacon index`");
            return Ok(out);
        };
        let info = store::worktree_info(&self.store, id)?;
        let refreshes = self.refreshed.get(&checkout.root).map_or(0, |r| r.1);
        out.push_str(&format!(
            "\ntracked files: {}\noverlay entries: {}\n\
             blobs: {} known, {} indexed, {} skipped, {} not yet indexed\n\
             symbols: {}\ndoc sections: {}\nrefreshes by this daemon: {refreshes}",
            info.tracked,
            info.overlay,
            info.blobs,
            info.indexed,
            info.skipped,
            info.unindexed,
            info.symbols,
            info.doc_sections
        ));
        Ok(out)
    }
}
