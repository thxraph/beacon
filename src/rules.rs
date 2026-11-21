//! What a tool call does, by the rules the pre-tool hook (`hook`, `hint`) and the misses report
//! (`misses`) share: the one plain name a search looks for, the one file a call reads whole, and
//! (for the read gate, decision 0048) the one file a call reads and which of its lines. The
//! built-in `Grep` and `Read`, and `Bash` and `PowerShell` as shells.
//!
//! "Large" is what each side can know: the hook compares the file's size on disk with
//! [`LARGE_READ_BYTES`] before the call runs, the report the bytes the call returned. See
//! docs/decisions/0033-pre-tool-hook-hints-and-briefs.md and 0034.

use crate::transcript;
use serde_json::Value;

/// Shortest name a search must look for to count.
pub const MIN_NAME_CHARS: usize = 4;
/// A whole read of more than this many bytes counts.
pub const LARGE_READ_BYTES: u64 = 16 * 1024;
/// A name defined in more places than this is a common word (`note`, `release`), for which a
/// text search is reasonable: the hook gives no note and a brief leaves it out, the report does
/// not count it as a miss.
pub const MAX_DEFINITIONS: usize = 5;

/// Options of `grep`, `rg`, `ag` and `git grep` whose value is the next word, each with the
/// commands it takes one in (empty: every one that has it). `-e` and `--regexp` give the pattern
/// and are read apart.
const VALUE_OPTIONS: &[(&str, &[&str])] = &[
    ("-A", &[]),
    ("-B", &[]),
    ("-C", &[]),
    ("-m", &[]),
    ("-g", &[]),
    ("-j", &[]),
    ("-M", &[]),
    ("-d", &[]),
    // `grep -r` recurses, `grep -E` and `-G` choose a regex syntax, `grep -T` aligns, `ag -t`
    // and `ag -f` are flags.
    ("-r", &["rg"]),
    ("-E", &["rg"]),
    ("-t", &["rg"]),
    ("-T", &["rg"]),
    ("-G", &["ag"]),
    ("-D", &["grep"]),
    ("-f", &["grep", "rg", "git"]),
    ("--after-context", &[]),
    ("--before-context", &[]),
    ("--context", &[]),
    ("--max-count", &[]),
    ("--file", &[]),
    ("--glob", &[]),
    ("--iglob", &[]),
    ("--type", &[]),
    ("--type-not", &[]),
    ("--include", &[]),
    ("--exclude", &[]),
    ("--exclude-dir", &[]),
    ("--max-depth", &[]),
    ("--threads", &[]),
    ("--file-search-regex", &[]),
    ("--max-columns", &[]),
    ("--replace", &[]),
    ("--encoding", &[]),
    ("--engine", &[]),
    ("--max-filesize", &[]),
    ("--pre", &[]),
    ("--sort", &[]),
    ("--sortr", &[]),
    ("--colors", &[]),
    ("--binary-files", &[]),
    ("--label", &[]),
    // `grep --color` takes its value only after `=`; `rg --ignore` is a flag.
    ("--color", &["rg"]),
    ("--ignore", &["ag"]),
];

/// A search for one plain name.
#[derive(Debug, PartialEq)]
pub struct Search<'a> {
    /// The name: one plain identifier of at least [`MIN_NAME_CHARS`] characters.
    pub name: &'a str,
    /// Where it searches, as written: the built-in `Grep`'s `path`, or a shell search's words
    /// that are neither options, option values nor the pattern, unquoted. Empty when none is
    /// given (the folder it runs in).
    pub paths: Vec<&'a str>,
    /// The folders the `cd`-like commands before a shell search moved to, in order, as written.
    pub cd: Vec<&'a str>,
    /// Whether the call's output is the search's own: nothing is piped from it and no command
    /// follows it on the line.
    pub alone: bool,
}

/// The search a call makes for one plain name: the built-in `Grep`, or a shell command line
/// whose first command (after `cd`-like segments and `NAME=value`) is `grep`, `rg`, `ag` or
/// `git grep` (`.exe` or a folder in front is fine), whose pattern (the `-e`, `--regexp` or
/// `--regexp=` value, else the first word that is not an option or an option's value) is one
/// plain identifier. Two patterns give none.
pub fn search<'a>(tool: &str, input: &'a Value) -> Option<Search<'a>> {
    match tool {
        "Grep" => Some(Search {
            name: plain_name(input["pattern"].as_str()?)?,
            paths: input["path"].as_str().into_iter().collect(),
            cd: Vec::new(),
            alone: true,
        }),
        "Bash" | "PowerShell" => shell_search(input["command"].as_str()?),
        _ => None,
    }
}

