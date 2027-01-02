use crate::filekind::{FileKind, classify};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::iter::Peekable;
use std::path::Path;

const TEST_WORDS: &[&str] = &["vitest", "jest", "pytest"];
const TEST_PHRASES: &[&str] = &[
    "tools/test",
    "pnpm test",
    "npm test",
    "pnpm run test",
    "npm run test",
    "cargo test",
];
const SEARCH_WORDS: &[&str] = &[
    "rg",
    "grep",
    "find",
    "fd",
    "ls",
    "Select-String",
    "Get-ChildItem",
];
const READ_WORDS: &[&str] = &["cat", "head", "tail", "Get-Content", "bat", "less"];
const SKIP_COMMANDS: &[&str] = &["cd", "pushd", "Set-Location", "export"];
const LABEL_SUBCOMMANDS: &[&str] = &["git", "pnpm", "npm", "npx", "cargo", "docker", "node"];
pub(crate) const EDIT_TOOLS: &[&str] = &["Edit", "Write", "NotebookEdit"];

#[derive(Default)]
pub struct Filter {
    /// ISO timestamp; keep records with timestamp >= since.
    pub since: Option<String>,
    /// Keep records whose cwd equals or is inside one of these; empty keeps all.
    pub cwd_prefixes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Read,
    Search,
    Test,
    Subagent,
    Mcp,
    Other,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Tokens {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl Tokens {
    /// Uncached + cache write + cache read.
    pub fn total_input(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }

    pub fn add(&mut self, o: &Tokens) {
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct Count {
    pub calls: u64,
    pub bytes: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct CategoryStats {
    pub calls: u64,
    pub bytes: u64,
    pub persisted: u64,
}

#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub struct DayStats {
    pub turns: u64,
    pub tokens: Tokens,
    pub tool_bytes: u64,
}

#[derive(Debug, Default)]
pub struct ReadStats {
    pub bytes_by_kind: BTreeMap<FileKind, u64>,
    /// Normalised path -> reads (`calls`) and bytes.
    pub files: BTreeMap<String, Count>,
    pub same_file: Count,
    pub same_range: Count,
}

#[derive(Debug, Default)]
pub struct RunStats {
    pub turns: u64,
    pub tokens: Tokens,
    pub prompts: u64,
    pub compactions: u64,
    pub skipped: u64,
    pub first: Option<String>,
    pub last: Option<String>,
    pub tools: BTreeMap<String, Count>,
    pub categories: BTreeMap<Category, CategoryStats>,
    pub days: BTreeMap<String, DayStats>,
    pub reads: ReadStats,
    pub search_files: BTreeMap<FileKind, u64>,
    /// Bash/PowerShell leading-command label -> calls and output bytes.
    pub commands: BTreeMap<String, Count>,
    /// Image blocks in tool results; not in any byte count.
    pub images: u64,
}

pub(crate) struct Call {
    pub(crate) name: String,
    category: Category,
    /// For Read: normalised path, same-file repeat, same-range repeat.
    pub(crate) read: Option<(String, bool, bool)>,
    /// For Bash/PowerShell: the leading-command label.
    command: Option<String>,
}

pub fn summarize(path: &Path, filter: &Filter) -> anyhow::Result<RunStats> {
    let prefixes: Vec<String> = filter.cwd_prefixes.iter().map(|p| norm(p)).collect();
    let mut s = RunStats::default();
    let mut calls: HashMap<String, Call> = HashMap::new();
    // Normalised path -> (offset, limit) of each Read since the last edit.
    let mut history: HashMap<String, Vec<(Value, Value)>> = HashMap::new();
    // message.id -> (usage, day) of the last line seen that passed the filter.
    let mut usage: HashMap<String, (Tokens, String)> = HashMap::new();

    let mut reader = BufReader::new(File::open(path)?);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if reader.read_until(b'\n', &mut buf)? == 0 {
            break;
        }
        if buf.trim_ascii().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_slice::<Value>(&buf) else {
            s.skipped += 1;
            continue;
        };
        let kind = v["type"].as_str().unwrap_or("");
        if !matches!(kind, "assistant" | "user" | "system") {
            continue;
        }
        let ts = v["timestamp"].as_str().unwrap_or("");
        let keep = filter.since.as_deref().is_none_or(|since| ts >= since)
            && (prefixes.is_empty() || {
                let cwd = norm(v["cwd"].as_str().unwrap_or(""));
                prefixes.iter().any(|p| inside(&cwd, p))
            });
        let day = ts.get(..10).unwrap_or("").to_string();

        if kind == "assistant" {
            let msg = &v["message"];
            for block in blocks(&msg["content"]) {
                if block["type"] != "tool_use" {
                    continue;
                }
                let call = record_call(block, &mut history);
                if keep {
                    s.tools.entry(call.name.clone()).or_default().calls += 1;
                    s.categories.entry(call.category).or_default().calls += 1;
                    if let Some(label) = &call.command {
                        s.commands.entry(label.clone()).or_default().calls += 1;
                    }
                    if let Some((p, same_file, same_range)) = &call.read {
                        s.reads.files.entry(p.clone()).or_default().calls += 1;
                        s.reads.same_file.calls += *same_file as u64;
                        s.reads.same_range.calls += *same_range as u64;
                    }
                }
                if let Some(id) = block["id"].as_str() {
                    calls.insert(id.to_string(), call);
                }
            }
            if let (true, Some(id)) = (keep, msg["id"].as_str()) {
                let u = &msg["usage"];
                let n = |k: &str| u[k].as_u64().unwrap_or(0);
                let t = Tokens {
                    input: n("input_tokens"),
                    cache_write: n("cache_creation_input_tokens"),
                    cache_read: n("cache_read_input_tokens"),
                    output: n("output_tokens"),
                };
                usage.insert(id.to_string(), (t, day.clone()));
            }
        }
        if !keep {
            continue;
        }
        if !ts.is_empty() {
            if s.first.as_deref().is_none_or(|f| ts < f) {
                s.first = Some(ts.to_string());
            }
            if s.last.as_deref().is_none_or(|l| ts > l) {
                s.last = Some(ts.to_string());
            }
        }
        if kind == "system" && v["subtype"] == "compact_boundary" {
            s.compactions += 1;
        }
        if kind != "user" {
            continue;
        }
        let content = &v["message"]["content"];
        let results: Vec<&Value> = blocks(content)
            .filter(|b| b["type"] == "tool_result")
            .collect();
        let tur = &v["toolUseResult"];
        if results.is_empty() {
            if v["origin"]["kind"] == "human"
                && v["isMeta"] != true
                && v["isCompactSummary"] != true
                && tur.is_null()
            {
                s.prompts += 1;
            }
            continue;
        }
        for (i, r) in results.into_iter().enumerate() {
            s.images += blocks(&r["content"])
                .filter(|b| b["type"] == "image")
                .count() as u64;
            let Some(call) = r["tool_use_id"].as_str().and_then(|id| calls.get(id)) else {
                continue;
            };
            let bytes = result_bytes(&r["content"]);
            let t = s.tools.entry(call.name.clone()).or_default();
            t.bytes += bytes;
            let c = s.categories.entry(call.category).or_default();
            c.bytes += bytes;
            s.days.entry(day.clone()).or_default().tool_bytes += bytes;
            if let Some(label) = &call.command {
                s.commands.entry(label.clone()).or_default().bytes += bytes;
            }
            if let Some((p, same_file, same_range)) = &call.read {
                *s.reads.bytes_by_kind.entry(classify(p)).or_default() += bytes;
                s.reads.files.entry(p.clone()).or_default().bytes += bytes;
                if *same_file {
                    s.reads.same_file.bytes += bytes;
                }
                if *same_range {
                    s.reads.same_range.bytes += bytes;
                }
            }
            // toolUseResult describes one result; attach it to the first only.
            if i == 0 {
                c.persisted += tur["persistedOutputSize"].as_u64().unwrap_or(0);
                if call.category == Category::Search {
                    for f in tur["filenames"].as_array().into_iter().flatten() {
                        if let Some(f) = f.as_str() {
                            *s.search_files.entry(classify(f)).or_default() += 1;
                        }
                    }
                }
            }
        }
    }

    for (t, day) in usage.into_values() {
        s.turns += 1;
        s.tokens.add(&t);
        let d = s.days.entry(day).or_default();
        d.turns += 1;
        d.tokens.add(&t);
    }
    Ok(s)
}

pub(crate) fn record_call(
    block: &Value,
    history: &mut HashMap<String, Vec<(Value, Value)>>,
) -> Call {
    let name = block["name"].as_str().unwrap_or("").to_string();
    let input = &block["input"];
    let mut read = None;
    if name == "Read" {
        let p = norm(input["file_path"].as_str().unwrap_or(""));
        let range = (input["offset"].clone(), input["limit"].clone());
        let earlier = history.entry(p.clone()).or_default();
        let same_file = !earlier.is_empty();
        let same_range = earlier.contains(&range);
        earlier.push(range);
        read = Some((p, same_file, same_range));
    } else if EDIT_TOOLS.contains(&name.as_str()) {
        let p = input["file_path"]
            .as_str()
            .or(input["notebook_path"].as_str());
        if let Some(p) = p {
            history.remove(&norm(p));
        }
    }
    let command = matches!(name.as_str(), "Bash" | "PowerShell")
        .then(|| command_label(input["command"].as_str().unwrap_or("")));
    Call {
        category: category(&name, input),
        name,
        read,
        command,
    }
}

pub fn category(name: &str, input: &Value) -> Category {
    match name {
        "Read" => Category::Read,
        "Grep" | "Glob" => Category::Search,
        "Agent" | "Task" => Category::Subagent,
        "Bash" | "PowerShell" => command_category(input["command"].as_str().unwrap_or("")),
        _ if name.starts_with("mcp__") => Category::Mcp,
        _ => Category::Other,
    }
}

/// Whether a shell command line runs tests by its leading commands only, for the post-tool
/// hook's `test` rows (decision 0084): each stage (split on `;`, `&`, `|` and line breaks
/// outside quotes) is a test run when its command (after `NAME=value` words, the wrappers
/// `time`, `env`, `nice` and `timeout <duration>`, and `beacon run [options] --`) is one of
/// `TEST_WORDS` or a `tools/test` script, or a runner (`cargo`, `npm`, `pnpm`, `yarn`, `bun`,
/// `npx`, `bunx`, `uv`, `python`) whose first word that is not an option, or the word after
/// `run`, `exec` or `x`, is `test` or one of `TEST_WORDS`. A test word in an argument, such as a
/// commit message (`git commit -m "fix vitest config"`), does not count, nor does `dotnet test`:
/// its row would silence other languages' tests. The reports keep `command_category`, which
/// matches anywhere.
///
/// A line continued by `\`, or by PowerShell's backtick, is one line.
///
/// Of a command line that `failed`, a test counts only when nothing but `cd`, `export`,
/// `source`, `.` or `set` stands before it in its chain of `&&` and `|`: any other command there
/// may be what failed, with no test run. After `set -e` or an `exit`, `;` and a line break carry
/// the chain too.
pub(crate) fn is_test_run(cmd: &str, failed: bool) -> bool {
    let mut cmd = cmd.replace("\r\n", "\n");
    // A space or an operator stands before a continuation: none before the last `\` of a Windows
    // path, or a shell's closing backtick.
    for (end, joined) in [
        (" \\\n", " "),
        ("&\\\n", "&"),
        ("|\\\n", "|"),
        (" `\n", " "),
    ] {
        cmd = cmd.replace(end, joined);
    }
    // What stands between the last command and the next one, but for line breaks.
    let mut join = String::new();
    let (mut stops, mut after_another) = (false, false);
    stages(&cmd).into_iter().any(|(before, stage)| {
        join.extend(before.filter(|&c| c != '\n'));
        // A subshell's parentheses are no part of its commands.
        let stage = stage.trim_matches(|c: char| c == '(' || c == ')' || c.is_whitespace());
        // A comment is no command: what joined the one before it still stands.
        if stage.is_empty() || stage.starts_with('#') {
            return false;
        }
        // `|| exit` ends the line at a failure, and the chain stays as it was before it.
        if join == "||" && stage.split_whitespace().next() == Some("exit") {
            stops = true;
            join.clear();
            return false;
        }
        after_another &= match join.as_str() {
            "&&" | "|" => true,
            "" | ";" => stops,
            _ => false,
        };
        join.clear();
        let counts = !(failed && after_another) && stage_runs_tests(stage);
        // Nothing for a `cd` or an `export` (`first_stage`).
        after_another |= first_stage(stage)
            .first()
            .is_some_and(|w| !matches!(*w, "source" | "." | "set"));
        stops |= stops_at_failure(stage);
        counts
    })
}

/// Whether a stage makes its line end at a failure: `set -e`, or it holds an `exit`.
fn stops_at_failure(stage: &str) -> bool {
    let mut words = stage.split_whitespace().peekable();
    let flag = |w: &str| w == "errexit" || w.starts_with('-') && w.contains('e');
    match words.next_if_eq(&"set") {
        Some(_) => words.any(flag),
        None => words.any(|w| w == "exit"),
    }
}

/// Whether one stage of a command line is a test run (`is_test_run`).
fn stage_runs_tests(stage: &str) -> bool {
    let mut words = stage
        .split_whitespace()
        .map(|w| w.trim_matches(['"', '\'']))
        .skip_while(|w| is_assignment(w))
        .peekable();
    let mut lead = None;
    while let Some(w) = words.next() {
        match program(w).as_str() {
            "time" | "env" | "nice" => continue,
            "timeout" => {
                words
                    .next_if(|w| w.starts_with('-') || w.starts_with(|c: char| c.is_ascii_digit()));
                continue;
            }
            "beacon" if past_beacon_run(&mut words) => continue,
            _ => {
                lead = Some(w);
                break;
            }
        }
    }
    let Some(lead) = lead else {
        return false;
    };
    let name = program(lead);
    let test_word = |w: &str| w == "test" || TEST_WORDS.contains(&program(w).as_str());
    if TEST_WORDS.contains(&name.as_str()) || lead.contains("tools/test") {
        return true;
    }
    const RUNNERS: &[&str] = &[
        "cargo", "npm", "pnpm", "yarn", "bun", "npx", "bunx", "uv", "python", "python3", "py",
    ];
    if !RUNNERS.contains(&name.as_str()) {
        return false;
    }
    let mut words = words.filter(|w| !w.starts_with('-'));
    match words.next() {
        Some("run" | "exec" | "x") => words.next().is_some_and(test_word),
        Some(w) => test_word(w),
        None => false,
    }
}

/// When `words`, those after a `beacon`, start with `run`: takes it, its options and `--`, so
/// that the command it runs is next. With options and no `--` (`--from-log`) it runs none, and
/// all is taken.
fn past_beacon_run<'a>(words: &mut Peekable<impl Iterator<Item = &'a str>>) -> bool {
    if words.next_if_eq(&"run").is_none() {
        return false;
    }
    if words.peek().is_some_and(|w| w.starts_with('-')) {
        words.find(|w| *w == "--");
    }
    true
}

/// A command word as a program's name: without its folder and `.exe` or `.cmd`, lower-cased.
fn program(word: &str) -> String {
    let name = word
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(word)
        .to_lowercase();
    name.strip_suffix(".exe")
        .or_else(|| name.strip_suffix(".cmd"))
        .map(str::to_string)
        .unwrap_or(name)
}

/// The stages of a command line, each with the character that split it off: split on `;`, `&`,
/// `|` and line breaks outside single and double quotes, but not on the `&` of `2>&1`.
fn stages(cmd: &str) -> Vec<(Option<char>, &str)> {
    let (mut out, mut start, mut quote, mut before) = (Vec::new(), 0, None, None);
    for (i, c) in cmd.char_indices() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '&') if cmd[..i].ends_with('>') => {}
            (None, ';' | '&' | '|' | '\n') => {
                out.push((before, &cmd[start..i]));
                before = Some(c);
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push((before, &cmd[start..]));
    out
}

fn command_category(cmd: &str) -> Category {
    let test_word = cmd
        .split(|c: char| !(c.is_alphanumeric() || "_-./".contains(c)))
        .any(|w| {
            TEST_WORDS
                .iter()
                .any(|t| w == *t || w.ends_with(&format!("/{t}")))
        });
    if test_word || TEST_PHRASES.iter().any(|p| cmd.contains(p)) {
        return Category::Test;
    }
    let stage = first_stage(cmd);
    let lead = leading(&stage);
    let is = |list: &[&str]| list.iter().any(|l| lead.eq_ignore_ascii_case(l));
    if is(SEARCH_WORDS) || (lead == "git" && stage.get(1) == Some(&"grep")) {
        Category::Search
    } else if is(READ_WORDS) || (lead == "sed" && stage.iter().any(|w| w.starts_with("-n"))) {
        Category::Read
    } else {
        Category::Other
    }
}

/// Leading command, lower-cased, plus the subcommand for tools like `git`.
fn command_label(cmd: &str) -> String {
    let stage = first_stage(cmd);
    let lead = leading(&stage);
    match stage.get(1) {
        _ if lead.is_empty() => "(none)".into(),
        Some(next) if LABEL_SUBCOMMANDS.contains(&lead.as_str()) && !next.starts_with('-') => {
            format!("{lead} {next}")
        }
        _ => lead,
    }
}

/// Words of the first pipeline stage of the first segment (split on `&&`,
/// `||`, `;`, newlines) that is not `cd`-like, without leading `NAME=value`.
pub(crate) fn first_stage(cmd: &str) -> Vec<&str> {
    let segments = cmd
        .split(['\n', ';'])
        .flat_map(|s| s.split("&&"))
        .flat_map(|s| s.split("||"));
    for seg in segments {
        let stage = seg.split('|').next().unwrap_or("");
        let words: Vec<&str> = stage
            .split_whitespace()
            .skip_while(|w| is_assignment(w))
            .collect();
        match words.first() {
            Some(w) if !SKIP_COMMANDS.iter().any(|c| w.eq_ignore_ascii_case(c)) => return words,
            _ => continue,
        }
    }
    Vec::new()
}

fn is_assignment(word: &str) -> bool {
    word.split_once('=').is_some_and(|(name, _)| {
        !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// First word without its directory prefix, lower-cased.
pub(crate) fn leading(stage: &[&str]) -> String {
    stage
        .first()
        .and_then(|w| w.rsplit(['/', '\\']).next())
        .unwrap_or("")
        .to_lowercase()
}

/// Iterates the blocks of a content field that may be a string or a list.
pub(crate) fn blocks(content: &Value) -> impl Iterator<Item = &Value> {
    content.as_array().into_iter().flatten()
}

pub(crate) fn result_bytes(content: &Value) -> u64 {
    match content {
        Value::String(s) => s.len() as u64,
        _ => blocks(content)
            .filter(|b| b["type"] == "text")
            .map(|b| b["text"].as_str().map_or(0, |t| t.len() as u64))
            .sum(),
    }
}

/// Lowercase with `/` separators and no trailing `/`.
pub fn norm(path: &str) -> String {
    path.to_lowercase()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_string()
}

pub(crate) fn inside(cwd: &str, prefix: &str) -> bool {
    cwd.strip_prefix(prefix)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_test_run_is_told_by_the_leading_command_only() {
        for run in [
            "cargo test --test it stop::",
            "cd sub && npx vitest run src/a.test.ts",
            "npm run test",
            "pnpm exec vitest",
            "python -m pytest -q",
            "FOO=1 pytest tests",
            "timeout 600 cargo test",
            "./node_modules/.bin/vitest run",
            "uv run pytest",
            "./tools/test --fast",
            "git status; cargo test 2>&1 | tail -5",
            "beacon run -- npx vitest run",
            "beacon run --timeout 600 --json -- cargo test",
            "timeout 5 beacon.exe run -- npx jest",
        ] {
            assert!(is_test_run(run, false), "{run}");
        }
        for other in [
            "git commit -m \"fix vitest config\"",
            "git commit -m 'a; cargo test'",
            "cargo build",
            "echo cargo test",
            "grep -rn vitest src",
            "npm install vitest",
            "cat tests/test.rs",
            "beacon run -- cargo build",
            "beacon run --from-log test.log --exit 1",
            "dotnet test",
            "beacon run -- dotnet test",
        ] {
            assert!(!is_test_run(other, false), "{other}");
        }
    }

    #[test]
    fn a_failed_command_line_ran_its_test_only_when_no_other_command_stands_before_it() {
        for run in [
            "npm test",
            "cd web && npm test",
            "export CI=1 && cd web && npx vitest run 2>&1 | tail -5",
            "cd web 2>&1 &&\n  cargo test",
            "cargo test && cargo build",
            "npm run lint; npm test",
            "npm run lint\nnpm test",
            "npm run lint || npm test",
            "source .venv/bin/activate && pytest",
            ". .venv/bin/activate && pytest -q",
            "set -e; cd web; npm test",
            "set -euo pipefail\ncd web\nnpm test",
            "set -x; npm run lint; npm test",
            "VERSION=`cat VERSION`\nnpm test",
            "cd .\\web\\\nnpm test",
            "cd web || exit 1; npm test",
            "npm run lint; npm test; exit $?",
            "(cd web && npx vitest run)",
            "(cd web && npm test)",
            "cd web &&\n# the unit tests\nnpm test",
            "npm run lint\n# the unit tests\nnpm test",
        ] {
            assert!(is_test_run(run, true), "{run}");
        }
        for other in [
            "npm run lint && npm test",
            "cargo build 2>&1 && cargo test",
            "cd web && npm run lint &&\nnpm test",
            "npm run build | tail -5 && npm test",
            "npm run lint && \\\n  npm test",
            "npm run lint &&\\\r\nnpm test",
            "npm run lint && `\n  npm test",
            "set -e; npm run lint; npm test",
            "set -o errexit\nnpm run lint\nnpm test",
            "npm run lint || exit 1; npm test",
            "(npm run lint && npm test)",
            "npm run lint && # then the tests\nnpm test",
        ] {
            assert!(is_test_run(other, false), "{other}");
            assert!(!is_test_run(other, true), "{other}");
        }
    }

    use std::io::Write;

    fn run(lines: &[&str], filter: &Filter) -> RunStats {
        let path = std::env::temp_dir().join(format!(
            "beacon-transcript-{}-{:?}.jsonl",
            std::process::id(),
            std::thread::current().id()
        ));
        let mut f = File::create(&path).unwrap();
        for l in lines {
            writeln!(f, "{l}").unwrap();
        }
        drop(f);
        let s = summarize(&path, filter).unwrap();
        std::fs::remove_file(&path).unwrap();
        s
    }

    fn all() -> Filter {
        Filter::default()
    }

    fn assistant(id: &str, ts: &str, cwd: &str, blocks: &str) -> String {
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","cwd":"{cwd}","message":{{"id":"{id}","usage":{{"input_tokens":1,"output_tokens":2,"cache_creation_input_tokens":10,"cache_read_input_tokens":100}},"content":[{blocks}]}}}}"#
        )
    }

    fn tool_use(id: &str, name: &str, input: &str) -> String {
        format!(r#"{{"type":"tool_use","id":"{id}","name":"{name}","input":{input}}}"#)
    }

    fn result(id: &str, content: &str, tur: &str) -> String {
        format!(
            r#"{{"type":"user","timestamp":"2026-11-10T09:00:02.000Z","cwd":"/r","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":{content}}}]}},"toolUseResult":{tur}}}"#
        )
    }

    const TS: &str = "2026-11-10T09:00:01.000Z";

    #[test]
    fn usage_counted_once_per_message_id() {
        let a = assistant("m1", TS, "/r", r#"{"type":"text","text":"hi"}"#);
        let b = assistant("m1", TS, "/r", &tool_use("t1", "Read", "{}"));
        let s = run(&[&a, &b], &all());
        assert_eq!(s.turns, 1);
        assert_eq!(
            s.tokens,
            Tokens {
                input: 1,
                cache_write: 10,
                cache_read: 100,
                output: 2
            }
        );
        assert_eq!(s.tools["Read"].calls, 1);
        assert_eq!(s.days["2026-11-10"].turns, 1);
    }

    #[test]
    fn result_content_as_string_and_as_blocks() {
        let a = assistant(
            "m1",
            TS,
            "/r",
            &format!(
                "{},{}",
                tool_use("t1", "Grep", "{}"),
                tool_use("t2", "Glob", "{}")
            ),
        );
        let r1 = result(
            "t1",
            r#""abcd""#,
            r#"{"filenames":["src/a.rs","README.md"]}"#,
        );
        let r2 = result(
            "t2",
            r#"[{"type":"text","text":"abc"},{"type":"image","source":{}},{"type":"text","text":"de"}]"#,
            "null",
        );
        let s = run(&[&a, &r1, &r2], &all());
        assert_eq!(s.tools["Grep"].bytes, 4);
        assert_eq!(s.tools["Glob"].bytes, 5);
        assert_eq!(s.categories[&Category::Search].bytes, 9);
        assert_eq!(s.search_files[&FileKind::Code], 1);
        assert_eq!(s.search_files[&FileKind::Docs], 1);
    }

    #[test]
    fn tool_use_result_as_plain_string() {
        let a = assistant(
            "m1",
            TS,
            "/r",
            &tool_use("t1", "Bash", r#"{"command":"ls"}"#),
        );
        let r = result("t1", r#""Error: boom""#, r#""Error: boom""#);
        let s = run(&[&a, &r], &all());
        assert_eq!(s.categories[&Category::Search].bytes, 11);
        assert_eq!(s.prompts, 0);
    }

    #[test]
    fn persisted_output_size_is_summed() {
        let a = assistant(
            "m1",
            TS,
            "/r",
            &tool_use("t1", "Bash", r#"{"command":"make"}"#),
        );
        let r = result("t1", r#""x""#, r#"{"persistedOutputSize":5000}"#);
        let s = run(&[&a, &r], &all());
        assert_eq!(s.categories[&Category::Other].persisted, 5000);
    }

    #[test]
    fn malformed_line_is_skipped_and_counted() {
        let a = assistant("m1", TS, "/r", "");
        let s = run(&["{not json", &a, ""], &all());
        assert_eq!(s.skipped, 1);
        assert_eq!(s.turns, 1);
    }

    #[test]
    fn prompts_and_compactions() {
        let p = r#"{"type":"user","timestamp":"2026-11-10T09:00:00.000Z","cwd":"/r","origin":{"kind":"human"},"message":{"content":"do it"}}"#;
        let meta = r#"{"type":"user","timestamp":"2026-11-10T09:00:00.000Z","cwd":"/r","origin":{"kind":"human"},"isMeta":true,"message":{"content":"x"}}"#;
        let summary = r#"{"type":"user","timestamp":"2026-11-10T09:00:00.000Z","cwd":"/r","origin":{"kind":"human"},"isCompactSummary":true,"message":{"content":"x"}}"#;
        let c = r#"{"type":"system","subtype":"compact_boundary","timestamp":"2026-11-10T09:00:00.000Z","cwd":"/r"}"#;
        let s = run(&[p, meta, summary, c], &all());
        assert_eq!(s.prompts, 1);
        assert_eq!(s.compactions, 1);
    }

    #[test]
    fn since_filter() {
        let a = assistant(
            "m1",
            "2026-11-01T00:00:00.000Z",
            "/r",
            &tool_use("t1", "Read", r#"{"file_path":"/r/a.rs"}"#),
        );
        let b = assistant("m2", "2026-11-10T00:00:00.000Z", "/r", "");
        let r = result("t1", r#""abc""#, "{}");
        let f = Filter {
            since: Some("2026-11-05T00:00:00.000Z".into()),
            ..all()
        };
        let s = run(&[&a, &b, &r], &f);
        assert_eq!(s.turns, 1);
        assert!(!s.tools.contains_key("Read") || s.tools["Read"].calls == 0);
        // The call is outside the window but its result is inside.
        assert_eq!(s.tools["Read"].bytes, 3);
        assert_eq!(s.first.as_deref(), Some("2026-11-10T00:00:00.000Z"));
    }

    #[test]
    fn cwd_filter_respects_segment_boundary() {
        let lines = [
            // JSON-escaped backslashes, as in the logs.
            assistant("m1", TS, r"D:\\Repo\\A", ""),
            assistant("m2", TS, "d:/repo/a/sub", ""),
            assistant("m3", TS, r"D:\\Repo\\AB", ""),
        ];
        let f = Filter {
            cwd_prefixes: vec!["d:\\repo\\a\\".into()],
            ..all()
        };
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        assert_eq!(run(&refs, &f).turns, 2);
    }

    #[test]
    fn bash_classification() {
        let c = |cmd: &str| category("Bash", &serde_json::json!({ "command": cmd }));
        assert_eq!(c("cd web && node_modules/.bin/vitest run"), Category::Test);
        assert_eq!(c("cargo test --lib"), Category::Test);
        assert_eq!(c("./tools/test --only x | grep FAIL"), Category::Test);
        assert_eq!(c("cd web && rg -n foo src | head -20"), Category::Search);
        assert_eq!(c("git grep -n foo"), Category::Search);
        assert_eq!(c("FOO=1 cat a.txt"), Category::Read);
        assert_eq!(c("sed -n '1,40p' a.ts"), Category::Read);
        assert_eq!(c("Get-Content a.txt | Select -First 5"), Category::Read);
        assert_eq!(c("cargo build 2>&1 | tail -5"), Category::Other);
        assert_eq!(c("git diff HEAD~1 | grep foo"), Category::Other);
        assert_eq!(c("sed -i s/a/b/ a.ts"), Category::Other);
        assert_eq!(c("cd x"), Category::Other);
        assert_eq!(category("mcp__x__y", &Value::Null), Category::Mcp);
    }

    #[test]
    fn leading_command_label() {
        assert_eq!(command_label("git diff --stat"), "git diff");
        assert_eq!(command_label("node --import tsx a.ts"), "node");
        assert_eq!(command_label("node_modules/.bin/vitest run"), "vitest");
        assert_eq!(command_label("cd x && Git status"), "git status");
        assert_eq!(command_label("cd x"), "(none)");
    }

    #[test]
    fn image_blocks_are_counted() {
        let a = assistant(
            "m1",
            TS,
            "/r",
            &tool_use("t1", "Read", r#"{"file_path":"/r/a.png"}"#),
        );
        let r = result(
            "t1",
            r#"[{"type":"image","source":{}},{"type":"text","text":"ab"},{"type":"image","source":{}}]"#,
            "{}",
        );
        let s = run(&[&a, &r], &all());
        assert_eq!(s.images, 2);
        assert_eq!(s.tools["Read"].bytes, 2);
    }

    #[test]
    fn repeat_reads() {
        let read = |id: &str, off: u32| {
            tool_use(
                id,
                "Read",
                &format!(r#"{{"file_path":"/r/A.rs","offset":{off},"limit":50}}"#),
            )
        };
        let edit = tool_use("e1", "Edit", r#"{"file_path":"/r/a.rs"}"#);
        let lines = [
            assistant("m1", TS, "/r", &read("t1", 1)),
            assistant("m2", TS, "/r", &read("t2", 1)), // same file, same range
            assistant("m3", TS, "/r", &read("t3", 60)), // same file only
            assistant("m4", TS, "/r", &edit),
            assistant("m5", TS, "/r", &read("t4", 1)), // reset by the edit
            result("t1", r#""1234""#, "{}"),
            result("t2", r#""12""#, "{}"),
            result("t3", r#""123""#, "{}"),
            result("t4", r#""1""#, "{}"),
        ];
        let refs: Vec<&str> = lines.iter().map(|s| s.as_str()).collect();
        let s = run(&refs, &all());
        assert_eq!(s.reads.same_file, Count { calls: 2, bytes: 5 });
        assert_eq!(s.reads.same_range, Count { calls: 1, bytes: 2 });
        assert_eq!(
            s.reads.files["/r/a.rs"],
            Count {
                calls: 4,
                bytes: 10
            }
        );
        assert_eq!(s.reads.bytes_by_kind[&FileKind::Code], 10);
    }
}
