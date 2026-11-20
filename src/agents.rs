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
/// The longest `name` Claude Code takes, in characters.
const NAME_MAX: usize = 256;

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
/// [`BRIEF_TOOLS`]; `None` when Claude Code would skip the file (no frontmatter, no `name` or
/// no `description`, a name with `:`, starting with `-` or over 256 characters) or when a
/// `tools` or `disallowedTools` value is in a form this does not read with certainty.
pub fn parse(text: &str) -> Option<(String, bool)> {
    let lines = frontmatter(text)?;
    let name = scalar(&lines, "name")?;
    if name.is_empty()
        || name.starts_with('-')
        || name.contains(':')
        || name.chars().count() > NAME_MAX
        || !described(&lines)
    {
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

/// The line of `key:` at the start of a line.
fn find(lines: &[&str], key: &str) -> Option<usize> {
    lines
        .iter()
        .position(|l| l.strip_prefix(key).is_some_and(|r| r.starts_with(':')))
}

/// The value after `key:`, unquoted; `None` when absent or not read.
fn scalar(lines: &[&str], key: &str) -> Option<String> {
    let at = find(lines, key)?;
    unquoted(&lines[at][key.len() + 1..]).ok().map(String::from)
}

/// Whether `description` has a value: on its line (a block scalar counts), a plain value on
/// the indented lines below an empty one, or a quoted value that goes on below its line, with
/// text after the opening quote or on the indented line below.
fn described(lines: &[&str]) -> bool {
    let key = "description";
    find(lines, key).is_some_and(|at| {
        let value = lines[at][key.len() + 1..].trim();
        match unquoted(value) {
            Ok("") => continued(&lines[at + 1..]),
            Ok(_) => true,
            Err(()) => {
                value.starts_with(['"', '\''])
                    && quoted(value).is_none()
                    && (!value[1..].trim().is_empty() || continued(&lines[at + 1..]))
            }
        }
    })
}

/// The entries of `key`: a comma-separated value (quoted or not), a `[a, b]` flow list or a
/// YAML list of `- a` lines below the key (comment lines skipped); each without quotes or a
/// `(specifier)`. `Ok(None)` when the key is absent or has no entries; `Err` for what is not
/// read with certainty: a block scalar (`>`, `|`), a value going on on an indented line (a
/// flow list not closed on its line, a plain value continued), an indented line in a block
/// list that is no item, an unclosed quote, a nested collection, an anchor, alias or tag.
fn list(lines: &[&str], key: &str) -> Result<Option<Vec<String>>, ()> {
    let Some(at) = find(lines, key) else {
        return Ok(None);
    };
    let rest = &lines[at + 1..];
    let value = lines[at][key.len() + 1..].trim();
    let entries: Vec<String> = if uncomment(value).is_empty() {
        block(rest)?
    } else if value.starts_with(['>', '|', '{', '&', '!', '*']) || continued(rest) {
        return Err(());
    } else if value.starts_with('[') {
        flow(value)?
    } else {
        unquoted(value)?
            .split(',')
            .map(entry)
            .collect::<Result<_, _>>()?
    };
    let entries: Vec<String> = entries.into_iter().filter(|e| !e.is_empty()).collect();
    Ok((!entries.is_empty()).then_some(entries))
}

/// The items of a block list in `rest`, the lines below its key, up to the next line that is
/// not indented.
fn block(rest: &[&str]) -> Result<Vec<String>, ()> {
    let mut out = Vec::new();
    for l in rest {
        let t = l.trim();
        if uncomment(t).is_empty() {
            continue;
        }
        match t.strip_prefix('-') {
            Some(e) if e.is_empty() || e.starts_with([' ', '\t']) => out.push(entry(e)?),
            _ if l.starts_with([' ', '\t']) => return Err(()),
            _ => break,
        }
    }
    Ok(out)
}

/// The items of a flow list `[a, 'b', "c"]` that ends on its line, quotes kept together.
fn flow(value: &str) -> Result<Vec<String>, ()> {
    let mut out = Vec::new();
    let (mut start, mut i) = (1, 1);
    while let Some(&b) = value.as_bytes().get(i) {
        match b {
            b'"' | b'\'' => {
                let (_, after) = quoted(&value[i..]).ok_or(())?;
                i = value.len() - after.len();
                continue;
            }
            b',' | b']' => {
                out.push(entry(&value[start..i])?);
                if b == b']' {
                    return if blank(&value[i + 1..]) {
                        Ok(out)
                    } else {
                        Err(())
                    };
                }
                start = i + 1;
            }
            b'[' | b'{' => return Err(()),
            _ => {}
        }
        i += 1;
    }
    Err(())
}

/// One entry: its text (`unquoted`) without a `(specifier)`.
fn entry(s: &str) -> Result<String, ()> {
    Ok(unquoted(s)?
        .split('(')
        .next()
        .unwrap_or("")
        .trim()
        .to_string())
}

/// A scalar's text: a quoted one without its quotes, a plain one without a trailing comment;
/// `Err` for an unclosed quote, text after the closing quote, or a nested collection.
fn unquoted(s: &str) -> Result<&str, ()> {
    let s = s.trim();
    if s.starts_with(['[', '{']) {
        return Err(());
    }
    if s.starts_with(['"', '\'']) {
        let (inner, after) = quoted(s).ok_or(())?;
        return if blank(after) { Ok(inner) } else { Err(()) };
    }
    Ok(uncomment(s))
}

/// The quoted scalar at the start of `s`: its text between the quotes and what follows the
/// closing quote; `None` when the quote is not closed.
fn quoted(s: &str) -> Option<(&str, &str)> {
    let q = s.chars().next()?;
    let mut chars = s.char_indices().skip(1);
    while let Some((i, c)) = chars.next() {
        if q == '"' && c == '\\' {
            chars.next();
        } else if c == q {
            if q == '\'' && s[i + 1..].starts_with('\'') {
                chars.next();
                continue;
            }
            return Some((&s[1..i], &s[i + 1..]));
        }
    }
    None
}

/// Whether `s` is empty or a comment after whitespace.
fn blank(s: &str) -> bool {
    let t = s.trim_start();
    t.is_empty() || (t.starts_with('#') && t.len() < s.len())
}

/// `s` trimmed and without a comment (`#` at the start or after whitespace).
fn uncomment(s: &str) -> &str {
    let s = s.trim();
    let cut = s
        .char_indices()
        .find(|&(i, c)| c == '#' && (i == 0 || s[..i].ends_with([' ', '\t'])))
        .map_or(s.len(), |(i, _)| i);
    s[..cut].trim_end()
}

/// Whether the first line of `rest` that is neither blank nor a comment is indented: the value
/// above goes on there.
fn continued(rest: &[&str]) -> bool {
    rest.iter()
        .find(|l| !uncomment(l).is_empty())
        .is_some_and(|l| l.starts_with([' ', '\t']))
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
        // Regular files only (a symlink to one counts): opening a FIFO waits for a writer.
        if path.extension().is_none_or(|x| x != "md")
            || !std::fs::metadata(&path).is_ok_and(|m| m.is_file())
        {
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
            beacon("---\nname: a\ndescription: d\ntools: Read, mcp__beacon__locate\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ndescription: d\ntools: \"Read, mcp__beacon__read\"\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ndescription: d\ntools: [Read, 'mcp__beacon__pack']\n---\n"),
            Some(true)
        );
        assert_eq!(
            beacon("---\nname: a\ndescription: d\ntools: [Read, Grep]\n---\n"),
            Some(false)
        );
        assert_eq!(
            beacon(
                "---\nname: a\ndescription: d\ntools:\n  - Read\n  - \"mcp__beacon__*\"\nmodel: opus\n---\n"
            ),
            Some(true)
        );
        assert_eq!(
            beacon(
                "---\nname: a\ndescription: d\ntools:\n  - Read\n  - Grep # no Beacon\nmodel: opus\n---\n"
            ),
            Some(false)
        );
        // CRLF and a byte-order mark.
        assert_eq!(
            beacon("\u{feff}---\r\nname: a\r\ndescription: d\r\ntools: Bash\r\n---\r\n"),
            Some(false)
        );
    }

    #[test]
    fn no_tools_key_means_every_tool() {
        assert_eq!(beacon("---\nname: a\ndescription: d\n---\n"), Some(true));
        assert_eq!(
            beacon("---\nname: a\ndescription: d\ntools:\n---\n"),
            Some(true)
        );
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
            let doc = format!("---\nname: a\ndescription: d\ntools: Read, {tools}\n---\n");
            assert_eq!(beacon(&doc), Some(true), "{tools}");
        }
        // Not Beacon's tools, or not the ones the brief names.
        for tools in [
            "mcp__beaconx__locate",
            "mcp__other__*",
            "mcp__beacon__note",
            "Locate",
        ] {
            let doc = format!("---\nname: a\ndescription: d\ntools: Read, {tools}\n---\n");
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
            let doc = format!("---\nname: a\ndescription: d\ndisallowedTools: {denied}\n---\n");
            assert_eq!(beacon(&doc), Some(false), "{denied}");
        }
        // One of the brief's tools left.
        let doc =
            "---\nname: a\ndescription: d\ndisallowedTools: Write, mcp__beacon__locate(x)\n---\n";
        assert_eq!(beacon(doc), Some(true));
        // Listed in both: removed.
        let doc = "---\nname: a\ndescription: d\ntools: mcp__beacon__read\ndisallowedTools:\n  - mcp__beacon__read\n---\n";
        assert_eq!(beacon(doc), Some(false));
    }

    #[test]
    fn quoted_flow_lists_continued_values_and_comments() {
        let d = |more: &str| format!("---\nname: a\ndescription: d\n{more}---\n");
        for tools in [
            "tools: [\"Read\", \"mcp__beacon__locate\"]\n",
            "tools: [\"mcp__beacon__locate\", \"mcp__beacon__read\"]\n",
            "tools: ['Read', 'mcp__beacon__read']\n",
            "tools: [ \"Read\" , \"mcp__beacon__read(x, y)\" ] # Beacon\n",
            "tools: \"Read, mcp__beacon__read\" # Beacon\n",
            "tools: # the list\n  - Read\n  # Beacon's\n  - mcp__beacon__locate\n# end\nmodel: opus\n",
            "tools:\n- Read\n- 'mcp__beacon__read' # x\n",
        ] {
            assert_eq!(beacon(&d(tools)), Some(true), "{tools}");
        }
        // Continued on the next line, or otherwise not read with certainty: the brief stays.
        for tools in [
            "tools: [Read, Grep,\n  mcp__beacon__locate]\n",
            "tools: Read, Grep,\n  mcp__beacon__locate\n",
            "tools: Read, Grep\n\n  mcp__beacon__locate\n",
            "tools:\n  Read, mcp__beacon__locate\n",
            "tools:\n  - Read\n  - Grep,\n    mcp__beacon__locate\n",
            "tools: [Read, Grep\n",
            "tools: \"Read, Grep\n",
            "tools: \"Read\", \"Grep\"\n",
            "tools: [Read, [Grep]]\n",
            "tools: {Read: x}\n",
            "tools: &t Read\n",
        ] {
            assert_eq!(beacon(&d(tools)), None, "{tools}");
        }
        let denied = "disallowedTools: [\"mcp__beacon__locate\", \"mcp__beacon__read\", \
                      'mcp__beacon__impact', \"mcp__beacon__pack\"]\n";
        assert_eq!(beacon(&d(denied)), Some(false));
    }

    #[test]
    fn a_definition_claude_code_skips_gives_none() {
        // No description, an empty one, a name Claude Code does not take.
        assert_eq!(parse("---\nname: a\ntools: Bash\n---\n"), None);
        assert_eq!(parse("---\nname: a\ndescription: \"\"\n---\n"), None);
        assert_eq!(
            parse("---\nname: a\ndescription:\ntools: Bash\n---\n"),
            None
        );
        // An opening quote with nothing after it or below, or text after the closing quote.
        for desc in ["description: \"\n", "description: \"d\" e\n"] {
            let doc = format!("---\nname: a\n{desc}tools: Bash\n---\n");
            assert_eq!(parse(&doc), None, "{desc}");
        }
        for name in ["plugin:a", "-a", &"a".repeat(257)] {
            let doc = format!("---\nname: {name}\ndescription: d\ntools: Bash\n---\n");
            assert_eq!(parse(&doc), None, "{name}");
        }
        let doc = format!("---\nname: {}\ndescription: d\n---\n", "a".repeat(256));
        assert!(parse(&doc).is_some());
        // A description on the lines below, as a block scalar, or quoted over several lines
        // counts (second look X2).
        for desc in [
            "description: >\n  Long\n  text\n",
            "description:\n  Long text\n",
            "description: \"Use this agent when the user asks for a review\n  of the code.\"\n",
            "description: 'Use this agent when the user asks for a review\n  of the code.'\n",
            "description: \"\n  Reviews the code.\"\n",
        ] {
            let doc = format!("---\nname: a\n{desc}tools: Bash\n---\n");
            assert_eq!(beacon(&doc), Some(false), "{desc}");
        }
    }

    #[test]
    fn what_is_not_read_gives_no_definition() {
        assert_eq!(parse("name: a\ntools: Bash\n"), None);
        assert_eq!(parse("---\nname: a\ndescription: d\ntools: Bash\n"), None);
        assert_eq!(parse("---\ntools: Bash\n---\n"), None);
        assert_eq!(parse("---\nname: \"\"\n---\n"), None);
        assert_eq!(
            parse("---\nname: a\ndescription: d\ntools: >\n  Bash, Read\n---\n"),
            None
        );
        assert_eq!(
            parse("---\nname: a\ndescription: d\ndisallowedTools: |\n  Bash\n---\n"),
            None
        );
    }
}
