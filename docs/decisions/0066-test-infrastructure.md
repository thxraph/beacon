# 0066: Test folders go when their test ends, a sweep takes those of dead runs, and the Linux check is one script

- **Date:** 2026-11-30
- **Status:** accepted

## Context

B1 of the architecture review (Dashboard artifact 34), parts (a), (c) and (d).

- **Size.** A full test build was about 9 GB of `target/`, most of it debug information: each test executable carried a full debug file (about 120 MB on Windows).
- **Folders.** The tests made their throwaway repos and homes in the temp folder (`beacon-<tag>-<pid>-<name>`, made by `common::folder` and a few local helpers) and most never removed them: a full run on Windows left about 580. On 2026-11-14 4,425 of them used every inode of linuxbox's `/tmp`. A test that removed its folder at its end often did so before its daemon guard ran, so the stopping daemon wrote `daemon.log` into a new folder of the same name.
- **Linux check.** The documented command was 500 characters that every brief repeated, and pushing `dev` itself to `~/beacon-ci` (which has `dev` checked out) was refused while the run went on and tested the old `dev`.

## Decision

- **`[profile.dev] debug = "line-tables-only"`** (the test profile inherits it): backtraces keep their file and line; variables and types are no longer described to a debugger.
- **A test's folder is removed when the test ends.** `test_folder::fresh` (in `src/test_folder.rs`, used by unit tests as `crate::test_folder` and included by path into `tests/common/mod.rs`) makes the folder and records it in a thread-local list. libtest runs each test on its own thread and joins it, so the list is dropped, and the folders removed, after the test function has returned or unwound: after its locals, the daemon `Guard`s among them. So the daemon is stopped before its home goes, without reordering any test's guards. The removal retries for up to a second (a process that has just exited can still hold a file on Windows) and never panics (a panic in a thread-local destructor aborts the binary).
- **A sweep for dead runs.** The first `common::folder` call in each test binary removes, in the temp folder, the directories named `beacon-<tag>-<pid>-<name>` (tag: lowercase words joined by `-`; pid: digits only; then a name) whose pid is not a running process (`daemon::spawn::is_alive`; so never this run's own). That takes the folders of a run stopped before its tests ended, or one a daemon still held at its test's end. A name of another form (the page runner's `beacon-page-<random>`, the unit tests' `beacon-state-v1-<pid>`) is never swept, nor a folder of a run still going (its pid is alive), nor a file.
- **`scripts/check-linux.sh <branch-or-commit>`** pushes the commit to `linuxbox:beacon-ci` as `check/<name>-<short commit>`, runs the documented checks there in a private run folder under `~/beacon-ci-runs` (clone, build and `TMPDIR` inside it, removed by a trap), checks that the run tests that commit, prints the tested commit and which step failed, and deletes the check branch at its end, passed or failed. `--dry-run` prints the commands.

## Consequences

- A clean full test build's `target/` went from 9.7 GB to 4.6 GB on Windows; the build time did not change measurably (figures in [development.md](../development.md#the-checks)). A debugger shows lines but not variables in a debug build; set `CARGO_PROFILE_DEV_DEBUG=true` for a session that needs them.
- A failed test's folder is removed too; to look into one, rerun the test with a breakpoint or keep a copy from inside the test.
- A helper that makes a temp folder outside `common::folder` or `test_folder::fresh` is not removed or swept; new tests use one of the two.
- A test that calls `common::folder` from a thread it spawns loses the folder when that thread ends; call it on the test's own thread.
- A pid reused by an unrelated running process keeps a dead run's folder until that process ends: the sweep errs towards keeping.
- Pointing `TMP` and `TEMP` (or `TMPDIR`) at a run's scratch folder is still advised: the folders of a run killed mid-way otherwise wait in the system temp folder for the next run's sweep.
