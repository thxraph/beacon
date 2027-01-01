//! Beacon's entries in Claude Code's user settings: the `beacon` MCP server in `.claude.json` and
//! the hooks in `settings.json`. Finds the files, plans and applies an install or an
//! uninstall that keeps everything else, and recognises Beacon's entries for `doctor`.
//! See docs/architecture.md#init-and-doctor.

use anyhow::{Result, anyhow, bail};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};

/// The `SessionStart` sources the handoff hook runs for; `resume` and `fork` already hold it.
pub const SESSION_MATCHER: &str = "startup|clear|compact";
/// The tools `beacon hook post-tool` records (src/hook.rs).
pub const TOOL_MATCHER: &str = "Read|Grep|Glob|Edit|Write|Bash|PowerShell";
/// The tools whose failed calls it records (decision 0085): the shell tools only, since a failed
/// edit is no edit.
pub const SHELL_MATCHER: &str = "Bash|PowerShell";
/// The event of that entry. Only `init` writes it.
pub const FAILURE_EVENT: &str = "PostToolUseFailure";
/// Before this release, a hook event Claude Code did not know made it ignore the whole settings
/// file.
const CLAUDE_CODE_NEEDED: &str = "Claude Code 2.1.101 or newer";
/// The tools `beacon hook pre-tool` may add to, and Beacon's own, whose callers' folders it
/// tells the daemon (src/hook.rs, decision 0044). A regular expression, since `.*` is needed for
/// a server's tools; anchored, since Claude Code tests it unanchored (`Task` would match
/// `TaskCreate`).
pub const PRE_MATCHER: &str = "^(Bash|PowerShell|Grep|Read|Agent|Task|mcp__beacon__.*)$";
/// Seconds Claude Code waits for the pre-tool hook; the hook itself gives up after 150 ms.
pub const PRE_TIMEOUT: u64 = 5;
/// Seconds Claude Code waits for the stop hook; the hook itself gives up after 3 s (decision
/// 0084).
pub const STOP_TIMEOUT: u64 = 5;
/// The tool a subagent hands its report back with; the stop hook's `PreToolUse` group matches
/// it alone (letters only: an exact match).
pub const HANDBACK: &str = "SubagentHandback";

pub const SESSION_ARGS: [&str; 2] = ["hook", "session-start"];
pub const POST_ARGS: [&str; 2] = ["hook", "post-tool"];
pub const PRE_ARGS: [&str; 2] = ["hook", "pre-tool"];
/// What the stop hook's entries ran before audit 53; `init` rewrites them and uninstall removes
/// them. The stop hook now runs with `POST_ARGS`, which every older build accepts and, for a
/// stop input, ignores (decision 0084), so going back to one never fails a stop.
pub const OLD_STOP_ARGS: [&str; 2] = ["hook", "stop"];
pub const MCP_ARGS: [&str; 2] = ["serve", "--mcp"];

/// The Claude Code configuration folder and the two files Beacon edits.
#[derive(Debug, Clone)]
pub struct Paths {
    pub dir: PathBuf,
    /// Holds user-scope MCP servers under `mcpServers`.
    pub mcp: PathBuf,
    /// Holds user hooks under `hooks`.
    pub settings: PathBuf,
}

/// `claude_dir` if given, else `CLAUDE_CONFIG_DIR`, both holding both files; else `~/.claude`
/// with the MCP file at `~/.claude.json`, as Claude Code lays them out by default.
pub fn paths(claude_dir: Option<&Path>) -> Result<Paths> {
    let given = claude_dir.map(Path::to_path_buf).or_else(|| {
        std::env::var_os("CLAUDE_CONFIG_DIR")
            .filter(|d| !d.is_empty())
            .map(PathBuf::from)
    });
    Ok(match given {
        Some(dir) => Paths {
            mcp: dir.join(".claude.json"),
            settings: dir.join("settings.json"),
            dir,
        },
        None => {
            let home = dirs::home_dir().ok_or_else(|| anyhow!("cannot find the home folder"))?;
            let dir = home.join(".claude");
            Paths {
                mcp: home.join(".claude.json"),
                settings: dir.join("settings.json"),
                dir,
            }
        }
    })
}

/// The MCP server entry for `exe`.
pub fn mcp_entry(exe: &str) -> Value {
    json!({"type": "stdio", "command": exe, "args": MCP_ARGS})
}

