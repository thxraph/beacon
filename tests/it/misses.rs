//! `beacon misses` through the built binary, on synthetic session logs and synthetic repos
//! indexed in a temp home.

use crate::common;

use beacon::store::{self, Store};
use common::{exe, git, init, write};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A fresh folder for one test as Beacon writes folders, and the Beacon home inside it.
fn folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(beacon::git::identity(&common::folder("misses", name).0).unwrap());
    (dir.clone(), dir.join("home"))
}

/// A committed repo at `dir/name`, indexed in `home` and listed in its repo list (`paused` or
/// active). Returns its folder as Beacon writes folders.
fn repo(dir: &Path, home: &Path, name: &str, files: &[(&str, &str)], paused: bool) -> String {
    let root = dir.join(name);
    for (path, text) in files {
        write(&root, path, text);
    }
    init(&root);
    git(&root, &["add", "."]);
    git(&root, &["commit", "-q", "-m", "one"]);
    let c = beacon::git::discover(&root).unwrap();
    let mut store = Store::open(&home.join("index.db")).unwrap();
    store::sync(&mut store, &c).unwrap();
    beacon::index::index_worktree(&mut store, &c).unwrap();
    beacon::registry::set(home, &c.common_dir, paused).unwrap();
    c.root
}

/// ISO-8601 UTC `hours` ago, as the logs write timestamps.
fn ago(hours: i64) -> String {
    beacon::report::iso(time::OffsetDateTime::now_utc() - time::Duration::hours(hours))
}

/// One synthetic transcript: tool calls and their results, all in one folder at one time.
struct Log {
    cwd: String,
    ts: String,
    lines: Vec<String>,
}

impl Log {
    fn new(cwd: &str, hours_ago: i64) -> Log {
        Log {
            cwd: cwd.to_string(),
            ts: ago(hours_ago),
            lines: Vec::new(),
        }
    }

    /// A call of `tool` with `input`, answered with `result`.
    fn call(&mut self, tool: &str, input: Value, result: &str) -> &mut Log {
        self.answered(tool, input, json!(result), false)
    }

    /// A call of `tool` with `input`, answered with the content `result`, an error when `error`.
    fn answered(&mut self, tool: &str, input: Value, result: Value, error: bool) -> &mut Log {
        let id = format!("toolu_{}", self.lines.len());
        self.lines.push(
            json!({
                "type": "assistant", "timestamp": self.ts, "cwd": self.cwd,
                "message": {"id": format!("msg_{}", self.lines.len()),
                    "usage": {"input_tokens": 1, "output_tokens": 1},
                    "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]},
            })
            .to_string(),
        );
        self.lines.push(
            json!({
                "type": "user", "timestamp": self.ts, "cwd": self.cwd,
                "message": {"content": [{"type": "tool_result", "tool_use_id": id,
                    "content": result, "is_error": error}]},
            })
            .to_string(),
        );
        self
    }

    fn bash(&mut self, command: &str, result: &str) -> &mut Log {
        self.call("Bash", json!({ "command": command }), result)
    }

    /// The record a compaction leaves in the log.
    fn compact(&mut self) -> &mut Log {
        self.lines.push(
            json!({"type": "system", "subtype": "compact_boundary", "timestamp": self.ts,
                "cwd": self.cwd})
            .to_string(),
        );
        self
    }

    fn write(&self, path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, self.lines.join("\n") + "\n").unwrap();
    }
}

fn misses(home: &Path, args: &[&str]) -> Output {
    Command::new(exe())
        .arg("misses")
        .args(args)
        .env("BEACON_HOME", home)
        .output()
        .unwrap()
}

/// Runs `beacon misses`, asserts it succeeded, and returns its stdout and the JSON it wrote.
fn report(home: &Path, args: &[&str]) -> (String, Value) {
    let out = misses(home, args);
    assert!(out.status.success(), "{out:?}");
    let stdout = String::from_utf8(out.stdout).unwrap();
    let md = PathBuf::from(stdout.trim_end().lines().last().unwrap());
    assert!(md.starts_with(home.join("reports")), "{}", md.display());
    let name = md.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        name.starts_with("misses-") && name.ends_with(".md"),
        "{name}"
    );
    // It prints the report it wrote, then the path.
    assert!(stdout.starts_with(&std::fs::read_to_string(&md).unwrap()));
    let v =
        serde_json::from_str(&std::fs::read_to_string(md.with_extension("json")).unwrap()).unwrap();
    (stdout, v)
}

fn repo_figures<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no repo {name} in {v}"))
}

fn big_file() -> String {
    (0..400)
        .map(|i| format!("export function bigThing{i}(value: number) {{ return value + {i}; }}\n"))
        .collect()
}

const BIG: usize = 20_000;

/// The temp home with three repos (shop and lib active, blog paused) and a logs folder with
/// every case of the brief.
fn fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, home) = folder(name);
    let big = big_file();
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal(items: number[]) {\n  return items.length;\n}\nexport const tax = 1;\n",
            ),
            ("src/big.ts", &big),
            (
                "src/small.ts",
                "export function smallHelper() {\n  return 1;\n}\n",
            ),
            (
                "src/cart.test.ts",
                "import { cartTotal } from './cart';\ntest('total', () => cartTotal([]));\n",
            ),
            ("README.md", "# Shop\n"),
        ],
        false,
    );
    let lib = repo(
        &dir,
        &home,
        "lib",
        &[(
            "src/lib.ts",
            "export function libThing() {\n  return 2;\n}\n",
        )],
        false,
    );
    let blog = repo(
        &dir,
        &home,
        "blog",
        &[(
            "src/post.ts",
            "export function postTitle() {\n  return 'p';\n}\n",
        )],
        true,
    );
    // A linked worktree of shop, never synced, whose folder is gone; git still records it.
    let wt = format!("{}/shop-wt", dir.to_string_lossy());
    git(
        Path::new(&shop),
        &["worktree", "add", "-q", &wt, "-b", "wt"],
    );
    std::fs::remove_dir_all(&wt).unwrap();

    let logs = dir.join("logs");
    let x = |n: usize| "x".repeat(n);
    // The file's text as `Read` returns it, its lines numbered.
    let big_result = format!("     1\t{}", x(BIG - 7));
    let file = |root: &str, path: &str| format!("{root}/{path}");

    let mut s1 = Log::new(&shop, 1);
    s1.bash("rg -n cartTotal src", &x(500)) // counted
        .bash("grep -rn \"cart.*Total\" src", &x(400)) // a regex
        .call("Grep", json!({"pattern": "\\bcartTotal\\b"}), &x(300)) // counted
        .bash("rg -w tax src", &x(50)) // three letters
        .bash("git grep -n notASymbol", &x(70)) // not a symbol
        .bash("cd src && grep -rn \"smallHelper\" .", &x(30)) // counted, after cd
        .bash("ls src | grep cartTotal", &x(10)) // grep is not the first command
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/big.ts")}),
            &big_result,
        ) // counted
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/big.ts"), "offset": 1, "limit": 50}),
            &x(2000),
        ) // ranged
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/small.ts")}),
            &x(100),
        ) // small
        .bash("cat src/big.ts", &big_result) // counted
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/big.ts")}),
            &big_result,
        ) // counted, and a repeat
        .call(
            "Read",
            json!({"file_path": file(&shop, "README.md")}),
            &big_result,
        ) // not code
        // Followed: the next file-touching call reads the file named.
        .call(
            "mcp__beacon__locate",
            json!({"query": "cart total"}),
            "src/cart.ts:1-3  function cartTotal(items: number[])  [abc1234]",
        )
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/cart.ts"), "offset": 1, "limit": 3}),
            &x(60),
        )
        // Not followed: five other files touched, the named one only sixth.
        .call(
            "mcp__beacon__locate",
            json!({"query": "big thing"}),
            "src/big.ts:1-1  function bigThing0(value: number)  [abc1234]",
        );
    for _ in 0..5 {
        s1.call(
            "Read",
            json!({"file_path": file(&shop, "src/small.ts"), "offset": 1, "limit": 2}),
            &x(20),
        );
    }
    s1.call(
        "Read",
        json!({"file_path": file(&shop, "src/big.ts"), "offset": 1, "limit": 5}),
        &x(200),
    )
    // No pointer lines.
    .call(
        "mcp__beacon__locate",
        json!({"query": "zzz"}),
        "no match for zzz",
    )
    // Followed through Beacon's read of a name in the answer.
    .call(
        "mcp__beacon__locate",
        json!({"query": "small helper"}),
        "src/small.ts:1-3  function smallHelper()  [abc1234]",
    )
    .call(
        "mcp__beacon__read",
        json!({"target": "smallHelper"}),
        &x(40),
    )
    // Counted among Beacon's calls by tool (decision 0079).
    .call(
        "mcp__beacon__occurrences",
        json!({"text": "smallHelper"}),
        &x(30),
    );
    s1.write(&logs.join("s1.jsonl"));

    // A subagent of s1 in the deleted worktree.
    Log::new(&wt, 1)
        .bash("rg cartTotal", &x(200))
        .call(
            "Read",
            json!({"file_path": file(&wt, "src/big.ts")}),
            &big_result,
        )
        .write(&logs.join("s1/subagents/agent-a1.jsonl"));
    // Outside any tracked repo, reading shop's files.
    Log::new(&dir.join("elsewhere").to_string_lossy(), 1)
        .bash("rg cartTotal", &x(999))
        .call(
            "Read",
            json!({"file_path": file(&shop, "src/big.ts")}),
            &big_result,
        )
        .write(&logs.join("s2.jsonl"));
    // In the paused repo.
    Log::new(&blog, 1)
        .bash("rg postTitle", &x(77))
        .write(&logs.join("s3.jsonl"));
    // In a folder under shop's root that does not exist.
    Log::new(&format!("{shop}/.claude/worktrees/gone/src"), 1)
        .call(
            "mcp__beacon__locate",
            json!({"query": "x"}),
            "nothing found",
        )
        .write(&logs.join("s4.jsonl"));
    // Three days ago in shop.
    Log::new(&shop, 72)
        .bash("rg smallHelper", &x(40))
        .write(&logs.join("s5.jsonl"));
    // In lib.
    Log::new(&lib, 1)
        .bash("rg libThing", &x(123))
        .write(&logs.join("s6.jsonl"));

    // The hooks' log: two note rows in shop, a known action, a paused repo's note, an old note.
    let state = home.join("state.db");
    drop(beacon::state::State::open(&state).unwrap());
    let conn = Connection::open(&state).unwrap();
    let now = beacon::note::now();
    let common = |root: &str| format!("{root}/.git");
    for (time, repo, action) in [
        (now, common(&shop), "hint-search"),
        (now, common(&shop), "hint-search"),
        (now, common(&shop), "read"),
        (now, common(&blog), "hint-read"),
        (now - 30 * 86_400, common(&shop), "hint-old"),
    ] {
        conn.execute(
            "INSERT INTO touch(time, session, repo, worktree, tool, action, path, bytes)
             VALUES (?1, 's', ?2, ?2, 'Grep', ?3, NULL, NULL)",
            params![time, repo, action],
        )
        .unwrap();
    }
    (dir, home, logs)
}

