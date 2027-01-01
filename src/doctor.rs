//! `beacon doctor`: one line per check of the Beacon home, the daemon, the grammars, the repo's
//! index and profile, Beacon's entries in Claude Code's user settings and its optional section
//! in the user's CLAUDE.md, and whether a newer release exists. Changes nothing
//! (apart from starting the daemon and storing a check for a newer release in the home). See
//! docs/architecture.md#init-and-doctor.

use crate::agents;
use crate::claude_md::{self, State};
use crate::daemon::ExeStamp;
use crate::settings::{self, Doc, FAILURE_EVENT, OLD_STOP_ARGS, POST_ARGS, PRE_ARGS, SESSION_ARGS};
use crate::update;
use anyhow::Result;
use std::net::IpAddr;
use std::path::Path;

struct Report {
    problems: usize,
}

impl Report {
    fn ok(&self, what: impl std::fmt::Display) {
        println!("ok  {what}");
    }

    /// A line about something optional: never a problem.
    fn note(&self, what: impl std::fmt::Display) {
        println!("note: {what}");
    }

    fn problem(&mut self, what: impl std::fmt::Display, fix: impl std::fmt::Display) {
        self.problems += 1;
        println!("PROBLEM  {what}: {fix}");
    }
}

/// Runs every check; returns whether all passed.
pub fn run(claude_dir: Option<&Path>) -> Result<bool> {
    let mut r = Report { problems: 0 };
    let home = crate::home::dir()?;
    let home_ok = check_home(&mut r, &home);
    if home_ok {
        check_daemon(&mut r, &home);
        check_page(&r, &home);
        check_update(&r, &home);
    }
    check_grammars(&mut r);
    let cwd = std::env::current_dir()?;
    match crate::git::discover(&cwd) {
        Ok(c) if home_ok => check_repo(&mut r, &home, &c),
        Ok(_) => println!("skipped the repo checks: the Beacon home is not usable"),
        Err(_) => println!("skipped the repo checks: not inside a git worktree"),
    }
    let paths = settings::paths(claude_dir)?;
    check_mcp(&mut r, &paths.mcp);
    check_hooks(&mut r, &paths.settings);
    check_claude_md(&r, &claude_md::file(&paths.dir));
    check_agents(&r, &cwd, &paths.dir.join("agents"));
    Ok(r.problems == 0)
}

/// The agent definitions (the project's for `cwd`, and the user's in `user`) whose subagents
/// cannot call Beacon's tools, so the pre-tool hook gives them no brief (decision 0033). Which
/// tools an agent gets is the user's choice, so this is a note. Only the definition the hook
/// takes for each name counts (`agents::lacks_beacon`: the closest project folder's first,
/// else the user's), not one it shadows.
fn check_agents(r: &Report, cwd: &Path, user: &Path) {
    let mut dirs = agents::project_dirs(cwd);
    dirs.push(user.to_path_buf());
    let mut names = std::collections::HashSet::new();
    let all: Vec<agents::Definition> = dirs
        .iter()
        .flat_map(|d| agents::definitions(d))
        .filter(|d| names.insert(d.name.clone()))
        .collect();
    let without: Vec<String> = all
        .iter()
        .filter(|d| !d.beacon)
        .map(|d| format!("{} ({})", d.name, d.path.display()))
        .collect();
    if without.is_empty() {
        r.ok(format!(
            "no agent definition shuts out Beacon's tools ({} found)",
            all.len()
        ));
        return;
    }
    let tools: Vec<String> = agents::BRIEF_TOOLS
        .iter()
        .map(|t| format!("{}{t}", crate::caller::TOOL_PREFIX))
        .collect();
    r.note(format!(
        "{} of {} agent definitions cannot call Beacon's tools, so their subagents get no Beacon \
         brief: {}; to let them, add {} to their tools: and leave Beacon out of their \
         disallowedTools:",
        without.len(),
        all.len(),
        without.join(", "),
        tools.join(", ")
    ));
}

/// Whether a newer release of Beacon exists, from the daemon's stored check (decision 0057);
/// when there is none or it is older than `update::STALE`, and checks are on, doctor checks
/// once itself. Never a problem.
fn check_update(r: &Report, home: &Path) {
    let url = update::url();
    let mut stored = update::load(home);
    if let Some(url) = &url
        && stored
            .as_ref()
            .is_none_or(|s| update::now() - s.checked > update::STALE)
    {
        stored = Some(update::check(home, url).0);
    }
    match update::doctor_line(stored.as_ref(), env!("CARGO_PKG_VERSION"), url.is_some()) {
        (true, line) => r.ok(line),
        (false, line) => r.note(line),
    }
}

