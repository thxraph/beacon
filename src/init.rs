//! `beacon init`: proposes and writes a profile for the current repo, indexes it, and installs
//! Beacon's MCP server and hooks into Claude Code's user settings, and, on its own question, its
//! section in the user's CLAUDE.md (src/claude_md.rs). See docs/architecture.md#init-and-doctor.

use crate::claude_md;
use crate::git::{self, Checkout, Hash};
use crate::profile;
use crate::settings::{self, Doc, Paths};
use crate::store::File;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{BufRead, IsTerminal, Write};
use std::path::{Path, PathBuf};

pub struct Options {
    pub claude_dir: Option<PathBuf>,
    pub yes: bool,
    pub no_install: bool,
    pub uninstall: bool,
    /// Beacon's section in `<claude dir>/CLAUDE.md`: `Some(true)` writes it without the question
    /// (`--claude-md`), `Some(false)` skips it (`--no-claude-md`), `None` asks.
    pub claude_md: Option<bool>,
}

pub fn run(opts: &Options) -> Result<()> {
    let home = crate::home::dir()?;
    let paths = settings::paths(opts.claude_dir.as_deref())?;
    let exe = std::env::current_exe()?.to_string_lossy().into_owned();
    let stdin = std::io::stdin();
    let claude_md = claude_md::file(&paths.dir);
    if opts.uninstall {
        let removed = uninstall(&paths, opts.yes);
        let section = match opts.claude_md {
            Some(false) => {
                println!("left the CLAUDE.md section alone (--no-claude-md)");
                Ok(())
            }
            _ => claude_md::uninstall(
                &claude_md,
                opts.yes,
                &mut stdin.lock(),
                stdin.is_terminal(),
                &mut std::io::stdout(),
            ),
        };
        return removed.and(section);
    }
    let cwd = std::env::current_dir()?;
    let checkout = git::discover(&cwd)?;
    // `beacon repo add`: the profile step, the list entry and the index.
    let mut client = crate::client::Client::connect(&home)?;
    let added = client.call(
        "repo.add",
        serde_json::json!({"path": checkout.root.as_str()}),
    )?;
    println!(
        "{}",
        added["profile"]["message"].as_str().unwrap_or_default()
    );
    println!("{}", added["index"].as_str().unwrap_or_default());
    if opts.no_install {
        println!(
            "skipped installing the MCP server, the hooks and the CLAUDE.md section (--no-install)"
        );
    } else {
        let installed = install(&paths, &exe, opts.yes);
        let section = match opts.claude_md {
            Some(false) => {
                println!("skipped the CLAUDE.md section (--no-claude-md)");
                Ok(())
            }
            mode => claude_md::install(
                &claude_md,
                if mode == Some(true) {
                    claude_md::Mode::Write
                } else {
                    claude_md::Mode::Ask
                },
                &mut stdin.lock(),
                stdin.is_terminal(),
                &mut std::io::stdout(),
            ),
        };
        installed.and(section)?;
    }
    println!("done. Check with: beacon doctor");
    Ok(())
}

/// Today's date, `YYYY-MM-DD` in UTC.
pub(crate) fn today() -> String {
    let d = time::OffsetDateTime::now_utc().date();
    format!("{:04}-{:02}-{:02}", d.year(), u8::from(d.month()), d.day())
}

/// Leaves the profile that applies to the checkout alone, or writes a proposed one to
/// `<home>/profiles/<name>.toml`; returns what it did.
pub fn profile_step(home: &Path, checkout: &Checkout, date: &str) -> Result<String> {
    if let Some(l) = profile::find(home, checkout)? {
        return Ok(format!(
            "profile: {} applies; left unchanged",
            l.file.display()
        ));
    }
    let name = profile::repo_name(&checkout.common_dir);
    let text = propose(checkout, &name, date)?;
    let file = proposed_file(home, &name);
    profile::from_text(&file, &text)?;
    crate::registry::write_atomic(&file, &text)?;
    Ok(format!(
        "profile: proposed and wrote {}; review it\n{}",
        file.display(),
        text.trim_end()
    ))
}

