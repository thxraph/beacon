//! Modules worked out from a worktree's effective view by the profile's adapter: `directory`,
//! `manifest` or `workspaces`. See docs/profile.md.

use crate::git::{Checkout, Reader, SharedReader};
use crate::locate::file_text;
use crate::profile::{Adapter, Loaded, glob};
use crate::store::File;
use anyhow::Result;
use globset::GlobSetBuilder;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// Longest summary kept, in characters.
const SUMMARY_CHARS: usize = 160;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Module {
    pub name: String,
    pub kind: Option<String>,
    pub summary: Option<String>,
    pub requires: Vec<String>,
    pub uses: Vec<String>,
    /// Member prefixes: a folder ends with `/`; a single file is its own path.
    pub members: Vec<String>,
}

impl Module {
    /// The length of the member prefix holding the path, if any.
    fn holds(&self, path: &str) -> Option<usize> {
        self.members
            .iter()
            .filter(|m| {
                if m.ends_with('/') {
                    path.starts_with(m.as_str())
                } else {
                    path == m.as_str()
                }
            })
            .map(String::len)
            .max()
    }
}

/// The module with the longest member prefix holding the path.
pub fn module_of<'a>(modules: &'a [Module], path: &str) -> Option<&'a Module> {
    modules
        .iter()
        .filter_map(|m| m.holds(path).map(|n| (n, m)))
        .max_by_key(|(n, _)| *n)
        .map(|(_, m)| m)
}

/// `name` read as a repo-relative folder path: `\` as `/`, without a leading `./` or `/` and a
/// trailing `/`; `None` when nothing is left.
pub fn folder(name: &str) -> Option<String> {
    let path = name.trim().replace('\\', "/");
    let path = path.strip_prefix("./").unwrap_or(&path);
    let path = path.trim_matches('/');
    (!path.is_empty() && path != ".").then(|| path.to_string())
}

/// Whether `path` is a file under the folder `dir` (as [`folder`] gives it).
pub fn under(path: &str, dir: &str) -> bool {
    path.strip_prefix(dir)
        .is_some_and(|rest| rest.starts_with('/'))
}

/// The module with `dir` (as [`folder`] gives it) among its member folders.
pub fn with_folder<'a>(modules: &'a [Module], dir: &str) -> Option<&'a Module> {
    modules
        .iter()
        .find(|m| m.members.iter().any(|p| p.strip_suffix('/') == Some(dir)))
}

/// The module whose name is closest to `name`, if one is (decision 0045). Names are compared
/// ignoring case with `-` and `_` the same and `\` read as `/`. First the modules whose whole
/// name equals it; else those where the last `/` segment of either equals the other or its
/// last segment (`web` and `apps/web` match `web` and `@shop/web`). The rank that finds
/// modules must find exactly one.
pub fn close<'a>(modules: &'a [Module], name: &str) -> Option<&'a Module> {
    let forms = |s: &str| {
        let whole = s.trim().replace('\\', "/");
        let whole = whole.trim_matches('/').to_lowercase().replace('_', "-");
        let last = whole.rsplit('/').next().unwrap_or_default().to_string();
        [whole, last]
    };
    let want = forms(name);
    let one = |found: Vec<&'a Module>| match found.as_slice() {
        [m] => Some(Some(*m)),
        [] => None,
        _ => Some(None),
    };
    let whole: Vec<&Module> = modules
        .iter()
        .filter(|m| !want[0].is_empty() && forms(&m.name)[0] == want[0])
        .collect();
    if let Some(found) = one(whole) {
        return found;
    }
    let near: Vec<&Module> = modules
        .iter()
        .filter(|m| {
            forms(&m.name)
                .iter()
                .any(|f| !f.is_empty() && want.contains(f))
        })
        .collect();
    one(near).flatten()
}

