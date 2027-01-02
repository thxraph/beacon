use beacon::cli::{Cli, Command, GraphCommand, HookEvent, NoteKind, RepoCommand, Stats};
use beacon::json::Code;
use beacon::report::{iso, report_file};
use clap::{CommandFactory, Parser, ValueEnum};
use serde_json::{Value, json};
use std::path::PathBuf;
use time::{Duration, OffsetDateTime};

/// The status a shell gives a process its closed pipe stopped (128 + SIGPIPE).
const CLOSED_PIPE: i32 = 141;

/// Ends the process quietly with `CLOSED_PIPE` when a print to stdout fails because the reader
/// closed the pipe (`beacon graph map --json | head`): `println!` panics then, and every command
/// prints through it. Any other panic is reported as before.
fn quiet_on_closed_pipe() {
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let payload = info.payload();
        let text = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied())
            .unwrap_or_default();
        // `failed printing to stdout: <the io error> (os error N)`
        let os_error = text
            .strip_prefix("failed printing to stdout: ")
            .and_then(|e| e.rsplit_once("(os error "))
            .and_then(|(_, n)| n.strip_suffix(')')?.parse::<i32>().ok());
        if os_error.is_some_and(|n| {
            std::io::Error::from_raw_os_error(n).kind() == std::io::ErrorKind::BrokenPipe
        }) {
            std::process::exit(CLOSED_PIPE);
        }
        report(info);
    }));
}

