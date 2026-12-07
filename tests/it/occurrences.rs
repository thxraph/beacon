//! `occurrences` through the daemon and the command line (decision 0079): each mode, the path,
//! glob, case, context and budget, files the index skips, files the profile excludes, binary
//! files, regex errors, another worktree and session dedup. The MCP process's side is in
//! `mcp.rs`.

use crate::common;

use beacon::client::Client;
use common::{Guard, git, write};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A long line whose match lies past its 160th character.
fn long_line() -> String {
    format!("{}needle{}", "x".repeat(200), "y".repeat(100))
}

/// A fresh repo with matches in indexed code, in files the index skips (`.json`, `.txt`, no
/// extension), a CRLF file, a long line, a binary file, and files the profile excludes from
/// search (`vendor/`, counted) and from the index (`generated/`, never read); returns the repo
/// and the home.
fn setup(name: &str) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("occurrences", name);
    write(
        &repo,
        ".beacon.toml",
        "[exclude]\nsearch = [\"vendor/**\"]\nnever_index = [\"generated/**\"]\n",
    );
    write(
        &repo,
        "src/cart.ts",
        "export class Cart {\n    total(): number {\n        return this.needle + 1;\n    }\n\tneedle = 2;\n}\n",
    );
    write(&repo, "src/win.ts", "const a = 1;\r\nconst needle = 2;\r\n");
    write(&repo, "src/deep/long.ts", &format!("{}\n", long_line()));
    write(&repo, "data/conf.json", "{\"needle\": true}\n");
    write(&repo, "notes.txt", "a needle in text\nNEEDLE loud\n");
    write(&repo, "LICENSE", "no extension needle\n");
    write(&repo, "vendor/lib.js", "needle();\nneedle();\n");
    write(&repo, "generated/out.ts", "export const needle = 1;\n");
    std::fs::create_dir_all(repo.join("assets")).unwrap();
    std::fs::write(repo.join("assets/logo.bin"), b"\x00\x01needle\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    (repo, dir.join("home"))
}

fn beacon(dir: &Path, home: &Path, args: &[&str]) -> Output {
    Command::new(common::exe())
        .args(args)
        .current_dir(dir)
        .env("BEACON_HOME", home)
        .env("BEACON_REFRESH_MS", "0")
        .env("BEACON_WALK_MS", "0")
        .output()
        .unwrap()
}

/// `beacon occurrences <args>` in `dir`, asserted to succeed.
fn occ(dir: &Path, home: &Path, args: &[&str]) -> String {
    let mut all = vec!["occurrences"];
    all.extend_from_slice(args);
    common::stdout(&beacon(dir, home, &all))
        .trim_end()
        .to_string()
}

