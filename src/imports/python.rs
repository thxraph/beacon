//! Python: a specifier is a module path as written (`a.b.c`, `.models.Item`, `..`), resolved
//! to the file of the deepest module it names by the file layout: a package is a folder with an
//! `__init__.py`, a module a `.py` file, a folder without one a namespace package; a name a
//! package's `__init__.py` binds wins over its submodule of that name. An absolute path is
//! looked for only under the import roots of the importing file (sixth audit P2): its own top
//! folder (its folder when it is in no package, which Python puts on the path for a script and
//! pytest for a test; else the folder above its top-level package), then the package roots at or
//! above it, nearest first, each followed by its `src/` folder. The package roots: the repo
//! root, every folder holding a top-level package (`__init__.py` chains) but one inside a `src/`
//! folder or a declared root (a namespace package there), every `src/` folder, the folder of each
//! `pyproject.toml`, `setup.cfg` and `setup.py`, and the roots and packages they declare. A
//! standard-library name is looked for only in the importing file's top folder and at the repo
//! root, which come before the standard library on the path. A module found nowhere (the
//! standard library, installed packages) is not resolved. See decision 0041.

use crate::git::{Checkout, SharedReader};
use crate::impact::{dir_of, normalize_into};
use crate::index::uses::Row;
use crate::locate::file_text;
use crate::store::{File, Store};
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// The top-level modules of the standard library of Python 3.8 and later, sorted (for a binary
/// search).
#[rustfmt::skip]
const STDLIB: &[&str] = &[
    "abc", "aifc", "antigravity", "argparse", "array", "ast", "asynchat", "asyncio", "asyncore",
    "atexit", "audioop", "base64", "bdb", "binascii", "binhex", "bisect", "builtins", "bz2",
    "cProfile", "calendar", "cgi", "cgitb", "chunk", "cmath", "cmd", "code", "codecs", "codeop",
    "collections", "colorsys", "compileall", "concurrent", "configparser", "contextlib",
    "contextvars", "copy", "copyreg", "crypt", "csv", "ctypes", "curses", "dataclasses",
    "datetime", "dbm", "decimal", "difflib", "dis", "distutils", "doctest", "dummy_threading",
    "email", "encodings", "ensurepip", "enum", "errno", "faulthandler", "fcntl", "filecmp",
    "fileinput", "fnmatch", "formatter", "fractions", "ftplib", "functools", "gc",
    "genericpath", "getopt", "getpass", "gettext", "glob", "graphlib", "grp", "gzip", "hashlib",
    "heapq", "hmac", "html", "http", "idlelib", "imaplib", "imghdr", "imp", "importlib",
    "inspect", "io", "ipaddress", "itertools", "json", "keyword", "lib2to3", "linecache",
    "locale", "logging", "lzma", "mailbox", "mailcap", "marshal", "math", "mimetypes", "mmap",
    "modulefinder", "msilib", "msvcrt", "multiprocessing", "netrc", "nis", "nntplib", "nt",
    "ntpath", "nturl2path", "numbers", "opcode", "operator", "optparse", "os", "ossaudiodev",
    "parser", "pathlib", "pdb", "pickle", "pickletools", "pipes", "pkgutil", "platform",
    "plistlib", "poplib", "posix", "posixpath", "pprint", "profile", "pstats", "pty", "pwd",
    "py_compile", "pyclbr", "pydoc", "pydoc_data", "pyexpat", "queue", "quopri", "random", "re",
    "readline", "reprlib", "resource", "rlcompleter", "runpy", "sched", "secrets", "select",
    "selectors", "shelve", "shlex", "shutil", "signal", "site", "smtpd", "smtplib", "sndhdr",
    "socket", "socketserver", "spwd", "sqlite3", "sre_compile", "sre_constants", "sre_parse",
    "ssl", "stat", "statistics", "string", "stringprep", "struct", "subprocess", "sunau",
    "symbol", "symtable", "sys", "sysconfig", "syslog", "tabnanny", "tarfile", "telnetlib",
    "tempfile", "termios", "textwrap", "this", "threading", "time", "timeit", "tkinter",
    "token", "tokenize", "tomllib", "trace", "traceback", "tracemalloc", "tty", "turtle",
    "turtledemo", "types", "typing", "unicodedata", "unittest", "urllib", "uu", "uuid", "venv",
    "warnings", "wave", "weakref", "webbrowser", "winreg", "winsound", "wsgiref", "xdrlib",
    "xml", "xmlrpc", "zipapp", "zipfile", "zipimport", "zlib", "zoneinfo",
];