/// The `SessionStart` matcher group for `exe`.
pub fn session_group(exe: &str) -> Value {
    json!({"matcher": SESSION_MATCHER, "hooks": [
        {"type": "command", "command": exe, "args": SESSION_ARGS}
    ]})
}

/// The `PostToolUse` matcher group for `exe`, run in the background.
pub fn post_group(exe: &str) -> Value {
    json!({"matcher": TOOL_MATCHER, "hooks": [
        {"type": "command", "command": exe, "args": POST_ARGS, "async": true}
    ]})
}

/// The `PostToolUseFailure` matcher group for `exe`, run in the background: Claude Code runs
/// `PostToolUse` only after a call that succeeded (decision 0085).
pub fn failure_group(exe: &str) -> Value {
    json!({"matcher": SHELL_MATCHER, "hooks": [
        {"type": "command", "command": exe, "args": POST_ARGS, "async": true}
    ]})
}

/// The `PreToolUse` matcher group for `exe`, with a short timeout.
pub fn pre_group(exe: &str) -> Value {
    json!({"matcher": PRE_MATCHER, "hooks": [
        {"type": "command", "command": exe, "args": PRE_ARGS, "timeout": PRE_TIMEOUT}
    ]})
}

/// The `Stop` or `SubagentStop` matcher group for `exe`, with a short timeout: no matcher, so
/// it runs for every stop and every agent type (decision 0084).
pub fn stop_group(exe: &str) -> Value {
    json!({"hooks": [
        {"type": "command", "command": exe, "args": POST_ARGS, "timeout": STOP_TIMEOUT}
    ]})
}

/// The stop hook's `PreToolUse` group for `exe`: a subagent's `SubagentHandback`, checked before
/// its report goes (decision 0084, audit 53 H1).
pub fn handback_group(exe: &str) -> Value {
    json!({"matcher": HANDBACK, "hooks": [
        {"type": "command", "command": exe, "args": POST_ARGS, "timeout": STOP_TIMEOUT}
    ]})
}

/// Beacon's hook events with their arguments: one entry each, told apart by both.
pub const HOOKS: [(&str, [&str; 2]); 7] = [
    ("SessionStart", SESSION_ARGS),
    ("PostToolUse", POST_ARGS),
    ("PreToolUse", PRE_ARGS),
    ("Stop", POST_ARGS),
    ("SubagentStop", POST_ARGS),
    ("PreToolUse", POST_ARGS),
    (FAILURE_EVENT, POST_ARGS),
];

/// The entries of decision 0084 (the stop hook): what `beacon upgrade` adds to an install made
/// before them.
const STOP_HOOKS: [usize; 3] = [3, 4, 5];

/// Beacon's hook events with their arguments and the matcher group `init` writes for `exe`, in
/// the order of `HOOKS`.
fn groups(exe: &str) -> [(&'static str, [&'static str; 2], Value); 7] {
    [
        ("SessionStart", SESSION_ARGS, session_group(exe)),
        ("PostToolUse", POST_ARGS, post_group(exe)),
        ("PreToolUse", PRE_ARGS, pre_group(exe)),
        ("Stop", POST_ARGS, stop_group(exe)),
        ("SubagentStop", POST_ARGS, stop_group(exe)),
        ("PreToolUse", POST_ARGS, handback_group(exe)),
        (FAILURE_EVENT, POST_ARGS, failure_group(exe)),
    ]
}

/// The arguments an older entry of `event` ran Beacon with, which `init` replaces and uninstall
/// removes.
fn old_args(event: &str) -> Option<[&'static str; 2]> {
    matches!(event, "Stop" | "SubagentStop").then_some(OLD_STOP_ARGS)
}

/// Every Beacon handler of `event` with `args`, and with its older arguments.
fn found_hooks<'a>(doc: &'a Doc, event: &str, args: &[&str]) -> Vec<(&'a Value, &'a Value)> {
    let mut found = beacon_hooks(doc, event, args);
    if let Some(old) = old_args(event) {
        found.extend(beacon_hooks(doc, event, &old));
    }
    found
}

/// One settings file as read: its JSON object and how it was laid out.
pub struct Doc {
    pub path: PathBuf,
    /// The bytes on disk, `None` when the file does not exist.
    pub original: Option<Vec<u8>>,
    pub value: Map<String, Value>,
    indent: String,
    newline: bool,
}