fn main() {
    quiet_on_closed_pipe();
    let cli = match Cli::try_parse() {
        Ok(cli) => cli,
        Err(e) => {
            use clap::error::ErrorKind::{DisplayHelp, DisplayVersion};
            // Asked for JSON: bad arguments are the contract's `invalid` answer, also when one is
            // not Unicode (tenth audit J4).
            if asks_json() && !matches!(e.kind(), DisplayHelp | DisplayVersion) {
                let text = e.to_string();
                let first = text.lines().next().unwrap_or_default();
                emit(beacon::json::error(
                    Code::Invalid,
                    first.strip_prefix("error: ").unwrap_or(first),
                ));
            }
            e.exit()
        }
    };
    // A build under `target/` refuses the user's own home (decision 0053); the hooks stay
    // silent instead (their `home::dir` fails), and `upgrade` is how such a build installs.
    if !matches!(cli.command, Command::Upgrade { .. } | Command::Hook { .. })
        && let Err(e) = beacon::home::guard()
    {
        if asks_json() {
            emit(beacon::json::error(Code::Failed, format!("{e:#}")));
        }
        eprintln!("beacon: {e:#}");
        std::process::exit(1);
    }
    match cli.command {
        Command::Init {
            claude_dir,
            yes,
            no_install,
            uninstall,
            claude_md,
            no_claude_md,
        } => {
            let opts = beacon::init::Options {
                claude_dir,
                yes,
                no_install,
                uninstall,
                claude_md: (claude_md || no_claude_md).then_some(claude_md),
            };
            exit_on_error("init", beacon::init::run(&opts))
        }
        Command::Index => exit_on_error("index", call("index", json!({}))),
        Command::Status { json: true, .. } => emit(status_json()),
        Command::Status { sizes: true, .. } => exit_on_error("status", print_sizes()),
        Command::Status { .. } => {
            let result = call("status", json!({}));
            println!("{}", daemon_status());
            exit_on_error("status", result)
        }
        Command::Locate {
            query,
            module,
            kind,
            budget,
        } => {
            let kind = kind.and_then(|k| k.to_possible_value().map(|v| v.get_name().to_string()));
            let params = json!({"text": query, "module": module, "kind": kind, "budget": budget});
            exit_on_error("locate", call("locate", params))
        }
        Command::Occurrences {
            text,
            regex,
            path,
            glob,
            case,
            mode,
            context,
            budget,
            json,
        } => {
            let name =
                |v: Option<clap::builder::PossibleValue>| v.map(|v| v.get_name().to_string());
            let params = json!({"text": text, "regex": regex, "path": path, "glob": glob,
                "case": name(case.and_then(|c| c.to_possible_value())),
                "mode": name(mode.and_then(|m| m.to_possible_value())),
                "context": context, "budget": budget});
            if json {
                emit(call_json("occurrences", params));
            }
            exit_on_error("occurrences", call("occurrences", params))
        }
        Command::Pack {
            name,
            mut items,
            card,
            budget,
            save,
            note,
            remove,
            proposals,
            approve,
            as_name,
        } => {
            let usage = if save.is_some() {
                items.splice(0..0, name.clone());
                items.is_empty().then_some("--save needs at least one item")
            } else if !items.is_empty() {
                Some("items are given only with --save")
            } else if note.is_some() && approve.is_none() {
                Some("--note goes with --save or --approve")
            } else {
                None
            };
            if let Some(msg) = usage {
                let mut cli = Cli::command();
                cli.build();
                let pack = cli.find_subcommand_mut("pack").expect("pack is a command");
                pack.error(clap::error::ErrorKind::ArgumentConflict, msg)
                    .exit();
            }
            let name = if approve.is_some() { as_name } else { name };
            let params = json!({"name": name, "card": card, "budget": budget, "save": save,
                "note": note, "items": items, "remove": remove, "proposals": proposals,
                "approve": approve});
            exit_on_error("pack", call("pack", params))
        }
        Command::Read {
            target,
            symbol,
            and,
            budget,
            again,
        } => {
            let params = json!({"target": target, "symbol": symbol, "targets": and,
                "budget": budget, "again": again});
            exit_on_error("read", call("read", params))
        }
        Command::Schema { name, budget } => {
            let params = json!({"name": name, "budget": budget});
            exit_on_error("schema", call("schema", params))
        }
        Command::Brief { text } => {
            exit_on_error("brief", call("brief", json!({ "text": text.join(" ") })))
        }
        Command::Impact {
            target,
            changed,
            base,
            budget,
            json,
        } => {
            let target = if changed {
                beacon::impact::CHANGED.to_string()
            } else {
                target.unwrap_or_default()
            };
            let params = json!({"target": target, "budget": budget, "base": base});
            if json {
                emit(call_json("impact", params));
            }
            exit_on_error("impact", call("impact", params))
        }
        Command::Run {
            budget,
            from_log,
            exit,
            timeout,
            json,
            command,
        } => {
            // clap gives both or neither.
            if let (Some(file), Some(code)) = (from_log, exit) {
                if json {
                    emit(beacon::run::from_log_json(&file, code));
                }
                match beacon::run::from_log(&file, code, budget) {
                    Ok(()) => std::process::exit(code),
                    Err(e) => {
                        eprintln!("beacon run: {e:#}");
                        std::process::exit(2);
                    }
                }
            }
            let timeout = timeout.map(std::time::Duration::from_secs);
            if json {
                emit(match beacon::home::dir() {
                    Ok(home) => beacon::run::run_json(&home, &command, timeout),
                    Err(e) => beacon::json::error(Code::Failed, format!("{e:#}")),
                });
            }
            match beacon::home::dir()
                .and_then(|home| beacon::run::run(&home, &command, budget, timeout))
            {
                Ok(code) => std::process::exit(code),
                Err(e) => {
                    eprintln!("beacon run: {e:#}");
                    std::process::exit(1);
                }
            }
        }
        Command::Note {
            kind,
            text,
            module,
            pointer,
            list,
            delete,
            json,
            branch,
            since,
        } => {
            if json {
                let since = match since.as_deref().map(beacon::json::parse_time).transpose() {
                    Ok(s) => s,
                    Err(e) => emit(beacon::json::error(Code::Invalid, format!("{e:#}"))),
                };
                emit(call_json(
                    "note",
                    json!({"list": true, "branch": branch, "since": since}),
                ));
            }
            let usage = match kind {
                Some(NoteKind::Handoff) if module.is_some() => Some("a handoff takes no --module"),
                Some(NoteKind::Handoff) if text.is_none() && !pointer.is_empty() => {
                    Some("--pointer needs the handoff text")
                }
                Some(NoteKind::Decision | NoteKind::DeadEnd) if text.is_none() => {
                    Some("a decision or dead-end needs its text")
                }
                _ => None,
            };
            if let Some(msg) = usage {
                let mut cli = Cli::command();
                cli.build();
                let note = cli.find_subcommand_mut("note").expect("note is a command");
                note.error(clap::error::ErrorKind::MissingRequiredArgument, msg)
                    .exit();
            }
            let kind = kind.and_then(|k| k.to_possible_value().map(|v| v.get_name().to_string()));
            let params = json!({"kind": kind, "text": text, "module": module,
                "pointers": pointer, "list": list, "delete": delete});
            exit_on_error("note", call("note", params))
        }
        Command::Ledger {
            days,
            json,
            session,
            since,
        } => {
            if json {
                emit(ledger_json(&session, since.as_deref()));
            }
            exit_on_error("ledger", ledger(days))
        }
        Command::Bench {
            suite,
            task,
            arm,
            runs,
            keep,
        } => {
            let opts = beacon::bench::Options {
                suite,
                tasks: task,
                arm,
                runs,
                keep,
            };
            match beacon::bench::run(&opts) {
                Ok((path, summary)) => {
                    println!("{}", path.display());
                    println!("{summary}");
                }
                Err(e) => {
                    eprintln!("beacon bench: {e:#}");
                    std::process::exit(1);
                }
            }
        }
        Command::Baseline {
            logs,
            repo,
            days,
            out,
        } => {
            if let Err(e) = baseline(logs, repo, days, out) {
                eprintln!("beacon baseline: {e:#}");
                std::process::exit(1);
            }
        }
        Command::Misses {
            logs,
            repo,
            days,
            ranking,
            json,
        } => exit_on_error("misses", misses(logs, repo, days, ranking, json)),
        Command::Doctor { claude_dir } => match beacon::doctor::run(claude_dir.as_deref()) {
            Ok(true) => (),
            Ok(false) => std::process::exit(1),
            Err(e) => {
                eprintln!("beacon doctor: {e:#}");
                std::process::exit(1);
            }
        },
        Command::Upgrade {
            to,
            claude_dir,
            dry_run,
        } => exit_on_error(
            "upgrade",
            beacon::upgrade::run(&beacon::upgrade::Options {
                to,
                claude_dir,
                dry_run,
            }),
        ),
        Command::Serve { .. } => {
            exit_on_error("serve", beacon::home::dir().and_then(beacon::mcp::serve))
        }
        // An event this build does not know (a newer build's hook) does nothing (decision 0084).
        Command::Hook { event } => {
            if let Ok(event) = <HookEvent as clap::ValueEnum>::from_str(&event, false) {
                hook(event);
            }
        }
        Command::Repo { command } => exit_on_error("repo", repo(command)),
        Command::Stats {
            which,
            days,
            repo,
            json,
        } => exit_on_error("stats", stats(which, days, repo, json)),
        Command::Graph { which, json } => exit_on_error("graph", graph(which, json)),
        Command::Ui { no_open } => exit_on_error("ui", ui(no_open)),
        Command::Daemon { stop } => exit_on_error("daemon", daemon(stop)),
    }
}

