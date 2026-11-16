//! The `compilerOptions.paths` and `baseUrl` of a view's `tsconfig.json` and `jsconfig.json`
//! files, and the specifiers they resolve. See docs/architecture.md#impact.

use crate::git::{Checkout, Reader, SharedReader};
use crate::impact::{dir_of, file_at, normalize_into};
use crate::locate::file_text;
use crate::store::File;
use anyhow::Result;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// `extends` followed at most this many levels.
const MAX_EXTENDS: usize = 5;
/// The config file names, the first one found in a folder applying.
const NAMES: [&str; 2] = ["tsconfig.json", "jsconfig.json"];

/// The configs of a view by the folder that holds them.
#[derive(Debug, Default)]
pub struct Aliases {
    by_dir: HashMap<String, Config>,
}

/// What one config, with what it extends, says about resolving specifiers.
#[derive(Debug, Default)]
pub struct Config {
    /// The folder `baseUrl` names, repo-relative (it may hold `..`).
    base: Option<String>,
    /// The folder of the config that sets `paths`, which its targets are relative to when
    /// there is no `baseUrl`.
    paths_dir: String,
    patterns: Vec<Pattern>,
    /// The exact patterns (no `*`) by key, as indexes into `patterns`.
    exact: HashMap<String, usize>,
}

/// One key of `paths`: the text before its `*`, the text after it (`None`: no `*`, an exact
/// pattern), and its targets in order.
#[derive(Debug)]
struct Pattern {
    prefix: String,
    suffix: Option<String>,
    targets: Vec<String>,
}

/// What one config file gives, before the nearest one is chosen.
#[derive(Default)]
struct Raw {
    base: Option<String>,
    paths: Option<(String, Vec<Pattern>)>,
}

fn is_config(path: &str) -> bool {
    let name = path.rsplit_once('/').map_or(path, |(_, n)| n);
    NAMES.contains(&name)
}

/// `rel` written in the folder `dir`, without resolving `.` or `..`.
fn join(dir: &str, rel: &str) -> String {
    if dir.is_empty() {
        rel.to_string()
    } else {
        format!("{dir}/{rel}")
    }
}

/// `path` with `.`, `..` and empty segments resolved; `None` above the repo root.
fn normalize(path: &str) -> Option<String> {
    let mut out = String::new();
    normalize_into("", path, &mut out).map(|()| out)
}

/// JSON with comments and trailing commas made plain JSON: `//` and `/* */` comments outside
/// strings are dropped, and a `,` before a `}` or `]` too.
fn strip(text: &str) -> String {
    let b = text.trim_start_matches('\u{feff}').as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'"' => {
                let start = i;
                i += 1;
                while i < b.len() && b[i] != b'"' {
                    if b[i] == b'\\' {
                        i += 1;
                    }
                    i += 1;
                }
                i = (i + 1).min(b.len());
                out.extend_from_slice(&b[start..i]);
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'/') => {
                while i < b.len() && b[i] != b'\n' {
                    i += 1;
                }
                continue;
            }
            b'/' if b.get(i + 1) == Some(&b'*') => {
                i += 2;
                while i < b.len() && !(b[i] == b'*' && b.get(i + 1) == Some(&b'/')) {
                    i += 1;
                }
                i = (i + 2).min(b.len());
                out.push(b' ');
                continue;
            }
            b'}' | b']' => {
                if let Some(at) = out.iter().rposition(|c| !c.is_ascii_whitespace())
                    && out[at] == b','
                {
                    out[at] = b' ';
                }
            }
            _ => {}
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8(out).unwrap_or_default()
}

/// The patterns of a `paths` object, in order: keys with at most one `*`, each with its string
/// targets that have at most one `*`.
fn patterns(paths: &serde_json::Map<String, Value>) -> Vec<Pattern> {
    paths
        .iter()
        .filter(|(key, _)| key.matches('*').count() <= 1)
        .map(|(key, targets)| {
            let (prefix, suffix) = match key.split_once('*') {
                Some((p, s)) => (p.to_string(), Some(s.to_string())),
                None => (key.clone(), None),
            };
            let targets = targets
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .filter(|t| t.matches('*').count() <= 1)
                .map(str::to_string)
                .collect();
            Pattern {
                prefix,
                suffix,
                targets,
            }
        })
        .collect()
}

