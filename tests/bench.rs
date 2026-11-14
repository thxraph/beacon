use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::OnceLock;

/// The fake agent example; cargo builds it and reports where the executable is.
fn fake_agent() -> &'static Path {
    static AGENT: OnceLock<PathBuf> = OnceLock::new();
    AGENT.get_or_init(|| {
        let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
        let out = Command::new(cargo)
            .args([
                "build",
                "--example",
                "fake_agent",
                "--message-format=json",
            ])
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&out.stdout);
        let exe = stdout
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l).ok())
            .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == "fake_agent")
            .and_then(|m| m["executable"].as_str().map(PathBuf::from));
        exe.unwrap_or_else(|| {
            panic!(
                "cargo build --example fake_agent reported no fake_agent executable ({})\nstderr: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr)
            )
        })
    })
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A suite with a two-commit repo; the second commit fixes value.txt and adds the test file.
fn suite(name: &str, request: &str, on_args: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("beacon-bench-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    std::fs::write(repo.join("value.txt"), "broken\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    std::fs::write(repo.join("value.txt"), "fixed\n").unwrap();
    std::fs::create_dir_all(repo.join("checks")).unwrap();
    std::fs::write(repo.join("checks/expected.txt"), "fixed\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "two"]);
    let sha = git(&repo, &["rev-parse", "HEAD"]);

    let projects = dir.join("projects");
    std::fs::write(
        dir.join("bench.toml"),
        format!(
            "repo = \"repo\"\n\
             agent = '{}'\n\
             args = [\"--projects\", '{}']\n\
             {on_args}\n\
             request_suffix = \"SUFFIX-MARK\"\n\
             check = \"git diff --no-index --quiet {{files}} value.txt\"\n\
             timeout_minutes = 1\n\
             claude_projects = \"projects\"\n",
            fake_agent().display(),
            projects.display()
        ),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("tasks")).unwrap();
    std::fs::write(
        dir.join("tasks/t1.toml"),
        format!(
            "commit = \"{sha}\"\nrequest = \"\"\"{request}\"\"\"\ntest_files = [\"checks/expected.txt\"]\n"
        ),
    )
    .unwrap();
    dir
}

fn bench(suite: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .arg("bench")
        .arg("--suite")
        .arg(suite)
        .args(extra)
        .output()
        .unwrap()
}

/// The single results folder under `<suite>/results`.
fn results(suite: &Path) -> PathBuf {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(suite.join("results"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(dirs.len(), 1);
    dirs.pop().unwrap()
}

fn runs(results: &Path) -> Vec<Value> {
    std::fs::read_to_string(results.join("runs.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn assert_ok(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn fixed_task_passes_with_transcript_figures() {
    let dir = suite("pass", "Please make the fix.", "");
    let out = bench(&dir, &[]);
    assert_ok(&out);
    let res = results(&dir);
    assert!(String::from_utf8_lossy(&out.stdout).contains("report.md"));

    let runs = runs(&res);
    assert_eq!(runs.len(), 1);
    let r = &runs[0];
    assert_eq!(r["task"], "t1");
    assert_eq!(r["arm"], "off");
    assert_eq!(r["status"], "ok");
    assert_eq!(r["passed"], true);
    assert_eq!(r["no_transcript"], false);
    assert_eq!(r["session_id"], "sess-t1-off-1");
    assert_eq!(r["cost_usd"], 0.25);
    // Main transcript plus one subagent transcript.
    let f = &r["figures"];
    assert_eq!(f["turns"], 3);
    assert_eq!(f["input"], 60);
    assert_eq!(f["cache_write"], 300);
    assert_eq!(f["cache_read"], 3000);
    assert_eq!(f["output"], 21);
    assert_eq!(f["tools"]["Read"]["calls"], 1);
    assert_eq!(f["tools"]["Read"]["bytes"], 10);
    assert_eq!(f["tools"]["Search"]["bytes"], 10);

    let result: Value =
        serde_json::from_str(&std::fs::read_to_string(res.join("t1-off-1.result.json")).unwrap())
            .unwrap();
    let request = result["result"]["request"].as_str().unwrap();
    assert!(
        request.ends_with("Please make the fix.\n\nSUFFIX-MARK"),
        "{request:?}"
    );

    let patch = std::fs::read_to_string(res.join("t1-off-1.patch")).unwrap();
    assert!(
        patch.contains("-broken") && patch.contains("+fixed"),
        "{patch}"
    );
    assert!(!dir.join("work/t1-off-1").exists());

    let report = std::fs::read_to_string(res.join("report.md")).unwrap();
    assert!(
        report.contains("| off | 1 | 100.0% | 3 | 3,360 |"),
        "{report}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// A locked worktree makes `git worktree remove --force` fail on every OS,
// so the folder (with an untracked extra folder in it) is left for the fallback.
#[test]
fn worktree_git_cannot_remove_is_deleted() {
    let setup = "setup = [\"mkdir extra\", \"git worktree lock .\"]";
    let dir = suite("locked", "Please make the fix.", setup);
    let out = bench(&dir, &[]);
    assert_ok(&out);
    let res = results(&dir);
    let result: Value =
        serde_json::from_str(&std::fs::read_to_string(res.join("t1-off-1.result.json")).unwrap())
            .unwrap();
    assert_eq!(result["passed"], true, "{result}");
    assert_eq!(result["errors"], serde_json::json!([]), "{result}");
    assert!(!dir.join("work/t1-off-1").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn unfixed_task_does_not_pass_on_either_arm() {
    let dir = suite("fail", "Look around.", "on_args = [\"--on-flag\"]");
    let out = bench(&dir, &["--arm", "both", "--task", "t1"]);
    assert_ok(&out);
    let res = results(&dir);
    let runs = runs(&res);
    assert_eq!(runs.len(), 2);
    for (r, arm) in runs.iter().zip(["off", "on"]) {
        assert_eq!(r["arm"], arm);
        assert_eq!(r["status"], "ok");
        assert_eq!(r["passed"], false);
    }
    let on: Value =
        serde_json::from_str(&std::fs::read_to_string(res.join("t1-on-1.result.json")).unwrap())
            .unwrap();
    assert_eq!(
        on["result"]["args"].as_array().unwrap().last().unwrap(),
        "--on-flag"
    );
    let report = std::fs::read_to_string(res.join("report.md")).unwrap();
    assert!(report.contains("| off | 1 | 0.0% |"), "{report}");
    assert!(
        report.contains("| Pass rate | 0.0% | 0.0% | - |"),
        "{report}"
    );
    assert!(
        report.contains("| Median input tokens | 3,360 | 3,360 | +0.0% |"),
        "{report}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_arguments_fail_before_any_run() {
    let dir = suite("args", "x", "");
    let out = bench(&dir, &["--arm", "on"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("on_args"));
    let out = bench(&dir, &["--task", "nope"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown task"));
    assert!(!dir.join("results").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_process_the_agent_leaves_running_does_not_lose_its_result() {
    let dir = suite("linger", "Please make the fix.", "");
    let toml = std::fs::read_to_string(dir.join("bench.toml"))
        .unwrap()
        .replace(
            "args = [\"--projects\"",
            "args = [\"--linger\", \"--projects\"",
        );
    std::fs::write(dir.join("bench.toml"), toml).unwrap();
    let out = bench(&dir, &[]);
    assert_ok(&out);
    let runs = runs(&results(&dir));
    assert_eq!(runs[0]["status"], "ok", "{}", runs[0]);
    assert_eq!(runs[0]["session_id"], "sess-t1-off-1");
    assert_eq!(runs[0]["passed"], true);
    let _ = std::fs::remove_dir_all(&dir);
}
