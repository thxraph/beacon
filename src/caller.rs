//! Answering for the caller's worktree (decision 0044). One MCP process serves a whole Claude
//! Code session, in the folder the session started in, while a subagent with worktree isolation
//! or a session that entered a worktree works elsewhere. The pre-tool hook sees each call of
//! Beacon's tools with the caller's folder and tells the daemon (`caller`); the daemon pairs the
//! MCP process's forward of that call with the record, by Claude Code's tool-use id, which both
//! sides carry, and answers for that folder's worktree. Without the id on either side it falls
//! back to the session, the tool and the input, and pairs only when that cannot pick another
//! agent's worktree. When every target of `read`, or `impact`'s target, is an absolute path in
//! one other worktree of the same repo, the call is answered from that worktree too.

use crate::git::Checkout;
use crate::ops::Ops;
use anyhow::{Result, bail};
use serde_json::{Value, json};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// The daemon method the pre-tool hook calls for a call of Beacon's tools.
pub const METHOD: &str = "caller";
/// How Claude Code names Beacon's tools: `mcp__<server>__<tool>`, the server as `init` installs
/// it.
pub const TOOL_PREFIX: &str = "mcp__beacon__";
/// Where Claude Code puts the tool-use id in an MCP `tools/call` request's `_meta`.
pub const TOOL_USE_ID: &str = "claudecode/toolUseId";
/// A record not used within this long is dropped. The hook runs before the permission prompt,
/// so the forward can come minutes later; a record keyed by its call's id cannot answer another.
const KEEP: Duration = Duration::from_secs(600);
/// The most records kept; the oldest go first.
const MOST: usize = 256;

/// The calls the pre-tool hook announced and the MCP process has not forwarded yet.
#[derive(Default)]
pub struct Callers {
    records: Mutex<Vec<Record>>,
}

struct Record {
    at: Instant,
    /// Claude Code's tool-use id of the call, when the hook input had one.
    id: Option<String>,
    session: String,
    tool: String,
    /// `digest` of the input, for the pairing without an id.
    input: u64,
    /// The worktree root of the caller's folder, in a served repo.
    root: String,
}

/// How a forwarded call was paired with a record (the trace's `paired`).
#[derive(Debug, PartialEq)]
enum Paired {
    Id(String),
    Input(String),
    /// Records with that session, tool and input point at different worktrees: none is used.
    Ambiguous,
    None,
}

impl Callers {
    /// Keeps a record, dropping expired ones first.
    fn add(&self, r: Record) {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|o| r.at.saturating_duration_since(o.at) < KEEP);
        if records.len() >= MOST {
            records.remove(0);
        }
        records.push(r);
    }

    /// The record of the call `id` of `tool`, removed: the pairing when both sides have the id.
    fn take_id(&self, id: &str, tool: &str, now: Instant) -> Option<String> {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| now.saturating_duration_since(r.at) < KEEP);
        let i = records
            .iter()
            .position(|r| r.id.as_deref() == Some(id) && r.tool == tool)?;
        Some(records.remove(i).root)
    }

    /// The pairing without an id on one side: the records of the first of `sessions` that has
    /// any with `tool` and `input`, among those that carry no id when the call has one (a record
    /// with an id belongs to its own call). When they all name one worktree the oldest is
    /// removed and its root returned; when they name several, the call may be any agent's, so
    /// none is used and all of them are dropped (a leftover of a call that never arrived must
    /// not answer another agent's: audit 7 K1).
    fn take_input(
        &self,
        sessions: &[String],
        tool: &str,
        input: u64,
        has_id: bool,
        now: Instant,
    ) -> Paired {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| now.saturating_duration_since(r.at) < KEEP);
        let fits = |r: &Record, s: &str| {
            r.session == s && r.tool == tool && r.input == input && !(has_id && r.id.is_some())
        };
        for s in sessions {
            let mut found = records.iter().filter(|r| fits(r, s));
            let Some(first) = found.next() else {
                continue;
            };
            let root = first.root.clone();
            if found.all(|r| r.root == root) {
                let i = records.iter().position(|r| fits(r, s)).expect("found");
                records.remove(i);
                return Paired::Input(root);
            }
            records.retain(|r| !fits(r, s));
            return Paired::Ambiguous;
        }
        Paired::None
    }

    /// Whether a record of `tool` with `input` exists in a session other than `session`.
    fn elsewhere(&self, session: &str, tool: &str, input: u64) -> bool {
        let records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records
            .iter()
            .any(|r| r.session != session && r.tool == tool && r.input == input)
    }
}

/// A hash of a JSON value with its object keys in sorted order, so two writings of one value
/// match.
fn digest(v: &Value) -> u64 {
    fn feed(v: &Value, h: &mut DefaultHasher) {
        match v {
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                "{".hash(h);
                for k in keys {
                    k.hash(h);
                    feed(&m[k], h);
                }
                "}".hash(h);
            }
            Value::Array(a) => {
                "[".hash(h);
                a.iter().for_each(|x| feed(x, h));
                "]".hash(h);
            }
            other => other.to_string().hash(h),
        }
    }
    let mut h = DefaultHasher::new();
    feed(v, &mut h);
    h.finish()
}