impl Doc {
    /// Reads the file; a missing file is an empty object, a file that is not a JSON object is
    /// an error.
    pub fn load(path: &Path) -> Result<Doc> {
        let original = match std::fs::read(path) {
            Ok(b) => Some(b),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => bail!("cannot read it: {e}"),
        };
        let (value, indent, newline) = match &original {
            None => (Map::new(), "  ".to_string(), true),
            Some(bytes) => {
                let text = String::from_utf8_lossy(bytes);
                let v: Value = serde_json::from_slice(bytes)
                    .map_err(|e| anyhow!("not valid JSON ({e}); left alone"))?;
                let Value::Object(map) = v else {
                    bail!("not a JSON object; left alone");
                };
                (map, indent_of(&text), text.ends_with('\n'))
            }
        };
        Ok(Doc {
            path: path.to_path_buf(),
            original,
            value,
            indent,
            newline,
        })
    }

    /// The object as the file's new bytes, indented like the original.
    pub fn render(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(self.indent.as_bytes());
        let mut ser = serde_json::Serializer::with_formatter(&mut out, fmt);
        serde::Serialize::serialize(&self.value, &mut ser)?;
        if self.newline {
            out.push(b'\n');
        }
        Ok(out)
    }

    /// Writes the object, first copying the original to `<file>.beacon-backup` unless that
    /// backup exists; for a file that did not exist the backup is `{}`, so an uninstall knows
    /// which containers Beacon created. Refuses when the file's bytes are no longer the ones loaded. Writes a
    /// temp file beside the real file (through a symlink) with its permissions, then renames
    /// it over, so a kill never leaves a truncated file.
    pub fn save(&self) -> Result<()> {
        let target = unchanged_target(&self.path, self.original.as_deref())?;
        if let Some(dir) = target.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let backup = backup_path(&self.path);
        if !backup.exists() {
            match self.original {
                // `copy` keeps the file's permissions: it can hold other servers' secrets.
                Some(_) => drop(std::fs::copy(&target, &backup)?),
                None => std::fs::write(&backup, "{}\n")?,
            }
        }
        replace(&target, &self.render()?)
    }

    /// The backup's object, if there is a backup that parses.
    fn backup(&self) -> Option<Map<String, Value>> {
        let bytes = std::fs::read(backup_path(&self.path)).ok()?;
        match serde_json::from_slice(&bytes).ok()? {
            Value::Object(m) => Some(m),
            _ => None,
        }
    }
}

/// The file a write to `path` goes to (through a symlink, the file it points at), after checking
/// that it still holds `original` (`None`: it did not exist).
pub fn unchanged_target(path: &Path, original: Option<&[u8]>) -> Result<PathBuf> {
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink());
    let target = if is_link {
        std::fs::canonicalize(path)?
    } else {
        path.to_path_buf()
    };
    let now = match std::fs::read(&target) {
        Ok(b) => Some(b),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => bail!("cannot read it again: {e}"),
    };
    if now.as_deref() != original {
        bail!("it changed since Beacon read it; nothing written, run the command again");
    }
    Ok(target)
}

/// Writes `bytes` to a temp file beside `target` with `target`'s permissions, then renames it
/// over `target`, so a kill never leaves a truncated file. Creates the folder if needed.
pub fn replace(target: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(dir) = target.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp = target.as_os_str().to_owned();
    tmp.push(format!(".beacon-{}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let written = std::fs::write(&tmp, bytes)
        .and_then(|()| match std::fs::metadata(target) {
            Ok(m) => std::fs::set_permissions(&tmp, m.permissions()),
            Err(_) => Ok(()),
        })
        .and_then(|()| std::fs::rename(&tmp, target));
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.into());
    }
    Ok(())
}

pub fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".beacon-backup");
    PathBuf::from(name)
}

/// The leading whitespace of the first indented line, or two spaces.
fn indent_of(text: &str) -> String {
    text.lines()
        .map(|l| &l[..l.len() - l.trim_start().len()])
        .find(|w| !w.is_empty())
        .unwrap_or("  ")
        .to_string()
}

/// Whether a hook handler or MCP entry runs a `beacon` executable with exactly `args`, in exec
/// form (`command` plus `args`) or shell form (one command string).
pub fn runs_beacon(entry: &Value, args: &[&str]) -> bool {
    let Some((exe, words)) = program(entry) else {
        return false;
    };
    is_beacon_program(&exe) && words.iter().map(String::as_str).eq(args.iter().copied())
}

/// Whether a program path names Beacon: its file name is `beacon` or `beacon.exe`, in any case.
pub fn is_beacon_program(exe: &str) -> bool {
    let name = exe.rsplit(['/', '\\']).next().unwrap_or_default();
    let name = name.to_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == "beacon"
}