/// Reads and parses config files, each once.
struct Loader<'a> {
    files: &'a [File],
    reader: Reader,
    parsed: HashMap<String, Option<Value>>,
}

impl Loader<'_> {
    /// The config at `path` parsed, or `None` when the view has no such file or it does not
    /// parse as JSON with comments.
    fn json(&mut self, path: &str) -> Option<Value> {
        if let Some(v) = self.parsed.get(path) {
            return v.clone();
        }
        let value = self
            .files
            .binary_search_by(|f| f.path.as_str().cmp(path))
            .ok()
            .and_then(|i| file_text(&self.reader, &self.files[i]).ok().flatten())
            .and_then(|text| serde_json::from_str::<Value>(&strip(&text)).ok())
            .filter(Value::is_object);
        self.parsed.insert(path.to_string(), value.clone());
        value
    }

    /// The config at `path` with what it extends: a parent's `baseUrl` and `paths` apply unless
    /// the child sets its own. `None` when it is absent or does not parse.
    fn load(&mut self, path: &str, depth: usize) -> Option<Raw> {
        let json = self.json(path)?;
        let dir = dir_of(path);
        let mut raw = match json["extends"].as_str() {
            Some(e) if depth < MAX_EXTENDS && (e.starts_with("./") || e.starts_with("../")) => {
                let parent = normalize(&join(dir, e)).and_then(|p| {
                    self.load(&p, depth + 1)
                        .or_else(|| self.load(&format!("{p}.json"), depth + 1))
                });
                parent.unwrap_or_default()
            }
            _ => Raw::default(),
        };
        let options = &json["compilerOptions"];
        if let Some(base) = options["baseUrl"].as_str() {
            raw.base = Some(join(dir, base));
        }
        if let Some(paths) = options["paths"].as_object() {
            raw.paths = Some((dir.to_string(), patterns(paths)));
        }
        Some(raw)
    }

    /// The first config the one at `path` references (`references`, one level, each `path`
    /// relative to its folder: a file, or a folder holding a `tsconfig.json`) that sets `paths`
    /// or `baseUrl`, with what it extends.
    fn referenced(&mut self, path: &str) -> Option<Raw> {
        let json = self.json(path)?;
        let dir = dir_of(path);
        json["references"]
            .as_array()?
            .iter()
            .filter_map(|r| r["path"].as_str())
            .filter_map(|r| normalize(&join(dir, r)))
            .find_map(|r| {
                self.load(&r, 0)
                    .or_else(|| self.load(&join(&r, "tsconfig.json"), 0))
                    .filter(|raw| raw.base.is_some() || raw.paths.is_some())
            })
    }
}

impl Aliases {
    /// The configs among `files` (in path order): per folder, its `tsconfig.json` if it parses,
    /// else its `jsconfig.json`. Reads nothing when there is none.
    pub fn read(checkout: &Checkout, files: &[File]) -> Result<Aliases> {
        let dirs: HashSet<&str> = files
            .iter()
            .filter(|f| is_config(&f.path))
            .map(|f| dir_of(&f.path))
            .collect();
        if dirs.is_empty() {
            return Ok(Aliases::default());
        }
        let mut loader = Loader {
            files,
            reader: SharedReader::open(checkout)?.reader(),
            parsed: HashMap::new(),
        };
        let mut by_dir = HashMap::new();
        for dir in dirs {
            let Some((path, mut raw)) = NAMES.iter().find_map(|n| {
                let path = join(dir, n);
                loader.load(&path, 0).map(|raw| (path, raw))
            }) else {
                continue;
            };
            // A solution-style config (create-vue, Vite) sets nothing and references the
            // configs that do.
            if raw.base.is_none()
                && raw.paths.is_none()
                && let Some(r) = loader.referenced(&path)
            {
                raw = r;
            }
            let (paths_dir, patterns) = raw.paths.unwrap_or_default();
            let exact = patterns
                .iter()
                .enumerate()
                .filter(|(_, p)| p.suffix.is_none())
                .map(|(i, p)| (p.prefix.clone(), i))
                .collect();
            by_dir.insert(
                dir.to_string(),
                Config {
                    base: raw.base,
                    paths_dir,
                    patterns,
                    exact,
                },
            );
        }
        // Configs that change nothing need not be looked up at all.
        if by_dir
            .values()
            .all(|c| c.base.is_none() && c.patterns.is_empty())
        {
            by_dir.clear();
        }
        Ok(Aliases { by_dir })
    }

