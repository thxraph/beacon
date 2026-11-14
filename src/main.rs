use beacon::cli::{Cli, Command};
use clap::Parser;
use std::path::PathBuf;
use time::{Duration, OffsetDateTime};

fn main() {
    let name = match Cli::parse().command {
        Command::Init => "init",
        Command::Index => return exit_on_error("index", index()),
        Command::Status => {
            let result = status();
            println!("{}", daemon_status());
            return exit_on_error("status", result);
        }
        Command::Locate { .. } => "locate",
        Command::Pack { .. } => "pack",
        Command::Read { .. } => "read",
        Command::Schema { .. } => "schema",
        Command::Impact { .. } => "impact",
        Command::Run { .. } => "run",
        Command::Note { .. } => "note",
        Command::Ledger => "ledger",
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
            return;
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
            return;
        }
        Command::Doctor => "doctor",
        Command::Serve { .. } => "serve",
        Command::Daemon { stop } => return exit_on_error("daemon", daemon(stop)),
    };
    eprintln!("beacon {name}: not implemented yet");
    std::process::exit(2);
}

fn exit_on_error(name: &str, result: anyhow::Result<()>) {
    if let Err(e) = result {
        eprintln!("beacon {name}: {e:#}");
        std::process::exit(1);
    }
}

fn index() -> anyhow::Result<()> {
    let start = std::time::Instant::now();
    let checkout = beacon::git::discover(&std::env::current_dir()?)?;
    let mut store = beacon::store::Store::open_default()?;
    let s = beacon::store::sync(&mut store, &checkout)?;
    println!(
        "synced {}: index {}, {} tracked, {} tracked changed, {} overlay, {} new blobs, {} ms",
        checkout.root,
        if s.index_reread {
            "reread"
        } else {
            "unchanged"
        },
        s.tracked,
        s.tracked_changed,
        s.overlay,
        s.new_blobs,
        start.elapsed().as_millis()
    );
    let i = beacon::index::index_worktree(&mut store, &checkout)?;
    println!(
        "indexed {} blobs, {} skipped, {} left pending, {} symbols, {} import edges, {} ms",
        i.indexed, i.skipped, i.left_pending, i.symbols, i.import_edges, i.millis
    );
    Ok(())
}

fn status() -> anyhow::Result<()> {
    let checkout = beacon::git::discover(&std::env::current_dir()?)?;
    let store = beacon::store::Store::open_default()?;
    println!("repo: {}", checkout.common_dir);
    println!("worktree: {}", checkout.root);
    let Some(id) = store.worktree_id(&checkout.root)? else {
        println!("never synced; run `beacon index`");
        return Ok(());
    };
    let info = beacon::store::worktree_info(&store, id)?;
    println!("tracked files: {}", info.tracked);
    println!("overlay entries: {}", info.overlay);
    println!(
        "blobs: {} known, {} indexed, {} skipped, {} not yet indexed",
        info.blobs, info.indexed, info.skipped, info.unindexed
    );
    println!("symbols: {}", info.symbols);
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

fn daemon(stop: bool) -> anyhow::Result<()> {
    let home = beacon::home::dir()?;
    if !stop {
        return beacon::daemon::run(&home, |method, _| anyhow::bail!("unknown method {method}"));
    }
    match beacon::client::Client::connect_existing(&home)? {
        Some(mut c) => {
            c.call("shutdown", serde_json::Value::Null)?;
            println!("stopped the Beacon daemon for {}", home.display());
        }
        None => println!("no Beacon daemon is running for {}", home.display()),
    }
    Ok(())
}

fn baseline(
    logs: Vec<PathBuf>,
    repos: Vec<String>,
    days: u32,
    out: Option<PathBuf>,
) -> anyhow::Result<()> {
    let now = OffsetDateTime::now_utc();
    let out = match out {
        Some(p) => p,
        None => beacon::home::dir()?
            .join("reports")
            .join(format!("baseline-{}.md", &iso(now)[..10])),
    };
    let (path, summary) = beacon::baseline::run(&beacon::baseline::Options {
        logs,
        repos,
        since: iso(now.saturating_sub(Duration::days(days.into()))),
        now: iso(now),
        out,
    })?;
    println!("{}", path.display());
    println!("{summary}");
    Ok(())
}

/// ISO-8601 UTC with milliseconds, so it compares as a string with log timestamps.
fn iso(t: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.000Z",
        t.year(),
        u8::from(t.month()),
        t.day(),
        t.hour(),
        t.minute(),
        t.second()
    )
}
