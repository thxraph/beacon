//! Rust: a specifier is a module path as the indexer normalized it (`crate::a::B`, `self::m::x`,
//! `super::x`, `::krate::x`, `krate::x`), resolved to the file of the deepest module it names,
//! by the file layout (`a.rs` or `a/mod.rs`), the package's crate roots and the crates of its
//! Cargo workspace. See decision 0041.

use crate::git::{Checkout, SharedReader};
use crate::impact::{dir_of, normalize_into};
use crate::locate::file_text;
use crate::store::{File, Store};
use anyhow::Result;
use globset::{GlobSet, GlobSetBuilder};
use std::collections::{HashMap, HashSet};

/// A folder whose `Cargo.toml` has `[package]`.
struct Package {
    /// "" at the root, else without a trailing `/`.
    dir: String,
    /// Its library's crate name: `[lib] name`, else `[package] name`, `-` written `_`.
    name: String,
    /// Its library's root file (`[lib] path`, else `src/lib.rs`), when the paths specifiers may
    /// name have it (a deleted one too: fifth audit R1).
    lib: Option<String>,
    /// Its workspace: packages of one workspace share it, a package of none has its own.
    workspace: usize,
}

/// The packages of a view, read from its `Cargo.toml` files.
#[derive(Default)]
pub(super) struct Crates {
    packages: Vec<Package>,
    /// The files under a package's `src/` that the `mod` tree of its `src/main.rs` reaches and
    /// that of its library does not: their crate root is `src/main.rs` (fifth audit U6).
    binary: HashSet<String>,
}

/// A `[workspace]`: its folder, its members and its excluded folders, relative to it.
struct Workspace {
    dir: String,
    members: GlobSet,
    exclude: GlobSet,
}

/// The patterns of a string array, `./` and a trailing `/` left out; `*` does not cross a `/`,
/// as in Cargo and in the profile (fifth audit U9).
fn globs(value: Option<&toml::Value>) -> GlobSet {
    let mut set = GlobSetBuilder::new();
    for p in value.and_then(|v| v.as_array()).into_iter().flatten() {
        if let Some(p) = p.as_str()
            && let Ok(g) = crate::profile::glob(p.trim_start_matches("./").trim_end_matches('/'))
        {
            set.add(g);
        }
    }
    set.build().unwrap_or_else(|_| GlobSet::empty())
}

/// `rel` under the folder `dir`, normalized; `None` above the root.
fn join(dir: &str, rel: &str) -> Option<String> {
    let mut out = String::new();
    normalize_into(dir, rel, &mut out).map(|()| out)
}

/// The file of `paths` that is the module `name` of the module folder `dir`: `name.rs`, else
/// `name/mod.rs`.
fn child<'a>(dir: &str, name: &str, paths: &HashSet<&'a str>) -> Option<&'a str> {
    let base = if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    };
    paths
        .get(format!("{base}.rs").as_str())
        .or_else(|| paths.get(format!("{base}/mod.rs").as_str()))
        .copied()
}