/// Beacon's section in the user's CLAUDE.md is optional (decision 0042), so no state of it is a
/// problem.
fn check_claude_md(r: &Report, file: &Path) {
    let d = file.display();
    match claude_md::check(file) {
        Ok(State::Current) => r.ok(format!("Beacon's section in {d} is current")),
        Ok(State::Older) => r.note(format!(
            "Beacon's section in {d} is older than this build's text: run beacon init to update it"
        )),
        Ok(State::HandWritten) => r.note(format!(
            "{d} has a section headed like Beacon's without Beacon's markers; beacon init offers \
             to replace it with the marked one, or to add the marked one at the end when it \
             holds text that is not Beacon's"
        )),
        Ok(State::Absent) => r.note(format!(
            "no Beacon section in {d} (optional; beacon init offers it)"
        )),
        Err(e) => r.note(format!("cannot check Beacon's section in {d}: {e:#}")),
    }
}

fn check_home(r: &mut Report, home: &Path) -> bool {
    if !home.is_dir() {
        r.problem(
            format!("Beacon home {} does not exist", home.display()),
            "run beacon init",
        );
        return false;
    }
    let probe = home.join(".doctor-probe");
    let writable = std::fs::write(&probe, b"").is_ok();
    let _ = std::fs::remove_file(&probe);
    if !writable {
        r.problem(
            format!("Beacon home {} is not writable", home.display()),
            "fix its permissions",
        );
        return false;
    }
    r.ok(format!("Beacon home {} is writable", home.display()));
    let db = home.join("state.db");
    let opened = crate::state::State::open_read_only(&db).and_then(|s| match s {
        Some(s) => Ok(Some(s.conn().pragma_query_value(
            None,
            "user_version",
            |row| row.get::<_, i64>(0),
        )?)),
        None => Ok(None),
    });
    match opened {
        Ok(Some(v)) => r.ok(format!("state.db opens (version {v})")),
        Ok(None) => r.ok("state.db not created yet (the first call creates it)"),
        Err(e) => r.problem(
            format!("state.db does not open ({e:#})"),
            "move it aside; the notes and ledger in it are lost",
        ),
    }
    true
}

fn check_daemon(r: &mut Report, home: &Path) {
    let ping = crate::client::Client::connect(home)
        .and_then(|mut c| c.call("ping", serde_json::Value::Null));
    match ping {
        Err(e) => r.problem(
            format!("the daemon does not answer ({e:#})"),
            "see <home>/daemon.log, then run beacon daemon --stop",
        ),
        Ok(p) => {
            let theirs: Option<ExeStamp> = serde_json::from_value(p["exe_stamp"].clone()).ok();
            if theirs.is_some() && theirs == ExeStamp::current().ok() {
                r.ok(format!(
                    "the daemon answers (pid {}) and runs this build",
                    p["pid"]
                ));
            } else {
                r.problem(
                    "the daemon runs another build",
                    "run beacon daemon --stop; the next call starts this one",
                );
            }
        }
    }
}

/// Whether the page answers on the machine's LAN address, and on Windows whether the firewall
/// rule docs/ui.md gives allows its port. Other computers cannot be tried from here, so none of
/// it is a problem: the LAN is optional (decision 0043).
fn check_page(r: &Report, home: &Path) {
    let Some(port) = crate::ui::remembered_port(home) else {
        r.note("the page is not served (beacon ui starts it)");
        return;
    };
    let Some(ip) = crate::ui::lan_address() else {
        r.note("this machine has no LAN address: the page is reachable from this machine only");
        return;
    };
    let addr = format!("http://{ip}:{port}/");
    let wait = std::time::Duration::from_secs(2);
    if std::net::TcpStream::connect_timeout(&(ip, port).into(), wait).is_err() {
        r.note(format!("the page does not answer on {addr} (yet)"));
        return;
    }
    let exe = std::env::current_exe().unwrap_or_default();
    r.note(match crate::desktop::firewall_rules() {
        Ok((rules, profiles)) => {
            let own = crate::desktop::interface_prefixes();
            firewall_note(ip.into(), port, &exe, &rules, &profiles, &own)
        }
        Err(_) => format!(
            "the page answers on {addr} from this machine, read-only for other computers; \
             whether a firewall lets them in cannot be told from here"
        ),
    });
}