/// For each path, the index of the module `module_of` gives it, worked out once for a whole
/// view: scanning every member per file is too slow when test patterns add thousands of
/// single-file members.
pub fn owners<'a>(
    modules: &[Module],
    paths: impl Iterator<Item = &'a str>,
) -> HashMap<String, Option<usize>> {
    let mut exact: HashMap<&str, usize> = HashMap::new();
    let mut dirs: Vec<(&str, usize)> = Vec::new();
    for (i, m) in modules.iter().enumerate() {
        for member in &m.members {
            if member.ends_with('/') {
                dirs.push((member, i));
            } else {
                exact.insert(member, i);
            }
        }
    }
    paths
        .map(|p| {
            // A single-file member is the whole path, so no folder prefix is longer.
            let owner = exact.get(p).copied().or_else(|| {
                dirs.iter()
                    .filter(|(d, _)| p.starts_with(d))
                    .max_by_key(|(d, _)| d.len())
                    .map(|(_, i)| *i)
            });
            (p.to_string(), owner)
        })
        .collect()
}

/// The modules of a worktree, sorted by name; none without a profile or an adapter. Files the
/// profile never indexes are not looked at.
pub fn compute(
    profile: Option<&Loaded>,
    checkout: &Checkout,
    files: &[File],
) -> Result<Vec<Module>> {
    let Some(loaded) = profile else {
        return Ok(Vec::new());
    };
    let Some(adapter) = loaded.profile.modules.adapter else {
        return Ok(Vec::new());
    };
    let mut view = View {
        files: files
            .iter()
            .filter(|f| !loaded.never_indexed(&f.path))
            .map(|f| (f.path.as_str(), f))
            .collect(),
        reader: None,
        checkout,
    };
    let m = &loaded.profile.modules;
    let modules = match adapter {
        Adapter::Directory => directories(&view, &m.roots, &m.tests)?,
        Adapter::Manifest => {
            let mut modules = directories(&view, &m.roots, &m.tests)?;
            let manifest = m.manifest.as_deref().unwrap_or(MANIFEST);
            for module in &mut modules {
                manifests(&mut view, module, manifest)?;
            }
            modules
        }
        Adapter::Workspaces => workspaces(&mut view)?,
    };
    Ok(modules)
}

/// The effective files by path, and a reader opened on first use.
struct View<'a> {
    files: BTreeMap<&'a str, &'a File>,
    reader: Option<Reader>,
    checkout: &'a Checkout,
}

impl View<'_> {
    /// The file's text, or `None` when it is not in the view or changed since the last refresh.
    fn text(&mut self, path: &str) -> Result<Option<String>> {
        let Some(f) = self.files.get(path).copied() else {
            return Ok(None);
        };
        if self.reader.is_none() {
            self.reader = Some(SharedReader::open(self.checkout)?.reader());
        }
        file_text(self.reader.as_ref().expect("opened above"), f)
    }

    /// Every folder that holds a file, as `a/b` without a trailing `/`.
    fn dirs(&self) -> BTreeSet<&str> {
        let mut dirs = BTreeSet::new();
        for path in self.files.keys() {
            let mut end = 0;
            while let Some(i) = path[end..].find('/') {
                end += i;
                dirs.insert(&path[..end]);
                end += 1;
            }
        }
        dirs
    }
}

/// Every folder matching a root glob joins the module named after its last segment; test
/// patterns, with `{module}` replaced, add the files they match.
fn directories(view: &View, roots: &[String], tests: &[String]) -> Result<Vec<Module>> {
    let mut set = GlobSetBuilder::new();
    for r in roots {
        set.add(glob(r)?);
    }
    let set = set.build()?;
    let mut by_name: BTreeMap<String, Module> = BTreeMap::new();
    for dir in view.dirs() {
        if !set.is_match(dir) {
            continue;
        }
        let name = dir.rsplit('/').next().unwrap_or(dir).to_string();
        let m = by_name.entry(name.clone()).or_insert_with(|| Module {
            name,
            ..Module::default()
        });
        m.members.push(format!("{dir}/"));
    }
    let mut set = GlobSetBuilder::new();
    let mut owners = Vec::new();
    for name in by_name.keys() {
        for t in tests {
            set.add(glob(&t.replace("{module}", name))?);
            owners.push(name.clone());
        }
    }
    let set = set.build()?;
    for path in view.files.keys() {
        for i in set.matches(path) {
            let m = by_name.get_mut(&owners[i]).expect("a module per pattern");
            if !m.members.iter().any(|x| x == path) {
                m.members.push(path.to_string());
            }
        }
    }
    Ok(by_name.into_values().collect())
}