#[test]
fn counts_each_rule_per_repo_and_writes_the_report_and_json() {
    let (dir, home, logs) = fixture("main");
    let logs = logs.to_string_lossy().into_owned();
    let (text, v) = report(&home, &["--logs", &logs]);

    let shop = repo_figures(&v, "shop");
    assert_eq!(shop["indexed"], json!(true));
    // Rule 1: s1's three, the subagent's one, s5's one.
    assert_eq!(
        shop["searches"],
        json!({"count": 5, "bytes": 1070}),
        "{v:#}"
    );
    // Rule 2: s1's two Reads and one cat, the subagent's Read in the deleted worktree.
    assert_eq!(
        shop["whole_reads"],
        json!({"count": 4, "bytes": 4 * BIG}),
        "{v:#}"
    );
    // Rule 3: s1 read big.ts whole twice.
    assert_eq!(shop["repeat_reads"], json!({"count": 1, "bytes": BIG}));
    // Rule 4.
    assert_eq!(
        shop["locate"],
        json!({"calls": 5, "with_pointers": 3, "not_followed": 1}),
        "{v:#}"
    );
    // Rule 5: s1, s4 and s5; the subagent.
    assert_eq!(
        shop["runs"],
        json!({"main": 3, "main_with_beacon": 2, "subagent": 1, "subagent_with_beacon": 0})
    );
    assert_eq!(
        shop["beacon_calls"],
        json!({"locate": 5, "occurrences": 1, "read": 1})
    );

    let lib = repo_figures(&v, "lib");
    assert_eq!(lib["searches"], json!({"count": 1, "bytes": 123}));
    assert_eq!(v["repos"].as_array().unwrap().len(), 2, "blog is paused");
    assert_eq!(v["total"]["searches"], json!({"count": 6, "bytes": 1193}));
    assert_eq!(v["total"]["runs"]["main"], json!(4));
    assert_eq!(v["files_parsed"], json!(7));
    // The rules' numbers, for the page's headings.
    assert_eq!(
        [
            &v["max_definitions"],
            &v["large_read_bytes"],
            &v["follow_window"]
        ],
        [&json!(5), &json!(16_384), &json!(5)]
    );

    // The top lists, with Beacon's own answer for each name.
    let top = &v["top_names"][0];
    assert_eq!(top["name"], json!("cartTotal"));
    assert_eq!(top["repo"], json!("shop"));
    assert_eq!(top["searches"], json!(3));
    assert_eq!(top["definitions"], json!(1));
    assert_eq!(top["bytes"], json!(1000));
    // The size of Beacon's own answer, which holds the pointer to the definition.
    let store = Store::open_read_only(&home.join("index.db"))
        .unwrap()
        .unwrap();
    let c = beacon::git::discover(&dir.join("shop")).unwrap();
    let repo = beacon::profile::Repo::load(&home, &store, &c).unwrap();
    let q = beacon::locate::Query {
        text: "cartTotal".into(),
        ..Default::default()
    };
    let beacon_answer = beacon::locate::locate(&store, &c, &repo, &q).unwrap();
    assert!(
        beacon_answer.contains("src/cart.ts:1-3  function cartTotal"),
        "{beacon_answer}"
    );
    let answer = top["locate_bytes"].as_u64().unwrap();
    assert_eq!(answer, beacon_answer.len() as u64, "{top}");
    assert_eq!(v["top_names"].as_array().unwrap().len(), 3);
    assert_eq!(
        v["top_files"],
        json!([{"repo": "shop", "path": "src/big.ts", "reads": 4, "bytes": 4 * BIG}])
    );

    // Rule 6: only shop's unknown actions in the period.
    assert_eq!(
        v["note_actions"],
        json!([{"action": "hint-search", "count": 2}])
    );

    // The text: summary first, the largest figure first.
    assert!(text.starts_with("# Beacon misses\n"), "{text}");
    let summary = text.find("## Summary").unwrap();
    assert!(summary < text.find("## 1.").unwrap());
    assert!(
        text.contains(
            "- 4 whole reads of indexed code or test files over 16 KB returned 78.1 KB (about 20,000 tokens)."
        ),
        "{text}"
    );
    assert_eq!(
        v["summary"][0].as_str().unwrap(),
        "4 whole reads of indexed code or test files over 16 KB returned 78.1 KB (about 20,000 tokens)."
    );
    assert!(
        text.contains("- 2 of 5 sessions and subagent runs in tracked repos called Beacon; 1 of 3 locate answers with pointers were not followed."),
        "{text}"
    );
    assert!(text.contains("| shop | 5 | 1,070 | 267 |"), "{text}");
    assert!(text.contains("| Total | 6 | 1,193 | 298 |"), "{text}");

    assert!(text.contains("| shop | 5 | 3 | 1 | 33.3% |"), "{text}");
    assert!(
        text.contains("| shop | 3 | 2 | 1 | 0 | locate 5, occurrences 1, read 1 |"),
        "{text}"
    );
    assert!(
        text.contains(
            "Notes and read gates the hooks gave in the period, by action: hint-search 2."
        ),
        "{text}"
    );
    assert!(
        text.contains("| `src/big.ts` | shop | 4 | 80,000 |"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "| `cartTotal` | shop | 1 | 3 | 1,000 | {} |",
            answer
        )),
        "{text}"
    );
}