/// The inbound rules of `netsh advfirewall firewall show rule name=all dir=in verbose`, each
/// as its `Field: value` lines (a `Rule Name:` line starts the next rule).
fn netsh_rules(text: &str) -> Vec<Vec<(&str, &str)>> {
    let mut rules: Vec<Vec<(&str, &str)>> = Vec::new();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if key == "Rule Name" {
            rules.push(Vec::new());
        }
        if let Some(rule) = rules.last_mut() {
            rule.push((key, value));
        }
    }
    rules
}

/// The value of `key` in one rule of `netsh_rules`, empty when the rule has none.
fn get<'a>(rule: &[(&'a str, &'a str)], key: &str) -> &'a str {
    rule.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(key))
        .map(|&(_, v)| v)
        .unwrap_or("")
}

/// Whether a firewall port list (`Any`, `29033`, `29000-29999`, `80,443`) contains `port`.
fn ports_contain(spec: &str, port: u16) -> bool {
    spec.split(',').map(str::trim).any(|p| {
        p.eq_ignore_ascii_case("any")
            || match p.split_once('-') {
                Some((a, b)) => matches!(
                    (a.trim().parse::<u16>(), b.trim().parse::<u16>()),
                    (Ok(a), Ok(b)) if (a..=b).contains(&port)
                ),
                None => p.parse() == Ok(port),
            }
    })
}

/// How much of the LAN's traffic to the page a firewall rule covers, by its `RemoteIP`,
/// `LocalIP` and `InterfaceTypes` (second look W5): all of it, some of it, or none; with the
/// limits that are not `Any` as text (`remote addresses 203.0.113.7/32`).
#[derive(Debug, PartialEq)]
enum Reach {
    All,
    Some(String),
    None(String),
}

/// An address list entry of a rule (`10.0.0.5`, `10.0.0.0/8`, `10.0.0.0/255.0.0.0`,
/// `10.0.0.1-10.0.0.9`, an IPv6 one) as its first and last address, each as (IPv6, bits); `None`
/// for a keyword or any other text.
fn address_span(entry: &str) -> Option<((bool, u128), (bool, u128))> {
    let bits = |ip: IpAddr| match ip.to_canonical() {
        IpAddr::V4(v4) => (false, u128::from(u32::from(v4))),
        IpAddr::V6(v6) => (true, v6.to_bits()),
    };
    if let Some((a, b)) = entry.split_once('-') {
        return Some((bits(a.trim().parse().ok()?), bits(b.trim().parse().ok()?)));
    }
    let (addr, len) = match entry.split_once('/') {
        Some((a, m)) => {
            let a: IpAddr = a.trim().parse().ok()?;
            let len = match m.trim().parse::<u32>() {
                Ok(n) => n,
                Err(_) => match m.trim().parse::<IpAddr>().ok()? {
                    IpAddr::V4(mask) => u32::from(mask).count_ones(),
                    IpAddr::V6(mask) => mask.to_bits().count_ones(),
                },
            };
            (a, len)
        }
        None => (entry.trim().parse().ok()?, 128),
    };
    let (v6, value) = bits(addr);
    let width = if v6 { 128 } else { 32 };
    let host = (u128::MAX >> (128 - width))
        .checked_shr(len.min(width))
        .unwrap_or(0);
    Some(((v6, value & !host), (v6, (value & !host) | host)))
}

/// Whether the entry `entry` of a rule's address list holds any address of the prefix `net`.
/// `None` when the entry is not an address, subnet or range.
fn entry_overlaps(entry: &str, (net, len): (IpAddr, u8)) -> Option<bool> {
    let (lo, hi) = address_span(entry)?;
    let (first, last) = address_span(&format!("{net}/{len}"))?;
    Some(lo.0 == first.0 && hi.0 == first.0 && lo.1 <= last.1 && hi.1 >= first.1)
}

