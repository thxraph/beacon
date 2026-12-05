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
/// the quotes taken off (second look F2). The variables the `NAME=value` segments before it
/// assign are put in for `$NAME` and `${NAME}` (`expanded_words`); a word with another one is
/// kept as written.
pub fn shell_args(cmd: &str) -> (Vec<String>, Vec<String>) {
    let words = transcript::first_stage(cmd);
    let (Some(first), Some(last)) = (words.first(), words.last()) else {
        return (Vec::new(), Vec::new());
    };
    let start = first.as_ptr() as usize - cmd.as_ptr() as usize;
    let end = last.as_ptr() as usize - cmd.as_ptr() as usize + last.len();
    let mut vars = Vec::new();
    let split = |text: &str, vars: &[(String, String)]| {
        expanded_words(text, vars).unwrap_or_else(|| shell_words(text))
    };
    let mut cd = Vec::new();
    let segments: Vec<&str> = cmd[..start].split(['\n', ';', '&', '|']).collect();
    for (i, seg) in segments.iter().enumerate() {
        // The last is the command's own segment up to it: its `NAME=value` words are given to
        // the command alone, after bash has put in its arguments' variables (audit 43).
        if i + 1 < segments.len() && assign(seg, &mut vars) != Some(false) {
            continue;
        }
        let mut words = split(seg, &vars).into_iter();
        if words.next().is_some_and(|c| is_cd(&c)) {
            cd.push(words.next().unwrap_or_else(|| "~".to_string()));
        }
    }
    let args = split(&cmd[start..end], &vars).into_iter().skip(1).collect();
    (cd, args)
}

/// Shell variables a command line assigned, in order: the last of a name holds.
type Vars = [(String, String)];

/// Variables bash gives a meaning of its own (word splitting, `cd`'s search path, the home
/// folder, values it sets itself): an assignment of one is not a plain one (audit 43).
const SPECIAL_VARS: &[&str] = &[
    "_",
    "IFS",
    "CDPATH",
    "HOME",
    "PWD",
    "OLDPWD",
    "RANDOM",
    "SRANDOM",
    "SECONDS",
    "LINENO",
    "BASHPID",
    "EPOCHSECONDS",
    "EPOCHREALTIME",
    "UID",
    "EUID",
    "PPID",
    "BASHOPTS",
    "SHELLOPTS",
];

/// For a segment that is only plain assignments (`NAME=value ...`, or after `export`; none of
/// `SPECIAL_VARS`): adds them to `vars`, each value with the variables before it put in, and
/// gives `Some(true)`; `Some(false)` for any other segment; `None` when a value names a variable
/// not assigned, its name and the later ones of the segment then taken out of `vars` (their
/// values are not known).
fn assign(seg: &str, vars: &mut Vec<(String, String)>) -> Option<bool> {
    let raw = raw_words(seg);
    let words = match raw.split_first() {
        Some((&"export", rest)) => rest,
        _ => &raw[..],
    };
    let pairs: Vec<(&str, &str)> = words
        .iter()
        .map_while(|w| w.split_once('=').filter(|(n, _)| is_identifier(n)))
        .collect();
    if words.is_empty()
        || pairs.len() < words.len()
        || pairs.iter().any(|(n, _)| SPECIAL_VARS.contains(n))
    {
        return Some(false);
    }
    for (i, &(name, value)) in pairs.iter().enumerate() {
        let Some(value) = expand(value, vars, true) else {
            vars.retain(|(n, _)| !pairs[i..].iter().any(|(m, _)| m == n));
            return None;
        };
        vars.push((name.to_string(), value));
    }
    Some(true)
}

/// The words of `text` split on whitespace outside quotes, the quotes kept.
fn raw_words(text: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let (mut start, mut quote) = (None, None);
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c.is_whitespace() => {
                if let Some(s) = start.take() {
                    words.push(&text[s..i]);
                }
            }
            None => {
                start.get_or_insert(i);
                if c == '"' || c == '\'' {
                    quote = Some(c);
                }
            }
        }
    }
    words.extend(start.map(|s| &text[s..]));
    words
}

/// The words of `text` as bash splits them (`shell_words`), with `$NAME` and `${NAME}` outside
/// single quotes replaced by their values in `vars` (`expand`). A word without quotes that
/// comes out empty is dropped, as bash drops it (audit 43: `cd $W` with `W` empty is `cd`).
fn expanded_words(text: &str, vars: &Vars) -> Option<Vec<String>> {
    let mut words = Vec::new();
    for w in raw_words(text) {
        let word = expand(w, vars, false)?;
        if !word.is_empty() || w.contains(['"', '\'']) {
            words.push(word);
        }
    }
    Some(words)
}

