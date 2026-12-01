//! Agent definitions that cannot call Beacon's tools (decision 0033): the pre-tool hook gives
//! their subagents no brief, and `beacon doctor` names them. Synthetic definitions in a temp
//! repo's `.claude/agents` and a temp Claude Code folder (`CLAUDE_CONFIG_DIR`, `--claude-dir`).

use crate::common;

use common::git;
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROMPT: &str = "Check formatRow in src/svc.ts.";

/// A temp folder with `repo/` indexed in the Beacon home `home/`, a Claude Code folder
/// `claude/`, and the definitions: `project` in the repo's `.claude/agents`, `user` in
/// `claude/agents`, each as (file, text).
fn setup(name: &str, project: &[(&str, &str)], user: &[(&str, &str)]) -> (PathBuf, PathBuf) {
    let (dir, repo) = common::repo("agents", name);
    common::write(
        &repo,
        "src/svc.ts",
        "export function formatRow(row: string) {\n  return row;\n}\n",
    );
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    for (file, text) in project {
        common::write(&repo, &format!(".claude/agents/{file}"), text);
    }
    for (file, text) in user {
        common::write(&dir, &format!("claude/agents/{file}"), text);
    }
    let out = Command::new(common::exe())
        .args(["init", "--no-install"])
        .current_dir(&repo)
        .env("BEACON_HOME", dir.join("home"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    (dir, repo)
}

fn agent(name: &str, more: &str) -> String {
    format!("---\nname: {name}\ndescription: A test agent.\n{more}---\nDo the work.\n")
}

/// Whether the pre-tool hook appends a brief to an `Agent` call of `subagent_type`.
fn briefs(dir: &Path, repo: &Path, subagent_type: &str) -> bool {
    let input = json!({
        "session_id": "s1",
        "cwd": repo.to_str().unwrap(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Agent",
        "tool_input": {"prompt": PROMPT, "description": "d", "subagent_type": subagent_type},
        "tool_use_id": "toolu_01",
    });
    let mut child = Command::new(common::exe())
        .args(["hook", "pre-tool"])
        .env("BEACON_HOME", dir.join("home"))
        .env("CLAUDE_CONFIG_DIR", dir.join("claude"))
        .env("BEACON_TEST_HOOK_WAIT_MS", common::HOOK_WAIT.unwrap())
        .env_remove("CLAUDE_PID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.to_string().as_bytes()).unwrap();
    drop(stdin);
    // The hook never waits much past its wait; one that hangs fails here, not forever.
    let deadline = Instant::now() + Duration::from_secs(30);
    while child.try_wait().unwrap().is_none() {
        if Instant::now() > deadline {
            let _ = child.kill();
            panic!("the hook did not exit within 30 s");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    if text.is_empty() {
        return false;
    }
    let v: Value = serde_json::from_str(&text).unwrap();
    let prompt = v["hookSpecificOutput"]["updatedInput"]["prompt"]
        .as_str()
        .unwrap();
    assert!(prompt.starts_with(PROMPT) && prompt.contains("[Beacon context]"));
    true
}

#[test]
fn a_subagent_that_cannot_call_beacon_gets_no_brief() {
    let project = [
        // The file name is not the agent's name.
        ("one.md", agent("lister", "tools: Bash, Read, Grep, Glob\n")),
        (
            "two.md",
            agent("finder", "tools: Read, mcp__beacon__locate\n"),
        ),
        ("open.md", agent("open", "model: sonnet\n")),
        (
            "nested/yaml.md",
            agent("yaml-without", "tools:\n  - Read\n  - Grep\n"),
        ),
        (
            "yaml-with.md",
            agent("yaml-with", "tools:\n  - Read\n  - mcp__beacon__*\n"),
        ),
        (
            "denied.md",
            agent("denied", "disallowedTools: mcp__beacon\n"),
        ),
        (
            "lister.md",
            agent("unrelated", "tools: Read, mcp__beacon__read\n"),
        ),
        ("notes.md", "Not an agent: no frontmatter.\n".to_string()),
    ];
    let project: Vec<(&str, &str)> = project.iter().map(|(f, t)| (*f, t.as_str())).collect();
    let (dir, repo) = setup("hook", &project, &[]);
    let _guard = common::Guard(dir.join("home"));
    assert!(!briefs(&dir, &repo, "lister"));
    assert!(briefs(&dir, &repo, "finder"));
    assert!(briefs(&dir, &repo, "open"));
    assert!(!briefs(&dir, &repo, "yaml-without"));
    assert!(briefs(&dir, &repo, "yaml-with"));
    assert!(!briefs(&dir, &repo, "denied"));
    // Unknown, built-in and plugin agents keep the brief.
    assert!(briefs(&dir, &repo, "nobody"));
    assert!(briefs(&dir, &repo, "Explore"));
    assert!(briefs(&dir, &repo, "plugin:lister"));
    // From a folder inside the repo, the repo's definitions still apply.
    std::fs::create_dir_all(repo.join("src/deep")).unwrap();
    assert!(!briefs(&dir, &repo.join("src/deep"), "lister"));
    drop(_guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_project_definition_shadows_the_users() {
    let without = agent("shadow", "tools: Bash\n");
    let with = agent("shadow", "tools: mcp__beacon__read\n");
    let user_only = agent("mine", "tools: Bash\n");
    let (dir, repo) = setup(
        "shadow",
        &[("shadow.md", with.as_str())],
        &[
            ("shadow.md", without.as_str()),
            ("x.md", user_only.as_str()),
        ],
    );
    let _guard = common::Guard(dir.join("home"));
    assert!(briefs(&dir, &repo, "shadow"));
    assert!(!briefs(&dir, &repo, "mine"));
    // The other way round.
    common::write(&repo, ".claude/agents/shadow.md", &without);
    common::write(&dir, "claude/agents/shadow.md", &with);
    assert!(!briefs(&dir, &repo, "shadow"));
    drop(_guard);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A FIFO named like a definition is never opened (opening one waits for a writer): the hook
/// decides by the regular files beside it, well within its wait.
#[cfg(unix)]
#[test]
fn a_fifo_among_the_definitions_is_passed_over() {
    let finder = agent("finder", "tools: Read, mcp__beacon__locate\n");
    let lister = agent("lister", "tools: Bash\n");
    let (dir, repo) = setup(
        "fifo",
        &[],
        &[("b.md", finder.as_str()), ("c.md", lister.as_str())],
    );
    let _guard = common::Guard(dir.join("home"));
    let fifo = dir.join("claude/agents/a.md");
    let made = Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(made.success());
    let started = Instant::now();
    assert!(briefs(&dir, &repo, "finder"));
    assert!(!briefs(&dir, &repo, "lister"));
    assert!(started.elapsed() < Duration::from_secs(20));
    drop(_guard);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_names_the_definitions_that_cannot_call_beacon() {
    let lister = agent("lister", "tools: Bash, Read\n");
    let finder = agent("finder", "tools: [Read, mcp__beacon__locate]\n");
    let denied = agent("mine", "disallowedTools: mcp__beacon__*\n");
    let open = agent("open", "");
    // Shadowed by the project's `finder`, which the hook takes: not named, not counted.
    let shadowed = agent("finder", "tools: Bash\n");
    let (dir, repo) = setup(
        "doctor",
        &[("a.md", lister.as_str()), ("b.md", finder.as_str())],
        &[
            ("c.md", denied.as_str()),
            ("d.md", open.as_str()),
            ("e.md", shadowed.as_str()),
        ],
    );
    let home = dir.join("home");
    let _guard = common::Guard(home.clone());
    let claude = dir.join("claude");
    let doctor = |cwd: &Path| {
        let out = Command::new(common::exe())
            .args(["doctor", "--claude-dir"])
            .arg(&claude)
            .current_dir(cwd)
            .env("BEACON_HOME", &home)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let text = doctor(&repo);
    let line = text
        .lines()
        .find(|l| l.contains("agent definitions cannot call"))
        .unwrap_or_else(|| panic!("{text}"));
    let a = repo.join(".claude").join("agents").join("a.md");
    let c = claude.join("agents").join("c.md");
    assert_eq!(
        line,
        format!(
            "note: 2 of 4 agent definitions cannot call Beacon's tools, so their subagents get no \
             Beacon brief: lister ({}), mine ({}); to let them, add mcp__beacon__locate, \
             mcp__beacon__read, mcp__beacon__impact, mcp__beacon__pack to their tools: and \
             leave Beacon out of their disallowedTools:",
            a.display(),
            c.display()
        )
    );
    // Nothing shut out: an ok line, counting one definition per name (`finder`, `open`).
    common::write(&repo, ".claude/agents/a.md", &finder);
    common::write(&dir, "claude/agents/c.md", &open);
    let text = doctor(&repo);
    assert!(
        text.contains("ok  no agent definition shuts out Beacon's tools (2 found)"),
        "{text}"
    );
    drop(_guard);
    let _ = std::fs::remove_dir_all(&dir);
}
