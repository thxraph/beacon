//! The per-repo profile: which file applies to a checkout, what it says, and the repo setup
//! (profile plus modules) that `locate`, `read` and `status` answer with. See docs/profile.md.

use crate::budget::DEFAULT_BUDGET;
use crate::git::Checkout;
use crate::modules::{self, Module};
use crate::store::{self, Store};
use anyhow::{Context, Result};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// One profile file. Every section and key is optional; an unknown key is an error.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Profile {
    pub repo: RepoSection,
    pub exclude: Exclude,
    pub modules: Modules,
    pub schema: Schema,
    pub tests: Tests,
    pub budgets: Budgets,
    pub hooks: Hooks,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct RepoSection {
    pub name: Option<String>,
    /// The repo's common git dir.
    pub path: Option<String>,
    pub default_branch: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Exclude {
    /// Never returned by `locate`; still readable by path.
    pub search: Vec<String>,
    /// Never read, indexed or returned.
    pub never_index: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Modules {
    pub adapter: Option<Adapter>,
    pub roots: Vec<String>,
    pub tests: Vec<String>,
    pub manifest: Option<String>,
    /// File names that, directly inside a member folder, hold the module's public surface.
    pub surface: Option<Vec<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Adapter {
    Manifest,
    Directory,
    Workspaces,
}

impl Adapter {
    pub fn name(self) -> &'static str {
        match self {
            Adapter::Manifest => "manifest",
            Adapter::Directory => "directory",
            Adapter::Workspaces => "workspaces",
        }
    }
}

/// Parsed and kept for a later wave.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Schema {
    pub source: Option<String>,
}

/// `command` is the `run:` line of `impact`; `pattern` is kept for a later wave.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Tests {
    pub pattern: Vec<String>,
    pub command: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Budgets {
    pub answer: Option<usize>,
    pub pack: Option<usize>,
    pub card: Option<usize>,
    pub task: Option<usize>,
}

/// What the hooks do for this repo.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Hooks {
    /// The read gate (decision 0048) for this repo, over `read_gate` in the repo list.
    pub read_gate: Option<bool>,
}

/// A profile file that applies to a checkout, with its exclusion globs compiled.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub file: PathBuf,
    pub profile: Profile,
    search: GlobSet,
    never: GlobSet,
    /// The folder part `<glob>` of each `never_index` pattern `<glob>/**`, and `**` for `**`.
    never_folders: GlobSet,
}

impl Loaded {
    /// Whether the file's content must never be read, indexed or returned.
    pub fn never_indexed(&self, path: &str) -> bool {
        self.never.is_match(path)
    }

    /// Whether `never_index` covers the repo-relative folder as a whole: a pattern `<glob>/**`
    /// (or `**`) whose `<glob>` matches the folder or a folder above it, so nothing under it is
    /// ever read. The sync does not walk or count such an untracked folder (decision 0023).
    pub fn never_covers(&self, folder: &str) -> bool {
        folder
            .match_indices('/')
            .map(|(i, _)| &folder[..i])
            .chain([folder])
            .any(|f| self.never_folders.is_match(f))
    }

    /// Whether `locate` must leave the file out.
    pub fn hidden(&self, path: &str) -> bool {
        self.search.is_match(path) || self.never.is_match(path)
    }
}

/// A glob over repo-relative `/` paths, where `*` never crosses a `/`.
pub(crate) fn glob(pattern: &str) -> Result<globset::Glob> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .with_context(|| format!("bad glob {pattern:?}"))
}

/// The exclusion pattern for everything under a repo-relative folder: `<folder>/**`, with
/// `[ ] * ? { }` in the folder's name escaped (`[[]`, `[*]`, ...), so it matches that folder only.
pub fn folder_pattern(folder: &str) -> String {
    format!("{}/**", globset::escape(folder))
}

fn glob_set(patterns: &[String]) -> Result<GlobSet> {
    let mut b = GlobSetBuilder::new();
    for p in patterns {
        b.add(glob(p)?);
    }
    Ok(b.build()?)
}

