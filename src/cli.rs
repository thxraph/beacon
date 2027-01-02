use clap::{Parser, Subcommand, ValueEnum};
use std::path::PathBuf;

/// `beacon --version`: Cargo's version and the git commit the binary was built from.
pub const VERSION: &str = concat!(env!("CARGO_PKG_VERSION"), " (", env!("BEACON_BUILD"), ")");

#[derive(Parser)]
#[command(name = "beacon", version = VERSION)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand)]
pub enum Command {
    /// Proposes a profile, indexes the repo and installs Beacon's MCP server and hooks into
    /// Claude Code's user settings; offers Beacon's section for the user's CLAUDE.md
    Init {
        /// The Claude Code configuration folder to install into. Default: CLAUDE_CONFIG_DIR, else
        /// ~/.claude (with the MCP server in ~/.claude.json). With this flag both files are
        /// inside the folder: <dir>/settings.json and <dir>/.claude.json
        #[arg(long)]
        claude_dir: Option<PathBuf>,
        /// Install the MCP server and hooks without asking (not the CLAUDE.md section: see
        /// --claude-md); with --uninstall, remove them and the section without asking
        #[arg(long)]
        yes: bool,
        /// Skip installing the MCP server, the hooks and the CLAUDE.md section
        #[arg(long, conflicts_with = "uninstall")]
        no_install: bool,
        /// Remove Beacon's MCP server, hooks and CLAUDE.md section; keeps the profile, the index
        /// and the notes
        #[arg(long)]
        uninstall: bool,
        /// Add or update Beacon's section in <claude dir>/CLAUDE.md without asking
        #[arg(long, conflicts_with_all = ["uninstall", "no_install", "no_claude_md"])]
        claude_md: bool,
        /// Skip the question about Beacon's section in <claude dir>/CLAUDE.md; with --uninstall,
        /// leave the section in place
        #[arg(long)]
        no_claude_md: bool,
    },
    /// Builds or refreshes the index for the current worktree
    Index,
    /// Shows index freshness, blob counts and the daemon's state
    Status {
        /// Prints the bytes each table of the home's index file takes, read-only, instead
        #[arg(long, hide = true, conflicts_with = "json")]
        sizes: bool,
        /// Prints Beacon's version and build, the daemon's state and the repo's as JSON
        #[arg(long)]
        json: bool,
    },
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
    /// Lists every line holding a text in the worktree, the path once per file
    Occurrences {
        #[arg(allow_hyphen_values = true)]
        text: String,
        /// The text is a regex (Rust regex syntax: no lookaround or backreferences)
        #[arg(long)]
        regex: bool,
        /// A folder or file of the worktree, relative to the repo's root (not to the current
        /// folder) or absolute
        #[arg(long)]
        path: Option<String>,
        /// A glob over repo-relative paths; one without a `/` (`*.ts`) matches file names
        #[arg(long)]
        glob: Option<String>,
        #[arg(long, value_enum)]
        case: Option<Case>,
        #[arg(long, value_enum)]
        mode: Option<Occurrences>,
        /// Lines shown around each matching line
        #[arg(long, value_parser = clap::value_parser!(u8).range(0..=3))]
        context: Option<u8>,
        /// Tokens the answer may use (default 2000), or all
        #[arg(long, conflicts_with = "json")]
        budget: Option<String>,
        /// Print every file and line as JSON, without a budget
        #[arg(long)]
        json: bool,
    },
    /// Returns the context pack for a module or task; with no name, lists the modules
    Pack {
        /// A module, task pack or contract card; with --save, the first item
        name: Option<String>,
        /// With --save: more items, each a path or path#symbol
        items: Vec<String>,
        /// The module's interface card, or a contract card, instead of its pack
        #[arg(long, requires = "name", conflicts_with_all = ["save", "remove", "proposals", "approve"])]
        card: bool,
        #[arg(long, conflicts_with_all = ["save", "remove", "proposals", "approve"])]
        budget: Option<u32>,
        /// Creates or replaces a task pack of the items given
        #[arg(long, value_name = "NAME", conflicts_with_all = ["remove", "proposals", "approve"])]
        save: Option<String>,
        /// A note shown with the task pack, for --save or --approve
        #[arg(long)]
        note: Option<String>,
        /// Deletes a task pack
        #[arg(long, value_name = "NAME", conflicts_with_all = ["name", "items", "note", "proposals", "approve"])]
        remove: Option<String>,
        /// Proposes task packs from the files sessions touched together
        #[arg(long, conflicts_with_all = ["name", "items", "note", "approve"])]
        proposals: bool,
        /// Saves proposal N as a task pack
        #[arg(long, value_name = "N", requires = "as_name", conflicts_with_all = ["name", "items"])]
        approve: Option<usize>,
        /// The task pack's name, for --approve
        #[arg(long = "name", value_name = "NAME", requires = "approve")]
        as_name: Option<String>,
    },
    /// Returns the source of one or more symbols
    Read {
        /// A pointer, a path (read whole, or with a symbol), path#symbol or a symbol name
        /// defined once
        target: String,
        symbol: Option<String>,
        /// A further target, read after the first; repeatable
        #[arg(long = "and", value_name = "TARGET")]
        and: Vec<String>,
        #[arg(long)]
        budget: Option<u32>,
        /// Send the source even if this session already got it; the command line is never
        /// deduplicated, so this has no effect here
        #[arg(long)]
        again: bool,
    },
    /// Returns a table's current definition
    Schema {
        name: String,
        #[arg(long)]
        budget: Option<u32>,
    },
    /// Prints what Beacon knows about the files and symbols a text names: the block the
    /// pre-tool hook appends to a subagent's prompt
    Brief {
        #[arg(required = true)]
        text: Vec<String>,
    },
    /// Lists files that import it and the tests that cover it
    Impact {
        /// A path or a symbol
        #[arg(required_unless_present = "changed", conflicts_with = "changed")]
        target: Option<String>,
        /// The symbols the uncommitted change touched against HEAD, their users and tests
        #[arg(long)]
        changed: bool,
        /// With --changed: compare against this revision instead of HEAD
        #[arg(long, requires = "changed")]
        base: Option<String>,
        #[arg(long, conflicts_with = "json")]
        budget: Option<u32>,
        /// With --changed: print the answer as JSON, without a budget
        #[arg(long, requires = "changed")]
        json: bool,
    },
    /// Runs a test or build command and trims its output
    Run {
        /// Tokens the printed answer may use
        #[arg(long, default_value_t = crate::budget::DEFAULT_BUDGET, conflicts_with = "json")]
        budget: usize,
        /// Starts nothing: gives the answer for the output a run saved in this file
        #[arg(long, value_name = "FILE", requires = "exit", conflicts_with_all = ["timeout", "command"])]
        from_log: Option<PathBuf>,
        /// With --from-log: the exit code of the command whose output the file holds
        #[arg(
            long,
            value_name = "CODE",
            requires = "from_log",
            conflicts_with = "command",
            allow_negative_numbers = true
        )]
        exit: Option<i32>,
        /// Ends the command and every process it started after this many seconds
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..))]
        timeout: Option<u64>,
        /// Print the result as JSON: exit code, failures, the runner's summary, the tail, the log
        #[arg(long)]
        json: bool,
        #[arg(last = true, required_unless_present = "from_log")]
        command: Vec<String>,
    },
    /// Records a decision, dead end or handoff, or lists or deletes notes
    Note {
        #[arg(value_enum, required_unless_present_any = ["list", "delete"])]
        kind: Option<NoteKind>,
        /// Required for decision and dead-end; a handoff without text prints the branch's handoff
        text: Option<String>,
        #[arg(long)]
        module: Option<String>,
        #[arg(long)]
        pointer: Vec<String>,
        /// Lists the repo's live notes
        #[arg(long, conflicts_with_all = ["kind", "text", "pointer", "delete"])]
        list: bool,
        /// Deletes the note with this id
        #[arg(long, conflicts_with_all = ["kind", "text", "pointer", "module"])]
        delete: Option<i64>,
        /// With --list: print every live note of the repo as JSON
        #[arg(long, requires = "list", conflicts_with = "module")]
        json: bool,
        /// With --json: only the notes of this branch
        #[arg(long, requires = "json")]
        branch: Option<String>,
        /// With --json: only the notes written at or after this time (ISO 8601)
        #[arg(long, value_name = "TIME", requires = "json")]
        since: Option<String>,
    },
    /// Prints token and call figures by tool and session
    Ledger {
        #[arg(long, default_value_t = 14, conflicts_with = "json")]
        days: u32,
        /// Print each session's figures as JSON
        #[arg(long)]
        json: bool,
        /// With --json: only this session; repeatable
        #[arg(long, requires = "json")]
        session: Vec<String>,
        /// With --json: the calls from this time on (ISO 8601); default the last 7 days
        #[arg(long, value_name = "TIME", requires = "json")]
        since: Option<String>,
    },
    /// Runs the task set with the tool on and off and prints the comparison
    Bench {
        /// The suite folder holding bench.toml and tasks/
        #[arg(long)]
        suite: PathBuf,
        /// A task id; defaults to every task in the suite
        #[arg(long)]
        task: Vec<String>,
        #[arg(long, value_enum, default_value_t = Arm::Off)]
        arm: Arm,
        #[arg(long, default_value_t = 1, value_parser = clap::value_parser!(u32).range(1..))]
        runs: u32,
        /// Leave the worktrees in place
        #[arg(long)]
        keep: bool,
    },
    /// Reports token use from existing Claude Code session logs
    Baseline {
        /// A Claude Code logs folder, such as ~/.claude/projects/<project>
        #[arg(long, required = true)]
        logs: Vec<PathBuf>,
        /// Count only records whose cwd is inside this path
        #[arg(long)]
        repo: Vec<String>,
        #[arg(long, default_value_t = 14)]
        days: u32,
        /// Defaults to ~/.beacon/reports/baseline-<date>.md
        #[arg(long)]
        out: Option<PathBuf>,
    },
    /// Reports what sessions in tracked repos did around Beacon, from Claude Code's session logs
    Misses {
        /// A Claude Code logs folder, such as ~/.claude/projects/<project>; defaults to every
        /// folder under ~/.claude/projects and under the other logs roots the hooks saw
        #[arg(long)]
        logs: Vec<PathBuf>,
        /// Only this tracked repo: its name or folder
        #[arg(long)]
        repo: Option<String>,
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Scores how `locate` ranked the file each session touched next, for the logged
        /// answers and for the same queries run now; prints it and writes no report
        #[arg(long)]
        ranking: bool,
        /// With --ranking, prints the figures as JSON
        #[arg(long, requires = "ranking")]
        json: bool,
    },
    /// Checks the Beacon home, the daemon, the grammars, the repo's profile and index, and the
    /// MCP server and hooks in Claude Code's user settings; changes nothing
    Doctor {
        /// The Claude Code configuration folder to check, as for `beacon init`
        #[arg(long)]
        claude_dir: Option<PathBuf>,
    },
    /// Installs this build over the installed Beacon: backs up state.db when this build moves it
    /// to a new version, stops the daemon, keeps the old program aside, starts the new daemon and
    /// runs doctor
    Upgrade {
        /// The program file to replace. Default: the one Claude Code's settings run, else
        /// ~/.cargo/bin/beacon
        #[arg(long, value_name = "PATH")]
        to: Option<PathBuf>,
        /// The Claude Code configuration folder whose settings name the installed program, and
        /// that doctor checks, as for `beacon init`
        #[arg(long)]
        claude_dir: Option<PathBuf>,
        /// Print the steps without doing them
        #[arg(long)]
        dry_run: bool,
    },
    /// Runs the stdio MCP process an agent session starts
    Serve {
        #[arg(long, required = true)]
        mcp: bool,
    },
    /// Runs a Claude Code hook with its JSON on stdin; never fails the session
    Hook {
        /// session-start, post-tool, pre-tool or stop; any other event does nothing and exits 0,
        /// so a hook a newer build installed never fails a stop or a call (decision 0084)
        event: String,
    },
    /// Lists, adds, removes, pauses and resumes the repos Beacon tracks, and edits what it
    /// leaves out of them
    Repo {
        #[command(subcommand)]
        command: RepoCommand,
    },
    /// Prints what Beacon holds, how it was used, what `read` kept out of context, the newest
    /// baseline or benchmark results
    Stats {
        #[arg(value_enum)]
        which: Stats,
        /// The period for `activity` and `savings`, in whole days ending today; 0 for everything
        #[arg(long, default_value_t = 7)]
        days: u32,
        /// Only this repo's calls (`activity`, `savings`): a repo's name or a path inside it
        #[arg(long)]
        repo: Option<String>,
        /// Print the daemon's JSON answer instead of text
        #[arg(long)]
        json: bool,
    },
    /// Prints the current worktree's module, file and symbol graphs: who imports and uses what,
    /// and the files changed against HEAD
    Graph {
        #[command(subcommand)]
        which: GraphCommand,
        /// Print the daemon's JSON answer instead of text
        #[arg(long, global = true)]
        json: bool,
    },
    /// Opens the page that manages the tracked repos in the default browser
    Ui {
        /// Only print the page's address
        #[arg(long)]
        no_open: bool,
    },
    /// Runs the daemon in the foreground for the current Beacon home
    #[command(hide = true)]
    Daemon {
        /// Stop the running daemon instead
        #[arg(long)]
        stop: bool,
    },
}

