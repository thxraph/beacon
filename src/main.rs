use beacon::cli::{Cli, Command};
use clap::Parser;
use std::path::PathBuf;
use time::{Duration, OffsetDateTime};

fn main() {
    let name = match Cli::parse().command {
        Command::Init => "init",
        Command::Index => "index",
        Command::Status => "status",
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
    };
    eprintln!("beacon {name}: not implemented yet");
    std::process::exit(2);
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
        None => dirs::home_dir()
            .ok_or_else(|| anyhow::anyhow!("cannot find the home folder"))?
            .join(".beacon/reports")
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