/// The context of every error reading or checking a profile file, `profile <file>`: typed, so
/// the page can tell a profile's error from others and keep its text (a parser quotes the
/// offending line) from another computer (second look W1).
#[derive(Debug)]
pub struct ProfileError(pub PathBuf);

impl std::fmt::Display for ProfileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "profile {}", self.0.display())
    }
}

/// Reads and checks one profile file.
pub fn parse(file: &Path) -> Result<Loaded> {
    let what = || ProfileError(file.to_path_buf());
    let text = std::fs::read_to_string(file).with_context(what)?;
    from_text(file, &text)
}

/// Checks a profile's text; `file` names it in errors.
pub fn from_text(file: &Path, text: &str) -> Result<Loaded> {
    let what = || ProfileError(file.to_path_buf());
    let profile: Profile = toml::from_str(text).with_context(what)?;
    let folders: Vec<String> = profile
        .exclude
        .never_index
        .iter()
        .filter_map(|p| match p.strip_suffix("/**") {
            Some(f) if !f.is_empty() => Some(f.to_string()),
            _ => (p == "**").then(|| p.clone()),
        })
        .collect();
    Ok(Loaded {
        file: file.to_path_buf(),
        search: glob_set(&profile.exclude.search).with_context(what)?,
        never: glob_set(&profile.exclude.never_index).with_context(what)?,
        never_folders: glob_set(&folders).with_context(what)?,
        profile,
    })
}

/// A path compared without regard to separators, a trailing `/` or case.
pub(crate) fn same_dir(a: &str) -> String {
    a.replace('\\', "/").trim_end_matches('/').to_lowercase()
}

/// The repository's folder name: the folder holding `.git`, or a bare repo's folder without a
/// trailing `.git`.
pub fn repo_name(common_dir: &str) -> String {
    let dir = common_dir.trim_end_matches('/');
    match dir.strip_suffix("/.git") {
        Some(parent) => parent.rsplit('/').next().unwrap_or(parent).to_string(),
        None => {
            let last = dir.rsplit('/').next().unwrap_or(dir);
            last.strip_suffix(".git").unwrap_or(last).to_string()
        }
    }
}

/// `<home>/profiles/*.toml`, sorted.
fn home_profiles(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(home.join("profiles")) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "toml") && p.is_file())
        .collect();
    files.sort();
    files
}

/// The profile that applies to the checkout, first match wins: a home profile whose
/// `[repo] path` is the common dir; a home profile `<name>.toml` with no path, `<name>` being
/// the repository's folder name; `.beacon.toml` at the worktree root; none. Any home profile
/// that fails to parse is an error, since it might be the one that applies.
pub fn find(home: &Path, checkout: &Checkout) -> Result<Option<Loaded>> {
    let loaded = home_profiles(home)
        .iter()
        .map(|f| parse(f))
        .collect::<Result<Vec<_>>>()?;
    find_among(&loaded, checkout)
}

/// [`find`] with the home profiles already parsed.
fn find_among(loaded: &[Loaded], checkout: &Checkout) -> Result<Option<Loaded>> {
    let common = same_dir(&checkout.common_dir);
    if let Some(l) = loaded.iter().find(|l| {
        l.profile
            .repo
            .path
            .as_deref()
            .is_some_and(|p| same_dir(p) == common)
    }) {
        return Ok(Some(l.clone()));
    }
    let name = repo_name(&checkout.common_dir);
    if let Some(l) = loaded.iter().find(|l| {
        l.profile.repo.path.is_none() && l.file.file_stem().is_some_and(|s| s == name.as_str())
    }) {
        return Ok(Some(l.clone()));
    }
    let local = Path::new(&checkout.root).join(".beacon.toml");
    if local.is_file() {
        return Ok(Some(parse(&local)?));
    }
    Ok(None)
}

