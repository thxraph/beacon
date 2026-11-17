//! `beacon init` and `beacon doctor` on temp git repos with synthetic files. Every run uses a
//! temp Beacon home and a temp Claude Code folder (`--claude-dir`, and `CLAUDE_CONFIG_DIR` set
//! to the same folder), so nothing touches the real settings; each daemon is stopped by a guard.

mod common;

use beacon::claude_md::{self, END, Mode, SECTION, START};
use beacon::git::{Checkout, discover};
use beacon::init::profile_step;
use beacon::note::{self, Kind};
use beacon::profile;
use beacon::settings::{mcp_entry, post_group, pre_group, session_group};
use beacon::state::State;
use common::{Guard, git, write};
use serde_json::{Value, json};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// A fresh folder for one test.
fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("beacon-init-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A git repo at `dir/<sub>/repo` with `files` committed.
fn repo_at(dir: &Path, sub: &str, files: &[(&str, &str)]) -> PathBuf {
    let repo = dir.join(sub).join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "user.name", "t"]);
    git(&repo, &["config", "user.email", "t@example.com"]);
    for (path, content) in files {
        write(&repo, path, content);
    }
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    repo
}

const MANIFEST: &str = "export default { kind: \"domain\", requires: [] };\n";

fn modular() -> Vec<(&'static str, &'static str)> {
    vec![
        ("apps/api/src/modules/billing/manifest.ts", MANIFEST),
        ("apps/api/src/modules/orders/manifest.ts", MANIFEST),
        ("apps/api/src/modules/users/manifest.ts", MANIFEST),
        (
            "apps/api/src/modules/users/service.ts",
            "export function user() {}\n",
        ),
        (
            "apps/web/src/modules/billing/page.tsx",
            "export const P = 1;\n",
        ),
        (
            "apps/web/src/modules/orders/page.tsx",
            "export const P = 1;\n",
        ),
        ("tests/billing/pay.test.ts", "test('x', () => {});\n"),
        ("tests/users/user.test.ts", "test('x', () => {});\n"),
        (
            "package.json",
            "{\"name\": \"shop\", \"devDependencies\": {\"vitest\": \"1\"}}\n",
        ),
        ("pnpm-lock.yaml", "lockfileVersion: 9\n"),
    ]
}

