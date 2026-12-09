//! Reads a worktree's git index and working-tree state through `gix`, without writing anything
//! into the repository.

use anyhow::{Context, Result, anyhow, bail};
use gix::bstr::ByteSlice;
use gix::dir::entry::{Kind as DirKind, Status as DirStatus};
use gix::dir::walk::Action;
use gix::index::entry::{Flags, Mode, Stage};
use gix::status::plumbing::index_as_worktree::traits::HashEq;
use gix::status::plumbing::index_as_worktree::{Change, EntryStatus};
use gix::status::plumbing::index_as_worktree_with_renames::{Entry, VisitEntry};
use std::collections::{BTreeMap, HashMap};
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

/// `path` (with `/`) as two paths are compared: in lower case when it starts with a drive
/// letter or is a UNC path (`//server/...`), the Windows forms, whose names ignore case; as it
/// is otherwise, since Linux names do not.
pub fn fold(path: &str) -> String {
    let b = path.as_bytes();
    let drive = b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic();
    if drive || path.starts_with("//") {
        path.to_lowercase()
    } else {
        path.to_string()
    }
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

/// The regular files of `HEAD`'s tree with their blob hashes, in path order; none when `HEAD`
/// has no commit yet.
pub fn head_files(c: &Checkout) -> Result<Vec<(String, Hash)>> {
    let repo = open(c)?;
    if repo.head()?.is_unborn() {
        return Ok(Vec::new());
    }
    tree_files(&repo.head_tree()?)
}

/// `HEAD`'s commit as a full hex id; `None` when `HEAD` has no commit yet.
pub fn head_id(c: &Checkout) -> Result<Option<String>> {
    let repo = open(c)?;
    if repo.head()?.is_unborn() {
        return Ok(None);
    }
    Ok(Some(repo.head_id()?.to_string()))
}

/// A revision that names no commit in the worktree's repository.
#[derive(Debug)]
pub struct BadRev(pub String);

impl std::fmt::Display for BadRev {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for BadRev {}

/// The commit `rev` names (any revision git resolves) as a full hex id, and its tree's regular
/// files as [`head_files`] gives them; [`BadRev`] when it names no commit.
pub fn rev_files(c: &Checkout, rev: &str) -> Result<(String, Vec<(String, Hash)>)> {
    let repo = open(c)?;
    let commit = commit_of(&repo, c, rev)?;
    Ok((commit.id.to_string(), tree_files(&commit.tree()?)?))
}

/// `HEAD`'s commit (`None` when it has none yet) and the commit `base` names, each as a full hex
/// id, as [`head_id`] and [`rev_files`] give them, without reading a tree.
pub fn commit_ids(c: &Checkout, base: Option<&str>) -> Result<(Option<String>, Option<String>)> {
    let repo = open(c)?;
    let head = match repo.head()?.is_unborn() {
        true => None,
        false => Some(repo.head_id()?.to_string()),
    };
    let base = match base {
        Some(rev) => Some(commit_of(&repo, c, rev)?.id.to_string()),
        None => None,
    };
    Ok((head, base))
}

/// When `HEAD` was committed at or after `time` (unix seconds): the newest commit on its
/// first-parent line committed before `time`, as a full hex id, looked for among at most
/// `depth` commits. `None` when `HEAD` has no commit or was committed before `time` (nothing
/// was committed since), or no such commit is found (decision 0084).
pub fn base_before(c: &Checkout, time: i64, depth: usize) -> Result<Option<String>> {
    let repo = open(c)?;
    if repo.head()?.is_unborn() {
        return Ok(None);
    }
    let mut commit = repo.head_commit()?;
    if commit.time()?.seconds < time {
        return Ok(None);
    }
    for _ in 0..depth {
        let Some(parent) = commit.parent_ids().next() else {
            return Ok(None);
        };
        commit = repo.find_commit(parent)?;
        if commit.time()?.seconds < time {
            return Ok(Some(commit.id.to_string()));
        }
    }
    Ok(None)
}

/// The commit `rev` names; [`BadRev`] when it names none.
fn commit_of<'r>(repo: &'r gix::Repository, c: &Checkout, rev: &str) -> Result<gix::Commit<'r>> {
    Ok(repo
        .rev_parse_single(rev)
        .ok()
        .and_then(|id| id.object().ok())
        .and_then(|o| o.peel_to_commit().ok())
        .ok_or_else(|| BadRev(format!("{rev:?} names no commit in {}", c.root)))?)
}

