//! `beacon serve --mcp`: the stdio MCP server an agent session starts. JSON-RPC 2.0, one
//! message per line, written by hand (decision 0010). Tool calls go to the daemon.

use crate::client::{Client, DaemonError};
use anyhow::Result;
use serde_json::{Value, json};
use std::hash::{BuildHasher, Hasher};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

/// Sent to the agent as the `instructions` of the `initialize` result, without the line of a
/// tool left out ([`instructions`]).
pub const ROUTING_RULE: &str = include_str!("../assets/routing-rule.md");

/// The tools left out where they cannot work (decision 0010), each with the word its one line
/// of the routing rule names it by and why the tool is left out (`beacon doctor`).
const OPTIONAL: [(&str, &str, &str); 2] = [
    ("schema", "`schema`", "no schema source"),
    ("pack", "`pack ", "no module, task pack or contract card"),
];

/// How long `initialize` waits for the daemon's `offers`; without an answer by then every tool
/// is offered.
const OFFERS_WAIT: std::time::Duration = std::time::Duration::from_millis(300);

/// How long `initialize` waits for `offers`: `OFFERS_WAIT`, or for tests that assert the
/// daemon's answer on a busy machine, the milliseconds in `BEACON_TEST_OFFERS_WAIT_MS`.
fn offers_wait() -> std::time::Duration {
    std::env::var("BEACON_TEST_OFFERS_WAIT_MS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .map_or(OFFERS_WAIT, std::time::Duration::from_millis)
}

/// Protocol revisions with the `initialize` handshake, newest first. The tool messages this
/// server uses are the same in all of them.
const VERSIONS: &[&str] = &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Claude Code's limit on one MCP tool answer, in its tokens, unless `MAX_MCP_OUTPUT_TOKENS`
/// sets another; over it the session gets an error instead of the answer.
const OUTPUT_LIMIT: usize = 25_000;

/// Bytes per Claude Code token an answer is sized by, as a fraction: 3 / 2. Two `read`
/// answers of source code, 62,423 and 138,745 characters, were refused at the 25,000 limit, so
/// code ran at 2.5 characters a token or fewer; text dense in digits, punctuation, hex or
/// base64 (lock files, hashes, number columns) runs nearer 1.5. A character is at least a
/// byte, so the bytes bound the characters (decision 0045, seventh audit P1).
const BYTES_PER_TOKEN: (usize, usize) = (3, 2);

/// Claude Code's limit: `MAX_MCP_OUTPUT_TOKENS` when set to a positive number, else
/// [`OUTPUT_LIMIT`], read on each call.
fn output_limit() -> usize {
    std::env::var("MAX_MCP_OUTPUT_TOKENS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(OUTPUT_LIMIT)
}

/// The bytes an answer may take over MCP: the limit at [`BYTES_PER_TOKEN`].
fn answer_room(limit: usize) -> usize {
    limit.saturating_mul(BYTES_PER_TOKEN.0) / BYTES_PER_TOKEN.1
}

/// The largest budget a tool gets over MCP, in Beacon's tokens (bytes / 4), sent with every
/// call as `cap` and applied after the tool's default: nine tenths of the room, leaving the
/// rest to headers and cut notes the tools add past their budget.
fn budget_cap(room: usize) -> usize {
    room / 10 * 9 / 4
}

/// `text` cut at the last whole line that leaves room for a last line saying so, when it is
/// longer than `room` bytes: a last resort, which the cap sent to the daemon should make
/// unreachable. Lines after the cut may count as sent for `read`'s session dedup, so for `read`
/// the note says to pass `again`; no other tool takes it (second look LL2).
fn fit(text: String, room: usize, limit: usize, tool: &str) -> String {
    if text.len() <= room {
        return text;
    }
    let again = if tool == "read" {
        "ask again with again=true, or "
    } else {
        "ask "
    };
    let note = format!(
        "\n… cut here, at {room} bytes, to fit Claude Code's limit of {limit} tokens; the rest was not sent: {again}for less (a line range, a #section, a symbol or a smaller budget)"
    );
    let mut end = room.saturating_sub(note.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let end = text[..end].rfind('\n').unwrap_or(end);
    text[..end].to_string() + &note
}

/// The tool definitions the model sees.
pub fn tools() -> Value {
    json!({"tools": [
        {
            "name": "locate",
            "description": "Find code by name or words: ranked pointers path:lines signature [hash].",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string"},
                    "kind": {"enum": ["code", "tests", "docs"]},
                    "module": {"type": "string"},
                    "budget": {"type": "integer"}
                },
                "required": ["query"]
            }
        },
        {
            "name": "read",
            "description": "Source of several locate pointers per call (targets), or of a path and a symbol.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "Pointer, path, path#symbol or a name defined once"},
                    "targets": {"type": "array", "items": {"type": "string"}},
                    "symbol": {"type": "string"},
                    "budget": {"type": "integer"},
                    "again": {"type": "boolean"}
                }
            }
        },
        {
            "name": "note",
            "description": "Save a decision, a dead end (kept 14 days) or a handoff for this branch.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kind": {"enum": ["decision", "dead-end", "handoff"]},
                    "text": {"type": "string"},
                    "pointers": {"type": "array", "items": {"type": "string"}},
                    "module": {"type": "string"}
                },
                "required": ["kind", "text"]
            }
        },
        {
            "name": "schema",
            "description": "A table's columns, keys, indexes and references.",
            "inputSchema": {
                "type": "object",
                "properties": {"name": {"type": "string"}, "budget": {"type": "integer"}},
                "required": ["name"]
            }
        },
        {
            "name": "impact",
            "description": "Users of a file or symbol, and the tests to run.",
            "inputSchema": {
                "type": "object",
                "properties": {"target": {"type": "string"}, "budget": {"type": "integer"}},
                "required": ["target"]
            }
        },
        {
            "name": "pack",
            "description": "A module's context; card: its public surface; no name: list modules.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "name": {"type": "string"},
                    "card": {"type": "boolean"},
                    "budget": {"type": "integer"}
                }
            }
        },
        {
            "name": "occurrences",
            "description": "Lines holding a text, by file.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "text": {"type": "string"},
                    "regex": {"type": "boolean"},
                    "path": {"type": "string"},
                    "glob": {"type": "string"},
                    "case": {"enum": ["sensitive", "insensitive"]},
                    "mode": {"enum": ["lines", "files", "count"]},
                    "context": {"type": "integer"},
                    "budget": {"description": "Tokens or all"},
                    "again": {"type": "boolean"}
                },
                "required": ["text"]
            }
        }
    ]})
}

