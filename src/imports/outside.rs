//! Outside packages (decision 0080): which import specifiers that resolve to no file of the view
//! name a package the repo declares. Rust: the first `::` segment is a key of the nearest
//! `Cargo.toml`'s `[dependencies]`, `[dev-dependencies]`, `[build-dependencies]` (also under
//! `[target.*]`) or `[workspace.dependencies]`, `-` read as `_`. TypeScript and JavaScript: the
//! first segment (two for `@scope/…`) is a key of the nearest `package.json`'s `dependencies`,
//! `devDependencies`, `peerDependencies` or `optionalDependencies`. Python: the first dotted
//! segment is in neither the standard library nor the repo's top-level folders and `.py` files.
//! PHP: none (a namespace cannot be tied to a Composer package without the vendor folder).
//! Anything else unresolved (path aliases, the repo's own modules, primitives) is no package.

use super::Imports;
use crate::git::{Checkout, SharedReader};
use crate::impact::dir_of;
use crate::locate::file_text;
use crate::store::File;
use anyhow::Result;
use std::collections::{HashMap, HashSet};

/// The dependencies the view's manifests declare, per manifest folder ("" at the root), and the
/// repo's top-level names for Python.
#[derive(Default)]
pub(crate) struct Outside {
    cargo: HashMap<String, HashSet<String>>,
    npm: HashMap<String, HashSet<String>>,
    top: HashSet<String>,
}

impl Outside {
    /// Reads the view's `Cargo.toml` files when it has Rust files, its `package.json` files when
    /// it has TypeScript or JavaScript files, and the top-level names of `paths` when it has
    /// Python files. A manifest `never` matches (the profile's `never_index`) is never opened, so
    /// it declares nothing.
    pub(crate) fn read(
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
        never: &dyn Fn(&str) -> bool,
    ) -> Result<Self> {
        let mut out = Outside::default();
        let has = |lang: Imports| files.iter().any(|f| super::of(&f.path) == Some(lang));
        let (rust, ts) = (has(Imports::Rust), has(Imports::TypeScript));
        let manifests: Vec<&File> = files
            .iter()
            .filter(|f| {
                let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                ((rust && name == "Cargo.toml") || (ts && name == "package.json"))
                    && !never(&f.path)
            })
            .collect();
        if !manifests.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            for f in manifests {
                let Some(text) = file_text(&reader, f)? else {
                    continue;
                };
                let dir = dir_of(&f.path).to_string();
                if f.path.ends_with("Cargo.toml") {
                    if let Ok(table) = text.parse::<toml::Table>() {
                        out.cargo.insert(dir, cargo_deps(&table));
                    }
                } else if let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) {
                    out.npm.insert(dir, npm_deps(&json));
                }
            }
        }
        if has(Imports::Python) {
            for p in paths {
                match p.split_once('/') {
                    Some((top, _)) => out.top.insert(top.to_string()),
                    None => match p.strip_suffix(".py").or_else(|| p.strip_suffix(".pyi")) {
                        Some(stem) => out.top.insert(stem.to_string()),
                        None => false,
                    },
                };
            }
        }
        Ok(out)
    }

    /// The outside package `spec`, written in the file `from`, names, if any.
    pub(crate) fn package<'s>(&self, from: &str, spec: &'s str) -> Option<&'s str> {
        match super::of(from)? {
            Imports::Rust => {
                let first = spec.trim_start_matches("::").split("::").next()?;
                nearest(&self.cargo, from)
                    .is_some_and(|deps| deps.contains(first))
                    .then_some(first)
            }
            Imports::TypeScript => {
                let name = npm_name(spec)?;
                nearest(&self.npm, from)
                    .is_some_and(|deps| deps.contains(name))
                    .then_some(name)
            }
            Imports::Python => {
                let spec = spec.strip_prefix(super::PYTHON_STATEMENT).unwrap_or(spec);
                let first = spec.split('.').next()?;
                let outside = !first.is_empty()
                    && !first.starts_with('_')
                    && super::python::STDLIB.binary_search(&first).is_err()
                    && !self.top.contains(first);
                outside.then_some(first)
            }
            Imports::Php => None,
        }
    }
}