/// A tree's regular files with their blob hashes, in path order.
fn tree_files(tree: &gix::Tree<'_>) -> Result<Vec<(String, Hash)>> {
    let mut out = Vec::new();
    for e in tree.traverse().breadthfirst.files()? {
        if e.mode.is_blob()
            && let Ok(path) = e.filepath.to_str()
        {
            out.push((path.to_string(), hash_of(&e.oid)?));
        }
    }
    out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// An untracked folder holding more untracked files than this is left out of the overlay.
pub const UNTRACKED_FOLDER_LIMIT: usize = 500;

/// A working-tree file's size and modification time (nanoseconds since the Unix epoch).
pub type Stat = (u64, i64);

/// How much older than the start of [`overlay_with`] a file's modification time must be for its
/// stat to be kept (nanoseconds): file clocks tick coarsely (up to 2 s on FAT and some network
/// shares), so a write in the same tick as a read can leave the stat unchanged.
const RACY_NANOS: i64 = 2_000_000_000;

fn now_nanos() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as i64)
}

/// What differs between the working tree and the index.
#[derive(Debug, Default)]
pub struct Overlay {
    /// Path, hash, and the file's stat when it is known to describe that content: `Some(hash)`
    /// for a modified or untracked file (after git's clean conversion), `None` for a deleted
    /// tracked file.
    pub files: Vec<(String, Option<Hash>, Option<Stat>)>,
    /// Untracked folders left out as a whole, without a trailing `/`.
    pub left_out: Vec<String>,
    /// Files read and hashed by this call; the others reused a known hash or took the one git's
    /// status computed.
    pub read: usize,
    /// Per left-out folder: what its count depended on.
    pub proofs: HashMap<String, Proof>,
}