/// The executable a hook handler or MCP entry runs and its arguments, in exec form (`command`
/// plus `args`) or shell form (one command string).
pub fn program(entry: &Value) -> Option<(String, Vec<String>)> {
    let command = entry["command"].as_str()?;
    Some(match entry["args"].as_array() {
        Some(a) => (
            command.to_string(),
            a.iter()
                .map(|w| w.as_str().unwrap_or_default().to_string())
                .collect(),
        ),
        None => split_shell(command),
    })
}

/// The executable a shell-form command runs (quoted or not) and its other words.
fn split_shell(command: &str) -> (String, Vec<String>) {
    let command = command.trim();
    let (exe, rest) = match command.strip_prefix(['"', '\'']) {
        Some(inner) => {
            let quote = command.as_bytes()[0] as char;
            inner.split_once(quote).unwrap_or((inner, ""))
        }
        None => command
            .split_once(char::is_whitespace)
            .unwrap_or((command, "")),
    };
    (
        exe.to_string(),
        rest.split_whitespace().map(str::to_string).collect(),
    )
}

/// The `beacon` MCP entry, if any.
pub fn mcp_server(doc: &Doc) -> Option<&Value> {
    doc.value.get("mcpServers")?.get("beacon")
}

/// Every handler under `hooks.<event>` that runs Beacon with `args`, with its matcher group.
pub fn beacon_hooks<'a>(doc: &'a Doc, event: &str, args: &[&str]) -> Vec<(&'a Value, &'a Value)> {
    let mut out = Vec::new();
    let Some(groups) = doc.value.get("hooks").and_then(|h| h[event].as_array()) else {
        return out;
    };
    for g in groups {
        for h in g["hooks"].as_array().into_iter().flatten() {
            if runs_beacon(h, args) {
                out.push((g, h));
            }
        }
    }
    out
}

/// A child object of `map`, created when missing; an error when it is something else.
fn object<'a>(map: &'a mut Map<String, Value>, key: &str) -> Result<&'a mut Map<String, Value>> {
    map.entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| anyhow!("`{key}` is not an object; left alone"))
}

pub fn describe(entry: &Value) -> String {
    let mut s = entry["command"].as_str().unwrap_or_default().to_string();
    for a in entry["args"].as_array().into_iter().flatten() {
        s.push(' ');
        s.push_str(a.as_str().unwrap_or_default());
    }
    s
}

/// Adds or updates the `beacon` MCP server; returns what changed, empty when nothing did.
pub fn install_mcp(doc: &mut Doc, exe: &str) -> Result<Vec<String>> {
    if doc.value.get("mcpServers").is_some_and(|v| !v.is_object()) {
        bail!("`mcpServers` is not an object; left alone");
    }
    let want = mcp_entry(exe);
    let servers = object(&mut doc.value, "mcpServers")?;
    let line = match servers.get("beacon") {
        Some(old) if *old == want => return Ok(Vec::new()),
        Some(old) if !runs_beacon(old, &MCP_ARGS) => bail!(
            "`mcpServers.beacon` runs `{}`, not Beacon; left alone, so Beacon's MCP server was not installed. Rename or remove that entry, then run beacon init again",
            describe(old)
        ),
        Some(old) => format!(
            "update mcpServers.beacon: {} -> {}",
            describe(old),
            describe(&want)
        ),
        None => format!("add mcpServers.beacon = {want}"),
    };
    servers.insert("beacon".to_string(), want);
    Ok(vec![line])
}

