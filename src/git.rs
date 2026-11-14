//! Reads a worktree's git index and working-tree state through `gix`, without writing anything
//! into the repository.

use anyhow::{Context, Result, anyhow, bail};
use gix::bstr::ByteSlice;
use gix::index::entry::{Flags, Mode, Stage};
use gix::status::plumbing::index_as_worktree::traits::HashEq;
use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};
use gix::status::plumbing::index_as_worktree_with_renames::{Entry, VisitEntry};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub type Hash = [u8; 20];

/// One worktree of a repository. `common_dir` and `root` are canonical folder identities.
#[derive(Debug, Clone)]
pub struct Checkout {
    pub common_dir: String,
    pub root: String,
    pub index_file: PathBuf,
}

/// Finds the worktree containing `cwd`.
pub fn discover(cwd: &Path) -> Result<Checkout> {
    let repo = gix::discover(cwd)
        .map_err(|e| anyhow!("not inside a git worktree: {} ({e})", cwd.display()))?;
    checkout(&repo)
}

/// Like [`discover`], but reads only the repository's own config, not the system, global or
/// installation config (finding those costs about 40 ms on Windows); for callers that only need
/// the checkout's folders.
pub fn discover_fast(cwd: &Path) -> Result<Checkout> {
    let opts = gix::open::Options::isolated();
    let trust = gix::sec::trust::Mapping {
        full: opts.clone(),
        reduced: opts,
    };
    let repo = gix::ThreadSafeRepository::discover_opts(cwd, Default::default(), trust)
        .map_err(|e| anyhow!("not inside a git worktree: {} ({e})", cwd.display()))?;
    checkout(&repo.to_thread_local())
}

fn checkout(repo: &gix::Repository) -> Result<Checkout> {
    let Some(root) = repo.workdir() else {
        bail!(
            "{} is a bare repository, which has no worktree",
            repo.git_dir().display()
        );
    };
    Ok(Checkout {
        common_dir: identity(repo.common_dir())?,
        root: identity(root)?,
        index_file: repo.index_path(),
    })
}

/// A canonical absolute path with `/` separators and no `\\?\` prefix, so one folder always
/// gives the same string.
pub fn identity(path: &Path) -> Result<String> {
    let real = std::fs::canonicalize(path).with_context(|| format!("{}", path.display()))?;
    let s = real.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    };
    Ok(s.replace('\\', "/"))
}

/// The checkout's current branch name, or `detached:<root>` when HEAD is detached.
pub fn branch(c: &Checkout) -> Result<String> {
    Ok(match open(c)?.head_name()? {
        Some(name) => name.shorten().to_str_lossy().into_owned(),
        None => format!("detached:{}", c.root),
    })
}

fn open(c: &Checkout) -> Result<gix::Repository> {
    Ok(gix::open(&c.root)?)
}

fn hash_of(id: &gix::oid) -> Result<Hash> {
    id.as_bytes()
        .try_into()
        .map_err(|_| anyhow!("only SHA-1 repositories are supported"))
}

fn is_regular(mode: Mode) -> bool {
    mode == Mode::FILE || mode == Mode::FILE_EXECUTABLE
}

/// Regular-file entries of the index at stage 0.
pub fn tracked(c: &Checkout) -> Result<Vec<(String, Hash)>> {
    let repo = open(c)?;
    let index = repo.index_or_empty()?;
    let mut out = Vec::with_capacity(index.entries().len());
    for e in index.entries() {
        if e.stage() != Stage::Unconflicted
            || !is_regular(e.mode)
            || e.flags.contains(Flags::INTENT_TO_ADD)
        {
            continue;
        }
        if let Ok(path) = e.path(&index).to_str() {
            out.push((path.to_string(), hash_of(&e.id)?));
        }
    }
    Ok(out)
}

/// Every path whose working-tree state differs from the index: `Some(hash)` for a modified or
/// untracked file (hashed after git's clean conversion), `None` for a deleted tracked file.
pub fn overlay(c: &Checkout) -> Result<Vec<(String, Option<Hash>)>> {
    use gix::dir::walk::EmissionMode;

    let repo = open(c)?;
    let index = repo.index_or_empty()?;
    let dirwalk = repo
        .dirwalk_options()?
        .emit_untracked(EmissionMode::Matching)
        .emit_ignored(None)
        .recurse_repositories(false);
    let mut collect = Collect::default();
    repo.index_worktree_status(
        &index,
        None::<&str>,
        &mut collect,
        HashEq,
        NoSubmodules,
        &mut gix::progress::Discard,
        &AtomicBool::new(false),
        gix::status::index_worktree::Options {
            sorting: None,
            dirwalk_options: Some(dirwalk),
            rewrites: None,
            thread_limit: None,
        },
    )?;

    // Files git has no usable hash for yet: hash them as `git hash-object` would.
    let (mut pipeline, _) = repo.filter_pipeline(None)?;
    let root = Path::new(&c.root);
    let mut out = Vec::with_capacity(collect.found.len());
    for (path, found) in collect.found {
        let hash = match found {
            Found::Hash(h) => Some(h),
            Found::Gone => None,
            Found::ReadFile => hash_file(&mut pipeline, &index, root, &path)?,
        };
        out.push((path, hash));
    }
    Ok(out)
}