/// Whether the command line asks for JSON (`--json` before any `--`).
fn asks_json() -> bool {
    std::env::args_os()
        .skip(1)
        .take_while(|a| a != "--")
        .any(|a| a == "--json")
}

/// Prints one JSON answer and exits: 1 for an error answer, else 0.
fn emit(answer: Value) -> ! {
    println!("{answer}");
    std::process::exit(i32::from(beacon::json::is_error(&answer)))
}

/// Sends one request for the current folder's worktree to the daemon (starting it if needed)
/// with `json` set, and returns its answer: the daemon gives the envelope, or the error answer
/// when the folder is in no worktree or the daemon cannot be reached.
fn call_json(method: &str, mut params: Value) -> Value {
    let cwd = match std::env::current_dir() {
        Ok(c) => c,
        Err(e) => return beacon::json::error(Code::Failed, e),
    };
    if let Err(e) = beacon::git::discover_fast(&cwd) {
        return beacon::json::error(Code::NotServed, format!("{e:#}"));
    }
    params["cwd"] = json!(cwd.to_string_lossy());
    params["json"] = json!(true);
    let home = match beacon::home::dir() {
        Ok(h) => h,
        Err(e) => return beacon::json::error(Code::Failed, format!("{e:#}")),
    };
    let mut client = match beacon::client::Client::connect(&home) {
        Ok(c) => c,
        Err(e) => return beacon::json::error(Code::Daemon, format!("{e:#}")),
    };
    match client.call(method, params) {
        Ok(answer) => answer,
        Err(e) if e.downcast_ref::<beacon::client::DaemonError>().is_some() => {
            beacon::json::error(Code::Failed, format!("{e:#}"))
        }
        Err(e) => beacon::json::error(Code::Daemon, format!("{e:#}")),
    }
}

