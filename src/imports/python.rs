//! Python: a specifier is a module path as written (`a.b.c`, `.models.Item`, `..`), resolved
//! to the file of the deepest module it names by the file layout: a package is a folder with an
//! `__init__.py`, a module a `.py` file, a folder without one a namespace package; a name a
//! package's `__init__.py` binds (by an import, a `def`, a `class`, or a glob import of a file
//! that has it) wins over its submodule of that name, but not in the edge an `import a.b`
//! statement adds (`STATEMENT`), which names the submodule the statement loads.
//!
//! An absolute path is looked for only under the import roots of the importing file's project,
//! the nearest folder at or above the file holding a `pyproject.toml`, `setup.cfg` or
//! `setup.py`, else the repo root: the folders from the file's own up to the project's that are
//! no regular package (Python puts a script's folder on the path, pytest the folder above a
//! test's top-level package, and a run from any of them its working folder), nearest first,
//! each followed by its `src/` folder; then the roots and packages the project's configs
//! declare; then those of the projects its configs link it to (the members of a uv or Hatch
//! workspace it is in, a path dependency). Never another project's folders otherwise (sixth
//! audit P2, X5). A standard-library name is looked for only in the file's own folder when it is
//! in no package, in the folder above its top-level package unless that folder is inside a
//! `src/` folder or a declared root (a namespace package there), and in its project's folder,
//! which come before the standard library on the path. A module found nowhere (the standard
//! library, installed packages) is not resolved. See decision 0041.

use crate::git::{Checkout, SharedReader};
use crate::impact::{dir_of, normalize_into};
use crate::index::uses::Row;
use crate::locate::file_text;
use crate::store::{File, Store};
use anyhow::Result;
use globset::{GlobSet, GlobSetBuilder};
use std::collections::{HashMap, HashSet};

/// What the extractor puts before the module path of an `import a.b` statement for the extra
/// edge it adds: the file the statement loads, whatever the package's `__init__.py` binds under
/// that name (sixth audit X6). Bindings never have it.
pub(crate) const STATEMENT: &str = "import ";