/// The `tools/list` result: the definitions, each marked to load up front. Claude Code defers MCP
/// tools behind its tool search by default, and sessions then reached for Grep and Read instead.
/// The mark is protocol metadata, not shown to the model, so the overhead leaves it out. The
/// tools of `left_out` are not listed.
fn listed(left_out: &[&str]) -> Value {
    let mut list = tools();
    if let Some(tools) = list["tools"].as_array_mut() {
        tools.retain(|t| !left_out.iter().any(|name| t["name"] == *name));
    }
    for tool in list["tools"].as_array_mut().into_iter().flatten() {
        tool["_meta"] = json!({"anthropic/alwaysLoad": true});
    }
    list
}

/// The routing rule without the lines of the tools of `left_out`; the whole text, byte for
/// byte, when none is left out.
pub fn instructions(left_out: &[&str]) -> String {
    let words: Vec<&str> = OPTIONAL
        .iter()
        .filter(|(name, _, _)| left_out.contains(name))
        .map(|(_, word, _)| *word)
        .collect();
    ROUTING_RULE
        .split_inclusive('\n')
        .filter(|line| !words.iter().any(|w| line.contains(w)))
        .collect()
}

/// The tools the daemon's `offers` answer says cannot work in the repo; none when it is not
/// such an answer (no answer, a repo not synced yet, a paused one).
pub fn left_out(offers: &Value) -> Vec<&'static str> {
    OPTIONAL
        .iter()
        .filter(|(name, _, _)| offers[*name] == false)
        .map(|(name, _, _)| *name)
        .collect()
}

/// `beacon doctor`'s line: the tools offered, and why each of `left_out` is not.
pub fn offered_line(left_out: &[&str]) -> String {
    let names: Vec<String> = listed(left_out)["tools"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|t| t["name"].as_str().map(String::from))
        .collect();
    let mut line = format!("tools offered in this repo: {}", names.join(", "));
    let why: Vec<String> = OPTIONAL
        .iter()
        .filter(|(name, _, _)| left_out.contains(name))
        .map(|(name, _, why)| format!("{name} ({why})"))
        .collect();
    if !why.is_empty() {
        line += &format!("; left out: {}", why.join(", "));
    }
    line
}

