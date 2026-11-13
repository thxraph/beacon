use beacon::cli::{Cli, Command};
use clap::Parser;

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
        Command::Bench => "bench",
        Command::Baseline { .. } => "baseline",
        Command::Doctor => "doctor",
        Command::Serve { .. } => "serve",
    };
    eprintln!("beacon {name}: not implemented yet");
    std::process::exit(2);
}