/// The blob id git would store for the working-tree file, or `None` if it is not a regular file.
fn hash_file(
    pipeline: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    root: &Path,
    path: &str,
) -> Result<Option<Hash>> {
    match clean_file(pipeline, index, root, path)? {
        Some(buf) => Ok(Some(blob_hash(&buf)?)),
        None => Ok(None),
    }
}

/// The working-tree file's content after git's clean conversion, or `None` if it is not a
/// regular file.
fn clean_file(
    pipeline: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    root: &Path,
    path: &str,
) -> Result<Option<Vec<u8>>> {
    let full = root.join(path);
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_file() => {}
        _ => return Ok(None),
    }
    let file = std::fs::File::open(&full).with_context(|| full.display().to_string())?;
    let mut converted = pipeline.convert_to_git(file, Path::new(path), index)?;
    let mut buf = Vec::new();
    std::io::Read::read_to_end(&mut converted, &mut buf)?;
    Ok(Some(buf))
}

fn blob_hash(content: &[u8]) -> Result<Hash> {
    let id = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, content)?;
    hash_of(&id)
}

/// Reads a blob from the object database.
pub fn read_blob(c: &Checkout, hash: &Hash) -> Result<Vec<u8>> {
    let repo = open(c)?;
    let id = gix::ObjectId::try_from(&hash[..])?;
    Ok(repo.find_blob(id)?.detach().data)
}

/// Opens a worktree once so many threads can read from it, each through its own [`Reader`].
pub struct SharedReader {
    repo: gix::ThreadSafeRepository,
    root: PathBuf,
}

impl SharedReader {
    pub fn open(c: &Checkout) -> Result<SharedReader> {
        Ok(SharedReader {
            repo: open(c)?.into_sync(),
            root: PathBuf::from(&c.root),
        })
    }

    pub fn reader(&self) -> Reader {
        Reader {
            repo: self.repo.to_thread_local(),
            root: self.root.clone(),
        }
    }
}

/// One thread's handle for reading blobs and working-tree files.
pub struct Reader {
    repo: gix::Repository,
    root: PathBuf,
}

impl Reader {
    /// Reads a blob from the object database.
    pub fn blob(&self, hash: &Hash) -> Result<Vec<u8>> {
        let id = gix::ObjectId::try_from(&hash[..])?;
        Ok(self.repo.find_blob(id)?.detach().data)
    }

    /// The working-tree file at `path` after git's clean conversion, with the blob hash of
    /// that content; `None` if it is no longer a regular file.
    pub fn worktree_file(&self, path: &str) -> Result<Option<(Vec<u8>, Hash)>> {
        let index = self.repo.index_or_empty()?;
        let (mut pipeline, _) = self.repo.filter_pipeline(None)?;
        let Some(content) = clean_file(&mut pipeline, &index, &self.root, path)? else {
            return Ok(None);
        };
        let hash = blob_hash(&content)?;
        Ok(Some((content, hash)))
    }
}

enum Found {
    Hash(Hash),
    Gone,
    ReadFile,
}

#[derive(Default)]
struct Collect {
    found: BTreeMap<String, Found>,
}

impl<'index> VisitEntry<'index> for Collect {
    type ContentChange = gix::ObjectId;
    type SubmoduleStatus = ();

    fn visit_entry(&mut self, entry: Entry<'index, gix::ObjectId, ()>) {
        let (path, found) = match entry {
            Entry::Modification {
                entry,
                rela_path,
                status,
                ..
            } => {
                let found = match status {
                    // A path with no stage 0 gets its working-tree file, if any.
                    EntryStatus::Conflict { .. } | EntryStatus::IntentToAdd => Found::ReadFile,
                    EntryStatus::Change(Change::Removed) => Found::Gone,
                    EntryStatus::Change(Change::Type { .. }) => Found::ReadFile,
                    EntryStatus::Change(Change::Modification {
                        content_change: Some(id),
                        ..
                    }) if is_regular(entry.mode) => match hash_of(&id) {
                        Ok(h) => Found::Hash(h),
                        Err(_) => return,
                    },
                    _ => return,
                };
                (rela_path, found)
            }
            Entry::DirectoryContents { entry, .. } => {
                if entry.status != gix::dir::entry::Status::Untracked
                    || entry.disk_kind != Some(gix::dir::entry::Kind::File)
                {
                    return;
                }
                let Ok(path) = entry.rela_path.to_str() else {
                    return;
                };
                self.found.insert(path.to_string(), Found::ReadFile);
                return;
            }
            // Rename tracking is off.
            Entry::Rewrite { .. } => return,
        };
        if let Ok(path) = path.to_str() {
            self.found.insert(path.to_string(), found);
        }
    }
}

#[derive(Clone)]
struct NoSubmodules;

impl gix::status::plumbing::index_as_worktree::traits::SubmoduleStatus for NoSubmodules {
    type Output = ();

    fn status(&mut self, _: &gix::index::Entry, _: &gix::bstr::BStr) -> gix::Result<Option<()>> {
        Ok(None)
    }
}
