use clap::{Parser, Subcommand, ValueEnum};

#[derive(Parser)]
#[command(name = "beacon")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Registers the repo, proposes a profile, installs the agent integration
    Init,
    /// Builds or refreshes the index for the current worktree
    Index,
    /// Shows index freshness, blob counts and the daemon's state
    Status,
    /// Finds code by text or identifier and returns ranked pointers
    Locate {
        query: String,
        #[arg(long)]
        module: Option<String>,
        #[arg(long, value_enum)]
        kind: Option<Kind>,
        #[arg(long)]
        budget: Option<u32>,
    },
    /// Returns the context pack for a module or task
    Pack { name: String },
    /// Returns one symbol's source
    Read {
        /// A pointer or a path
        target: String,
        symbol: Option<String>,
    },
    /// Returns a table's current definition
    Schema { name: String },
    /// Lists files that import it and the tests that cover it
    Impact {
        /// A path or a symbol
        target: String,
    },
    /// Runs a test or build command and trims its output
    Run {
        #[arg(last = true, required = true)]
        command: Vec<String>,
    },
    /// Records a decision, dead end or handoff
    Note {
        #[arg(value_enum)]
        kind: NoteKind,
        text: String,
        #[arg(long)]
        pointer: Vec<String>,
    },
    /// Prints token and call figures by session and task
    Ledger,
    /// Runs the task set with the tool on and off and prints the comparison
    Bench,
    /// Reports token use from existing Claude Code session logs
    Baseline {
        #[arg(long, default_value_t = 14)]
        days: u32,
    },
    /// Checks grammars, hooks and MCP registration
    Doctor,
    /// Runs the stdio MCP process an agent session starts
    Serve {
        #[arg(long)]
        mcp: bool,
    },
}

#[derive(Clone, ValueEnum)]
pub enum Kind {
    Code,
    Docs,
    Tests,
}

#[derive(Clone, ValueEnum)]
pub enum NoteKind {
    Decision,
    DeadEnd,
    Handoff,
}