/// Every path whose working-tree state differs from the index. A path `never` accepts is
/// neither read nor listed. A topmost untracked folder (one holding no tracked file, the way
/// `git status` shows it) with more than [`UNTRACKED_FOLDER_LIMIT`] untracked, not ignored files
/// is left out as a whole. A modified tracked file gets the blob id git's status computed. Any
/// other file whose stat equals its kept stat in `known` keeps its known hash; one that cannot
/// be read keeps its known hash and stat. A stat is returned only when the file's modification
/// time is more than `RACY_NANOS` before the call started.
/// A folder with a proof in `proofs` (from [`Overlay::proofs`] of an earlier call) that still
/// holds is left out again without being counted. An untracked folder `covered` accepts (the
/// profile's `never_index` covers it as a whole) is neither walked, counted nor left out: none
/// of its files can enter the view anyway.
///
/// With `kept` there is no walk for untracked files and no count (decision 0047): the untracked
/// files are the paths of `kept` (the last overlay's) that the index does not hold and that are
/// still regular files, and `left_out` and `proofs` stay empty.
pub fn overlay_with(
    c: &Checkout,
    never: &dyn Fn(&str) -> bool,
    covered: &dyn Fn(&str) -> bool,
    known: &HashMap<String, (Hash, Option<Stat>)>,
    proofs: &HashMap<String, Proof>,
    kept: Option<&[String]>,
) -> Result<Overlay> {
    let mut lap = crate::trace::Lap::start();
    let repo = open(c)?;
    let index = repo.index_or_empty()?;
    // Tracked files `never` accepts are left out of the comparison, so git does not read them.
    let mut compared = gix::index::State::clone(&index);
    compared.remove_entries(|_, path, _| path.to_str().is_ok_and(never));
    let mut collect = Collect::default();
    lap.lap("git.open");
    let settled_before = now_nanos() - RACY_NANOS;
    let status = repo.index_worktree_status(
        &compared,
        None::<&str>,
        &mut collect,
        HashEq,
        NoSubmodules,
        &mut gix::progress::Discard,
        &AtomicBool::new(false),
        gix::status::index_worktree::Options {
            sorting: None,
            dirwalk_options: None,
            rewrites: None,
            thread_limit: None,
        },
    )?;
    let s = status.tracked_file_modification;
    crate::trace::add("status_read", s.worktree_files_read);
    crate::trace::add("status_bytes", s.worktree_bytes);
    crate::trace::add("racy_clean", s.racy_clean);
    crate::trace::add("to_update", s.entries_to_update);
    lap.lap("git.status");

    let mut out = Overlay::default();
    let mut found = collect.found;
    let untracked = match kept {
        Some(paths) => {
            let root = Path::new(&c.root);
            let kept = paths
                .iter()
                .filter(|p| index.entry_by_path(p.as_bytes().as_bstr()).is_none())
                .filter(|p| file_stat(&root.join(p)).is_some())
                .cloned()
                .collect();
            lap.lap("git.kept");
            kept
        }
        None => walk_untracked(c, &repo, &index, covered, proofs, &mut out)?,
    };
    let mut lap = crate::trace::Lap::start();
    crate::trace::add("untracked", untracked.len());
    for path in untracked {
        if !never(&path) {
            found.insert(path, Found::ReadFile);
        }
    }

    // A modified tracked file takes the blob id git's status computed in this call. Any other
    // keeps the known hash while its stat is unchanged, else is hashed as `git hash-object`
    // would, its stat taken first. A stat is kept beside a hash only when it describes that
    // content (the read gate takes a row whose kept stat is the file's as the file on disk,
    // second look X2): older than this call's start by more than a file clock's tick, so git's
    // status read the content the stat describes and no later write in the same tick can hide
    // behind it (git's racy rule; third look Y1, Y4). A row without one is hashed again by the
    // next sync, or takes status's id again.
    let keep = |stat: Stat| (stat.1 < settled_before).then_some(stat);
    let root = Path::new(&c.root);
    let found: Vec<(String, Found, Option<Stat>)> = {
        use rayon::prelude::*;
        found
            .into_par_iter()
            .map(|(path, found)| {
                let stat = match found {
                    Found::Gone => None,
                    _ => file_stat(&root.join(&path)),
                };
                (path, found, stat)
            })
            .collect()
    };
    let (mut pipeline, _) = repo.filter_pipeline(None)?;
    out.files.reserve(found.len());
    for (path, found, stat) in found {
        let (hash, stat) = match (found, stat) {
            (Found::Gone, _) => (None, None),
            (Found::Modified(id), stat) => (Some(id), stat.and_then(keep)),
            (Found::ReadFile, None) => (None, None),
            (Found::ReadFile, Some(stat)) => match known.get(&path) {
                Some((h, Some(old))) if *old == stat => (Some(*h), Some(stat)),
                _ => {
                    out.read += 1;
                    // A file that cannot be read now (a lock on Windows) keeps the row of the
                    // last sync, whose stat differs or is not kept, so the next sync tries again,
                    // also one that does not walk (eighth audit W2a); another gets no row.
                    let Ok(hash) = hash_file(&mut pipeline, &index, root, &path) else {
                        if let Some((h, old)) = known.get(&path) {
                            out.files.push((path, Some(*h), *old));
                        }
                        continue;
                    };
                    (hash, hash.and(keep(stat)))
                }
            },
        };
        out.files.push((path, hash, stat));
    }
    out.left_out.sort();
    crate::trace::add("hashed", out.read);
    lap.lap("git.hash");
    Ok(out)
}