/// The daemon's `caller`: records that `session`'s call `id` of `tool` with `input` comes from
/// the folder `cwd`, when that folder is in a worktree of a served repo and the hook still
/// still waits by `wait_ms`, counted from when this handler started (time spent connecting or
/// queued before it is not counted, so this catches a slow handler only): past it the forward
/// may already have been answered (second look KK2). Answers whether it
/// kept it.
pub(crate) fn handle(ops: &Ops, params: &Value) -> Result<Value> {
    let arrived = Instant::now();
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
    // Counted from the start of this handler, not from when the hook sent the request.
    let wait = params["wait_ms"].as_u64().map(Duration::from_millis);
    if wait.is_some_and(|w| arrived.elapsed() >= w) {
        return Ok(json!(false));
    }
    ops.callers.add(Record {
        at: Instant::now(),
        id: params["id"].as_str().map(String::from),
        session: session.to_string(),
        tool: tool.to_string(),
        input: digest(&params["input"]),
        root: c.root,
    });
    Ok(json!(true))
}

/// The request with the MCP process's `call` (`id`: the tool-use id, `input`: the arguments as
/// the agent sent them) taken out, and its `cwd` set to the caller's worktree when the hook
/// recorded this call: by the id when both sides have it, else by session, tool and input
/// (`Callers::take_input`), the record's session being the MCP process's or, after a `/clear`,
/// one that followed it in the same Claude Code process (`hook::cleared_after`). With the line
/// naming that worktree when it is not the one of the MCP process's folder.
pub(crate) fn place(ops: &Ops, method: &str, mut params: Value) -> (Value, Option<String>) {
    let Some(call) = params.as_object_mut().and_then(|m| m.remove("call")) else {
        return (params, None);
    };
    let now = Instant::now();
    let id = call["id"].as_str();
    let by_id = id.and_then(|id| ops.callers.take_id(id, method, now));
    let paired = match (by_id, params["session"].as_str()) {
        (Some(root), _) => Paired::Id(root),
        (None, None) => Paired::None,
        (None, Some(session)) => {
            let input = digest(&call["input"]);
            let own = [session.to_string()];
            match ops
                .callers
                .take_input(&own, method, input, id.is_some(), now)
            {
                Paired::None if ops.callers.elsewhere(session, method, input) => {
                    let chain = ops
                        .with_state(|s| crate::hook::cleared_after(s, session))
                        .unwrap_or_default();
                    let newest_first: Vec<String> = chain.into_iter().skip(1).rev().collect();
                    ops.callers
                        .take_input(&newest_first, method, input, id.is_some(), now)
                }
                p => p,
            }
        }
    };
    let (how, root) = match paired {
        Paired::Id(r) => ("id", Some(r)),
        Paired::Input(r) => ("input", Some(r)),
        Paired::Ambiguous => ("ambiguous", None),
        Paired::None => ("none", None),
    };
    crate::trace::add("paired", how);
    let Some(root) = root.filter(|r| Path::new(r).is_dir()) else {
        return (params, None);
    };
    let own = params["cwd"]
        .as_str()
        .and_then(|cwd| crate::git::discover_fast(Path::new(cwd)).ok());
    let line = own
        .is_none_or(|c| c.root != root)
        .then(|| format!("repo root: {root}"));
    params["cwd"] = json!(root);
    (params, line)
}