/// `<home>/profiles/<name>.toml`, or `<name>-2.toml`, `-3`, ... when that file exists, with
/// `<name>` made a file name (`file_name`), so the file is always directly in `profiles/`.
pub fn proposed_file(home: &Path, name: &str) -> PathBuf {
    let name = file_name(name);
    let dir = home.join("profiles");
    let mut file = dir.join(format!("{name}.toml"));
    let mut n = 2;
    while file.exists() {
        file = dir.join(format!("{name}-{n}.toml"));
        n += 1;
    }
    file
}

/// A repo name as a file name on every system: characters other than letters, digits, `-`, `_`
/// and `.` become `_`; trailing dots go; an empty or all-dot name is `repo`; a Windows device
/// name (`CON`, `NUL`, `COM1`, ...) before the first dot gets a leading `_`.
fn file_name(name: &str) -> String {
    let safe: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || "-_.".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let safe = safe.trim_end_matches('.');
    if safe.is_empty() {
        return "repo".to_string();
    }
    let device = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (device.len() == 4
            && (device.starts_with("COM") || device.starts_with("LPT"))
            && device.ends_with(|c: char| c.is_ascii_digit()));
    if reserved {
        format!("_{safe}")
    } else {
        safe.to_string()
    }
}

/// The tracked files of the worktree and the folders that hold them.
struct Tree {
    root: PathBuf,
    files: Vec<String>,
    /// The blob of each of `files`.
    hashes: Vec<Hash>,
    /// Folder (repo-relative, "" for the root) -> names of its sub-folders.
    subdirs: BTreeMap<String, BTreeSet<String>>,
}

impl Tree {
    fn new(checkout: &Checkout) -> Result<Tree> {
        let mut tracked = git::tracked(checkout)?;
        tracked.sort();
        let (files, hashes): (Vec<String>, Vec<Hash>) = tracked.into_iter().unzip();
        let mut subdirs: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for f in &files {
            let mut parent = String::new();
            let parts: Vec<&str> = f.split('/').collect();
            for part in &parts[..parts.len() - 1] {
                subdirs
                    .entry(parent.clone())
                    .or_default()
                    .insert(part.to_string());
                parent = join(&parent, part);
            }
        }
        Ok(Tree {
            root: PathBuf::from(&checkout.root),
            files,
            hashes,
            subdirs,
        })
    }

    fn has(&self, path: &str) -> bool {
        self.files
            .binary_search_by(|f| f.as_str().cmp(path))
            .is_ok()
    }

    fn text(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(self.root.join(path)).ok()
    }

    fn subs(&self, dir: &str) -> Option<&BTreeSet<String>> {
        self.subdirs.get(dir)
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else {
        format!("{dir}/{name}")
    }
}

/// `dir/*`, or `*` for the root.
fn star(dir: &str) -> String {
    join(dir, "*")
}

fn quote(s: &str) -> String {
    toml::Value::String(s.to_string()).to_string()
}

fn list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|s| quote(s)).collect();
    format!("[{}]", quoted.join(", "))
}

/// The proposed profile's text for the checkout.
pub fn propose(checkout: &Checkout, name: &str, date: &str) -> Result<String> {
    let tree = Tree::new(checkout)?;
    let mut out = format!(
        "# Proposed by `beacon init` on {date} from the repo's tracked files. Review it before relying on it.\n\n\
         # The repository this profile applies to (its common git dir).\n\
         [repo]\nname = {}\npath = {}\n\n\
         # never_index: never read or indexed. search: never returned by locate.\n\
         [exclude]\nsearch = [\"**/*.min.*\"]\nnever_index = [\".env*\", \"**/.env*\", \"**/*.pem\", \"**/secrets/**\"]\n",
        quote(name),
        quote(&checkout.common_dir)
    );
    if let Some(section) = modules(&tree) {
        out.push_str("\n# How the repo divides into modules.\n[modules]\n");
        out.push_str(&section);
        let surface = surface(&tree, checkout, &section)?;
        if !surface.is_empty() {
            out.push_str(
                "# surface: a guess from the file names most modules share. Keep only the files\n# that declare a module's public interface.\n",
            );
            out.push_str(&format!("surface = {}\n", list(&surface)));
        }
    }
    if let Some(source) = schema(&tree) {
        out.push_str(&format!(
            "\n# The SQL file `beacon schema` answers from.\n[schema]\nsource = {}\n",
            quote(&source)
        ));
    }
    let (pattern, command) = tests(&tree);
    if !pattern.is_empty() || command.is_some() {
        out.push_str("\n# Test files, and the command `impact` suggests for them.\n[tests]\n");
        if !pattern.is_empty() {
            out.push_str(&format!("pattern = {}\n", list(&pattern)));
        }
        if let Some(c) = command {
            out.push_str(&format!("command = {}\n", quote(&c)));
        }
    }
    Ok(out)
}