/// How much of the LAN's traffic to the page at `ip` one rule covers (`Reach`); `lan`: the
/// ranges that count as the LAN (`ui::lan_prefixes`). Remote addresses: `Any` and
/// `LocalSubnet` cover all of it, `Internet` none, an address, subnet or range some when it
/// holds a LAN address and none otherwise, another keyword some. Local addresses: `Any` all, a
/// list holding `ip` some, else none. Interface types: `Any` all, `RemoteAccess` alone none,
/// else some (which type the LAN uses is not known here).
fn reach(rule: &[(&str, &str)], ip: IpAddr, lan: &[(IpAddr, u8)]) -> Reach {
    let any = |v: &str| v.is_empty() || v.eq_ignore_ascii_case("any");
    let entries = |v: &str| -> Vec<String> {
        v.split(',')
            .map(|e| e.trim().to_string())
            .filter(|e| !e.is_empty())
            .collect()
    };
    // 2: all, 1: some, 0: none.
    let remote = get(rule, "RemoteIP");
    let remote_reach = if any(remote) {
        2
    } else {
        let one = |e: &String| {
            if e.eq_ignore_ascii_case("localsubnet") {
                2
            } else if e.eq_ignore_ascii_case("internet") {
                0
            } else {
                match lan
                    .iter()
                    .map(|&p| entry_overlaps(e, p))
                    .collect::<Option<Vec<_>>>()
                {
                    Some(hits) => u8::from(hits.contains(&true)),
                    None => 1,
                }
            }
        };
        entries(remote).iter().map(one).max().unwrap_or(2)
    };
    let local = get(rule, "LocalIP");
    let local_reach = if any(local) {
        2
    } else {
        let holds = |e: &String| entry_overlaps(e, (ip, if ip.is_ipv4() { 32 } else { 128 }));
        u8::from(entries(local).iter().any(|e| holds(e) != Some(false)))
    };
    let types = get(rule, "InterfaceTypes");
    let types_reach = if any(types) {
        2
    } else {
        let remote_only = entries(types)
            .iter()
            .all(|t| t.eq_ignore_ascii_case("remoteaccess"));
        u8::from(!remote_only)
    };
    let mut limits = Vec::new();
    for (what, v) in [
        ("remote addresses", remote),
        ("local addresses", local),
        ("interface types", types),
    ] {
        if !any(v) {
            limits.push(format!("{what} {v}"));
        }
    }
    let limits = limits.join(" and ");
    match remote_reach.min(local_reach).min(types_reach) {
        0 => Reach::None(limits),
        1 => Reach::Some(limits),
        _ if limits.is_empty() => Reach::All,
        // `LocalSubnet`: the LAN, but worth naming.
        _ => Reach::Some(limits),
    }
}

