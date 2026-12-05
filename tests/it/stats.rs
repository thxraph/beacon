//! The `stats.*` methods in-process against temp homes with synthetic `state.db` rows, an
//! index of throwaway repos, baseline reports and bench results; and `beacon stats` through
//! the built binary.

use crate::common;

use beacon::ops::Ops;
use beacon::state::{Call, State};
use beacon::stats::{day_offset, period_start};
use common::{Guard, exe, folder, git, init, write};
use rusqlite::{Connection, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::process::Command;

fn repo(dir: &Path, name: &str) -> PathBuf {
    let repo = dir.join(name);
    for (path, text) in [
        (
            "src/cart.ts",
            "export function cartTotal() {\n  return 1;\n}\n",
        ),
        ("docs/guide.md", "# Guide\n\n## Setup\n\nRun it.\n"),
    ] {
        write(&repo, path, text);
    }
    init(&repo);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    repo
}

fn now() -> i64 {
    beacon::note::now()
}

fn call(time: i64, session: &str, repo: &str, tool: &str, tokens: usize, millis: u64) -> Call {
    Call {
        time,
        session: session.into(),
        repo: Some(repo.into()),
        worktree: Some(repo.trim_end_matches("/.git").into()),
        tool: tool.into(),
        request_bytes: 10,
        served_bytes: tokens * 4,
        tokens,
        millis,
        ok: true,
        full_bytes: None,
        given: false,
        failure: None,
    }
}

/// A hook row: the tool, its action, the path and the bytes.
type Touch<'a> = (&'a str, &'a str, Option<&'a str>, Option<i64>);

fn touch(home: &Path, time: i64, session: &str, repo: &str, row: Touch) {
    let (tool, action, path, bytes) = row;
    let conn = Connection::open(home.join("state.db")).unwrap();
    conn.execute(
        "INSERT INTO touch(time, session, repo, worktree, tool, action, path, bytes)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            time,
            session,
            repo,
            repo.trim_end_matches("/.git"),
            tool,
            action,
            path,
            bytes
        ],
    )
    .unwrap();
}

fn stats(home: &Path, method: &str, params: Value) -> Value {
    Ops::open(home).unwrap().handle(method, params).unwrap()
}

const SHOP: &str = "/work/shop/.git";
const MAPS: &str = "/work/maps/.git";

#[test]
fn activity_per_tool_figures_and_read_against_whole_files() {
    let (_dir, home) = folder("stats", "tools");
    let state = State::open(&home.join("state.db")).unwrap();
    let t = now() - 60;
    // locate: 20 calls taking 1..=20 ms, the last one failed.
    for ms in 1..=20u64 {
        let mut c = call(t, "s1", SHOP, "locate", 10, ms);
        c.ok = ms != 20;
        state.record(&c).unwrap();
    }
    let mut r = call(t, "s1", SHOP, "read", 100, 5);
    r.full_bytes = Some(3999);
    state.record(&r).unwrap();
    drop(state);

    let v = stats(&home, "stats.activity", json!({"days": 7}));
    assert_eq!(v["totals"]["calls"], json!(21), "{v}");
    assert_eq!(v["totals"]["tokens"], json!(300));
    assert_eq!(v["totals"]["failed"], json!(1));
    let locate = &v["tools"][0];
    assert_eq!(locate["tool"], json!("locate"));
    assert_eq!(locate["calls"], json!(20));
    assert_eq!(locate["tokens"], json!(200));
    assert_eq!(locate["median_ms"], json!(10));
    assert_eq!(locate["p95_ms"], json!(19));
    assert_eq!(locate["failed"], json!(1));
    assert_eq!(v["tools"][1]["tool"], json!("read"));
    assert_eq!(
        v["read_whole"],
        json!({"tokens": 100, "whole_tokens": 1000, "share": "10.0%"})
    );
    assert_eq!(v["per_day"].as_array().unwrap().len(), 7);
}

#[test]
fn activity_splits_days_at_midnight_and_filters_period_and_repo() {
    let (_dir, home) = folder("stats", "days");
    let (zone, offset) = day_offset();
    let n = now();
    let today = period_start(n, 1, offset);
    let state = State::open(&home.join("state.db")).unwrap();
    // One second before and after the start of today, an old call, and another repo.
    state
        .record(&call(today - 1, "s1", SHOP, "locate", 10, 3))
        .unwrap();
    state
        .record(&call(today, "s2", SHOP, "locate", 20, 3))
        .unwrap();
    state
        .record(&call(today, "s2", SHOP, "read", 30, 3))
        .unwrap();
    state
        .record(&call(n - 40 * 86_400, "s0", SHOP, "pack", 7, 3))
        .unwrap();
    state
        .record(&call(today, "s3", MAPS, "locate", 50, 3))
        .unwrap();
    drop(state);

    let v = stats(&home, "stats.activity", json!({"days": 2}));
    assert_eq!(v["zone"], json!(zone));
    let days = v["per_day"].as_array().unwrap();
    assert_eq!(days.len(), 2, "{v}");
    assert_eq!(
        days[0]["tools"],
        json!({"locate": {"calls": 1, "tokens": 10}})
    );
    assert_eq!(
        days[1]["tools"],
        json!({"locate": {"calls": 2, "tokens": 70}, "read": {"calls": 1, "tokens": 30}})
    );

    let today_only = stats(&home, "stats.activity", json!({"days": 1}));
    assert_eq!(today_only["totals"]["calls"], json!(3));

    let all = stats(&home, "stats.activity", json!({"days": 0}));
    assert_eq!(all["totals"]["calls"], json!(5));
    assert!(all["per_day"].as_array().unwrap().len() >= 41);
    assert_eq!(all["per_day"][0]["tools"]["pack"]["calls"], json!(1));

    let shop = stats(&home, "stats.activity", json!({"days": 2, "repo": SHOP}));
    assert_eq!(shop["totals"]["calls"], json!(3), "{shop}");
    assert_eq!(shop["repo"]["repo"], json!(SHOP));
    assert_eq!(shop["repo"]["name"], json!("shop"));
}

#[test]
fn activity_sessions_and_hook_figures() {
    let (_dir, home) = folder("stats", "hooks");
    let t = now() - 100;
    let state = State::open(&home.join("state.db")).unwrap();
    state.record(&call(t, "a", SHOP, "locate", 10, 1)).unwrap();
    state
        .record(&call(t + 1, "cli", SHOP, "locate", 10, 1))
        .unwrap();
    let mut read = call(t + 2, "b", SHOP, "read", 25, 1);
    read.served_bytes = 100;
    state.record(&read).unwrap();
    drop(state);

    // Before any hook row: the answer says the hooks recorded nothing, not zeros.
    let v = stats(&home, "stats.activity", json!({}));
    assert_eq!(v["hooks"]["recorded"], json!(false));
    assert!(
        v["hooks"]["reason"]
            .as_str()
            .unwrap()
            .contains("not installed"),
        "{v}"
    );
    assert_eq!(v["sessions"]["count"], json!(2));
    let recent: Vec<&str> = v["sessions"]["recent"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["session"].as_str().unwrap())
        .collect();
    // The command line's calls are no session (decision 0050).
    assert_eq!(recent, ["b", "a"]);

    for (session, tool, action, path, bytes) in [
        ("a", "SessionStart", "start", None, None),
        ("a", "Read", "read", Some("src/big.ts"), Some(900)),
        ("a", "Read", "read", Some("src/big.ts"), Some(1000)),
        ("c", "Bash", "read", Some("README.md"), Some(50)),
        ("c", "Grep", "search", None, None),
        ("c", "Edit", "edit", Some("src/big.ts"), Some(7)),
    ] {
        touch(&home, t, session, SHOP, (tool, action, path, bytes));
    }
    // Old rows outside the period.
    let old = t - 30 * 86_400;
    touch(
        &home,
        old,
        "z",
        SHOP,
        ("Read", "read", Some("old.ts"), Some(5)),
    );
    touch(
        &home,
        old,
        "y",
        MAPS,
        ("Read", "read", Some("map.ts"), Some(5)),
    );

    // Unlisted while unlisted repos are tracked, the sessions are served and lead; listed,
    // they lead as listed.
    let v = stats(&home, "stats.activity", json!({"days": 7}));
    let h = &v["hooks"];
    assert_eq!(h["sessions"], json!(0), "{v}");
    assert_eq!(h["tracked_sessions"], json!(2));
    assert_eq!(h["tracked_used_beacon"], json!(1));
    assert_eq!(h["scope"], json!("tracked"));
    assert_eq!(h["opened"]["built_in_read"], json!(1900));
    beacon::registry::set(&home, SHOP, false).unwrap();
    let v = stats(&home, "stats.activity", json!({"days": 7}));
    let h = &v["hooks"];
    assert_eq!(h["recorded"], json!(true), "{v}");
    assert_eq!(h["sessions"], json!(2));
    assert_eq!(h["used_beacon"], json!(1));
    assert_eq!(h["tracked_sessions"], json!(0));
    assert_eq!(h["unserved_sessions"], json!(0));
    assert_eq!(h["scope"], json!("listed"));
    assert_eq!(
        h["opened"],
        json!({"beacon_read": 100, "built_in_read": 1900, "shell_read": 50})
    );
    assert_eq!(
        h["actions"][0],
        json!({"action": "read", "built_in": {"rows": 2, "bytes": 1900}, "shell": {"rows": 1, "bytes": 50}})
    );
    assert_eq!(
        h["actions"][1]["built_in"],
        json!({"rows": 1, "bytes": null})
    );
    assert_eq!(h["most_read"][0]["path"], json!("src/big.ts"));
    assert_eq!(h["most_read"][0]["reads"], json!(2));
    assert_eq!(h["most_read"][0]["largest_bytes"], json!(1000));
    assert_eq!(h["most_read"].as_array().unwrap().len(), 2);

    // Paused: out of the unfiltered figures, but asked for by name it shows its own.
    beacon::registry::set(&home, SHOP, true).unwrap();
    let h = &stats(&home, "stats.activity", json!({"days": 7}))["hooks"];
    assert_eq!(h["scope"], json!("listed"), "{h}");
    assert_eq!(h["unserved_sessions"], json!(2));
    assert_eq!(h["opened"]["built_in_read"], json!(0));
    let v = stats(&home, "stats.activity", json!({"days": 7, "repo": SHOP}));
    let h = &v["hooks"];
    assert_eq!(h["scope"], json!("not_served"), "{h}");
    assert_eq!(
        h["opened"],
        json!({"beacon_read": 100, "built_in_read": 1900, "shell_read": 50})
    );
    assert_eq!(h["most_read"].as_array().unwrap().len(), 2);
    let text = beacon::stats::render("stats.activity", &v);
    assert!(
        text.contains(
            "sessions the hooks saw in repos Beacon does not serve (paused, or unlisted while unlisted repos are ignored): 2, of which 1 (50.0%) called a Beacon tool (a subagent counts with its session)\n\n\
             what the hooks recorded in repos Beacon does not serve:"
        ),
        "{text}"
    );
    beacon::registry::set(&home, SHOP, false).unwrap();

    // Rows exist, but none in an empty period of another repo.
    let other = stats(&home, "stats.activity", json!({"days": 7, "repo": MAPS}));
    assert_eq!(other["hooks"]["recorded"], json!(false), "{other}");
    assert_eq!(
        other["hooks"]["reason"],
        json!("The hooks recorded nothing in this period.")
    );
}