/// Tokens every session pays up front: the tool definitions plus the routing rule.
pub fn overhead_tokens() -> usize {
    crate::budget::tokens(&tools().to_string()) + crate::budget::tokens(ROUTING_RULE)
}

/// The `initialize` result for the client's requested protocol version; without the routing
/// rule when Beacon does not serve the session's repo, and without the lines of the tools of
/// `left_out`.
fn initialize(requested: Option<&str>, served: bool, left_out: &[&str]) -> Value {
    let version = VERSIONS
        .iter()
        .find(|v| Some(**v) == requested)
        .unwrap_or(&VERSIONS[0]);
    let mut out = json!({
        "protocolVersion": version,
        "capabilities": {"tools": {}},
        "serverInfo": {"name": "beacon", "version": env!("CARGO_PKG_VERSION")},
    });
    if served {
        out["instructions"] = json!(instructions(left_out));
    }
    out
}

/// Whether Beacon serves the repo of `cwd` by the repo list, read once at start; a list that
/// cannot be read counts as served, and the daemon reports it. A folder outside git is served
/// only when the daemon could answer from it (decision 0010, fourth audit M6): a served listed
/// repo lies below it, or the hooks already followed `session` (an id Claude Code gave).
fn serves(home: &Path, cwd: &str, session: Option<&str>) -> bool {
    let list = crate::registry::load(home);
    let Ok(c) = crate::git::discover_fast(Path::new(cwd)) else {
        let Ok(list) = list else {
            return true;
        };
        return crate::ops::offers_tools(&list, cwd, || {
            session.is_some_and(|s| {
                crate::state::State::open_read_only(&home.join("state.db"))
                    .ok()
                    .flatten()
                    .is_some_and(|state| crate::hook::followed(&state, s).is_some())
            })
        });
    };
    list.map_or(true, |l| l.serves(&c.common_dir))
}

/// The session id Claude Code gave in `CLAUDE_CODE_SESSION_ID`, if any.
fn given_session_id() -> Option<String> {
    std::env::var("CLAUDE_CODE_SESSION_ID")
        .ok()
        .map(|id| id.trim().to_string())
        .filter(|id| !id.is_empty())
}

/// A session id when Claude Code gave none: 16 hex characters from a randomly keyed hash of
/// the pid and the time.
fn session_id() -> String {
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(std::process::id());
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    format!("{:016x}", h.finish())
}

/// The folder sent to the daemon: Claude Code's `CLAUDE_PROJECT_DIR` if set, else the working
/// folder.
fn cwd() -> Result<String> {
    if let Ok(dir) = std::env::var("CLAUDE_PROJECT_DIR")
        && !dir.trim().is_empty()
    {
        return Ok(dir.trim().to_string());
    }
    Ok(std::env::current_dir()?.to_string_lossy().into_owned())
}

struct Server {
    home: PathBuf,
    cwd: String,
    session: String,
    /// Whether Claude Code gave the session id, so that the hooks' rows can name it.
    given: bool,
    client: Option<Client>,
    /// Whether the session's repo is served; when not, no instructions and no tools.
    served: bool,
    /// The tools that cannot work in the session's repo, asked at `initialize` (`offers`).
    left_out: Vec<&'static str>,
}