/// The package roots and folders of a view.
#[derive(Default)]
pub(super) struct Packages {
    /// Folders holding an `__init__.py` (or `.pyi`).
    inits: HashSet<String>,
    /// Every folder above a `.py` or `.pyi` path.
    dirs: HashSet<String>,
    /// The package roots, in path order.
    roots: Vec<String>,
    /// The `src/` folders and the declared roots: a folder without `__init__.py` inside one is
    /// a namespace package of it, not a root.
    sources: Vec<String>,
    /// The roots the build configs declare, in path order: import roots of every file.
    declared: Vec<String>,
    /// Packages a config maps to a folder of their own (`package-dir = {"pkg" = "lib/pkg"}`):
    /// their names and folders.
    named: Vec<(Vec<String>, String)>,
    /// Per package folder, the names its `__init__.py` binds (its imports and its top-level
    /// symbols): `pkg.name` is that, not the submodule (sixth audit P1).
    bound: HashMap<String, HashSet<String>>,
}

/// Whether `dir` is strictly inside the folder `root` (never true for the repo root).
fn inside(dir: &str, root: &str) -> bool {
    !root.is_empty()
        && dir.len() > root.len()
        && dir.starts_with(root)
        && dir.as_bytes()[root.len()] == b'/'
}

fn is_python(path: &str) -> bool {
    path.ends_with(".py") || path.ends_with(".pyi")
}

/// `rel` under the folder `dir`, normalized; `None` above the root.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut out = String::new();
    normalize_into(dir, rel.trim().trim_end_matches('/'), &mut out).map(|()| out)
}

/// What the build configs of a view declare: package roots, and packages with a folder of
/// their own.
#[derive(Default)]
struct Declared {
    roots: Vec<String>,
    named: Vec<(Vec<String>, String)>,
}

impl Declared {
    /// A `package_dir` entry written in the folder `dir`: `""` names a root, any other name a
    /// package's folder.
    fn package_dir(&mut self, dir: &str, name: &str, folder: &str) {
        let Some(folder) = join(dir, folder) else {
            return;
        };
        let name = name.trim();
        if name.is_empty() {
            self.roots.push(folder);
        } else {
            self.named
                .push((name.split('.').map(str::to_string).collect(), folder));
        }
    }

    /// `[tool.setuptools] package-dir` and `packages.find.where`, poetry's `packages` `from`.
    fn pyproject(&mut self, dir: &str, text: &str) {
        let Ok(table) = text.parse::<toml::Table>() else {
            return;
        };
        let tool = table.get("tool").and_then(|t| t.as_table());
        let setuptools = tool
            .and_then(|t| t.get("setuptools"))
            .and_then(|s| s.as_table());
        if let Some(map) = setuptools
            .and_then(|s| s.get("package-dir"))
            .and_then(|m| m.as_table())
        {
            for (name, folder) in map {
                if let Some(folder) = folder.as_str() {
                    self.package_dir(dir, name, folder);
                }
            }
        }
        let wheres = setuptools
            .and_then(|s| s.get("packages"))
            .and_then(|p| p.get("find"))
            .and_then(|f| f.get("where"))
            .and_then(|w| w.as_array());
        for w in wheres.into_iter().flatten().filter_map(|w| w.as_str()) {
            self.package_dir(dir, "", w);
        }
        let poetry = tool
            .and_then(|t| t.get("poetry"))
            .and_then(|p| p.get("packages"))
            .and_then(|p| p.as_array());
        for p in poetry.into_iter().flatten() {
            if let Some(from) = p.get("from").and_then(|f| f.as_str()) {
                self.package_dir(dir, "", from);
            }
        }
    }