/// The command line's calls (session `cli`: `beacon` commands from a shell or a program) are
/// counted apart from the agents' in `beacon ledger` and `stats.activity`: no agent saw them.
#[test]
fn ledger_and_activity_count_the_command_line_apart() {
    let (_dir, home) = folder("stats", "clirows");
    let t = now() - 60;
    let state = State::open(&home.join("state.db")).unwrap();
    state.record(&call(t, "s1", SHOP, "locate", 10, 4)).unwrap();
    state
        .record(&read_call(t, "s1", SHOP, 100, Some(3999)))
        .unwrap();
    for ms in [30, 50] {
        state
            .record(&call(t, "cli", SHOP, "impact", 100_000, ms))
            .unwrap();
    }
    let mut failed = read_call(t, "cli", SHOP, 5, Some(40_000));
    failed.ok = false;
    failed.failure = Some("no-such-file");
    state.record(&failed).unwrap();
    drop(state);

    let report = State::open_read_only(&home.join("state.db"))
        .unwrap()
        .unwrap()
        .report(0, 14, 500, &Default::default())
        .unwrap();
    assert!(
        report.starts_with(
            "2 calls, 110 tokens served to agents in the last 14 days\n\n\
             | tool | calls | failed | bytes served | tokens | median ms |\n\
             |---|---|---|---|---|---|\n\
             | locate | 1 | 0 | 40 | 10 | 4 |\n\
             | read | 1 | 0 | 400 | 100 | 3 |\n\n\
             read served 100 tokens; reading the same files whole would be 1,000 tokens (10.0% of that)\n\n\
             command line: 3 calls, 200,005 tokens served to `beacon` commands run from a shell or a program (such as `--json` callers), not counted above\n\n\
             | tool | calls | failed | tokens | median ms |\n\
             |---|---|---|---|---|\n\
             | impact | 2 | 0 | 200,000 | 30 |\n\
             | read | 1 | 1 | 5 | 3 |\n\n\
             | session |"
        ),
        "{report}"
    );
    assert!(!report.contains("failed because"), "{report}");
    assert!(!report.contains("| cli |"), "{report}");

    let v = stats(&home, "stats.activity", json!({"days": 7}));
    assert_eq!(
        v["totals"],
        json!({"calls": 2, "tokens": 110, "failed": 0}),
        "{v}"
    );
    let tools: Vec<&str> = v["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["tool"].as_str().unwrap())
        .collect();
    assert_eq!(tools, ["locate", "read"]);
    let days: Vec<&Value> = v["per_day"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["tools"] != json!({}))
        .collect();
    assert_eq!(days.len(), 1, "{v}");
    assert_eq!(
        days[0]["tools"],
        json!({"locate": {"calls": 1, "tokens": 10}, "read": {"calls": 1, "tokens": 100}})
    );
    assert_eq!(days[0]["failed"], json!(0));
    assert_eq!(
        v["read_whole"],
        json!({"tokens": 100, "whole_tokens": 1000, "share": "10.0%"})
    );
    assert_eq!(
        v["cli"],
        json!({"calls": 3, "tokens": 200_005, "tools": [
            {"tool": "impact", "calls": 2, "failed": 0, "tokens": 200_000, "median_ms": 30},
            {"tool": "read", "calls": 1, "failed": 1, "tokens": 5, "median_ms": 3},
        ]})
    );
    let text = beacon::stats::render("stats.activity", &v);
    assert!(
        text.starts_with("2 calls, 110 tokens served to agents in the last 7 days"),
        "{text}"
    );
    assert!(
        text.contains(
            "command line: 3 calls, 200,005 tokens served to `beacon` commands run from a shell or a program (such as `--json` callers), not counted above\n\n"
        ),
        "{text}"
    );
    // None: no line.
    let mut v = v;
    v["cli"] = json!({"calls": 0, "tokens": 0, "tools": []});
    let text = beacon::stats::render("stats.activity", &v);
    assert!(!text.contains("command line:"), "{text}");
}

/// Only command-line calls in the window: both texts say no agent call was recorded and still
/// show the command line's; Beacon's read bytes in the hook part are the agents' only.
#[test]
fn only_command_line_calls() {
    let (_dir, home) = folder("stats", "clionly");
    let t = now() - 60;
    let state = State::open(&home.join("state.db")).unwrap();
    state
        .record(&call(t, "cli", SHOP, "locate", 10, 4))
        .unwrap();
    state
        .record(&read_call(t, "cli", SHOP, 50, Some(400)))
        .unwrap();
    drop(state);
    touch(
        &home,
        t,
        "a",
        SHOP,
        ("Read", "read", Some("src/big.ts"), Some(900)),
    );

    let report = State::open_read_only(&home.join("state.db"))
        .unwrap()
        .unwrap()
        .report(0, 14, 500, &Default::default())
        .unwrap();
    assert!(
        report.starts_with(
            "0 calls, 0 tokens served to agents in the last 14 days\n\n\
             no agent calls recorded\n\n\
             command line: 2 calls, 60 tokens served to `beacon` commands run from a shell or a program (such as `--json` callers), not counted above\n\n\
             | tool | calls | failed | tokens | median ms |\n\
             |---|---|---|---|---|\n\
             | locate | 1 | 0 | 10 | 4 |\n\
             | read | 1 | 0 | 50 | 3 |\n\n\
             | session |"
        ),
        "{report}"
    );

    let v = stats(&home, "stats.activity", json!({"days": 7}));
    assert_eq!(v["totals"]["calls"], json!(0), "{v}");
    assert_eq!(v["hooks"]["opened"]["built_in_read"], json!(900), "{v}");
    assert_eq!(v["hooks"]["opened"]["beacon_read"], json!(0), "{v}");
    let text = beacon::stats::render("stats.activity", &v);
    assert!(
        text.contains(
            "no agent calls recorded\n\n\
             command line: 2 calls, 60 tokens served to `beacon` commands run from a shell or a program (such as `--json` callers), not counted above\n\n"
        ),
        "{text}"
    );
}

/// The command line's calls in `stats.activity`: left out of Beacon's read bytes, counted per
/// repo under a repo filter, and not where `days: 0` starts.
#[test]
fn activity_command_line_with_hooks_repo_and_all_days() {
    let (_dir, home) = folder("stats", "clirepo");
    let n = now();
    let state = State::open(&home.join("state.db")).unwrap();
    // The agent's read of 100 bytes two days ago; the command line's read today, an older call
    // and one in another repo.
    state
        .record(&read_call(n - 2 * 86_400, "a", SHOP, 25, None))
        .unwrap();
    state
        .record(&read_call(n - 60, "cli", SHOP, 50, None))
        .unwrap();
    state
        .record(&call(n - 10 * 86_400, "cli", SHOP, "locate", 7, 1))
        .unwrap();
    state
        .record(&call(n - 60, "cli", MAPS, "locate", 9, 1))
        .unwrap();
    drop(state);
    touch(
        &home,
        n - 60,
        "a",
        SHOP,
        ("Read", "read", Some("src/big.ts"), Some(900)),
    );

    let v = stats(&home, "stats.activity", json!({"days": 7}));
    assert_eq!(v["hooks"]["opened"]["beacon_read"], json!(100), "{v}");
    assert_eq!(v["cli"]["calls"], json!(2), "{v}");

    let shop = stats(&home, "stats.activity", json!({"days": 7, "repo": SHOP}));
    assert_eq!(shop["totals"]["calls"], json!(1), "{shop}");
    assert_eq!(
        shop["cli"],
        json!({"calls": 1, "tokens": 50, "tools": [
            {"tool": "read", "calls": 1, "failed": 0, "tokens": 50, "median_ms": 3},
        ]}),
        "{shop}"
    );

    // From the first agent call's day, though the command line called earlier.
    let all = stats(&home, "stats.activity", json!({"days": 0}));
    assert_eq!(all["cli"]["calls"], json!(3), "{all}");
    assert_eq!(
        all["per_day"][0]["tools"],
        json!({"read": {"calls": 1, "tokens": 25}}),
        "{all}"
    );
}

/// A `read` call of `tokens` tokens whose targets' whole files were `full` bytes.
fn read_call(time: i64, session: &str, repo: &str, tokens: usize, full: Option<u64>) -> Call {
    let mut c = call(time, session, repo, "read", tokens, 3);
    c.full_bytes = full;
    c
}

/// `stats.savings`: what `read` sent against the whole files it named, in total, per day, per
/// repo and per tool, and the read gate's counts; the command line's calls left out; the period
/// and the repo filter.
#[test]
fn savings_totals_days_repos_tools_and_the_gate() {
    let (_dir, home) = folder("stats", "savings");
    let (_, offset) = day_offset();
    let n = now();
    let today = period_start(n, 1, offset);
    let (yesterday, old) = (today - 3600, n - 40 * 86_400);
    let state = State::open(&home.join("state.db")).unwrap();
    for c in [
        // Today: 100 tokens sent of 1,000 in shop, 300 of 200 in maps (more than the whole).
        read_call(today, "a", SHOP, 100, Some(4000)),
        read_call(today, "c", MAPS, 300, Some(800)),
        // Yesterday: 50 of 250 in shop.
        read_call(yesterday, "b", SHOP, 50, Some(1000)),
        // A read from before the whole sizes were recorded, and a locate: calls and tokens only.
        read_call(today, "a", SHOP, 40, None),
        call(today, "a", SHOP, "locate", 10, 3),
        // The command line, and a call outside the last 7 days.
        read_call(today, "cli", SHOP, 1000, Some(40_000)),
        read_call(old, "z", SHOP, 5, Some(400)),
    ] {
        state.record(&c).unwrap();
    }
    drop(state);
    for (time, repo, action) in [
        (today, SHOP, "gate-whole"),
        (today, SHOP, "gate-whole"),
        (today, SHOP, "gate-then-ranged"),
        (today, SHOP, "gate-then-whole"),
        (today, SHOP, "gate-repeat"),
        (today, MAPS, "gate-whole"),
        (today, SHOP, "read"),
        (old, SHOP, "gate-whole"),
    ] {
        touch(
            &home,
            time,
            "a",
            repo,
            ("Read", action, Some("src/big.ts"), None),
        );
    }

    let v = stats(&home, "stats.savings", json!({"days": 7}));
    assert_eq!(
        v["totals"],
        json!({"sent": 450, "whole": 1450, "never_loaded": 1100, "calls": 5, "tokens": 500,
               "sessions": 3, "repos": 2}),
        "{v}"
    );
    let days = v["per_day"].as_array().unwrap();
    assert_eq!(days.len(), 7, "{v}");
    assert_eq!(days[6]["sent"], json!(400));
    assert_eq!(days[6]["whole"], json!(1200));
    // Never loaded per call (audit 15 U1): shop's 900 today, maps' read that outgrew its
    // files 0, not 900 - 100.
    assert_eq!(days[6]["never_loaded"], json!(900));
    assert_eq!(days[5]["never_loaded"], json!(200));
    assert_eq!(days[0]["never_loaded"], json!(0));
    // The total is the sum of the days and of the repos.
    let sum = |list: &Value| -> u64 {
        list.as_array()
            .unwrap()
            .iter()
            .map(|x| x["never_loaded"].as_u64().unwrap())
            .sum()
    };
    assert_eq!(sum(&v["per_day"]), 1100);
    assert_eq!(sum(&v["repos"]), 1100);
    // Most never loaded first; a repo that was sent more than its whole files has none.
    assert_eq!(
        v["repos"],
        json!([
            {"repo": SHOP, "name": "shop", "sessions": 2, "calls": 4, "tokens": 200,
             "sent": 150, "whole": 1250, "never_loaded": 1100},
            {"repo": MAPS, "name": "maps", "sessions": 1, "calls": 1, "tokens": 300,
             "sent": 300, "whole": 200, "never_loaded": 0},
        ])
    );
    assert_eq!(
        v["tools"],
        json!([{"tool": "read", "calls": 4, "tokens": 490}, {"tool": "locate", "calls": 1, "tokens": 10}])
    );
    assert_eq!(v["gate"]["whole"], json!(3), "{v}");
    assert_eq!(v["gate"]["then_ranged"], json!(1));
    assert_eq!(v["gate"]["then_whole"], json!(1));
    assert_eq!(v["gate"]["repeat"], json!(1));
    assert_eq!(v["gate"]["first"], json!(old));
    assert_eq!(v["first"], json!(old));

    let text = beacon::stats::render("stats.savings", &v);
    assert!(
        text.starts_with(
            "read sent 450 tokens against 1,450 in the whole files it named: 1,100 never loaded (75.9% of the whole files) in the last 7 days"
        ),
        "{text}"
    );
    assert!(
        text.contains("| shop | 2 | 4 | 200 | 150 | 1,100 |"),
        "{text}"
    );
    assert!(
        text.ends_with("read gate: 3 whole reads held back, then 1 read a range and 1 the whole file; 1 repeat reads held back"),
        "{text}"
    );

    let shop = stats(&home, "stats.savings", json!({"days": 7, "repo": SHOP}));
    assert_eq!(shop["totals"]["sent"], json!(150), "{shop}");
    assert_eq!(shop["totals"]["repos"], json!(1));
    assert_eq!(shop["repo"]["name"], json!("shop"));
    assert_eq!(shop["gate"]["whole"], json!(2));

    let all = stats(&home, "stats.savings", json!({"days": 0}));
    assert_eq!(all["totals"]["sent"], json!(455), "{all}");
    assert_eq!(all["gate"]["whole"], json!(4));
    let days = all["per_day"].as_array().unwrap();
    assert!(days.len() >= 41, "{all}");
    assert_eq!(days[0]["whole"], json!(100));

    let today_only = stats(&home, "stats.savings", json!({"days": 1}));
    assert_eq!(today_only["totals"]["sent"], json!(400), "{today_only}");
    assert_eq!(today_only["per_day"].as_array().unwrap().len(), 1);

    // A failed read (the daemon records `full_bytes` 0 and its error's tokens as sent) changes
    // what was sent and nothing never loaded (audit 15 U1).
    let state = State::open(&home.join("state.db")).unwrap();
    let mut failed = read_call(today, "a", SHOP, 30, Some(0));
    failed.ok = false;
    state.record(&failed).unwrap();
    drop(state);
    let after = stats(&home, "stats.savings", json!({"days": 7}));
    assert_eq!(after["totals"]["sent"], json!(480), "{after}");
    assert_eq!(after["totals"]["never_loaded"], json!(1100));
    assert_eq!(after["per_day"][6]["never_loaded"], json!(900));
    assert_eq!(after["repos"][0]["never_loaded"], json!(1100));
}

/// `stats.activity`'s figures for the page: the 90th and 99th percentiles, the sessions and
/// failed calls of each day, and the repo of each recent session.
#[test]
fn activity_gives_percentiles_sessions_and_failures_per_day_and_the_sessions_repo() {
    let (_dir, home) = folder("stats", "activity-page");
    let (_, offset) = day_offset();
    let today = period_start(now(), 1, offset);
    let state = State::open(&home.join("state.db")).unwrap();
    for ms in 1..=100u64 {
        let mut c = call(
            today,
            if ms % 2 == 0 { "a" } else { "b" },
            SHOP,
            "locate",
            1,
            ms,
        );
        c.ok = ms > 3;
        state.record(&c).unwrap();
    }
    state
        .record(&call(today - 3600, "c", MAPS, "read", 1, 1))
        .unwrap();
    state
        .record(&call(today, "cli", SHOP, "read", 1, 1))
        .unwrap();
    state.record(&call(today, "c", SHOP, "pack", 1, 1)).unwrap();
    drop(state);

    let v = stats(&home, "stats.activity", json!({"days": 2}));
    let locate = &v["tools"][0];
    assert_eq!(locate["tool"], json!("locate"), "{v}");
    assert_eq!(locate["median_ms"], json!(50));
    assert_eq!(locate["p90_ms"], json!(90));
    assert_eq!(locate["p95_ms"], json!(95));
    assert_eq!(locate["p99_ms"], json!(99));
    let days = v["per_day"].as_array().unwrap();
    assert_eq!(days[0]["sessions"], json!(1), "{v}");
    assert_eq!(days[0]["failed"], json!(0));
    // a, b and c; the command line is no session.
    assert_eq!(days[1]["sessions"], json!(3));
    assert_eq!(days[1]["failed"], json!(3));
    let recent = v["sessions"]["recent"].as_array().unwrap();
    let c = recent.iter().find(|s| s["session"] == json!("c")).unwrap();
    assert_eq!(c["repo"], json!(SHOP), "{v}");
    assert_eq!(c["name"], json!("shop"));
    let maps = stats(&home, "stats.activity", json!({"days": 2, "repo": MAPS}));
    assert_eq!(
        maps["sessions"]["recent"][0]["name"],
        json!("maps"),
        "{maps}"
    );
}

#[test]
fn an_empty_home_gives_empty_answers() {
    let (_dir, home) = folder("stats", "empty");
    let v = stats(&home, "stats.activity", json!({"days": 0}));
    assert_eq!(v["totals"]["calls"], json!(0));
    assert_eq!(v["tools"], json!([]));
    assert_eq!(v["per_day"].as_array().unwrap().len(), 1);
    assert_eq!(v["read_whole"], Value::Null);
    assert_eq!(v["sessions"]["count"], json!(0));
    assert_eq!(v["hooks"]["recorded"], json!(false));

    let s = stats(&home, "stats.savings", json!({"days": 0}));
    assert_eq!(
        s["totals"],
        json!({"sent": 0, "whole": 0, "never_loaded": 0, "calls": 0, "tokens": 0, "sessions": 0, "repos": 0}),
        "{s}"
    );
    assert_eq!(s["per_day"].as_array().unwrap().len(), 1);
    assert_eq!(s["repos"], json!([]));
    assert_eq!(s["first"], Value::Null);
    assert_eq!(
        s["gate"],
        json!({"first": null, "whole": 0, "then_ranged": 0, "then_whole": 0, "repeat": 0})
    );

    let o = stats(&home, "stats.overview", json!({}));
    assert_eq!(o["totals"]["repos"], json!(0), "{o}");
    assert_eq!(o["totals"]["files"], json!(0));
    assert_eq!(o["attention"], json!([]));
    assert_eq!(o["index"]["parts"].as_array().unwrap().len(), 7);
    let languages = o["languages"].as_array().unwrap();
    assert_eq!(languages.len(), beacon::index::LANGUAGES.len());
    assert!(languages.iter().all(|l| l["contents"] == json!(0)), "{o}");
    assert_eq!(o["text_only"], json!([]));

    let b = stats(&home, "stats.baseline", json!({}));
    assert_eq!(b["file"], Value::Null);
    assert_eq!(b["markdown"], Value::Null);
    assert!(b["message"].as_str().unwrap().contains("beacon baseline"));

    assert_eq!(
        stats(&home, "stats.bench", json!({})),
        json!({"suites": []})
    );
}

#[test]
fn overview_counts_the_index_and_says_what_needs_attention() {
    let (dir, home) = folder("stats", "overview");
    let shop = repo(&dir, "shop");
    let linked = dir.join("shop-linked");
    git(&shop, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let ops = Ops::open(&home).unwrap();
    for root in [&shop, &linked] {
        ops.handle("index", json!({"cwd": root.to_string_lossy()}))
            .unwrap();
    }
    let v = ops.handle("stats.overview", json!({})).unwrap();
    let t = &v["totals"];
    assert_eq!(t["repos"], json!(1), "{v}");
    assert_eq!(t["repos_by_state"]["unlisted"], json!(1));
    assert_eq!(t["worktrees"], json!(2));
    assert_eq!(t["files"], json!(4));
    assert_eq!(t["contents"], json!(2));
    assert_eq!(t["indexed"], json!(2));
    assert_eq!(t["pending"], json!(0));
    assert_eq!(t["symbols"], json!(1));
    assert_eq!(t["doc_sections"], json!(2));
    assert!(v["index"]["file_bytes"].as_u64().unwrap() > 0);
    let parts: Vec<&str> = v["index"]["parts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        parts,
        [
            "search text",
            "symbols",
            "symbol uses",
            "doc sections",
            "views",
            "the rest",
            "free space"
        ]
    );
    assert!(v["index"]["parts"][0]["bytes"].as_i64().unwrap() > 0);
    assert_eq!(v["attention"], json!([]));
    assert_eq!(v["daemon"]["version"], json!(env!("CARGO_PKG_VERSION")));

    // A worktree whose folder is gone.
    std::fs::remove_dir_all(&linked).unwrap();
    let v = ops.handle("stats.overview", json!({})).unwrap();
    let attention = v["attention"].as_array().unwrap();
    assert_eq!(attention.len(), 1, "{v}");
    assert_eq!(attention[0]["name"], json!("shop"));
    let text = attention[0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("The worktree ") && text.contains("is gone"),
        "{text}"
    );

    // The page's count asks for the attention only (decision 0054): the same items, nothing
    // else; `repo.list` without counts, which it uses, leaves the counts null.
    let only = ops
        .handle("stats.overview", json!({"attention_only": true}))
        .unwrap();
    assert_eq!(only, json!({"attention": v["attention"]}), "{only}");
    let list = ops.handle("repo.list", json!({"counts": false})).unwrap();
    let r = &list["repos"][0];
    assert_eq!(r["name"], json!("shop"), "{list}");
    assert_eq!(
        (&r["files"], &r["symbols"], &r["last_call"], &r["worktrees"]),
        (&Value::Null, &Value::Null, &Value::Null, &json!(2)),
        "{list}"
    );
    let full = ops.handle("repo.list", json!({})).unwrap();
    assert_eq!(full["repos"][0]["files"], json!(2), "{full}");
}

/// Decision 0065: `stats.overview` keeps what it read of the index file while no write
/// committed, and `repo.list` keeps a worktree's symbols while its change counter stays; an
/// edit, a deletion and their indexing show in the next answers, and the last call is the
/// repo's latest agent call (decision 0030, 2026-12-05: the command line's rows are left out,
/// in `repo.worktrees` too).
#[test]
fn the_kept_figures_follow_the_index_and_the_ledger() {
    let (dir, home) = folder("stats", "kept");
    let shop = repo(&dir, "shop");
    let ops = Ops::open(&home).unwrap();
    let index = || {
        ops.handle("index", json!({"cwd": shop.to_string_lossy()}))
            .unwrap();
    };
    index();
    let figures = || {
        let v = ops.handle("stats.overview", json!({})).unwrap();
        let list = ops.handle("repo.list", json!({})).unwrap();
        let r = &list["repos"][0];
        let t = &v["totals"];
        (
            [
                &t["files"],
                &t["contents"],
                &t["symbols"],
                &t["doc_sections"],
            ]
            .map(|x| x.clone()),
            [&r["files"], &r["symbols"]].map(|x| x.clone()),
            v["index"]["bytes"].clone(),
            r["last_call"].clone(),
        )
    };
    let first = figures();
    assert_eq!(first.0, [json!(2), json!(2), json!(1), json!(2)]);
    assert_eq!(first.1, [json!(2), json!(1)]);
    assert_eq!(first.3, Value::Null);
    // Decision 0065: `repo.list` reads the ledger read-only and creates no state file.
    assert!(!home.join("state.db").exists());
    // Nothing changed: the same answers, the kept ones.
    assert_eq!(figures(), first);

    // An uncommitted edit adds a symbol: the overlay row shadows the index row, so the files
    // stay; the new content is one more.
    write(
        &shop,
        "src/cart.ts",
        "export function cartTotal() {\n  return 1;\n}\nexport function cartCount() {\n  return 2;\n}\n",
    );
    index();
    let edited = figures();
    assert_eq!(edited.0, [json!(2), json!(3), json!(3), json!(2)]);
    assert_eq!(edited.1, [json!(2), json!(2)]);
    // The pages as a fresh read of the file counts them.
    let pages = || -> i64 {
        beacon::store::table_sizes(&home.join("index.db"))
            .unwrap()
            .iter()
            .map(|(_, b)| b)
            .sum()
    };
    assert_eq!(edited.2, json!(pages()));

    // An uncommitted deletion: a file fewer, and its doc sections out of the repo's view.
    std::fs::remove_file(shop.join("docs/guide.md")).unwrap();
    index();
    let deleted = figures();
    assert_eq!(deleted.0[0], json!(1));
    assert_eq!(deleted.1, [json!(1), json!(2)]);
    assert_eq!(deleted.2, json!(pages()));

    // The ledger: the repo's latest agent call, whatever the order of the rows.
    let list = ops.handle("repo.list", json!({})).unwrap();
    let common = list["repos"][0]["repo"].as_str().unwrap().to_string();
    let state = State::open(&home.join("state.db")).unwrap();
    let t = now() - 600;
    for (time, session, repo) in [
        (t, "s1", common.as_str()),
        (t - 60, "s1", common.as_str()),
        (t + 60, "s1", MAPS),
        (t + 30, beacon::served::CLI, common.as_str()),
    ] {
        state
            .record(&call(time, session, repo, "locate", 10, 1))
            .unwrap();
    }
    drop(state);
    assert_eq!(figures().3, json!(t));
    let worktrees = ops
        .handle("repo.worktrees", json!({"repo": "shop"}))
        .unwrap();
    let main = worktrees["worktrees"]
        .as_array()
        .unwrap()
        .iter()
        .find(|w| w["last_call"] != Value::Null)
        .unwrap_or_else(|| panic!("{worktrees}"));
    assert_eq!(main["last_call"], json!(t), "{worktrees}");
}

#[test]
fn overview_counts_indexed_contents_per_language_and_the_text_only_extensions() {
    let (dir, home) = folder("stats", "languages");
    let _guard = Guard(home.clone());
    let repo = dir.join("poly");
    for (path, text) in [
        ("src/a.ts", "export const a = 1;\n"),
        ("src/b.mts", "export const b = 2;\n"),
        ("src/view.tsx", "export const View = () => <p />;\n"),
        ("src/app.js", "export function app() {}\n"),
        ("db/schema.sql", "CREATE TABLE cart (id int);\n"),
        ("tools/build.sh", "build() {\n  make\n}\n"),
        ("tools/env.bash", "load_env() {\n  . ./.env\n}\n"),
        ("docs/guide.md", "# Guide\n"),
        ("src/one.rs", "fn one() {}\n"),
        ("src/two.rs", "fn two() {}\n"),
        ("src/three.rs", "fn three() {}\n"),
        // The same content as three.rs: one distinct content.
        ("src/copy.rs", "fn three() {}\n"),
        ("tools/run.py", "def run():\n    pass\n"),
        ("web/index.php", "<?php\nfunction index() {}\n"),
        // A test file without an extension: indexed, stored with no language.
        ("tests/runner", "run all\n"),
    ] {
        write(&repo, path, text);
    }
    init(&repo);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let ops = Ops::open(&home).unwrap();
    ops.handle("index", json!({"cwd": repo.to_string_lossy()}))
        .unwrap();
    let v = ops.handle("stats.overview", json!({})).unwrap();
    assert_eq!(v["totals"]["indexed"], json!(14), "{v}");
    assert_eq!(
        v["languages"],
        json!([
            {"name": "TypeScript", "extensions": ["ts", "mts", "cts"], "reads": "symbols, imports, uses", "contents": 2},
            {"name": "TSX", "extensions": ["tsx"], "reads": "symbols, imports, uses", "contents": 1},
            {"name": "JavaScript", "extensions": ["js", "jsx", "mjs", "cjs"], "reads": "symbols, imports, uses", "contents": 1},
            {"name": "Rust", "extensions": ["rs"], "reads": "symbols, imports, uses", "contents": 3},
            {"name": "Python", "extensions": ["py", "pyi"], "reads": "symbols, imports, uses", "contents": 1},
            {"name": "PHP", "extensions": ["php"], "reads": "symbols, imports, uses", "contents": 1},
            {"name": "Shell", "extensions": ["sh", "bash"], "reads": "functions", "contents": 2},
            {"name": "SQL", "extensions": ["sql"], "reads": "CREATE statements", "contents": 1},
            {"name": "Markdown", "extensions": ["md", "mdx", "markdown"], "reads": "sections by heading", "contents": 1},
        ]),
        "{v}"
    );
    assert_eq!(v["text_only"], json!([]));
    assert_eq!(v["text_only_more"], json!(0));
    drop(ops);

    let out = Command::new(exe())
        .args(["stats", "overview"])
        .current_dir(&dir)
        .env("BEACON_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    for line in [
        "| language | extensions | Beacon reads | contents |",
        "| TypeScript | ts mts cts | symbols, imports, uses | 2 |",
        "| Rust | rs | symbols, imports, uses | 3 |",
        "| Shell | sh bash | functions | 2 |",
        "| Markdown | md mdx markdown | sections by heading | 1 |",
        "| Python | py pyi | symbols, imports, uses | 1 |",
        "| PHP | php | symbols, imports, uses | 1 |",
    ] {
        assert!(text.contains(line), "{line}: {text}");
    }
    assert!(!text.contains("text only"), "{text}");
}

#[test]
fn baseline_writes_json_beside_the_report_and_stats_returns_the_newest() {
    let (_dir, home) = folder("stats", "baseline");
    let reports = home.join("reports");
    let logs = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/logs");
    for date in ["2026-01-02", "2026-01-01"] {
        let out = Command::new(exe())
            .args(["baseline", "--logs", logs, "--days", "36500", "--out"])
            .arg(reports.join(format!("baseline-{date}.md")))
            // A build under target/ needs a home that is not the user's (decision 0053).
            .env("BEACON_HOME", &home)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
    }
    let json: Value = serde_json::from_str(
        &std::fs::read_to_string(reports.join("baseline-2026-01-01.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(json["totals"]["turns"], json!(4));
    assert_eq!(json["totals"]["input_total"], json!(19_918));
    assert_eq!(json["runs"], json!({"main": 1, "subagent": 1}));
    assert_eq!(json["agent_types"][0]["agent_type"], json!("builder"));

    // Only a Markdown report on a newer day: the newest JSON still answers.
    std::fs::write(
        reports.join("baseline-2026-01-03.md"),
        "# Beacon baseline\n",
    )
    .unwrap();
    let v = stats(&home, "stats.baseline", json!({}));
    assert_eq!(v["date"], json!("2026-01-02"), "{v}");
    assert_eq!(v["report"]["totals"]["output"], json!(180));

    let (_dir, md_only) = folder("stats", "baseline-md");
    std::fs::create_dir_all(md_only.join("reports")).unwrap();
    std::fs::write(
        md_only.join("reports").join("baseline-2026-01-03.md"),
        "# Beacon baseline\n",
    )
    .unwrap();
    let v = stats(&md_only, "stats.baseline", json!({}));
    assert_eq!(v["file"], Value::Null);
    assert_eq!(v["markdown"]["date"], json!("2026-01-03"));
    assert!(
        v["message"]
            .as_str()
            .unwrap()
            .contains("run `beacon baseline` again"),
        "{v}"
    );
}

#[test]
fn misses_lists_the_reports_newest_first_with_the_newest_figures() {
    let (dir, home) = folder("stats", "misses");
    let v = stats(&home, "stats.misses", json!({}));
    assert_eq!(v["file"], Value::Null);
    assert_eq!(v["reports"], json!([]));
    assert!(v["message"].as_str().unwrap().contains("beacon misses"));

    // A report `beacon misses` wrote (no repo tracked, no logs), and an older one.
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let out = Command::new(exe())
        .arg("misses")
        .arg("--logs")
        .arg(&logs)
        .env("BEACON_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let reports = home.join("reports");
    std::fs::write(
        reports.join("misses-2026-01-01.json"),
        json!({"summary": ["old"]}).to_string(),
    )
    .unwrap();
    std::fs::write(reports.join("baseline-2099-01-01.json"), "{}").unwrap();

    let v = stats(&home, "stats.misses", json!({}));
    let dates: Vec<&str> = v["reports"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["date"].as_str().unwrap())
        .collect();
    assert_eq!(dates.len(), 2, "{v}");
    assert!(
        dates[0] > "2026-01-01" && dates[1] == "2026-01-01",
        "{dates:?}"
    );
    assert_eq!(v["date"], json!(dates[0]));
    assert_eq!(
        v["report"]["summary"],
        json!(["No session or subagent run in a tracked repo in this period."])
    );
    assert_eq!(
        v["report"]["total"]["searches"],
        json!({"count": 0, "bytes": 0})
    );
    let text = beacon::stats::render("stats.misses", &v);
    assert!(text.starts_with("misses report of "), "{text}");
    assert!(text.contains("# Beacon misses"), "{text}");
}

#[test]
fn an_unusable_misses_report_is_named_and_only_dated_files_count() {
    let (dir, home) = folder("stats", "misses-bad");
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let out = Command::new(exe())
        .arg("misses")
        .arg("--logs")
        .arg(&logs)
        .env("BEACON_HOME", &home)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let reports = home.join("reports");
    let good = stats(&home, "stats.misses", json!({}));
    let today = good["date"].as_str().unwrap().to_string();
    // Names that are not `misses-<YYYY-MM-DD>.json`, and a baseline that is not dated either.
    for name in [
        "misses-backup-of-old.json",
        "misses-2099-1-1.json",
        "baseline-backup.json",
    ] {
        std::fs::copy(
            reports.join(format!("misses-{today}.json")),
            reports.join(name),
        )
        .unwrap();
    }
    let v = stats(&home, "stats.misses", json!({}));
    assert_eq!(v["date"], json!(today), "{v}");
    assert_eq!(v["reports"].as_array().unwrap().len(), 1, "{v}");
    assert_eq!(
        stats(&home, "stats.baseline", json!({}))["file"],
        Value::Null
    );

    // A newer report the page cannot use: the shape of an older version, a write cut short,
    // a list. The answer names it and says why, beside the list of reports.
    let newest = reports.join("misses-2099-01-01.json");
    for (text, why) in [
        (json!({"summary": ["old"]}).to_string(), "since"),
        ("{\"since\": \"2026".to_string(), "EOF"),
        ("[1,2]".to_string(), "not a JSON object"),
    ] {
        std::fs::write(&newest, &text).unwrap();
        let v = stats(&home, "stats.misses", json!({}));
        assert_eq!(v["date"], json!("2099-01-01"), "{v}");
        assert_eq!(v["report"], Value::Null, "{v}");
        assert_eq!(v["reports"].as_array().unwrap().len(), 2, "{v}");
        let error = v["error"].as_str().unwrap();
        assert!(error.contains(why), "{error}");
        let text = beacon::stats::render("stats.misses", &v);
        assert!(
            text.starts_with("the newest misses report, ")
                && text.contains("cannot be read")
                && text.contains(why),
            "{text}"
        );
    }
}

fn run_line(
    task: &str,
    arm: &str,
    n: u32,
    passed: bool,
    turns: u64,
    input: u64,
    cost: f64,
) -> String {
    json!({
        "task": task, "arm": arm, "n": n, "status": "ok", "passed": passed,
        "no_transcript": false,
        "figures": {"turns": turns, "input": input, "cache_write": 0, "cache_read": 1000,
                    "output": 5, "tools": {}},
        "cost_usd": cost, "wall_seconds": 1.0, "session_id": null,
    })
    .to_string()
}

#[test]
fn bench_shows_the_newest_results_and_medians_when_both_arms_ran() {
    let (_dir, home) = folder("stats", "bench");
    let results = home.join("bench").join("demo").join("results");
    let old = results.join("20260101T000000Z");
    std::fs::create_dir_all(&old).unwrap();
    std::fs::write(
        old.join("runs.jsonl"),
        run_line("t1", "off", 1, true, 1, 1, 0.1),
    )
    .unwrap();
    let new = results.join("20260102T000000Z");
    std::fs::create_dir_all(&new).unwrap();
    let lines = [
        run_line("t1", "off", 1, true, 10, 500, 0.5),
        run_line("t1", "on", 1, true, 6, 300, 0.3),
        run_line("t1", "off", 2, false, 14, 700, 0.7),
        run_line("t1", "on", 2, true, 8, 100, 0.2),
        run_line("t2", "off", 1, true, 9, 900, 0.9),
    ];
    std::fs::write(new.join("runs.jsonl"), lines.join("\n") + "\n").unwrap();
    // A results folder without runs.jsonl is not a result.
    std::fs::create_dir_all(results.join("20260103T000000Z")).unwrap();

    let v = stats(&home, "stats.bench", json!({}));
    let s = &v["suites"][0];
    assert_eq!(s["suite"], json!("demo"), "{v}");
    assert_eq!(s["results"], json!("20260102T000000Z"));
    assert_eq!(s["runs"].as_array().unwrap().len(), 5);
    assert_eq!(s["runs"][0]["input_tokens"], json!(1500));
    assert_eq!(s["runs"][0]["cost_usd"], json!(0.5));
    // t1 ran in both arms, t2 only off.
    let both = s["both"].as_array().unwrap();
    assert_eq!(both.len(), 1);
    assert_eq!(both[0]["task"], json!("t1"));
    assert_eq!(
        both[0]["off"],
        json!({"runs": 2, "passed": 1, "median_turns": 10, "median_input_tokens": 1500})
    );
    assert_eq!(
        both[0]["on"],
        json!({"runs": 2, "passed": 2, "median_turns": 6, "median_input_tokens": 1100})
    );
}

#[test]
fn stats_command_prints_text_and_json() {
    let (dir, home) = folder("stats", "cli");
    let _guard = Guard(home.clone());
    let state = State::open(&home.join("state.db")).unwrap();
    for ms in [4, 8] {
        state
            .record(&call(now() - 10, "s1", SHOP, "locate", 1234, ms))
            .unwrap();
    }
    drop(state);
    let run = |args: &[&str]| {
        let out = Command::new(exe())
            .args(args)
            .current_dir(&dir)
            .env("BEACON_HOME", &home)
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?}: {out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    let text = run(&["stats", "activity"]);
    assert!(
        text.starts_with("2 calls, 2,468 tokens served to agents in the last 7 days"),
        "{text}"
    );
    assert!(
        text.contains("| locate | 2 | 2,468 | 4 | 8 | 0 |"),
        "{text}"
    );
    assert!(text.contains("The hooks have recorded nothing"), "{text}");

    let v: Value =
        serde_json::from_str(&run(&["stats", "activity", "--days", "1", "--json"])).unwrap();
    assert_eq!(v["days"], json!(1));
    assert_eq!(v["tools"][0]["calls"], json!(2));

    let text = run(&["stats", "savings"]);
    assert!(
        text.starts_with(
            "read sent 0 tokens against 0 in the whole files it named: 0 never loaded"
        ),
        "{text}"
    );
    assert!(
        text.contains("all tools: 2 calls, 2,468 tokens sent; 1 sessions in 1 repos"),
        "{text}"
    );
    let v: Value = serde_json::from_str(&run(&[
        "stats", "savings", "--days", "0", "--repo", SHOP, "--json",
    ]))
    .unwrap();
    assert_eq!(v["days"], json!(0), "{v}");
    assert_eq!(v["repo"]["name"], json!("shop"));
    assert_eq!(
        v["tools"],
        json!([{"tool": "locate", "calls": 2, "tokens": 2468}])
    );

    let text = run(&["stats", "overview"]);
    assert!(text.starts_with("daemon: v"), "{text}");
    assert!(text.ends_with("nothing needs attention\n"), "{text}");
    assert_eq!(run(&["stats", "bench"]), "no benchmark results yet\n");
    assert!(run(&["stats", "baseline"]).starts_with("no baseline yet"));
    assert_eq!(
        run(&["stats", "misses"]),
        "no misses report yet; run `beacon misses`\n"
    );
}

#[test]
fn contents_the_profile_never_indexes_are_counted_apart_and_need_no_attention() {
    let (dir, home) = folder("stats", "never");
    let shop = repo(&dir, "shop");
    std::fs::write(shop.join(".env.example"), "SECRET=1\n").unwrap();
    std::fs::write(shop.join("src/secret.ts"), "export const secret = 1;\n").unwrap();
    git(&shop, &["add", "."]);
    git(&shop, &["commit", "-q", "-m", "two"]);
    let ops = Ops::open(&home).unwrap();
    let cwd = json!({"cwd": shop.to_string_lossy()});
    ops.handle("index", cwd.clone()).unwrap();
    // A pattern added after `src/secret.ts` was indexed.
    std::fs::write(
        shop.join(".beacon.toml"),
        "[exclude]\nnever_index = [\".env*\", \"src/secret.ts\"]\n",
    )
    .unwrap();
    ops.handle("index", cwd.clone()).unwrap();
    let status = ops.handle("status", cwd).unwrap();
    let status = status.as_str().unwrap();
    assert!(
        status.contains(", 2 never indexed by the profile, 0 not yet indexed"),
        "{status}"
    );
    let v = ops.handle("stats.overview", json!({})).unwrap();
    assert_eq!(v["totals"]["excluded"], json!(2), "{v}");
    assert_eq!(v["totals"]["pending"], json!(0));
    assert_eq!(v["attention"], json!([]));
}

/// Decision 0052 (2026-11-24): the committed content of a file modified in the working tree is
/// shadowed by its overlay row, so the indexer never indexes it while the file stays modified; it
/// is not still to index, for Needs attention, the totals, `beacon status` and `beacon doctor`.
#[test]
fn the_committed_content_of_a_modified_file_is_not_still_to_index() {
    let (dir, home) = folder("stats", "shadowed");
    let shop = repo(&dir, "shop");
    // Modified before the first sync: its committed content is never indexed.
    write(
        &shop,
        "src/cart.ts",
        "export function cartTotal() {\n  return 2;\n}\n",
    );
    let ops = Ops::open(&home).unwrap();
    let cwd = json!({"cwd": shop.to_string_lossy()});
    ops.handle("index", cwd.clone()).unwrap();
    let synced = ops
        .handle("repo.sync", json!({"root": root_of(&shop)}))
        .unwrap();
    assert!(synced.to_string().contains("0 left pending"), "{synced}");
    let conn = Connection::open(home.join("index.db")).unwrap();
    let states: Vec<(i64, i64)> = conn
        .prepare(
            "SELECT v.source, b.state FROM view v JOIN blob b ON b.hash = v.hash
             WHERE v.path = 'src/cart.ts' ORDER BY v.source",
        )
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(states, [(0, 0), (1, 1)]);

    assert_eq!(attention(&ops), Vec::<Value>::new());
    let v = ops.handle("stats.overview", json!({})).unwrap();
    let t = &v["totals"];
    assert_eq!(
        (&t["contents"], &t["indexed"], &t["pending"]),
        (&json!(3), &json!(2), &json!(0)),
        "{v}"
    );
    let status = ops.handle("status", cwd).unwrap();
    let status = status.as_str().unwrap();
    assert!(status.contains(", 0 not yet indexed"), "{status}");
}

/// The same content shadowed in one worktree and in another's effective view: only that other
/// worktree is synced to index it.
#[test]
fn contents_still_to_index_are_synced_only_where_an_effective_view_holds_them() {
    let (dir, home) = folder("stats", "shadowedlinked");
    let shop = repo(&dir, "shop");
    let linked = dir.join("shop-linked");
    git(&shop, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    write(
        &shop,
        "src/cart.ts",
        "export function cartTotal() {\n  return 2;\n}\n",
    );
    let ops = Ops::open(&home).unwrap();
    index(&ops, &shop);
    index(&ops, &linked);
    drop(ops);
    // As the store is once the linked worktree's view is synced but before its contents are
    // indexed: the committed content's rows dropped and its state back to 0. A new `Ops` has
    // not seen the linked worktree indexed.
    let conn = Connection::open(home.join("index.db")).unwrap();
    let id: i64 = conn
        .query_row(
            "SELECT DISTINCT b.id FROM blob b JOIN view v ON v.hash = b.hash
             WHERE v.path = 'src/cart.ts' AND v.source = 0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    for sql in [
        "DELETE FROM symbol WHERE blob_id = ?1",
        "DELETE FROM import_edge WHERE blob_id = ?1",
        "DELETE FROM uses WHERE blob_id = ?1",
        "DELETE FROM doc_section WHERE blob_id = ?1",
        "DELETE FROM text_fts WHERE rowid = ?1",
        "UPDATE blob SET state = 0 WHERE id = ?1",
    ] {
        conn.execute(sql, [id]).unwrap();
    }
    let ops = Ops::open(&home).unwrap();
    let items = attention(&ops);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["kind"], json!("pending"));
    let linked_root = root_of(&linked);
    assert_eq!(
        items[0]["fix"],
        json!([{"method": "repo.sync", "params": {"root": linked_root},
                "command": format!("beacon repo sync {linked_root}")}])
    );
    ops.handle("repo.sync", json!({"root": linked_root}))
        .unwrap();
    assert_eq!(attention(&ops), Vec::<Value>::new());
}

/// Writes `big/` with one file more than the limit into `repo`, untracked.
fn big_folder(repo: &Path) {
    for i in 0..=beacon::git::UNTRACKED_FOLDER_LIMIT {
        write(repo, &format!("big/f{i}.txt"), "x\n");
    }
}

fn index(ops: &Ops, root: &Path) {
    ops.handle("index", json!({"cwd": root.to_string_lossy()}))
        .unwrap();
}

/// `stats.overview`'s attention, checked against its cheap form (`attention_only`, which the page
/// asks for the Repos tab's count): the same items, nothing else.
fn attention(ops: &Ops) -> Vec<Value> {
    let v = ops.handle("stats.overview", json!({})).unwrap();
    let cheap = ops
        .handle("stats.overview", json!({"attention_only": true}))
        .unwrap();
    assert_eq!(cheap, json!({"attention": v["attention"]}), "{v}");
    v["attention"].as_array().unwrap().clone()
}

/// The root of a worktree as Beacon stores it: the folder's identity with `/`.
fn root_of(path: &Path) -> String {
    beacon::git::discover(path).unwrap().root
}

/// Decision 0052 (2026-11-24): each line of Needs attention says what fixes it, as daemon
/// steps with the command that does the same; running the steps clears every line, and
/// nothing is written into the repo.
/// A profile that does not parse is an item of its own, with no fix, in the cheap form too (the
/// helper compares the two).
#[test]
fn a_profile_that_does_not_parse_needs_attention() {
    let (dir, home) = folder("stats", "badprofile");
    let shop = repo(&dir, "shop");
    let ops = Ops::open(&home).unwrap();
    ops.handle("index", json!({"cwd": shop.to_string_lossy()}))
        .unwrap();
    write(&shop, ".beacon.toml", "[nonsense]\n");
    let items = attention(&ops);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["kind"], json!("profile"));
    assert_eq!(items[0]["fix"], Value::Null);
    assert!(items[0]["profile_error"].is_string(), "{items:?}");
}

#[test]
fn attention_items_carry_their_fix_and_the_fixes_clear_them() {
    let (dir, home) = folder("stats", "fixes");
    let shop = repo(&dir, "shop");
    let linked = dir.join("shop-linked");
    git(&shop, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    let old = repo(&dir, "old");
    big_folder(&shop);
    let ops = Ops::open(&home).unwrap();
    for root in [&shop, &linked, &old] {
        index(&ops, root);
    }
    // A second walk: the left-out folder now has a proof, which the fix must not trust.
    index(&ops, &shop);
    let (shop_root, linked_root) = (root_of(&shop), root_of(&linked));
    std::fs::remove_dir_all(&linked).unwrap();
    std::fs::remove_dir_all(&old).unwrap();

    let items = attention(&ops);
    let kinds: Vec<&str> = items.iter().map(|a| a["kind"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        ["folder_gone", "worktree_gone", "left_out"],
        "{items:?}"
    );
    let shop_dir = items[2]["repo"].as_str().unwrap().to_string();
    let gone = &items[0];
    assert_eq!(gone["name"], json!("old"));
    assert_eq!(
        gone["text"],
        json!(format!(
            "The folder of old is gone ({}).",
            gone["repo"].as_str().unwrap()
        ))
    );
    assert_eq!(
        gone["fix"],
        json!([{"method": "repo.remove", "params": {"repo": gone["repo"]},
                "command": "beacon repo remove old"}])
    );
    let wt = &items[1];
    assert_eq!(wt["root"], json!(linked_root));
    assert_eq!(
        wt["fix"],
        json!([{"method": "repo.forget", "params": {"root": linked_root},
                "command": format!("beacon repo forget {linked_root}")}])
    );
    let left = &items[2];
    assert_eq!(
        (&left["root"], &left["folder"]),
        (&json!(shop_root), &json!("big"))
    );
    assert_eq!(
        left["fix"],
        json!([
            {"method": "repo.exclude", "params": {"repo": shop_dir, "never": ["big/**"]},
             "command": "beacon repo exclude shop --never 'big/**'"},
            {"method": "repo.sync", "params": {"root": shop_root},
             "command": format!("beacon repo sync {shop_root}")},
        ])
    );
    let text = beacon::stats::render(
        "stats.overview",
        &ops.handle("stats.overview", json!({})).unwrap(),
    );
    assert!(
        text.contains("\n  fix: beacon repo exclude shop --never 'big/**'; beacon repo sync "),
        "{text}"
    );

    // Contents still to index: one `repo.sync` per worktree that holds them.
    let conn = Connection::open(home.join("index.db")).unwrap();
    conn.execute(
        "UPDATE blob SET state = 0 WHERE id = (SELECT MIN(id) FROM blob WHERE state = 1)",
        [],
    )
    .unwrap();
    let items = attention(&ops);
    // `old` holds the same contents, but its folder is gone: nothing to sync there.
    let pending = |name: &str| {
        items
            .iter()
            .find(|a| a["kind"] == json!("pending") && a["name"] == json!(name))
            .unwrap()
    };
    assert_eq!(pending("old")["fix"], Value::Null);
    let pending = pending("shop");
    assert_eq!(
        pending["text"],
        json!("1 contents of shop are still to index; the next call in it indexes them.")
    );
    assert_eq!(
        pending["fix"],
        json!([{"method": "repo.sync", "params": {"root": shop_root},
                "command": format!("beacon repo sync {shop_root}")}])
    );
    conn.execute("UPDATE blob SET state = 1 WHERE state = 0", [])
        .unwrap();

    let status = git(
        &shop,
        &["status", "--porcelain", "--untracked-files=normal"],
    );
    // One fix at a time, from a fresh answer each time: a fix's prune also drops every other
    // worktree whose folder is gone, so a line can go with another's fix.
    for _ in 0..3 {
        let Some(item) = attention(&ops).into_iter().next() else {
            break;
        };
        for step in item["fix"].as_array().unwrap() {
            let (method, params) = (step["method"].as_str().unwrap(), step["params"].clone());
            ops.handle(method, params)
                .unwrap_or_else(|e| panic!("{method}: {e:#}"));
        }
    }
    assert_eq!(attention(&ops), Vec::<Value>::new());
    // The exclusion went to the home profile; the repo holds what it held.
    let profiles: Vec<String> = std::fs::read_dir(home.join("profiles"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect();
    assert!(
        profiles.iter().any(|p| p.contains("\"big/**\"")),
        "{profiles:?}"
    );
    assert!(!shop.join(".beacon.toml").exists());
    assert_eq!(
        git(
            &shop,
            &["status", "--porcelain", "--untracked-files=normal"]
        ),
        status
    );
    let worktrees = ops
        .handle("repo.worktrees", json!({"repo": shop_dir}))
        .unwrap();
    assert_eq!(
        worktrees["worktrees"][0]["left_out"],
        json!([]),
        "{worktrees}"
    );
}

/// Decision 0013's lookup order: when the profile that applies is the repo's own `.beacon.toml`,
/// a left-out folder gets no fix (Beacon never writes into the repo, and a home copy would hide
/// the in-repo file from then on) and says why; with a home profile it gets its fix.
#[test]
fn a_left_out_folder_under_an_in_repo_profile_has_no_fix() {
    let (dir, home) = folder("stats", "in-repo-profile");
    let tools = repo(&dir, "tools");
    std::fs::write(tools.join(".beacon.toml"), "[exclude]\nsearch = []\n").unwrap();
    big_folder(&tools);
    let ops = Ops::open(&home).unwrap();
    index(&ops, &tools);
    let items = attention(&ops);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["kind"], json!("left_out"));
    assert_eq!(items[0]["fix"], Value::Null);
    let text = items[0]["text"].as_str().unwrap();
    assert!(
        text.ends_with(
            " Its profile is the repo's own .beacon.toml, which Beacon does not change; add big/** to its never_index to keep the folder out."
        ),
        "{text}"
    );

    let common = items[0]["repo"].as_str().unwrap();
    write(
        &home,
        "profiles/tools.toml",
        &format!("[repo]\npath = \"{common}\"\n"),
    );
    let items = attention(&ops);
    let fix = items[0]["fix"].as_array().unwrap();
    assert_eq!(fix[0]["method"], json!("repo.exclude"), "{items:?}");
    assert!(!items[0]["text"].as_str().unwrap().contains(".beacon.toml"));
}

/// Audit F2 of the fix-now wave: a left-out folder of a worktree that is gone gets no fix (its
/// worktree's Forget it drops it), so running every fix writes no pattern into a profile.
#[test]
fn a_left_out_folder_of_a_gone_worktree_has_no_fix() {
    let (dir, home) = folder("stats", "gone-left-out");
    let shop = repo(&dir, "shop");
    let linked = dir.join("shop-linked");
    git(&shop, &["worktree", "add", "-q", linked.to_str().unwrap()]);
    big_folder(&linked);
    let ops = Ops::open(&home).unwrap();
    index(&ops, &shop);
    index(&ops, &linked);
    std::fs::remove_dir_all(&linked).unwrap();
    let items = attention(&ops);
    let kinds: Vec<&str> = items.iter().map(|a| a["kind"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["worktree_gone", "left_out"], "{items:?}");
    assert_eq!(items[1]["fix"], Value::Null);
    for _ in 0..3 {
        let Some(item) = attention(&ops).into_iter().find(|a| !a["fix"].is_null()) else {
            break;
        };
        for step in item["fix"].as_array().unwrap() {
            ops.handle(step["method"].as_str().unwrap(), step["params"].clone())
                .unwrap();
        }
    }
    assert_eq!(attention(&ops), Vec::<Value>::new());
    let profiles = std::fs::read_dir(home.join("profiles"))
        .map(|d| d.count())
        .unwrap_or(0);
    assert_eq!(profiles, 0);
}

/// Decision 0023 (2026-11-24): a profile change drops the proofs of the left-out folders, so a
/// folder `never_index` now covers inside one is no longer counted at the next walk, and a
/// covered folder is not reported at all.
#[test]
fn never_index_covering_part_of_a_left_out_folder_counts_it_again() {
    let (dir, home) = folder("stats", "cover-inside");
    let shop = repo(&dir, "shop");
    for i in 0..600 {
        write(&shop, &format!("copies/a/f{i}.txt"), "x\n");
    }
    write(&shop, "copies/b/one.txt", "x\n");
    let ops = Ops::open(&home).unwrap();
    index(&ops, &shop);
    index(&ops, &shop);
    let items = attention(&ops);
    assert_eq!(items.len(), 1, "{items:?}");
    assert_eq!(items[0]["folder"], json!("copies"));
    let common = items[0]["repo"].as_str().unwrap().to_string();
    write(
        &home,
        "profiles/shop.toml",
        &format!("[repo]\npath = \"{common}\"\n[exclude]\nnever_index = [\"copies/a/**\"]\n"),
    );
    index(&ops, &shop);
    assert_eq!(attention(&ops), Vec::<Value>::new());
    let status = ops
        .handle("status", json!({"cwd": shop.to_string_lossy()}))
        .unwrap();
    assert!(!status.as_str().unwrap().contains("left out"), "{status}");
}

/// The ledger's `repo` and `worktree` are empty for a call that failed before a repo was found
/// (a `read` from a folder in no repo): every `stats.*` method and the ledger report still
/// answer, and such a call is in no repo's figures.
#[test]
fn ledger_rows_with_no_repo_or_worktree_break_no_answer() {
    let (_dir, home) = folder("stats", "null-repo");
    let t = now() - 100;
    let state = State::open(&home.join("state.db")).unwrap();
    let mut read = call(t, "a", SHOP, "read", 25, 1);
    read.served_bytes = 100;
    state.record(&read).unwrap();
    for tool in ["read", "locate", "impact"] {
        let mut c = call(t + 1, "b", SHOP, tool, 0, 1);
        (c.repo, c.worktree, c.ok, c.full_bytes) = (None, None, false, Some(10));
        state.record(&c).unwrap();
    }
    drop(state);
    touch(
        &home,
        t,
        "a",
        SHOP,
        ("Read", "read", Some("src/cart.ts"), Some(9)),
    );
    for (method, params) in [
        ("stats.overview", json!({})),
        ("stats.activity", json!({"days": 7})),
        ("stats.activity", json!({"days": 0})),
        ("stats.activity", json!({"days": 7, "repo": SHOP})),
        ("stats.savings", json!({"days": 7})),
        ("stats.savings", json!({"days": 0, "repo": SHOP})),
        ("stats.baseline", json!({})),
        ("stats.bench", json!({})),
        ("stats.misses", json!({})),
    ] {
        let v = Ops::open(&home)
            .unwrap()
            .handle(method, params.clone())
            .unwrap_or_else(|e| panic!("{method} {params}: {e:#}"));
        let _ = beacon::stats::render(method, &v);
        if method == "stats.activity" {
            assert_eq!(v["hooks"]["opened"]["beacon_read"], json!(100), "{v}");
        }
    }
    // The failed read with no repo counts in the totals and in a repo of its own.
    let v = stats(&home, "stats.savings", json!({"days": 7}));
    assert_eq!(v["totals"]["calls"], json!(4), "{v}");
    assert_eq!(v["totals"]["repos"], json!(1));
    let none = v["repos"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["repo"].is_null())
        .unwrap();
    assert_eq!(none["calls"], json!(3), "{v}");
    assert_eq!(none["whole"], json!(3), "{v}");
    let state = State::open_read_only(&home.join("state.db"))
        .unwrap()
        .unwrap();
    let report = state
        .report(0, 7, 500, &beacon::registry::List::default())
        .unwrap();
    assert!(report.contains("4 calls"), "{report}");
    assert!(report.contains("sessions the hooks saw"), "{report}");
}