/// Rule 3 (decision 0034, 2026-11-30): a whole `Read` is a repeat when the file's text comes
/// back and an earlier whole `Read` of it in the same transcript returned its text too, with no
/// edit in between. Not after the read gate's deny, an error, an image, an empty file or the
/// note that a file is unchanged; a repeat the gate holds back is not one either.
#[test]
fn a_repeat_is_a_second_whole_read_whose_text_came_back() {
    let (dir, home, _) = fixture("repeats");
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let logs = dir.join("logs-repeats");
    let read = |path: &str| json!({"file_path": format!("{shop}/{path}")});
    let numbered = |n: usize| format!("     1\t{}", "x".repeat(n - 7));
    let held = "src/big.ts:1-400  (outline)\nBeacon held back this whole read to save context.";
    let empty =
        "<system-reminder>Warning: the file exists but the contents are empty.</system-reminder>";
    let image = json!([{"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "AAAA"}}]);
    Log::new(&shop, 1)
        // The gate holds back the first whole read; the same read again is the first text.
        .answered("Read", read("src/big.ts"), json!(held), true)
        .call("Read", read("src/big.ts"), &numbered(BIG))
        // A repeat (1).
        .call("Read", read("src/big.ts"), &numbered(BIG))
        // The gate holds back the repeat: nothing came back.
        .answered(
            "Read",
            read("src/big.ts"),
            json!("Beacon held back this read."),
            true,
        )
        // After an edit, the text again is no repeat.
        .call("Edit", read("src/big.ts"), "ok")
        .call("Read", read("src/big.ts"), &numbered(BIG))
        // Lines numbered with an arrow, as some versions write them; a repeat (2).
        .call(
            "Read",
            read("src/small.ts"),
            "     1→export function smallHelper() {",
        )
        .call(
            "Read",
            read("src/small.ts"),
            "     1→export function smallHelper() {",
        )
        // The note that the file is unchanged, and a read that failed.
        .call(
            "Read",
            read("src/small.ts"),
            "File unchanged since last read.",
        )
        .answered(
            "Read",
            read("src/small.ts"),
            json!("File does not exist."),
            true,
        )
        // A range is no whole read.
        .call(
            "Read",
            json!({"file_path": format!("{shop}/src/small.ts"), "offset": 1, "limit": 2}),
            &numbered(20),
        )
        // Images and empty files return no text.
        .answered("Read", read("shot.png"), image.clone(), false)
        .answered("Read", read("shot.png"), image, false)
        .call("Read", read("src/empty.ts"), empty)
        .call("Read", read("src/empty.ts"), empty)
        .write(&logs.join("s.jsonl"));
    // A subagent's run is its own: its first whole read of big.ts is no repeat.
    Log::new(&shop, 1)
        .call("Read", read("src/big.ts"), &numbered(BIG))
        .write(&logs.join("s/subagents/agent-a1.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (text, v) = report(&home, &["--logs", &logs]);
    let small = "     1→export function smallHelper() {".len();
    assert_eq!(
        repo_figures(&v, "shop")["repeat_reads"],
        json!({"count": 2, "bytes": BIG + small}),
        "{v:#}"
    );
    assert!(text.contains("## 3. Repeat whole reads"), "{text}");
}

/// Audit 32 Q2: a compaction takes the files' text out of the agent's context, so the whole
/// read after it is no repeat; without one, the second whole read is.
#[test]
fn a_whole_read_after_a_compaction_is_no_repeat() {
    let (dir, home, _) = fixture("compaction");
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let logs = dir.join("logs-compaction");
    let read = json!({"file_path": format!("{shop}/src/big.ts")});
    let text = format!("     1\t{}", "x".repeat(BIG - 7));
    Log::new(&shop, 1)
        .call("Read", read.clone(), &text)
        .compact()
        .call("Read", read.clone(), &text)
        .write(&logs.join("compacted.jsonl"));
    Log::new(&shop, 1)
        .call("Read", read.clone(), &text)
        .call("Read", read, &text)
        .write(&logs.join("twice.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (_, v) = report(&home, &["--logs", &logs]);
    assert_eq!(
        repo_figures(&v, "shop")["repeat_reads"],
        json!({"count": 1, "bytes": BIG}),
        "{v:#}"
    );
}

/// Audit 32 Q3: table 6 classes a whole read the read gate held back by what was asked for, a
/// whole read of a large file, with the bytes of the reason that came back; any other error is
/// classed by its bytes, and rule 2 counts only what returned the file.
#[test]
fn a_held_back_whole_read_is_large_in_table_6() {
    let (dir, home, _) = fixture("held-back");
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let logs = dir.join("logs-held-back");
    let read = |path: &str| json!({"file_path": format!("{shop}/{path}")});
    let held = "src/big.ts:1-400  (outline)\nBeacon held back this whole read to save context.";
    let failed = "File does not exist.";
    Log::new(&shop, 1)
        .answered("Read", read("src/big.ts"), json!(held), true)
        .call("Read", read("src/big.ts"), &"x".repeat(BIG))
        .answered("Read", read("src/small.ts"), json!(failed), true)
        .write(&logs.join("s.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (_, v) = report(&home, &["--logs", &logs]);
    let figures = repo_figures(&v, "shop");
    assert_eq!(
        figures["calls"]["whole_large"],
        json!({"count": 2, "bytes": BIG + held.len()}),
        "{v:#}"
    );
    assert_eq!(
        figures["calls"]["whole_small"],
        json!({"count": 1, "bytes": failed.len()}),
        "{v:#}"
    );
    assert_eq!(
        figures["whole_reads"],
        json!({"count": 1, "bytes": BIG}),
        "{v:#}"
    );
}

/// Decision 0048, 2026-12-05: a shell read after variable assignments, or with a last
/// `| head -N`, is a read of one file in table 6; one through a variable never assigned is not.
#[test]
fn shell_reads_through_variables_and_head_are_of_one_file() {
    let (dir, home, _) = fixture("shell-vars");
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let logs = dir.join("logs-shell-vars");
    Log::new(&shop, 1)
        .bash(&format!("W='{shop}'; sed -n 1,5p \"$W/src/big.ts\""), "a")
        .bash(
            &format!("W='{shop}'; R=$W/src; cd \"$R\" && cat big.ts"),
            "b",
        )
        .bash("cat src/big.ts | head -40", "c")
        .bash("sed -n 1,5p $NOT_SET/src/big.ts", "d")
        .write(&logs.join("s.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (_, v) = report(&home, &["--logs", &logs]);
    let calls = &repo_figures(&v, "shop")["calls"];
    assert_eq!(calls["ranged"], json!({"count": 2, "bytes": 2}), "{v:#}");
    assert_eq!(
        calls["whole_small"],
        json!({"count": 1, "bytes": 1}),
        "{v:#}"
    );
    assert_eq!(calls["other"], json!({"count": 1, "bytes": 1}), "{v:#}");
}

/// Decision 0048, 2026-12-05: table 2 counts the whole reads of the read gate's rules: a shell
/// `cat` of one file after `cd` or assignment segments too, from the folder they moved to; not a
/// read with a last `| head`, which is a range.
#[test]
fn table_2_counts_a_whole_cat_after_cd_and_assignments() {
    let (dir, home, _) = fixture("cd-cat");
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let logs = dir.join("logs-cd-cat");
    let big = "x".repeat(BIG);
    Log::new(&shop, 1)
        .bash(&format!("W='{shop}'; cat \"$W/src/big.ts\""), &big)
        .bash("cd src && cat big.ts", &big)
        .bash("cd src && cat src/big.ts", &big)
        .bash("cat -n src/big.ts", &big)
        .bash("cat src/big.ts | head -40", &big)
        .write(&logs.join("s.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (_, v) = report(&home, &["--logs", &logs]);
    // The `W=` read, `cd src && cat big.ts` and `cat -n`; `src/src/big.ts` is no file.
    assert_eq!(
        repo_figures(&v, "shop")["whole_reads"],
        json!({"count": 3, "bytes": 3 * BIG}),
        "{v:#}"
    );
}

/// Table 6 (decision 0064): every search and read by a built-in or shell tool, classed by what
/// it was; the classes hold every such call, and a call that is no search or read is in none.
#[test]
fn every_search_and_read_is_classed() {
    let (_dir, home, logs) = fixture("classes");
    let shop = beacon::git::identity(&_dir.join("shop")).unwrap();
    let x = |n: usize| "x".repeat(n);
    Log::new(&shop, 1)
        .call("Glob", json!({"pattern": "**/*.ts"}), &x(30))
        .bash("find . -name '*.ts'", &x(40))
        .bash("sed -n '1,5p' src/big.ts", &x(50))
        // Whole and large, after a `cd`: here and, since decision 0048's 2026-12-05 section, in
        // table 2.
        .bash("cd src && cat big.ts", &x(BIG))
        .bash("tail -n 20 README.md", &x(60))
        .call(
            "Read",
            json!({"file_path": format!("{shop}/package.json")}),
            &x(70),
        )
        .bash("cat src/cart.ts src/small.ts", &x(80))
        .bash("head -5 src/cart.ts | wc -l", &x(1))
        .call(
            "PowerShell",
            json!({"command": "Select-String -Pattern cartTotal src/*.ts"}),
            &x(90),
        )
        // Not a search or a read.
        .bash("git status", &x(5))
        .call(
            "Edit",
            json!({"file_path": format!("{shop}/src/cart.ts")}),
            "ok",
        )
        .write(&logs.join("s7.jsonl"));
    let logs = logs.to_string_lossy().into_owned();
    let (text, v) = report(&home, &["--logs", &logs]);
    let calls = &repo_figures(&v, "shop")["calls"];
    let want = json!({
        // `rg -n cartTotal`, the Grep, the subagent's `rg`, `smallHelper` after `cd` and in s5.
        "name_known": {"count": 5, "bytes": 1070},
        "name_common": {"count": 0, "bytes": 0},
        "name_other": {"count": 1, "bytes": 70},
        "pattern": {"count": 3, "bytes": 540},
        "files": {"count": 3, "bytes": 80},
        "whole_large": {"count": 5, "bytes": 5 * BIG},
        "whole_small": {"count": 1, "bytes": 100},
        "ranged": {"count": 9, "bytes": 2410},
        "doc": {"count": 2, "bytes": BIG + 60},
        "other_file": {"count": 1, "bytes": 70},
        "other": {"count": 2, "bytes": 81},
    });
    assert_eq!(calls, &want, "{v:#}");
    // In the order of the report's rows.
    let keys: Vec<&String> = calls.as_object().unwrap().keys().collect();
    let order: Vec<&String> = want.as_object().unwrap().keys().collect();
    assert_eq!(keys, order);
    assert_eq!(repo_figures(&v, "shop")["whole_reads"]["count"], json!(5));
    assert_eq!(v["total"]["calls"]["name_known"]["count"], json!(6));
    assert!(
        text.contains("## 6. Searches and reads, by what they were"),
        "{text}"
    );
    assert!(
        text.contains("| Read of no one file | 2 | 6.1% | 81 | 20 |"),
        "{text}"
    );
    assert!(
        text.contains("| Search for a name Beacon knows | 6 | 18.2% | 1,193 | 298 |"),
        "{text}"
    );
    assert!(
        text.contains(
            "- 33 searches and reads by built-in and shell tools; table 6 says what each was, and 2 of them (6.1%) read no one file."
        ),
        "{text}"
    );
}

/// Decision 0064: the daemon writes the day's misses report itself, from the logs under
/// `~/.claude/projects/` (a scratch user home here), keeps the last 30 days of reports, and
/// deletes the hook rows older than 90 days, on its own thread.
#[test]
fn the_daemon_writes_the_days_report_and_forgets_old_hook_rows() {
    let (dir, home, _) = fixture("daily");
    let _guard = common::Guard(home.clone());
    let shop = beacon::git::identity(&dir.join("shop")).unwrap();
    let user = dir.join("user");
    Log::new(&shop, 1)
        .bash("rg cartTotal src", &"x".repeat(500))
        .write(&user.join(".claude/projects/p/s.jsonl"));
    let reports = home.join("reports");
    std::fs::create_dir_all(&reports).unwrap();
    for day in 1..=35 {
        for ext in ["md", "json"] {
            let date = format!("2025-{:02}-{:02}", 1 + day / 28, day % 28 + 1);
            std::fs::write(reports.join(format!("misses-{date}.{ext}")), "{}").unwrap();
        }
    }
    let state = Connection::open(home.join("state.db")).unwrap();
    let now = beacon::note::now();
    for (time, table) in [
        (now - 91 * 86_400, "touch"),
        (now - 89 * 86_400, "touch"),
        (now - 91 * 86_400, "session_start"),
    ] {
        let sql = match table {
            "touch" => {
                "INSERT INTO touch(time, session, repo, worktree, tool, action)
                 VALUES (?1, 's', '/r/.git', '/r', 'Read', 'read')"
            }
            _ => {
                "INSERT INTO session_start(time, session, pid, source) VALUES (?1, 's', 1, 'startup')"
            }
        };
        state.execute(sql, [time]).unwrap();
    }
    let out = Command::new(exe())
        .arg("status")
        .current_dir(&shop)
        .env("BEACON_HOME", &home)
        .env("BEACON_TEST_USER_HOME", &user)
        .env("BEACON_TEST_DAILY_MS", "0")
        .env("BEACON_UPDATE_URL", "off")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");

    let today = beacon::report::report_file(&home, "misses", time::OffsetDateTime::now_utc());
    let old = |table: &str| -> i64 {
        let sql = format!("SELECT COUNT(*) FROM {table} WHERE time < ?1");
        state
            .query_row(&sql, [now - 90 * 86_400], |r| r.get(0))
            .unwrap()
    };
    let files = || std::fs::read_dir(&reports).unwrap().count();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !(today.exists() && files() == 60 && old("touch") + old("session_start") == 0) {
        assert!(
            std::time::Instant::now() < deadline,
            "{} files, {}",
            files(),
            std::fs::read_to_string(home.join("daemon.log")).unwrap_or_default()
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(today.with_extension("json")).unwrap())
            .unwrap();
    assert_eq!(
        repo_figures(&v, "shop")["calls"]["name_known"],
        json!({"count": 1, "bytes": 500}),
        "{v:#}"
    );
    // The newest 29 old dates are kept beside today's; the touch row from 89 days ago too, and
    // the fixture's rows of this month.
    assert!(!reports.join("misses-2025-01-02.md").exists());
    assert!(reports.join("misses-2025-02-08.json").exists());
    let touch: i64 = state
        .query_row("SELECT COUNT(*) FROM touch", [], |r| r.get(0))
        .unwrap();
    assert_eq!(touch, 6);
    let log = std::fs::read_to_string(home.join("daemon.log")).unwrap();
    assert!(
        log.contains("deleted 2 hook rows older than 90 days"),
        "{log}"
    );
}

#[test]
fn repo_and_days_narrow_the_report() {
    let (_dir, home, logs) = fixture("narrow");
    let logs = logs.to_string_lossy().into_owned();

    let (_, v) = report(&home, &["--logs", &logs, "--repo", "shop"]);
    assert_eq!(v["repos"].as_array().unwrap().len(), 1);
    assert_eq!(v["repo_filter"], json!("shop"));
    assert_eq!(v["total"]["searches"]["count"], json!(5));

    let (_, v) = report(&home, &["--logs", &logs, "--days", "2"]);
    assert_eq!(v["days"], json!(2));
    // s5, three days old, is out.
    assert_eq!(repo_figures(&v, "shop")["searches"]["count"], json!(4));
    assert_eq!(repo_figures(&v, "shop")["runs"]["main"], json!(2));

    for name in ["nosuch", "blog"] {
        let out = misses(&home, &["--logs", &logs, "--repo", name]);
        assert!(!out.status.success(), "{out:?}");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(
            err.contains(&format!(
                "no active repo in the repo list is named {name}; active: shop, lib"
            )),
            "{err}"
        );
    }
}

#[test]
fn an_empty_period_and_a_missing_logs_folder() {
    let (dir, home) = folder("empty");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[("src/cart.ts", "export function cartTotal() {}\n")],
        false,
    );
    let logs = dir.join("logs");
    Log::new(&shop, 24 * 30)
        .bash("rg cartTotal", "abc")
        .write(&logs.join("old.jsonl"));
    // The same, last written before the window: not opened.
    std::fs::copy(logs.join("old.jsonl"), logs.join("older.jsonl")).unwrap();
    std::fs::File::options()
        .write(true)
        .open(logs.join("older.jsonl"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 86_400))
        .unwrap();
    let (text, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        (
            &v["files_parsed"],
            &v["files_skipped"],
            &v["files_skipped_old"]
        ),
        (&json!(1), &json!(0), &json!(1))
    );
    assert!(
        text.contains("- Files parsed: 1; files skipped: 0 that could not be read, 1 last written before the window; lines skipped: 0"),
        "{text}"
    );
    assert_eq!(v["total"]["searches"], json!({"count": 0, "bytes": 0}));
    assert_eq!(v["total"]["runs"]["main"], json!(0));
    assert_eq!(
        v["summary"],
        json!(["No session or subagent run in a tracked repo in this period."])
    );
    assert_eq!(v["top_names"], json!([]));
    assert_eq!(v["note_actions"], json!([]));
    assert!(text.contains("No `locate` call in the period."), "{text}");
    assert!(!text.contains("## Names searched for"), "{text}");

    let out = misses(&home, &["--logs", &dir.join("nope").to_string_lossy()]);
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("cannot read logs folder"),
        "{out:?}"
    );
}

#[test]
fn a_repo_not_in_the_index_is_named_and_counts_runs_only() {
    let (dir, home) = folder("unindexed");
    let root = dir.join("raw");
    write(&root, "a.ts", "export function rawThing() {}\n");
    git(&root, &["init", "-q"]);
    let c = beacon::git::discover(&root).unwrap();
    beacon::registry::set(&home, &c.common_dir, false).unwrap();
    let logs = dir.join("logs");
    Log::new(&c.root, 1)
        .bash("rg rawThing", "abc")
        .write(&logs.join("s.jsonl"));
    let (text, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    let raw = repo_figures(&v, "raw");
    assert_eq!(raw["indexed"], json!(false));
    assert_eq!(raw["searches"]["count"], json!(0));
    assert_eq!(raw["runs"]["main"], json!(1));
    assert!(
        text.contains("raw is not in the index, so its searches and reads cannot be checked"),
        "{text}"
    );
}

#[test]
fn a_read_of_another_file_or_a_longer_path_does_not_follow_an_answer() {
    let (dir, home) = folder("follow");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            ("src/cart.ts", "export function cartTotal() {}\n"),
            ("src/other.ts", "export function otherThing() {}\n"),
        ],
        false,
    );
    let logs = dir.join("logs");
    let answer = "src/cart.ts:1-1  function cartTotal(items: number[])  [abc1234]";
    let locate = json!({"query": "cart total"});
    // Beacon's read of another file with the same extension.
    Log::new(&shop, 1)
        .call("mcp__beacon__locate", locate.clone(), answer)
        .call("mcp__beacon__read", json!({"target": "src/other.ts"}), "x")
        .write(&logs.join("a.jsonl"));
    // A Read of a path that only contains the named path.
    Log::new(&shop, 1)
        .call("mcp__beacon__locate", locate.clone(), answer)
        .call(
            "Read",
            json!({"file_path": format!("{shop}/legacy-src/cart.tsx"), "offset": 1, "limit": 5}),
            "x",
        )
        .write(&logs.join("b.jsonl"));
    // Followed: a pointer target, `path#name`, a quoted path in a shell read.
    for (i, (tool, input)) in [
        ("mcp__beacon__read", json!({"target": "src/cart.ts:1-1"})),
        (
            "mcp__beacon__read",
            json!({"targets": ["src/cart.ts#cartTotal"]}),
        ),
        ("Bash", json!({"command": "sed -n 1,3p \"src/cart.ts\""})),
    ]
    .into_iter()
    .enumerate()
    {
        Log::new(&shop, 1)
            .call("mcp__beacon__locate", locate.clone(), answer)
            .call(tool, input, "x")
            .write(&logs.join(format!("c{i}.jsonl")));
    }
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        v["total"]["locate"],
        json!({"calls": 5, "with_pointers": 5, "not_followed": 2}),
        "{:#}",
        v["total"]
    );
}

/// Decision 0081: each repo's `missed_files`: the files touched next after a `locate` answer
/// that ranked them below first or not at all, the most missed first, with the best place an
/// answer gave them; a file ranked first is no miss, and the total has no list.
#[test]
fn missed_files_are_those_touched_next_below_first() {
    let (dir, home) = folder("missed");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            ("src/cart.ts", "export function cartTotal() {}\n"),
            ("src/Other.ts", "export function otherThing() {}\n"),
            ("src/third.ts", "export function thirdThing() {}\n"),
        ],
        false,
    );
    let logs = dir.join("logs");
    let answer = "src/cart.ts:1-1  function cartTotal()  [abc1234]\n\
                  src/Other.ts:1-1  function otherThing()  [abc1234]";
    let locate = json!({"query": "cart total"});
    let read = |p: &str| json!({"file_path": format!("{shop}/{p}")});
    for (i, next) in [
        "src/Other.ts",
        "src/Other.ts",
        "src/third.ts",
        "src/cart.ts",
    ]
    .into_iter()
    .enumerate()
    {
        Log::new(&shop, 1)
            .call("mcp__beacon__locate", locate.clone(), answer)
            .call("Read", read(next), "x")
            .write(&logs.join(format!("s{i}.jsonl")));
    }
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        repo_figures(&v, "shop")["missed_files"],
        json!([
            {"path": "src/Other.ts", "count": 2, "best_rank": 2},
            {"path": "src/third.ts", "count": 1, "best_rank": null},
        ])
    );
    assert!(v["total"].get("missed_files").is_none(), "{}", v["total"]);
}

#[test]
fn a_name_defined_in_more_than_five_places_is_not_a_miss() {
    let (dir, home) = folder("common");
    // `noteText` is defined in 5 files, `helpText` in 6.
    let mut files: Vec<(String, String)> = (1..=5)
        .map(|i| {
            (
                format!("src/n{i}.ts"),
                "export function noteText() {\n  return 1;\n}\n".to_string(),
            )
        })
        .collect();
    files.extend((1..=6).map(|i| {
        (
            format!("src/h{i}.ts"),
            "export function helpText() {\n  return 2;\n}\n".to_string(),
        )
    }));
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let shop = repo(&dir, &home, "shop", &files, false);
    // Four logs folders: the header gives their count and common parent.
    let logs = dir.join("logs");
    Log::new(&shop, 1)
        .bash("rg noteText src", &"x".repeat(250))
        .bash("rg helpText src", &"x".repeat(600))
        .call("Grep", json!({"pattern": "helpText"}), &"x".repeat(400))
        .write(&logs.join("a/s.jsonl"));
    for f in ["b", "c", "d"] {
        std::fs::create_dir_all(logs.join(f)).unwrap();
    }
    let args: Vec<String> = ["a", "b", "c", "d"]
        .iter()
        .flat_map(|f| {
            [
                "--logs".to_string(),
                logs.join(f).to_string_lossy().into_owned(),
            ]
        })
        .collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (text, v) = report(&home, &args);

    assert_eq!(
        v["total"]["searches"],
        json!({"count": 1, "bytes": 250}),
        "{v:#}"
    );
    assert_eq!(
        v["total"]["common_names"],
        json!({"count": 2, "bytes": 1000})
    );
    // Table 6 (decision 0064) sorts the same searches the same way.
    let calls = &v["total"]["calls"];
    assert_eq!(calls["name_known"], json!({"count": 1, "bytes": 250}));
    assert_eq!(calls["name_common"], json!({"count": 2, "bytes": 1000}));
    assert_eq!(
        v["top_names"],
        json!([{"repo": "shop", "name": "noteText", "definitions": 5, "searches": 1,
                "bytes": 250, "locate_bytes": v["top_names"][0]["locate_bytes"]}])
    );
    assert_eq!(
        v["summary"][0],
        json!("1 searches for a name Beacon knows returned 250 bytes (about 62 tokens).")
    );
    assert!(
        text.contains(
            "2 searches for names defined in more than 5 places returned 1,000 bytes; not counted."
        ),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "- Logs folders: 4 under `{}`",
            logs.to_string_lossy().replace('\\', "/")
        )),
        "{text}"
    );
    assert_eq!(v["logs"].as_array().unwrap().len(), 4);
}

/// Decision 0077: without `--logs`, the report reads the folders under the user's
/// `.claude/projects` and under every logs root a session-start hook remembered, here a second
/// config folder, each once; a remembered root that is gone is skipped. The header counts the
/// folders under each root.
#[test]
fn the_logs_roots_the_hooks_saw_are_read() {
    let (dir, home) = folder("roots");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[("src/cart.ts", "export function cartTotal() {}\n")],
        false,
    );
    let user = dir.join("user");
    let projects = user.join(".claude/projects");
    let second = user.join(".claude-two/projects");
    Log::new(&shop, 1)
        .bash("rg cartTotal src", &"x".repeat(500))
        .write(&projects.join("p1/s1.jsonl"));
    Log::new(&shop, 1)
        .bash("rg cartTotal src", &"x".repeat(300))
        .write(&second.join("p2/s2.jsonl"));
    for f in [projects.join("p3"), second.join("p4")] {
        std::fs::create_dir_all(f).unwrap();
    }
    let run = |args: &[&str], stdin: Option<String>| {
        let mut cmd = Command::new(exe());
        cmd.args(args)
            .env("BEACON_HOME", &home)
            .env("BEACON_TEST_USER_HOME", &user)
            .env("CLAUDE_CONFIG_DIR", home.join("no-claude-dir"))
            .env_remove("CLAUDE_PID")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn().unwrap();
        if let Some(text) = stdin {
            use std::io::Write;
            child
                .stdin
                .take()
                .unwrap()
                .write_all(text.as_bytes())
                .unwrap();
        }
        drop(child.stdin.take());
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "{out:?}");
        out
    };
    let start = |transcript: &Path| {
        let input = json!({"session_id": "s", "transcript_path": transcript.to_string_lossy(),
            "cwd": shop, "hook_event_name": "SessionStart", "source": "startup"});
        run(&["hook", "session-start"], Some(input.to_string()));
    };
    // The default root is not written down; the second is, once.
    start(&projects.join("p1/s1.jsonl"));
    assert!(!home.join("logs-roots.txt").exists());
    start(&second.join("p2/s2.jsonl"));
    start(&second.join("p2/s2.jsonl"));
    let roots = std::fs::read_to_string(home.join("logs-roots.txt")).unwrap();
    let slash = |p: &Path| p.to_string_lossy().replace('\\', "/");
    assert_eq!(roots, format!("{}\n", slash(&second)));
    // A line that is not UTF-8 (audit 40 F2), and a root whose folder is gone since.
    let mut bytes = roots.clone().into_bytes();
    bytes.extend(b"\xEB\n");
    bytes.extend(format!("{}\n", slash(&dir.join("gone/projects"))).into_bytes());
    std::fs::write(home.join("logs-roots.txt"), &bytes).unwrap();
    for _ in 0..3 {
        start(&second.join("p2/s2.jsonl"));
    }
    assert_eq!(std::fs::read(home.join("logs-roots.txt")).unwrap(), bytes);

    let out = run(&["misses"], None);
    let stdout = String::from_utf8(out.stdout).unwrap();
    let md = PathBuf::from(stdout.trim_end().lines().last().unwrap());
    let v: Value =
        serde_json::from_str(&std::fs::read_to_string(md.with_extension("json")).unwrap()).unwrap();
    let logs: Vec<String> = v["logs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| slash(Path::new(l.as_str().unwrap())))
        .collect();
    let want: Vec<String> = [
        projects.join("p1"),
        projects.join("p3"),
        second.join("p2"),
        second.join("p4"),
    ]
    .iter()
    .map(|p| slash(p))
    .collect();
    assert_eq!(logs, want);
    assert_eq!(
        repo_figures(&v, "shop")["calls"]["name_known"],
        json!({"count": 2, "bytes": 800}),
        "{v:#}"
    );
    assert!(
        stdout.contains(&format!(
            "- Logs folders: 2 under `{}`, 2 under `{}`",
            slash(&projects),
            slash(&second)
        )),
        "{stdout}"
    );
}

/// The time of `beacon misses` on a generated repo of 3,000 files and 90,000 symbols, with 1
/// and with 11 synced worktrees, without logs and with 100 recent transcripts of 3,000 calls
/// each (an `rg` for a symbol, a whole Read and a ranged Read, each returning 2,000 bytes;
/// about 800 MB). Run with
/// `cargo test --release --test it misses::misses_timing -- --ignored --nocapture`.
#[test]
#[ignore]
fn misses_timing() {
    let (dir, home) = folder("timing");
    let root = dir.join("big");
    for f in 0..3000 {
        let text: String = (0..30)
            .map(|i| {
                format!(
                    "export function thing{f}x{i}(value: number) {{\n  return value + {i};\n}}\n"
                )
            })
            .collect();
        write(&root, &format!("src/m{}/f{f}.ts", f % 40), &text);
    }
    let main = repo(&dir, &home, "big", &[], false);
    let empty = dir.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let ts = ago(1);
    let body = "x".repeat(2000);
    for f in 0..100 {
        let mut out = std::io::BufWriter::new(
            std::fs::File::create(logs.join(format!("r{f}.jsonl"))).unwrap(),
        );
        for i in 0..1000 {
            let n = (f * 7 + i) % 3000;
            let path = format!("{main}/src/m{}/f{n}.ts", n % 40);
            for (k, (tool, input)) in [
                (
                    "Bash",
                    json!({"command": format!("rg -n thing{n}x{} src", i % 30)}),
                ),
                ("Read", json!({"file_path": path})),
                ("Read", json!({"file_path": path, "offset": 1, "limit": 50})),
            ]
            .into_iter()
            .enumerate()
            {
                let id = format!("toolu_{f}_{i}_{k}");
                let call = json!({"type": "assistant", "timestamp": ts, "cwd": main,
                    "message": {"id": format!("msg_{id}"), "content": [{"type": "tool_use", "id": id, "name": tool, "input": input}]}});
                let result = json!({"type": "user", "timestamp": ts, "cwd": main,
                    "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": body}]}});
                std::io::Write::write_all(&mut out, format!("{call}\n{result}\n").as_bytes())
                    .unwrap();
            }
        }
    }
    let time = |label: &str, logs: &Path| {
        let ms: Vec<u128> = (0..3)
            .map(|_| {
                let t = std::time::Instant::now();
                report(&home, &["--logs", &logs.to_string_lossy()]);
                t.elapsed().as_millis()
            })
            .collect();
        println!("{label}: {ms:?} ms");
    };
    time("1 worktree, no logs", &empty);
    time("1 worktree, 100 transcripts", &logs);
    let mut store = Store::open(&home.join("index.db")).unwrap();
    for w in 1..=10 {
        let wt = dir.join(format!("big-wt{w}"));
        git(
            Path::new(&main),
            &[
                "worktree",
                "add",
                "-q",
                &wt.to_string_lossy(),
                "-b",
                &format!("wt{w}"),
            ],
        );
        let c = beacon::git::discover(&wt).unwrap();
        store::sync(&mut store, &c).unwrap();
        beacon::index::index_worktree(&mut store, &c).unwrap();
    }
    drop(store);
    time("11 worktrees, no logs", &empty);
    time("11 worktrees, 100 transcripts", &logs);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A repo with `cartTotal`, a 45-byte `src/small.ts` and a large `src/big.ts`.
fn shop(dir: &Path, home: &Path) -> String {
    repo(
        dir,
        home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal(items: number[]) {\n  return items.length;\n}\n",
            ),
            (
                "src/small.ts",
                "export function smallHelper() {\n  return 1;\n}\n",
            ),
            ("src/big.ts", &big_file()),
        ],
        false,
    )
}