/// The `[modules]` keys, or `None` when no adapter fits.
fn modules(tree: &Tree) -> Option<String> {
    if let Some(s) = manifest_modules(tree) {
        return Some(s);
    }
    const DIRS: [&str; 6] = [
        "apps",
        "packages",
        "services",
        "libs",
        "modules",
        "src/modules",
    ];
    if DIRS
        .iter()
        .any(|d| tree.subs(d).is_some_and(|s| s.len() >= 2))
    {
        let roots: Vec<String> = DIRS
            .iter()
            .filter(|d| tree.subs(d).is_some())
            .map(|d| star(d))
            .collect();
        return Some(format!(
            "adapter = \"directory\"\nroots = {}\n",
            list(&roots)
        ));
    }
    let workspaces = tree.has("pnpm-workspace.yaml")
        || tree.has("package.json")
            && tree
                .text("package.json")
                .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
                .is_some_and(|j| j.get("workspaces").is_some());
    workspaces.then(|| "adapter = \"workspaces\"\n".to_string())
}

/// The `[modules] surface` for the modules the proposed `section` finds: the base names of code
/// files sitting directly in a module's folder (not tests, not the manifest) that appear in at
/// least a quarter of the modules and in at least three, most common first, at most six. Empty
/// when that gives nothing or only the default `index.ts`.
fn surface(tree: &Tree, checkout: &Checkout, section: &str) -> Result<Vec<String>> {
    let loaded = profile::from_text(Path::new("proposed"), &format!("[modules]\n{section}"))?;
    let files: Vec<File> = tree
        .files
        .iter()
        .zip(&tree.hashes)
        .map(|(path, hash)| File {
            path: path.clone(),
            hash: *hash,
            overlay: false,
            blob_id: 0,
            kind: String::new(),
            indexed: false,
            lines: 0,
        })
        .collect();
    let modules = crate::modules::compute(Some(&loaded), checkout, &files)?;
    let manifest = loaded
        .profile
        .modules
        .manifest
        .as_deref()
        .unwrap_or(crate::modules::MANIFEST);
    let mut counts: BTreeMap<&str, usize> = BTreeMap::new();
    for m in &modules {
        let mut names = BTreeSet::new();
        for dir in m.members.iter().filter(|d| d.ends_with('/')) {
            for f in &tree.files {
                let Some(name) = f.strip_prefix(dir.as_str()) else {
                    continue;
                };
                if !name.contains('/')
                    && name != manifest
                    && crate::filekind::classify(f) == crate::filekind::FileKind::Code
                {
                    names.insert(name);
                }
            }
        }
        for name in names {
            *counts.entry(name).or_default() += 1;
        }
    }
    let least = modules.len().div_ceil(4).max(3);
    let mut found: Vec<(&str, usize)> = counts.into_iter().filter(|(_, n)| *n >= least).collect();
    found.sort_by_key(|(_, n)| std::cmp::Reverse(*n));
    let names: Vec<String> = found
        .iter()
        .take(6)
        .map(|(name, _)| name.to_string())
        .collect();
    if names == ["index.ts"] {
        return Ok(Vec::new());
    }
    Ok(names)
}