/// One shell word without its quotes, with `$NAME` and `${NAME}` outside single quotes replaced
/// by their values in `vars`. `None` for a variable not in `vars` (the environment's included),
/// any other `$` form (`$1`, `$?`, `${W:-x}`) but a `$` that ends the word or a double-quoted
/// part, a `\$` in double quotes, and, outside an `assignment`, a value with whitespace put in
/// outside quotes (bash would split it into several words).
fn expand(word: &str, vars: &Vars, assignment: bool) -> Option<String> {
    let mut out = String::new();
    let mut quote = None;
    let mut chars = word.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some('\''), _) => out.push(c),
            (None, '"' | '\'') => quote = Some(c),
            (Some(_), '\\') if chars.peek().is_some_and(|&(_, n)| n == '$') => return None,
            (_, '$') => {
                let rest = &word[i + 1..];
                let (name, len) = match rest.strip_prefix('{') {
                    Some(r) => r.find('}').map(|e| (&r[..e], e + 2))?,
                    None => {
                        let e = rest
                            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                            .unwrap_or(rest.len());
                        (&rest[..e], e)
                    }
                };
                if len == 0 && (rest.is_empty() || rest.starts_with('"')) {
                    out.push('$');
                    continue;
                }
                if !is_identifier(name) {
                    return None;
                }
                let value = &vars.iter().rev().find(|(n, _)| n == name)?.1;
                if quote.is_none() && !assignment && value.contains(char::is_whitespace) {
                    return None;
                }
                out.push_str(value);
                for _ in 0..len {
                    chars.next();
                }
            }
            _ => out.push(c),
        }
    }
    Some(out)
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