    /// `[options] package_dir` (`=src`, `pkg = lib/pkg`, one entry a line) and
    /// `[options.packages.find] where`.
    fn setup_cfg(&mut self, dir: &str, text: &str) {
        let mut section = String::new();
        // The key whose value the indented lines continue.
        let mut key = String::new();
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
                continue;
            }
            if let Some(name) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
                section = name.trim().to_string();
                key.clear();
                continue;
            }
            let continued = line.starts_with([' ', '\t']) && !key.is_empty();
            let value = if continued {
                trimmed
            } else {
                let Some((k, v)) = trimmed.split_once(['=', ':']) else {
                    key.clear();
                    continue;
                };
                key = k.trim().to_string();
                v.trim()
            };
            if value.is_empty() {
                continue;
            }
            match (section.as_str(), key.as_str()) {
                ("options", "package_dir") => {
                    let (name, folder) = value.split_once('=').unwrap_or(("", value));
                    self.package_dir(dir, name, folder);
                }
                ("options.packages.find", "where") => self.package_dir(dir, "", value),
                _ => {}
            }
        }
    }

    /// `package_dir={"": "src", "pkg": "lib/pkg"}` in a `setup.py`, when it is a literal
    /// dictionary of strings; nothing when it is computed.
    fn setup_py(&mut self, dir: &str, text: &str) {
        for (at, _) in text.match_indices("package_dir") {
            let rest = text[at + "package_dir".len()..]
                .trim_start()
                .trim_start_matches(['"', '\''])
                .trim_start();
            let Some(rest) = rest.strip_prefix(['=', ':']) else {
                continue;
            };
            if let Some(pairs) = literal_dict(rest.trim_start()) {
                for (name, folder) in pairs {
                    self.package_dir(dir, &name, &folder);
                }
            }
        }
    }
}

/// The string pairs of a dictionary literal that `text` starts with (`{"": "src"}`), or `None`
/// when it holds anything else.
fn literal_dict(text: &str) -> Option<Vec<(String, String)>> {
    let mut rest = text.strip_prefix('{')?;
    let mut out = Vec::new();
    loop {
        rest = rest.trim_start();
        if rest.starts_with('}') {
            return Some(out);
        }
        let (key, r) = string(rest)?;
        let r = r.trim_start().strip_prefix(':')?;
        let (value, r) = string(r.trim_start())?;
        out.push((key, value));
        rest = r.trim_start();
        rest = rest.strip_prefix(',').unwrap_or(rest);
    }
}

/// The plain string literal `text` starts with, and what follows it.
fn string(text: &str) -> Option<(String, &str)> {
    let quote = text.chars().next().filter(|c| *c == '"' || *c == '\'')?;
    let body = &text[1..];
    let end = body.find(quote)?;
    let value = &body[..end];
    if value.contains('\\') {
        return None;
    }
    Some((value.to_string(), &body[end + 1..]))
}

impl Packages {
    /// The folders and package roots of `paths`, those the build configs of `files` declare,
    /// and the names each package's `__init__.py` binds. Nothing is read when there is no `.py`
    /// or `.pyi` path.
    pub(super) fn read(
        store: &Store,
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<Packages> {
        if !paths.iter().any(|p| is_python(p)) {
            return Ok(Packages::default());
        }
        let mut out = Packages::default();
        for p in paths.iter().filter(|p| is_python(p)) {
            let (dir, name) = p.rsplit_once('/').unwrap_or(("", p));
            if name == "__init__.py" || name == "__init__.pyi" {
                out.inits.insert(dir.to_string());
            }
            let mut d = dir;
            while !d.is_empty() && out.dirs.insert(d.to_string()) {
                d = dir_of(d);
            }
        }
        let mut roots: Vec<String> = vec![String::new()];
        let srcs: Vec<String> = out
            .dirs
            .iter()
            .filter(|d| d.rsplit('/').next() == Some("src"))
            .cloned()
            .collect();
        out.sources = srcs.clone();
        roots.extend(srcs);
        out.bound = bound(store, files)?;
        let configs: Vec<&File> = files
            .iter()
            .filter(|f| {
                let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                matches!(name, "pyproject.toml" | "setup.cfg" | "setup.py")
            })
            .collect();
        if !configs.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            let mut declared = Declared::default();
            for f in configs {
                let dir = dir_of(&f.path);
                roots.push(dir.to_string());
                let Some(text) = file_text(&reader, f)? else {
                    continue;
                };
                match f.path.rsplit('/').next().unwrap_or(&f.path) {
                    "pyproject.toml" => declared.pyproject(dir, &text),
                    "setup.cfg" => declared.setup_cfg(dir, &text),
                    _ => declared.setup_py(dir, &text),
                }
            }
            out.sources.extend(declared.roots.iter().cloned());
            out.declared = declared.roots.clone();
            out.declared.sort_unstable();
            out.declared.dedup();
            roots.extend(declared.roots);
            out.named = declared.named;
        }
        // The folder holding each top-level package, but a namespace package of a source root.
        for d in &out.inits {
            let parent = dir_of(d);
            if !d.is_empty()
                && !out.inits.contains(parent)
                && !out.sources.iter().any(|s| inside(parent, s))
            {
                roots.push(parent.to_string());
            }
        }
        roots.sort_unstable();
        roots.dedup();
        out.roots = roots;
        Ok(out)
    }