fn shell_search(cmd: &str) -> Option<Search<'_>> {
    let words = transcript::first_stage(cmd);
    let lead = command_name(&words);
    let (command, args) = match lead.as_str() {
        "grep" | "rg" | "ag" => (lead.as_str(), &words[1..]),
        "git" if words.get(1) == Some(&"grep") => ("git", &words[2..]),
        _ => return None,
    };
    let takes_value = |w: &str| {
        VALUE_OPTIONS
            .iter()
            .any(|(o, only)| *o == w && (only.is_empty() || only.contains(&command)))
    };
    let mut pattern = None;
    let mut given = 0;
    let mut rest = Vec::new();
    let mut i = 0;
    while let Some(&w) = args.get(i) {
        i += 1;
        if w.contains(['>', '<']) {
            break;
        }
        if w == "--" {
            rest.extend(&args[i..]);
            break;
        }
        if let Some(v) = w.strip_prefix("--regexp=") {
            pattern = Some(v);
            given += 1;
        } else if w == "-e" || w == "--regexp" {
            pattern = Some(*args.get(i)?);
            given += 1;
            i += 1;
        } else if takes_value(w) {
            i += 1;
        } else if !is_option(w) {
            rest.push(w);
        }
    }
    if given == 0 && !rest.is_empty() {
        pattern = Some(rest.remove(0));
        given = 1;
    }
    if given != 1 {
        return None;
    }
    let first = words.first()?;
    let start = first.as_ptr() as usize - cmd.as_ptr() as usize;
    let last = words.last()?;
    let end = last.as_ptr() as usize - cmd.as_ptr() as usize + last.len();
    Some(Search {
        name: plain_name(pattern?)?,
        paths: rest.into_iter().map(|w| unquote(w).unwrap_or(w)).collect(),
        cd: cd_targets(&cmd[..start]),
        alone: cmd[end..].trim().is_empty(),
    })
}

/// The folders the `cd`, `pushd` and `Set-Location` segments of `prefix` (the command line
/// before the command that counts) move to, in order.
fn cd_targets(prefix: &str) -> Vec<&str> {
    prefix
        .split(['\n', ';', '&', '|'])
        .filter_map(|seg| {
            let mut words = seg.split_whitespace();
            is_cd(words.next()?).then(|| words.next().unwrap_or("~"))
        })
        .collect()
}

/// Whether a shell word is a `cd`-like command: `cd`, `pushd` or `Set-Location`, in any case.
fn is_cd(w: &str) -> bool {
    ["cd", "pushd", "Set-Location"]
        .iter()
        .any(|c| w.eq_ignore_ascii_case(c))
}

/// What a shell command line names, for the post-tool hook: the folders its `cd`-like segments
/// before the command that counts (`transcript::first_stage`) move to, in order, and that
/// command's arguments; each word split as a shell does, on whitespace outside quotes, with
/// the quotes taken off (second look F2).
pub fn shell_args(cmd: &str) -> (Vec<String>, Vec<String>) {
    let words = transcript::first_stage(cmd);
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return (Vec::new(), Vec::new());
    };
    let start = first.as_ptr() as usize - cmd.as_ptr() as usize;
    let end = last.as_ptr() as usize - cmd.as_ptr() as usize + last.len();
    let cd = cmd[..start]
        .split(['\n', ';', '&', '|'])
        .filter_map(|seg| {
            let mut words = shell_words(seg).into_iter();
            is_cd(&words.next()?).then(|| words.next().unwrap_or_else(|| "~".to_string()))
        })
        .collect();
    let args = shell_words(&cmd[start..end]).into_iter().skip(1).collect();
    (cd, args)
}

/// The words of `text` as a shell splits them: on whitespace outside quotes, each without its
/// quotes. A backslash is a character like any other (Windows paths).
fn shell_words(text: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut quoted = false;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => (quote, quoted) = (Some(c), true),
            None if c.is_whitespace() => {
                if quoted || !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
                quoted = false;
            }
            None => word.push(c),
        }
    }
    if quoted || !word.is_empty() {
        words.push(word);
    }
    words
}

/// The command's name: the first word without its folder, lower-cased, without `.exe`.
fn command_name(words: &[&str]) -> String {
    let lead = transcript::leading(words);
    match lead.strip_suffix(".exe") {
        Some(name) => name.to_string(),
        None => lead,
    }
}

/// Whether a built-in `Read` takes the whole file: neither `offset` nor `limit` is given.
pub fn reads_whole(input: &Value) -> bool {
    input["offset"].is_null() && input["limit"].is_null()
}

/// The file a call reads whole, as written: the built-in `Read` without `offset` and `limit`,
/// or a shell command line that is one `cat` of one file (in `Bash`, options such as `-n` are
/// fine; in `PowerShell`, where `cat` is `Get-Content` and `-Tail:20` one word, none is) and
/// nothing else: no other command, no pipe, no redirection.
pub fn whole_read<'a>(tool: &str, input: &'a Value) -> Option<&'a str> {
    match tool {
        "Read" if reads_whole(input) => input["file_path"].as_str(),
        "Bash" | "PowerShell" => {
            let cmd = input["command"].as_str()?;
            if cmd.contains(['\n', ';', '&', '|', '>', '<']) {
                return None;
            }
            let words: Vec<&str> = cmd.split_whitespace().collect();
            if command_name(&words) != "cat" {
                return None;
            }
            if tool == "PowerShell" && words[1..].iter().any(|w| w.starts_with('-')) {
                return None;
            }
            let files: Vec<&str> = words[1..]
                .iter()
                .copied()
                .filter(|w| !w.starts_with('-'))
                .collect();
            match files[..] {
                [one] => unquote(one),
                _ => None,
            }
        }
        _ => None,
    }
}