/// Runs `profile_step` and returns the written profile, after checking it parses and applies
/// to this repo and not to another repo of the same folder name.
fn propose(name: &str, files: &[(&str, &str)]) -> profile::Profile {
    let dir = folder(name);
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", files);
    let other = repo_at(&dir, "b", &[("x.ts", "export const x = 1;\n")]);
    let c = discover(&repo).unwrap();
    let said = profile_step(&home, &c, "2026-11-14").unwrap();
    assert!(said.contains("proposed and wrote"), "{said}");
    let file = home.join("profiles/repo.toml");
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(
        text.starts_with("# Proposed by `beacon init` on 2026-11-14"),
        "{text}"
    );
    let loaded = profile::parse(&file).unwrap();
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(found.file, file);
    assert!(
        profile::find(&home, &discover(&other).unwrap())
            .unwrap()
            .is_none()
    );
    let _ = std::fs::remove_dir_all(&dir);
    loaded.profile
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn proposes_manifest_modules_with_a_mirror_and_tests() {
    let p = propose("manifest", &modular());
    assert_eq!(p.modules.adapter.unwrap().name(), "manifest");
    assert_eq!(
        p.modules.roots,
        strings(&["apps/api/src/modules/*", "apps/web/src/modules/*"])
    );
    assert_eq!(p.modules.tests, strings(&["tests/{module}/**"]));
    assert_eq!(p.modules.manifest.as_deref(), Some("manifest.ts"));
    assert_eq!(p.tests.pattern, strings(&["**/*.test.*"]));
    assert_eq!(
        p.tests.command.as_deref(),
        Some("pnpm exec vitest run {files}")
    );
    assert_eq!(p.repo.name.as_deref(), Some("repo"));
    assert_eq!(
        p.exclude.never_index,
        strings(&[".env*", "**/.env*", "**/*.pem", "**/secrets/**"])
    );
    assert_eq!(p.exclude.search, strings(&["**/*.min.*"]));
    assert!(p.schema.source.is_none());
}

#[test]
fn proposes_directory_modules() {
    let p = propose(
        "directory",
        &[
            ("apps/admin/main.ts", "export const a = 1;\n"),
            ("apps/site/main.ts", "export const a = 1;\n"),
            ("packages/ui/index.ts", "export const a = 1;\n"),
            ("src/util.spec.ts", "test('x', () => {});\n"),
        ],
    );
    assert_eq!(p.modules.adapter.unwrap().name(), "directory");
    assert_eq!(p.modules.roots, strings(&["apps/*", "packages/*"]));
    assert_eq!(p.tests.pattern, strings(&["**/*.spec.*"]));
    assert!(p.tests.command.is_none());
}

#[test]
fn proposes_workspaces() {
    let p = propose(
        "workspaces",
        &[
            (
                "package.json",
                "{\"name\": \"root\", \"workspaces\": [\"pkgs/*\"]}\n",
            ),
            ("pkgs/one/package.json", "{\"name\": \"one\"}\n"),
        ],
    );
    assert_eq!(p.modules.adapter.unwrap().name(), "workspaces");
    assert!(p.modules.roots.is_empty());
}

const CODE: &str = "export const a = 1;\n";

#[test]
fn proposes_the_surface_files_most_modules_share() {
    // Five modules: index.ts in all, contract.ts in four, types.ts in two (under three),
    // events.ts in one; a test file and a file in a sub-folder in all of them do not count.
    let mut files: Vec<(String, &str)> = Vec::new();
    for (i, m) in ["a", "b", "c", "d", "e"].iter().enumerate() {
        files.push((format!("packages/{m}/index.ts"), CODE));
        files.push((format!("packages/{m}/index.test.ts"), CODE));
        files.push((format!("packages/{m}/lib/inner.ts"), CODE));
        if i < 4 {
            files.push((format!("packages/{m}/contract.ts"), CODE));
        }
        if i < 2 {
            files.push((format!("packages/{m}/types.ts"), CODE));
        }
    }
    files.push(("packages/a/events.ts".into(), CODE));
    let files: Vec<(&str, &str)> = files.iter().map(|(p, c)| (p.as_str(), *c)).collect();
    let p = propose("surface", &files);
    assert_eq!(p.modules.adapter.unwrap().name(), "directory");
    assert_eq!(
        p.modules.surface,
        Some(strings(&["index.ts", "contract.ts"]))
    );

    // `init` prints the line it writes.
    let dir = folder("surface-said");
    let repo = repo_at(&dir, "a", &files);
    let said = profile_step(&dir.join("home"), &discover(&repo).unwrap(), "2026-11-14").unwrap();
    assert!(
        said.contains("\nsurface = [\"index.ts\", \"contract.ts\"]\n"),
        "{said}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_surface_line_when_nothing_qualifies_or_only_index_ts() {
    // Each name in fewer than three modules.
    let p = propose(
        "surface-none",
        &[
            ("packages/a/main.ts", CODE),
            ("packages/b/main.ts", CODE),
            ("packages/c/other.ts", CODE),
            ("packages/d/other.ts", CODE),
        ],
    );
    assert_eq!(p.modules.adapter.unwrap().name(), "directory");
    assert_eq!(p.modules.surface, None);
    // Only the default.
    let p = propose(
        "surface-index",
        &[
            ("packages/a/index.ts", CODE),
            ("packages/b/index.ts", CODE),
            ("packages/c/index.ts", CODE),
            ("packages/c/util.ts", CODE),
        ],
    );
    assert_eq!(p.modules.surface, None);
}

#[test]
fn a_plain_repo_gets_no_modules_section() {
    let dir = folder("plain");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    profile_step(&home, &discover(&repo).unwrap(), "2026-11-14").unwrap();
    let text = std::fs::read_to_string(home.join("profiles/repo.toml")).unwrap();
    assert!(!text.contains("[modules]"), "{text}");
    assert!(!text.contains("[tests]"), "{text}");
    assert!(profile::parse(&home.join("profiles/repo.toml")).is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

fn tables(n: usize) -> String {
    (0..n)
        .map(|i| format!("CREATE TABLE t{i} (id integer PRIMARY KEY);\n"))
        .collect()
}

#[test]
fn picks_the_schema_file_with_the_most_tables() {
    let (six, five, ten, two) = (tables(6), tables(5), tables(10), tables(2));
    let p = propose(
        "schema",
        &[
            ("db/schema.sql", &six),
            ("db/old_schema.sql", &five),
            ("migrations/001_init.sql", &ten),
            ("docs/schema-small.sql", &two),
        ],
    );
    assert_eq!(p.schema.source.as_deref(), Some("db/schema.sql"));
    let p = propose("schema-few", &[("db/schema.sql", &tables(4))]);
    assert!(p.schema.source.is_none());
}

#[test]
fn test_commands_from_the_runner_and_the_lock_file() {
    let jest = "{\"devDependencies\": {\"jest\": \"29\"}}\n";
    let vitest = "{\"dependencies\": {\"vitest\": \"1\"}}\n";
    let p = propose(
        "jest-yarn",
        &[("package.json", jest), ("yarn.lock", "# yarn\n")],
    );
    assert_eq!(p.tests.command.as_deref(), Some("yarn exec jest {files}"));
    let p = propose("vitest-npx", &[("package.json", vitest)]);
    assert_eq!(p.tests.command.as_deref(), Some("npx vitest run {files}"));
    let p = propose(
        "no-runner",
        &[("package.json", "{\"dependencies\": {\"react\": \"18\"}}\n")],
    );
    assert!(p.tests.command.is_none());
}

#[test]
fn an_existing_profile_is_left_unchanged_and_a_name_clash_gets_a_suffix() {
    let dir = folder("existing");
    let home = dir.join("home");
    let a = repo_at(&dir, "a", &[("x.ts", "export const x = 1;\n")]);
    let b = repo_at(&dir, "b", &[("y.ts", "export const y = 1;\n")]);
    let (ca, cb): (Checkout, Checkout) = (discover(&a).unwrap(), discover(&b).unwrap());
    profile_step(&home, &ca, "2026-11-14").unwrap();
    let first = std::fs::read(home.join("profiles/repo.toml")).unwrap();
    let said = profile_step(&home, &ca, "2026-12-01").unwrap();
    assert!(said.contains("left unchanged"), "{said}");
    assert_eq!(
        std::fs::read(home.join("profiles/repo.toml")).unwrap(),
        first
    );
    profile_step(&home, &cb, "2026-11-14").unwrap();
    let found = profile::find(&home, &cb).unwrap().unwrap();
    assert_eq!(found.file, home.join("profiles/repo-2.toml"));
    assert_eq!(
        profile::find(&home, &ca).unwrap().unwrap().file,
        home.join("profiles/repo.toml")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Through the binary ---

/// Runs the binary in `cwd` with the temp home and Claude folder; stdin is closed.
fn beacon(cwd: &Path, home: &Path, claude: &Path, args: &[&str]) -> Output {
    let mut all: Vec<&str> = args.to_vec();
    let claude_s = claude.to_string_lossy().into_owned();
    if matches!(args.first(), Some(&"init") | Some(&"doctor")) {
        all.extend(["--claude-dir", &claude_s]);
    }
    Command::new(env!("CARGO_BIN_EXE_beacon"))
        .args(&all)
        .current_dir(cwd)
        .env("BEACON_HOME", home)
        .env("CLAUDE_CONFIG_DIR", claude)
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

fn ok(out: Output) -> String {
    assert!(out.status.success(), "{}", text(&out));
    text(&out)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap()
}

fn keys(v: &Value) -> Vec<String> {
    v.as_object().unwrap().keys().cloned().collect()
}

/// The executable `init` wrote, after checking it is this test's binary.
fn written_exe(claude: &Path) -> String {
    let mcp = read_json(&claude.join(".claude.json"));
    let exe = mcp["mcpServers"]["beacon"]["command"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        std::fs::canonicalize(&exe).unwrap(),
        std::fs::canonicalize(env!("CARGO_BIN_EXE_beacon")).unwrap()
    );
    exe
}

const OTHER_MCP: &str = r#"{
  "numStartups": 3,
  "mcpServers": {
    "other": {
      "type": "stdio",
      "command": "other-server",
      "args": []
    }
  },
  "projects": {
    "/w/p": {
      "allowedTools": []
    }
  },
  "zLast": true
}
"#;

const OTHER_SETTINGS: &str = r#"{
    "model": "opus",
    "hooks": {
        "SessionStart": [
            {
                "matcher": "startup",
                "hooks": [
                    {
                        "type": "command",
                        "command": "echo beacon hook session-start"
                    }
                ]
            }
        ],
        "Stop": [
            {
                "hooks": [
                    {
                        "type": "command",
                        "command": "notify-done"
                    }
                ]
            }
        ]
    },
    "permissions": {
        "allow": [
            "Bash(ls)"
        ]
    }
}
"#;

#[test]
fn install_update_and_uninstall() {
    let dir = folder("install");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &modular());
    let _guard = Guard(home.clone());

    // Into an empty folder: both files hold exactly Beacon's entries.
    let empty = dir.join("claude-empty");
    let said = ok(beacon(&repo, &home, &empty, &["init", "--yes"]));
    assert!(said.contains("proposed and wrote"), "{said}");
    assert!(said.contains("indexed "), "{said}");
    assert!(said.contains("routing rule"), "{said}");
    assert!(
        said.trim_end().ends_with("done. Check with: beacon doctor"),
        "{said}"
    );
    let exe = written_exe(&empty);
    assert_eq!(
        read_json(&empty.join(".claude.json")),
        json!({"mcpServers": {"beacon": mcp_entry(&exe)}})
    );
    assert_eq!(
        read_json(&empty.join("settings.json")),
        json!({"hooks": {
            "SessionStart": [session_group(&exe)],
            "PostToolUse": [post_group(&exe)],
            "PreToolUse": [pre_group(&exe)],
        }})
    );

    // Into files that hold other entries.
    let claude = dir.join("claude");
    write(&claude, ".claude.json", OTHER_MCP);
    write(&claude, "settings.json", OTHER_SETTINGS);
    let said = ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    assert!(said.contains("left unchanged"), "{said}");
    let mcp = read_json(&claude.join(".claude.json"));
    assert_eq!(
        keys(&mcp),
        ["numStartups", "mcpServers", "projects", "zLast"]
    );
    assert_eq!(keys(&mcp["mcpServers"]), ["other", "beacon"]);
    assert_eq!(mcp["mcpServers"]["beacon"], mcp_entry(&exe));
    let original: Value = serde_json::from_str(OTHER_MCP).unwrap();
    assert_eq!(mcp["mcpServers"]["other"], original["mcpServers"]["other"]);
    assert_eq!(mcp["projects"], original["projects"]);
    let set = read_json(&claude.join("settings.json"));
    assert_eq!(keys(&set), ["model", "hooks", "permissions"]);
    assert_eq!(
        keys(&set["hooks"]),
        ["SessionStart", "Stop", "PostToolUse", "PreToolUse"]
    );
    let original: Value = serde_json::from_str(OTHER_SETTINGS).unwrap();
    assert_eq!(
        set["hooks"]["SessionStart"],
        json!([original["hooks"]["SessionStart"][0], session_group(&exe)])
    );
    assert_eq!(set["hooks"]["Stop"], original["hooks"]["Stop"]);
    assert_eq!(set["hooks"]["PostToolUse"], json!([post_group(&exe)]));
    assert_eq!(set["hooks"]["PreToolUse"], json!([pre_group(&exe)]));
    // The indentation of each file is kept.
    let raw = std::fs::read_to_string(claude.join("settings.json")).unwrap();
    assert!(
        raw.starts_with("{\n    \"model\": \"opus\",\n    \"hooks\""),
        "{raw}"
    );
    assert_eq!(
        std::fs::read_to_string(claude.join(".claude.json.beacon-backup")).unwrap(),
        OTHER_MCP
    );
    assert_eq!(
        std::fs::read_to_string(claude.join("settings.json.beacon-backup")).unwrap(),
        OTHER_SETTINGS
    );

    // A second run changes nothing.
    let before = (
        std::fs::read(claude.join(".claude.json")).unwrap(),
        std::fs::read(claude.join("settings.json")).unwrap(),
    );
    let said = ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    assert!(said.contains("nothing to change"), "{said}");
    assert_eq!(
        std::fs::read(claude.join(".claude.json")).unwrap(),
        before.0
    );
    assert_eq!(
        std::fs::read(claude.join("settings.json")).unwrap(),
        before.1
    );

    // Entries that run another Beacon executable are updated in place.
    let old = "/old/place/beacon";
    for file in [".claude.json", "settings.json"] {
        let path = claude.join(file);
        let replaced = std::fs::read_to_string(&path)
            .unwrap()
            .replace(&serde_json::to_string(&exe).unwrap(), &format!("\"{old}\""));
        std::fs::write(&path, replaced).unwrap();
    }
    let said = ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    assert!(
        said.contains("update mcpServers.beacon: /old/place/beacon serve --mcp"),
        "{said}"
    );
    assert!(said.contains("update hooks.SessionStart"), "{said}");
    assert!(said.contains("update hooks.PostToolUse"), "{said}");
    assert!(said.contains("update hooks.PreToolUse"), "{said}");
    assert_eq!(
        std::fs::read(claude.join(".claude.json")).unwrap(),
        before.0
    );
    assert_eq!(
        std::fs::read(claude.join("settings.json")).unwrap(),
        before.1
    );

    // Uninstall gives back the originals and keeps the foreign hook that mentions beacon.
    let said = ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes"],
    ));
    assert!(said.contains("remove mcpServers.beacon"), "{said}");
    assert_eq!(
        read_json(&claude.join(".claude.json")),
        serde_json::from_str::<Value>(OTHER_MCP).unwrap()
    );
    assert_eq!(
        read_json(&claude.join("settings.json")),
        serde_json::from_str::<Value>(OTHER_SETTINGS).unwrap()
    );
    assert!(home.join("profiles/repo.toml").is_file());
    assert!(home.join("index.db").is_file());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_install_with_the_two_older_hooks_gets_the_pre_tool_hook() {
    let dir = folder("third-hook");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    let exe = written_exe(&claude);
    // As an earlier `init` left it: only the two older hooks.
    edit(&claude.join("settings.json"), |v| {
        v["hooks"].as_object_mut().unwrap().remove("PreToolUse");
    });
    let said = ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    assert!(said.contains("add hooks.PreToolUse"), "{said}");
    assert!(!said.contains("hooks.SessionStart"), "{said}");
    assert!(!said.contains("hooks.PostToolUse"), "{said}");
    let set = read_json(&claude.join("settings.json"));
    assert_eq!(set["hooks"]["PreToolUse"], json!([pre_group(&exe)]));
    assert_eq!(
        pre_group(&exe),
        json!({"matcher": "Bash|PowerShell|Grep|Read|Agent|Task", "hooks": [
            {"type": "command", "command": exe, "args": ["hook", "pre-tool"], "timeout": 5}
        ]})
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn bad_json_is_left_alone_and_nothing_installs_without_consent() {
    let dir = folder("refuse");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());

    let claude = dir.join("claude-bad");
    write(&claude, "settings.json", "{ \"hooks\": not json");
    let out = beacon(&repo, &home, &claude, &["init", "--yes"]);
    assert!(!out.status.success());
    let said = text(&out);
    assert!(said.contains("PROBLEM"), "{said}");
    assert!(said.contains("not valid JSON"), "{said}");
    assert_eq!(
        std::fs::read_to_string(claude.join("settings.json")).unwrap(),
        "{ \"hooks\": not json"
    );
    assert!(!claude.join("settings.json.beacon-backup").exists());
    assert!(read_json(&claude.join(".claude.json"))["mcpServers"]["beacon"].is_object());

    // Without --yes and with stdin closed nothing is installed.
    let claude = dir.join("claude-closed");
    let said = ok(beacon(&repo, &home, &claude, &["init"]));
    assert!(said.contains("Install into"), "{said}");
    assert!(said.contains("beacon init --yes"), "{said}");
    assert!(!claude.exists());

    let said = ok(beacon(&repo, &home, &claude, &["init", "--no-install"]));
    assert!(said.contains("--no-install"), "{said}");
    assert!(!claude.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

fn doctor(cwd: &Path, home: &Path, claude: &Path) -> (bool, String) {
    let out = beacon(cwd, home, claude, &["doctor"]);
    (out.status.success(), text(&out))
}

/// Edits one settings file as JSON.
fn edit(path: &Path, f: impl FnOnce(&mut Value)) {
    let mut v = read_json(path);
    f(&mut v);
    std::fs::write(path, serde_json::to_string_pretty(&v).unwrap()).unwrap();
}

fn copy_claude(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in [".claude.json", "settings.json"] {
        std::fs::copy(from.join(f), to.join(f)).unwrap();
    }
}

#[test]
fn doctor_checks() {
    let dir = folder("doctor");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &modular());
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(passed, "{said}");
    assert!(!said.contains("PROBLEM"), "{said}");
    for line in [
        "ok  the TypeScript grammar parses",
        "ok  the TSX grammar parses",
        "ok  the Rust grammar parses",
        "ok  the Python grammar parses",
        "ok  the PHP grammar parses",
        "ok  the Shell grammar parses",
        "ok  the SQL grammar parses",
        "ok  3 modules (manifest)",
        "ok  MCP server `beacon`",
        "ok  SessionStart hook (not on resume)",
        "ok  PostToolUse hook (in the background)",
        "ok  PreToolUse hook (short timeout)",
        "runs this build",
        "0 contents not yet indexed",
    ] {
        assert!(said.contains(line), "no {line:?} in {said}");
    }

    let problem = |claude: &Path, cwd: &Path, expect: &str| {
        let (passed, said) = doctor(cwd, &home, claude);
        assert!(!passed, "{said}");
        assert!(said.contains(expect), "no {expect:?} in {said}");
    };
    // No profile.
    let plain = repo_at(&dir, "b", &[("x.ts", "export const x = 1;\n")]);
    problem(&claude, &plain, "PROBLEM  no profile: run beacon init");
    // Hooks missing.
    let c = dir.join("no-hooks");
    copy_claude(&claude, &c);
    std::fs::remove_file(c.join("settings.json")).unwrap();
    problem(&c, &repo, "PROBLEM  no SessionStart hook");
    // MCP entry missing.
    let c = dir.join("no-mcp");
    copy_claude(&claude, &c);
    edit(&c.join(".claude.json"), |v| {
        v["mcpServers"].as_object_mut().unwrap().remove("beacon");
    });
    problem(&c, &repo, "PROBLEM  no MCP server `beacon`");
    // MCP command missing.
    let c = dir.join("bad-command");
    copy_claude(&claude, &c);
    edit(&c.join(".claude.json"), |v| {
        v["mcpServers"]["beacon"]["command"] = json!(dir.join("gone/beacon").to_string_lossy());
    });
    problem(&c, &repo, "which does not exist");
    // Post-tool hook not in the background.
    let c = dir.join("sync-post");
    copy_claude(&claude, &c);
    edit(&c.join("settings.json"), |v| {
        v["hooks"]["PostToolUse"][0]["hooks"][0]
            .as_object_mut()
            .unwrap()
            .remove("async");
    });
    problem(&c, &repo, "does not run in the background");
    // Pre-tool hook missing, or without its timeout.
    let c = dir.join("no-pre");
    copy_claude(&claude, &c);
    edit(&c.join("settings.json"), |v| {
        v["hooks"].as_object_mut().unwrap().remove("PreToolUse");
    });
    problem(&c, &repo, "PROBLEM  no PreToolUse hook");
    let c = dir.join("slow-pre");
    copy_claude(&claude, &c);
    edit(&c.join("settings.json"), |v| {
        v["hooks"]["PreToolUse"][0]["hooks"][0]
            .as_object_mut()
            .unwrap()
            .remove("timeout");
    });
    problem(&c, &repo, "the PreToolUse hook has no short timeout");
    // The session-start hook also on resume.
    let c = dir.join("resume");
    copy_claude(&claude, &c);
    edit(&c.join("settings.json"), |v| {
        v["hooks"]["SessionStart"][0]["matcher"] = json!("startup|resume");
    });
    problem(&c, &repo, "also runs on resume");

    // Outside a repo the repo checks are skipped.
    let outside = dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let (passed, said) = doctor(&outside, &home, &claude);
    assert!(passed, "{said}");
    assert!(
        said.contains("skipped the repo checks: not inside a git worktree"),
        "{said}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Runs a hook handler from the settings as Claude Code does in exec form: `command` with
/// `args`, no shell, the hook JSON on stdin.
fn run_handler(handler: &Value, home: &Path, stdin: &str) -> Output {
    let args: Vec<&str> = handler["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap())
        .collect();
    let mut child = Command::new(handler["command"].as_str().unwrap())
        .args(args)
        .env("BEACON_HOME", home)
        // The pre-tool hook waits long for the daemon here: the test asserts its answer.
        .env("BEACON_TEST_HOOK_WAIT_MS", "10000")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stdin.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn the_installed_hooks_run() {
    let dir = folder("hooks-run");
    let home = dir.join("home");
    let repo = repo_at(
        &dir,
        "a",
        &[
            ("src/app.ts", "export const a = 1;\n"),
            ("src/rows.ts", "export function formatRow() {}\n"),
        ],
    );
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));

    let c = discover(&repo).unwrap();
    let state = State::open(&home.join("state.db")).unwrap();
    note::save(
        &state,
        &c,
        Kind::Handoff,
        "Goal: init. Next: doctor.",
        None,
        &[],
        800,
        note::now(),
    )
    .unwrap();
    drop(state);

    let settings = read_json(&claude.join("settings.json"));
    let start = &settings["hooks"]["SessionStart"][0]["hooks"][0];
    let input = json!({
        "session_id": "sess-1",
        "transcript_path": "/home/u/.claude/projects/p/sess-1.jsonl",
        "cwd": repo.to_string_lossy(),
        "hook_event_name": "SessionStart",
        "source": "startup",
    });
    let out = run_handler(start, &home, &input.to_string());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.contains("Goal: init. Next: doctor."), "{context}");

    let post = &settings["hooks"]["PostToolUse"][0]["hooks"][0];
    let input = json!({
        "session_id": "sess-1",
        "cwd": repo.to_string_lossy(),
        "hook_event_name": "PostToolUse",
        "tool_name": "Read",
        "tool_input": {"file_path": repo.join("src/app.ts").to_string_lossy()},
        "tool_response": {"file": {"content": "export const a = 1;\n"}},
    });
    let out = run_handler(post, &home, &input.to_string());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty());

    // `init` left the daemon running, so the pre-tool hook gets an answer.
    let pre = &settings["hooks"]["PreToolUse"][0]["hooks"][0];
    let input = json!({
        "session_id": "sess-1",
        "cwd": repo.to_string_lossy(),
        "hook_event_name": "PreToolUse",
        "tool_name": "Grep",
        "tool_input": {"pattern": "formatRow"},
        "tool_use_id": "toolu_1",
    });
    let out = run_handler(pre, &home, &input.to_string());
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(context.starts_with("Beacon knows formatRow:"), "{context}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_profile_file_name_stays_inside_the_profiles_folder() {
    let dir = folder("file-names");
    let home = dir.join("home");
    let profiles = home.join("profiles");
    for common in [
        "D:/.git",
        "/.git",
        "C:/w/a:b?c*d/.git",
        "/w/CON/.git",
        "/w/nul.git",
        "/w/Com1/.git",
        "/w/trail./.git",
        "/w/trail /.git",
        "/w/../.git",
        "/w/<x>|\"y\"/.git",
    ] {
        let file = beacon::init::proposed_file(&home, &profile::repo_name(common));
        assert_eq!(
            file.parent(),
            Some(profiles.as_path()),
            "{common}: {file:?}"
        );
        let name = file.file_name().unwrap().to_str().unwrap().to_string();
        let stem = name.strip_suffix(".toml").expect(&name);
        assert!(!stem.is_empty() && !stem.ends_with('.'), "{common}: {name}");
        assert!(
            stem.chars()
                .all(|c| c.is_alphanumeric() || "-_.".contains(c)),
            "{common}: {name}"
        );
        assert!(stem.chars().any(|c| c != '.'), "{common}: {name}");
        let device = stem.split('.').next().unwrap().to_ascii_uppercase();
        assert!(
            !["CON", "PRN", "AUX", "NUL", "COM1", "LPT1"].contains(&device.as_str()),
            "{common}: {name}"
        );
    }
    // An ordinary name is kept as it is.
    assert_eq!(
        beacon::init::proposed_file(&home, "my-shop_2.web"),
        profiles.join("my-shop_2.web.toml")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_mcp_server_named_beacon_is_left_alone_and_reported() {
    let dir = folder("foreign-mcp");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    let foreign = "{\n  \"mcpServers\": {\n    \"beacon\": {\n      \"command\": \"node\",\n      \"args\": [\"lighthouse.js\"]\n    }\n  }\n}\n";
    write(&claude, ".claude.json", foreign);
    let out = beacon(&repo, &home, &claude, &["init", "--yes"]);
    let said = text(&out);
    assert!(!out.status.success(), "{said}");
    assert!(said.contains("not Beacon"), "{said}");
    assert!(said.contains("not installed"), "{said}");
    assert_eq!(
        std::fs::read_to_string(claude.join(".claude.json")).unwrap(),
        foreign
    );
    // The hooks went in all the same.
    assert!(read_json(&claude.join("settings.json"))["hooks"]["PostToolUse"].is_array());
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(!passed, "{said}");
    assert!(said.contains("does not run Beacon"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn doctor_checks_the_mcp_arguments_and_the_hook_commands() {
    let dir = folder("doctor-args");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));

    let c = dir.join("wrong-args");
    copy_claude(&claude, &c);
    edit(&c.join(".claude.json"), |v| {
        v["mcpServers"]["beacon"]["args"] = json!(["serve"]);
    });
    let (passed, said) = doctor(&repo, &home, &c);
    assert!(!passed, "{said}");
    assert!(said.contains("does not run Beacon"), "{said}");

    let gone = dir.join("gone").join("beacon");
    let c = dir.join("gone-hooks");
    copy_claude(&claude, &c);
    edit(&c.join("settings.json"), |v| {
        v["hooks"]["SessionStart"][0]["hooks"][0]["command"] = json!(gone.to_string_lossy());
        v["hooks"]["PostToolUse"][0]["hooks"][0]["command"] = json!(gone.to_string_lossy());
    });
    let (passed, said) = doctor(&repo, &home, &c);
    assert!(!passed, "{said}");
    assert!(
        said.contains("the SessionStart hook runs") && said.contains("which does not exist"),
        "{said}"
    );
    assert!(said.contains("the PostToolUse hook runs"), "{said}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_settings_file_changed_after_loading_is_not_overwritten() {
    use beacon::settings::{Doc, install_mcp};
    let dir = folder("changed");
    let file = dir.join(".claude.json");
    std::fs::write(&file, "{\"numStartups\": 1}\n").unwrap();
    let mut doc = Doc::load(&file).unwrap();
    install_mcp(&mut doc, "/opt/beacon").unwrap();
    // Claude Code writes the file meanwhile.
    std::fs::write(&file, "{\"numStartups\": 2}\n").unwrap();
    assert!(doc.save().is_err());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "{\"numStartups\": 2}\n"
    );
    // Loaded again, it saves, through a temp file that is gone afterwards.
    let mut doc = Doc::load(&file).unwrap();
    install_mcp(&mut doc, "/opt/beacon").unwrap();
    doc.save().unwrap();
    let v = read_json(&file);
    assert_eq!(v["numStartups"], json!(2));
    assert!(v["mcpServers"]["beacon"].is_object());
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names, vec![".claude.json", ".claude.json.beacon-backup"]);
    // A second save keeps the first backup.
    let mut doc = Doc::load(&file).unwrap();
    install_mcp(&mut doc, "/opt/other/beacon").unwrap();
    doc.save().unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.join(".claude.json.beacon-backup")).unwrap(),
        "{\"numStartups\": 2}\n"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_saved_settings_file_keeps_its_mode_its_backup_too_and_a_link_stays_a_link() {
    use beacon::settings::{Doc, install_mcp};
    use std::os::unix::fs::PermissionsExt;
    let dir = folder("modes");
    let real = dir.join("real.json");
    std::fs::write(&real, "{\"secret\": \"x\"}\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.join(".claude.json");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let mut doc = Doc::load(&link).unwrap();
    install_mcp(&mut doc, "/opt/beacon").unwrap();
    doc.save().unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(read_json(&real)["mcpServers"]["beacon"].is_object());
    let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(&real), 0o600);
    assert_eq!(mode(&dir.join(".claude.json.beacon-backup")), 0o600);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_temp_file_beside_a_profile_is_not_read_as_one() {
    let dir = folder("temp-profile");
    let home = dir.join("home");
    let a = repo_at(&dir, "a", &[("x.ts", "export const x = 1;\n")]);
    let c = discover(&a).unwrap();
    // What `registry::write_atomic` leaves behind if it is killed between write and rename.
    write(&home, "profiles/repo.toml.4242.tmp", "this is = not toml [");
    let said = profile_step(&home, &c, "2026-11-14").unwrap();
    assert!(said.contains("proposed and wrote"), "{said}");
    let found = profile::find(&home, &c).unwrap().unwrap();
    assert_eq!(found.file, home.join("profiles/repo.toml"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A `hooks.PreToolUse` entry that is not an object is reported and left alone, and a user's
/// group without handlers stays as it was through an install and an uninstall (third audit
/// H13).
#[test]
fn odd_pre_tool_entries_are_left_alone() {
    let dir = folder("odd-groups");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    for (name, settings) in [
        ("string", r#"{"hooks": {"PreToolUse": ["oops"]}}"#),
        ("number", r#"{"hooks": {"PreToolUse": [5, null]}}"#),
    ] {
        let claude = dir.join(name);
        write(&claude, "settings.json", settings);
        for args in [&["init", "--yes"][..], &["init", "--uninstall", "--yes"]] {
            let out = beacon(&repo, &home, &claude, args);
            let said = text(&out);
            assert_ne!(out.status.code(), Some(101), "{said}");
            assert!(said.contains("PROBLEM"), "{said}");
            assert!(said.contains("not an object; left alone"), "{said}");
            assert_eq!(
                std::fs::read_to_string(claude.join("settings.json")).unwrap(),
                settings
            );
        }
    }
    let claude = dir.join("no-handlers");
    write(
        &claude,
        "settings.json",
        r#"{"hooks": {"PreToolUse": [{"matcher": "Bash"}]}}"#,
    );
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    let exe = written_exe(&claude);
    let set = read_json(&claude.join("settings.json"));
    assert_eq!(
        set["hooks"]["PreToolUse"],
        json!([{"matcher": "Bash"}, pre_group(&exe)])
    );
    ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes"],
    ));
    let set = read_json(&claude.join("settings.json"));
    assert_eq!(set["hooks"]["PreToolUse"], json!([{"matcher": "Bash"}]));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `doctor` finds a problem in every `PreToolUse` hook `init` would rewrite: in the background,
/// a matcher of every tool, of the shell only, or of the matcher before `PowerShell`, and two
/// handlers; `init` then rewrites each (third audit H14, H15).
#[test]
fn doctor_checks_the_pre_tool_hook_as_init_writes_it() {
    let dir = folder("doctor-pre");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &modular());
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    type Change = fn(&mut Value);
    let cases: [(&str, &str, Change); 5] = [
        ("async", "runs in the background", |v| {
            v["hooks"]["PreToolUse"][0]["hooks"][0]["async"] = json!(true);
        }),
        ("star", "matcher is \"*\"", |v| {
            v["hooks"]["PreToolUse"][0]["matcher"] = json!("*");
        }),
        ("bash", "matcher is \"Bash\"", |v| {
            v["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash");
        }),
        ("older", "matcher is \"Bash|Grep|Read|Agent|Task\"", |v| {
            v["hooks"]["PreToolUse"][0]["matcher"] = json!("Bash|Grep|Read|Agent|Task");
        }),
        ("twice", "installed more than once", |v| {
            let group = v["hooks"]["PreToolUse"][0].clone();
            v["hooks"]["PreToolUse"].as_array_mut().unwrap().push(group);
        }),
    ];
    for (name, expect, change) in cases {
        let c = dir.join(name);
        copy_claude(&claude, &c);
        edit(&c.join("settings.json"), change);
        let (passed, said) = doctor(&repo, &home, &c);
        assert!(!passed, "{name}: {said}");
        assert!(said.contains(expect), "{name}: no {expect:?} in {said}");
        let said = ok(beacon(&repo, &home, &c, &["init", "--yes"]));
        assert!(said.contains("update hooks.PreToolUse"), "{name}: {said}");
        let (passed, said) = doctor(&repo, &home, &c);
        assert!(passed, "{name}: {said}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An install into a folder with no settings, then an uninstall, leaves no empty containers,
/// and the backups hold no Beacon entries (third audit H17).
#[test]
fn install_then_uninstall_in_an_empty_folder_leaves_nothing() {
    let dir = folder("empty-round");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes"],
    ));
    for file in ["settings.json", ".claude.json"] {
        assert_eq!(read_json(&claude.join(file)), json!({}), "{file}");
        let backup = claude.join(format!("{file}.beacon-backup"));
        assert_eq!(read_json(&backup), json!({}), "{file}");
    }
    // Again: still nothing left.
    ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes"],
    ));
    for file in ["settings.json", ".claude.json"] {
        assert_eq!(read_json(&claude.join(file)), json!({}), "{file}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

// --- Beacon's section in CLAUDE.md (decision 0042) ---

/// The marked block as `init` writes it, with `nl` line endings and no final line ending.
fn block(nl: &str) -> String {
    let mut s = format!("{START}{nl}");
    for line in SECTION.lines() {
        s.push_str(line);
        s.push_str(nl);
    }
    s.push_str(END);
    s
}

fn read_text(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// Runs the install step with `answer` typed at a terminal; returns what it printed.
fn section(file: &Path, mode: Mode, answer: &str) -> String {
    let mut out = Vec::new();
    claude_md::install(file, mode, &mut answer.as_bytes(), true, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

/// Runs the uninstall step with `answer` typed at a terminal; returns what it printed.
fn unsection(file: &Path, yes: bool, answer: &str) -> String {
    let mut out = Vec::new();
    claude_md::uninstall(file, yes, &mut answer.as_bytes(), true, &mut out).unwrap();
    String::from_utf8(out).unwrap()
}

const MINE: &str = "# My rules\n\nUse tabs.\n";

/// A copy of the section written by hand, without markers, with a fenced `#` line inside.
const HAND: &str = "# Finding and opening code: use Beacon\n\n- **Find with `locate`**.\n\n```sh\n# a comment, not a heading\ngrep x\n```\n";

#[test]
fn the_claude_md_question_defaults_to_no_and_y_appends() {
    let dir = folder("md-ask");
    let file = dir.join("claude").join("CLAUDE.md");
    // The block's line count, markers included.
    let n = SECTION.lines().count() + 2;
    // No file: Enter, `n`, anything else and no answer at all write nothing.
    for answer in ["\n", "n\n", "sure\n", ""] {
        let said = section(&file, Mode::Ask, answer);
        assert!(said.contains(SECTION), "{said}");
        assert!(said.contains(START) && said.contains(END), "{said}");
        assert!(said.contains("What changes"), "{said}");
        assert!(said.contains("What you gain"), "{said}");
        assert!(
            said.contains(&format!(
                "the file is created with one section of {n} lines"
            )),
            "{said}"
        );
        assert!(said.contains("There is no other content."), "{said}");
        assert!(
            said.contains(&format!(
                "May Beacon add this section to {}? [y/N]",
                file.display()
            )),
            "{said}"
        );
        assert!(said.contains("beacon init --claude-md"), "{said}");
        assert!(!file.exists(), "{answer:?}");
    }
    // `y` creates the file (and its folder) with the block only.
    let said = section(&file, Mode::Ask, "y\n");
    assert!(
        said.contains(&format!("created {}", file.display())),
        "{said}"
    );
    assert_eq!(read_text(&file), format!("{}\n", block("\n")));
    // In an existing file: appended after one blank line, the rest kept.
    std::fs::write(&file, MINE).unwrap();
    let said = section(&file, Mode::Ask, "yes\n");
    assert!(
        said.contains(&format!(
            "one section of {n} lines is added at the end of the file"
        )),
        "{said}"
    );
    assert!(
        said.contains("Nothing else in the file is touched."),
        "{said}"
    );
    assert!(said.contains("appended Beacon's section"), "{said}");
    assert_eq!(read_text(&file), format!("{MINE}\n{}\n", block("\n")));
    // A file without a final line ending gets one, then the blank line.
    std::fs::write(&file, "# My rules").unwrap();
    section(&file, Mode::Ask, "Y\n");
    assert_eq!(read_text(&file), format!("# My rules\n\n{}\n", block("\n")));
    // Without a terminal nothing is read or written.
    std::fs::write(&file, MINE).unwrap();
    let mut out = Vec::new();
    claude_md::install(&file, Mode::Ask, &mut "y\n".as_bytes(), false, &mut out).unwrap();
    assert_eq!(read_text(&file), MINE);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_claude_md_section_is_updated_between_its_markers_or_left_unchanged() {
    let dir = folder("md-update");
    let file = dir.join("CLAUDE.md");
    let before = "# Mine\n\nA.\n\n";
    let after = "\n\n# After\n\nB.\n";
    let old = format!("{START}\n# Finding and opening code: use Beacon\n\nAn older text.\n{END}");
    let text = format!("{before}{old}{after}");
    std::fs::write(&file, &text).unwrap();
    // Asked, and No: nothing changes; the summary names the lines that differ.
    let said = section(&file, Mode::Ask, "\n");
    assert!(said.contains("  - An older text."), "{said}");
    assert!(said.contains("  + - **Find with `locate`**"), "{said}");
    assert!(
        said.contains(&format!(
            "May Beacon update its section in {}? [y/N]",
            file.display()
        )),
        "{said}"
    );
    assert_eq!(read_text(&file), text);
    // `y`: replaced between the markers, the rest byte for byte.
    let said = section(&file, Mode::Ask, "y\n");
    assert!(said.contains("updated Beacon's section"), "{said}");
    assert_eq!(read_text(&file), format!("{before}{}{after}", block("\n")));
    // Again: unchanged, nothing asked, nothing written.
    let bytes = std::fs::read(&file).unwrap();
    let said = section(&file, Mode::Ask, "");
    assert!(said.contains("is current; unchanged"), "{said}");
    assert!(!said.contains("[y/N]"), "{said}");
    assert_eq!(std::fs::read(&file).unwrap(), bytes);
    // `--claude-md` updates without the question.
    std::fs::write(&file, &text).unwrap();
    let said = section(&file, Mode::Write, "");
    assert!(!said.contains("[y/N]"), "{said}");
    assert!(said.contains("updated Beacon's section"), "{said}");
    assert_eq!(read_text(&file), format!("{before}{}{after}", block("\n")));
    // A start marker without an end marker is reported and left alone.
    let broken = format!("{before}{START}\nhalf\n");
    std::fs::write(&file, &broken).unwrap();
    let mut out = Vec::new();
    let r = claude_md::install(&file, Mode::Write, &mut "".as_bytes(), true, &mut out);
    assert!(r.is_err());
    assert!(String::from_utf8(out).unwrap().contains("PROBLEM"));
    assert_eq!(read_text(&file), broken);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_hand_written_copy_is_replaced_only_on_consent() {
    let dir = folder("md-hand");
    let file = dir.join("CLAUDE.md");
    let before = "# Mine\n\nA.\n\n";
    let after = "\n# After\n\nB.\n";
    let text = format!("{before}{HAND}{after}");
    let replaced = format!("{before}{}\n{after}", block("\n"));
    std::fs::write(&file, &text).unwrap();
    // No: nothing written, and no second copy appended.
    let said = section(&file, Mode::Ask, "\n");
    assert!(said.contains("What changes: lines 5-12"), "{said}");
    assert!(said.contains(SECTION), "{said}");
    assert!(
        said.contains(&format!(
            "May Beacon replace lines 5-12 of {} with this section? [y/N]",
            file.display()
        )),
        "{said}"
    );
    assert_eq!(read_text(&file), text);
    // `y`: the copy (up to the next heading, past the fenced `#` line) becomes the block.
    let said = section(&file, Mode::Ask, "y\n");
    assert!(said.contains("replaced the hand-written section"), "{said}");
    assert_eq!(read_text(&file), replaced);
    // `--claude-md`: replaced without the question, and said so.
    std::fs::write(&file, &text).unwrap();
    let said = section(&file, Mode::Write, "");
    assert!(!said.contains("[y/N]"), "{said}");
    assert!(
        said.contains(&format!(
            "replaced the hand-written section (lines 5-12) of {} with Beacon's marked section",
            file.display()
        )),
        "{said}"
    );
    assert_eq!(read_text(&file), replaced);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn uninstall_removes_only_the_marked_block() {
    let dir = folder("md-uninstall");
    let file = dir.join("CLAUDE.md");
    // Appended, then removed on Enter (the default is Yes): the file is back byte for byte.
    std::fs::write(&file, MINE).unwrap();
    section(&file, Mode::Write, "");
    let said = unsection(&file, false, "\n");
    assert!(
        said.contains(&format!(
            "Remove Beacon's section from {}? [Y/n]",
            file.display()
        )),
        "{said}"
    );
    assert!(said.contains("removed Beacon's section"), "{said}");
    assert_eq!(read_text(&file), MINE);
    // In the middle, with a hand-written copy after it: `n` keeps it, `--yes` removes only the
    // block's lines.
    let text = format!("# Mine\n\n{}\n\n{HAND}", block("\n"));
    std::fs::write(&file, &text).unwrap();
    unsection(&file, false, "n\n");
    assert_eq!(read_text(&file), text);
    let said = unsection(&file, true, "");
    assert!(!said.contains("[Y/n]"), "{said}");
    assert_eq!(read_text(&file), format!("# Mine\n\n\n{HAND}"));
    // The hand-written copy is never removed.
    let said = unsection(&file, true, "");
    assert!(said.contains("no Beacon section"), "{said}");
    assert!(said.contains("left alone"), "{said}");
    assert_eq!(read_text(&file), format!("# Mine\n\n\n{HAND}"));
    // Without a terminal and without --yes nothing is removed.
    std::fs::write(&file, &text).unwrap();
    let mut out = Vec::new();
    claude_md::uninstall(&file, false, &mut "y\n".as_bytes(), false, &mut out).unwrap();
    assert_eq!(read_text(&file), text);
    // A file that held only the block is left empty; a missing file stays missing.
    std::fs::remove_file(&file).unwrap();
    section(&file, Mode::Write, "");
    unsection(&file, true, "");
    assert_eq!(read_text(&file), "");
    std::fs::remove_file(&file).unwrap();
    unsection(&file, true, "");
    assert!(!file.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_claude_md_section_keeps_the_files_line_endings() {
    let dir = folder("md-crlf");
    let file = dir.join("CLAUDE.md");
    let mine = "# My rules\r\n\r\nUse tabs.\r\n";
    std::fs::write(&file, mine).unwrap();
    section(&file, Mode::Write, "");
    assert_eq!(read_text(&file), format!("{mine}\r\n{}\r\n", block("\r\n")));
    // An update between CRLF markers keeps CRLF.
    let old =
        format!("{mine}\r\n{START}\r\n# Finding and opening code: use Beacon\r\nOld.\r\n{END}\r\n");
    std::fs::write(&file, &old).unwrap();
    let said = section(&file, Mode::Write, "");
    assert!(said.contains("updated Beacon's section"), "{said}");
    assert_eq!(read_text(&file), format!("{mine}\r\n{}\r\n", block("\r\n")));
    // Current in CRLF is current.
    let said = section(&file, Mode::Ask, "");
    assert!(said.contains("unchanged"), "{said}");
    assert_eq!(
        claude_md::state(&read_text(&file)).unwrap(),
        claude_md::State::Current
    );
    unsection(&file, true, "");
    assert_eq!(read_text(&file), mine);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn init_writes_claude_md_only_with_its_flag_and_doctor_reports_it() {
    let dir = folder("md-init");
    let home = dir.join("home");
    let repo = repo_at(&dir, "a", &[("src/a.ts", "export const a = 1;\n")]);
    let _guard = Guard(home.clone());
    let claude = dir.join("claude");
    let file = claude.join("CLAUDE.md");
    // `--yes` installs the settings and shows the section, but does not write it.
    let said = ok(beacon(&repo, &home, &claude, &["init", "--yes"]));
    assert!(said.contains(SECTION), "{said}");
    assert!(said.contains("beacon init --claude-md"), "{said}");
    assert!(claude.join("settings.json").is_file());
    assert!(!file.exists());
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(passed, "{said}");
    assert!(
        said.contains(&format!("note: no Beacon section in {}", file.display())),
        "{said}"
    );
    // `--no-claude-md` skips the question; `--no-install` skips it too.
    for args in [
        &["init", "--yes", "--no-claude-md"][..],
        &["init", "--no-install"],
    ] {
        let said = ok(beacon(&repo, &home, &claude, args));
        assert!(!said.contains(SECTION), "{said}");
        assert!(!file.exists());
    }
    // `--claude-md` writes it without a question (the settings question still goes unanswered).
    let said = ok(beacon(&repo, &home, &claude, &["init", "--claude-md"]));
    assert!(
        said.contains(&format!("created {}", file.display())),
        "{said}"
    );
    assert_eq!(read_text(&file), format!("{}\n", block("\n")));
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(passed, "{said}");
    assert!(
        said.contains(&format!(
            "ok  Beacon's section in {} is current",
            file.display()
        )),
        "{said}"
    );
    // An older text: still not a problem, and doctor says how to update it.
    let older = read_text(&file).replace("Do not give up on Beacon for that.", "Older.");
    std::fs::write(&file, &older).unwrap();
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(passed, "{said}");
    assert!(
        said.contains("is older than this build's text: run beacon init to update it"),
        "{said}"
    );
    // A hand-written copy: doctor says init offers to replace it.
    std::fs::write(&file, HAND).unwrap();
    let (passed, said) = doctor(&repo, &home, &claude);
    assert!(passed, "{said}");
    assert!(said.contains("without Beacon's markers"), "{said}");
    // Uninstall: `--no-claude-md` leaves the section, `--yes` removes it.
    std::fs::write(&file, &older).unwrap();
    ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes", "--no-claude-md"],
    ));
    assert_eq!(read_text(&file), older);
    let said = ok(beacon(
        &repo,
        &home,
        &claude,
        &["init", "--uninstall", "--yes"],
    ));
    assert!(said.contains("removed Beacon's section"), "{said}");
    assert_eq!(read_text(&file), "");
    let _ = std::fs::remove_dir_all(&dir);
}