/// The walk for untracked files and the count of each topmost untracked folder, as
/// [`overlay_with`] describes: the untracked files kept, with the folders left out and their
/// proofs put in `out`.
fn walk_untracked(
    c: &Checkout,
    repo: &gix::Repository,
    index: &gix::index::State,
    covered: &dyn Fn(&str) -> bool,
    proofs: &HashMap<String, Proof>,
    out: &mut Overlay,
) -> Result<Vec<String>> {
    let mut lap = crate::trace::Lap::start();
    let mut walk = Untracked::default();
    let interrupt = AtomicBool::new(false);
    let main = repo.dirwalk(
        index,
        None::<&str>,
        &interrupt,
        walk_options(repo)?,
        &mut walk,
    )?;
    crate::trace::add("walk_dirs", main.dirwalk.read_dir_calls);
    crate::trace::add("walk_seen", main.dirwalk.seen_entries);
    lap.lap("git.walk");
    crate::trace::add("folders", walk.folders.len());
    let (mut count_dirs, mut count_seen, mut count_returned, mut rechecked) = (0, 0, 0, 0);
    let mut untracked = walk.files;
    let globals = Proof::globals(repo);
    for folder in walk.folders {
        // Before the proof: a folder the profile now covers is dropped, not left out again.
        if covered(&folder) {
            continue;
        }
        if let Some(proof) = proofs.get(&folder)
            && proof.holds(&globals)
        {
            rechecked += 1;
            out.proofs.insert(folder.clone(), proof.clone());
            out.left_out.push(folder);
            continue;
        }
        let mut count = Count {
            files: Vec::new(),
            covered,
        };
        let pattern = format!(":(literal){folder}");
        let opts = walk_options(repo)?.empty_patterns_match_prefix(true);
        let walked = repo.dirwalk(index, [pattern.as_str()], &interrupt, opts, &mut count)?;
        count_dirs += walked.dirwalk.read_dir_calls;
        count_seen += walked.dirwalk.seen_entries;
        count_returned += walked.dirwalk.returned_entries;
        if count.files.len() > UNTRACKED_FOLDER_LIMIT {
            let proof = Proof::new(globals.clone(), Path::new(&c.root), &folder, &count.files);
            out.proofs.insert(folder.clone(), proof);
            out.left_out.push(folder);
        } else {
            untracked.extend(count.files);
        }
    }
    crate::trace::add("count_dirs", count_dirs);
    crate::trace::add("count_seen", count_seen);
    crate::trace::add("count_returned", count_returned);
    crate::trace::add("rechecked", rechecked);
    lap.lap("git.count");
    Ok(untracked)
}

/// What a left-out folder's count depended on: the more than [`UNTRACKED_FOLDER_LIMIT`]
/// files it found are still there, still untracked and still not ignored while none of these
/// changed: the size and modification time of every folder from the left-out folder down to
/// each of those files (a file added, removed or renamed in a folder, `.git` included, changes
/// the folder's time), of every `.gitignore` in those folders and in the folders above them, and
/// of the repository's and the user's exclude files, whose paths must be the same too.
#[derive(Debug, Clone, PartialEq)]
pub struct Proof {
    globals: Vec<PathBuf>,
    stamps: Vec<(PathBuf, Option<Stat>)>,
}

impl Proof {
    /// The exclude files outside the worktree that git reads: `info/exclude` and
    /// `core.excludesFile` (or its default under the user's config folder).
    fn globals(repo: &gix::Repository) -> Vec<PathBuf> {
        let mut out = vec![
            repo.git_dir().join("info/exclude"),
            repo.common_dir().join("info/exclude"),
        ];
        let user = repo
            .config_snapshot()
            .trusted_path("core.excludesFile")
            .ok()
            .flatten()
            .or_else(|| gix::path::env::xdg_config("ignore", &mut |name| std::env::var_os(name)));
        out.extend(user);
        out
    }

    fn new(globals: Vec<PathBuf>, root: &Path, folder: &str, files: &[String]) -> Proof {
        let mut paths: std::collections::BTreeSet<PathBuf> = globals.iter().cloned().collect();
        paths.insert(root.join(".gitignore"));
        let mut above = String::new();
        for part in folder.split('/') {
            if !above.is_empty() {
                paths.insert(root.join(&above).join(".gitignore"));
                above.push('/');
            }
            above.push_str(part);
        }
        let mut dirs = std::collections::BTreeSet::new();
        for f in files {
            let mut dir = f.as_str();
            while let Some((parent, _)) = dir.rsplit_once('/') {
                if parent.len() < folder.len() || !dirs.insert(parent) {
                    break;
                }
                dir = parent;
            }
        }
        for dir in dirs {
            let full = root.join(dir);
            let ignore = full.join(".gitignore");
            if ignore.is_file() {
                paths.insert(ignore);
            }
            paths.insert(full);
        }
        use rayon::prelude::*;
        let paths: Vec<PathBuf> = paths.into_iter().collect();
        let stamps = paths
            .into_par_iter()
            .map(|p| {
                let stamp = stamp(&p);
                (p, stamp)
            })
            .collect();
        Proof { globals, stamps }
    }

