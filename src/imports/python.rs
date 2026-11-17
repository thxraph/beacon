//! Python: a specifier is a module path as written (`a.b.c`, `.models.Item`, `..`), resolved
//! to the file of the deepest module it names by the file layout: a package is a folder with an
//! `__init__.py`, a module a `.py` file, a folder without one a namespace package. An absolute
//! path is looked for under the package roots of the view: the importing file's own top folder
//! (the first one above it without an `__init__.py`, which Python and pytest put on the path),
//! the roots above the importing file (nearest first), then the others: the repo root, every
//! folder holding a top-level package (`__init__.py` chains), every `src/` folder, the folder of
//! each `pyproject.toml`, `setup.cfg` and `setup.py`, and the roots and packages they declare.
//! A module found nowhere (the standard library, installed packages) is not resolved. See
//! decision 0041.

use crate::git::{Checkout, SharedReader};
use crate::impact::{dir_of, normalize_into};
use crate::locate::file_text;
use crate::store::File;
use anyhow::Result;
use std::collections::HashSet;

/// The package roots and folders of a view.
#[derive(Default)]
pub(super) struct Packages {
    /// Folders holding an `__init__.py` (or `.pyi`).
    inits: HashSet<String>,
    /// Every folder above a `.py` or `.pyi` path.
    dirs: HashSet<String>,
    /// The package roots, in path order.
    roots: Vec<String>,
    /// Packages a config maps to a folder of their own (`package-dir = {"pkg" = "lib/pkg"}`):
    /// their names and folders.
    named: Vec<(Vec<String>, String)>,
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
    /// The folders and package roots of `paths`, and those the build configs of `files`
    /// declare. Nothing is read when there is no `.py` or `.pyi` path.
    pub(super) fn read(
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
        for d in &out.inits {
            let parent = dir_of(d);
            if !d.is_empty() && !out.inits.contains(parent) {
                roots.push(parent.to_string());
            }
        }
        roots.extend(
            out.dirs
                .iter()
                .filter(|d| d.rsplit('/').next() == Some("src"))
                .cloned(),
        );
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
            roots.extend(declared.roots);
            out.named = declared.named;
        }
        roots.sort_unstable();
        roots.dedup();
        out.roots = roots;
        Ok(out)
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
    /// without a file.
    fn walk<'a>(
        &self,
        dir: &str,
        start: Option<&'a str>,
        segs: &[&str],
        paths: &HashSet<&'a str>,
    ) -> Option<(&'a str, bool)> {
        let mut file = start;
        let mut whole = true;
        let mut dir = dir.to_string();
        for (i, seg) in segs.iter().enumerate() {
            let last = i + 1 == segs.len();
            let sub = if dir.is_empty() {
                seg.to_string()
            } else {
                format!("{dir}/{seg}")
            };
            if let Some(f) = self.init(&sub, paths) {
                (file, whole, dir) = (Some(f), last, sub);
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
            dir = sub;
        }
        file.map(|f| (f, whole))
    }

    /// The first folder at or above `from`'s folder that holds no `__init__.py`: the top of its
    /// package, which is on the path when it runs.
    fn base<'p>(&self, from: &'p str) -> &'p str {
        let mut d = dir_of(from);
        while !d.is_empty() && self.inits.contains(d) {
            d = dir_of(d);
        }
        d
    }

    /// The file of `paths` the module path `spec`, written in `from`, names: the deepest module
    /// of the path that is a file of `paths`, and whether that was its last name.
    pub(super) fn resolve<'a>(
        &self,
        from: &str,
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
            // `.` is the folder of `from`, each more dot the one above.
            let mut dir = dir_of(from);
            for _ in 1..dots {
                if dir.is_empty() {
                    return None;
                }
                dir = dir_of(dir);
            }
            return self.walk(dir, self.init(dir, paths), &segs, paths);
        }
        if segs.is_empty() {
            return None;
        }
        for (name, folder) in &self.named {
            if segs.len() >= name.len() && segs.iter().zip(name).all(|(a, b)| a == b) {
                let found = self.walk(folder, self.init(folder, paths), &segs[name.len()..], paths);
                if found.is_some() {
                    return found;
                }
            }
        }
        // The importing file's top folder, the roots above it (nearest first), the others.
        let base = self.base(from);
        let mut tried: Vec<&str> = vec![base];
        let mut d = dir_of(from);
        loop {
            if self.roots.binary_search_by(|r| r.as_str().cmp(d)).is_ok() && !tried.contains(&d) {
                tried.push(d);
            }
            if d.is_empty() {
                break;
            }
            d = dir_of(d);
        }
        let others = self
            .roots
            .iter()
            .map(String::as_str)
            .filter(|r| !tried.contains(r));
        let order: Vec<&str> = tried.iter().copied().chain(others).collect();
        order
            .into_iter()
            .find_map(|root| self.walk(root, None, &segs, paths))
    }
}