/// `beacon status --json`: the build, whether the daemon runs (starting it if needed), and the
/// current folder's repo with its state and when the daemon last brought it up to date.
fn status_json() -> Value {
    let home = match beacon::home::dir() {
        Ok(h) => h,
        Err(e) => return beacon::json::error(Code::Failed, format!("{e:#}")),
    };
    let mut client = beacon::client::Client::connect(&home);
    let daemon = match &client {
        Ok(c) if c.started => "started",
        Ok(_) => "running",
        Err(_) => "unreachable",
    };
    match status_repo(&home, client.as_mut().ok()) {
        Ok(repo) => beacon::json::answer(json!({
            "version": env!("CARGO_PKG_VERSION"),
            "build": env!("BEACON_BUILD"),
            "daemon": daemon,
            "repo": repo,
        })),
        Err(e) => beacon::json::error(Code::Failed, format!("{e:#}")),
    }
}

/// The `repo` of `status --json`: `null` outside a worktree, else its name, its state in the
/// repo list (`ignored`: unlisted while unlisted repos are ignored) and, for a served repo the
/// daemon answers for, `indexed_at`. A list that cannot be read is read as the default list, as
/// the MCP process counts it as serving (tenth audit J5); the daemon then answers no time.
fn status_repo(
    home: &std::path::Path,
    client: Option<&mut beacon::client::Client>,
) -> anyhow::Result<Value> {
    use beacon::registry::{Policy, State};
    let cwd = std::env::current_dir()?;
    let Ok(checkout) = beacon::git::discover_fast(&cwd) else {
        return Ok(Value::Null);
    };
    let list = beacon::registry::load(home).unwrap_or_else(|e| {
        eprintln!("beacon status: {e:#}");
        beacon::registry::List::default()
    });
    let state = match (list.state(&checkout.common_dir), list.unlisted) {
        (State::Unlisted, Policy::Ignore) => "ignored",
        (s, _) => s.name(),
    };
    let indexed_at = match client {
        Some(c) if list.serves(&checkout.common_dir) => c
            .call(
                "status",
                json!({"cwd": cwd.to_string_lossy(), "json": true}),
            )
            .map_or(Value::Null, |v| v["indexed_at"].clone()),
        _ => Value::Null,
    };
    Ok(json!({
        "name": beacon::repo::name(home, &checkout),
        "state": state,
        "indexed_at": indexed_at,
    }))
}

/// `beacon ledger --json`: each session's figures from `<home>/state.db`, read directly,
/// from `since` (default the last 7 days); only `sessions` when any are given.
fn ledger_json(sessions: &[String], since: Option<&str>) -> Value {
    let since = match since {
        Some(s) => match beacon::json::parse_time(s) {
            Ok(t) => t,
            Err(e) => return beacon::json::error(Code::Invalid, format!("{e:#}")),
        },
        None => OffsetDateTime::now_utc().unix_timestamp() - 7 * 86_400,
    };
    beacon::json::wrap(beacon::home::dir().and_then(|home| {
        match beacon::state::State::open_read_only(&home.join("state.db"))? {
            Some(state) => state.ledger_json(&home, since, sessions),
            None => Ok(json!({"sessions": []})),
        }
    }))
}