/// Kind, needs and summary from the manifest file in each member folder; the summary falls
/// back to `index.ts` in that folder.
fn manifests(view: &mut View, module: &mut Module, manifest: &str) -> Result<()> {
    let dirs: Vec<String> = module
        .members
        .iter()
        .filter(|m| m.ends_with('/'))
        .cloned()
        .collect();
    for dir in dirs {
        let path = format!("{dir}{manifest}");
        if let Some(text) = view.text(&path)? {
            let found = read_manifest(&path, &text);
            if module.kind.is_none() {
                module.kind = found.kind;
            }
            add_names(&mut module.requires, found.requires);
            add_names(&mut module.uses, found.uses);
            if module.summary.is_none() {
                module.summary = summary(&text);
            }
        }
        if module.summary.is_none()
            && let Some(text) = view.text(&format!("{dir}index.ts"))?
        {
            module.summary = summary(&text);
        }
    }
    Ok(())
}

fn add_names(to: &mut Vec<String>, names: Vec<String>) {
    for n in names {
        if !to.contains(&n) {
            to.push(n);
        }
    }
}

/// What a manifest file declares.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Manifest {
    pub kind: Option<String>,
    pub requires: Vec<String>,
    pub uses: Vec<String>,
    /// Names of the slots it declares.
    pub slots: Vec<String>,
}

/// Reads the object literal of the file's `export default` statement, given directly or as the
/// argument of a call, with the TypeScript grammar (TSX for other extensions). `kind` must be
/// a string literal; `requires` and `uses` arrays of string literals or of object literals with
/// a string `module`; `slots` an array of calls whose first argument is an object literal
/// with a string `name`. Anything else is ignored.
pub fn read_manifest(path: &str, text: &str) -> Manifest {
    let mut out = Manifest::default();
    let src = text.as_bytes();
    let Some(tree) = parse_ts(path, text) else {
        return out;
    };
    let root = tree.root_node();
    let mut cursor = root.walk();
    let Some(value) = root
        .named_children(&mut cursor)
        .filter(|n| n.kind() == "export_statement")
        .find_map(|n| n.child_by_field_name("value"))
    else {
        return out;
    };
    let object = match value.kind() {
        "object" => Some(value),
        "call_expression" => value
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
            .filter(|a| a.kind() == "object"),
        _ => None,
    };
    let Some(object) = object else {
        return out;
    };
    let mut cursor = object.walk();
    for pair in object.named_children(&mut cursor) {
        if pair.kind() != "pair" {
            continue;
        }
        let (Some(key), Some(value)) = (
            pair.child_by_field_name("key")
                .and_then(|k| key_name(k, src)),
            pair.child_by_field_name("value"),
        ) else {
            continue;
        };
        match key.as_str() {
            "kind" => out.kind = string(value, src),
            "requires" => out.requires = names(value, src),
            "uses" => out.uses = names(value, src),
            "slots" => out.slots = slots(value, src),
            _ => {}
        }
    }
    out
}

fn key_name(key: tree_sitter::Node, src: &[u8]) -> Option<String> {
    match key.kind() {
        "property_identifier" => Some(String::from_utf8_lossy(&src[key.byte_range()]).into()),
        _ => string(key, src),
    }
}

/// The manifest file name of the `manifest` adapter when the profile gives none.
pub const MANIFEST: &str = "manifest.ts";