/// For `read` and `impact`: the worktree the targets lie in, when every target is a local
/// absolute path (`read::absolute_target`; a share is never looked at, since that can wait on
/// the network), they all lie in one worktree and it is another worktree of `checkout`'s repo;
/// `None` otherwise, and when any of them does not exist. A relative target is never moved, so
/// a `read` mixing both stays in the caller's worktree (audit 7 K3). `impact`'s absolute target
/// is made relative to the worktree it lies in, this one or the other.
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
        let (path, _) = crate::read::absolute_target(&checkout.root, t)?;
        if path.starts_with("//") {
            return None;
        }
        let c = crate::hook::worktree_of(base, &path)?;
        if there.as_ref().is_some_and(|o| o.root != c.root) {
            return None;
        }
        there = Some(c);
    }
    let c = there.filter(|c| c.common_dir == checkout.common_dir)?;
    if method == "impact"
        && let Ok(Some(rel)) = crate::read::relative(&c.root, &targets[0])
    {
        params["target"] = json!(rel);
    }
    (c.root != checkout.root).then_some(c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: Option<&str>, session: &str, input: Value, root: &str, at: Instant) -> Record {
        Record {
            at,
            id: id.map(String::from),
            session: session.into(),
            tool: "read".into(),
            input: digest(&input),
            root: root.into(),
        }
    }

    fn s(id: &str) -> Vec<String> {
        vec![id.to_string()]
    }

    #[test]
    fn a_record_is_taken_by_its_id_only_and_once() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"target": "src/a.ts"});
        c.add(record(Some("tu1"), "s", input.clone(), "/wt1", now));
        c.add(record(Some("tu2"), "s", input.clone(), "/main", now));
        assert_eq!(c.take_id("tu2", "locate", now), None);
        assert_eq!(c.take_id("tu2", "read", now), Some("/main".into()));
        assert_eq!(c.take_id("tu2", "read", now), None);
        // A call that has an id never takes another call's record by its input.
        let d = digest(&input);
        assert_eq!(c.take_input(&s("s"), "read", d, true, now), Paired::None);
        assert_eq!(c.take_id("tu1", "read", now), Some("/wt1".into()));
    }

    #[test]
    fn without_ids_records_pair_by_session_tool_and_input() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"target": "src/a.ts", "budget": 100});
        c.add(record(None, "s", input.clone(), "/wt1", now));
        let other = digest(&json!({"target": "src/b.ts"}));
        assert_eq!(
            c.take_input(&s("s"), "read", other, false, now),
            Paired::None
        );
        assert_eq!(
            c.take_input(&s("t"), "read", digest(&input), false, now),
            Paired::None
        );
        // Key order does not matter, values do.
        let reordered = digest(&json!({"budget": 100, "target": "src/a.ts"}));
        assert_eq!(
            c.take_input(&s("s"), "read", reordered, false, now),
            Paired::Input("/wt1".into())
        );
        assert_eq!(
            c.take_input(&s("s"), "read", reordered, false, now),
            Paired::None
        );
    }

    #[test]
    fn records_naming_different_worktrees_pair_none_and_are_dropped() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"query": "total"});
        let d = digest(&input);
        // A leftover of a call that never arrived, then the main agent's.
        c.add(record(None, "s", input.clone(), "/wt-a", now));
        c.add(record(None, "s", input.clone(), "/main", now));
        assert_eq!(
            c.take_input(&s("s"), "read", d, false, now),
            Paired::Ambiguous
        );
        assert_eq!(c.take_input(&s("s"), "read", d, false, now), Paired::None);
        // The same worktree twice (one agent's two identical calls): both pair.
        c.add(record(None, "s", input.clone(), "/wt-b", now));
        c.add(record(None, "s", input.clone(), "/wt-b", now));
        assert_eq!(
            c.take_input(&s("s"), "read", d, false, now),
            Paired::Input("/wt-b".into())
        );
        assert_eq!(
            c.take_input(&s("s"), "read", d, false, now),
            Paired::Input("/wt-b".into())
        );
    }

    #[test]
    fn an_expired_record_is_not_used_and_is_pruned_on_insert() {
        let c = Callers::default();
        let t0 = Instant::now();
        c.add(record(Some("tu1"), "s", json!(1), "/wt1", t0));
        assert_eq!(c.take_id("tu1", "read", t0 + KEEP), None);
        c.add(record(Some("tu2"), "s", json!(1), "/wt1", t0));
        c.add(record(Some("tu3"), "s", json!(1), "/wt1", t0 + KEEP));
        assert_eq!(c.records.lock().unwrap().len(), 1);
        let just = t0 + KEEP + KEEP - Duration::from_millis(1);
        assert_eq!(c.take_id("tu3", "read", just), Some("/wt1".into()));
    }

    #[test]
    fn absolute_targets_are_split_from_lines_and_symbols() {
        let a = |t: &str| crate::read::absolute_target("C:/w/repo", t);
        assert_eq!(a("src/a.ts"), None);
        assert_eq!(a("src/a.ts:1-5"), None);
        assert_eq!(
            a("C:/w/wt/src/a.ts:1-5  f()  [abc1234]"),
            Some(("C:/w/wt/src/a.ts".into(), ":1-5  f()  [abc1234]".into()))
        );
        assert_eq!(
            a(r"C:\w\wt\src\a.ts#Cart"),
            Some(("C:/w/wt/src/a.ts".into(), "#Cart".into()))
        );
        assert_eq!(
            a("/c/w/wt/src/a.ts:7"),
            Some(("c:/w/wt/src/a.ts".into(), ":7".into()))
        );
        assert_eq!(
            a("//localhost/c$/w/wt/a.ts"),
            Some(("c:/w/wt/a.ts".into(), String::new()))
        );
        // A share stays a share, which `by_path` never looks at.
        assert_eq!(
            a("//host/share/a.ts"),
            Some(("//host/share/a.ts".into(), String::new()))
        );
    }

    #[test]
    fn records_are_bounded() {
        let c = Callers::default();
        let now = Instant::now();
        for i in 0..MOST + 5 {
            c.add(record(Some(&i.to_string()), "s", json!(i), "/wt", now));
        }
        assert_eq!(c.records.lock().unwrap().len(), MOST);
        assert_eq!(c.take_id("0", "read", now), None);
        assert_eq!(
            c.take_id(&(MOST + 4).to_string(), "read", now),
            Some("/wt".into())
        );
    }
}