/// The `manifest` adapter's keys, when some folder has three or more sub-folders holding a
/// `manifest.ts` (or each a `manifest.js`).
fn manifest_modules(tree: &Tree) -> Option<String> {
    // (parent folder, manifest file name) -> module names.
    let mut found: BTreeMap<(String, &str), BTreeSet<String>> = BTreeMap::new();
    for f in &tree.files {
        let (dir, file) = f.rsplit_once('/').unwrap_or(("", f));
        let file = match file {
            "manifest.ts" => "manifest.ts",
            "manifest.js" => "manifest.js",
            _ => continue,
        };
        if dir.is_empty() {
            continue;
        }
        let (parent, module) = dir.rsplit_once('/').unwrap_or(("", dir));
        found
            .entry((parent.to_string(), file))
            .or_default()
            .insert(module.to_string());
    }
    // The folder with the most modules; the first in path order on a tie.
    let ((parent, file), names) = found.into_iter().filter(|(_, n)| n.len() >= 3).fold(
        None,
        |best: Option<((String, &str), BTreeSet<String>)>, c| match &best {
            Some(b) if b.1.len() >= c.1.len() => best,
            _ => Some(c),
        },
    )?;
    let mirrors = |dir: &str| {
        tree.subs(dir)
            .is_some_and(|s| 2 * s.intersection(&names).count() >= names.len())
    };
    let inside = |dir: &str| {
        dir == parent
            || names.iter().any(|m| {
                dir.starts_with(&format!("{}/", join(&parent, m))) || dir == join(&parent, m)
            })
    };
    let mut roots = vec![star(&parent)];
    let mut tests = Vec::new();
    for dir in tree.subdirs.keys().filter(|d| !d.is_empty()) {
        if inside(dir) || !mirrors(dir) {
            continue;
        }
        if dir.contains('/') {
            roots.push(star(dir));
        } else {
            tests.push(format!("{dir}/{{module}}/**"));
        }
    }
    let mut out = format!("adapter = \"manifest\"\nroots = {}\n", list(&roots));
    if !tests.is_empty() {
        out.push_str(&format!("tests = {}\n", list(&tests)));
    }
    out.push_str(&format!("manifest = {}\n", quote(file)));
    Some(out)
}

/// The tracked `.sql` file named like a schema with the most `CREATE TABLE` statements, if it
/// holds at least five.
fn schema(tree: &Tree) -> Option<String> {
    let mut best: Option<(usize, &String)> = None;
    for f in &tree.files {
        let file = f.rsplit('/').next().unwrap_or(f).to_lowercase();
        if !file.ends_with(".sql") || !file.contains("schema") {
            continue;
        }
        let Some(text) = tree.text(f) else { continue };
        let n = crate::schema::parse(&text).table_count();
        if n >= 5 && best.is_none_or(|(b, _)| n > b) {
            best = Some((n, f));
        }
    }
    best.map(|(_, f)| f.clone())
}

/// `[tests]` `pattern` from the test files that exist, and `command` from the root
/// `package.json`'s runner and the lock file.
fn tests(tree: &Tree) -> (Vec<String>, Option<String>) {
    let name = |f: &String| f.rsplit('/').next().unwrap_or(f).to_string();
    let mut pattern = Vec::new();
    for (mark, glob) in [(".test.", "**/*.test.*"), (".spec.", "**/*.spec.*")] {
        if tree.files.iter().any(|f| name(f).contains(mark)) {
            pattern.push(glob.to_string());
        }
    }
    let package: Option<serde_json::Value> = tree
        .text("package.json")
        .filter(|_| tree.has("package.json"))
        .and_then(|t| serde_json::from_str(&t).ok());
    let has_dep = |dep: &str| {
        package.as_ref().is_some_and(|p| {
            ["dependencies", "devDependencies"]
                .iter()
                .any(|k| p[*k].get(dep).is_some())
        })
    };
    let runner = if has_dep("vitest") {
        Some("vitest run")
    } else if has_dep("jest") {
        Some("jest")
    } else {
        None
    };
    let command = runner.map(|r| {
        if tree.has("pnpm-lock.yaml") {
            format!("pnpm exec {r} {{files}}")
        } else if tree.has("yarn.lock") {
            format!("yarn exec {r} {{files}}")
        } else {
            format!("npx {r} {{files}}")
        }
    });
    (pattern, command)
}

/// One settings file with Beacon's changes planned, or the error that leaves it alone.
struct Planned {
    path: PathBuf,
    result: Result<(Doc, Vec<String>)>,
}

/// Beacon's change to one settings file.
type Edit<'a> = &'a dyn Fn(&mut Doc) -> Result<Vec<String>>;