    fn holds(&self, globals: &[PathBuf]) -> bool {
        use rayon::prelude::*;
        self.globals == globals && self.stamps.par_iter().all(|(p, s)| stamp(p) == *s)
    }
}

/// The size and modification time of a file or folder, `None` if there is nothing there.
fn stamp(path: &Path) -> Option<Stat> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i64);
    Some((meta.len(), mtime))
}

fn walk_options(repo: &gix::Repository) -> Result<gix::dirwalk::Options> {
    use gix::dir::walk::EmissionMode;
    Ok(repo
        .dirwalk_options()?
        .emit_untracked(EmissionMode::Matching)
        .emit_ignored(None)
        .recurse_repositories(false))
}

/// The size and modification time of a regular file; `None` for anything else.
pub fn file_stat(full: &Path) -> Option<Stat> {
    let meta = std::fs::symlink_metadata(full).ok()?;
    if !meta.is_file() {
        return None;
    }
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos() as i64);
    Some((meta.len(), mtime))
}

/// The blob id git would store for the working-tree file, or `None` if it is not a regular file.
fn hash_file(
    pipeline: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    root: &Path,
    path: &str,
) -> Result<Option<Hash>> {
    Ok(clean_file(pipeline, index, root, path, 0)?.map(|c| c.hash))
}

/// A working-tree file after git's clean conversion.
pub struct Clean {
    pub hash: Hash,
    /// The content's size in bytes.
    pub size: u64,
    /// The content, when its size is at most the limit asked for.
    pub content: Option<Vec<u8>>,
}

/// The working-tree file's blob hash and size after git's clean conversion, with its content
/// when that is at most `max` bytes; `None` if it is not a regular file. A file no filter
/// changes is hashed as a stream, so a larger one is never held in memory; a converted one is
/// (gix's filters buffer it).
fn clean_file(
    pipeline: &mut gix::filter::Pipeline<'_>,
    index: &gix::index::State,
    root: &Path,
    path: &str,
    max: u64,
) -> Result<Option<Clean>> {
    use gix::filter::plumbing::pipeline::convert::ToGitOutcome;
    use std::io::Read;
    let full = root.join(path);
    let len = match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_file() => m.len(),
        _ => return Ok(None),
    };
    let file = std::fs::File::open(&full).with_context(|| full.display().to_string())?;
    let buf = match pipeline.convert_to_git(file, Path::new(path), index)? {
        ToGitOutcome::Unchanged(mut file) if len > max => {
            let id = gix::objs::compute_stream_hash(
                gix::hash::Kind::Sha1,
                gix::objs::Kind::Blob,
                &mut file,
                len,
                &mut gix::progress::Discard,
                &AtomicBool::new(false),
            )?;
            return Ok(Some(Clean {
                hash: hash_of(&id)?,
                size: len,
                content: None,
            }));
        }
        ToGitOutcome::Buffer(buf) if buf.len() as u64 > max => {
            return Ok(Some(Clean {
                hash: blob_hash(buf)?,
                size: buf.len() as u64,
                content: None,
            }));
        }
        ToGitOutcome::Buffer(buf) => buf.to_vec(),
        mut converted => {
            let mut buf = Vec::new();
            converted.read_to_end(&mut buf)?;
            buf
        }
    };
    Ok(Some(Clean {
        hash: blob_hash(&buf)?,
        size: buf.len() as u64,
        content: (buf.len() as u64 <= max).then_some(buf),
    }))
}