/// The dependencies of the manifest in the nearest folder at or above the file `from`.
fn nearest<'m>(
    by_dir: &'m HashMap<String, HashSet<String>>,
    from: &str,
) -> Option<&'m HashSet<String>> {
    let mut dir = dir_of(from);
    loop {
        if let Some(deps) = by_dir.get(dir) {
            return Some(deps);
        }
        if dir.is_empty() {
            return None;
        }
        dir = dir_of(dir);
    }
}

/// The dependency names of a `Cargo.toml`, `-` written `_`.
fn cargo_deps(table: &toml::Table) -> HashSet<String> {
    const KINDS: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];
    let mut tables: Vec<&toml::Table> = KINDS
        .iter()
        .filter_map(|k| table.get(*k)?.as_table())
        .collect();
    if let Some(targets) = table.get("target").and_then(|t| t.as_table()) {
        for target in targets.values().filter_map(|t| t.as_table()) {
            tables.extend(KINDS.iter().filter_map(|k| target.get(*k)?.as_table()));
        }
    }
    if let Some(deps) = table
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.as_table())
    {
        tables.push(deps);
    }
    tables
        .into_iter()
        .flat_map(|t| t.keys())
        .map(|k| k.replace('-', "_"))
        .collect()
}

/// The dependency names of a `package.json`.
fn npm_deps(json: &serde_json::Value) -> HashSet<String> {
    [
        "dependencies",
        "devDependencies",
        "peerDependencies",
        "optionalDependencies",
    ]
    .iter()
    .filter_map(|k| json[*k].as_object())
    .flat_map(|o| o.keys().cloned())
    .collect()
}

/// The package a bare specifier names: its first segment, two for `@scope/name`; none for a
/// relative or absolute path.
fn npm_name(spec: &str) -> Option<&str> {
    if spec.starts_with('.') || spec.starts_with('/') || spec.is_empty() {
        return None;
    }
    let end = if spec.starts_with('@') {
        let first = spec.find('/')?;
        spec[first + 1..]
            .find('/')
            .map_or(spec.len(), |at| first + 1 + at)
    } else {
        spec.find('/').unwrap_or(spec.len())
    };
    Some(&spec[..end])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn deps(names: &[&str]) -> HashSet<String> {
        names.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_package_is_a_declared_dependency() {
        let table: toml::Table = "[dependencies]\nfast-json = \"1\"\n[dev-dependencies]\nscratchdir = \"0\"\n\
             [build-dependencies]\nbuildkit = \"1\"\n[target.'cfg(windows)'.dependencies]\nwinsys = \"0\"\n\
             [workspace.dependencies]\nshared = \"1\"\n"
            .parse()
            .unwrap();
        let mut o = Outside::default();
        o.cargo.insert(String::new(), cargo_deps(&table));
        o.npm.insert("web".into(), deps(&["viewlib", "@scope/ui"]));
        o.top = deps(&["app", "tools"]);
        let rust = |spec| o.package("src/a.rs", spec);
        assert_eq!(rust("fast_json::Value"), Some("fast_json"));
        assert_eq!(rust("::fast_json::to_string"), Some("fast_json"));
        for spec in ["scratchdir", "buildkit::Build", "winsys::um", "shared::x"] {
            assert!(rust(spec).is_some(), "{spec}");
        }
        // Not declared: the standard library, primitives, the crate's own modules and name.
        for spec in [
            "std::fs",
            "fs::read",
            "u32::MAX",
            "store::files",
            "crate::a",
            "shop::x",
        ] {
            assert_eq!(rust(spec), None, "{spec}");
        }
        let ts = |spec| o.package("web/src/a.ts", spec);
        assert_eq!(ts("viewlib/jsx-runtime"), Some("viewlib"));
        assert_eq!(ts("@scope/ui/button"), Some("@scope/ui"));
        for spec in ["./x", "@/x", "utilkit", "node:fs", "/abs"] {
            assert_eq!(ts(spec), None, "{spec}");
        }
        // No package.json at or above the file: nothing declared.
        assert_eq!(o.package("other/a.ts", "viewlib"), None);
        let py = |spec| o.package("app/main.py", spec);
        assert_eq!(py("confparse"), Some("confparse"));
        assert_eq!(py("import numlib.linalg"), Some("numlib"));
        for spec in [
            "os.path",
            "__future__",
            ".models",
            "app.core",
            "tools",
            "_private",
        ] {
            assert_eq!(py(spec), None, "{spec}");
        }
        assert_eq!(o.package("src/A.php", "Vendor\\Lib"), None);
    }
}