/// `beacon doctor`'s note on the Windows firewall (sixth audit N6), from `netsh`'s text: whether
/// the rule docs/ui.md gives (`ui::FIREWALL_RULE`) is enabled, inbound, Allow, for TCP, for a
/// local port list containing `port`, for any program or `exe`, and for every profile in use
/// (`profiles`: `netsh advfirewall show currentprofile`); and every enabled inbound Block rule
/// for `exe` or the port, which wins over any Allow rule. `netsh` writes in the system's
/// language; a text with no English `Rule Name:` lines cannot be read and says so.
///
/// Second look W5: a rule counts only for the LAN traffic its remote addresses, local addresses
/// and interface types cover (`reach`, against the page's LAN address `ip` and this machine's
/// interface prefixes `own`): a Block rule for outside addresses only does not drop the LAN, an
/// Allow rule for outside addresses only does not let it in, and a rule covering part of it is
/// named `limited to …`.
pub fn firewall_note(
    ip: IpAddr,
    port: u16,
    exe: &Path,
    rules: &str,
    profiles: &str,
    own: &[(IpAddr, u8)],
) -> String {
    let name = crate::ui::FIREWALL_RULE;
    let addr = match ip {
        IpAddr::V4(v4) => format!("http://{v4}:{port}/"),
        IpAddr::V6(v6) => format!("http://[{v6}]:{port}/"),
    };
    let lan = crate::ui::lan_prefixes(own);
    let reach = |rule: &[(&str, &str)]| reach(rule, ip, &lan);
    let rules = netsh_rules(rules);
    let here =
        format!("the page answers on {addr} from this machine, read-only for other computers");
    if rules.is_empty() {
        return format!(
            "{here}; netsh's list of firewall rules could not be read (not in English?), so \
             whether other computers get in cannot be told from here"
        );
    }
    // The profiles in use: `Private Profile Settings:` and the like.
    let in_use: Vec<String> = profiles
        .lines()
        .filter_map(|l| l.trim().strip_suffix("Profile Settings:"))
        .filter_map(|l| l.split_whitespace().next())
        .map(str::to_ascii_lowercase)
        .collect();
    let exe_text = exe.to_string_lossy().replace('/', "\\");
    let is =
        |rule: &[(&str, &str)], key: &str, want: &str| get(rule, key).eq_ignore_ascii_case(want);
    let any_or =
        |v: &str, want: &str| v.eq_ignore_ascii_case("any") || v.eq_ignore_ascii_case(want);
    let program = |rule: &[(&str, &str)]| {
        let p = get(rule, "Program");
        p.is_empty() || any_or(&p.replace('/', "\\"), &exe_text)
    };
    let for_profile = |rule: &[(&str, &str)], profile: &str| {
        get(rule, "Profiles")
            .split(',')
            .any(|p| any_or(p.trim(), profile))
    };
    let applies = |rule: &[(&str, &str)]| {
        is(rule, "Enabled", "Yes")
            && is(rule, "Direction", "In")
            && any_or(get(rule, "Protocol"), "TCP")
            && program(rule)
            && ports_contain(get(rule, "LocalPort"), port)
            && (in_use.is_empty() || in_use.iter().any(|p| for_profile(rule, p)))
    };
    let mut all_dropped = false;
    let blocks: Vec<String> = rules
        .iter()
        .filter(|r| is(r, "Action", "Block") && applies(r))
        .filter_map(|r| {
            let rule = get(r, "Rule Name");
            match reach(r) {
                Reach::All => {
                    all_dropped = true;
                    Some(format!("{rule:?}"))
                }
                Reach::Some(limits) => Some(format!("{rule:?} (limited to {limits})")),
                Reach::None(_) => None,
            }
        })
        .collect();
    if !blocks.is_empty() {
        let who = if all_dropped {
            "other computers are dropped"
        } else {
            "the computers it covers are dropped"
        };
        return format!(
            "{here}, but the firewall rule {} blocks it, and a Block rule wins over any Allow \
             rule: {who}; docs/ui.md says how to find and remove it",
            blocks.join(", ")
        );
    }
    let page: Vec<&Vec<(&str, &str)>> = rules
        .iter()
        .filter(|r| get(r, "Rule Name") == name)
        .collect();
    if page.is_empty() {
        return format!(
            "{here}, but Windows Defender Firewall has no rule {name:?}: other computers are \
             probably dropped; docs/ui.md has the command to run as administrator"
        );
    }
    let allows = |r: &[(&str, &str)]| is(r, "Action", "Allow") && any_or(get(r, "Protocol"), "TCP");
    let good: Vec<&&Vec<(&str, &str)>> = page
        .iter()
        .filter(|r| allows(r) && applies(r) && !matches!(reach(r), Reach::None(_)))
        .collect();
    let missing: Vec<&String> = in_use
        .iter()
        .filter(|p| !good.iter().any(|r| for_profile(r, p)))
        .collect();
    if !good.is_empty() && missing.is_empty() {
        let limits: Vec<String> = good
            .iter()
            .filter_map(|r| match reach(r) {
                Reach::Some(l) => Some(l),
                _ => None,
            })
            .collect();
        if limits.len() < good.len() {
            return format!(
                "{here}; the firewall rule {name:?} allows its port, so they get in unless a \
                 rule outside Windows Defender Firewall blocks them"
            );
        }
        return format!(
            "{here}; the firewall rule {name:?} allows its port, limited to {}, so the \
             computers it covers get in unless a rule outside Windows Defender Firewall blocks \
             them",
            limits.join("; ")
        );
    }
    let why = if !good.is_empty() {
        let names: Vec<&str> = missing.iter().map(|p| p.as_str()).collect();
        format!(
            "is not for the {} network profile in use",
            names.join(" and ")
        )
    } else {
        let r = page[0];
        if !is(r, "Enabled", "Yes") {
            "is disabled".to_string()
        } else if !is(r, "Direction", "In") || !allows(r) {
            "is not an inbound Allow rule for TCP".to_string()
        } else if !ports_contain(get(r, "LocalPort"), port) {
            format!("is not for port {port}")
        } else if !program(r) {
            "is for another program".to_string()
        } else if let Reach::None(limits) = reach(r) {
            format!("is limited to {limits}, which holds no computer on the LAN")
        } else {
            "is not for the network profile in use".to_string()
        }
    };
    format!(
        "{here}, but the firewall rule {name:?} {why}: other computers are probably dropped; \
         docs/ui.md has the commands"
    )
}