fn exit_on_error(name: &str, result: anyhow::Result<()>) {
    if let Err(e) = result {
        eprintln!("beacon {name}: {e:#}");
        std::process::exit(1);
    }
}

/// `beacon status --sizes`: each table of `<home>/index.db` with its bytes, largest first, then
/// the free pages and the total. Reads the file directly, without the daemon.
fn print_sizes() -> anyhow::Result<()> {
    let path = beacon::home::dir()?.join("index.db");
    let rows = beacon::store::table_sizes(&path)?;
    let size = |b: i64| beacon::report::size(b.max(0) as u64);
    println!("{}", path.display());
    for (name, bytes) in &rows {
        println!("  {name}  {}", size(*bytes));
    }
    println!("total  {}", size(rows.iter().map(|r| r.1).sum()));
    Ok(())
}

/// Sends one request for the current folder's worktree to the daemon (starting it if needed)
/// and prints its text unchanged. Outside a worktree it fails without starting the daemon.
fn call(method: &str, mut params: serde_json::Value) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    beacon::git::discover_fast(&cwd)?;
    params["cwd"] = json!(cwd.to_string_lossy());
    let mut client = beacon::client::Client::connect(&beacon::home::dir()?)?;
    let text = client.call(method, params)?;
    println!("{}", text.as_str().unwrap_or_default());
    Ok(())
}

/// The last line of `beacon status`; never starts the daemon.
fn daemon_status() -> String {
    let ping = beacon::home::dir().and_then(|home| {
        beacon::client::Client::connect_existing(&home)?
            .map(|mut c| c.call("ping", serde_json::Value::Null))
            .transpose()
    });
    match ping {
        Ok(Some(p)) => format!(
            "daemon: running (pid {}, up {}s)",
            p["pid"], p["uptime_seconds"]
        ),
        _ => "daemon: not running".to_string(),
    }
}

/// Reads the hook's JSON from stdin; prints only what Claude Code should act on and always
/// exits 0.
fn hook(event: HookEvent) {
    use std::io::{Read, Write};
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(home) = beacon::home::dir() else {
        return;
    };
    match event {
        HookEvent::SessionStart => {
            if let Some(out) = beacon::hook::session_start(&home, &input) {
                let _ = writeln!(std::io::stdout(), "{out}");
            }
        }
        // The stop hook's entries run `hook post-tool` too, which builds before it ignore for a
        // stop input (decision 0084).
        HookEvent::PostTool => {
            if let Some(out) = beacon::hook::post_tool_or_stop(&home, &input) {
                let _ = writeln!(std::io::stdout(), "{out}");
            }
        }
        HookEvent::PreTool => {
            if let Some(out) = beacon::hook::pre_tool(&home, &input) {
                let _ = writeln!(std::io::stdout(), "{out}");
            }
        }
        HookEvent::Stop => {
            if let Some(out) = beacon::hook::stop(&home, &input) {
                let _ = writeln!(std::io::stdout(), "{out}");
            }
        }
    }
}

fn daemon(stop: bool) -> anyhow::Result<()> {
    let home = beacon::home::dir()?;
    if !stop {
        // A detached daemon's stderr goes nowhere: a set-up error must reach the log.
        let ops = beacon::ops::Ops::open(&home).inspect_err(|e| {
            beacon::daemon::write_log(&home.join("daemon.log"), &format!("error: {e:#}"));
        })?;
        let ops = std::sync::Arc::new(ops);
        // What the pre-tool hook asked about is brought up to date outside its requests.
        let worker = std::sync::Arc::clone(&ops);
        std::thread::spawn(move || worker.refresh_queued());
        let gate = std::sync::Arc::clone(&ops.gate);
        // Once `beacon ui` was run for this home, every start serves the page again.
        let page = std::sync::Arc::clone(&ops);
        let watched = home.clone();
        let daily = home.clone();
        return beacon::daemon::run(
            &home,
            gate,
            move |method, params| match method {
                "ui" => beacon::ui::start(&ops)
                    .map(|url| json!({ "url": url, "lan": beacon::ui::lan_url(&url) })),
                // With BEACON_TEST_SLEEP set (tests only), `Ops` answers `test.sleep` too.
                _ => ops.handle(method, params),
            },
            move || {
                beacon::ui::resume(&page);
                // Only the daemon that won the socket checks for a newer release (decision 0057).
                std::thread::spawn(move || beacon::update::watch(watched));
                // The day's misses report and the old hook rows (decision 0064).
                std::thread::spawn(move || beacon::daily::watch(daily));
            },
        );
    }
    println!("{}", beacon::client::stop(&home)?.0);
    Ok(())
}

