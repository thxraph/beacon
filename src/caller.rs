//! Answering for the caller's worktree (decision 0044). One MCP process serves a whole Claude
//! Code session, in the folder the session started in, while a subagent with worktree isolation
//! or a session that entered a worktree works elsewhere. The pre-tool hook sees each call of
//! Beacon's tools with the caller's folder and tells the daemon (`caller`); the daemon pairs the
//! MCP process's forward of that call with the record, by Claude Code's tool-use id, which both
//! sides carry, and answers for that folder's worktree. Without the id on either side it falls
//! back to the session, the tool and the input, and pairs only when that cannot pick another
//! agent's worktree. When every target of `read`, or `impact`'s target, is an absolute path in
//! one other worktree of the same repo, the call is answered from that worktree too. In a
//! session whose folder holds the repos, paths written relative to that folder pick the repo,
//! even past the one the hooks follow, and are read relative to it (decision 0045).

use crate::git::Checkout;
use crate::ops::Ops;
use crate::registry::List;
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
    /// The worktree root of the caller's folder, in a served repo; empty when the folder is in
    /// no worktree or in a repo not served, where the record only names the agent.
    root: String,
    /// The hook input's `agent_id`, empty for the main agent: whose `read` dedup the call
    /// counts in (decision 0020).
    agent: String,
}

/// How a forwarded call was paired with a record (the trace's `paired`).
#[derive(Debug, PartialEq)]
enum Paired {
    /// The root (empty: none), the agent and the hook's session.
    Id(String, String, String),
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

    /// The root, agent and session (the hook's) of the record of the call `id` of `tool`,
    /// removed: the pairing when both sides have the id.
    fn take_id(&self, id: &str, tool: &str, now: Instant) -> Option<(String, String, String)> {
        let mut records = self.records.lock().unwrap_or_else(|e| e.into_inner());
        records.retain(|r| now.saturating_duration_since(r.at) < KEEP);
        let i = records
            .iter()
            .position(|r| r.id.as_deref() == Some(id) && r.tool == tool)?;
        let r = records.remove(i);
        Some((r.root, r.agent, r.session))
    }

    /// The pairing without an id on one side: the records of the first of `sessions` that has
    /// any with `tool` and `input`, among those that carry no id when the call has one (a record
    /// with an id belongs to its own call), and that name a worktree. When they all name one
    /// worktree the oldest is removed and its root returned; when they name several, the call
    /// may be any agent's, so none is used and all of them are dropped (a leftover of a call
    /// that never arrived must not answer another agent's: audit 7 K1).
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
            r.session == s
                && r.tool == tool
                && r.input == input
                && !(has_id && r.id.is_some())
                && !r.root.is_empty()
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

/// The daemon's `caller`: records that `session`'s agent `agent` (none: the main agent) makes
/// the call `id` of `tool` with `input` from the folder `cwd`, with the worktree root when that
/// folder is in a worktree of a served repo; in no worktree, or in a repo not served, the record
/// has no root and only names the agent, for `read`'s dedup. Kept when the hook still waits by
/// `wait_ms`, counted from when this handler started (time spent connecting or queued before it
/// is not counted, so this catches a slow handler only): past it the forward may already have
/// been answered (second look KK2). Answers whether it kept it.
pub(crate) fn handle(ops: &Ops, params: &Value) -> Result<Value> {
    let arrived = Instant::now();
    let (Some(session), Some(tool), Some(cwd)) = (
        params["session"].as_str(),
        params["tool"].as_str(),
        params["cwd"].as_str(),
    ) else {
        bail!("the request needs session, tool and cwd");
    };
    let root = match crate::git::discover_fast(Path::new(cwd)) {
        Ok(c) if ops.list()?.serves(&c.common_dir) => c.root,
        _ => String::new(),
    };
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
        root,
        agent: params["agent"].as_str().unwrap_or_default().to_string(),
    });
    Ok(json!(true))
}