fn check_grammars(r: &mut Report) {
    let mut ex = crate::index::Extractor::default();
    for (name, path, src) in [
        (
            "TypeScript",
            "doctor.ts",
            "export function probe(): number { return 1; }\n",
        ),
        (
            "TSX",
            "doctor.tsx",
            "export function Probe() { return <div />; }\n",
        ),
        ("Rust", "doctor.rs", "pub fn probe() -> u32 {\n    1\n}\n"),
        ("Python", "doctor.py", "def probe():\n    return 1\n"),
        (
            "PHP",
            "doctor.php",
            "<?php\nfunction probe() {\n    return 1;\n}\n",
        ),
        ("Shell", "doctor.sh", "probe() {\n  echo 1\n}\n"),
        ("SQL", "doctor.sql", "CREATE TABLE probe (id integer);\n"),
    ] {
        let found = ex
            .extract(path, src.as_bytes())
            .symbols
            .iter()
            .any(|s| s.name.eq_ignore_ascii_case("probe"));
        if found {
            r.ok(format!("the {name} grammar parses"));
        } else {
            r.problem(
                format!("the {name} grammar found nothing in a sample"),
                "rebuild Beacon",
            );
        }
    }
}

/// The read gate's state for the repo (decision 0048, "The switch") and what sets it.
fn read_gate_line(
    list: &crate::registry::List,
    profile: Option<&crate::profile::Loaded>,
) -> String {
    let on = crate::gate::enabled(list, profile);
    if profile.is_some_and(|l| l.profile.hooks.read_gate.is_some()) {
        format!(
            "read gate: {} for this repo (its profile's [hooks] read_gate; {} in the repo list)",
            if on { "on" } else { "off" },
            list.read_gate.name()
        )
    } else if on {
        "read gate: on".to_string()
    } else {
        "read gate: off (read_gate in the repo list)".to_string()
    }
}

fn check_repo(r: &mut Report, home: &Path, c: &crate::git::Checkout) {
    let found = crate::profile::find(home, c);
    let profile = found.as_ref().ok().and_then(Option::as_ref);
    match crate::registry::load(home) {
        Ok(list) => {
            let name = crate::repo::name_from(profile, c);
            match crate::registry::refusal(&list, &c.common_dir, &name) {
                Some(line) => println!("note: {line}"),
                None => {
                    r.ok(format!(
                        "repo state: {}",
                        crate::repo::state_line(&list, &c.common_dir)
                    ));
                    // A profile that does not parse is reported below.
                    if found.is_ok() {
                        r.ok(read_gate_line(&list, profile));
                    }
                }
            }
        }
        Err(e) => r.problem(
            format!("the repo list does not parse ({e:#})"),
            "fix that file",
        ),
    }
    // `status` answers from the store without refreshing it.
    // The same connection asks `offers` below.
    let status = crate::client::Client::connect(home).and_then(|mut client| {
        let status = client.call("status", serde_json::json!({"cwd": c.root.as_str()}))?;
        Ok((client, status))
    });
    let (mut client, status) = match status {
        Ok((client, v)) => (client, v.as_str().unwrap_or_default().to_string()),
        Err(e) => {
            r.problem(
                format!("the daemon cannot answer for {} ({e:#})", c.root),
                "fix the error above",
            );
            return;
        }
    };
    let line = |key: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(key))
            .map(str::to_string)
    };
    if status.contains("never synced") {
        r.problem(format!("{} was never indexed", c.root), "run beacon index");
    } else {
        let pending = line("blobs: ")
            .and_then(|b| {
                b.split(", ")
                    .find_map(|p| p.strip_suffix(" not yet indexed").map(str::to_string))
            })
            .unwrap_or_else(|| "?".to_string());
        r.ok(format!(
            "{} is indexed; {pending} contents not yet indexed",
            c.root
        ));
        for l in status.lines().filter(|l| l.starts_with("left out ")) {
            println!("note: {l}");
        }
        // The tools an MCP process started here offers (decision 0010); a paused or ignored
        // repo's answer is its refusal, said above.
        let offers = client.call("offers", serde_json::json!({"cwd": c.root.as_str()}));
        if let Ok(v) = offers
            && v.is_object()
        {
            r.ok(crate::mcp::offered_line(&crate::mcp::left_out(&v)));
        }
    }
    let loaded = match found {
        Ok(Some(l)) => l,
        Ok(None) => {
            r.problem("no profile", "run beacon init");
            return;
        }
        Err(e) => {
            r.problem(format!("a profile does not parse ({e:#})"), "fix that file");
            return;
        }
    };
    r.ok(format!("profile {} parses", loaded.file.display()));
    match loaded.profile.modules.adapter {
        None => r.ok("no module adapter"),
        Some(a) => {
            let count = line("modules: ")
                .and_then(|m| m.split(' ').next().and_then(|n| n.parse::<usize>().ok()))
                .unwrap_or(0);
            if count == 0 {
                r.problem(
                    format!("the {} adapter found no modules", a.name()),
                    "fix [modules] in the profile",
                );
            } else {
                r.ok(format!("{count} modules ({})", a.name()));
            }
        }
    }
    if let Some(source) = &loaded.profile.schema.source {
        if Path::new(&c.root).join(source).is_file() {
            r.ok(format!("schema source {source} exists"));
        } else {
            r.problem(
                format!("schema source {source} is not a file of the worktree"),
                "fix [schema] source in the profile",
            );
        }
    }
}