/// Sends one `beacon repo` request to the daemon (starting it if needed) and prints its answer
/// as text. Works outside a git worktree.
fn repo(command: RepoCommand) -> anyhow::Result<()> {
    let (method, mut params) = match command {
        RepoCommand::List => ("repo.list", json!({})),
        RepoCommand::Add { path, dry_run } => {
            ("repo.add", json!({"path": path, "dry_run": dry_run}))
        }
        RepoCommand::Remove { repo, profile } => {
            ("repo.remove", json!({"repo": repo, "profile": profile}))
        }
        RepoCommand::Pause { repo } => ("repo.pause", json!({ "repo": repo })),
        RepoCommand::Resume { repo } => ("repo.resume", json!({ "repo": repo })),
        RepoCommand::Worktrees { repo } => ("repo.worktrees", json!({ "repo": repo })),
        RepoCommand::Forget { root } => ("repo.forget", json!({ "root": root })),
        RepoCommand::Sync { root } => ("repo.sync", json!({ "root": root })),
        RepoCommand::Exclude {
            repo,
            search,
            never,
            remove,
        } => (
            "repo.exclude",
            json!({"repo": repo, "search": search, "never": never, "remove": remove}),
        ),
        RepoCommand::Folders { repo, path } => {
            ("repo.folders", json!({"repo": repo, "path": path}))
        }
        RepoCommand::Unlisted { policy } => {
            let policy =
                policy.and_then(|p| p.to_possible_value().map(|v| v.get_name().to_string()));
            ("repo.unlisted", json!({ "policy": policy }))
        }
        RepoCommand::ReadGate { value } => {
            let value = value.and_then(|v| v.to_possible_value().map(|v| v.get_name().to_string()));
            ("repo.read_gate", json!({ "value": value }))
        }
    };
    params["cwd"] = json!(std::env::current_dir()?.to_string_lossy());
    let mut client = beacon::client::Client::connect(&beacon::home::dir()?)?;
    let result = client.call(method, params)?;
    println!("{}", beacon::repo::render(method, &result));
    Ok(())
}

/// Sends one `stats.*` request to the daemon (starting it if needed) and prints its answer as
/// text, or as JSON with `json`. Works outside a git worktree.
fn stats(which: Stats, days: u32, repo: Option<String>, json: bool) -> anyhow::Result<()> {
    let method = match which {
        Stats::Overview => "stats.overview",
        Stats::Activity => "stats.activity",
        Stats::Savings => "stats.savings",
        Stats::Baseline => "stats.baseline",
        Stats::Bench => "stats.bench",
        Stats::Misses => "stats.misses",
    };
    let params = json!({
        "days": days,
        "repo": repo,
        "cwd": std::env::current_dir()?.to_string_lossy(),
    });
    let mut client = beacon::client::Client::connect(&beacon::home::dir()?)?;
    let result = client.call(method, params)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{}", beacon::stats::render(method, &result));
    }
    Ok(())
}