/// The daemon's `occurrences` for `params` in `repo`.
fn ask(c: &mut Client, repo: &Path, mut params: Value) -> String {
    params["cwd"] = json!(repo.to_string_lossy());
    c.call("occurrences", params)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

/// The excluded files' line; the binary file is named only when nothing was found or the call
/// named it.
const NOTES: &str = "+ 2 in 1 file the profile excludes (not listed)";

#[test]
fn lines_files_and_count_cover_the_files_the_index_skips() {
    let (repo, home) = setup("modes");
    let _guard = Guard(home.clone());
    let long = format!("…{}needle{}", "x".repeat(54), "y".repeat(100));
    assert_eq!(
        occ(&repo, &home, &["needle"]),
        format!(
            "LICENSE (1)\n1: no extension needle\n\
             data/conf.json (1)\n1: {{\"needle\": true}}\n\
             notes.txt (1)\n1: a needle in text\n\
             src/cart.ts (2)\n3: return this.needle + 1;\n5: needle = 2;\n\
             src/deep/long.ts (1)\n1: {long}\n\
             src/win.ts (1)\n2: const needle = 2;\n{NOTES}"
        )
    );
    let files = "LICENSE (1)\ndata/conf.json (1)\nnotes.txt (1)\nsrc/cart.ts (2)\n\
                 src/deep/long.ts (1)\nsrc/win.ts (1)";
    assert_eq!(
        occ(&repo, &home, &["needle", "--mode", "files"]),
        format!("{files}\n{NOTES}")
    );
    assert_eq!(
        occ(&repo, &home, &["needle", "--mode", "count"]),
        format!("7 lines in 6 files\n{files}\n{NOTES}")
    );
    // Case: sensitive by default, like grep.
    assert_eq!(
        occ(
            &repo,
            &home,
            &["needle", "--case", "insensitive", "--path", "notes.txt"]
        ),
        "notes.txt (2)\n1: a needle in text\n2: NEEDLE loud"
    );
    assert_eq!(
        occ(&repo, &home, &["zzz"]),
        "no occurrences of \"zzz\"\nskipped 1 binary file"
    );
}

#[test]
fn path_glob_context_and_regex() {
    let (repo, home) = setup("scope");
    let _guard = Guard(home.clone());
    let src = "src/cart.ts (2)\n3: return this.needle + 1;\n5: needle = 2;";
    // A folder, repo-relative (with `./` and `\`) or absolute.
    let abs = repo.join("src").join("cart.ts");
    for path in ["src/cart.ts", ".\\src\\cart.ts", abs.to_str().unwrap()] {
        assert_eq!(
            occ(&repo, &home, &["needle", "--path", path]),
            src,
            "{path}"
        );
    }
    let under_src = occ(
        &repo,
        &home,
        &["needle", "--path", "src/", "--mode", "files"],
    );
    assert_eq!(
        under_src,
        "src/cart.ts (2)\nsrc/deep/long.ts (1)\nsrc/win.ts (1)"
    );
    // From a folder below the root, the path is still the repo's.
    assert_eq!(
        occ(
            &repo.join("src"),
            &home,
            &["needle", "--path", "src/cart.ts"]
        ),
        src
    );
    assert_eq!(
        occ(&repo, &home, &["needle", "--path", "nowhere"]),
        "no occurrences of \"needle\"; no file of this worktree under nowhere"
    );
    // A glob without `/` matches file names; with one, paths. `exclude.search` files still
    // count; `never_index` files (`generated/out.ts`) are not read.
    assert_eq!(
        occ(
            &repo,
            &home,
            &["needle", "--glob", "*.ts", "--mode", "files"]
        ),
        "src/cart.ts (2)\nsrc/deep/long.ts (1)\nsrc/win.ts (1)"
    );
    assert_eq!(
        occ(&repo, &home, &["needle", "--glob", "*.js"]),
        "no occurrences of \"needle\"\n+ 2 in 1 file the profile excludes (not listed)"
    );
    // A `path` `never_index` matches gets `read`'s wording, from the globs alone: the same
    // whether the file exists or not.
    for path in ["generated/out.ts", "generated/none.ts"] {
        assert_eq!(
            occ(&repo, &home, &["needle", "--path", path]),
            format!("no occurrences of \"needle\"; {path} is excluded by the profile")
        );
    }
    let out = occ(&repo, &home, &["needle", "--path", "generated", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["total"], json!({"lines": 0, "files": 0}), "{v}");
    assert_eq!(v["excluded"], json!({"lines": 0, "files": 0}), "{v}");
    // A skipped file is named when the call names it, here through a glob.
    assert_eq!(
        occ(&repo, &home, &["needle", "--glob", "*", "--mode", "files"]),
        "LICENSE (1)\ndata/conf.json (1)\nnotes.txt (1)\nsrc/cart.ts (2)\n\
         src/deep/long.ts (1)\nsrc/win.ts (1)\n\
         + 2 in 1 file the profile excludes (not listed)\nskipped 1 binary file"
    );
    assert_eq!(
        occ(
            &repo,
            &home,
            &["needle", "--glob", "src/*.ts", "--mode", "files"]
        ),
        "src/cart.ts (2)\nsrc/win.ts (1)"
    );
    // Context lines, `N-`, merged between close matches.
    assert_eq!(
        occ(
            &repo,
            &home,
            &["needle", "--path", "src/cart.ts", "--context", "1"]
        ),
        "src/cart.ts (2)\n2- total(): number {\n3: return this.needle + 1;\n4- }\n\
         5: needle = 2;\n6- }"
    );
    let out = beacon(&repo, &home, &["occurrences", "needle", "--context", "4"]);
    assert!(!out.status.success(), "{out:?}");
    // A regex, and one with lookaround: a clear error.
    assert_eq!(
        occ(
            &repo,
            &home,
            &["needle\\s*=\\s*\\d", "--regex", "--mode", "files"]
        ),
        "src/cart.ts (1)\nsrc/win.ts (1)"
    );
    let out = beacon(&repo, &home, &["occurrences", "(?<=x)needle", "--regex"]);
    assert_eq!(out.status.code(), Some(1));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("lookaround and backreferences are not supported; use the shell"),
        "{err}"
    );
    // A literal is a literal.
    assert_eq!(
        occ(&repo, &home, &["this.needle", "--mode", "count"]),
        "1 line in 1 file\nsrc/cart.ts (1)"
    );
}

#[test]
fn the_budget_cuts_with_a_tail_and_all_lists_every_line() {
    let (repo, home) = setup("budget");
    let _guard = Guard(home.clone());
    let many: String = (1..=1000).map(|i| format!("needle {i}\n")).collect();
    write(&repo, "big.txt", &many);
    write(&repo, "zz.txt", "needle last\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "big"]);
    let cut = occ(
        &repo,
        &home,
        &["needle", "--path", "big.txt", "--budget", "100"],
    );
    assert!(cut.len() <= 100 * 4 + 200, "{}", cut.len());
    let last = cut.lines().last().unwrap();
    let shown = cut.lines().filter(|l| l.contains(": needle")).count();
    assert_eq!(
        last,
        format!(
            "… {} more in 1 file (budget 100; narrow with path or glob, or raise the budget)",
            1000 - shown
        )
    );
    // The default budget (2,000 tokens) cuts 1,000 lines too, and counts the files left.
    let cut = occ(
        &repo,
        &home,
        &["needle", "--glob", "*.txt", "--mode", "lines"],
    );
    assert!(cut.contains(" more in 3 files (budget 2000;"), "{cut}");
    let all = occ(
        &repo,
        &home,
        &["needle", "--path", "big.txt", "--budget", "all"],
    );
    assert_eq!(all.lines().count(), 1001);
    assert!(all.ends_with("1000: needle 1000"));
    // Over MCP, `all` is held to the cap the MCP process sends (decision 0045).
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let capped = ask(
        &mut c,
        &repo,
        json!({"text": "needle", "path": "big.txt", "budget": "all", "cap": 100}),
    );
    assert!(
        capped.ends_with(
            "(budget all held to 100, the most an answer over MCP gets; narrow with path or glob)"
        ),
        "{capped}"
    );
    // So is a budget at or over the cap, as a number or as digits (audit 45 F5).
    for budget in [json!(500), json!("500")] {
        let capped = ask(
            &mut c,
            &repo,
            json!({"text": "needle", "path": "big.txt", "budget": budget, "cap": 100}),
        );
        assert!(
            capped.ends_with(
                "(budget 500 held to 100, the most an answer over MCP gets; narrow with path or glob)"
            ),
            "{capped}"
        );
    }
    let capped = ask(
        &mut c,
        &repo,
        json!({"text": "needle", "path": "big.txt", "budget": 100, "cap": 100}),
    );
    assert!(
        capped
            .ends_with("(budget 100, the most an answer over MCP gets; narrow with path or glob)"),
        "{capped}"
    );
    // `files` mode is cut the same way.
    let files = ask(
        &mut c,
        &repo,
        json!({"text": "needle", "mode": "files", "budget": 5}),
    );
    assert!(files.starts_with("LICENSE (1)\n"), "{files}");
    assert!(files.contains("\n… "), "{files}");
}

#[test]
fn json_lists_every_file_and_line() {
    let (repo, home) = setup("json");
    let _guard = Guard(home.clone());
    let out = occ(&repo, &home, &["needle", "--path", "src/cart.ts", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(
        v,
        json!({"v": 1, "text": "needle", "regex": false, "mode": "lines",
            "total": {"lines": 2, "files": 1},
            "files": [{"path": "src/cart.ts", "count": 2, "lines": [
                {"line": 3, "text": "return this.needle + 1;"},
                {"line": 5, "text": "needle = 2;"}]}],
            "excluded": {"lines": 0, "files": 0},
            "skipped": {"binary": 0, "large": 0}})
    );
    let out = occ(&repo, &home, &["needle", "--mode", "count", "--json"]);
    let v: Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["total"], json!({"lines": 7, "files": 6}));
    assert_eq!(v["files"][0], json!({"path": "LICENSE", "count": 1}));
    assert_eq!(v["excluded"], json!({"lines": 2, "files": 1}));
    assert_eq!(v["skipped"], json!({"binary": 1, "large": 0}));
    // An error is the envelope's.
    let out = beacon(&repo, &home, &["occurrences", "a(", "--regex", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["error"]["code"], "failed", "{v}");
}

#[test]
fn untracked_and_edited_files_are_searched_as_they_are() {
    let (repo, home) = setup("overlay");
    let _guard = Guard(home.clone());
    // The daemon walks for untracked files on every refresh (`BEACON_WALK_MS=0`).
    occ(&repo, &home, &["needle"]);
    write(&repo, "src/new.ts", "const needle = 'new';\n");
    write(&repo, "notes.txt", "no match now\n");
    let files = occ(&repo, &home, &["needle", "--mode", "files"]);
    assert!(files.contains("src/new.ts (1)"), "{files}");
    assert!(!files.contains("notes.txt"), "{files}");
}

#[test]
fn an_absolute_path_in_another_worktree_answers_from_it() {
    let (repo, home) = setup("worktree");
    let _guard = Guard(home.clone());
    let wt = repo.parent().unwrap().join("wt");
    git(
        &repo,
        &["worktree", "add", "-q", "-b", "two", wt.to_str().unwrap()],
    );
    write(&wt, "src/cart.ts", "const needle = 'only here';\n");
    occ(&wt, &home, &["needle"]);
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let path = wt.join("src");
    let got = ask(
        &mut c,
        &repo,
        json!({"text": "needle", "path": path.to_string_lossy()}),
    );
    let root = beacon::git::discover(&wt).unwrap().root;
    assert_eq!(
        got,
        format!(
            "repo root: {root}\nsrc/cart.ts (1)\n1: const needle = 'only here';\n\
             src/deep/long.ts (1)\n1: …{}needle{}\nsrc/win.ts (1)\n2: const needle = 2;",
            "x".repeat(54),
            "y".repeat(100)
        )
    );
}

#[test]
fn the_same_answer_again_is_one_line_for_the_same_agent() {
    let (repo, home) = setup("dedup");
    let _guard = Guard(home.clone());
    occ(&repo, &home, &["needle"]);
    let mut c = Client::connect_existing(&home).unwrap().unwrap();
    let call = |agent: &str, again: bool| {
        json!({"text": "needle", "path": "src/cart.ts", "session": "s1", "agent": agent,
            "again": again})
    };
    let full = ask(&mut c, &repo, call("", false));
    assert!(full.starts_with("src/cart.ts (2)\n"), "{full}");
    assert_eq!(
        ask(&mut c, &repo, call("", false)),
        beacon::served::SAME_ANSWER
    );
    assert_eq!(ask(&mut c, &repo, call("", true)), full);
    // Another agent of the session has its own context.
    assert_eq!(ask(&mut c, &repo, call("a1", false)), full);
    // A changed answer is sent in full.
    write(&repo, "src/cart.ts", "needle\n");
    let changed = ask(&mut c, &repo, call("", false));
    assert_eq!(changed, "src/cart.ts (1)\n1: needle");
    // The command line is never deduplicated.
    let cli = occ(&repo, &home, &["needle", "--path", "src/cart.ts"]);
    assert_eq!(occ(&repo, &home, &["needle", "--path", "src/cart.ts"]), cli);
}