fn load(r: &mut Report, path: &Path) -> Option<Doc> {
    match Doc::load(path) {
        Ok(d) => Some(d),
        Err(e) => {
            r.problem(format!("{} ({e:#})", path.display()), "fix the file");
            None
        }
    }
}

fn check_mcp(r: &mut Report, file: &Path) {
    let Some(doc) = load(r, file) else { return };
    let Some(entry) = settings::mcp_server(&doc) else {
        r.problem(
            format!("no MCP server `beacon` in {}", file.display()),
            "run beacon init",
        );
        return;
    };
    if !settings::runs_beacon(entry, &settings::MCP_ARGS) {
        r.problem(
            format!(
                "the MCP server `beacon` in {} runs `{}`, which does not run Beacon",
                file.display(),
                settings::describe(entry)
            ),
            "rename or remove that entry, then run beacon init",
        );
        return;
    }
    let command = entry["command"].as_str().unwrap_or_default();
    if !Path::new(command).is_file() {
        r.problem(
            format!("the MCP server `beacon` runs {command:?}, which does not exist"),
            "run beacon init from the Beacon you want to use",
        );
        return;
    }
    r.ok(format!("MCP server `beacon` in {}", file.display()));
    let same = std::env::current_exe()
        .ok()
        .and_then(|e| std::fs::canonicalize(e).ok())
        == std::fs::canonicalize(command).ok();
    if !same {
        println!("note: the MCP server `beacon` runs {command}, not this executable");
    }
}