fn blob_hash(content: &[u8]) -> Result<Hash> {
    let id = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, content)?;
    hash_of(&id)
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
    /// The root of the worktree this reader was opened on, as its [`Checkout`] gives it.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Reads a blob from the object database.
    pub fn blob(&self, hash: &Hash) -> Result<Vec<u8>> {
        let id = gix::ObjectId::try_from(&hash[..])?;
        Ok(self.repo.find_blob(id)?.detach().data)
    }

    /// The size of a blob in the object database, without reading it.
    pub fn blob_size(&self, hash: &Hash) -> Result<u64> {
        let id = gix::ObjectId::try_from(&hash[..])?;
        Ok(self.repo.find_header(id)?.size())
    }

    /// The working-tree file at `path` after git's clean conversion, with the blob hash of
    /// that content; `None` if it is no longer a regular file.
    pub fn worktree_file(&self, path: &str) -> Result<Option<(Vec<u8>, Hash)>> {
        Ok(self
            .worktree_file_within(path, u64::MAX)?
            .and_then(|c| Some((c.content?, c.hash))))
    }

    /// Like [`Reader::worktree_file`], with the content only when it is at most `max` bytes; a
    /// larger file that no filter changes is hashed without being held in memory.
    pub fn worktree_file_within(&self, path: &str, max: u64) -> Result<Option<Clean>> {
        self.worktree_files()?.file_within(path, max)
    }

    /// The working-tree files, read through one git index and one filter pipeline: for reading
    /// many, each [`Reader::worktree_file`] reads the index and sets up the filters again.
    pub fn worktree_files(&self) -> Result<WorktreeFiles<'_>> {
        Ok(WorktreeFiles {
            root: &self.root,
            index: self.repo.index_or_empty()?,
            pipeline: self.repo.filter_pipeline(None)?.0,
        })
    }
}

/// See [`Reader::worktree_files`].
pub struct WorktreeFiles<'r> {
    root: &'r Path,
    index: gix::worktree::Index,
    pipeline: gix::filter::Pipeline<'r>,
}

impl WorktreeFiles<'_> {
    /// Like [`Reader::worktree_file`].
    pub fn file(&mut self, path: &str) -> Result<Option<(Vec<u8>, Hash)>> {
        Ok(self
            .file_within(path, u64::MAX)?
            .and_then(|c| Some((c.content?, c.hash))))
    }

    /// Like [`Reader::worktree_file_within`].
    pub fn file_within(&mut self, path: &str, max: u64) -> Result<Option<Clean>> {
        clean_file(&mut self.pipeline, &self.index, self.root, path, max)
    }
}

/// How [`unchanged_blob`] knew a working-tree file is its git index entry's blob.
#[derive(Debug, PartialEq, Eq)]
pub enum Unchanged {
    /// The file's stat matches the entry's and is not racy: the file was not read.
    Stat(Hash),
    /// The file's bytes, as they are on disk, hash to the entry's blob.
    Content(Hash),
}

/// The blob the git index holds for `path` when the working-tree file is that blob as it is:
/// `None` when the index does not hold `path` as a regular file at stage 0 (as [`tracked`]
/// lists them: not a nested repo's file, an untracked or ignored one, one only intended to be
/// added), when the file is gone or changed, or when its bytes differ from the blob because git
/// would convert them (a clean filter, line endings, an encoding). No filter or conversion runs
/// and nothing is written: the file's stat is compared with the entry's (as git's racy check
/// does), and only when that does not settle it are its bytes read and hashed as they are.
pub fn unchanged_blob(c: &Checkout, path: &str) -> Result<Option<Unchanged>> {
    let repo = open(c)?;
    let index = repo.index_or_empty()?;
    let Some(entry) = index.entry_by_path_and_stage(path.as_bytes().as_bstr(), Stage::Unconflicted)
    else {
        return Ok(None);
    };
    if !is_regular(entry.mode) || entry.flags.contains(Flags::INTENT_TO_ADD) {
        return Ok(None);
    }
    let id = hash_of(&entry.id)?;
    let full = Path::new(&c.root).join(path);
    let Ok(meta) = gix::index::fs::Metadata::from_path_no_follow(&full) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let options = repo.stat_options()?;
    if let Ok(stat) = gix::index::entry::Stat::from_fs(&meta)
        && stat.matches(&entry.stat, options)
        && !stat.is_racy(index.timestamp(), options)
    {
        return Ok(Some(Unchanged::Stat(id)));
    }
    let Ok(bytes) = std::fs::read(&full) else {
        return Ok(None);
    };
    let read = gix::objs::compute_hash(gix::hash::Kind::Sha1, gix::objs::Kind::Blob, &bytes)?;
    Ok((hash_of(&read)? == id).then_some(Unchanged::Content(id)))
}