    /// Whether `dir` is a package root.
    fn is_root(&self, dir: &str) -> bool {
        self.roots.binary_search_by(|r| r.as_str().cmp(dir)).is_ok()
    }

    /// The `__init__.py` (or `.pyi`) of the folder `dir`.
    fn init<'a>(&self, dir: &str, paths: &HashSet<&'a str>) -> Option<&'a str> {
        if !self.inits.contains(dir) {
            return None;
        }
        let at = |name: &str| match dir {
            "" => paths.get(name).copied(),
            _ => paths.get(format!("{dir}/{name}").as_str()).copied(),
        };
        at("__init__.py").or_else(|| at("__init__.pyi"))
    }

    /// The deepest module file the names `segs` reach from the folder `dir` (whose own module
    /// file is `start`), and whether that was the last name: a package continues in its folder,
    /// a module ends the walk (what follows are names inside it), a namespace package continues
    /// without a file. The last name, when the package's `__init__.py` (not `from` itself)
    /// binds it, is that binding: Python reads `pkg.name` from the package first (sixth audit
    /// P1).
    fn walk<'a>(
        &self,
        from: &str,
        dir: &str,
        start: Option<&'a str>,
        segs: &[&str],
        paths: &HashSet<&'a str>,
    ) -> Option<(&'a str, bool)> {
        let mut file = start;
        let mut whole = true;
        let mut dir = dir.to_string();
        // Whether `file` is the `__init__.py` of `dir`.
        let mut package = start.is_some();
        for (i, seg) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            if last
                && package
                && file != Some(from)
                && self
                    .bound
                    .get(&dir)
                    .is_some_and(|names| names.contains(*seg))
            {
                return file.map(|f| (f, false));
            }
            let sub = if dir.is_empty() {
                seg.to_string()
            } else {
                format!("{dir}/{seg}")
            };
            if let Some(f) = self.init(&sub, paths) {
                (file, whole, dir, package) = (Some(f), last, sub, true);
                continue;
            }
            let module = paths
                .get(format!("{sub}.py").as_str())
                .or_else(|| paths.get(format!("{sub}.pyi").as_str()));
            if let Some(&f) = module {
                (file, whole) = (Some(f), last);
                break;
            }
            whole = false;
            if !self.dirs.contains(&sub) {
                break;
            }
            (dir, package) = (sub, false);
        }
        file.map(|f| (f, whole))
    }

    /// The top folder of `from`, which Python or pytest puts on the path when it runs: its
    /// folder when that is no package (a script, a test), else the folder above its top-level
    /// package; a namespace package inside a `src/` folder or a declared root is that root's.
    fn top<'p>(&'p self, from: &'p str) -> &'p str {
        let mut d = dir_of(from);
        while !d.is_empty() && self.inits.contains(d) {
            d = dir_of(d);
        }
        self.sources
            .iter()
            .filter(|s| inside(d, s))
            .max_by_key(|s| s.len())
            .map_or(d, String::as_str)
    }

    /// The file of `paths` the module path `spec`, written in `from`, names: the deepest module
    /// of the path that is a file of `paths`, and whether that was its last name.
    pub(super) fn resolve<'a, 's>(
        &'s self,
        from: &'s str,
        spec: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<(&'a str, bool)> {
        let dots = spec.bytes().take_while(|&b| b == b'.').count();
        let rest = &spec[dots..];
        let segs: Vec<&str> = if rest.is_empty() {
            Vec::new()
        } else {
            rest.split('.').collect()
        };
        if dots > 0 {
            // `.` is the folder of `from`, each more dot the one above, never out of the top
            // regular package into a folder that is none (sixth audit P8).
            let mut dir = dir_of(from);
            for _ in 1..dots {
                let up = dir_of(dir);
                if dir.is_empty() || (self.inits.contains(dir) && !self.inits.contains(up)) {
                    return None;
                }
                dir = up;
            }
            return self.walk(from, dir, self.init(dir, paths), &segs, paths);
        }
        if segs.is_empty() {
            return None;
        }
        for (name, folder) in &self.named {
            if segs.len() >= name.len() && segs.iter().zip(name).all(|(a, b)| a == b) {
                let found = self.walk(
                    from,
                    folder,
                    self.init(folder, paths),
                    &segs[name.len()..],
                    paths,
                );
                if found.is_some() {
                    return found;
                }
            }
        }
        // The importing file's top folder, then the roots at or above it (nearest first), each
        // with its `src/` folder, then the declared roots; a standard-library name only in the
        // top folder and at the repo root, which come before the standard library on the path
        // (sixth audit P2).
        let mut tried: Vec<&str> = vec![self.top(from)];
        let mut add = |root: &'s str| {
            if !tried.contains(&root) {
                tried.push(root);
            }
        };
        if STDLIB.binary_search(&segs[0]).is_ok() {
            add("");
        } else {
            let mut d = dir_of(from);
            loop {
                if self.is_root(d) {
                    add(d);
                    if let Some(src) = self.src_root(d) {
                        add(src);
                    }
                }
                if d.is_empty() {
                    break;
                }
                d = dir_of(d);
            }
            for root in &self.declared {
                add(root);
            }
        }
        tried
            .into_iter()
            .find_map(|root| self.walk(from, root, None, &segs, paths))
    }

    /// The package root `<dir>/src` (`src` at the repo root), found without building it.
    fn src_root(&self, dir: &str) -> Option<&str> {
        let suffix: &[u8] = if dir.is_empty() { b"src" } else { b"/src" };
        self.roots
            .binary_search_by(|r| {
                let (head, rest) = r.as_bytes().split_at(r.len().min(dir.len()));
                head.cmp(dir.as_bytes()).then_with(|| rest.cmp(suffix))
            })
            .ok()
            .map(|i| self.roots[i].as_str())
    }
}