/// `text` parsed with the TypeScript grammar for `.ts`, `.mts` and `.cts` files and with the
/// TSX grammar for any other.
pub fn parse_ts(path: &str, text: &str) -> Option<tree_sitter::Tree> {
    let ts = [".ts", ".mts", ".cts"].iter().any(|e| path.ends_with(e));
    let language: tree_sitter::Language = if ts {
        tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
    } else {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    };
    let mut parser = tree_sitter::Parser::new();
    parser
        .set_language(&language)
        .expect("grammar matches the tree-sitter version");
    parser.parse(text.as_bytes(), None)
}

/// A string literal's content.
pub fn string(node: tree_sitter::Node, src: &[u8]) -> Option<String> {
    if node.kind() != "string" {
        return None;
    }
    let text = String::from_utf8_lossy(&src[node.byte_range()]);
    // By character: a string without its closing quote can end inside a multi-byte character.
    let mut chars = text.chars();
    (chars.next().is_some() && chars.next_back().is_some()).then(|| chars.as_str().to_string())
}

/// Module names from an array of strings or of objects with a string `module`.
fn names(array: tree_sitter::Node, src: &[u8]) -> Vec<String> {
    if array.kind() != "array" {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = array.walk();
    for el in array.named_children(&mut cursor) {
        let name = match el.kind() {
            "string" => string(el, src),
            "object" => {
                let mut c = el.walk();
                el.named_children(&mut c)
                    .filter(|p| p.kind() == "pair")
                    .find(|p| {
                        p.child_by_field_name("key")
                            .and_then(|k| key_name(k, src))
                            .is_some_and(|k| k == "module")
                    })
                    .and_then(|p| p.child_by_field_name("value"))
                    .and_then(|v| string(v, src))
            }
            _ => None,
        };
        if let Some(n) = name
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// The string `name` of each call's first argument, for an array of calls.
fn slots(array: tree_sitter::Node, src: &[u8]) -> Vec<String> {
    if array.kind() != "array" {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut cursor = array.walk();
    for call in array.named_children(&mut cursor) {
        let Some(object) = call
            .child_by_field_name("arguments")
            .filter(|_| call.kind() == "call_expression")
            .and_then(|a| a.named_child(0))
            .filter(|a| a.kind() == "object")
        else {
            continue;
        };
        let mut c = object.walk();
        let name = object
            .named_children(&mut c)
            .filter(|p| p.kind() == "pair")
            .find(|p| {
                p.child_by_field_name("key")
                    .and_then(|k| key_name(k, src))
                    .is_some_and(|k| k == "name")
            })
            .and_then(|p| p.child_by_field_name("value"))
            .and_then(|v| string(v, src));
        if let Some(n) = name
            && !out.contains(&n)
        {
            out.push(n);
        }
    }
    out
}

/// The first sentence of the file's leading block comment, markers stripped, at most 160
/// characters. Line comments before it are skipped; anything else before it means none.
pub fn summary(text: &str) -> Option<String> {
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    while rest.starts_with("//") {
        rest = rest.split_once('\n').map_or("", |(_, r)| r).trim_start();
    }
    let body = rest.strip_prefix("/*")?;
    let body = &body[..body.find("*/")?];
    let words: Vec<&str> = body
        .lines()
        .map(|l| l.trim().trim_start_matches('*'))
        .flat_map(str::split_whitespace)
        .collect();
    let joined = words.join(" ");
    let sentence = match joined.char_indices().find(|&(i, c)| {
        matches!(c, '.' | '!' | '?')
            && joined[i + 1..]
                .chars()
                .next()
                .is_none_or(char::is_whitespace)
    }) {
        Some((i, c)) => &joined[..i + c.len_utf8()],
        None => &joined,
    };
    let sentence: String = sentence.chars().take(SUMMARY_CHARS).collect();
    (!sentence.is_empty()).then_some(sentence)
}

/// The workspace packages of a view as `(name, folder)`, folder without a trailing `/`; empty
/// when the root has neither `pnpm-workspace.yaml` nor a `package.json` with `workspaces`.
pub fn workspace_packages(checkout: &Checkout, files: &[File]) -> Result<Vec<(String, String)>> {
    let mut view = View {
        files: files.iter().map(|f| (f.path.as_str(), f)).collect(),
        reader: None,
        checkout,
    };
    Ok(packages(&mut view)?
        .into_iter()
        .map(|(dir, json)| (json["name"].as_str().unwrap_or_default().to_string(), dir))
        .collect())
}

/// Packages from `pnpm-workspace.yaml`, or else from the root `package.json`'s `workspaces`.
fn workspaces(view: &mut View) -> Result<Vec<Module>> {
    let packages = packages(view)?;
    let names: HashSet<String> = packages
        .iter()
        .map(|(_, j)| j["name"].as_str().unwrap_or_default().to_string())
        .collect();
    let mut by_name: BTreeMap<String, Module> = BTreeMap::new();
    for (dir, json) in packages {
        let name = json["name"].as_str().unwrap_or_default().to_string();
        let deps = |keys: &[&str]| -> Vec<String> {
            let mut out: BTreeSet<String> = BTreeSet::new();
            for k in keys {
                if let Some(obj) = json[*k].as_object() {
                    out.extend(
                        obj.keys()
                            .filter(|d| **d != name && names.contains(*d))
                            .cloned(),
                    );
                }
            }
            out.into_iter().collect()
        };
        let m = by_name.entry(name.clone()).or_insert_with(|| Module {
            name: name.clone(),
            summary: json["description"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(str::to_string),
            requires: deps(&["dependencies"]),
            uses: deps(&["devDependencies", "peerDependencies"]),
            ..Module::default()
        });
        m.members.push(format!("{dir}/"));
    }
    Ok(by_name.into_values().collect())
}

/// The workspace folders holding a `package.json` with a `name`, with that parsed file.
fn packages(view: &mut View) -> Result<Vec<(String, serde_json::Value)>> {
    let patterns = match view.text("pnpm-workspace.yaml")? {
        Some(yaml) => pnpm_packages(&yaml),
        None => match view.text("package.json")? {
            Some(json) => npm_workspaces(&json),
            None => Vec::new(),
        },
    };
    let (mut take, mut drop) = (GlobSetBuilder::new(), GlobSetBuilder::new());
    for p in &patterns {
        match p.strip_prefix('!') {
            Some(neg) => drop.add(glob(neg.trim_end_matches('/'))?),
            None => take.add(glob(p.trim_end_matches('/'))?),
        };
    }
    let (take, drop) = (take.build()?, drop.build()?);
    let dirs: Vec<String> = view
        .dirs()
        .into_iter()
        .filter(|d| take.is_match(d) && !drop.is_match(d))
        .map(str::to_string)
        .collect();
    let mut packages: Vec<(String, serde_json::Value)> = Vec::new();
    for dir in dirs {
        let Some(text) = view.text(&format!("{dir}/package.json"))? else {
            continue;
        };
        let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
            continue;
        };
        if json["name"].is_string() {
            packages.push((dir, json));
        }
    }
    Ok(packages)
}

/// The items of the top-level `packages:` list, read line by line.
fn pnpm_packages(yaml: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut inside = false;
    for line in yaml.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if !inside {
            inside = trimmed == "packages:" && !line.starts_with(char::is_whitespace);
            continue;
        }
        let Some(item) = trimmed.strip_prefix('-') else {
            break;
        };
        let item = item.split(" #").next().unwrap_or(item).trim();
        let item = item
            .strip_prefix('\'')
            .and_then(|i| i.strip_suffix('\''))
            .or_else(|| item.strip_prefix('"').and_then(|i| i.strip_suffix('"')))
            .unwrap_or(item);
        if !item.is_empty() {
            out.push(item.to_string());
        }
    }
    out
}

/// `workspaces` of a `package.json`: an array, or an object with `packages`.
fn npm_workspaces(json: &str) -> Vec<String> {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(json) else {
        return Vec::new();
    };
    let list = match &v["workspaces"] {
        serde_json::Value::Array(a) => a.clone(),
        w => w["packages"].as_array().cloned().unwrap_or_default(),
    };
    list.iter()
        .filter_map(|p| p.as_str().map(str::to_string))
        .collect()
}