/// The result of a shell call holds the output of every command on the line: a `cat` of a
/// small file followed by a loud command is no large whole read, and the bytes of what follows
/// a search are not the search's (third audit M1).
#[test]
fn output_of_later_commands_is_not_the_search_s_or_the_read_s() {
    let (dir, home) = folder("later");
    let shop = shop(&dir, &home);
    let logs = dir.join("logs");
    let loud = "x".repeat(50_000);
    Log::new(&shop, 1)
        .bash("cat src/small.ts && pnpm build", &loud)
        .bash("cat src/small.ts; git log -p", &loud)
        .bash("cat src/big.ts | grep -c bigThing", "400")
        .bash("cat src/small.ts && cat src/big.ts", &loud)
        .bash("rg -l cartTotal src && pnpm test", &loud)
        .bash("cat -n src/big.ts", &loud)
        .write(&logs.join("s.jsonl"));
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    // Only `cat -n src/big.ts` reads one file whole and nothing else.
    assert_eq!(
        v["total"]["whole_reads"],
        json!({"count": 1, "bytes": 50_000}),
        "{v:#}"
    );
    assert_eq!(v["top_files"][0]["path"], "src/big.ts");
    // The search is counted, without the bytes of `pnpm test`.
    assert_eq!(
        v["total"]["searches"],
        json!({"count": 1, "bytes": 0}),
        "{v:#}"
    );
}

