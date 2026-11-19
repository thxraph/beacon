//! Answering for the caller's worktree (decision 0044). One MCP process serves a whole Claude
//! Code session, in the folder the session started in, while a subagent with worktree isolation
//! or a session that entered a worktree works elsewhere. The pre-tool hook sees each call of
//! Beacon's tools with the caller's folder and tells the daemon (`caller`); the daemon pairs the
//! MCP process's forward of that call with the record and answers for that folder's worktree.
//! An absolute path in `read`'s targets or `impact`'s target that lies in another worktree of
//! the same repo is answered from that worktree too.

use crate::git::Checkout;
use crate::ops::Ops;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The daemon method the pre-tool hook calls for a call of Beacon's tools.
pub const METHOD: &str = "caller";
/// How Claude Code names Beacon's tools: `mcp__<server>__<tool>`, the server as `init` installs
/// it.
pub const TOOL_PREFIX: &str = "mcp__beacon__";
/// A record not used within this long is dropped: the MCP process forwards the call right after
/// the hook ends.
const KEEP: Duration = Duration::from_secs(60);
/// The most records kept; the oldest go first.
const MOST: usize = 256;

/// The calls the pre-tool hook announced and the MCP process has not forwarded yet.
#[derive(Default)]
pub struct Callers {
    records: Mutex<Vec<Record>>,
}

struct Record {
    at: Instant,
    session: String,
    /// The hook input's `agent_id`; `None` for the main agent.
    agent: Option<String>,
    tool: String,
    input: Value,
    /// The worktree root of the caller's folder, in a served repo.
    root: String,
}

impl Callers {
    /// Keeps a record, dropping expired ones and an unused one of the same agent with the same
    /// call (a call that never reached the MCP process: an agent runs one such call at a time).
    fn add(&self, r: Record) {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|o| {
            r.at.saturating_duration_since(o.at) < KEEP
                && !(o.session == r.session
                    && o.agent == r.agent
                    && o.tool == r.tool
                    && o.input == r.input)
        });
        if records.len() >= MOST {
            records.remove(0);
        }
        records.push(r);
    }

    /// Whether an unexpired record of `tool` with `input` exists for any session.
    fn any(&self, tool: &str, input: &Value, now: Instant) -> bool {
        let records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.iter().any(|r| {
            now.saturating_duration_since(r.at) < KEEP && r.tool == tool && r.input == *input
        })
    }

    /// The root of the oldest unexpired record of one of `sessions` (tried in order) for `tool`
    /// with `input`, removed so it answers one call only. The oldest, since the hooks of calls
    /// made at once run in the order the calls are then forwarded.
    fn take(&self, sessions: &[String], tool: &str, input: &Value, now: Instant) -> Option<String> {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| now.saturating_duration_since(r.at) < KEEP);
        for s in sessions {
            if let Some(i) = records
                .iter()
                .position(|r| r.session == *s && r.tool == tool && r.input == *input)
            {
                return Some(records.remove(i).root);
            }
        }
        None
    }
}

/// The daemon's `caller`: records that `session`'s call of `tool` with `input` comes from the
/// folder `cwd`, when that folder is in a worktree of a served repo. Answers whether it kept it.
pub(crate) fn handle(ops: &Ops, params: &Value) -> Result<Value> {
    let (Some(session), Some(tool), Some(cwd)) = (
        params["session"].as_str(),
        params["tool"].as_str(),
        params["cwd"].as_str(),
    ) else {
        bail!("the request needs session, tool and cwd");
    };
    let Ok(c) = crate::git::discover_fast(Path::new(cwd)) else {
        return Ok(json!(false));
    };
    if !ops.list()?.serves(&c.common_dir) {
        return Ok(json!(false));
    }
    ops.callers.add(Record {
        at: Instant::now(),
        session: session.to_string(),
        agent: params["agent"].as_str().map(String::from),
        tool: tool.to_string(),
        input: params["input"].clone(),
        root: c.root,
    });
    Ok(json!(true))
}

/// The request with the MCP process's `call` (the tool's arguments as the agent sent them)
/// taken out, and its `cwd` set to the caller's worktree when the hook recorded this call
/// (`Callers::take`). The record's session is the MCP process's or, after a `/clear`, one of
/// the sessions that followed it in the same Claude Code process (`hook::cleared_after`).
pub(crate) fn place(ops: &Ops, method: &str, mut params: Value) -> Value {
    let Some(input) = params.as_object_mut().and_then(|m| m.remove("call")) else {
        return params;
    };
    let Some(session) = params["session"].as_str() else {
        return params;
    };
    let now = Instant::now();
    let mut root = ops
        .callers
        .take(&[session.to_string()], method, &input, now);
    if root.is_none() && ops.callers.any(method, &input, now) {
        let chain = ops
            .with_state(|s| crate::hook::cleared_after(s, session))
            .unwrap_or_default();
        let newest_first: Vec<String> = chain.into_iter().skip(1).rev().collect();
        root = ops.callers.take(&newest_first, method, &input, now);
    }
    if let Some(root) = root.filter(|r| Path::new(r).is_dir()) {
        params["cwd"] = json!(root);
    }
    params
}