/// Whether the export `name` of the `__init__.py` of the folder `dir`, imported as `target`
/// from `spec`, binds the package's own submodule of that name (`from . import name`, `from
/// pkg import name`): that is the submodule, which the walk reaches as a whole.
fn own_submodule(dir: &str, name: &str, target: &str, spec: &str) -> bool {
    let Some(before) = spec.strip_suffix(name).filter(|_| target == name) else {
        return false;
    };
    if before == "." {
        return true;
    }
    let Some(package) = before.strip_suffix('.').filter(|p| !p.starts_with('.')) else {
        return false;
    };
    let dotted = dir.replace('/', ".");
    dotted == package || dotted.ends_with(&format!(".{package}"))
}

/// Per package folder, the names its `__init__.py` (or `.pyi`) binds: the names of its
/// file-level imports (its exports with a specifier) but those of its own submodules, and its
/// top-level symbols.
fn bound(store: &Store, files: &[File]) -> Result<HashMap<String, HashSet<String>>> {
    let mut by_blob: HashMap<i64, Vec<&str>> = HashMap::new();
    for f in files {
        let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        if name == "__init__.py" || name == "__init__.pyi" {
            by_blob.entry(f.blob_id).or_default().push(dir);
        }
    }
    let mut out: HashMap<String, HashSet<String>> = HashMap::new();
    let mut uses = store
        .conn
        .prepare_cached("SELECT data FROM uses WHERE blob_id = ?1")?;
    let mut symbols = store
        .conn
        .prepare_cached("SELECT name FROM symbol WHERE blob_id = ?1 AND parent IS NULL")?;
    for (blob, dirs) in by_blob {
        // (name, imported name, specifier) of each file-level import.
        let mut imports: Vec<(String, String, String)> = Vec::new();
        for data in uses.query_map([blob], |r| r.get::<_, Vec<u8>>(0))? {
            if let Ok(row) = Row::decode(&data?) {
                imports.extend(row.exports.iter().filter_map(|e| {
                    let spec = row.str(e.spec?);
                    let name = row.str(e.name);
                    (name != "*").then(|| {
                        (
                            name.to_string(),
                            row.str(e.target).to_string(),
                            spec.to_string(),
                        )
                    })
                }));
            }
        }
        let mut symbols_of: Vec<String> = Vec::new();
        for name in symbols.query_map([blob], |r| r.get::<_, String>(0))? {
            symbols_of.push(name?);
        }
        for dir in dirs {
            let names: HashSet<String> = imports
                .iter()
                .filter(|(n, t, s)| !own_submodule(dir, n, t, s))
                .map(|(n, _, _)| n.clone())
                .chain(symbols_of.iter().cloned())
                .collect();
            if !names.is_empty() {
                out.insert(dir.to_string(), names);
            }
        }
    }
    Ok(out)
}