impl Crates {
    /// The packages of the view's `Cargo.toml` files that parse, each in the workspace of the
    /// nearest `[workspace]` at or above it that lists it in `members` (or is its own folder).
    /// Files are looked up in `paths`, which may hold deleted ones. Nothing is read when there
    /// is no `.rs` file.
    pub(super) fn read(
        store: &Store,
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<Crates> {
        let manifests: Vec<&File> = files
            .iter()
            .filter(|f| f.path == "Cargo.toml" || f.path.ends_with("/Cargo.toml"))
            .collect();
        if manifests.is_empty() || !paths.iter().any(|p| p.ends_with(".rs")) {
            return Ok(Crates::default());
        }
        let reader = SharedReader::open(checkout)?.reader();
        let mut workspaces: Vec<Workspace> = Vec::new();
        let mut packages: Vec<Package> = Vec::new();
        for f in manifests {
            let Some(text) = file_text(&reader, f)? else {
                continue;
            };
            let Ok(table) = text.parse::<toml::Table>() else {
                continue;
            };
            let dir = dir_of(&f.path).to_string();
            if let Some(ws) = table.get("workspace").and_then(|w| w.as_table()) {
                workspaces.push(Workspace {
                    dir: dir.clone(),
                    members: globs(ws.get("members")),
                    exclude: globs(ws.get("exclude")),
                });
            }
            let Some(package) = table.get("package").and_then(|p| p.as_table()) else {
                continue;
            };
            let lib = table.get("lib").and_then(|l| l.as_table());
            let name = lib
                .and_then(|l| l.get("name"))
                .or_else(|| package.get("name"))
                .and_then(|n| n.as_str());
            let Some(name) = name else {
                continue;
            };
            let lib_path = lib
                .and_then(|l| l.get("path"))
                .and_then(|p| p.as_str())
                .unwrap_or("src/lib.rs");
            let lib = join(&dir, lib_path).filter(|p| paths.contains(p.as_str()));
            packages.push(Package {
                dir,
                name: name.replace('-', "_"),
                lib,
                workspace: 0,
            });
        }
        let alone = workspaces.len();
        for (i, p) in packages.iter_mut().enumerate() {
            let nearest = workspaces
                .iter()
                .enumerate()
                .filter(|(_, w)| within(&p.dir, &w.dir).is_some())
                .max_by_key(|(_, w)| w.dir.len());
            p.workspace = match nearest {
                Some((at, w)) => {
                    let rel = within(&p.dir, &w.dir).unwrap_or_default();
                    let member =
                        rel.is_empty() || (w.members.is_match(rel) && !w.exclude.is_match(rel));
                    if member { at } else { alone + i }
                }
                None => alone + i,
            };
        }
        let mut crates = Crates {
            packages,
            binary: HashSet::new(),
        };
        crates.binary = crates.binary_modules(store, files, paths)?;
        Ok(crates)
    }

    /// For each package with both a library and `src/main.rs`, the files the `mod` tree of
    /// `src/main.rs` reaches and the library's does not. A file's child modules are the files
    /// its `self::…` specifiers reach (`mod x;` is `self::x`), read from its import edges; for a
    /// deleted `src/main.rs`, every file under `src/` but `src/bin/`.
    fn binary_modules(
        &self,
        store: &Store,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<HashSet<String>> {
        let mut out = HashSet::new();
        let roots: Vec<(String, String)> = self
            .packages
            .iter()
            .filter_map(|p| {
                let main = join(&p.dir, "src/main.rs")?;
                let lib = p.lib.clone()?;
                paths.contains(main.as_str()).then_some((main, lib))
            })
            .collect();
        if roots.is_empty() {
            return Ok(out);
        }
        let blobs: HashMap<&str, i64> =
            files.iter().map(|f| (f.path.as_str(), f.blob_id)).collect();
        let mut stmt = store
            .conn
            .prepare_cached("SELECT target FROM import_edge WHERE blob_id = ?1")?;
        let mut tree = |root: &str| -> Result<HashSet<String>> {
            let mut seen: HashSet<String> = HashSet::from([root.to_string()]);
            let mut todo = vec![root.to_string()];
            while let Some(from) = todo.pop() {
                let Some(&blob) = blobs.get(from.as_str()) else {
                    continue;
                };
                let specs: Vec<String> = stmt
                    .query_map([blob], |r| r.get(0))?
                    .collect::<rusqlite::Result<_>>()?;
                for spec in specs.iter().filter(|s| s.starts_with("self::")) {
                    if let Some((file, _)) = self.resolve(&from, spec, paths)
                        && seen.insert(file.to_string())
                    {
                        todo.push(file.to_string());
                    }
                }
            }
            Ok(seen)
        };
        for (main, lib) in roots {
            let binary = if blobs.contains_key(main.as_str()) {
                tree(&main)?
            } else {
                // A deleted `src/main.rs` (in `paths`, gone from the view) has no import edges
                // to read: every file under its `src/` but `src/bin/` is taken for its tree, and
                // the library's tree is taken out below (fifth audit V3).
                let src = format!("{}/", dir_of(&main));
                paths
                    .iter()
                    .filter(|p| {
                        p.ends_with(".rs")
                            && p.strip_prefix(src.as_str())
                                .is_some_and(|r| !r.starts_with("bin/"))
                    })
                    .map(|p| p.to_string())
                    .collect()
            };
            if binary.len() == 1 {
                continue;
            }
            let library = tree(&lib)?;
            out.extend(binary.into_iter().filter(|f| !library.contains(f)));
        }
        Ok(out)
    }

    /// The package holding `path`: the one with the longest folder above it.
    fn package_of(&self, path: &str) -> Option<&Package> {
        self.packages
            .iter()
            .filter(|p| within(path, &p.dir).is_some_and(|r| !r.is_empty()))
            .max_by_key(|p| p.dir.len())
    }

    /// The library root of the crate `name` of `from`'s workspace.
    fn crate_named<'a>(
        &self,
        from: Option<&Package>,
        name: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<&'a str> {
        let ws = from?.workspace;
        self.packages
            .iter()
            .filter(|p| p.workspace == ws && p.name == name)
            .find_map(|p| paths.get(p.lib.as_deref()?).copied())
    }

    /// The root file of the crate `path` belongs to: the file itself for a binary, test,
    /// example, bench or build script at the top of its folder; `<folder>/<name>/main.rs` for
    /// one in a folder of its own; else, under `src/`, the library root or `src/main.rs`.
    fn root<'a>(
        &self,
        pkg: Option<&Package>,
        path: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<&'a str> {
        let pkg = pkg?;
        let this = paths.get(path).copied();
        if pkg.lib.as_deref() == Some(path) {
            return this;
        }
        let rel = within(path, &pkg.dir)?;
        let at = |rel: String| join(&pkg.dir, &rel).and_then(|p| paths.get(p.as_str()).copied());
        let segs: Vec<&str> = rel.split('/').collect();
        match segs.as_slice() {
            ["build.rs"] | ["src", "main.rs"] | ["src", "bin", _] => this,
            ["src", "bin", d, ..] => at(format!("src/bin/{d}/main.rs")),
            ["tests" | "examples" | "benches", _] => this,
            [top @ ("tests" | "examples" | "benches"), d, ..] => at(format!("{top}/{d}/main.rs")),
            ["src", ..] if self.binary.contains(path) => at("src/main.rs".to_string()),
            ["src", ..] => pkg
                .lib
                .as_deref()
                .and_then(|l| paths.get(l).copied())
                .or_else(|| at("src/main.rs".to_string())),
            // A library whose `[lib] path` is outside `src/`: the files of its folder (fifth
            // audit U8).
            _ => pkg
                .lib
                .as_deref()
                .filter(|l| within(path, dir_of(l)).is_some_and(|r| !r.is_empty()))
                .and_then(|l| paths.get(l).copied()),
        }
    }

