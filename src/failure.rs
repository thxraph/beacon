//! Why a tool call failed, kept in its ledger row (state step 9, decision 0064): read from the
//! error the handler returned, by its type where it has one, else by the fixed start or end of
//! its message. A new error message that matches none of these is `other` until it is added
//! here. A reworded message fails a test only where a test makes that message happen: the
//! errors `tests/it/failures.rs` gets through the daemon, and those the unit test below builds by
//! calling the code that writes them; the messages the unit test copies by hand (they need a
//! store or a repo to happen) can be reworded with every test still passing.

/// The kinds, as `beacon ledger` and `ledger --json` name them.
pub const KINDS: &[&str] = &[
    "not-in-repo",
    "paused",
    "no-modules",
    "no-schema",
    "no-such-file",
    "no-such-name",
    "stale-pointer",
    "bad-args",
    "other",
];

/// A failed row with no kind: written before state step 9, or by an older build's daemon.
pub const UNKNOWN: &str = "unknown";

/// The start of an error message that says the call's arguments were wrong.
const BAD_ARGS: &[&str] = &[
    "the request has no cwd",
    "read needs a target or targets",
    "again must be true or false",
    "not a pointer or a file: ",
    "not a pointer: ",
    "not an item: ",
    "unknown note kind ",
    "a note needs ",
    "a decision needs ",
    "a dead end needs ",
    "a handoff needs ",
    "a handoff has no module",
    "the text is ",
    "approving a proposal needs ",
    "a task pack needs ",
    "not saved; these items do not resolve",
];

/// The end of an error message that says the call's arguments were wrong.
const BAD_ARGS_END: &[&str] = &[
    " is not a task pack name: use letters, digits, -, _, . and @, not starting with .",
    " is a module; give the task pack another name",
];

/// The start of an error message that says nothing has the name the call asked for.
const NO_SUCH_NAME: &[&str] = &[
    "no module named ",
    "no symbol named ",
    "no section named ",
    "no task pack named ",
    "no note #",
    "no proposal ",
];

/// The end (before any `(...)` detail) of an error message that says the target is no file
/// `read` can serve. A path the view does not hold is the typed `read::NotAFile`.
const NO_SUCH_FILE: &[&str] = &[
    " is excluded by the profile",
    " is a folder, not a file",
    " is the worktree's root folder, not a file",
    " is larger than read serves",
    " is not a text file",
];

