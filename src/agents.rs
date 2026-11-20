//! Claude Code agent definitions (`.claude/agents/**/*.md`, the project's and the user's) and
//! whether a subagent of one can call Beacon's tools: the pre-tool hook skips the brief for a
//! subagent that cannot, and `beacon doctor` names those definitions (decision 0033).
//! Read the way docs/decisions/0033 records Claude Code reading them: identity from the
//! frontmatter `name`, no `tools` key for every tool, `disallowedTools` removed first.

use std::io::Read;
use std::path::{Path, PathBuf};

/// The tools the brief tells a subagent to use: a definition that keeps one of them can call
/// Beacon.
pub const BRIEF_TOOLS: [&str; 4] = ["locate", "read", "impact", "pack"];
/// Bytes read from the start of a definition file: the frontmatter is at the top.
const READ_MAX: u64 = 16 * 1024;
/// Most definition files read from one agents folder, and most folder levels below it.
const FILES_MAX: usize = 200;
const DEPTH_MAX: usize = 4;

/// One agent definition file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    /// The frontmatter `name`, which is how the Agent tool's `subagent_type` names it.
    pub name: String,
    pub path: PathBuf,
    /// Whether its subagents can call one of [`BRIEF_TOOLS`].
    pub beacon: bool,
}

/// The `name` of a definition's text and whether its subagents can call one of
/// [`BRIEF_TOOLS`]; `None` when it has no frontmatter with a name, or a `tools` or
/// `disallowedTools` value in a form this does not read (a block scalar).
pub fn parse(text: &str) -> Option<(String, bool)> {
    let lines = frontmatter(text)?;
    let name = scalar(&lines, "name")?;
    if name.is_empty() {
        return None;
    }
    let tools = list(&lines, "tools").ok()?;
    let denied = list(&lines, "disallowedTools").ok()?.unwrap_or_default();
    Some((name, keeps_beacon(tools.as_deref(), &denied)))
}

/// Whether one of [`BRIEF_TOOLS`] is left after `denied` is taken out and `tools` (every tool
/// when `None`) is applied. A server entry (`mcp__beacon`, `mcp__beacon__*`) or `mcp__*` names
/// all of them; `*` in `tools` grants them too.
fn keeps_beacon(tools: Option<&[String]>, denied: &[String]) -> bool {
    let prefix = crate::caller::TOOL_PREFIX;
    let server = prefix.trim_end_matches('_');
    let all = format!("{prefix}*");
    BRIEF_TOOLS.iter().any(|&t| {
        let names = |e: &String| {
            e.strip_prefix(prefix) == Some(t) || e == server || *e == all || e == "mcp__*"
        };
        !denied.iter().any(names) && tools.is_none_or(|ts| ts.iter().any(|e| names(e) || e == "*"))
    })
}

/// The lines between a leading `---` line and the next one.
fn frontmatter(text: &str) -> Option<Vec<&str>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = text.lines();
    if lines.next()?.trim_end() != "---" {
        return None;
    }
    let mut out = Vec::new();
    for l in lines {
        if l.trim_end() == "---" {
            return Some(out);
        }
        out.push(l);
    }
    None
}

/// The value after `key:` on a line of its own at the start, unquoted.
fn scalar(lines: &[&str], key: &str) -> Option<String> {
    lines
        .iter()
        .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
        .map(item)
}

/// The entries of `key`: a comma-separated value (quoted or not), a `[a, b]` list or a YAML
/// list of `- a` lines below the key; each without quotes or a `(specifier)`. `Ok(None)` when
/// the key is absent or has no entries; `Err` for a block scalar (`>`, `|`).
fn list(lines: &[&str], key: &str) -> Result<Option<Vec<String>>, ()> {
    let Some(at) = lines
        .iter()
        .position(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with(':')))
    else {
        return Ok(None);
    };
    let value = uncomment(&lines[at][key.len() + 1..]);
    let entries: Vec<String> = if value.starts_with(['>', '|']) {
        return Err(());
    } else if value.is_empty() {
        lines[at + 1..]
            .iter()
            .take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('-'))
            .filter_map(|l| l.trim_start().strip_prefix('-'))
            .map(item)
            .collect()
    } else {
        let value = value.strip_prefix('[').unwrap_or(value);
        let value = value.strip_suffix(']').unwrap_or(value);
        unquote(value).split(',').map(item).collect()
    };
    let entries: Vec<String> = entries.into_iter().filter(|e| !e.is_empty()).collect();
    Ok((!entries.is_empty()).then_some(entries))
}

/// One entry: trimmed, without a trailing comment, quotes or a `(specifier)`.
fn item(s: &str) -> String {
    let s = unquote(uncomment(s));
    s.split('(').next().unwrap_or("").trim().to_string()
}

/// `s` trimmed and without a ` #` comment, unless it is quoted.
fn uncomment(s: &str) -> &str {
    let s = s.trim();
    if s.starts_with(['"', '\'']) {
        return s;
    }
    s.split_once(" #").map_or(s, |(v, _)| v).trim_end()
}

/// `s` trimmed and without one pair of surrounding quotes.
fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if let Some(inner) = s.strip_prefix(q).and_then(|r| r.strip_suffix(q)) {
            return inner;
        }
    }
    s
}

/// The `.claude/agents` folders of `cwd` and each folder above it up to its worktree's root
/// (the first holding `.git`), closest first, as Claude Code takes the definition closest to
/// the working directory; outside a worktree, `cwd`'s only.
pub fn project_dirs(cwd: &Path) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for d in cwd.ancestors() {
        dirs.push(d.join(".claude").join("agents"));
        if d.join(".git").exists() {
            return dirs;
        }
    }
    dirs.truncate(1);
    dirs
}