/// Sends one `graph.*` request for the current folder's worktree to the daemon (starting it if
/// needed) and prints its answer as text, or as JSON with `json`. Outside a worktree it fails
/// without starting the daemon.
fn graph(which: GraphCommand, json: bool) -> anyhow::Result<()> {
    let cwd = std::env::current_dir()?;
    beacon::git::discover_fast(&cwd)?;
    let (method, mut params) = match which {
        GraphCommand::Modules => ("graph.modules", json!({})),
        GraphCommand::Module { name } => ("graph.module", json!({ "module": name })),
        GraphCommand::File { path } => ("graph.file", json!({ "path": path })),
        GraphCommand::Symbol { target } => ("graph.symbol", json!({ "target": target })),
        GraphCommand::Find { query, limit } => {
            ("graph.find", json!({"query": query, "limit": limit}))
        }
        GraphCommand::Map => ("graph.map", json!({})),
        GraphCommand::Changed => ("graph.changed", json!({})),
        GraphCommand::Board {
            module,
            folder,
            direct,
            file,
        } => (
            "graph.board",
            json!({"module": module, "folder": folder, "direct": direct, "file": file}),
        ),
    };
    params["cwd"] = json!(cwd.to_string_lossy());
    let mut client = beacon::client::Client::connect(&beacon::home::dir()?)?;
    let result = client.call(method, params)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&result)?);
    } else {
        println!("{}", beacon::graph::render(method, &result));
    }
    Ok(())
}

/// Asks the daemon for the page's address, prints it and opens it unless `no_open`.
fn ui(no_open: bool) -> anyhow::Result<()> {
    let mut client = beacon::client::Client::connect(&beacon::home::dir()?)?;
    let answer = client.call("ui", serde_json::Value::Null)?;
    let url = answer["url"].as_str().unwrap_or_default().to_string();
    println!("{url}");
    if let Some(lan) = answer["lan"].as_str() {
        println!("on the LAN, read-only: {lan}");
    }
    if !no_open && let Err(e) = beacon::desktop::open(&url) {
        eprintln!("beacon ui: could not open the browser ({e:#}); open the address above");
    }
    Ok(())
}

/// Reads `<home>/state.db` directly, without the daemon.
fn ledger(days: u32) -> anyhow::Result<()> {
    let home = beacon::home::dir()?;
    let since = OffsetDateTime::now_utc().unix_timestamp() - i64::from(days) * 86_400;
    let text = match beacon::state::State::open_read_only(&home.join("state.db"))? {
        Some(state) => state.report(
            since,
            days,
            beacon::mcp::overhead_tokens(),
            &beacon::registry::load(&home)?,
        )?,
        None => "no calls recorded".to_string(),
    };
    println!("{text}");
    Ok(())
}

fn baseline(
    logs: Vec<PathBuf>,
    repos: Vec<String>,
    days: u32,
    out: Option<PathBuf>,
) -> anyhow::Result<()> {
    let (since, now) = window(days);
    let out = match out {
        Some(p) => p,
        None => report_file(&beacon::home::dir()?, "baseline", now),
    };
    let (path, summary) = beacon::baseline::run(&beacon::baseline::Options {
        logs,
        repos,
        since: iso(since),
        now: iso(now),
        out,
    })?;
    println!("{}", path.display());
    println!("{summary}");
    Ok(())
}

/// Reads the session logs, the repo list and the index directly, without the daemon, and
/// prints the report and its path; with `ranking`, prints the ranking score (as JSON with
/// `json`) and writes nothing.
fn misses(
    logs: Vec<PathBuf>,
    repo: Option<String>,
    days: u32,
    ranking: bool,
    json: bool,
) -> anyhow::Result<()> {
    let home = beacon::home::dir()?;
    let logs = if logs.is_empty() {
        beacon::misses::default_logs(&home)?
    } else {
        logs
    };
    let (since, now) = window(days);
    let opts = beacon::misses::Options {
        logs,
        repo,
        days,
        since: iso(since),
        since_unix: since.unix_timestamp(),
        now: iso(now),
        out: report_file(&home, "misses", now),
    };
    if ranking {
        let d = beacon::ranking::run(&home, &opts)?;
        if json {
            println!("{}", serde_json::to_string_pretty(&d)?);
        } else {
            print!("{}", beacon::ranking::render(&d));
        }
        return Ok(());
    }
    let (path, text) = beacon::misses::run(&home, &opts)?;
    print!("{text}");
    println!(
        "
{}",
        path.display()
    );
    Ok(())
}

/// The last `days` days (N x 24 hours) up to now: its start and its end.
fn window(days: u32) -> (OffsetDateTime, OffsetDateTime) {
    let now = OffsetDateTime::now_utc();
    (now.saturating_sub(Duration::days(days.into())), now)
}