/// The file a call reads whole: the built-in `Read` without `offset` and `limit`, or a shell
/// command line `file_read` takes as all of one file: `cat [options] FILE` (`cat -n` too, as
/// before: the gate holds it back without measuring it, decision 0048's second look X1), in
/// `PowerShell` `cat`, `Get-Content`, `gc` or `type` with no option, after the `cd`-like and
/// assignment segments `file_read` takes (decision 0048, 2026-12-05); not a read with a last
/// `| head`, which is a range.
pub fn whole_read(tool: &str, input: &Value) -> Option<FileRead> {
    match tool {
        "Read" if reads_whole(input) => Some(FileRead {
            path: input["file_path"].as_str()?.to_string(),
            cd: Vec::new(),
            lines: Lines::Whole,
            plain: true,
        }),
        "Bash" | "PowerShell" => file_read(tool, input).filter(|r| r.lines == Lines::Whole),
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
/// backslash outside quotes is none (bash drops it, so the path is not the one written);
/// segments of plain assignments (`NAME=value`, also after `export`) may come before the read,
/// and `$NAME` and `${NAME}` of a variable they assigned are put in for later values, `cd`
/// folders and the read (a variable they did not assign, the environment's included, is none);
/// and one last stage `| head [-n N | -N]` keeps the read's first `N` lines. The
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
    let (cmd, head) = match powershell {
        true => (cmd, None),
        false => head_pipe(cmd)?,
    };
    let segments = plain_segments(cmd, powershell)?;
    let (last, before) = segments.split_last()?;
    let mut vars = Vec::new();
    let words = |text: &str, vars: &Vars| match powershell {
        true => Some(shell_words(text)),
        false => expanded_words(text, vars),
    };
    let mut cd = Vec::new();
    for seg in before {
        if !powershell && assign(seg, &mut vars)? {
            continue;
        }
        match words(seg, &vars)?.as_slice() {
            [c] if is_cd(c) => cd.push("~".to_string()),
            [c, dir] if is_cd(c) => cd.push(dir.clone()),
            _ => return None,
        }
    }
    let words = words(last, &vars)?;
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
            let path = path?;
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
    let lines = match (lines, head) {
        (lines, None) => lines,
        (Lines::Whole, Some(n)) => Lines::Range(1, n),
        (Lines::Range(a, b), Some(n)) => Lines::Range(a, b.min(a.saturating_add(n - 1))),
        (Lines::Tail(t), Some(n)) if n >= t => Lines::Tail(t),
        (Lines::Tail(_), Some(_)) => return None,
    };
    (!path.is_empty()).then(|| FileRead {
        path: path.clone(),
        cd,
        lines,
        plain,
    })
}

/// `cmd` without a last stage `| head [-n N | -N]` (no file), and that `N`; `cmd` as it is when
/// it has no `|` outside quotes or only a `||`. `None` for a last stage that is anything else.
fn head_pipe(cmd: &str) -> Option<(&str, Option<u64>)> {
    let bytes = cmd.as_bytes();
    let mut quote = None;
    let mut bar = None;
    for (i, &b) in bytes.iter().enumerate() {
        match (quote, b) {
            (Some(q), _) if b == q => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') => quote = Some(b),
            (None, b'|') => bar = Some(i),
            _ => {}
        }
    }
    let Some(i) = bar.filter(|&i| i > 0 && bytes[i - 1] != b'|') else {
        return Some((cmd, None));
    };
    let stage = match plain_segments(&cmd[i + 1..], false)?[..] {
        [one] => shell_words(one),
        _ => return None,
    };
    if !stage.first().is_some_and(|w| lead_is(w, "head")) {
        return None;
    }
    match count_and_file(&stage[1..])? {
        (Count::Lines(n), None) if n > 0 => Some((&cmd[..i], Some(n))),
        _ => None,
    }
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

/// The line count (10 when none is given) and the one file, if any, of `head` or `tail`
/// arguments: `-n N`, `-nN`, `-n+K`, `--lines=N`, `--lines N`, `-N`, and `-q`, `-v`; any other
/// option (`-c` counts bytes, `-f` follows) or a second file gives `None`.
fn count_and_file(args: &[String]) -> Option<(Count, Option<&String>)> {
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
    Some((count, file))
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
        let read = |v: Value| whole_read("Read", &v).map(|r| r.path);
        assert_eq!(
            read(json!({"file_path": "/r/a.ts"})).as_deref(),
            Some("/r/a.ts")
        );
        assert_eq!(read(json!({"file_path": "/r/a.ts", "limit": 5})), None);
        assert_eq!(read(json!({"file_path": "/r/a.ts", "offset": 5})), None);
        let bash = |c: &str| whole_read("Bash", &json!({ "command": c })).map(|r| (r.path, r.cd));
        let s = |p: &str, cd: &[&str]| {
            Some((p.to_string(), cd.iter().map(|d| d.to_string()).collect()))
        };
        assert_eq!(bash("cat src/a.ts"), s("src/a.ts", &[]));
        assert_eq!(bash("cat.exe a.ts"), s("a.ts", &[]));
        assert_eq!(bash("cat \"a b.ts\""), s("a b.ts", &[]));
        assert_eq!(bash("cat -n 'a.ts'"), s("a.ts", &[]));
        // Decision 0048, 2026-12-05: the whole reads of `file_read`, after `cd` and assignments.
        assert_eq!(bash("cd x && cat a.ts"), s("a.ts", &["x"]));
        assert_eq!(bash("W=/r; cat $W/src/a.ts"), s("/r/src/a.ts", &[]));
        assert_eq!(bash("W=/r; cd \"$W\" && cat a.ts"), s("a.ts", &["/r"]));
        // A range, or no one file.
        for cmd in [
            "cat a.ts | head -40",
            "cat a.ts b.ts",
            "cat a.ts > b.ts",
            "cat a.ts | grep -c x",
            "cat a.ts && pnpm build",
            "cat a.ts; git log -p",
            "head a.ts",
            "sed -n '1,$p' a.ts",
            "cat $W/a.ts",
        ] {
            assert_eq!(bash(cmd), None, "{cmd}");
        }
        let ps = json!({"command": "cat a.ts"});
        assert_eq!(
            whole_read("PowerShell", &ps).map(|r| r.path).as_deref(),
            Some("a.ts")
        );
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
            "cat a.ts | grep -n x",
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
        // The whole read of the shared rules: what `file_read` takes as all of one file, with
        // no option (decision 0048, 2026-12-05: `Get-Content`, `gc`, `type` and `cd`-like
        // segments too).
        let ps_whole = |c: &str| whole_read("PowerShell", &json!({ "command": c })).map(|r| r.path);
        assert_eq!(ps_whole("cat a.ts").as_deref(), Some("a.ts"));
        assert_eq!(ps_whole("Get-Content a.ts").as_deref(), Some("a.ts"));
        assert_eq!(ps_whole("Set-Location x; gc a.ts").as_deref(), Some("a.ts"));
        assert_eq!(ps_whole("cat a.ts -Tail:20"), None);
        assert_eq!(ps_whole("cat -TotalCount:50 a.ts"), None);
        assert_eq!(ps_whole("cat -n a.ts"), None);
        let bash = json!({"command": "cat -n a.ts"});
        assert_eq!(
            whole_read("Bash", &bash).map(|r| r.path).as_deref(),
            Some("a.ts")
        );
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

    /// Decision 0048, 2026-12-05: assignments before the read, and their variables in later
    /// values, `cd` folders and the read's path.
    #[test]
    fn shell_reads_after_assignments() {
        let read =
            |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| (r.path, r.cd, r.lines));
        let s = |p: &str, cd: &[&str], l: Lines| {
            Some((p.to_string(), cd.iter().map(|d| d.to_string()).collect(), l))
        };
        let lines = Lines::Range(20, 40);
        assert_eq!(
            read("W=D:/x/wt; sed -n 20,40p $W/src/a.ts"),
            s("D:/x/wt/src/a.ts", &[], lines)
        );
        assert_eq!(
            read("W=D:/x/wt && sed -n 20,40p ${W}/src/a.ts"),
            s("D:/x/wt/src/a.ts", &[], lines)
        );
        assert_eq!(
            read("W=D:/x/wt; R=$W/src/mod; sed -n 20,40p \"$R/b.ts\""),
            s("D:/x/wt/src/mod/b.ts", &[], lines)
        );
        // Several in one segment, each seeing the ones before it; `export`.
        assert_eq!(
            read("W=/r R=${W}/src; export S=$R/mod; cat $S/b.ts"),
            s("/r/src/mod/b.ts", &[], Lines::Whole)
        );
        assert_eq!(
            read("W=\"D:/x/wt\"; cd $W && cat src/a.ts"),
            s("src/a.ts", &["D:/x/wt"], Lines::Whole)
        );
        // Quoted values: spaces kept, single quotes put nothing in.
        assert_eq!(
            read("W='C:/My Dir'; cd \"$W\" && head -5 'a.ts'"),
            s("a.ts", &["C:/My Dir"], Lines::Range(1, 5))
        );
        assert_eq!(read("W=x; cat '$W/a.ts'"), s("$W/a.ts", &[], Lines::Whole));
        assert_eq!(read("W=; cat a$W.ts"), s("a.ts", &[], Lines::Whole));
        assert_eq!(read("W=/r; cat \"$W/a$\""), s("/r/a$", &[], Lines::Whole));
        // The last assignment of a name holds.
        assert_eq!(
            read("W=/a; W=/b; tail -n 3 $W/x.ts"),
            s("/b/x.ts", &[], Lines::Tail(3))
        );
        for cmd in [
            // A variable not assigned, the environment's included.
            "sed -n 1,5p $W/a.ts",
            "cat $HOME/a.ts",
            "W=$TEMP/x; cat $W/a.ts",
            "W=/r; cat $R/a.ts",
            // A substitution or another `$` form.
            "W=$(pwd); cat $W/a.ts",
            "W=`pwd`; cat $W/a.ts",
            "W=/r; cat ${W:-/x}/a.ts",
            "cat $1",
            "cat \"$?\"",
            "W=/r; cat \"\\$W/a.ts\"",
            // A value with a space, put in outside quotes: bash splits it.
            "W='C:/My Dir'; cat $W/a.ts",
            // Not plain assignments.
            "W+=x; cat a.ts",
            "export; cat a.ts",
            "W=/r ls; cat a.ts",
            "W=/r cat $W/a.ts",
            "W=/x; W=/r cat $W/a.ts",
            "W=/a; W=$NOPE/b; cat $W/c.ts",
            // Audit 43: variables bash gives a meaning of its own.
            "IFS=/; cat a.ts",
            "_=/r; cat $_/a.ts",
            "CDPATH=/x; cd src && cat big.ts",
            "export HOME=/r; cat a.ts",
            "W=/r RANDOM=1; cat $W/a.ts",
            // An empty value put in outside quotes is no word: `cat` of nothing.
            "W=; cat $W",
        ] {
            assert_eq!(read(cmd), None, "{cmd}");
        }
        // Audit 43: a `cd` whose folder comes out empty is a bare `cd`, to the home folder.
        assert_eq!(
            read("W=; cd $W && cat src/big.ts"),
            s("src/big.ts", &["~"], Lines::Whole)
        );
        // PowerShell is unchanged: no assignments, and `$x` is kept as written.
        let ps = |c: &str| file_read("PowerShell", &json!({ "command": c })).map(|r| r.path);
        assert_eq!(ps("W=x; cat a.ts"), None);
        assert_eq!(ps("cat $W/a.ts").as_deref(), Some("$W/a.ts"));
    }

    /// Decision 0048, 2026-12-05: a last stage `| head -N` keeps the read's first `N` lines.
    #[test]
    fn shell_reads_through_head() {
        let read = |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| (r.path, r.lines));
        let s = |l: Lines| Some(("a.ts".to_string(), l));
        assert_eq!(read("cat a.ts | head -40"), s(Lines::Range(1, 40)));
        assert_eq!(read("cat a.ts | head"), s(Lines::Range(1, 10)));
        assert_eq!(
            read("sed -n 1,200p a.ts | head -50"),
            s(Lines::Range(1, 50))
        );
        assert_eq!(
            read("sed -n 100,120p a.ts | head -n 50"),
            s(Lines::Range(100, 120))
        );
        assert_eq!(
            read("sed -n '100,$p' a.ts | head --lines=5"),
            s(Lines::Range(100, 104))
        );
        assert_eq!(read("head -n 30 a.ts | head -5"), s(Lines::Range(1, 5)));
        assert_eq!(
            read("tail -n +300 a.ts | head -20"),
            s(Lines::Range(300, 319))
        );
        assert_eq!(read("tail -5 a.ts | head -20"), s(Lines::Tail(5)));
        assert_eq!(
            read("W=/r; cd $W && cat a.ts | head -3").map(|r| r.1),
            Some(Lines::Range(1, 3))
        );
        assert_eq!(
            read("cat 'a|b.ts' | head -2").map(|r| r.1),
            Some(Lines::Range(1, 2))
        );
        // `plain` is the read's own: `head` keeps lines as they are.
        let plain = |c: &str| file_read("Bash", &json!({ "command": c })).map(|r| r.plain);
        assert_eq!(plain("cat a.ts | head -5"), Some(true));
        assert_eq!(plain("cat -n a.ts | head -5"), Some(false));
        for cmd in [
            "tail -50 a.ts | head -5",
            "cat a.ts | head -5 b.ts",
            "cat a.ts | head -c 100",
            "cat a.ts | head -n 0",
            "cat a.ts | tail -5",
            "cat a.ts | grep x | head -5",
            "cat a.ts | head -5 | head -2",
            "cat a.ts | head -5 > out.txt",
            "cat a.ts | head -5; ls",
            "cat a.ts | head -5 &",
            "cat a.ts |& head -5",
            "cat a.ts || head -5",
            "| head -5",
            "cat a.ts | head $N",
        ] {
            assert_eq!(read(cmd), None, "{cmd}");
        }
        assert_eq!(
            file_read("PowerShell", &json!({"command": "cat a.ts | head -5"})),
            None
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

    /// Decision 0048, 2026-12-05: the post-tool hook and the follow check see the folder and the
    /// file through the variables assigned before the command; another `$` word stays as
    /// written.
    #[test]
    fn shell_args_put_in_assigned_variables() {
        let s = |v: &[&str]| v.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        assert_eq!(
            shell_args("W=D:/x/wt; R=$W/src; sed -n 1,5p \"$R/a.ts\""),
            (s(&[]), s(&["-n", "1,5p", "D:/x/wt/src/a.ts"]))
        );
        assert_eq!(
            shell_args("export W='C:/My Dir' && cd \"$W\" && cat \"${W}/a.ts\""),
            (s(&["C:/My Dir"]), s(&["C:/My Dir/a.ts"]))
        );
        assert_eq!(
            shell_args("cd $HOME && cat $X/a.ts"),
            (s(&["$HOME"]), s(&["$X/a.ts"]))
        );
        assert_eq!(raw_words(" a 'b c'd  \"e\" "), ["a", "'b c'd", "\"e\""]);
        // Audit 43: the command's own `NAME=value` words are its alone, after its arguments'
        // variables are put in; a value not known makes its name unknown.
        assert_eq!(shell_args("W=/r cat $W/a.ts"), (s(&[]), s(&["$W/a.ts"])));
        assert_eq!(
            shell_args("W=/x; W=/r cat $W/a.ts"),
            (s(&[]), s(&["/x/a.ts"]))
        );
        assert_eq!(
            shell_args("W=/a; W=$NOPE/b; cat $W/c.ts"),
            (s(&[]), s(&["$W/c.ts"]))
        );
        assert_eq!(
            shell_args("W=/a; V=/v W=$NOPE/b; cat $V/$W/c.ts"),
            (s(&[]), s(&["$V/$W/c.ts"]))
        );
        assert_eq!(
            shell_args("W=/a; V=/v W=$NOPE/b; cat $V/c.ts"),
            (s(&[]), s(&["/v/c.ts"]))
        );
        // Bash's own variables are not taken; an empty folder is a bare `cd`.
        assert_eq!(
            shell_args("CDPATH=/x; cd src && cat $CDPATH/a.ts"),
            (s(&["src"]), s(&["$CDPATH/a.ts"]))
        );
        assert_eq!(
            shell_args("W=; cd $W && cat a.ts"),
            (s(&["~"]), s(&["a.ts"]))
        );
    }
}