/// Serves stdin until it ends.
pub fn serve(home: PathBuf) -> Result<()> {
    // Before an upgrade can replace the executable (see `own_exe`).
    let _ = crate::client::own_exe();
    let cwd = cwd()?;
    let given = given_session_id();
    let mut server = Server {
        served: serves(&home, &cwd, given.as_deref()),
        home,
        cwd,
        session: given.clone().unwrap_or_else(session_id),
        given: given.is_some(),
        client: None,
        left_out: Vec::new(),
    };
    let mut input = std::io::stdin().lock();
    let mut out = std::io::stdout().lock();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if input.read_until(b'\n', &mut buf)? == 0 {
            return Ok(());
        }
        let line = String::from_utf8_lossy(&buf);
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = server.handle_line(&line) {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

impl Server {
    /// The reply to one line, or `None` for a notification.
    fn handle_line(&mut self, line: &str) -> Option<Value> {
        let Ok(msg) = serde_json::from_str::<Value>(line) else {
            return Some(error(Value::Null, -32700, "Parse error"));
        };
        let id = msg.get("id").cloned();
        let Some(method) = msg["method"].as_str() else {
            return Some(error(id.unwrap_or(Value::Null), -32600, "Invalid Request"));
        };
        // Notifications, `notifications/initialized` among them, need nothing back.
        let id = id?;
        let params = &msg["params"];
        let result = match method {
            "initialize" => {
                if self.served {
                    self.left_out = self.offers();
                }
                initialize(
                    params["protocolVersion"].as_str(),
                    self.served,
                    &self.left_out,
                )
            }
            "ping" => json!({}),
            "tools/list" if !self.served => json!({"tools": []}),
            "tools/list" => listed(&self.left_out),
            "tools/call" if !self.served => {
                return Some(error(id, -32602, "Beacon is not serving this repository"));
            }
            "tools/call" => match self.call_tool(params) {
                Ok(r) => r,
                Err(e) => return Some(error(id, -32602, &e)),
            },
            _ => return Some(error(id, -32601, &format!("Method not found: {method}"))),
        };
        Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
    }

    /// A `tools/call` result; `Err` only for an unknown tool or malformed params.
    fn call_tool(&mut self, params: &Value) -> Result<Value, String> {
        let name = params["name"].as_str().unwrap_or_default();
        let args = match &params["arguments"] {
            Value::Null => json!({}),
            a @ Value::Object(_) => a.clone(),
            _ => return Err("arguments must be an object".into()),
        };
        let mut request = match name {
            "locate" => json!({
                "text": args["query"],
                "kind": args["kind"],
                "module": args["module"],
                "budget": args["budget"],
            }),
            "read" => json!({
                "target": args["target"],
                "targets": args["targets"],
                "symbol": args["symbol"],
                "budget": args["budget"],
                "again": args["again"],
            }),
            "note" => json!({
                "kind": args["kind"],
                "text": args["text"],
                "pointers": args["pointers"],
                "module": args["module"],
            }),
            "schema" => json!({"name": args["name"], "budget": args["budget"]}),
            "impact" => json!({"target": args["target"], "budget": args["budget"]}),
            "pack" => json!({
                "name": args["name"],
                "card": args["card"],
                "budget": args["budget"],
            }),
            "occurrences" => json!({
                "text": args["text"],
                "regex": args["regex"],
                "path": args["path"],
                "glob": args["glob"],
                "case": args["case"],
                "mode": args["mode"],
                "context": args["context"],
                "budget": args["budget"],
                "again": args["again"],
            }),
            _ => return Err(format!("Unknown tool: {name}")),
        };
        // The call's tool-use id and its arguments as the agent sent them, which the pre-tool
        // hook saw with the caller's folder (decision 0044). Claude Code puts the id in `_meta`
        // (undocumented); without it only a session id Claude Code gave can match the hook's.
        let id = params["_meta"][crate::caller::TOOL_USE_ID].as_str();
        if id.is_some() || self.given {
            request["call"] = json!({"id": id, "input": args});
        }
        // Within Claude Code's limit for an answer (decision 0045): each tool holds its budget
        // to `cap` and cuts itself; the CLI keeps its budgets.
        let limit = output_limit();
        let room = answer_room(limit);
        let cap = budget_cap(room);
        request["cap"] = json!(cap);
        // A budget asked for over the cap is lowered by the tool; the answer says so.
        let lowered = match request["budget"].as_u64() {
            Some(asked) if asked > cap as u64 => format!(
                "budget {asked} lowered to {cap}, the most an answer over MCP gets within Claude Code's limit of {limit} tokens\n"
            ),
            _ => String::new(),
        };
        let result = match self.forward(name, request) {
            Ok(text) => {
                let text = fit(lowered + &text, room, limit, name);
                json!({"content": [{"type": "text", "text": text}]})
            }
            Err(e) => json!({
                "content": [{"type": "text", "text": fit(format!("{e:#}"), room, limit, name)}],
                "isError": true
            }),
        };
        Ok(result)
    }

    /// The tools the daemon says cannot work in the session's repo (its `offers`, decision
    /// 0010), asked only of a daemon already running and waited for at most `offers_wait`;
    /// none, so every tool is offered, without an answer by then. The request is left to a
    /// thread that ends with its answer or the process.
    fn offers(&self) -> Vec<&'static str> {
        let home = self.home.clone();
        let mut params = json!({"cwd": self.cwd, "session": self.session});
        if !self.given {
            params["follow"] = json!(false);
        }
        let (done, wait) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let answer = Client::connect_existing(&home)
                .ok()
                .flatten()
                .and_then(|mut c| c.call("offers", params).ok());
            let _ = done.send(answer);
        });
        match wait.recv_timeout(offers_wait()) {
            Ok(Some(answer)) => left_out(&answer),
            _ => Vec::new(),
        }
    }

    /// Sends one request to the daemon, connecting on first use and reconnecting once if the
    /// connection was lost (the daemon replaces itself when the binary changes).
    fn forward(&mut self, method: &str, mut params: Value) -> Result<String> {
        params["cwd"] = json!(self.cwd);
        params["session"] = json!(self.session);
        if !self.given {
            params["follow"] = json!(false);
        }
        let reused = self.client.is_some();
        let result = self.connected()?.call(method, params.clone());
        let result = match result {
            Err(e) if e.downcast_ref::<DaemonError>().is_none() => {
                let lost = self.client.take();
                if !reused {
                    return Err(e);
                }
                // The daemon stopped or is stopping; let it exit before starting another.
                if let Some(old) = lost {
                    old.wait_for_exit();
                }
                self.connected()?.call(method, params)
            }
            r => r,
        };
        Ok(result?.as_str().unwrap_or_default().to_string())
    }

    fn connected(&mut self) -> Result<&mut Client> {
        if self.client.is_none() {
            self.client = Some(Client::connect(&self.home)?);
        }
        Ok(self.client.as_mut().expect("connected above"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiates_a_known_version_or_offers_the_newest() {
        assert_eq!(
            initialize(Some("2025-06-18"), true, &[])["protocolVersion"],
            "2025-06-18"
        );
        assert_eq!(
            initialize(Some("2099-01-01"), true, &[])["protocolVersion"],
            VERSIONS[0]
        );
        assert_eq!(initialize(None, true, &[])["protocolVersion"], VERSIONS[0]);
    }

    #[test]
    fn the_last_resort_cut_keeps_whole_lines_within_the_room_and_says_where() {
        assert_eq!(answer_room(25_000), 37_500);
        assert_eq!(budget_cap(37_500), 8_437);
        let text: String = (0..2_000).map(|i| format!("line {i:04} é\n")).collect();
        let out = fit(text.clone(), 6_000, 4_000, "read");
        assert!(out.len() <= 6_000, "{}", out.len());
        let (body, note) = out.rsplit_once('\n').unwrap();
        assert!(
            text.starts_with(&format!("{body}\n")),
            "cut on a whole line"
        );
        assert_eq!(
            note,
            "… cut here, at 6000 bytes, to fit Claude Code's limit of 4000 tokens; the rest was not sent: ask again with again=true, or for less (a line range, a #section, a symbol or a smaller budget)"
        );
        assert_eq!(fit("short".into(), 6_000, 4_000, "read"), "short");
        // Only `read` takes `again`.
        let out = fit(text, 6_000, 4_000, "pack");
        assert!(
            out.ends_with("the rest was not sent: ask for less (a line range, a #section, a symbol or a smaller budget)"),
            "{out}"
        );
    }

    #[test]
    fn the_fixed_overhead_fits_the_cap() {
        let tokens = overhead_tokens();
        assert!(tokens <= 700, "{tokens} tokens");
        // Decision 0079: every occurrence of a text goes to `occurrences`, not to grep.
        let find = ROUTING_RULE.lines().nth(1).unwrap();
        assert!(
            find.contains("`locate`") && find.contains("`occurrences`"),
            "{find}"
        );
        assert!(!ROUTING_RULE.contains("Grep only"), "{ROUTING_RULE}");
    }

    #[test]
    fn a_tool_left_out_loses_its_one_line_of_the_rule() {
        assert_eq!(instructions(&[]), ROUTING_RULE);
        for (name, word, _) in OPTIONAL {
            assert_eq!(
                ROUTING_RULE.lines().filter(|l| l.contains(word)).count(),
                1,
                "{name}"
            );
            let rule = instructions(&[name]);
            assert_eq!(rule.lines().count(), ROUTING_RULE.lines().count() - 1);
            assert!(!rule.contains(word), "{rule}");
        }
        assert_eq!(left_out(&json!({"pack": false, "schema": true})), ["pack"]);
        assert_eq!(left_out(&json!("paused")), Vec::<&str>::new());
        assert_eq!(left_out(&Value::Null), Vec::<&str>::new());
        assert_eq!(
            offered_line(&["schema", "pack"]),
            "tools offered in this repo: locate, read, note, impact, occurrences; left out: schema (no \
             schema source), pack (no module, task pack or contract card)"
        );
    }
}