/// The lines the built-in `Read` returns when it is given no `limit`.
pub const READ_DEFAULT_LINES: u64 = 2000;
/// `Read` cuts a line longer than this many characters (third look Y5; not stated on the docs
/// page, taken as true since recording less only lets a repeat through).
pub const READ_MAX_LINE_CHARS: usize = 2000;
/// Claude Code's limits on what one call returns, from code.claude.com/docs/en/tools-reference
/// ("Large files", "Output limits"), checked 2026-11-20. The built-in `Read` returns at most
/// 25,000 tokens (`CLAUDE_CODE_FILE_READ_MAX_OUTPUT_TOKENS`): a whole file over that gives its
/// first page, a ranged read over it an error; and it refuses a whole file over 256 KB.
pub const READ_MAX_TOKENS: u64 = 25_000;
pub const READ_MAX_WHOLE_BYTES: u64 = 256 * 1024;
/// The bytes `READ_MAX_TOKENS` is taken to hold: 1.5 a token, the floor decision 0045 sizes MCP
/// answers by (Claude Code's tokenizer was not measured), so a read is never taken as whole
/// when it was cut.
pub const READ_MAX_BYTES: u64 = READ_MAX_TOKENS * 3 / 2;
/// The characters of a command's output the shell tools give back inline (`BASH_MAX_OUTPUT_LENGTH`
/// or `bashOutputMaxChars`, 30,000 by default); past that the agent gets a file's path and the
/// first 2,000 characters.
pub const SHELL_MAX_CHARS: u64 = 30_000;

/// The part of a file a read takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lines {
    /// All of it.
    Whole,
    /// Lines `start..=end`, counted from 1; `end` is `u64::MAX` for "to the end".
    Range(u64, u64),
    /// The last this many lines.
    Tail(u64),
}

/// A read of one file, for the read gate (decision 0048).
#[derive(Debug, PartialEq)]
pub struct FileRead {
    /// The file, as written, without its quotes.
    pub path: String,
    /// The folders the `cd`, `pushd` and `Set-Location` segments before the read moved to, in
    /// order, as written.
    pub cd: Vec<String>,
    pub lines: Lines,
    /// The tool prints the lines as they are in the file: not so `cat` with an option (`-n`
    /// numbers each line, `-v` shows control characters, `-s` squeezes blank lines), whose output
    /// the read gate cannot measure (second look X1).
    pub plain: bool,
}

/// The one file a call reads and which lines: the built-in `Read` (`offset` and `limit`, else
/// the whole file), or a shell command line that is `cd`-like segments joined by `&&` or `;`
/// and then one `cat [options] FILE` (the whole file), `head [-n N | -N] FILE`,
/// `tail [-n N | -N | -n +K] FILE` or `sed -n 'X,Yp' FILE` (also `Xp`, `X,$p`), with nothing
/// after it: no pipe, redirection, background `&`, substitution or second command. In `Bash`, a
/// backslash outside quotes is none (bash drops it, so the path is not the one written). The
/// `PowerShell` tool has no `head`, `tail` or `sed`, and Windows PowerShell no `&&`: there only
/// `cat`, `Get-Content`, `gc` or `type` of one file with no option, after `cd`-like segments
/// joined by `;`.
pub fn file_read(tool: &str, input: &Value) -> Option<FileRead> {
    match tool {
        "Read" => {
            let number = |k: &str| match &input[k] {
                Value::Null => Some(None),
                v => v.as_u64().map(Some),
            };
            let (offset, limit) = (number("offset")?, number("limit")?);
            let lines = match (offset, limit) {
                (None, None) => Lines::Whole,
                (o, l) => {
                    let start = o.unwrap_or(1).max(1);
                    let n = l.unwrap_or(READ_DEFAULT_LINES).max(1);
                    Lines::Range(start, start.saturating_add(n - 1))
                }
            };
            let path = input["file_path"].as_str().filter(|p| !p.is_empty())?;
            Some(FileRead {
                path: path.to_string(),
                cd: Vec::new(),
                lines,
                plain: true,
            })
        }
        "Bash" => shell_read(input["command"].as_str()?, false),
        "PowerShell" => shell_read(input["command"].as_str()?, true),
        _ => None,
    }
}

fn shell_read(cmd: &str, powershell: bool) -> Option<FileRead> {
    let segments = plain_segments(cmd, powershell)?;
    let (last, before) = segments.split_last()?;
    let mut cd = Vec::new();
    for seg in before {
        match shell_words(seg).as_slice() {
            [c] if is_cd(c) => cd.push("~".to_string()),
            [c, dir] if is_cd(c) => cd.push(dir.clone()),
            _ => return None,
        }
    }
    let words = shell_words(last);
    let lead = words.first()?;
    let args = &words[1..];
    let mut plain = true;
    let (lines, path) = match command_name(&[lead.as_str()]).as_str() {
        "cat" | "get-content" | "gc" | "type" if powershell => match args {
            [one] if !one.starts_with('-') => (Lines::Whole, one),
            _ => return None,
        },
        _ if powershell => return None,
        "cat" => {
            let files: Vec<&String> = args.iter().filter(|w| !is_option(w)).collect();
            plain = files.len() == args.len();
            match files[..] {
                [one] => (Lines::Whole, one),
                _ => return None,
            }
        }
        "head" | "tail" => {
            let (count, path) = count_and_file(args)?;
            let lines = match (lead_is(lead, "head"), count) {
                (_, Count::Lines(0)) => return None,
                (true, Count::Lines(n)) => Lines::Range(1, n),
                (true, Count::From(_)) => return None,
                (false, Count::Lines(n)) => Lines::Tail(n),
                (false, Count::From(k)) => Lines::Range(k.max(1), u64::MAX),
            };
            (lines, path)
        }
        "sed" => sed_print(args)?,
        _ => return None,
    };
    (!path.is_empty()).then(|| FileRead {
        path: path.clone(),
        cd,
        lines,
        plain,
    })
}