/// The options both rule copies knew take their value, and `grep.exe` is `grep` (third audit
/// M6).
#[test]
fn searches_with_value_options_and_exe_names_count() {
    let (dir, home) = folder("options");
    let shop = shop(&dir, &home);
    let logs = dir.join("logs");
    let mut log = Log::new(&shop, 1);
    for command in [
        "grep -rn --exclude-dir node_modules cartTotal .",
        "rg --iglob '*.ts' cartTotal",
        "rg --max-depth 3 cartTotal",
        "grep.exe -rn cartTotal .",
        "rg --max-columns 200 cartTotal",
        "grep -d skip -n cartTotal src",
    ] {
        log.bash(command, &"x".repeat(100));
    }
    log.call(
        "PowerShell",
        json!({"command": "rg --regexp=cartTotal src"}),
        &"x".repeat(100),
    );
    // Two patterns: not one name.
    log.bash("grep -e cartTotal -e smallHelper src", &"x".repeat(100));
    log.write(&logs.join("s.jsonl"));
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        v["total"]["searches"],
        json!({"count": 7, "bytes": 700}),
        "{v:#}"
    );
}

/// A name counts as one Beacon knows only when `locate` could return it: a definition in a
/// code file of a worktree's current state that the profile does not hide, counted per file
/// and line (third audit M3). `locate_bytes` is null when Beacon's answer holds no pointer.
#[test]
fn only_names_locate_could_return_are_known() {
    let (dir, home) = folder("known");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            ("src/cart.ts", "export function cartTotal() {}\n"),
            ("src/other.ts", "export function otherThing() {}\n"),
            ("vendor/v.ts", "export function vendorThing() {}\n"),
            (".beacon.toml", "[exclude]\nsearch = [\"vendor/**\"]\n"),
        ],
        false,
    );
    // Deleted in both working trees, then synced: its committed symbols are no definition.
    std::fs::remove_file(Path::new(&shop).join("src/other.ts")).unwrap();
    // A linked worktree whose branch adds a name the main worktree does not have.
    let wt = format!("{}/shop-wt", dir.to_string_lossy());
    git(
        Path::new(&shop),
        &["worktree", "add", "-q", &wt, "-b", "wt"],
    );
    write(
        Path::new(&wt),
        "src/wt.ts",
        "export function wtThing() {}\n",
    );
    git(Path::new(&wt), &["add", "."]);
    git(Path::new(&wt), &["commit", "-q", "-m", "wt"]);
    std::fs::remove_file(Path::new(&wt).join("src/other.ts")).unwrap();
    let mut store = Store::open(&home.join("index.db")).unwrap();
    for root in [&shop, &wt] {
        let c = beacon::git::discover(Path::new(root)).unwrap();
        store::sync(&mut store, &c).unwrap();
        beacon::index::index_worktree(&mut store, &c).unwrap();
    }
    drop(store);
    let logs = dir.join("logs");
    Log::new(&shop, 1)
        .bash("rg cartTotal", &"x".repeat(100))
        .bash("rg vendorThing", &"x".repeat(100))
        .bash("rg otherThing", &"x".repeat(100))
        .write(&logs.join("a.jsonl"));
    Log::new(&wt, 1)
        .bash("rg wtThing", &"x".repeat(10))
        .write(&logs.join("b.jsonl"));
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        v["total"]["searches"],
        json!({"count": 2, "bytes": 110}),
        "{:#}",
        v["top_names"]
    );
    assert_eq!(v["total"]["common_names"]["count"], json!(0));
    let top = v["top_names"].as_array().unwrap();
    let names: Vec<&str> = top.iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["cartTotal", "wtThing"]);
    // Beacon answers from the main worktree, where `wtThing` is not: no pointer, no figure.
    assert!(top[0]["locate_bytes"].as_u64().is_some(), "{top:?}");
    assert_eq!(top[1]["locate_bytes"], Value::Null, "{top:?}");
    assert_eq!(top[1]["definitions"], json!(1));
}

// --- `beacon misses --ranking` ---

impl Log {
    /// A call of `tool` with `input` whose result is an error.
    fn failed(&mut self, tool: &str, input: Value, result: &str) -> &mut Log {
        self.call(tool, input, result);
        let last = self.lines.last_mut().unwrap();
        let mut v: Value = serde_json::from_str(last).unwrap();
        v["message"]["content"][0]["is_error"] = json!(true);
        *last = v.to_string();
        self
    }

    /// `locate` calls made at once in one assistant message, written as Claude Code writes
    /// parallel tool uses: one line per tool use, all with the message's id, then the results.
    fn batch(&mut self, calls: &[(&str, &str)]) -> &mut Log {
        let message = format!("msg_batch_{}", self.lines.len());
        let ids: Vec<String> = (0..calls.len())
            .map(|i| format!("toolu_{}_{i}", self.lines.len()))
            .collect();
        for ((query, _), id) in calls.iter().zip(&ids) {
            self.lines.push(
                json!({
                    "type": "assistant", "timestamp": self.ts, "cwd": self.cwd,
                    "message": {"id": message,
                        "usage": {"input_tokens": 1, "output_tokens": 1},
                        "content": [{"type": "tool_use", "id": id, "name": "mcp__beacon__locate",
                                     "input": {"query": query}}]},
                })
                .to_string(),
            );
        }
        for ((_, result), id) in calls.iter().zip(&ids) {
            self.lines.push(
                json!({
                    "type": "user", "timestamp": self.ts, "cwd": self.cwd,
                    "message": {"content": [{"type": "tool_result", "tool_use_id": id, "content": result}]},
                })
                .to_string(),
            );
        }
        self
    }
}

/// Runs `beacon misses --ranking --json`, asserts it succeeded, and returns the figures.
fn ranking(home: &Path, args: &[&str]) -> Value {
    let out = misses(home, &[&["--ranking", "--json"], args].concat());
    assert!(out.status.success(), "{out:?}");
    serde_json::from_slice(&out.stdout).unwrap()
}

/// shop with `cartTotal`, `taxRate` and `orderTotal` in three files, a linked worktree whose
/// folder is gone, another the index never synced, and a logs folder with one call of each
/// case: rank 1, rank 3, missing, a repeat, a failed call, a call with no file touched after, a
/// call in the gone worktree and one in the worktree not indexed.
fn ranking_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, home) = folder(name);
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal(items: number[]) {\n  return items.length;\n}\n",
            ),
            (
                "src/tax.ts",
                "export function taxRate() {\n  return 0.2;\n}\n",
            ),
            (
                "src/order.ts",
                "export function orderTotal() {\n  return 3;\n}\n",
            ),
        ],
        false,
    );
    let wt = format!("{}/shop-wt", dir.to_string_lossy());
    git(
        Path::new(&shop),
        &["worktree", "add", "-q", &wt, "-b", "wt"],
    );
    std::fs::remove_dir_all(&wt).unwrap();
    // A linked worktree on disk that the index never synced.
    let wt2 = format!("{}/shop-wt2", dir.to_string_lossy());
    git(
        Path::new(&shop),
        &["worktree", "add", "-q", &wt2, "-b", "wt2"],
    );

    let logs = dir.join("logs");
    let locate = |q: &str| json!({ "query": q });
    let pointer = |path: &str, name: &str| format!("{path}:1-3  function {name}()  [abc1234]");
    let read = |root: &str, path: &str| json!({"file_path": format!("{root}/{path}"), "offset": 1, "limit": 3});
    Log::new(&shop, 1)
        // Rank 1, followed by a Read.
        .call(
            "mcp__beacon__locate",
            locate("cartTotal"),
            &pointer("src/cart.ts", "cartTotal"),
        )
        .call("Read", read(&shop, "src/cart.ts"), "x")
        // Rank 3, followed by Beacon's read of a pointer.
        .call(
            "mcp__beacon__locate",
            locate("taxRate"),
            &[
                pointer("lib/a.ts", "taxA"),
                pointer("lib/a.ts", "taxB"),
                pointer("lib/b.ts", "taxC"),
                pointer("src/tax.ts", "taxRate"),
            ]
            .join("\n"),
        )
        .call(
            "mcp__beacon__read",
            json!({"target": "src/tax.ts:1-3"}),
            "x",
        )
        // Missing, followed by a shell read.
        .call(
            "mcp__beacon__locate",
            locate("order total"),
            &pointer("src/cart.ts", "cartTotal"),
        )
        .bash("sed -n 1,5p src/order.ts", "x")
        // Failed: not scored.
        .failed("mcp__beacon__locate", locate("cartTotal"), "an error")
        .call("Read", read(&shop, "src/cart.ts"), "x")
        // A repeat: its answer misses the file the session went on to read.
        .call(
            "mcp__beacon__locate",
            locate("cart"),
            &pointer("src/order.ts", "orderTotal"),
        )
        .call(
            "mcp__beacon__locate",
            locate("cartTotal"),
            &pointer("src/cart.ts", "cartTotal"),
        )
        .call("Read", read(&shop, "src/cart.ts"), "x")
        // No file of the index touched after.
        .call(
            "mcp__beacon__locate",
            locate("zzz"),
            "nothing found for zzz",
        )
        .call(
            "Read",
            json!({"file_path": format!("{}/elsewhere/notes.txt", dir.to_string_lossy())}),
            "x",
        )
        .write(&logs.join("s1.jsonl"));
    // In the worktree that is gone: scored as logged, not replayed.
    Log::new(&wt, 1)
        .call(
            "mcp__beacon__locate",
            locate("cartTotal"),
            &pointer("src/cart.ts", "cartTotal"),
        )
        .call("Read", read(&wt, "src/cart.ts"), "x")
        .write(&logs.join("s2.jsonl"));
    // In the worktree the index does not hold: scored as logged, not replayed.
    Log::new(&wt2, 1)
        .call(
            "mcp__beacon__locate",
            locate("taxRate"),
            &pointer("src/tax.ts", "taxRate"),
        )
        .call("Read", read(&wt2, "src/tax.ts"), "x")
        .write(&logs.join("s3.jsonl"));
    (dir, home, logs)
}