/// The home profiles read and parsed once, for answers that look up the profile of many repos
/// (`repo.list`, the names in the statistics): [`find`] parses every home profile on each call
/// (decision 0065).
pub struct HomeProfiles(Result<Vec<Loaded>>);

impl HomeProfiles {
    pub fn load(home: &Path) -> HomeProfiles {
        HomeProfiles(home_profiles(home).iter().map(|f| parse(f)).collect())
    }

    /// What [`find`] gives for the checkout; a home profile that does not parse gives its
    /// error's text, as an error without its type.
    pub fn find(&self, checkout: &Checkout) -> Result<Option<Loaded>> {
        match &self.0 {
            Ok(loaded) => find_among(loaded, checkout),
            Err(e) => Err(anyhow::anyhow!("{e:#}")),
        }
    }
}

/// Size and modification time of every file `find` looks at, so a daemon can tell when a
/// profile was added, changed or removed.
pub type Stamp = Vec<(PathBuf, u64, Option<SystemTime>)>;

pub fn stamp(home: &Path, checkout: &Checkout) -> Stamp {
    let mut files = home_profiles(home);
    files.push(Path::new(&checkout.root).join(".beacon.toml"));
    files
        .into_iter()
        .filter_map(|f| {
            let meta = std::fs::metadata(&f).ok()?;
            Some((f, meta.len(), meta.modified().ok()))
        })
        .collect()
}

/// What a worktree is answered with: its profile, if any, and its modules.
#[derive(Debug, Clone, Default)]
pub struct Repo {
    pub profile: Option<Loaded>,
    pub modules: Vec<Module>,
    /// The owning module's index for every file of the view the modules were computed from.
    owners: HashMap<String, Option<usize>>,
}

impl Repo {
    /// Finds the checkout's profile and works out its modules from the stored view.
    pub fn load(home: &Path, store: &Store, checkout: &Checkout) -> Result<Repo> {
        let profile = find(home, checkout)?;
        let files = match store.worktree_id(&checkout.root)? {
            Some(id) => store::files(store, id)?,
            None => Vec::new(),
        };
        let modules = modules::compute(profile.as_ref(), checkout, &files)?;
        Ok(Repo::new(profile, modules, &files))
    }

    /// A repo setup for the view `files`, the one `modules` were computed from.
    pub fn new(profile: Option<Loaded>, modules: Vec<Module>, files: &[store::File]) -> Repo {
        let owners = modules::owners(&modules, files.iter().map(|f| f.path.as_str()));
        Repo {
            profile,
            modules,
            owners,
        }
    }

    /// The budget of `locate` and `read` when a call gives none.
    pub fn budget(&self) -> usize {
        self.profile
            .as_ref()
            .and_then(|l| l.profile.budgets.answer)
            .unwrap_or(DEFAULT_BUDGET)
    }

    pub fn adapter(&self) -> Option<Adapter> {
        self.profile
            .as_ref()
            .and_then(|l| l.profile.modules.adapter)
    }

    /// Whether the file's content must never be read, indexed or returned.
    pub fn never_indexed(&self, path: &str) -> bool {
        self.profile.as_ref().is_some_and(|l| l.never_indexed(path))
    }

    /// Whether `locate` must leave the file out.
    pub fn hidden(&self, path: &str) -> bool {
        self.profile.as_ref().is_some_and(|l| l.hidden(path))
    }

    /// The module with the longest member prefix holding the path.
    pub fn module_of(&self, path: &str) -> Option<&Module> {
        match self.owners.get(path) {
            Some(owner) => owner.map(|i| &self.modules[i]),
            // Not a file of the view the modules were computed from.
            None => modules::module_of(&self.modules, path),
        }
    }

    /// The error for a repo without modules: no adapter, or an adapter that found none.
    pub fn no_modules(&self) -> anyhow::Error {
        match self.adapter() {
            None => anyhow::anyhow!("this repo has no modules (no profile with a module adapter)"),
            Some(a) => anyhow::anyhow!("the {} adapter found no modules", a.name()),
        }
    }
}