enum Found {
    Gone,
    ReadFile,
    /// A modified tracked file, with the blob id git's status computed for it.
    Modified(Hash),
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
                        Ok(h) => Found::Modified(h),
                        Err(_) => return,
                    },
                    _ => return,
                };
                (rela_path, found)
            }
            // The untracked walk is separate and rename tracking is off.
            Entry::DirectoryContents { .. } | Entry::Rewrite { .. } => return,
        };
        if let Ok(path) = path.to_str() {
            self.found.insert(path.to_string(), found);
        }
    }
}

/// Collects the untracked files outside untracked folders, and the topmost untracked folders
/// (folders holding no tracked file) without walking into them.
#[derive(Default)]
struct Untracked {
    files: Vec<String>,
    folders: Vec<String>,
}

impl gix::dir::walk::Delegate for Untracked {
    fn emit(&mut self, entry: gix::dir::EntryRef<'_>, _: Option<DirStatus>) -> Action {
        if entry.status == DirStatus::Untracked
            && let Ok(path) = entry.rela_path.to_str()
        {
            match entry.disk_kind {
                Some(DirKind::File) => self.files.push(path.to_string()),
                Some(DirKind::Directory) => self.folders.push(path.to_string()),
                _ => {}
            }
        }
        Action::Continue(())
    }

    fn can_recurse(
        &mut self,
        entry: gix::dir::EntryRef<'_>,
        for_deletion: Option<gix::dir::walk::ForDeletionMode>,
        worktree_root_is_repository: bool,
    ) -> bool {
        // The root is walked even in a repository with nothing tracked yet.
        (entry.rela_path.is_empty() || entry.status != DirStatus::Untracked)
            && entry.status.can_recurse(
                entry.disk_kind,
                entry.pathspec_match,
                for_deletion,
                worktree_root_is_repository,
            )
    }
}

/// Collects the untracked, not ignored files of one folder, stopping once there are more than
/// [`UNTRACKED_FOLDER_LIMIT`]; a folder in it that `covered` accepts is not entered.
struct Count<'a> {
    files: Vec<String>,
    covered: &'a dyn Fn(&str) -> bool,
}

impl gix::dir::walk::Delegate for Count<'_> {
    fn emit(&mut self, entry: gix::dir::EntryRef<'_>, _: Option<DirStatus>) -> Action {
        if entry.status == DirStatus::Untracked
            && entry.disk_kind == Some(DirKind::File)
            && let Ok(path) = entry.rela_path.to_str()
        {
            self.files.push(path.to_string());
            if self.files.len() > UNTRACKED_FOLDER_LIMIT {
                return Action::Break(());
            }
        }
        Action::Continue(())
    }

    /// Never into an ignored folder: with a pathspec, gix would walk into one the pathspec
    /// matches (as git does for an ignored path named on the command line), and nothing in it
    /// counts, since git cannot re-include a file below an excluded folder. Nor into a folder
    /// the profile's `never_index` covers, whose files never enter the view.
    fn can_recurse(
        &mut self,
        entry: gix::dir::EntryRef<'_>,
        for_deletion: Option<gix::dir::walk::ForDeletionMode>,
        worktree_root_is_repository: bool,
    ) -> bool {
        !matches!(entry.status, DirStatus::Ignored(_))
            && !entry.rela_path.to_str().is_ok_and(|p| (self.covered)(p))
            && entry.status.can_recurse(
                entry.disk_kind,
                entry.pathspec_match,
                for_deletion,
                worktree_root_is_repository,
            )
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