/// `<repo>` is a repo's name, or a path inside it when no repo has that name.
#[derive(Subcommand)]
pub enum RepoCommand {
    /// Every repo Beacon knows, listed or in the index, with its state and counts
    List,
    /// Tracks the repo holding the path (default: the current folder): writes a proposed
    /// profile if none applies, lists it and indexes that worktree
    Add {
        path: Option<String>,
        /// Only print what it would do
        #[arg(long)]
        dry_run: bool,
    },
    /// Removes the repo from the list and its index data; keeps notes, ledger and task packs
    Remove {
        repo: String,
        /// Also delete its profile in the Beacon home
        #[arg(long)]
        profile: bool,
    },
    /// Stops serving the repo until it is resumed
    Pause { repo: String },
    /// Serves a paused repo again
    Resume { repo: String },
    /// The repo's synced worktrees
    Worktrees { repo: String },
    /// Drops a worktree's index data; it is synced again on its next call
    Forget { root: String },
    /// Syncs and indexes a worktree now, as `beacon index` in it does
    Sync { root: String },
    /// Prints, adds or removes the profile's exclusion patterns
    Exclude {
        repo: String,
        /// Adds a pattern to [exclude] search
        #[arg(long, value_name = "GLOB")]
        search: Vec<String>,
        /// Adds a pattern to [exclude] never_index
        #[arg(long, value_name = "GLOB")]
        never: Vec<String>,
        /// Removes a pattern from both lists
        #[arg(long, value_name = "GLOB")]
        remove: Vec<String>,
    },
    /// The folders under a path of the repo's main worktree, with their file counts and states
    Folders { repo: String, path: Option<String> },
    /// Prints or sets what Beacon does with a repo that is not listed
    Unlisted {
        #[arg(value_enum)]
        policy: Option<Unlisted>,
    },
    /// Prints or sets the read gate for every repo whose profile does not set its own
    ReadGate {
        #[arg(value_enum)]
        value: Option<OnOff>,
    },
}