/// Adds or updates Beacon's hooks; returns what changed, empty when nothing did.
pub fn install_hooks(doc: &mut Doc, exe: &str) -> Result<Vec<String>> {
    check_hooks(doc)?;
    let mut lines = Vec::new();
    for (event, args, want) in groups(exe) {
        let found = found_hooks(doc, event, &args);
        if let [(group, _)] = found.as_slice()
            && **group == want
        {
            continue;
        }
        let old: Vec<String> = found.iter().map(|(_, h)| describe(h)).collect();
        // Only the group's other fields differ (a matcher, a timeout): say which (audit 7 K4).
        // Beacon's handler shares its group with others: it moves to a group of its own
        // (second look KK1).
        let fields = match found.as_slice() {
            [(group, h)] => {
                let mut fields = changed_fields(group, h, &want);
                let others = group["hooks"].as_array().map_or(0, |a| a.len() - 1);
                if others > 0 {
                    fields.push(format!(
                        "move {} out of a group shared with {others} other handler{}",
                        describe(h),
                        if others == 1 { "" } else { "s" }
                    ));
                }
                fields
            }
            _ => Vec::new(),
        };
        let hooks = object(&mut doc.value, "hooks")?;
        let groups = hooks
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .expect("checked");
        let at = remove_handlers(groups, &args);
        let older = old_args(event).and_then(|old| remove_handlers(groups, &old));
        let pos = at
            .min(older)
            .or(at)
            .or(older)
            .unwrap_or(groups.len())
            .min(groups.len());
        let line = match old.as_slice() {
            [] => format!("add hooks.{event}: {want}"),
            _ if old.join(", ") == describe(&want["hooks"][0]) && !fields.is_empty() => {
                format!("update hooks.{event}: {}", fields.join(", "))
            }
            _ => {
                let mut line = format!(
                    "update hooks.{event}: {} -> {}",
                    old.join(", "),
                    describe(&want["hooks"][0])
                );
                if !fields.is_empty() {
                    line = format!("{line}; {}", fields.join(", "));
                }
                line
            }
        };
        groups.insert(pos, want);
        lines.push(match event == FAILURE_EVENT {
            true => format!("{line} (needs {CLAUDE_CODE_NEEDED})"),
            false => line,
        });
    }
    Ok(lines)
}

/// The fields of a matcher group and of its one handler that differ from the group `want`, as
/// `name: old -> new` (`(none)` for a missing one); the handler's command and arguments are
/// left out.
fn changed_fields(group: &Value, handler: &Value, want: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let show = |v: Option<&Value>| v.map_or("(none)".to_string(), Value::to_string);
    let mut compare = |old: &Value, new: &Value, skip: &[&str]| {
        let (Some(o), Some(n)) = (old.as_object(), new.as_object()) else {
            return;
        };
        let mut seen = Vec::new();
        for k in o.keys().chain(n.keys()) {
            if skip.contains(&k.as_str()) || seen.contains(&k) || o.get(k) == n.get(k) {
                continue;
            }
            seen.push(k);
            out.push(format!("{k}: {} -> {}", show(o.get(k)), show(n.get(k))));
        }
    };
    compare(group, want, &["hooks"]);
    compare(handler, &want["hooks"][0], &["command", "args"]);
    out
}

/// Whether any of Beacon's hooks is installed.
fn has_hooks(doc: &Doc) -> bool {
    HOOKS
        .iter()
        .any(|(event, args)| !found_hooks(doc, event, args).is_empty())
}

/// What `doctor` and `upgrade` say when Beacon's hooks are installed without the one for failed
/// commands (decision 0085), which only `init` writes.
pub fn failure_hook_note(doc: &Doc) -> Option<String> {
    if !beacon_hooks(doc, FAILURE_EVENT, &POST_ARGS).is_empty() || !has_hooks(doc) {
        return None;
    }
    Some(format!(
        "no {FAILURE_EVENT} hook, so Beacon does not see a command that ends with an error, such \
         as a failing test run; beacon init adds it (needs {CLAUDE_CODE_NEEDED})"
    ))
}

/// For `beacon upgrade` from a build before the stop hook: when any of Beacon's hooks is
/// installed, adds the stop hook's entries (decision 0084) that are not there, as `init` writes
/// them for `exe`, beside any group of the user's; never adds another of Beacon's hooks (one
/// the user removed stays removed) and never changes one that is there. Returns what changed.
pub fn add_stop_hooks(doc: &mut Doc, exe: &str) -> Result<Vec<String>> {
    check_hooks(doc)?;
    if !has_hooks(doc) {
        return Ok(Vec::new());
    }
    let mut lines = Vec::new();
    let all = groups(exe);
    for (event, args, want) in STOP_HOOKS.map(|i| all[i].clone()) {
        if !found_hooks(doc, event, &args).is_empty() {
            continue;
        }
        lines.push(format!("add hooks.{event}: {want}"));
        object(&mut doc.value, "hooks")?
            .entry(event.to_string())
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .expect("checked")
            .push(want);
    }
    Ok(lines)
}

