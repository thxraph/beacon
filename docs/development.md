# Development

How work is done in this repo.

## Branches

- All work happens on `dev`. `main` is left alone until told otherwise.
- Each wave of work gets its own branch off `dev`, named `wave/<number>-<short-name>`, in its own git worktree under `.claude/worktrees/` (ignored by git).
- A wave branch is merged into `dev` only after it passes the checks on both systems. Nothing is pushed to `origin` unless asked.

## Who does what

- The main session writes a brief for each wave (goal, files, interfaces, done-when checks), reviews the diff and runs the verification.
- Opus `builder` agents implement. A builder creates its own worktree from `dev`, commits on its wave branch, and does not merge or push.
- A brief names what the builder must not do: touch other repos, spend tokens on real `claude` runs, write under `~/.beacon/` or `~/.claude/` from tests.

## The checks

A change is done when all three pass on Windows and on Linux:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

One test: `cargo test <test name>`. One test file: `cargo test --test cli`.

## Measuring speed

Start the daemon with `BEACON_TRACE=1` in its environment (stop a running one first with `beacon daemon --stop`; the next command starts it with the caller's environment). Each request then appends a `trace` line to `<home>/daemon.log` with the milliseconds of each phase; [architecture.md](architecture.md#the-daemon) lists the names.

Two ignored tests in `tests/speed.rs` build generated repos in the temp folder and print the trace lines:

- `trace_of_locate_and_sync_on_10000_files`: 10,000 TypeScript files in 40 modules with a `directory` profile, 2,000 Markdown files; ten `locate` calls and two repeat syncs.
- `trace_of_sync_with_ignored_and_untracked_trees`: 500 tracked files, an ignored `node_modules` of 30,000 files, an untracked folder of 100 copies each with its own ignored `node_modules`; three repeat syncs.

```
cargo test --release --test speed -- --ignored --nocapture --test-threads 1
```

Use `--release`: a debug build's times say little about the daemon users run.

## Test conventions

- Fixtures are hand-written and synthetic. No real session-log content and no code from other repos goes into this repo.
- Tests that need a git repo create one in a temp folder and set `core.autocrlf` explicitly, so results do not depend on the machine's git config.
- Tests never call the real `claude`. The bench tests use `examples/fake_agent.rs`, found by asking cargo where it built it (`cargo build --example fake_agent --message-format=json`), not by guessing a path.
- Shell commands used in tests must exist on both systems.
- To hold a request in a real daemon (a stopping daemon finishing a request, a page request during a shutdown), start it with `BEACON_TEST_SLEEP` set: its method `test.sleep` with `{"ms": N}` sleeps N milliseconds. Without the variable the method does not exist.
- Windows quirk: removing a worktree whose folder is the current directory of a running shell fails with "Permission denied". Leave the folder before removing it.