    /// The folder the child modules of the file `path` are in: its own folder for a crate root
    /// and a `mod.rs`, else the folder named after it.
    fn module_dir(&self, pkg: Option<&Package>, path: &str, paths: &HashSet<&str>) -> String {
        let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
        let stem = name.strip_suffix(".rs").unwrap_or(name);
        if stem == "mod" || self.root(pkg, path, paths) == Some(path) {
            dir.to_string()
        } else if dir.is_empty() {
            stem.to_string()
        } else {
            format!("{dir}/{stem}")
        }
    }

    /// The file of the module whose child modules are in `dir`: `dir/mod.rs`, `dir.rs`, or the
    /// root of `from`'s crate when that is in `dir`.
    fn module_file<'a>(
        &self,
        pkg: Option<&Package>,
        from: &str,
        dir: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<&'a str> {
        let mod_rs = if dir.is_empty() {
            "mod.rs".to_string()
        } else {
            format!("{dir}/mod.rs")
        };
        paths
            .get(mod_rs.as_str())
            .or_else(|| paths.get(format!("{dir}.rs").as_str()))
            .copied()
            .or_else(|| self.root(pkg, from, paths).filter(|r| dir_of(r) == dir))
    }

    /// The file the module path `spec`, written in `from`, names: the deepest module of the
    /// path that is a file of `paths`, and whether that was its last segment.
    pub(super) fn resolve<'a>(
        &self,
        from: &str,
        spec: &str,
        paths: &HashSet<&'a str>,
    ) -> Option<(&'a str, bool)> {
        let pkg = self.package_of(from);
        let mut segs = spec.split("::");
        let first = segs.next()?;
        let (mut file, mut dir): (&'a str, String) = match first {
            "crate" => {
                let root = self.root(pkg, from, paths)?;
                (root, dir_of(root).to_string())
            }
            "self" => (paths.get(from).copied()?, self.module_dir(pkg, from, paths)),
            "super" => {
                let dir = dir_of(&self.module_dir(pkg, from, paths)).to_string();
                (self.module_file(pkg, from, &dir, paths)?, dir)
            }
            "" => {
                let lib = self.crate_named(pkg, segs.next()?, paths)?;
                (lib, dir_of(lib).to_string())
            }
            name => {
                let mdir = self.module_dir(pkg, from, paths);
                match child(&mdir, name, paths) {
                    Some(c) => (c, join(&mdir, name)?),
                    None => {
                        let lib = self.crate_named(pkg, name, paths)?;
                        (lib, dir_of(lib).to_string())
                    }
                }
            }
        };
        let mut whole = true;
        for seg in segs {
            match seg {
                "self" => {}
                "super" => {
                    dir = dir_of(&dir).to_string();
                    file = self.module_file(pkg, from, &dir, paths)?;
                    whole = true;
                }
                name => {
                    match child(&dir, name, paths) {
                        Some(c) => {
                            file = c;
                            whole = true;
                        }
                        None => whole = false,
                    }
                    dir = join(&dir, name)?;
                }
            }
        }
        Some((file, whole))
    }
}

/// `path` relative to the folder `dir` ("" for the root), when it is inside it or is it.
fn within<'p>(path: &'p str, dir: &str) -> Option<&'p str> {
    if dir.is_empty() {
        return Some(path);
    }
    match path.strip_prefix(dir)? {
        "" => Some(""),
        rest => rest.strip_prefix('/'),
    }
}