/// Whether the command word `lead` names `name` (`command_name`).
fn lead_is(lead: &str, name: &str) -> bool {
    command_name(&[lead]) == name
}

/// Whether a shell word is an option: `-` and at least one more character.
fn is_option(w: &str) -> bool {
    w.len() > 1 && w.starts_with('-')
}

/// A line number or count written in ASCII digits only: `u64::from_str` also takes a leading
/// `+`, which in `sed -n '3,+5p'` (GNU: 5 lines after line 3) or `tail -+5` means something else.
fn number(v: &str) -> Option<u64> {
    if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    v.parse().ok()
}

/// What `head` or `tail` was asked for: a line count, or (`tail -n +K`) from line `K` on.
enum Count {
    Lines(u64),
    From(u64),
}

/// The line count (10 when none is given) and the one file of `head` or `tail` arguments:
/// `-n N`, `-nN`, `-n+K`, `--lines=N`, `--lines N`, `-N`, and `-q`, `-v`; any other option
/// (`-c` counts bytes, `-f` follows) gives `None`.
fn count_and_file(args: &[String]) -> Option<(Count, &String)> {
    let parse = |v: &str| match v.strip_prefix('+') {
        Some(k) => number(k).map(Count::From),
        None => number(v).map(Count::Lines),
    };
    let mut count = Count::Lines(10);
    let mut file = None;
    let mut i = 0;
    while let Some(w) = args.get(i) {
        i += 1;
        if w == "-n" || w == "--lines" {
            count = parse(args.get(i)?)?;
            i += 1;
        } else if let Some(v) = w.strip_prefix("--lines=") {
            count = parse(v)?;
        } else if let Some(v) = w.strip_prefix("-n") {
            count = parse(v)?;
        } else if w == "-q" || w == "-v" {
            // File name headers off or on: the lines read are the same.
        } else if let Some(v) = w.strip_prefix('-').filter(|_| is_option(w)) {
            count = Count::Lines(number(v)?);
        } else if file.replace(w).is_some() {
            return None;
        }
    }
    Some((count, file?))
}

/// The lines and the one file of `sed` arguments that print one range and nothing else: `-n`
/// (or `--quiet`, `--silent`) and one script `X,Yp`, `Xp` or `X,$p`, given as is or with `-e`.
fn sed_print(args: &[String]) -> Option<(Lines, &String)> {
    let (mut quiet, mut script, mut file) = (false, None, None);
    let mut i = 0;
    while let Some(w) = args.get(i) {
        i += 1;
        match w.as_str() {
            "-n" | "--quiet" | "--silent" => quiet = true,
            "-e" => {
                if script.replace(args.get(i)?).is_some() {
                    return None;
                }
                i += 1;
            }
            _ if is_option(w) => return None,
            _ if script.is_none() => script = Some(w),
            _ if file.replace(w).is_some() => return None,
            _ => {}
        }
    }
    if !quiet {
        return None;
    }
    let body = script?.strip_suffix('p')?;
    let (from, to) = body.split_once(',').unwrap_or((body, body));
    let start = number(from).filter(|&n| n > 0)?;
    let end = match to {
        "$" => u64::MAX,
        n => number(n).filter(|&n| n >= start)?,
    };
    Some((Lines::Range(start, end), file?))
}

/// The segments of a command line joined by `&&` or `;`, outside quotes; `None` when it holds,
/// outside single quotes, anything that runs or redirects more: `|`, `>`, `<`, a lone `&`, a
/// newline, a backtick or `$(`. For `powershell`, `&&` (a parse error in Windows PowerShell)
/// gives `None`; otherwise (bash) a backslash outside quotes does.
fn plain_segments(cmd: &str, powershell: bool) -> Option<Vec<&str>> {
    let bytes = cmd.as_bytes();
    let mut out = Vec::new();
    let (mut start, mut i) = (0, 0);
    let mut quote = None;
    while let Some(&b) = bytes.get(i) {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(b'"'), b'`') => return None,
            (Some(b'"'), b'$') if bytes.get(i + 1) == Some(&b'(') => return None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'&') if bytes.get(i + 1) == Some(&b'&') && !powershell => {
                out.push(&cmd[start..i]);
                i += 1;
                start = i + 1;
            }
            (None, b';') => {
                out.push(&cmd[start..i]);
                start = i + 1;
            }
            (None, b'|' | b'>' | b'<' | b'&' | b'\n' | b'\r' | b'`') => return None,
            (None, b'\\') if !powershell => return None,
            (None, b'$') if bytes.get(i + 1) == Some(&b'(') => return None,
            _ => {}
        }
        i += 1;
    }
    if quote.is_some() {
        return None;
    }
    out.push(&cmd[start..]);
    out.iter().all(|s| !s.trim().is_empty()).then_some(out)
}

/// `raw` as an absolute path with `/` separators, a relative one taken from `cwd`. Git Bash
/// writes `d:/x` as `/d/x`; that is read back when `cwd` has a drive letter.
pub fn absolute(cwd: &str, raw: &str) -> String {
    let p = raw.replace('\\', "/");
    let b = p.as_bytes();
    if b.get(1) == Some(&b':') {
        return p;
    }
    if b.first() == Some(&b'/') {
        if cwd.as_bytes().get(1) == Some(&b':')
            && b.len() >= 3
            && b[1].is_ascii_alphabetic()
            && b[2] == b'/'
        {
            return format!("{}:{}", b[1] as char, &p[2..]);
        }
        return p;
    }
    format!(
        "{}/{}",
        cwd.replace('\\', "/").trim_end_matches('/'),
        p.trim_start_matches("./")
    )
}