fn check_hooks(r: &mut Report, file: &Path) {
    let Some(doc) = load(r, file) else { return };
    let fix = "run beacon init";
    match settings::beacon_hooks(&doc, "SessionStart", &SESSION_ARGS).first() {
        None => r.problem(format!("no SessionStart hook in {}", file.display()), fix),
        Some((group, _)) if covers_resume(group["matcher"].as_str().unwrap_or_default()) => r
            .problem(
                "the SessionStart hook also runs on resume",
                "run beacon init to set its matcher",
            ),
        Some(_) => r.ok("SessionStart hook (not on resume)"),
    }
    match settings::beacon_hooks(&doc, "PostToolUse", &POST_ARGS).first() {
        None => r.problem(format!("no PostToolUse hook in {}", file.display()), fix),
        Some((_, h)) if h["async"] != serde_json::Value::Bool(true) => r.problem(
            "the PostToolUse hook does not run in the background",
            "run beacon init to mark it async",
        ),
        Some(_) => r.ok("PostToolUse hook (in the background)"),
    }
    // As `init` sees it: one group exactly as it writes it, else it rewrites it.
    match settings::beacon_hooks(&doc, "PreToolUse", &PRE_ARGS).as_slice() {
        [] => r.problem(format!("no PreToolUse hook in {}", file.display()), fix),
        [_, _, ..] => r.problem(
            "the PreToolUse hook is installed more than once, so each call runs it twice",
            "run beacon init to keep one",
        ),
        [(_, h)] if h["async"] == serde_json::Value::Bool(true) => r.problem(
            "the PreToolUse hook runs in the background, so its answer is never used",
            "run beacon init to set it",
        ),
        [(_, h)] if h["timeout"].as_u64() != Some(settings::PRE_TIMEOUT) => r.problem(
            "the PreToolUse hook has no short timeout",
            "run beacon init to set it",
        ),
        [(group, _)] if group["matcher"].as_str() != Some(settings::PRE_MATCHER) => {
            // An install from before decision 0044 has a matcher without Beacon's own tools.
            let m = group["matcher"].as_str().unwrap_or_default();
            let older = !(m.is_empty() || m == "*" || m.contains(crate::caller::TOOL_PREFIX));
            let why = match older {
                true => {
                    "; it leaves out Beacon's own tools, so a subagent or session working in \
                     another worktree gets answers for the session's folder"
                }
                false => "",
            };
            r.problem(
                format!(
                    "the PreToolUse hook's matcher is {}, not {}{why}",
                    group["matcher"],
                    settings::PRE_MATCHER
                ),
                "run beacon init to set it",
            )
        }
        [(group, h)] if **group != settings::pre_group(&exe_of(h)) => r.problem(
            "the PreToolUse hook's group is not the one beacon init writes",
            "run beacon init to rewrite it",
        ),
        [_] => r.ok("PreToolUse hook (short timeout)"),
    }
    // Decision 0084: the stop hook's three entries as `init` writes them, else it rewrites them;
    // the one for failed commands (decision 0085) too, whose lack is a note, since only `init`
    // writes it.
    type Group = fn(&str) -> serde_json::Value;
    let (stops, runs) = ("short timeout", "in the background");
    let entries: [(&str, &str, Group, &str); 4] = [
        ("Stop", "Stop", settings::stop_group, stops),
        ("SubagentStop", "SubagentStop", settings::stop_group, stops),
        (
            "PreToolUse",
            "SubagentHandback",
            settings::handback_group,
            stops,
        ),
        (FAILURE_EVENT, FAILURE_EVENT, settings::failure_group, runs),
    ];
    for (event, name, group_of, how) in entries {
        let older = !settings::beacon_hooks(&doc, event, &OLD_STOP_ARGS).is_empty();
        match settings::beacon_hooks(&doc, event, &POST_ARGS).as_slice() {
            [] if older => r.problem(
                format!("the {name} hook runs `beacon hook stop`, which builds before it reject"),
                "run beacon init to rewrite it",
            ),
            [] if event == FAILURE_EVENT => {
                if let Some(note) = settings::failure_hook_note(&doc) {
                    r.note(note);
                }
            }
            [] => r.problem(format!("no {name} hook in {}", file.display()), fix),
            [_, _, ..] => r.problem(
                format!("the {name} hook is installed more than once"),
                "run beacon init to keep one",
            ),
            [(group, h)] if **group != group_of(&exe_of(h)) => r.problem(
                format!("the {name} hook's group is not the one beacon init writes"),
                "run beacon init to rewrite it",
            ),
            [_] => r.ok(format!("{name} hook ({how})")),
        }
    }
    for (event, args) in settings::HOOKS {
        for (_, h) in settings::beacon_hooks(&doc, event, &args) {
            let exe = exe_of(h);
            if !Path::new(&exe).is_file() {
                r.problem(
                    format!("the {event} hook runs {exe:?}, which does not exist"),
                    "run beacon init from the Beacon you want to use",
                );
            }
        }
    }
}

/// The executable a hook handler runs.
fn exe_of(handler: &serde_json::Value) -> String {
    settings::program(handler)
        .map(|(exe, _)| exe)
        .unwrap_or_default()
}

/// Whether a `SessionStart` matcher lets `resume` through: empty or `*` matches everything,
/// a list matches its items, anything else is treated as a regular expression that does when
/// it names `resume` or uses `.`.
fn covers_resume(matcher: &str) -> bool {
    let m = matcher.trim();
    if m.is_empty() || m == "*" {
        return true;
    }
    let plain = m
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "_- ,|".contains(c));
    if plain {
        return m.split(['|', ',']).any(|w| w.trim() == "resume");
    }
    m.contains("resume") || m.contains('.')
}
