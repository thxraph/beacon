# 0053: `beacon upgrade` installs a build in one command; a build under `target/` refuses the user's own home; only the same program file replaces that home's daemon

- **Date:** 2026-11-24
- **Status:** accepted

## Context

An upgrade was about ten steps by hand ([install.md](../install.md) "Updating on Windows", [upgrading.md](../upgrading.md) "The steps, every time"): build, `beacon daemon --stop`, rename the installed `beacon.exe` to `beacon.old.exe` (Windows cannot overwrite a program a process runs, and every open session runs `beacon serve --mcp` from it), copy the new build, `beacon ui --no-open` (starts the daemon and its page, which keeps its address from `<home>/ui.json`), `beacon doctor`, delete `beacon.old*.exe` once nothing holds it, copy `state.db` aside first when the new build moves it to a new version (one way: older builds then refuse it), and `beacon repo sync <folder>` per listed repo after an index format change. A step skipped or done out of order cost a session: the first hook after an install pays the antivirus scan of the new file (decision [0049](0049-hook-start-up.md)), and a `beacon.old.exe` still held makes the rename fail.

Twice, a build under `target/` run without `BEACON_HOME` used the real `~/.beacon`: its client found the user's daemon running another build, replaced it (clients replace a daemon whose program stamp differs from their own), and moved `state.db` forward, one way, so the installed build refused it afterwards.

## Decision

- **`beacon upgrade`**, run from the new build (`target/release/beacon upgrade`), does the steps in this order and prints a line for each:
  1. **The target** is the program Claude Code's settings run: the `beacon` MCP entry's command, else the first Beacon hook's, when it is an absolute path (`--claude-dir` as for `init`); else `~/.cargo/bin/beacon(.exe)`; `--to <path>` overrides both. It refuses when the target is the running program itself.
  2. It prints this build's version, the installed one's (`<target> --version`; a build before 0.2.0 has none) and the home. It refuses when `state.db` is newer than this build knows (it would refuse the file), and installs nothing.
  3. **`state.db`** older than this build (its `user_version` below `state::STEPS.len()`) is copied first to `<home>/state-<version>-backup-<UTC date>/state.db` (`-2`, `-3`, ... when that folder exists), with `VACUUM INTO`: one consistent file even while hooks write to the original, keeping its `user_version`. The line says how to go back.
  4. **The daemon is stopped** as `beacon daemon --stop` does (`client::stop`, shared with it); one that does not stop within 15 seconds stops the upgrade before anything is replaced.
  5. **The old program.** On Windows (`desktop::KEEPS_OLD_PROGRAM`) every `beacon.old*.exe` beside the target is deleted unless a process still runs it (the delete fails then; it is kept and named), and the target is renamed to the first free name of `beacon.old.exe`, `beacon.old2.exe`, ...; on Linux nothing is moved, since the new file is renamed over the old one, which running processes keep.
  6. **The copy** goes to a temp file beside the target, renamed over it, so a kill never leaves half a program; when the rename fails, the old program is put back. A daemon a session started again in the meantime is stopped again.
  7. **Through the installed program** from here on, so the daemon starts from it: `<target> --version` once (its first start, which the antivirus scans), `<target> ui --no-open` when `<home>/ui.json` exists (the daemon with its page at its old address), and `<target> doctor`, whose lines are printed. Doctor's problems are reported, not an error: the build is installed by then.
  8. **The index format.** When `index.db`'s `user_version` (read before the new build opens it) differs from `SCHEMA_VERSION`, each listed repo that is not paused has its main worktree queued for the daemon's background thread (`repo.sync` with `"later": true`), and the command returns without waiting.
  9. It prints the version installed before and the one installed now.

  `--dry-run` prints the same steps (`- ...`) without doing them; it only runs `<target> --version` and pings the daemon. The upgrade resolves the home without the guard below (`home::resolve`): it is the one command a build under `target/` runs against the user's own home.
- **The guard.** When the running program lies under a `target/debug` or `target/release` folder (two consecutive path components, any case) and the home is the user's own `~/.beacon` (`BEACON_HOME` unset, or naming that folder), every command but `upgrade` fails with one line: `<exe> is a development build and would use your own Beacon home <home>: set BEACON_HOME to a scratch absolute path, or install this build with `<exe> upgrade``. `--version` and `help` answer before the check. Per entry point:
  - The hooks exit 0 and print nothing (decision [0016](0016-hooks.md): hooks never fail a session), as with a `BEACON_HOME` that is not absolute.
  - `serve --mcp` exits 1 with the line on stderr before it reads anything: Claude Code shows the server as failed in `/mcp`, the session goes on without Beacon's tools, and nothing touches the home.
  - Every other command exits 1 with the line, also those that do not use the home (`bench`, `baseline --out`), so the rule is one sentence.
  - The daemon is never refused: a client always starts it with `BEACON_HOME` set, and the guard of that client already ran.
  A build in a folder with another name (`CARGO_TARGET_DIR=/x/build`) is not caught; the rule in [development.md](../development.md) (a scratch absolute `BEACON_HOME` for every run of a build that is not installed) still applies.
- **Only the same program file replaces the user's own home's daemon.** `ping` also answers `exe`, the program file the daemon was started from (as named then). A client whose stamp differs from the daemon's replaces it, as before, unless the home is the user's own and the daemon's `exe` is another file than the client's (compared canonical, without regard to case): then it fails with a line naming `beacon daemon --stop` and a scratch `BEACON_HOME`. A daemon too old to answer `exe` is replaced as before. Any other home keeps the old rule, which the tests that replace a build with a copy rely on.
- **`BEACON_TEST_USER_HOME`** (tests only, not a setting) stands in for the user's home folder in `home::user_dir`: the user's own Beacon home is `<it>/.beacon` and the default target `<it>/.cargo/bin`. On Windows the system's home folder does not follow `USERPROFILE`, so without it a test of the user's own home would have to run against the real one.

## Consequences

- An upgrade is `cargo build --release` and `target/release/beacon upgrade`; the manual steps stay in install.md as a fallback.
- A build under `target/` can no longer replace the user's daemon or move `state.db`, by any command or hook: the guard stops it before it reads the home, and a copy elsewhere still cannot replace the installed program's daemon. Running a development build by hand needs `BEACON_HOME` (already the rule); registering `target/release/beacon` in Claude Code's settings without installing (install.md "Without installing") now works only with `BEACON_HOME` in Claude Code's environment, since the guard refuses it the user's home.
- On Windows, after an upgrade, the sessions that started before it run `beacon.old.exe` until they end; the next upgrade deletes it once nothing holds it, so at most the files still held stay.
- An open session's MCP process of an older build replaces a newer daemon only by stamp: the path it compares is the installed one, read at its start, so it keeps the new build's daemon (`client::own_exe`).
- `beacon upgrade` itself is not guarded, so it is the one command to check by hand: `--to`, `--dry-run` and the printed target before the first real run.