/// For `read` and `impact`: the worktree the absolute paths among the targets lie in, when it
/// is another worktree of `checkout`'s repo and they all lie in it; `None` otherwise, and when
/// any of them does not exist. `impact`'s absolute target is made relative to the worktree it
/// lies in, this one or the other.
pub(crate) fn by_path(method: &str, params: &mut Value, checkout: &Checkout) -> Option<Checkout> {
    let targets: Vec<String> = match method {
        "read" => params["target"]
            .as_str()
            .into_iter()
            .chain(
                params["targets"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str),
            )
            .map(String::from)
            .collect(),
        "impact" => params["target"]
            .as_str()
            .map(String::from)
            .into_iter()
            .collect(),
        _ => return None,
    };
    let base = Path::new(&checkout.root);
    let mut there: Option<Checkout> = None;
    for t in &targets {
        let Some((path, _)) = absolute(t) else {
            continue;
        };
        let c = crate::hook::worktree_of(base, &path)?;
        if there.as_ref().is_some_and(|o| o.root != c.root) {
            return None;
        }
        there = Some(c);
    }
    let c = there.filter(|c| c.common_dir == checkout.common_dir)?;
    if method == "impact"
        && let Some((path, rest)) = absolute(&targets[0])
        && let Some(Some(rel)) = crate::hook::inside(&c, base, &path)
    {
        params["target"] = json!(format!("{rel}{rest}"));
    }
    (c.root != checkout.root).then_some(c)
}

/// A target's path when it is absolute (`/...`, `C:/...`, either slash), without what follows
/// it in a pointer (`:lines`, `#symbol`, the signature), which comes second.
fn absolute(target: &str) -> Option<(String, String)> {
    let t = target.trim();
    let loc = &t[..t.find("  ").unwrap_or(t.len())];
    let slashed = loc.replace('\\', "/");
    let b = slashed.as_bytes();
    let drive = b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'/';
    if !drive && !slashed.starts_with('/') {
        return None;
    }
    // The path ends at a `:` or `#` in its last part; a drive's colon is in the first.
    let name = loc.rfind(['/', '\\']).map_or(0, |i| i + 1);
    let end = loc[name..].find([':', '#']).map_or(loc.len(), |i| name + i);
    Some((t[..end].to_string(), t[end..].to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(session: &str, agent: Option<&str>, input: Value, root: &str, at: Instant) -> Record {
        Record {
            at,
            session: session.into(),
            agent: agent.map(String::from),
            tool: "read".into(),
            input,
            root: root.into(),
        }
    }

    fn s(id: &str) -> Vec<String> {
        vec![id.to_string()]
    }

    #[test]
    fn a_record_answers_one_call_with_the_same_session_tool_and_input() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"target": "src/a.ts"});
        c.add(record("s", Some("a1"), input.clone(), "/wt1", now));
        assert_eq!(c.take(&s("t"), "read", &input, now), None);
        assert_eq!(c.take(&s("s"), "locate", &input, now), None);
        assert_eq!(
            c.take(&s("s"), "read", &json!({"target": "src/b.ts"}), now),
            None
        );
        // Key order does not matter, values do.
        let reordered: Value = serde_json::from_str(r#"{"target": "src/a.ts"}"#).unwrap();
        assert_eq!(
            c.take(&s("s"), "read", &reordered, now),
            Some("/wt1".into())
        );
        assert_eq!(c.take(&s("s"), "read", &input, now), None);
    }

    #[test]
    fn calls_made_at_once_are_paired_in_order() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"query": "total"});
        c.add(record("s", Some("a1"), input.clone(), "/wt1", now));
        c.add(record("s", Some("a2"), input.clone(), "/wt2", now));
        assert_eq!(c.take(&s("s"), "read", &input, now), Some("/wt1".into()));
        assert_eq!(c.take(&s("s"), "read", &input, now), Some("/wt2".into()));
    }

    #[test]
    fn an_expired_record_is_not_used() {
        let c = Callers::default();
        let t0 = Instant::now();
        let input = json!({"query": "total"});
        c.add(record("s", None, input.clone(), "/wt1", t0));
        assert_eq!(c.take(&s("s"), "read", &input, t0 + KEEP), None);
        c.add(record("s", None, input.clone(), "/wt1", t0));
        let just = t0 + KEEP - Duration::from_millis(1);
        assert_eq!(c.take(&s("s"), "read", &input, just), Some("/wt1".into()));
    }

    #[test]
    fn an_unused_record_of_the_same_agent_and_call_is_replaced() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"query": "total"});
        c.add(record("s", Some("a1"), input.clone(), "/old", now));
        c.add(record("s", Some("a1"), input.clone(), "/new", now));
        assert_eq!(c.take(&s("s"), "read", &input, now), Some("/new".into()));
        assert_eq!(c.take(&s("s"), "read", &input, now), None);
    }

    #[test]
    fn records_are_bounded() {
        let c = Callers::default();
        let now = Instant::now();
        for i in 0..MOST + 5 {
            c.add(record("s", None, json!(i), "/wt", now));
        }
        assert_eq!(c.records.lock().unwrap().len(), MOST);
        assert_eq!(c.take(&s("s"), "read", &json!(0), now), None);
        assert_eq!(
            c.take(&s("s"), "read", &json!(MOST + 4), now),
            Some("/wt".into())
        );
    }

    #[test]
    fn absolute_targets_are_split_from_lines_and_symbols() {
        let a = |t: &str| absolute(t);
        assert_eq!(a("src/a.ts"), None);
        assert_eq!(a("src/a.ts:1-5"), None);
        assert_eq!(
            a("C:/w/wt/src/a.ts:1-5  f()  [abc1234]"),
            Some(("C:/w/wt/src/a.ts".into(), ":1-5  f()  [abc1234]".into()))
        );
        assert_eq!(
            a(r"C:\w\wt\src\a.ts#Cart"),
            Some((r"C:\w\wt\src\a.ts".into(), "#Cart".into()))
        );
        assert_eq!(
            a("/w/wt/src/a.ts"),
            Some(("/w/wt/src/a.ts".into(), String::new()))
        );
        assert_eq!(
            a("/w/wt/src/a.ts:7"),
            Some(("/w/wt/src/a.ts".into(), ":7".into()))
        );
    }
}