/// The kind of the error a tool call failed with; one of `KINDS`.
pub fn kind(e: &anyhow::Error) -> &'static str {
    if e.downcast_ref::<serde_json::Error>().is_some()
        || e.downcast_ref::<crate::git::BadRev>().is_some()
    {
        return "bad-args";
    }
    if e.downcast_ref::<crate::read::NotAFile>().is_some() {
        return "no-such-file";
    }
    let text = format!("{e:#}");
    let first = text.lines().next().unwrap_or_default();
    let starts = |list: &[&str]| list.iter().any(|s| first.starts_with(s));
    if first.starts_with("not inside a git worktree") {
        return match text.contains("Beacon tracks, all paused") {
            true => "paused",
            false => "not-in-repo",
        };
    }
    if first.starts_with("this repo has no modules") || first.ends_with(" adapter found no modules")
    {
        return "no-modules";
    }
    if first.starts_with("the profile names no [schema] source")
        || first.starts_with("schema source ")
    {
        return "no-schema";
    }
    if first.starts_with("stale pointer: ") {
        return "stale-pointer";
    }
    if starts(NO_SUCH_NAME) {
        return "no-such-name";
    }
    // `<path> has only <count> lines`: a range past the file's end.
    let past_end = first
        .rsplit_once(" has only ")
        .and_then(|(_, n)| n.strip_suffix(" lines"))
        .is_some_and(|n| n.parse::<usize>().is_ok());
    if starts(BAD_ARGS) || BAD_ARGS_END.iter().any(|s| first.ends_with(s)) || past_end {
        return "bad-args";
    }
    // The message without a last `(...)` detail.
    let end = match first.strip_suffix(')').and_then(|s| s.rfind(" (")) {
        Some(i) => &first[..i],
        None => first,
    };
    let outside = first.contains(" is outside this worktree (");
    if outside || NO_SUCH_FILE.iter().any(|s| end.ends_with(s)) {
        return "no-such-file";
    }
    "other"
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    /// The errors of the code that writes them, where it is cheap to call: a reworded message
    /// fails here.
    #[test]
    fn kinds_from_the_producers() {
        let cases = [
            (crate::pointer::parse("src/a.ts").unwrap_err(), "bad-args"),
            (crate::note::Kind::parse("x").unwrap_err(), "bad-args"),
            (
                crate::read::Request::default().items().unwrap_err(),
                "bad-args",
            ),
            (
                crate::taskpack::Item::parse("src/a.ts#").unwrap_err(),
                "bad-args",
            ),
            (
                crate::read::stale("src/a.ts", "its old version is unknown"),
                "stale-pointer",
            ),
            (
                crate::read::NotAFile("src/a.ts".into(), None).into(),
                "no-such-file",
            ),
            (crate::profile::Repo::default().no_modules(), "no-modules"),
            (
                serde_json::from_str::<u32>("x").unwrap_err().into(),
                "bad-args",
            ),
            (crate::git::BadRev("nope".into()).into(), "bad-args"),
        ];
        for (e, want) in cases {
            assert_eq!(kind(&e), want, "{e:#}");
        }
        // Through context added on top, the type still decides.
        let e = anyhow::Error::from(crate::read::NotAFile("src/a.ts".into(), None)).context("read");
        assert_eq!(kind(&e), "no-such-file");
    }

    /// Each kind from a copy of the message its source writes, for the messages that need a
    /// store or a repo (the daemon's errors `tests/it/failures.rs` makes happen); a message no rule
    /// knows is `other`.
    #[test]
    fn kinds_from_the_messages() {
        let cases = [
            (
                "not inside a git worktree: /x (no repo)\nThe session's folder is not in a git repo",
                "not-in-repo",
            ),
            (
                "not inside a git worktree: /x\nThe folder holds 2 repos Beacon tracks: a, b\nStart",
                "not-in-repo",
            ),
            (
                "not inside a git worktree: /x\nThe folder holds 2 repos Beacon tracks, all paused: a, b",
                "paused",
            ),
            ("the directory adapter found no modules", "no-modules"),
            (
                "the profile names no [schema] source, and none was found: no .sql file",
                "no-schema",
            ),
            (
                "schema source db/x.sql is not a file in this worktree",
                "no-schema",
            ),
            ("../x is outside this worktree (/r)", "no-such-file"),
            ("secret/a.ts is excluded by the profile", "no-such-file"),
            ("src is a folder, not a file", "no-such-file"),
            (
                "/r is the worktree's root folder, not a file",
                "no-such-file",
            ),
            ("big.ts is larger than read serves (16 MiB)", "no-such-file"),
            (
                "a (1).bin is not a text file (it holds NUL bytes)",
                "no-such-file",
            ),
            ("no symbol named cartTotal in src/a.ts", "no-such-name"),
            ("no section named Usage in README.md", "no-such-name"),
            (
                "no module named web; run beacon pack for the list",
                "no-such-name",
            ),
            ("no task pack named fix in this repo", "no-such-name"),
            ("no note #7 in this repo", "no-such-name"),
            ("again must be true or false, not 3", "bad-args"),
            (
                "not a pointer or a file: \"a:\"; read takes path:start-end",
                "bad-args",
            ),
            ("src/a.ts has only 3 lines", "bad-args"),
            ("a dead end needs text", "bad-args"),
            (
                "\"a b\" is not a task pack name: use letters, digits, -, _, . and @, not starting with .",
                "bad-args",
            ),
            (
                "shop is a module; give the task pack another name",
                "bad-args",
            ),
            (
                "src/a.ts changed since the last refresh; try again",
                "other",
            ),
            ("/r was never indexed; run `beacon index`", "other"),
            ("locate panicked: boom", "other"),
        ];
        for (message, want) in cases {
            assert_eq!(kind(&anyhow!("{message}")), want, "{message}");
            assert!(KINDS.contains(&want));
        }
        // A path that holds another rule's words does not change the kind.
        assert_eq!(
            kind(&anyhow!(
                "no symbol named x in stale pointer: is not a file in this worktree"
            )),
            "no-such-name"
        );
    }
}
