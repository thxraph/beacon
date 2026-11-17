//! PHP: a specifier is a fully qualified name as the indexer resolved it against the file's
//! namespace and `use` statements (`App\Models\User`, `function App\f`, `const App\X`, with
//! `|name` for the global fallback of an unqualified function or constant), or a literal
//! include path. A class-like resolves through the Composer PSR-4 and PSR-0 maps of the view's
//! `composer.json` files, else, like a function or a constant, to the file that declares it
//! (the files' declarations, read from their `uses` rows). Nothing under `vendor/` is an
//! answer. See decision 0041.

use crate::git::{Checkout, SharedReader};
use crate::impact::{dir_of, normalize_into};
use crate::index::uses::Row;
use crate::locate::{file_text, worktree};
use crate::store::{File, Store};
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// One folder of a Composer autoload prefix.
struct Prefix {
    /// The namespace prefix as written, without a leading `\` (`App\`; `""` matches any name).
    prefix: String,
    /// The folder, repo-relative, `""` at the root.
    dir: String,
    /// PSR-0: the prefix stays in the path and `_` in the class name is a folder.
    psr0: bool,
}

/// What resolution reads from the view: the autoload prefixes and the declared names.
#[derive(Default)]
pub(super) struct Autoload {
    /// Longest prefix first, as Composer tries them.
    prefixes: Vec<Prefix>,
    /// Each declared name (`App\X`, `function App\f`, `const App\C`) to the first file, by
    /// path, that declares it.
    declared: HashMap<String, String>,
}

/// Whether `path` is inside a `vendor/` folder: never an answer.
fn vendored(path: &str) -> bool {
    path.starts_with("vendor/") || path.contains("/vendor/")
}

/// `dir/rel`, or `rel` at the root.
fn under(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_string()
    } else {
        format!("{dir}/{rel}")
    }
}

impl Autoload {
    /// The PSR-4 and PSR-0 prefixes (`autoload` and `autoload-dev`) of every `composer.json`
    /// of the view outside `vendor/`, and the names the view's PHP files declare. Nothing is
    /// read when there is no `.php` path.
    pub(super) fn read(
        store: &Store,
        checkout: &Checkout,
        files: &[File],
        paths: &HashSet<&str>,
    ) -> Result<Autoload> {
        let mut out = Autoload::default();
        if !paths.iter().any(|p| p.ends_with(".php")) {
            return Ok(out);
        }
        let manifests: Vec<&File> = files
            .iter()
            .filter(|f| f.path == "composer.json" || f.path.ends_with("/composer.json"))
            .filter(|f| !vendored(&f.path))
            .collect();
        if !manifests.is_empty() {
            let reader = SharedReader::open(checkout)?.reader();
            for f in manifests {
                let Some(text) = file_text(&reader, f)? else {
                    continue;
                };
                let Ok(json) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                out.prefixes_of(&json, dir_of(&f.path));
            }
            out.prefixes
                .sort_by_key(|p| std::cmp::Reverse(p.prefix.len()));
        }
        // The view's PHP files outside `vendor/` by content, each list in path order.
        let mut by_blob: HashMap<i64, Vec<&str>> = HashMap::new();
        for f in files.iter().filter(|f| f.path.ends_with(".php")) {
            if !vendored(&f.path) {
                by_blob.entry(f.blob_id).or_default().push(&f.path);
            }
        }
        let mut stmt = store.conn.prepare_cached(
            "SELECT u.blob_id, u.data FROM uses u WHERE u.blob_id IN (SELECT b.id FROM view v
                 JOIN blob b ON b.hash = v.hash WHERE v.worktree_id = ?1 AND b.lang = 'php')",
        )?;
        let rows = stmt.query_map([worktree(store, checkout)?], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        for row in rows {
            let (blob, data) = row?;
            let Some(&first) = by_blob.get(&blob).and_then(|p| p.first()) else {
                continue;
            };
            let Ok(row) = Row::decode(&data) else {
                continue;
            };
            for e in row.exports.iter().filter(|e| e.spec.is_none()) {
                // The first file by path that declares it.
                out.declared
                    .entry(row.str(e.name).to_string())
                    .and_modify(|p| {
                        if first < p.as_str() {
                            *p = first.to_string();
                        }
                    })
                    .or_insert_with(|| first.to_string());
            }
        }
        Ok(out)
    }

    /// The prefixes of one `composer.json` in the folder `dir`.
    fn prefixes_of(&mut self, json: &Value, dir: &str) {
        for section in ["autoload", "autoload-dev"] {
            for (key, psr0) in [("psr-4", false), ("psr-0", true)] {
                let Some(map) = json
                    .get(section)
                    .and_then(|s| s.get(key))
                    .and_then(Value::as_object)
                else {
                    continue;
                };
                for (prefix, folders) in map {
                    let folders: Vec<&str> = match folders {
                        Value::String(s) => vec![s.as_str()],
                        Value::Array(a) => a.iter().filter_map(Value::as_str).collect(),
                        _ => Vec::new(),
                    };
                    for folder in folders {
                        let mut joined = String::new();
                        if normalize_into(dir, folder, &mut joined).is_none() {
                            continue;
                        }
                        self.prefixes.push(Prefix {
                            prefix: prefix.trim_start_matches('\\').to_string(),
                            dir: joined,
                            psr0,
                        });
                    }
                }
            }
        }
    }

    /// The file of `paths` the class-like `fqn` is in by the autoload prefixes.
    fn autoloaded<'a>(&self, fqn: &str, paths: &HashSet<&'a str>) -> Option<&'a str> {
        self.prefixes.iter().find_map(|p| {
            let rel = if p.psr0 {
                if !fqn.starts_with(&p.prefix) {
                    return None;
                }
                let (ns, class) = fqn.rsplit_once('\\').unwrap_or(("", fqn));
                let class = class.replace('_', "/");
                if ns.is_empty() {
                    format!("{class}.php")
                } else {
                    format!("{}/{class}.php", ns.replace('\\', "/"))
                }
            } else {
                format!("{}.php", fqn.strip_prefix(&p.prefix)?.replace('\\', "/"))
            };
            paths
                .get(under(&p.dir, &rel).as_str())
                .copied()
                .filter(|f| !vendored(f))
        })
    }

    /// The file of `paths` that declares `name` (a specifier without fallback).
    fn declaring<'a>(&self, name: &str, paths: &HashSet<&'a str>) -> Option<&'a str> {
        paths.get(self.declared.get(name)?.as_str()).copied()
    }

    /// The file the specifier `spec`, written in `from`, names: an include path from the
    /// file's folder, else from the repo root (`whole`); a class-like through the autoload
    /// prefixes, else its declaration; a function or a constant through its declaration, in
    /// its namespace and then, for `|name`, in the global one.
    pub(super) fn resolve<'a>(
        &self,
        from: &str,
        spec: &str,
        paths: &HashSet<&'a str>,
        buf: &mut String,
    ) -> Option<(&'a str, bool)> {
        if spec.contains('/') || spec.contains('.') {
            let found = [dir_of(from), ""].into_iter().find_map(|dir| {
                normalize_into(dir, spec, buf)?;
                paths.get(buf.as_str()).copied()
            })?;
            return (!vendored(found)).then_some((found, true));
        }
        let found = match spec.split_once(' ') {
            Some((kind, names)) => names
                .split('|')
                .find_map(|n| self.declaring(&format!("{kind} {n}"), paths)),
            None => self
                .autoloaded(spec, paths)
                .or_else(|| self.declaring(spec, paths)),
        }?;
        Some((found, false))
    }
}