#[test]
fn ranking_scores_logged_answers_and_replays() {
    let (_dir, home, logs) = ranking_fixture("ranking");
    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let shop = repo_figures(&v, "shop");
    assert_eq!(shop["calls"], json!(9), "{shop:#}");
    assert_eq!(
        shop["skipped"],
        json!({"no_answer": 1, "no_follow_up": 1, "worktree_gone": 1, "not_indexed": 1,
               "replay_failed": 0})
    );
    // Rank 1 four times (one in the gone worktree, one in the worktree not indexed), rank 3
    // once, missing twice.
    assert_eq!(
        shop["logged"],
        json!({"calls": 7, "rank1": 4, "top3": 5, "top5": 5, "anywhere": 5, "missing": 2,
               "mrr": 0.619})
    );
    assert_eq!(
        shop["logged_replayed"],
        json!({"calls": 5, "rank1": 2, "top3": 3, "top5": 3, "anywhere": 3, "missing": 2,
               "mrr": 0.467})
    );
    // Each name is in one file of the index, so this build ranks every file first.
    assert_eq!(
        shop["replay"],
        json!({"calls": 5, "rank1": 5, "top3": 5, "top5": 5, "anywhere": 5, "missing": 0,
               "mrr": 1.0})
    );
    assert_eq!(
        shop["repeats"],
        json!({"calls": 1, "replayed": 1, "logged_top5": 0, "replay_top5": 1})
    );
    assert_eq!(v["replays"], json!(5));
    let mut total = shop.clone();
    let o = total.as_object_mut().unwrap();
    o.remove("name");
    o.remove("repo");
    assert_eq!(v["total"], total);
}

#[test]
fn ranking_json_shape_and_text() {
    let (_dir, home, logs) = ranking_fixture("ranking-shape");
    let logs = logs.to_string_lossy().into_owned();
    let v = ranking(&home, &["--logs", &logs]);
    let keys = |v: &Value| -> Vec<String> {
        let mut k: Vec<String> = v.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&v),
        [
            "by_kind",
            "by_words",
            "days",
            "diagnoses",
            "files_parsed",
            "files_skipped",
            "files_skipped_old",
            "follow_window",
            "lines_skipped",
            "logs",
            "now",
            "replay_ms",
            "replays",
            "repo_filter",
            "repos",
            "since",
            "total"
        ]
    );
    assert_eq!(v["follow_window"], json!(5));
    // Every replay ranks the file first: no reason to give.
    assert_eq!(v["diagnoses"], json!([]));
    assert_eq!(v["total"]["reasons"]["misses"], json!(0));
    assert_eq!(
        keys(&v["repos"][0]),
        [
            "batched_calls",
            "batches",
            "calls",
            "logged",
            "logged_replayed",
            "name",
            "reasons",
            "repeats",
            "replay",
            "repo",
            "skipped"
        ]
    );
    assert_eq!(
        keys(&v["total"]["replay"]),
        [
            "anywhere", "calls", "missing", "mrr", "rank1", "top3", "top5"
        ]
    );
    // The text names the approximation and shows the three answers side by side.
    let out = misses(&home, &["--ranking", "--logs", &logs]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for want in [
        "# Beacon ranking score",
        "That is an approximation, not the right answer",
        "| shop | logged, every scored call | 7 | 4 (57.1%) | 5 (71.4%) | 5 (71.4%) | 5 (71.4%) | 2 (28.6%) | 0.619 |",
        "| shop | logged, the calls replayed | 5 |",
        "| shop | replay now | 5 | 5 (100.0%) |",
        "| shop | 9 | 1 | 1 | 1 | 1 | 0 |",
        "| shop | 1 | 1 | 0 (0.0%) | 1 (100.0%) |",
        "Replayed 5 calls in ",
    ] {
        assert!(text.contains(want), "missing {want:?} in {text}");
    }
    // --json needs --ranking.
    assert!(!misses(&home, &["--json", "--logs", &logs]).status.success());
}

/// Runs `beacon misses --ranking --json` on `logs` and asserts it went through the library on
/// the index opened read-only, never the daemon: no ledger row, no touch row, no daemon, no
/// report file, and the index unchanged. Returns the figures.
fn ranking_read_only(home: &Path, logs: &Path) -> Value {
    let state = home.join("state.db");
    drop(beacon::state::State::open(&state).unwrap());
    let index = std::fs::read(home.join("index.db")).unwrap();
    let v = ranking(home, &["--logs", &logs.to_string_lossy()]);
    let conn = Connection::open(&state).unwrap();
    for table in ["ledger", "touch"] {
        let rows: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap();
        assert_eq!(rows, 0, "{table}");
    }
    assert!(
        beacon::client::Client::connect_existing(home)
            .unwrap()
            .is_none(),
        "a daemon was started"
    );
    assert!(!home.join("reports").exists());
    assert_eq!(std::fs::read(home.join("index.db")).unwrap(), index);
    v
}

/// The replays write nothing.
#[test]
fn ranking_replays_write_nothing() {
    let (_dir, home, logs) = ranking_fixture("ranking-ro");
    let v = ranking_read_only(&home, &logs);
    assert_eq!(v["replays"], json!(5));
}

/// A worktree inside the main folder (`.claude/worktrees/<x>`) removed before the run is in
/// neither git's records nor the index's: its Read still names the file it touched, scored
/// against the call's folder, and the call counts as worktree gone. The worktree is named like
/// a top-level folder of the repo (`app`), whose `app/src/cart.ts` must not be taken for it.
#[test]
fn ranking_a_removed_nested_worktree_counts_as_gone() {
    let (dir, home) = folder("ranking-nested");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal(items: number[]) {\n  return items.length;\n}\n",
            ),
            (
                "app/src/cart.ts",
                "export function appTotal() {\n  return 0;\n}\n",
            ),
        ],
        false,
    );
    let wt = format!("{shop}/.claude/worktrees/app");
    git(
        Path::new(&shop),
        &["worktree", "add", "-q", &wt, "-b", "app"],
    );
    git(Path::new(&shop), &["worktree", "remove", "--force", &wt]);
    assert!(!Path::new(&wt).exists());
    let logs = dir.join("logs");
    Log::new(&wt, 1)
        .call(
            "mcp__beacon__locate",
            json!({"query": "cartTotal"}),
            "src/cart.ts:1-3  function cartTotal()  [abc1234]",
        )
        .call(
            "Read",
            json!({"file_path": format!("{wt}/src/cart.ts"), "offset": 1, "limit": 3}),
            "x",
        )
        .write(&logs.join("s1.jsonl"));
    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let shop = repo_figures(&v, "shop");
    assert_eq!(
        shop["skipped"],
        json!({"no_answer": 0, "no_follow_up": 0, "worktree_gone": 1, "not_indexed": 0,
               "replay_failed": 0}),
        "{shop:#}"
    );
    assert_eq!(shop["logged"]["rank1"], json!(1));
    assert_eq!(shop["replay"]["calls"], json!(0));
}

/// The `locate` calls of one assistant message (a batch) are scored as one call against the
/// first file touched after the batch, at the best rank among its answers; calls in separate
/// messages are scored one by one as before; a `locate` in the same message is no repeat.
#[test]
fn ranking_scores_a_batch_as_one_call() {
    let (dir, home) = folder("ranking-batch");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal() {\n  return 1;\n}\n",
            ),
            (
                "src/tax.ts",
                "export function taxRate() {\n  return 2;\n}\n",
            ),
            (
                "src/order.ts",
                "export function orderTotal() {\n  return 3;\n}\n",
            ),
        ],
        false,
    );
    let logs = dir.join("logs");
    let pointer = |path: &str| format!("{path}:1-3  function f()  [abc1234]");
    let two = format!("{}\n{}", pointer("lib/a.ts"), pointer("src/cart.ts"));
    let read = |path: &str| json!({"file_path": format!("{shop}/{path}"), "offset": 1, "limit": 3});
    Log::new(&shop, 1)
        // A batch of three; the file read next is second in the second answer: one call at
        // rank 2.
        .batch(&[
            ("tax rate", &pointer("src/tax.ts")),
            ("cart total", &two),
            ("order total", &pointer("src/order.ts")),
        ])
        .call("Read", read("src/cart.ts"), "x")
        // A batch of two where no answer names the file read next: one call, missing.
        .batch(&[
            ("cart", &pointer("src/cart.ts")),
            ("tax", &pointer("src/tax.ts")),
        ])
        .call("Read", read("src/order.ts"), "x")
        // Two calls in separate messages, as before: the first a repeat and missing, the
        // second at rank 2.
        .call(
            "mcp__beacon__locate",
            json!({"query": "order"}),
            &pointer("src/order.ts"),
        )
        .call(
            "mcp__beacon__locate",
            json!({"query": "rate"}),
            &format!("{}\n{}", pointer("lib/x.ts"), pointer("src/tax.ts")),
        )
        .call("Read", read("src/tax.ts"), "x")
        // A batch of two followed by a `locate` in another message: one repeat (the batch),
        // not two; both at rank 1.
        .batch(&[
            ("cartTotal", &pointer("src/cart.ts")),
            ("cart totals", &pointer("src/cart.ts")),
        ])
        .call(
            "mcp__beacon__locate",
            json!({"query": "cart sum"}),
            &pointer("src/cart.ts"),
        )
        .call("Read", read("src/cart.ts"), "x")
        .write(&logs.join("s1.jsonl"));
    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let shop = repo_figures(&v, "shop");
    assert_eq!(shop["calls"], json!(10), "{shop:#}");
    assert_eq!(shop["batches"], json!(3));
    assert_eq!(shop["batched_calls"], json!(7));
    assert_eq!(
        shop["skipped"],
        json!({"no_answer": 0, "no_follow_up": 0, "worktree_gone": 0, "not_indexed": 0,
               "replay_failed": 0})
    );
    // Six scored calls: rank 2, missing, missing, rank 2, rank 1, rank 1.
    assert_eq!(
        shop["logged"],
        json!({"calls": 6, "rank1": 2, "top3": 4, "top5": 4, "anywhere": 4, "missing": 2,
               "mrr": 0.5})
    );
    assert_eq!(shop["logged_replayed"], shop["logged"]);
    assert_eq!(shop["replay"]["calls"], json!(6));
    assert_eq!(shop["repeats"]["calls"], json!(2));
    // Every call is replayed, each batch's calls too.
    assert_eq!(v["replays"], json!(10));

    let out = misses(&home, &["--ranking", "--logs", &logs.to_string_lossy()]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for want in [
        "7 of the 10 `locate` calls were in 3 batches of two or more.",
        "| shop | logged, every scored call | 6 | 2 (33.3%) |",
        "| shop | 10 | 0 | 0 | 0 | 0 | 0 |",
    ] {
        assert!(text.contains(want), "missing {want:?} in {text}");
    }
}