    /// Whether no config sets `paths` or `baseUrl`.
    pub fn is_empty(&self) -> bool {
        self.by_dir.is_empty()
    }

    /// The config that applies to the file at `path`: the one in its folder, else in the
    /// nearest folder above it that has one.
    pub fn nearest(&self, path: &str) -> Option<&Config> {
        let mut dir = path;
        loop {
            dir = match dir.rsplit_once('/') {
                Some((d, _)) => d,
                None if dir.is_empty() => return None,
                None => "",
            };
            if let Some(c) = self.by_dir.get(dir) {
                return Some(c);
            }
        }
    }
}

impl Config {
    /// The pattern matching `spec` and what its `*` stands for: an exact pattern first, else
    /// the one with the longest prefix (the first of equal ones), as TypeScript chooses.
    fn matching<'s>(&self, spec: &'s str) -> Option<(&Pattern, Option<&'s str>)> {
        if let Some(&i) = self.exact.get(spec) {
            return Some((&self.patterns[i], None));
        }
        let mut best: Option<(&Pattern, &str)> = None;
        for p in &self.patterns {
            let Some(suffix) = &p.suffix else { continue };
            if spec.len() >= p.prefix.len() + suffix.len()
                && spec.starts_with(p.prefix.as_str())
                && spec.ends_with(suffix.as_str())
                && best.is_none_or(|(b, _)| p.prefix.len() > b.prefix.len())
            {
                best = Some((p, &spec[p.prefix.len()..spec.len() - suffix.len()]));
            }
        }
        best.map(|(p, star)| (p, Some(star)))
    }

    /// The file of `paths` a non-relative specifier names through this config: each target of
    /// the matching pattern in order, under `baseUrl` or else the folder of the config that set
    /// `paths`, and nothing more when none gives a file (as TypeScript stops there); when no
    /// pattern matches and there is a `baseUrl`, the specifier under it. Each candidate is tried
    /// as a relative specifier is (extensions, a folder's index). `None` for a relative
    /// specifier.
    pub fn resolve<'a>(
        &self,
        spec: &str,
        paths: &HashSet<&'a str>,
        buf: &mut String,
    ) -> Option<&'a str> {
        if spec.starts_with("./") || spec.starts_with("../") || spec == "." || spec == ".." {
            return None;
        }
        if let Some((p, star)) = self.matching(spec) {
            let root = self.base.as_deref().unwrap_or(&self.paths_dir);
            for target in &p.targets {
                let target = match star {
                    Some(s) => target.replacen('*', s, 1),
                    None => target.clone(),
                };
                if let Some(hit) = file_at("", &join(root, &target), paths, buf) {
                    return Some(hit);
                }
            }
            return None;
        }
        let base = self.base.as_deref()?;
        file_at("", &join(base, spec), paths, buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strip_drops_comments_and_trailing_commas() {
        let text = "\u{feff}{\n  // a comment\n  \"a\": \"x // not a comment\", /* block */\n  \"b\": [1, 2,],\n  \"c\": \"\\\"/*\",\n}\n";
        let v: Value = serde_json::from_str(&strip(text)).unwrap();
        assert_eq!(v["a"], "x // not a comment");
        assert_eq!(v["b"], serde_json::json!([1, 2]));
        assert_eq!(v["c"], "\"/*");
    }

    #[test]
    fn normalize_stops_at_the_root() {
        assert_eq!(normalize("a/./b/../c").as_deref(), Some("a/c"));
        assert_eq!(normalize("a/../.."), None);
    }
}
