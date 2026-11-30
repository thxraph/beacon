//! Why a tool call failed, kept in its ledger row (state step 9, decision 0064): read from the
//! error the handler returned, by its type where it has one, else by the fixed start or end of
//! its message. A new error message that matches none of these is `other` until it is added
//! here; `tests/failures.rs` makes each kind happen through the daemon.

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
    "a handoff has no module",
    "the text is ",
    "approving a proposal needs ",
    "a task pack needs ",
    "not saved; these items do not resolve",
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
/// `read` can serve.
const NO_SUCH_FILE: &[&str] = &[
    crate::read::NOT_A_FILE,
    " is excluded by the profile",
    " is a folder, not a file",
    " is the worktree's root folder, not a file",
];

/// The kind of the error a tool call failed with; one of `KINDS`.
pub fn kind(e: &anyhow::Error) -> &'static str {
    if e.downcast_ref::<serde_json::Error>().is_some()
        || e.downcast_ref::<crate::git::BadRev>().is_some()
    {
        return "bad-args";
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
    if starts(BAD_ARGS) {
        return "bad-args";
    }
    let outside = first.contains(" is outside this worktree (");
    if outside || NO_SUCH_FILE.iter().any(|s| first.ends_with(s)) {
        return "no-such-file";
    }
    "other"
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::anyhow;

    /// Each kind from the message its source writes (the daemon's own errors are made to happen
    /// in `tests/failures.rs`); a message no rule knows is `other`.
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
            (
                "this repo has no modules (no profile with a module adapter)",
                "no-modules",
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
            (
                "stale pointer: src/a.ts changed and its old version is unknown; run locate again",
                "stale-pointer",
            ),
            ("src/a.ts is not a file in this worktree", "no-such-file"),
            ("../x is outside this worktree (/r)", "no-such-file"),
            ("secret/a.ts is excluded by the profile", "no-such-file"),
            ("src is a folder, not a file", "no-such-file"),
            (
                "/r is the worktree's root folder, not a file",
                "no-such-file",
            ),
            ("no symbol named cartTotal in src/a.ts", "no-such-name"),
            ("no section named Usage in README.md", "no-such-name"),
            (
                "no module named web; run beacon pack for the list",
                "no-such-name",
            ),
            ("no task pack named fix in this repo", "no-such-name"),
            ("read needs a target or targets", "bad-args"),
            ("again must be true or false, not 3", "bad-args"),
            (
                "not a pointer or a file: \"a:\"; read takes path:start-end",
                "bad-args",
            ),
            (
                "unknown note kind \"x\"; use decision, dead-end or handoff",
                "bad-args",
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
        let parse = serde_json::from_str::<u32>("x").unwrap_err();
        assert_eq!(kind(&anyhow::Error::from(parse)), "bad-args");
        let bad = crate::git::BadRev("nope".into());
        assert_eq!(kind(&anyhow::Error::from(bad)), "bad-args");
    }
}