/// A batch with a failed call is scored on its answered calls; a batch whose calls all failed
/// counts once as no answer; a batch with an input the replay cannot read counts once as replay
/// failed, while every answered call of it was attempted. Every batch is skipped once or
/// scored once.
#[test]
fn ranking_a_batch_with_failed_calls_and_a_failed_replay() {
    let (dir, home) = folder("ranking-batch-fail");
    let files = [
        (
            "src/cart.ts",
            "export function cartTotal() {\n  return 1;\n}\n",
        ),
        (
            "src/order.ts",
            "export function orderTotal() {\n  return 3;\n}\n",
        ),
    ];
    let shop = repo(&dir, &home, "shop", &files, false);
    let lib = repo(&dir, &home, "lib", &files, false);
    let logs = dir.join("logs");
    let pointer = |path: &str| format!("{path}:1-3  function f()  [abc1234]");
    let read = |root: &str, path: &str| json!({"file_path": format!("{root}/{path}"), "offset": 1, "limit": 3});
    // Edits the line at `i` of `log` with `f`.
    let edit = |log: &mut Log, i: usize, f: &dyn Fn(&mut Value)| {
        let mut v: Value = serde_json::from_str(&log.lines[i]).unwrap();
        f(&mut v);
        log.lines[i] = v.to_string();
    };
    let failed = |v: &mut Value| v["message"]["content"][0]["is_error"] = json!(true);

    // In shop: a batch of two whose first call failed and whose second names the file read
    // next first; then a batch of two that both failed.
    let mut log = Log::new(&shop, 1);
    log.batch(&[
        ("order", "an error"),
        ("cart total", &pointer("src/cart.ts")),
    ]);
    edit(&mut log, 2, &failed);
    log.call("Read", read(&shop, "src/cart.ts"), "x");
    let start = log.lines.len();
    log.batch(&[("cart", "an error"), ("order", "another error")]);
    edit(&mut log, start + 2, &failed);
    edit(&mut log, start + 3, &failed);
    log.call("Read", read(&shop, "src/order.ts"), "x");
    log.write(&logs.join("s1.jsonl"));

    // In lib: a batch of two, the second with a kind `locate` does not know, so its replay
    // fails.
    let mut log = Log::new(&lib, 1);
    log.batch(&[
        ("cart total", &pointer("src/cart.ts")),
        ("order", &pointer("src/order.ts")),
    ]);
    edit(&mut log, 1, &|v| {
        v["message"]["content"][0]["input"]["kind"] = json!("bogus")
    });
    log.call("Read", read(&lib, "src/cart.ts"), "x");
    log.write(&logs.join("s2.jsonl"));

    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let shop = repo_figures(&v, "shop");
    assert_eq!(
        (&shop["calls"], &shop["batches"], &shop["batched_calls"]),
        (&json!(4), &json!(2), &json!(4)),
        "{shop:#}"
    );
    assert_eq!(
        shop["skipped"],
        json!({"no_answer": 1, "no_follow_up": 0, "worktree_gone": 0, "not_indexed": 0,
               "replay_failed": 0})
    );
    assert_eq!(
        shop["logged"],
        json!({"calls": 1, "rank1": 1, "top3": 1, "top5": 1, "anywhere": 1, "missing": 0,
               "mrr": 1.0})
    );
    assert_eq!(shop["replay"]["calls"], json!(1));
    let lib = repo_figures(&v, "lib");
    assert_eq!(
        lib["skipped"],
        json!({"no_answer": 0, "no_follow_up": 0, "worktree_gone": 0, "not_indexed": 0,
               "replay_failed": 1}),
        "{lib:#}"
    );
    assert_eq!(lib["logged"]["calls"], json!(1));
    assert_eq!(lib["logged_replayed"]["calls"], json!(0));
    assert_eq!(lib["replay"]["calls"], json!(0));
    // The failed calls are not replayed; both of lib's calls were.
    assert_eq!(v["replays"], json!(3));
    for f in [shop, lib, &v["total"]] {
        let n = |v: &Value| v.as_u64().unwrap();
        assert_eq!(
            n(&f["calls"]) - n(&f["batched_calls"]) + n(&f["batches"]),
            n(&f["skipped"]["no_answer"])
                + n(&f["skipped"]["no_follow_up"])
                + n(&f["logged"]["calls"]),
            "{f:#}"
        );
    }
}

/// Rule 4 for a batch: each call's answer is followed when one of the next max(5, batch size)
/// file-touching calls after the batch touches a file it named; a touch between two calls of
/// the batch does not count.
#[test]
fn a_batch_is_followed_by_the_touches_after_it() {
    let (dir, home) = folder("follow-batch");
    let names = ["a", "b", "c", "d", "e", "f", "x"];
    let files: Vec<(String, String)> = names
        .iter()
        .map(|n| {
            (
                format!("src/{n}.ts"),
                format!("export function {n}Thing() {{}}\n"),
            )
        })
        .collect();
    let files: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let shop = repo(&dir, &home, "shop", &files, false);
    let logs = dir.join("logs");
    let pointers: Vec<String> = names[..6]
        .iter()
        .map(|n| format!("src/{n}.ts:1-1  function {n}Thing()  [abc1234]"))
        .collect();
    let calls: Vec<(&str, &str)> = names[..6]
        .iter()
        .zip(&pointers)
        .map(|(n, p)| (*n, p.as_str()))
        .collect();
    let mut log = Log::new(&shop, 1);
    log.batch(&calls);
    // Six touches after the batch: a, c, e and (sixth) f are followed; b only seventh, and d
    // never. (Counted from each call with a window of 5, as before, f was not followed.)
    for n in ["x", "a", "c", "e", "x", "f", "b"] {
        log.call(
            "Read",
            json!({"file_path": format!("{shop}/src/{n}.ts"), "offset": 1, "limit": 1}),
            "x",
        );
    }
    log.write(&logs.join("s1.jsonl"));
    // In lib, a batch of two with a Read of the first answer's file between its calls, in the
    // same message, and none after: neither is followed (the window starts after the message).
    let lib = repo(&dir, &home, "lib", &files, false);
    let mut log = Log::new(&lib, 1);
    log.batch(&[("a", &pointers[0]), ("b", &pointers[1])]);
    let mut read: Value = serde_json::from_str(&log.lines[0]).unwrap();
    read["message"]["content"][0] = json!({"type": "tool_use", "id": "toolu_between",
        "name": "Read", "input": {"file_path": format!("{lib}/src/a.ts")}});
    log.lines.insert(1, read.to_string());
    log.write(&logs.join("s2.jsonl"));
    let (text, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        repo_figures(&v, "shop")["locate"],
        json!({"calls": 6, "with_pointers": 6, "not_followed": 2}),
        "{v:#}"
    );
    assert_eq!(
        repo_figures(&v, "lib")["locate"],
        json!({"calls": 2, "with_pointers": 2, "not_followed": 2}),
        "{v:#}"
    );
    assert!(
        text.contains("The calls are counted from after the assistant message the `locate` was in"),
        "{text}"
    );
}

impl Log {
    /// A `locate` call and, in the same assistant message, a parallel call of `tool`: both
    /// lines with the message's id, then both results.
    fn parallel(&mut self, query: &str, answer: &str, tool: &str, input: Value) -> &mut Log {
        let n = self.lines.len();
        let message = format!("msg_parallel_{n}");
        let uses = [
            ("mcp__beacon__locate", json!({ "query": query }), answer),
            (tool, input, "x"),
        ];
        for (i, (name, input, _)) in uses.iter().enumerate() {
            self.lines.push(
                json!({
                    "type": "assistant", "timestamp": self.ts, "cwd": self.cwd,
                    "message": {"id": message,
                        "usage": {"input_tokens": 1, "output_tokens": 1},
                        "content": [{"type": "tool_use", "id": format!("toolu_{n}_{i}"),
                                     "name": name, "input": input}]},
                })
                .to_string(),
            );
        }
        for (i, (_, _, result)) in uses.iter().enumerate() {
            self.lines.push(
                json!({
                    "type": "user", "timestamp": self.ts, "cwd": self.cwd,
                    "message": {"content": [{"type": "tool_result",
                        "tool_use_id": format!("toolu_{n}_{i}"), "content": result}]},
                })
                .to_string(),
            );
        }
        self
    }
}

/// A call in the same assistant message as a `locate` was made before its answer arrived, so
/// it is no touch, for a lone call as for a batch: the window starts after the message, in the
/// ranking score and in rule 4.
#[test]
fn a_call_in_the_same_message_as_a_locate_is_no_touch() {
    let (dir, home) = folder("same-message");
    let shop = repo(
        &dir,
        &home,
        "shop",
        &[
            (
                "src/cart.ts",
                "export function cartTotal() {\n  return 1;\n}\n",
            ),
            (
                "src/tax.ts",
                "export function taxRate() {\n  return 2;\n}\n",
            ),
            (
                "src/order.ts",
                "export function orderTotal() {\n  return 3;\n}\n",
            ),
        ],
        false,
    );
    let logs = dir.join("logs");
    let pointer = |path: &str| format!("{path}:1-3  function f()  [abc1234]");
    let read = |path: &str| json!({"file_path": format!("{shop}/{path}"), "offset": 1, "limit": 3});
    // A parallel Read of the first file the answer names, then a later Read of its second: the
    // later one is the file touched next (rank 2), and it follows the answer.
    Log::new(&shop, 1)
        .parallel(
            "cart total",
            &format!("{}\n{}", pointer("src/tax.ts"), pointer("src/cart.ts")),
            "Read",
            read("src/tax.ts"),
        )
        .call("Read", read("src/cart.ts"), "x")
        .write(&logs.join("s1.jsonl"));
    // Only a parallel Read of the file the answer names: no file touched after, not followed.
    Log::new(&shop, 1)
        .parallel(
            "order",
            &pointer("src/order.ts"),
            "Read",
            read("src/order.ts"),
        )
        .write(&logs.join("s2.jsonl"));
    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let shop_figures = repo_figures(&v, "shop");
    assert_eq!(shop_figures["calls"], json!(2), "{shop_figures:#}");
    assert_eq!(shop_figures["batches"], json!(0));
    assert_eq!(shop_figures["skipped"]["no_follow_up"], json!(1));
    assert_eq!(
        shop_figures["logged"],
        json!({"calls": 1, "rank1": 0, "top3": 1, "top5": 1, "anywhere": 1, "missing": 0,
               "mrr": 0.5})
    );
    let (_, v) = report(&home, &["--logs", &logs.to_string_lossy()]);
    assert_eq!(
        repo_figures(&v, "shop")["locate"],
        json!({"calls": 2, "with_pointers": 2, "not_followed": 1}),
        "{v:#}"
    );
}

