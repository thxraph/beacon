//! What a tool call does, by the rules the pre-tool hook (`hook`, `hint`) and the misses report
//! (`misses`) share: the one plain name a search looks for, and the one file a call reads whole.
//! The built-in `Grep` and `Read`, and `Bash` and `PowerShell` as shells.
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
        } else if !(w.len() > 1 && w.starts_with('-')) {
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
            let lead = words.next()?;
            ["cd", "pushd", "Set-Location"]
                .iter()
                .any(|c| lead.eq_ignore_ascii_case(c))
                .then(|| words.next().unwrap_or("~"))
        })
        .collect()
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
            let lead = words.next()?;
            ["cd", "pushd", "Set-Location"]
                .iter()
                .any(|c| lead.eq_ignore_ascii_case(c))
                .then(|| words.next().unwrap_or_else(|| "~".to_string()))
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
/// or a shell command line that is one `cat` of one file (options such as `-n` are fine) and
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