/// The top-level modules of the standard library of Python 3.8 and later, sorted (for a binary
/// search).
#[rustfmt::skip]
pub(super) const STDLIB: &[&str] = &[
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

/// The packages, projects and folders of a view.
#[derive(Default)]
pub(super) struct Packages {
    /// Folders holding an `__init__.py` (or `.pyi`).
    inits: HashSet<String>,
    /// Every folder above a `.py` or `.pyi` path.
    dirs: HashSet<String>,
    /// The folders named `src`, in path order.
    srcs: Vec<String>,
    /// The `src/` folders and the declared roots: a folder without `__init__.py` inside one is
    /// a namespace package of it, so not the top folder a standard-library name is looked for
    /// in.
    sources: Vec<String>,
    /// Per project folder (one holding a `pyproject.toml`, `setup.cfg` or `setup.py`; the repo
    /// root always), what its configs declare and link.
    projects: HashMap<String, Project>,
    /// Per package folder, the names its `__init__.py` binds (its imports, its top-level
    /// symbols and the names of the files it glob-imports): `pkg.name` is that, not the
    /// submodule (sixth audit P1, X7).
    bound: HashMap<String, HashSet<String>>,
    /// Every name of `bound`: an `import a.b` statement whose last name no package binds needs
    /// no edge of its own, the binding's edge names the same file.
    bound_any: HashSet<String>,
}

/// What a project's build configs declare.
#[derive(Default)]
struct Project {
    /// Its declared package roots (`package-dir` `""`, `packages.find.where`, poetry's `from`).
    roots: Vec<String>,
    /// Packages mapped to a folder of their own (`package-dir = {"pkg" = "lib/pkg"}`): their
    /// names and folders.
    named: Vec<(Vec<String>, String)>,
    /// The other projects whose roots its files import from: the members of a workspace it is
    /// in, its path dependencies (sixth audit X5).
    links: Vec<String>,
}

/// A uv or Hatch workspace: its folder, and its members and excluded folders as patterns of
/// repo-relative folders.
struct Workspace {
    dir: String,
    members: GlobSet,
    exclude: GlobSet,
}

/// What the configs of a view say beyond each project: workspaces and path dependencies.
#[derive(Default)]
struct Links {
    workspaces: Vec<Workspace>,
    /// (the depending project, the folder it names).
    paths: Vec<(String, String)>,
}

impl Links {
    /// The workspaces and path dependencies of the `[tool]` table of the `pyproject.toml` in
    /// `dir`: `[tool.uv.workspace]` and each `[tool.hatch.envs.<env>.workspace]` (`members`,
    /// `exclude`), and the `path` of a dependency in `[tool.uv.sources]` and in poetry's
    /// `dependencies`, `dev-dependencies` and `group.<name>.dependencies`.
    fn read(&mut self, dir: &str, tool: Option<&toml::Table>) {
        let Some(tool) = tool else {
            return;
        };
        let uv = tool.get("uv");
        if let Some(ws) = uv.and_then(|u| u.get("workspace")) {
            self.workspace(dir, ws);
        }
        let envs = tool
            .get("hatch")
            .and_then(|h| h.get("envs"))
            .and_then(|e| e.as_table());
        for env in envs.into_iter().flat_map(|e| e.values()) {
            if let Some(ws) = env.get("workspace") {
                self.workspace(dir, ws);
            }
        }
        let poetry = tool.get("poetry");
        let groups = poetry
            .and_then(|p| p.get("group"))
            .and_then(|g| g.as_table());
        let tables = [
            uv.and_then(|u| u.get("sources")),
            poetry.and_then(|p| p.get("dependencies")),
            poetry.and_then(|p| p.get("dev-dependencies")),
        ]
        .into_iter()
        .flatten()
        .chain(
            groups
                .into_iter()
                .flat_map(|g| g.values())
                .filter_map(|g| g.get("dependencies")),
        );
        for dep in tables.filter_map(|t| t.as_table()).flat_map(|t| t.values()) {
            // A dependency is a table, or an array of them (one per condition).
            let each = match dep {
                toml::Value::Array(list) => list.iter().collect(),
                one => vec![one],
            };
            for d in each {
                if let Some(to) = d
                    .get("path")
                    .and_then(|p| p.as_str())
                    .and_then(|p| join(dir, p))
                {
                    self.paths.push((dir.to_string(), to));
                }
            }
        }
    }

    /// A workspace table in `dir`: its `members` (patterns, or Hatch's tables with a `path`)
    /// and `exclude`, relative to `dir`.
    fn workspace(&mut self, dir: &str, table: &toml::Value) {
        let set = |key: &str| {
            let mut set = GlobSetBuilder::new();
            let list = table.get(key).and_then(|v| v.as_array());
            for m in list.into_iter().flatten() {
                let pattern = m
                    .as_str()
                    .or_else(|| m.get("path").and_then(|p| p.as_str()));
                if let Some(p) = pattern.and_then(|p| join(&globset::escape(dir), p))
                    && let Ok(g) = crate::profile::glob(&p)
                {
                    set.add(g);
                }
            }
            set.build().unwrap_or_else(|_| GlobSet::empty())
        };
        self.workspaces.push(Workspace {
            dir: dir.to_string(),
            members: set("members"),
            exclude: set("exclude"),
        });
    }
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

impl Project {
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

    /// `[tool.setuptools] package-dir` and `packages.find.where`, poetry's `packages` `from`;
    /// into `links`, a `[tool.uv.workspace]` or Hatch environment `workspace`, and the path
    /// dependencies of `[tool.uv.sources]` and poetry's dependency tables.
    fn pyproject(&mut self, dir: &str, text: &str, links: &mut Links) {
        let Ok(table) = text.parse::<toml::Table>() else {
            return;
        };
        let tool = table.get("tool").and_then(|t| t.as_table());
        links.read(dir, tool);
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
    /// The folders of `paths`, the projects of `files` with what their build configs declare
    /// and link, and the names each package's `__init__.py` binds. `files` are in path order.
    /// Nothing is read when there is no `.py` or `.pyi` path.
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
        out.srcs = out
            .dirs
            .iter()
            .filter(|d| d.rsplit('/').next() == Some("src"))
            .cloned()
            .collect();
        out.srcs.sort_unstable();
        out.sources = out.srcs.clone();
        out.projects.insert(String::new(), Project::default());
        let configs: Vec<&File> = files
            .iter()
            .filter(|f| {
                let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                matches!(name, "pyproject.toml" | "setup.cfg" | "setup.py")
            })
            .collect();
        let mut links = Links::default();
        if !configs.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            for f in configs {
                let dir = dir_of(&f.path);
                let project = out.projects.entry(dir.to_string()).or_default();
                let Some(text) = file_text(&reader, f)? else {
                    continue;
                };
                match f.path.rsplit('/').next().unwrap_or(&f.path) {
                    "pyproject.toml" => project.pyproject(dir, &text, &mut links),
                    "setup.cfg" => project.setup_cfg(dir, &text),
                    _ => project.setup_py(dir, &text),
                }
            }
        }
        for project in out.projects.values_mut() {
            project.roots.sort_unstable();
            project.roots.dedup();
            out.sources.extend(project.roots.iter().cloned());
        }
        out.link(&links);
        // The names each `__init__.py` binds, then those its glob imports give, found through
        // the roots above.
        let globs = bound(store, files, &mut out.bound)?;
        out.globbed(store, files, paths, globs)?;
        out.bound_any = out.bound.values().flatten().cloned().collect();
        Ok(out)
    }

    /// Links each member of a workspace to the others (the workspace's own project among them),
    /// and each project to the projects its path dependencies name.
    fn link(&mut self, links: &Links) {
        let mut all: Vec<String> = self.projects.keys().cloned().collect();
        all.sort_unstable();
        let mut pairs: Vec<(String, String)> = links
            .paths
            .iter()
            .filter(|(from, to)| from != to && self.projects.contains_key(to))
            .cloned()
            .collect();
        for ws in &links.workspaces {
            let members: Vec<&String> = all
                .iter()
                .filter(|d| **d == ws.dir || (ws.members.is_match(d) && !ws.exclude.is_match(d)))
                .collect();
            for a in &members {
                for b in &members {
                    if a != b {
                        pairs.push(((*a).clone(), (*b).clone()));
                    }
                }
            }
        }
        for (from, to) in pairs {
            if let Some(p) = self.projects.get_mut(&from)
                && !p.links.contains(&to)
            {
                p.links.push(to);
            }
        }
        for p in self.projects.values_mut() {
            p.links.sort_unstable();
        }
    }

    /// Adds to each package's bound names those of the files its `__init__.py` glob-imports
    /// (`from .star import *`): their top-level symbols and file-level imports (sixth audit
    /// X7). One level: a glob in such a file is not followed.
    fn globbed(
        &mut self,
        store: &Store,
        files: &[File],
        paths: &HashSet<&str>,
        globs: Vec<(String, String)>,
    ) -> Result<()> {
        let mut found: Vec<(String, i64)> = Vec::new();
        for (dir, spec) in &globs {
            let Some(init) = self.init(dir, paths) else {
                continue;
            };
            let Some((target, _)) = self.resolve(init, spec, paths) else {
                continue;
            };
            if let Ok(i) = files.binary_search_by(|f| f.path.as_str().cmp(target)) {
                found.push((dir.clone(), files[i].blob_id));
            }
        }
        let mut stmts = Statements::new(store)?;
        for (dir, blob) in found {
            let names: Vec<String> = stmts.exported(blob)?.names(&dir).collect();
            self.bound.entry(dir).or_default().extend(names);
        }
        Ok(())
    }

    /// The project of `from`: the nearest folder at or above it holding a config, else the
    /// repo root.
    fn project_of<'f>(&self, from: &'f str) -> &'f str {
        let mut d = dir_of(from);
        while !d.is_empty() && !self.projects.contains_key(d) {
            d = dir_of(d);
        }
        d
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
    /// P1); not for an `import a.b` statement's own edge (`statement`), which loads the
    /// submodule (X6).
    fn walk<'a>(
        &self,
        from: &str,
        statement: bool,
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
                && !statement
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
    /// package; `None` for a folder above a package that is inside a `src/` folder or a
    /// declared root (a namespace package of that root, as `src/acme/` above `acme.billing`).
    fn top<'f>(&self, from: &'f str) -> Option<&'f str> {
        let own = dir_of(from);
        let mut d = own;
        while !d.is_empty() && self.inits.contains(d) {
            d = dir_of(d);
        }
        (d == own || !self.sources.iter().any(|s| inside(d, s))).then_some(d)
    }

    /// The file of `paths` the module path `spec`, written in `from`, names: the deepest module
    /// of the path that is a file of `paths`, and whether that was its last name.
    pub(super) fn resolve<'a, 's>(
        &'s self,
        from: &'s str,
        spec: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<(&'a str, bool)> {
        let (spec, statement) = match spec.strip_prefix(STATEMENT) {
            Some(path)
                if self
                    .bound_any
                    .contains(path.rsplit('.').next().unwrap_or(path)) =>
            {
                (path, true)
            }
            Some(_) => return None,
            None => (spec, false),
        };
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
            return self.walk(from, statement, dir, self.init(dir, paths), &segs, paths);
        }
        if segs.is_empty() {
            return None;
        }
        let project = self.project_of(from);
        let own = self.projects.get(project)?;
        let linked = || {
            own.links
                .iter()
                .filter_map(|l| self.projects.get(l).map(|p| (l.as_str(), p)))
        };
        let mut tried: Vec<&str> = Vec::new();
        let mut add = |root: &'s str| {
            if !tried.contains(&root) {
                tried.push(root);
            }
        };
        let here = dir_of(from);
        if STDLIB.binary_search(&segs[0]).is_ok() {
            // Only the folders that come before the standard library on the path (P2).
            if !self.inits.contains(here) {
                add(here);
            }
            if let Some(top) = self
                .top(from)
                .filter(|t| *t == project || inside(t, project))
            {
                add(top);
            }
            add(project);
        } else {
            let named = std::iter::once(own)
                .chain(linked().map(|(_, p)| p))
                .flat_map(|p| &p.named);
            for (name, folder) in named {
                if segs.len() >= name.len() && segs.iter().zip(name).all(|(a, b)| a == b) {
                    let found = self.walk(
                        from,
                        statement,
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
            // The folders from the file's own up to its project's that are no regular package,
            // each with its `src/` folder (X2, X3); the project's declared roots; then the roots
            // of the projects it is linked to (X5).
            let mut d = here;
            loop {
                if d == project || !self.inits.contains(d) {
                    add(d);
                    if let Some(src) = self.src_root(d) {
                        add(src);
                    }
                }
                if d == project {
                    break;
                }
                d = dir_of(d);
            }
            for root in &own.roots {
                add(root);
            }
            for (dir, p) in linked() {
                add(dir);
                if let Some(src) = self.src_root(dir) {
                    add(src);
                }
                for root in &p.roots {
                    add(root);
                }
            }
        }
        tried
            .into_iter()
            .find_map(|root| self.walk(from, statement, root, None, &segs, paths))
    }

    /// The `src` folder `<dir>/src` (`src` at the repo root), found without building it.
    fn src_root(&self, dir: &str) -> Option<&str> {
        let suffix: &[u8] = if dir.is_empty() { b"src" } else { b"/src" };
        self.srcs
            .binary_search_by(|r| {
                let (head, rest) = r.as_bytes().split_at(r.len().min(dir.len()));
                head.cmp(dir.as_bytes()).then_with(|| rest.cmp(suffix))
            })
            .ok()
            .map(|i| self.srcs[i].as_str())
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

/// The stored rows of a file another file reads names from.
struct Exported {
    /// (name, imported name, specifier) of each file-level import.
    imports: Vec<(String, String, String)>,
    /// The specifiers of its file-level glob imports.
    globs: Vec<String>,
    /// Its top-level symbols.
    symbols: Vec<String>,
}

impl Exported {
    /// The names the file binds, read as the `__init__.py` of the package folder `dir`: its
    /// imports but those of the package's own submodules, and its top-level symbols.
    fn names<'e>(&'e self, dir: &'e str) -> impl Iterator<Item = String> + 'e {
        self.imports
            .iter()
            .filter(move |(n, t, s)| !own_submodule(dir, n, t, s))
            .map(|(n, _, _)| n.clone())
            .chain(self.symbols.iter().cloned())
    }
}

/// The two queries `Exported` is read with.
struct Statements<'s> {
    uses: rusqlite::CachedStatement<'s>,
    symbols: rusqlite::CachedStatement<'s>,
}

impl<'s> Statements<'s> {
    fn new(store: &'s Store) -> Result<Statements<'s>> {
        Ok(Statements {
            uses: store
                .conn
                .prepare_cached("SELECT data FROM uses WHERE blob_id = ?1")?,
            symbols: store
                .conn
                .prepare_cached("SELECT name FROM symbol WHERE blob_id = ?1 AND parent IS NULL")?,
        })
    }

    fn exported(&mut self, blob: i64) -> Result<Exported> {
        let mut out = Exported {
            imports: Vec::new(),
            globs: Vec::new(),
            symbols: Vec::new(),
        };
        for data in self.uses.query_map([blob], |r| r.get::<_, Vec<u8>>(0))? {
            if let Ok(row) = Row::decode(&data?) {
                for e in &row.exports {
                    let Some(spec) = e.spec.map(|s| row.str(s).to_string()) else {
                        continue;
                    };
                    match row.str(e.name) {
                        "*" => out.globs.push(spec),
                        name => out.imports.push((
                            name.to_string(),
                            row.str(e.target).to_string(),
                            spec,
                        )),
                    }
                }
            }
        }
        for name in self.symbols.query_map([blob], |r| r.get::<_, String>(0))? {
            out.symbols.push(name?);
        }
        Ok(out)
    }
}

/// Into `out`, per package folder, the names its `__init__.py` (or `.pyi`) binds (`Exported::
/// names`); returns its glob imports, (package folder, specifier), whose names are added once
/// the roots are known.
fn bound(
    store: &Store,
    files: &[File],
    out: &mut HashMap<String, HashSet<String>>,
) -> Result<Vec<(String, String)>> {
    let mut by_blob: HashMap<i64, Vec<&str>> = HashMap::new();
    for f in files {
        let (dir, name) = f.path.rsplit_once('/').unwrap_or(("", &f.path));
        if name == "__init__.py" || name == "__init__.pyi" {
            by_blob.entry(f.blob_id).or_default().push(dir);
        }
    }
    let mut globs = Vec::new();
    let mut stmts = Statements::new(store)?;
    for (blob, dirs) in by_blob {
        let exported = stmts.exported(blob)?;
        for dir in dirs {
            let names: HashSet<String> = exported.names(dir).collect();
            if !names.is_empty() {
                out.insert(dir.to_string(), names);
            }
            for spec in &exported.globs {
                globs.push((dir.to_string(), spec.clone()));
            }
        }
    }
    Ok(globs)
}