/// shop for the reasons of `misses --ranking` (decision 0056): one call for each reason, each
/// followed by a Read of the file it stands for, all in the main worktree. `src/gen/` holds 30
/// files with `alpha` and `beta` on two lines each, so the text stage keeps them before
/// `src/zeta.ts`, which holds both once; `.beacon.toml` hides `src/hidden/`; a linked worktree
/// the index synced holds `src/extra.ts`, which the main worktree does not.
fn reasons_fixture(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (dir, home) = folder(name);
    let mut files: Vec<(String, String)> = [
        (".beacon.toml", "[exclude]\nsearch = [\"src/hidden/**\"]\n"),
        (
            "src/cart.ts",
            "export function cartTotal(items: number[]) {\n  return items.length;\n}\n",
        ),
        (
            "src/order.ts",
            "export function orderTotal() {\n  return 3;\n}\n",
        ),
        (
            "src/cart_helpers.ts",
            "export function cartTotalHelper() {\n  return 1;\n}\n",
        ),
        (
            "tests/cart.test.ts",
            "import { cartTotal } from '../src/cart';\ntest('sums', () => cartTotal([]));\n",
        ),
        (
            "src/hidden/secret.ts",
            "export function secretThing() {\n  return 0;\n}\n",
        ),
        (
            "src/notes.ts",
            "export function noteKeeper() {\n  // delta: parse the input\n  return 'x';\n}\n",
        ),
        (
            "src/zeta.ts",
            "export function zeta() {\n  // alpha\n  return 'beta';\n}\n",
        ),
    ]
    .iter()
    .map(|(p, t)| (p.to_string(), t.to_string()))
    .collect();
    for i in 0..30 {
        files.push((
            format!("src/gen/f{i:02}.ts"),
            format!("// alpha beta\n// alpha beta\nexport const g{i:02} = 1;\n"),
        ));
    }
    let refs: Vec<(&str, &str)> = files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .collect();
    let shop = repo(&dir, &home, "shop", &refs, false);
    // A linked worktree the index synced, with a file the main worktree does not have.
    let wt = dir.join("shop-extra");
    git(
        Path::new(&shop),
        &[
            "worktree",
            "add",
            "-q",
            &wt.to_string_lossy(),
            "-b",
            "extra",
        ],
    );
    write(&wt, "src/extra.ts", "export function extraThing() {}\n");
    git(&wt, &["add", "."]);
    git(&wt, &["commit", "-q", "-m", "extra"]);
    let c = beacon::git::discover(&wt).unwrap();
    let mut store = Store::open(&home.join("index.db")).unwrap();
    store::sync(&mut store, &c).unwrap();
    beacon::index::index_worktree(&mut store, &c).unwrap();
    drop(store);

    let logs = dir.join("logs");
    let read = |path: &str| json!({"file_path": format!("{shop}/{path}"), "offset": 1, "limit": 3});
    let mut log = Log::new(&shop, 1);
    for (input, path) in [
        // Rank 1: no reason.
        (json!({"query": "cartTotal"}), "src/cart.ts"),
        // Below the exact name.
        (json!({"query": "cartTotal"}), "src/cart_helpers.ts"),
        // Ranked second, cut by a budget that shows one line; tied with the first.
        (json!({"query": "total", "budget": 1}), "src/order.ts"),
        // Third, below two files of the same score with shorter paths.
        (json!({"query": "total"}), "src/cart_helpers.ts"),
        // Below the file named `cart`, which scores higher.
        (
            json!({"query": "cart", "kind": "code"}),
            "src/cart_helpers.ts",
        ),
        // Holds both words, but the text stage keeps the 30 files of `src/gen/`.
        (json!({"query": "alpha beta"}), "src/zeta.ts"),
        // Holds `delta`, and `parse`, the stem of `parsing`.
        (json!({"query": "parsing delta omega"}), "src/notes.ts"),
        // Holds no term.
        (json!({"query": "kappa"}), "src/order.ts"),
        // A test file after code answered.
        (json!({"query": "cartTotal"}), "tests/cart.test.ts"),
        // Hidden by the profile.
        (json!({"query": "secretThing"}), "src/hidden/secret.ts"),
        // Only the other worktree holds it.
        (json!({"query": "cartTotal"}), "src/extra.ts"),
    ] {
        log.call("mcp__beacon__locate", input, "nothing found for \"x\"")
            .call("Read", read(path), "x");
    }
    // A batch: `total` ranks the file third, `kappa` not at all; the batch keeps `below`.
    log.batch(&[("total", "nothing found"), ("kappa", "nothing found")])
        .call("Read", read("src/cart_helpers.ts"), "x")
        .write(&logs.join("s1.jsonl"));
    (dir, home, logs)
}

/// The diagnosis of one miss: the one for `query` whose file touched next is `file`.
fn diagnosis<'a>(v: &'a Value, query: &str, file: &str) -> &'a Value {
    v["diagnoses"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["query"] == query && d["file"] == file)
        .unwrap_or_else(|| panic!("no diagnosis for {query} / {file} in {v:#}"))
}

#[test]
fn ranking_says_why_the_file_touched_next_was_not_first() {
    let (_dir, home, logs) = reasons_fixture("ranking-reasons");
    let logs = logs.to_string_lossy().into_owned();
    let v = ranking(&home, &["--logs", &logs]);
    let shop = repo_figures(&v, "shop");
    assert_eq!(shop["replay"]["calls"], json!(12), "{shop:#}");
    assert_eq!(shop["replay"]["rank1"], json!(1), "{shop:#}");
    assert_eq!(
        shop["reasons"],
        json!({"misses": 11, "below": 4, "budget": 1, "text_cap": 1, "some_terms": 1,
               "no_terms": 1, "other_kind": 1, "hidden": 1, "not_in_view": 1, "unknown": 0,
               "stem": 1, "text_unread": 0,
               "first_by": {"name": 1, "terms": 0, "test": 0, "score": 1, "tie": 3}}),
        "{v:#}"
    );
    assert_eq!(v["total"]["reasons"], shop["reasons"]);
    assert_eq!(v["diagnoses"].as_array().unwrap().len(), 11);

    let d = diagnosis(&v, "cartTotal", "src/cart_helpers.ts");
    assert_eq!(d["reason"], json!("below"));
    assert_eq!(d["rank"], json!(2));
    assert_eq!(
        d["above"],
        json!({"name": 1, "terms": 0, "test": 0, "score": 0, "tie": 0, "first": "name"})
    );
    let d = diagnosis(&v, "total", "src/order.ts");
    assert_eq!(
        (&d["reason"], &d["rank"], &d["full_rank"], &d["budget"]),
        (&json!("budget"), &Value::Null, &json!(2), &json!(1))
    );
    assert_eq!(d["above"]["first"], json!("tie"));
    let d = diagnosis(&v, "total", "src/cart_helpers.ts");
    assert_eq!((&d["reason"], &d["rank"]), (&json!("below"), &json!(3)));
    assert_eq!(d["above"]["tie"], json!(2));
    let d = diagnosis(&v, "cart", "src/cart_helpers.ts");
    assert_eq!(
        (&d["reason"], &d["kind"]),
        (&json!("below"), &json!("code"))
    );
    assert_eq!(d["above"]["first"], json!("score"));
    let d = diagnosis(&v, "alpha beta", "src/zeta.ts");
    assert_eq!(d["reason"], json!("text_cap"));
    assert_eq!(
        (&d["text_candidates"], &d["text_read"], &d["missing_terms"]),
        (&json!(31), &json!(true), &json!([]))
    );
    let d = diagnosis(&v, "parsing delta omega", "src/notes.ts");
    assert_eq!(d["reason"], json!("some_terms"));
    assert_eq!(d["missing_terms"], json!(["parsing", "omega"]));
    assert_eq!((&d["stem"], &d["words"]), (&json!(true), &json!(3)));
    let d = diagnosis(&v, "kappa", "src/order.ts");
    assert_eq!(
        (&d["reason"], &d["stem"]),
        (&json!("no_terms"), &json!(false))
    );
    assert_eq!(
        diagnosis(&v, "cartTotal", "tests/cart.test.ts")["reason"],
        json!("other_kind")
    );
    assert_eq!(
        diagnosis(&v, "secretThing", "src/hidden/secret.ts")["reason"],
        json!("hidden")
    );
    let d = diagnosis(&v, "cartTotal", "src/extra.ts");
    assert_eq!(
        (&d["reason"], &d["missing_terms"]),
        (&json!("not_in_view"), &Value::Null)
    );

    // By words and by kind: a batch counts with the call that stands for it (`total`).
    let words = v["by_words"].as_array().unwrap();
    assert_eq!(
        words.iter().map(|w| w["words"].clone()).collect::<Vec<_>>(),
        [
            json!("0-1"),
            json!("2"),
            json!("3"),
            json!("4-5"),
            json!("6+")
        ]
    );
    assert_eq!(words[0]["replay"]["calls"], json!(10));
    assert_eq!(words[0]["reasons"]["misses"], json!(9));
    assert_eq!(words[1]["reasons"]["text_cap"], json!(1));
    assert_eq!(words[2]["reasons"]["some_terms"], json!(1));
    assert_eq!(words[3]["replay"]["calls"], json!(0));
    let kinds = v["by_kind"].as_array().unwrap();
    assert_eq!(
        kinds
            .iter()
            .map(|k| (k["kind"].clone(), k["replay"]["calls"].clone()))
            .collect::<Vec<_>>(),
        [(json!("code"), json!(1)), (json!("none"), json!(11))]
    );
    assert_eq!(kinds[0]["reasons"]["below"], json!(1));

    // The text: the reasons per repo, what ranked above, by words and by kind.
    let out = misses(&home, &["--ranking", "--logs", &logs]);
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for want in [
        "## Why the file touched next was not first",
        "| Repo | Misses | Below others | Cut by the budget | Text stage cap | Some terms only | No term | Other kind | Hidden | Not in view | Stem would match |",
        "| shop | 11 | 4 (36.4%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) | 1 (9.1%) |",
        "Of the 1 text stage cap misses, 0 were beyond the 500 files",
        "## What ranked above it",
        "| shop | 5 | 1 (20.0%) | 0 (0.0%) | 0 (0.0%) | 1 (20.0%) | 3 (60.0%) |",
        "| Words | Calls | Rank 1 | MRR | Misses |",
        "| 0-1 | 10 | 1 (10.0%) |",
        "| Kind | Calls | Rank 1 | MRR | Misses |",
        "| code | 1 | 0 (0.0%) | 0.500 | 1 | 1 (100.0%) |",
        "with the reasons of 11 misses.",
    ] {
        assert!(text.contains(want), "missing {want:?} in {text}");
    }
}

/// The reasons, like the replays, write nothing: the git reader, the file texts and the batch's
/// read transaction included.
#[test]
fn ranking_reasons_write_nothing() {
    let (_dir, home, logs) = reasons_fixture("ranking-reasons-ro");
    let v = ranking_read_only(&home, &logs);
    assert_eq!(v["total"]["reasons"]["misses"], json!(11), "{v:#}");
}

/// A file touched next whose text cannot be read (an overlay file changed again since the last
/// sync) keeps the reasons that do not need its text, and gets no reason where one would: not
/// "no term" for a file whose indexed text holds the query's word.
#[test]
fn ranking_reason_of_an_unreadable_file_is_unknown_not_no_term() {
    let (dir, home, logs) = reasons_fixture("ranking-reasons-overlay");
    let shop = format!("{}/shop", dir.to_string_lossy());
    let root = Path::new(&shop);
    write(
        root,
        "src/order.ts",
        "export function orderTotal() {\n  // lambda\n  return 3;\n}\n",
    );
    let c = beacon::git::discover(root).unwrap();
    let mut store = Store::open(&home.join("index.db")).unwrap();
    store::sync(&mut store, &c).unwrap();
    beacon::index::index_worktree(&mut store, &c).unwrap();
    drop(store);
    write(
        root,
        "src/order.ts",
        "export function orderTotal() {\n  return 4;\n}\n",
    );
    let read = json!({"file_path": format!("{shop}/src/order.ts"), "offset": 1, "limit": 3});
    Log::new(&shop, 1)
        .call(
            "mcp__beacon__locate",
            json!({"query": "lambda"}),
            "nothing found",
        )
        .call("Read", read, "x")
        .write(&logs.join("s2.jsonl"));
    let v = ranking(&home, &["--logs", &logs.to_string_lossy()]);
    let d = diagnosis(&v, "lambda", "src/order.ts");
    assert_eq!(
        (&d["reason"], &d["missing_terms"], &d["stem"]),
        (&Value::Null, &Value::Null, &json!(false)),
        "{v:#}"
    );
    // Ranked but cut by the budget needs no text; holding no term does.
    let d = diagnosis(&v, "total", "src/order.ts");
    assert_eq!(
        (&d["reason"], &d["missing_terms"]),
        (&json!("budget"), &Value::Null)
    );
    assert_eq!(
        diagnosis(&v, "kappa", "src/order.ts")["reason"],
        Value::Null
    );
    assert_eq!(v["total"]["reasons"]["unknown"], json!(2));
}