/// `path` with `/` separators and its `.` and `..` parts resolved.
pub fn lexical(path: &str) -> String {
    let path = path.replace('\\', "/");
    let lead = if path.starts_with("//") {
        "//"
    } else if path.starts_with('/') {
        "/"
    } else {
        ""
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    format!("{lead}{}", parts.join("/"))
}

/// A shell word without the quotes around it; `None` when a quote is not closed at its end
/// (the word was split inside quotes).
fn unquote(w: &str) -> Option<&str> {
    match w.chars().next() {
        Some(q @ ('"' | '\'')) => w.strip_prefix(q)?.strip_suffix(q),
        _ if w.contains(['"', '\'']) => None,
        _ => Some(w),
    }
}

/// The identifier a search pattern is, if it is one plain identifier of at least
/// [`MIN_NAME_CHARS`] characters, perhaps quoted and between `\b` word boundaries.
fn plain_name(pattern: &str) -> Option<&str> {
    let p = unquote(pattern)?;
    let p = match p.strip_prefix("\\b") {
        Some(inner) => inner.strip_suffix("\\b")?,
        None => p,
    };
    (p.len() >= MIN_NAME_CHARS && is_identifier(p)).then_some(p)
}

/// Whether `w` is a plain identifier: a letter or `_`, then letters, digits and `_`.
pub fn is_identifier(w: &str) -> bool {
    let mut chars = w.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn name(cmd: &str) -> Option<&str> {
        shell_search(cmd).map(|s| s.name)
    }

    #[test]
    fn shell_search_names() {
        assert_eq!(name("rg -n cartTotal src"), Some("cartTotal"));
        assert_eq!(name("grep -rn -e cartTotal ."), Some("cartTotal"));
        assert_eq!(name("rg -g '*.ts' -w cartTotal"), Some("cartTotal"));
        assert_eq!(name("git grep -n --regexp=fooBar"), Some("fooBar"));
        assert_eq!(name("git grep -n --regexp fooBar"), Some("fooBar"));
        assert_eq!(name("cd web && ag -- cartTotal"), Some("cartTotal"));
        assert_eq!(name("/usr/bin/grep cartTotal"), Some("cartTotal"));
        assert_eq!(name("grep.exe -rn cartTotal ."), Some("cartTotal"));
        assert_eq!(name(r"C:\bin\RG.EXE cartTotal"), Some("cartTotal"));
        assert_eq!(name("FOO=1 rg cartTotal"), Some("cartTotal"));
        assert_eq!(name("git log --grep fooBar"), None);
        assert_eq!(name("ls | grep fooBar"), None);
        assert_eq!(name("ls && grep fooBar -r ."), None);
        assert_eq!(name("rg -n"), None);
        // Two patterns: no one name.
        assert_eq!(name("grep -e getUser -e formatRow src"), None);
        assert_eq!(name("rg --regexp=getUser -e formatRow"), None);
        // The pattern given by `-e`: the other words are paths.
        let s = shell_search("grep -e getUser src lib").unwrap();
        assert_eq!(s.paths, ["src", "lib"]);
    }

    #[test]
    fn value_options_of_each_command() {
        // Both earlier lists, joined.
        for cmd in [
            "grep -rn --exclude-dir node_modules cartTotal .",
            "rg --iglob '*.ts' cartTotal",
            "rg --max-depth 3 cartTotal",
            "ag -G x cartTotal",
            "rg --file-search-regex x cartTotal",
            "rg --max-columns 200 cartTotal",
            "ag --ignore vendor cartTotal",
            "rg -M 200 cartTotal",
        ] {
            assert_eq!(name(cmd), Some("cartTotal"), "{cmd}");
        }
        // The value of an option the hook did not know (H12) is not the pattern.
        for cmd in [
            "grep -d skip -n TOKEN src",
            "grep -D skip TOKEN",
            "rg --sort path TOKEN",
            "rg --sortr path TOKEN",
            "rg --color never TOKEN",
            "rg --colors match:fg:red TOKEN",
            "rg -r skip TOKEN",
            "rg --replace skip TOKEN",
            "rg -E utf8 TOKEN",
            "rg --encoding utf8 TOKEN",
            "rg --engine auto TOKEN",
            "rg --max-filesize 1M TOKEN",
            "rg --pre skip TOKEN",
            "grep --binary-files text TOKEN",
            "grep --label skip TOKEN",
        ] {
            assert_eq!(name(cmd), Some("TOKEN"), "{cmd}");
        }
        // Flags in one command that take a value in another.
        assert_eq!(name("grep -r cartTotal ."), Some("cartTotal"));
        assert_eq!(name("grep -E cartTotal ."), Some("cartTotal"));
        assert_eq!(name("grep -G cartTotal ."), Some("cartTotal"));
        assert_eq!(name("grep -T cartTotal ."), Some("cartTotal"));
        assert_eq!(name("ag -t cartTotal"), Some("cartTotal"));
        assert_eq!(name("ag -f cartTotal"), Some("cartTotal"));
        assert_eq!(name("grep --color cartTotal ."), Some("cartTotal"));
        assert_eq!(name("rg --ignore cartTotal"), Some("cartTotal"));
    }

    #[test]
    fn plain_names() {
        let n = plain_name;
        assert_eq!(n("cartTotal"), Some("cartTotal"));
        assert_eq!(n("\"cart_total\""), Some("cart_total"));
        assert_eq!(n(r"'\bCart2\b'"), Some("Cart2"));
        assert_eq!(n("tax"), None);
        assert_eq!(n("cart.*Total"), None);
        assert_eq!(n(r"\bcart"), None);
        assert_eq!(n("^cartTotal"), None);
        assert_eq!(n("$cartTotal"), None);
        assert_eq!(n("2cart"), None);
        assert_eq!(n("\"cart"), None);
        assert_eq!(n("cartTotal\""), None);
    }

    #[test]
    fn where_and_whether_alone() {
        let s = shell_search("cd packages && cd a && grep -rn -A 3 getUser src ../b").unwrap();
        assert_eq!(s.cd, ["packages", "a"]);
        assert_eq!(s.paths, ["src", "../b"]);
        assert!(s.alone);
        let s = shell_search("rg -l cartTotal src && pnpm test").unwrap();
        assert!(!s.alone);
        let s = shell_search("rg cartTotal | head -5").unwrap();
        assert!(!s.alone);
        assert!(s.paths.is_empty());
        let s = shell_search("rg cartTotal > out.txt").unwrap();
        assert!(s.paths.is_empty());
        let s = shell_search("Set-Location web; rg cartTotal 'a b'").unwrap();
        assert_eq!(s.cd, ["web"]);
        let grep = json!({"pattern": "cartTotal", "path": "/r/src"});
        let s = search("Grep", &grep).unwrap();
        assert_eq!(
            (s.name, s.paths, s.alone),
            ("cartTotal", vec!["/r/src"], true)
        );
        let ps = json!({"command": "rg cartTotal"});
        assert_eq!(search("PowerShell", &ps).map(|s| s.name), Some("cartTotal"));
        assert_eq!(search("Read", &ps), None);
    }

    #[test]
    fn whole_reads() {
        let read = |v: Value| whole_read("Read", &v).map(str::to_string);
        assert_eq!(
            read(json!({"file_path": "/r/a.ts"})).as_deref(),
            Some("/r/a.ts")
        );
        assert_eq!(read(json!({"file_path": "/r/a.ts", "limit": 5})), None);
        assert_eq!(read(json!({"file_path": "/r/a.ts", "offset": 5})), None);
        let bash = |c: &str| whole_read("Bash", &json!({ "command": c })).map(str::to_string);
        assert_eq!(bash("cat src/a.ts").as_deref(), Some("src/a.ts"));
        assert_eq!(bash("cat -n 'a.ts'").as_deref(), Some("a.ts"));
        assert_eq!(bash("cat.exe a.ts").as_deref(), Some("a.ts"));
        assert_eq!(bash("cat \"a b.ts\""), None);
        assert_eq!(bash("cat a.ts b.ts"), None);
        assert_eq!(bash("cat a.ts > b.ts"), None);
        assert_eq!(bash("cat a.ts | grep -c x"), None);
        assert_eq!(bash("cat a.ts && pnpm build"), None);
        assert_eq!(bash("cat a.ts; git log -p"), None);
        assert_eq!(bash("cd x && cat a.ts"), None);
        assert_eq!(bash("head a.ts"), None);
        let ps = json!({"command": "cat a.ts"});
        assert_eq!(whole_read("PowerShell", &ps), Some("a.ts"));
    }

    #[test]
    fn file_reads_of_the_read_tool() {
        let read = |v: Value| file_read("Read", &v).map(|r| (r.path, r.lines));
        let p = || "/r/a.ts".to_string();
        assert_eq!(
            read(json!({"file_path": "/r/a.ts"})),
            Some((p(), Lines::Whole))
        );
        assert_eq!(
            read(json!({"file_path": "/r/a.ts", "offset": 100, "limit": 50})),
            Some((p(), Lines::Range(100, 149)))
        );
        assert_eq!(
            read(json!({"file_path": "/r/a.ts", "offset": 100})),
            Some((p(), Lines::Range(100, 2099)))
        );
        assert_eq!(
            read(json!({"file_path": "/r/a.ts", "limit": 40})),
            Some((p(), Lines::Range(1, 40)))
        );
        assert_eq!(
            read(json!({"file_path": "/r/a.ts", "offset": 0, "limit": 1})),
            Some((p(), Lines::Range(1, 1)))
        );
        assert_eq!(read(json!({"file_path": "/r/a.ts", "offset": "x"})), None);
        assert_eq!(read(json!({"file_path": ""})), None);
        assert_eq!(file_read("Grep", &json!({"file_path": "/r/a.ts"})), None);
    }

    #[test]
    fn file_reads_of_the_shell() {
        let read =
            |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| (r.path, r.cd, r.lines));
        let s = |p: &str, cd: &[&str], l: Lines| {
            Some((p.to_string(), cd.iter().map(|d| d.to_string()).collect(), l))
        };
        let whole = Lines::Whole;
        assert_eq!(read("cat src/a.ts"), s("src/a.ts", &[], whole));
        assert_eq!(read("cat -n 'src/a b.ts'"), s("src/a b.ts", &[], whole));
        assert_eq!(read("/usr/bin/cat.exe a.ts"), s("a.ts", &[], whole));
        // Second look X1: only `cat` with an option prints other than the file's lines.
        let plain = |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| r.plain);
        assert_eq!(plain("cat -n a.ts"), Some(false));
        assert_eq!(plain("cat -A a.ts"), Some(false));
        for c in [
            "cat a.ts",
            "head -5 a.ts",
            "tail -n 3 a.ts",
            "sed -n '1,2p' a.ts",
        ] {
            assert_eq!(plain(c), Some(true), "{c}");
        }
        assert_eq!(read("head -n 50 a.ts"), s("a.ts", &[], Lines::Range(1, 50)));
        assert_eq!(read("head -50 a.ts"), s("a.ts", &[], Lines::Range(1, 50)));
        assert_eq!(read("head -n50 a.ts"), s("a.ts", &[], Lines::Range(1, 50)));
        assert_eq!(
            read("head --lines=5 a.ts"),
            s("a.ts", &[], Lines::Range(1, 5))
        );
        assert_eq!(read("head a.ts"), s("a.ts", &[], Lines::Range(1, 10)));
        assert_eq!(read("tail -n 30 a.ts"), s("a.ts", &[], Lines::Tail(30)));
        assert_eq!(read("tail -30 a.ts"), s("a.ts", &[], Lines::Tail(30)));
        assert_eq!(read("tail a.ts"), s("a.ts", &[], Lines::Tail(10)));
        assert_eq!(
            read("tail -n +200 a.ts"),
            s("a.ts", &[], Lines::Range(200, u64::MAX))
        );
        assert_eq!(
            read("sed -n '10,20p' a.ts"),
            s("a.ts", &[], Lines::Range(10, 20))
        );
        assert_eq!(
            read("sed -n 10,20p a.ts"),
            s("a.ts", &[], Lines::Range(10, 20))
        );
        assert_eq!(
            read("sed -n \"7p\" a.ts"),
            s("a.ts", &[], Lines::Range(7, 7))
        );
        assert_eq!(
            read("sed -n '300,$p' a.ts"),
            s("a.ts", &[], Lines::Range(300, u64::MAX))
        );
        assert_eq!(
            read("sed -n -e 1,5p \"src/x y.ts\""),
            s("src/x y.ts", &[], Lines::Range(1, 5))
        );
        // `cd`-like segments before it, joined by `&&` or `;`.
        assert_eq!(
            read("cd packages/users && sed -n '1,40p' src/big.ts"),
            s("src/big.ts", &["packages/users"], Lines::Range(1, 40))
        );
        assert_eq!(
            read("cd 'C:/My Dir'; cd sub && cat a.ts"),
            s("a.ts", &["C:/My Dir", "sub"], whole)
        );
        assert_eq!(
            read("cd && head a.ts"),
            s("a.ts", &["~"], Lines::Range(1, 10))
        );
        let ps = json!({"command": "Set-Location web; cat a.ts"});
        assert_eq!(
            file_read("PowerShell", &ps).map(|r| (r.path, r.cd, r.lines)),
            s("a.ts", &["web"], whole)
        );
        // Anything that reads more, less, several files or runs something else: none.
        for cmd in [
            "cat a.ts b.ts",
            "cat a.ts | head -5",
            "cat a.ts > b.ts",
            "head -n 5 a.ts 2>&1",
            "cat a.ts &",
            "cat a.ts && pnpm build",
            "ls && cat a.ts",
            "cat $(ls *.ts)",
            "cat \"$(pick)\"",
            "cat `pick`",
            "cat a.ts\ncat b.ts",
            "head -c 100 a.ts",
            "head -n -5 a.ts",
            "head -n 0 a.ts",
            "head -n +5 a.ts",
            "tail -f a.ts",
            "tail -n 5 a.ts b.ts",
            "sed '10,20p' a.ts",
            "sed -n '/fn main/,/^}/p' a.ts",
            "sed -n '10,20p;30,40p' a.ts",
            "sed -n '20,10p' a.ts",
            "sed -n '0,5p' a.ts",
            "sed -i -n '1,5p' a.ts",
            "sed -n '1,5p'",
            "cat 'a.ts",
            "cat",
            "less a.ts",
            "cd a b && cat a.ts",
            "cd x && ",
        ] {
            assert_eq!(read(cmd), None, "{cmd}");
        }
        // Inside single quotes a `|`, `;` or `$` is the script's.
        assert_eq!(read("cat 'a|b.ts'"), s("a|b.ts", &[], whole));
    }

    /// Ninth audit G3, G4: the `PowerShell` tool has no `head`, `tail` or `sed`, Windows
    /// PowerShell no `&&`, and its `cat` (`Get-Content`) fails on `-n` and binds `-Tail:20` as
    /// one word: only `cat`, `Get-Content`, `gc` or `type` of one file with no option is a read,
    /// after `cd`-like segments joined by `;`.
    #[test]
    fn g3_g4_powershell_reads_only_get_content_of_one_file() {
        let ps = |c: &str| {
            file_read("PowerShell", &json!({ "command": c })).map(|r| (r.path, r.cd, r.lines))
        };
        let whole = |p: &str, cd: &[&str]| {
            let cd = cd.iter().map(|d| d.to_string()).collect();
            Some((p.to_string(), cd, Lines::Whole))
        };
        assert_eq!(ps("cat a.ts"), whole("a.ts", &[]));
        assert_eq!(ps("Get-Content 'src/a b.ts'"), whole("src/a b.ts", &[]));
        assert_eq!(ps("gc a.ts"), whole("a.ts", &[]));
        assert_eq!(ps("type a.ts"), whole("a.ts", &[]));
        assert_eq!(ps(r"cat D:\r\a.ts"), whole(r"D:\r\a.ts", &[]));
        assert_eq!(
            ps("Set-Location x; cd y; cat a.ts"),
            whole("a.ts", &["x", "y"])
        );
        for cmd in [
            "head -n 5 a.ts",
            "tail -5 a.ts",
            "sed -n 1,5p a.ts",
            "cd x && cat a.ts",
            "cat -n a.ts",
            "cat a.ts -Tail:20",
            "cat -TotalCount:50 a.ts",
            "Get-Content -Path a.ts",
            "Get-Content a.ts -Raw",
            "cat a.ts b.ts",
        ] {
            assert_eq!(ps(cmd), None, "{cmd}");
        }
        // Bash's `type` tells what a name is; it reads nothing.
        assert_eq!(file_read("Bash", &json!({"command": "type a.ts"})), None);
        // The whole read of the shared rules: no option in PowerShell, as before in Bash.
        let ps_whole =
            |c: &str| whole_read("PowerShell", &json!({ "command": c })).map(str::to_string);
        assert_eq!(ps_whole("cat a.ts").as_deref(), Some("a.ts"));
        assert_eq!(ps_whole("cat a.ts -Tail:20"), None);
        assert_eq!(ps_whole("cat -TotalCount:50 a.ts"), None);
        assert_eq!(ps_whole("cat -n a.ts"), None);
        let bash = json!({"command": "cat -n a.ts"});
        assert_eq!(whole_read("Bash", &bash), Some("a.ts"));
    }

    /// Ninth audit G5: line numbers and counts are ASCII digits; `sed -n '3,+5p'` (GNU: lines 3
    /// to 8) and `tail -+5` (obsolete: from line 5) are not read as lines 3-5 and the last 5.
    #[test]
    fn g5_numbers_are_digits_only() {
        let read = |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| r.lines);
        for cmd in [
            "sed -n '3,+5p' a.ts",
            "sed -n '+3p' a.ts",
            "sed -n '3,-5p' a.ts",
            "tail -+5 a.ts",
            "head -n ++5 a.ts",
            "head --lines=+5 a.ts",
            "tail -n +-5 a.ts",
        ] {
            assert_eq!(read(cmd), None, "{cmd}");
        }
        assert_eq!(read("tail -n +5 a.ts"), Some(Lines::Range(5, u64::MAX)));
        assert_eq!(read("head -5 a.ts"), Some(Lines::Range(1, 5)));
    }

    /// Ninth audit G6: bash drops a backslash outside quotes, so `cat D:\r\a.ts` reads
    /// `D:ra.ts`; quoted, the backslashes stay.
    #[test]
    fn g6_bash_backslashes_outside_quotes_are_no_read() {
        let read = |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| (r.path, r.cd));
        assert_eq!(read(r"cat D:\r\a.ts"), None);
        assert_eq!(read(r"cd D:\r && cat a.ts"), None);
        assert_eq!(read(r"head -n 5 src\a.ts"), None);
        assert_eq!(
            read(r#"cat "D:\r\a.ts""#),
            Some((r"D:\r\a.ts".into(), vec![]))
        );
        assert_eq!(
            read(r"cd 'D:\r' && cat 'src\a.ts'"),
            Some((r"src\a.ts".into(), vec![r"D:\r".to_string()]))
        );
    }

    #[test]
    fn absolute_paths() {
        assert_eq!(absolute("d:/r", "src/a.ts"), "d:/r/src/a.ts");
        assert_eq!(absolute(r"D:\r\", "./src/A.ts"), "D:/r/src/A.ts");
        assert_eq!(absolute("d:/r", r"D:\R\x.ts"), "D:/R/x.ts");
        assert_eq!(absolute("d:/r", "/d/r/x.ts"), "d:/r/x.ts");
        assert_eq!(absolute("/home/u/r", "/d/r/x.ts"), "/d/r/x.ts");
        assert_eq!(absolute("d:/r", r"\\host\share\x.ts"), "//host/share/x.ts");
    }

    /// Second look F2: the post-tool hook sees `cd <dir> &&`, `cd <dir>;` and quoted paths.
    #[test]
    fn f2_shell_args_take_cd_and_quotes() {
        let s = |v: &[&str]| v.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            shell_args("cd /ws/a && grep -rn helper src"),
            (s(&["/ws/a"]), s(&["-rn", "helper", "src"]))
        );
        assert_eq!(
            shell_args("cd 'C:/My Dir/a'; cat \"src/a b.ts\""),
            (s(&["C:/My Dir/a"]), s(&["src/a b.ts"]))
        );
        assert_eq!(
            shell_args(r"Get-Content -Path 'C:\x y\a.ts'"),
            (s(&[]), s(&["-Path", r"C:\x y\a.ts"]))
        );
        assert_eq!(shell_args("cd && cat a.ts"), (s(&["~"]), s(&["a.ts"])));
        assert_eq!(shell_args("cd x"), (s(&[]), s(&[])));
        assert_eq!(shell_words("a '' \"b c\"d"), s(&["a", "", "b cd"]));
    }
}