/// Removes Beacon's MCP server; returns what changed.
pub fn uninstall_mcp(doc: &mut Doc) -> Result<Vec<String>> {
    let backup = doc.backup();
    let Some(servers) = doc.value.get_mut("mcpServers") else {
        return Ok(Vec::new());
    };
    let Some(servers) = servers.as_object_mut() else {
        bail!("`mcpServers` is not an object; left alone");
    };
    if !servers
        .get("beacon")
        .is_some_and(|e| runs_beacon(e, &MCP_ARGS))
    {
        return Ok(Vec::new());
    }
    servers.shift_remove("beacon");
    if servers.is_empty() && created(&backup, &["mcpServers"]) {
        doc.value.shift_remove("mcpServers");
    }
    Ok(vec!["remove mcpServers.beacon".to_string()])
}

/// Removes Beacon's hooks; returns what changed.
pub fn uninstall_hooks(doc: &mut Doc) -> Result<Vec<String>> {
    check_hooks(doc)?;
    let backup = doc.backup();
    let mut lines = Vec::new();
    let Some(hooks) = doc.value.get_mut("hooks").and_then(Value::as_object_mut) else {
        return Ok(lines);
    };
    let old = ["Stop", "SubagentStop"].map(|e| (e, OLD_STOP_ARGS));
    for (event, args) in HOOKS.into_iter().chain(old) {
        let Some(groups) = hooks.get_mut(event).and_then(Value::as_array_mut) else {
            continue;
        };
        let before = groups.clone();
        remove_handlers(groups, &args);
        if *groups == before {
            continue;
        }
        lines.push(format!("remove hooks.{event}: {}", args.join(" ")));
        if groups.is_empty() && created(&backup, &["hooks", event]) {
            hooks.shift_remove(event);
        }
    }
    if hooks.is_empty() && !lines.is_empty() && created(&backup, &["hooks"]) {
        doc.value.shift_remove("hooks");
    }
    Ok(lines)
}

/// Whether the backup shows the container at `keys` did not exist before Beacon's first
/// change; without a backup nobody knows, so no.
fn created(backup: &Option<Map<String, Value>>, keys: &[&str]) -> bool {
    let Some(b) = backup else {
        return false;
    };
    let mut v = b.get(keys[0]);
    for k in &keys[1..] {
        v = v.and_then(|v| v.get(k));
    }
    v.is_none()
}

/// `hooks` must be an object of arrays wherever Beacon looks.
fn check_hooks(doc: &Doc) -> Result<()> {
    let Some(hooks) = doc.value.get("hooks") else {
        return Ok(());
    };
    let Some(hooks) = hooks.as_object() else {
        bail!("`hooks` is not an object; left alone");
    };
    for (event, _) in HOOKS {
        match hooks.get(event) {
            Some(Value::Array(groups)) if groups.iter().any(|g| !g.is_object()) => {
                bail!("`hooks.{event}` holds an entry that is not an object; left alone")
            }
            Some(v) if !v.is_array() => bail!("`hooks.{event}` is not an array; left alone"),
            _ => {}
        }
    }
    Ok(())
}

/// Removes every handler running Beacon with `args`, and the groups that held only those;
/// returns the index of the first group removed.
fn remove_handlers(groups: &mut Vec<Value>, args: &[&str]) -> Option<usize> {
    let mut first = None;
    let mut i = 0;
    while i < groups.len() {
        let handlers = groups[i].get_mut("hooks").and_then(Value::as_array_mut);
        let Some(handlers) = handlers else {
            i += 1;
            continue;
        };
        let had = handlers.len();
        handlers.retain(|h| !runs_beacon(h, args));
        if handlers.is_empty() && had > 0 {
            groups.remove(i);
            first.get_or_insert(i);
        } else {
            i += 1;
        }
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognises_beacon_in_both_forms() {
        let exec = json!({"type": "command", "command": "C:\\b\\Beacon.exe", "args": ["hook", "post-tool"]});
        assert!(runs_beacon(&exec, &POST_ARGS));
        assert!(!runs_beacon(&exec, &SESSION_ARGS));
        let shell = json!({"command": "\"/opt/my tools/beacon\" hook session-start"});
        assert!(runs_beacon(&shell, &SESSION_ARGS));
        let foreign = json!({"command": "echo beacon hook session-start"});
        assert!(!runs_beacon(&foreign, &SESSION_ARGS));
        let other = json!({"command": "/usr/bin/beacon-lint", "args": ["hook", "post-tool"]});
        assert!(!runs_beacon(&other, &POST_ARGS));
    }

    #[test]
    fn indent_is_kept() {
        assert_eq!(indent_of("{\n    \"a\": 1\n}\n"), "    ");
        assert_eq!(indent_of("{\n\t\"a\": 1\n}"), "\t");
        assert_eq!(indent_of("{}"), "  ");
    }
}