/// The user's agents folder, `<claude dir>/agents` (`claude_dir`, else `CLAUDE_CONFIG_DIR`,
/// else `~/.claude`).
pub fn user_dir(claude_dir: Option<&Path>) -> Option<PathBuf> {
    crate::settings::paths(claude_dir)
        .ok()
        .map(|p| p.dir.join("agents"))
}

/// The definitions in `dir` and its subfolders, in path order; files that do not parse are
/// left out. Reads at most [`FILES_MAX`] files of [`READ_MAX`] bytes each.
pub fn definitions(dir: &Path) -> Vec<Definition> {
    let mut out = Vec::new();
    walk(dir, 0, &mut 0, &mut out);
    out
}

fn walk(dir: &Path, depth: usize, files: &mut usize, out: &mut Vec<Definition>) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<_> = read.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if depth < DEPTH_MAX {
                walk(&path, depth + 1, files, out);
            }
            continue;
        }
        if path.extension().is_none_or(|x| x != "md") {
            continue;
        }
        if *files == FILES_MAX {
            return;
        }
        *files += 1;
        let mut bytes = Vec::new();
        let opened = std::fs::File::open(&path)
            .and_then(|f| f.take(READ_MAX).read_to_end(&mut bytes))
            .is_ok();
        if let Some((name, beacon)) = opened
            .then(|| parse(&String::from_utf8_lossy(&bytes)))
            .flatten()
        {
            out.push(Definition { name, path, beacon });
        }
    }
}

/// Whether a subagent of type `name` started from `cwd` runs a definition that cannot call
/// Beacon's tools: the project's definition of that name, else the user's (in `user`). False
/// for a name no definition has: built-in agents, plugin agents (`plugin:name`), unknown ones.
pub fn lacks_beacon(cwd: &Path, user: Option<&Path>, name: &str) -> bool {
    if name.contains(':') {
        return false;
    }
    project_dirs(cwd)
        .iter()
        .map(PathBuf::as_path)
        .chain(user)
        .find_map(|d| definitions(d).into_iter().find(|x| x.name == name))
        .is_some_and(|d| !d.beacon)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn beacon(text: &str) -> Option<bool> {
        parse(text).map(|(_, b)| b)
    }

    #[test]
    fn reads_the_name_and_the_tools_in_each_form() {
        let doc = "---\nname: \"lister\"  \ndescription: Lists: things\ntools: Bash, Read, Grep, Glob\n---\nBody mentions mcp__beacon__locate.\n";
        assert_eq!(parse(doc), Some(("lister".to_string(), false)));
        assert_eq!(
            beacon("---\nname: a\ntools: Read, mcp__beacon__locate\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ntools: \"Read, mcp__beacon__read\"\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ntools: [Read, 'mcp__beacon__pack']\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ntools: [Read, Grep]\n---\n"),
            Some(false)
        );
        assert_eq!(
            beacon("---\nname: a\ntools:\n  - Read\n  - \"mcp__beacon__*\"\nmodel: opus\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ntools:\n  - Read\n  - Grep # no Beacon\nmodel: opus\n---\n"),
            Some(false)
        );
        // CRLF and a byte-order mark.
        assert_eq!(
            beacon("\u{feff}---\r\nname: a\r\ntools: Bash\r\n---\r\n"),
            Some(false)
        );
    }

    #[test]
    fn no_tools_key_means_every_tool() {
        assert_eq!(beacon("---\nname: a\ndescription: d\n---\n"), Some(true));
        assert_eq!(beacon("---\nname: a\ntools:\n---\n"), Some(true));
    }

    #[test]
    fn server_entries_and_wildcards_count() {
        for tools in [
            "mcp__beacon",
            "mcp__beacon__*",
            "mcp__*",
            "*",
            "mcp__beacon__impact",
        ] {
            let doc = format!("---\nname: a\ntools: Read, {tools}\n---\n");
            assert_eq!(beacon(&doc), Some(true), "{tools}");
        }
        // Not Beacon's tools, or not the ones the brief names.
        for tools in [
            "mcp__beaconx__locate",
            "mcp__other__*",
            "mcp__beacon__note",
            "Locate",
        ] {
            let doc = format!("---\nname: a\ntools: Read, {tools}\n---\n");
            assert_eq!(beacon(&doc), Some(false), "{tools}");
        }
    }

    #[test]
    fn disallowed_tools_are_taken_out_first() {
        for denied in [
            "mcp__beacon",
            "mcp__beacon__*",
            "mcp__*",
            "[mcp__beacon__locate, mcp__beacon__read, mcp__beacon__impact, mcp__beacon__pack]",
        ] {
            let doc = format!("---\nname: a\ndisallowedTools: {denied}\n---\n");
            assert_eq!(beacon(&doc), Some(false), "{denied}");
        }
        // One of the brief's tools left.
        let doc = "---\nname: a\ndisallowedTools: Write, mcp__beacon__locate(x)\n---\n";
        assert_eq!(beacon(doc), Some(true));
        // Listed in both: removed.
        let doc = "---\nname: a\ntools: mcp__beacon__read\ndisallowedTools:\n  - mcp__beacon__read\n---\n";
        assert_eq!(beacon(doc), Some(false));
    }

    #[test]
    fn what_is_not_read_gives_no_definition() {
        assert_eq!(parse("name: a\ntools: Bash\n"), None);
        assert_eq!(parse("---\nname: a\ntools: Bash\n"), None);
        assert_eq!(parse("---\ntools: Bash\n---\n"), None);
        assert_eq!(parse("---\nname: \"\"\n---\n"), None);
        assert_eq!(parse("---\nname: a\ntools: >\n  Bash, Read\n---\n"), None);
        assert_eq!(
            parse("---\nname: a\ndisallowedTools: |\n  Bash\n---\n"),
            None
        );
    }
}