/// The request with the MCP process's `call` (`id`: the tool-use id, `input`: the arguments as
/// the agent sent them) taken out, and its `cwd` set to the caller's worktree when the hook
/// recorded this call: by the id when both sides have it, else by session, tool and input
/// (`Callers::take_input`), the record's session being the MCP process's or, after a `/clear`,
/// one that followed it in the same Claude Code process (`hook::cleared_after`). With the line
/// naming that worktree when it is not the one of the MCP process's folder. Paired by the id,
/// the request gets the record's `agent` (empty for the main agent), which keys `read`'s dedup,
/// and its session as `caller_session`: the hook's, which after a `/clear` is no longer the MCP
/// process's, and which keys what `locate` pointed to for the read gate (decision 0068, audit 30
/// G1); any other request has neither (decision 0020).
pub(crate) fn place(ops: &Ops, method: &str, mut params: Value) -> (Value, Option<String>) {
    let Some(call) = params.as_object_mut().and_then(|m| m.remove("call")) else {
        return (params, None);
    };
    let now = Instant::now();
    let id = call["id"].as_str();
    let by_id = id.and_then(|id| ops.callers.take_id(id, method, now));
    let paired = match (by_id, params["session"].as_str()) {
        (Some((root, agent, session)), _) => Paired::Id(root, agent, session),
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
        Paired::Id(r, agent, session) => {
            params["agent"] = json!(agent);
            params["caller_session"] = json!(session);
            ("id", Some(r))
        }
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

/// For `read`, `impact` and `occurrences`' `path`: the worktree the targets lie in, when every target is a local
/// absolute path (`read::absolute_target`; a share is never looked at, since that can wait on
/// the network), they all lie in one worktree and it is another worktree of `checkout`'s repo;
/// `None` otherwise, and when any of them does not exist. A relative target is never moved, so
/// a `read` mixing both stays in the caller's worktree (audit 7 K3). `impact`'s absolute target
/// and `occurrences`' path are made relative to the worktree they lie in, this one or the other.
pub(crate) fn by_path(method: &str, params: &mut Value, checkout: &Checkout) -> Option<Checkout> {
    if !matches!(method, "read" | "impact" | "occurrences") {
        return None;
    }
    let targets = paths(method, params);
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
    if let ("impact" | "occurrences", Ok(Some(rel))) =
        (method, crate::read::relative(&c.root, &targets[0]))
    {
        params[fields(method)[0]] = json!(rel);
    }
    (c.root != checkout.root).then_some(c)
}

/// The fields of a call that may name a file or folder: `read`'s `target` and `targets`,
/// `impact`'s `target`, `locate`'s `module`, `pack`'s `name` and `occurrences`' `path`.
fn fields(method: &str) -> &'static [&'static str] {
    match method {
        "read" => &["target", "targets"],
        "impact" => &["target"],
        "locate" => &["module"],
        "pack" => &["name"],
        "occurrences" => &["path"],
        _ => &[],
    }
}

/// The text values of the call's `fields`, in order.
fn paths(method: &str, params: &Value) -> Vec<String> {
    fields(method)
        .iter()
        .flat_map(|f| match &params[*f] {
            Value::String(s) => vec![s.clone()],
            Value::Array(a) => a
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// `root`'s folder relative to the folder `cwd` (both as `git::identity` writes them), ending
/// in `/`, when `root` lies below `cwd`; `None` when it is `cwd` or not below it.
fn folder_below(cwd: &str, root: &str) -> Option<String> {
    let above = format!("{}/", cwd.trim_end_matches('/'));
    let n = above.len();
    (root.len() > n
        && root.is_char_boundary(n)
        && crate::git::fold(&root[..n]) == crate::git::fold(&above))
    .then(|| format!("{}/", &root[n..]))
}

/// What follows `folder` (a worktree's folder relative to the session's, `folder_below`) in
/// `target`, when the target starts with it, written with `/` or `\` and after a `./`, its
/// names compared as the worktree `root` compares them (`git::fold`).
fn after(root: &str, folder: &str, target: &str) -> Option<String> {
    let t = target.trim();
    let t = t
        .strip_prefix("./")
        .or_else(|| t.strip_prefix(".\\"))
        .unwrap_or(t);
    let head = t.get(..folder.len())?.replace('\\', "/");
    let rest = &t[folder.len()..];
    let r = root.trim_end_matches('/');
    (!rest.is_empty()
        && crate::git::fold(&format!("{r}/{head}")) == crate::git::fold(&format!("{r}/{folder}")))
    .then(|| rest.to_string())
}

/// Whether the path at the start of `target` (before a pointer's signature; as written, or
/// without the `:lines` or `#symbol` of its last part) is a file or folder in the worktree
/// `root`.
fn exists(root: &str, target: &str) -> bool {
    let loc = target.split("  ").next().unwrap_or_default();
    let loc = loc.trim().replace('\\', "/");
    let name = loc.rfind('/').map_or(0, |i| i + 1);
    let cut = loc[name..].find([':', '#']).map_or(loc.len(), |i| name + i);
    [&loc[..], &loc[..cut]]
        .iter()
        .any(|p| !p.is_empty() && !p.starts_with('/') && Path::new(root).join(p).exists())
}

/// Decision 0045: for a session whose folder (the call's `cwd`) lies above the answering
/// worktree, as a folder holding several repos does, each relative path the call names
/// (`fields`) that starts with the worktree's folder relative to the session's (`shopapp/…`,
/// also with `\` or after `./`) is made repo-relative, when the path as given is no file or
/// folder of the worktree and the path after that folder is one. So a repo whose own tree has
/// a folder named like the repo keeps the path as given.
pub(crate) fn from_above(method: &str, params: &mut Value, checkout: &Checkout) {
    let Some(folder) = params["cwd"]
        .as_str()
        .and_then(|cwd| crate::git::identity(Path::new(cwd)).ok())
        .and_then(|cwd| folder_below(&cwd, &checkout.root))
    else {
        return;
    };
    let root = &checkout.root;
    let fix = |v: &mut Value| {
        let Some(t) = v.as_str() else {
            return;
        };
        if let Some(rest) = after(root, &folder, t).filter(|r| !exists(root, t) && exists(root, r))
        {
            *v = json!(rest);
        }
    };
    for f in fields(method) {
        match params.get_mut(*f) {
            Some(Value::Array(a)) => a.iter_mut().for_each(fix),
            Some(v) => fix(v),
            None => {}
        }
    }
}

/// What the paths of a call name (`named`).
pub(crate) enum Named {
    /// No path, or a path that names no served repo.
    None,
    /// Every path lies in this worktree.
    One(Checkout),
    /// The paths lie in these worktrees.
    Many(Vec<String>),
}

/// Decision 0045: for a session whose folder `cwd` is in no worktree and that the hooks have
/// not followed, the worktrees the paths of the call (`fields`) lie in: a relative path that
/// starts with the folder of a served repo of the list below `cwd` (`ops::listed_below`; the
/// deepest when several fit) lies in that repo, an absolute one in the worktree that holds it
/// when its repo is served (a share is never looked at).
pub(crate) fn named(list: &List, cwd: &str, method: &str, params: &Value) -> Named {
    let paths = paths(method, params);
    if paths.is_empty() {
        return Named::None;
    }
    let Some((folder, below)) = served_below(list, cwd) else {
        return Named::None;
    };
    named_in(list, &folder, &below, &paths)
}

/// `cwd` as `git::identity` writes it, and the served repos of the list below it
/// (`ops::listed_below`), each as its folder relative to `cwd` and its root.
fn served_below(list: &List, cwd: &str) -> Option<(String, Vec<(String, String)>)> {
    let folder = crate::git::identity(Path::new(cwd)).ok()?;
    let below = crate::ops::listed_below(list, cwd)
        .into_iter()
        .filter(|r| r.1)
        .filter_map(|(root, _)| Some((folder_below(&folder, &root)?, root)))
        .collect();
    Some((folder, below))
}

/// The root of the repo of `below` whose folder the relative path `t` starts with, the deepest
/// when several fit.
fn picked<'a>(below: &'a [(String, String)], t: &str) -> Option<&'a str> {
    below
        .iter()
        .filter(|(f, root)| after(root, f, t).is_some())
        .max_by_key(|(f, _)| f.len())
        .map(|(_, root)| root.as_str())
}

/// `named` for the session folder `folder` with the served repos `below` it.
fn named_in(list: &List, folder: &str, below: &[(String, String)], paths: &[String]) -> Named {
    let mut found: Vec<Checkout> = Vec::new();
    // Each root picked by its folder is discovered once, however many paths name it.
    let mut discovered: Vec<(&str, Option<Checkout>)> = Vec::new();
    let mut all = true;
    for t in paths {
        let c = match crate::read::absolute_target(folder, t) {
            Some((path, _)) if path.starts_with("//") => None,
            Some((path, _)) => crate::hook::worktree_of(Path::new(folder), &path)
                .filter(|c| list.serves(&c.common_dir)),
            None => picked(below, t).and_then(|root| {
                if let Some((_, c)) = discovered.iter().find(|(r, _)| *r == root) {
                    return c.clone();
                }
                let c = crate::git::discover_fast(Path::new(root))
                    .ok()
                    .filter(|c| crate::git::fold(&c.root) == crate::git::fold(root));
                discovered.push((root, c.clone()));
                c
            }),
        };
        match c {
            Some(c) if !found.iter().any(|o| o.root == c.root) => found.push(c),
            Some(_) => {}
            None => all = false,
        }
    }
    match found.len() {
        1 if all => Named::One(found.remove(0)),
        0 | 1 => Named::None,
        _ => Named::Many(found.into_iter().map(|c| c.root).collect()),
    }
}

/// Decision 0045: for a session whose folder `cwd` is in no worktree and that the hooks follow
/// in `followed`, the other worktree every path of the call lies in (`named`), when no relative
/// path of the call is, as given, a file or folder of `followed`; `None` otherwise, and when
/// the paths lie in `followed` or in several worktrees. The follow itself is not changed.
pub(crate) fn beside_followed(
    list: &List,
    cwd: &str,
    method: &str,
    params: &Value,
    followed: &Checkout,
) -> Option<Checkout> {
    let paths = paths(method, params);
    let root = &followed.root;
    let as_given = |t: &String| crate::read::absolute_target(root, t).is_none() && exists(root, t);
    if paths.is_empty() || paths.iter().any(as_given) {
        return None;
    }
    let (folder, below) = served_below(list, cwd)?;
    // A relative path in the followed repo's folder keeps the call there: `named` could only
    // find `followed`, so nothing is discovered.
    let fold = crate::git::fold(root);
    let in_followed = |t: &String| {
        crate::read::absolute_target(&folder, t).is_none()
            && picked(&below, t).is_some_and(|r| crate::git::fold(r) == fold)
    };
    if paths.iter().any(in_followed) {
        return None;
    }
    let Named::One(c) = named_in(list, &folder, &below, &paths) else {
        return None;
    };
    (c.root != *root).then_some(c)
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
            agent: String::new(),
        }
    }

    /// The root of the record `take_id` took.
    fn take_root(c: &Callers, id: &str, tool: &str, now: Instant) -> Option<String> {
        c.take_id(id, tool, now).map(|(root, ..)| root)
    }

    fn s(id: &str) -> Vec<String> {
        vec![id.to_string()]
    }

    /// A record from a folder in no worktree names only the agent: taken by its id, never by
    /// its input.
    #[test]
    fn a_record_without_a_worktree_gives_its_agent_by_id_only() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"target": "src/a.ts"});
        let mut r = record(Some("tu1"), "s", input.clone(), "", now);
        r.agent = "a1".into();
        c.add(r);
        c.add(record(None, "s", input.clone(), "", now));
        let d = digest(&input);
        assert_eq!(c.take_input(&s("s"), "read", d, false, now), Paired::None);
        assert_eq!(
            c.take_id("tu1", "read", now),
            Some((String::new(), "a1".into(), "s".into()))
        );
    }

    #[test]
    fn a_record_is_taken_by_its_id_only_and_once() {
        let c = Callers::default();
        let now = Instant::now();
        let input = json!({"target": "src/a.ts"});
        c.add(record(Some("tu1"), "s", input.clone(), "/wt1", now));
        c.add(record(Some("tu2"), "s", input.clone(), "/main", now));
        assert_eq!(take_root(&c, "tu2", "locate", now), None);
        assert_eq!(take_root(&c, "tu2", "read", now), Some("/main".into()));
        assert_eq!(take_root(&c, "tu2", "read", now), None);
        // A call that has an id never takes another call's record by its input.
        let d = digest(&input);
        assert_eq!(c.take_input(&s("s"), "read", d, true, now), Paired::None);
        assert_eq!(take_root(&c, "tu1", "read", now), Some("/wt1".into()));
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
        assert_eq!(take_root(&c, "tu1", "read", t0 + KEEP), None);
        c.add(record(Some("tu2"), "s", json!(1), "/wt1", t0));
        c.add(record(Some("tu3"), "s", json!(1), "/wt1", t0 + KEEP));
        assert_eq!(c.records.lock().unwrap().len(), 1);
        let just = t0 + KEEP + KEEP - Duration::from_millis(1);
        assert_eq!(take_root(&c, "tu3", "read", just), Some("/wt1".into()));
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
    fn a_worktree_folder_below_the_session_folder_is_taken_off_a_path() {
        assert_eq!(
            folder_below("C:/w", "c:/W/shopapp"),
            Some("shopapp/".into())
        );
        assert_eq!(folder_below("/w", "/w/a/b"), Some("a/b/".into()));
        assert_eq!(folder_below("/w", "/w"), None);
        assert_eq!(folder_below("/w", "/wx/a"), None);
        assert_eq!(folder_below("/w/a", "/w"), None);
        let a = |t: &str| after("C:/w/shopapp", "shopapp/", t);
        assert_eq!(a("shopapp/src/x.ts"), Some("src/x.ts".into()));
        assert_eq!(a(r"shopapp\src\x.ts:1-3"), Some(r"src\x.ts:1-3".into()));
        assert_eq!(a("./shopapp/src/x.ts#f"), Some("src/x.ts#f".into()));
        assert_eq!(a("ShopApp/x.ts"), Some("x.ts".into()));
        assert_eq!(a("shopapp/"), None);
        assert_eq!(a("shopappx/a.ts"), None);
        assert_eq!(a("src/x.ts"), None);
        // On Linux names keep their case.
        assert_eq!(after("/w/shopapp", "shopapp/", "ShopApp/x.ts"), None);
    }

    #[test]
    fn records_are_bounded() {
        let c = Callers::default();
        let now = Instant::now();
        for i in 0..MOST + 5 {
            c.add(record(Some(&i.to_string()), "s", json!(i), "/wt", now));
        }
        assert_eq!(c.records.lock().unwrap().len(), MOST);
        assert_eq!(take_root(&c, "0", "read", now), None);
        assert_eq!(
            take_root(&c, &(MOST + 4).to_string(), "read", now),
            Some("/wt".into())
        );
    }
}