fn plan(path: &Path, edit: Edit) -> Planned {
    let result = Doc::load(path).and_then(|mut doc| {
        let lines = edit(&mut doc)?;
        Ok((doc, lines))
    });
    Planned {
        path: path.to_path_buf(),
        result,
    }
}

/// Installs the MCP server and the hooks into the two files, after showing the changes and
/// asking unless `yes`.
fn install(paths: &Paths, exe: &str, yes: bool) -> Result<()> {
    println!("routing rule: nothing to install; it travels in the MCP server's instructions");
    let edits: [(&Path, Edit); 2] = [
        (&paths.mcp, &|d| settings::install_mcp(d, exe)),
        (&paths.settings, &|d| settings::install_hooks(d, exe)),
    ];
    apply(paths, edits, yes, "Install into", "beacon init --yes")
}

fn uninstall(paths: &Paths, yes: bool) -> Result<()> {
    let edits: [(&Path, Edit); 2] = [
        (&paths.mcp, &settings::uninstall_mcp),
        (&paths.settings, &settings::uninstall_hooks),
    ];
    apply(
        paths,
        edits,
        yes,
        "Remove Beacon's entries from",
        "beacon init --uninstall --yes",
    )?;
    println!("the profile, the index and the notes are kept");
    Ok(())
}

/// Prints the planned changes, asks `<question> <dir>? [y/N]` unless `yes`, and writes the
/// files that change. A file that could not be read or parsed is reported and left alone. A
/// file that changed while the question waited is planned again from its new contents.
fn apply(
    paths: &Paths,
    edits: [(&Path, Edit); 2],
    yes: bool,
    question: &str,
    again: &str,
) -> Result<()> {
    let mut planned = edits.map(|(path, edit)| plan(path, edit));
    let mut errors = 0;
    let mut changes = 0;
    for p in &planned {
        match &p.result {
            Err(e) => {
                errors += 1;
                println!("PROBLEM  {}: {e:#}", p.path.display());
            }
            Ok((_, lines)) if lines.is_empty() => {
                println!("{}: already up to date", p.path.display());
            }
            Ok((_, lines)) => {
                changes += 1;
                println!("{}:", p.path.display());
                for l in lines {
                    println!("  {l}");
                }
            }
        }
    }
    if changes == 0 {
        println!("nothing to change in {}", paths.dir.display());
        return finish(errors);
    }
    if !yes {
        print!("{question} {}? [y/N] ", paths.dir.display());
        std::io::stdout().flush()?;
        let mut answer = String::new();
        let stdin = std::io::stdin();
        let asked = stdin.is_terminal() && stdin.lock().read_line(&mut answer)? > 0;
        if !asked || !is_yes(&answer) {
            println!("\nnothing changed. To do it without the question, run: {again}");
            return finish(errors);
        }
        // Claude Code may have rewritten a file meanwhile: plan again from what is there now.
        for (p, (path, edit)) in planned.iter_mut().zip(edits) {
            let Ok((doc, lines)) = &p.result else {
                continue;
            };
            if lines.is_empty() || std::fs::read(path).ok() == doc.original {
                continue;
            }
            *p = plan(path, edit);
            println!("{} changed while waiting; planned again:", path.display());
            match &p.result {
                Err(e) => {
                    errors += 1;
                    println!("PROBLEM  {}: {e:#}", path.display());
                }
                Ok((_, lines)) if lines.is_empty() => println!("  already up to date"),
                Ok((_, lines)) => lines.iter().for_each(|l| println!("  {l}")),
            }
        }
    }
    for p in planned {
        if let Ok((doc, lines)) = p.result
            && !lines.is_empty()
        {
            doc.save()
                .with_context(|| format!("writing {}", p.path.display()))?;
            println!("wrote {}", p.path.display());
        }
    }
    finish(errors)
}

/// Whether an answer to one of `init`'s questions is a yes: `y` or `yes`, in any case.
pub fn is_yes(answer: &str) -> bool {
    matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes")
}

fn finish(errors: usize) -> Result<()> {
    if errors > 0 {
        bail!("{errors} settings file(s) could not be changed; see PROBLEM above");
    }
    Ok(())
}