#[derive(Subcommand)]
pub enum GraphCommand {
    /// The modules and the imports and uses between them
    Modules,
    /// One module's files and the imports among them and across its border
    Module { name: String },
    /// One file's symbols with their use counts, its imports and its importers
    File { path: String },
    /// What a symbol uses and what uses it: a name, Class.method, a pointer or path:line
    Symbol { target: String },
    /// Symbols and files whose name or path contains the text
    Find {
        query: String,
        /// Most symbols and most files listed
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Every code and test file with its module and import counts, and the imports among them
    Map,
    /// The files the working tree changed against HEAD: modified, added or deleted
    Changed,
    /// One level of the card map: the repo's modules, a module's or folder's files, or a file's
    /// symbols, with what imports into them and what they import
    Board {
        /// A module's level
        #[arg(long, conflicts_with = "file")]
        module: Option<String>,
        /// A folder's level (repo-relative), inside the module given, else among the files in
        /// no module
        #[arg(long, conflicts_with = "file")]
        folder: Option<String>,
        /// Only the files right in the folder, not those in its sub-folders (its `(files in …)`
        /// card)
        #[arg(long, requires = "folder")]
        direct: bool,
        /// A file's level: its top-level symbols
        #[arg(long)]
        file: Option<String>,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub enum Stats {
    /// The daemon, the index's size and parts, totals, and what needs attention
    Overview,
    /// Calls, tokens and times per tool and day, sessions, and what the hooks saw
    Activity,
    /// What `read` sent against the whole files it named, per day, repo and tool, and the read
    /// gate's counts
    Savings,
    /// The newest `beacon baseline` report's figures
    Baseline,
    /// The newest results of each benchmark suite
    Bench,
    /// The newest `beacon misses` report's figures
    Misses,
}

#[derive(Clone, ValueEnum)]
pub enum OnOff {
    /// Hold back the first whole read of a large file and a repeat read, once each
    On,
    /// Never hold a read back
    Off,
}

#[derive(Clone, ValueEnum)]
pub enum Unlisted {
    /// Track it on first use
    Track,
    /// Do nothing for it
    Ignore,
}

#[derive(Clone, ValueEnum)]
pub enum Kind {
    Code,
    Docs,
    Tests,
}

#[derive(Clone, ValueEnum)]
pub enum Case {
    Sensitive,
    Insensitive,
}

#[derive(Clone, ValueEnum)]
pub enum Occurrences {
    /// Each matching line under its file's path
    Lines,
    /// Each file's path with its count of matching lines
    Files,
    /// The totals, then each file's count
    Count,
}

#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Arm {
    Off,
    On,
    Both,
}

#[derive(Clone, ValueEnum)]
pub enum NoteKind {
    Decision,
    DeadEnd,
    Handoff,
}

#[derive(Clone, ValueEnum)]
pub enum HookEvent {
    /// Hands the branch's saved handoff to a new session
    SessionStart,
    /// Logs the file a tool read, searched or edited (path and size only)
    PostTool,
    /// Adds a note beside a search or a whole read, or a brief to a subagent's prompt
    PreTool,
    /// Before an agent stops, names once the users and tests of what it changed it has not
    /// dealt with (`post-tool` does the same for a stop input; this name is kept for entries
    /// that already run it)
    Stop,
}
