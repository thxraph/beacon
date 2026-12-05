# 0071: The integration tests are one test binary

- **Date:** 2026-12-01
- **Status:** accepted

## Context

B1 of the architecture review (Dashboard artifact 34), part (b); parts (a), (c) and (d) are [decision 0066](0066-test-infrastructure.md).

- `tests/` held 40 test files, each its own test target: 40 executables, each linking the whole crate and its dependencies (gix, SQLite, the tree-sitter grammars), each with its own copy of `tests/common/mod.rs`. `cargo test` ran them one after another, so each file's run lasted as long as its slowest test (`tests/store.rs` alone about 37 s).
- Running every integration test in one process changes what tests share: environment variables, statics, the process id in folder names, the sweep's "first call", and the load beside the timing tests. Each was looked for (`set_var`, `static`, `OnceLock`, `env::`, `process::id`, `#[path]`, `include_str!`, job objects) and is listed below.

**Measured** on the Windows development machine (24 threads, Rust 1.99.1, nothing else building), each round from `cargo clean`, `TMP` and `TEMP` in a scratch folder, `BEACON_UPDATE_URL=off`; two rounds before (the 40 targets, at 21057d3) and two after:

| | before 1 | before 2 | after 1 | after 2 |
| --- | --- | --- | --- | --- |
| `cargo test --no-run` from clean | 69.6 s | 56.6 s | 65.3 s | 77.0 s |
| `target/` after it | 4.76 GB | 4.76 GB | 2.02 GB | 2.02 GB |
| `cargo test --no-fail-fast`, built | 335 s | 352 s | 144 s | 137 s |
| `cargo test --no-run` after touching `src/locate.rs` | 13.1 s | 13.8 s | 7.1 s | 7.2 s |
| `target/` after that rebuild | 5.29 GB | 5.29 GB | 2.44 GB | 2.44 GB |

The full run's integration tests: 790 passed and 30 ignored, before and after; the unit tests 235 passed, before and after (1,025 passed, 30 ignored in all). Before, the 40 binaries' own times added up to about 250 s of the 335 to 352; after, the one binary takes 119 to 125 s. The clean build did not change measurably: the one test crate compiles on its own instead of beside 39 others, which costs about what the 39 links saved.

## Decision

- **One integration test binary, `it`:** `tests/it/main.rs` includes `tests/common/mod.rs` by path (`#[path = "../common/mod.rs"] mod common;`) and has a `mod` line for each test file, moved with `git mv` to `tests/it/<file>.rs`. A test file reaches the helpers with `use crate::common;`. Paths relative to a test file follow the move (`#[path = "../../build.rs"]` in `cli.rs`, `include_str!("../fixtures/…")` in `run.rs` and `schema.rs`).
- **No file is kept as its own target.** Nothing found needs a process of its own, and the timing tests passed in every one-process run:
  - **Environment variables.** Only the ignored timing tests of `tests/it/graph.rs` set `BEACON_REFRESH_MS` (and one `BEACON_TRACE`) with `set_var`; they are run alone, by name, as their comments say, and a normal run never runs them. Every other test gives its variables to the command it starts.
  - **Statics.** `index::PANIC_LOG` is set by the first daemon started in the process: the stand-in daemons that `daemon.rs`, `hook.rs`, `mcp.rs` and `served.rs` run on a thread set it, so an in-process extraction of another file that hits a too-deep content may append a line to such a stand-in's `daemon.log` (or to nothing once its folder is gone; `write_log` ignores failures). No test reads those logs. The other process-wide caches (`locate::MISSED_READS`, `impact::changed::BEFORE`, the panic log's dedup set, `client::own_exe`) are keyed by worktree or path and were already shared by the tests of each file.
  - **Folders.** All test files now share one pid in `beacon-<tag>-<pid>-<name>`; each file has its own tag, so no two make the same folder, and the helpers outside `common::folder` (`beacon-baseline-*`, `beacon-size-<pid>`) do not collide either. The sweep runs once per run of the integration tests (decision 0066, Changes).
  - **Examples built from tests.** `bench.rs`, `daemon.rs` and `run.rs` each build their example with cargo once per process; they can now do it at the same time, and cargo serialises them on its build lock.
  - **Jobs.** The tests put only child processes in Windows job objects, never the test process.
  - **Timing tests** (`extractor_safety.rs`'s linear-time checks, `run.rs`'s timeout, `ui.rs`'s port and request-time tests, the session-start hook, `mcp.rs`'s `initialize` under 2 s, `daemon.rs`'s connect under 7 s): libtest runs as many test threads as each binary did before; only the mix changed, the heavy files' tests now beside the others. Four full runs in one process passed with none of them failing, and after audit 35's fixes five more back to back (111 to 118 s for the binary each).

## Consequences

- An integration test's name is `<file>::<test>`. One test: `cargo test <test name>` (or `cargo test --test it cli::help_lists_every_command`); one file: `cargo test --test it cli::`; the integration tests only: `cargo test --test it`; the unit tests only: `cargo test --lib`. An ignored timing test: `cargo test --release --test it graph::graph_map_timing -- --ignored --nocapture`.
- A new test file goes in `tests/it/` with its `mod` line in `tests/it/main.rs`, and a line in `docs/layout.md`.
- Do not run every ignored test in one go (`cargo test -- --ignored` with no filter): the `set_var` of `graph.rs`'s timing tests now reaches every daemon the other files' ignored tests start in that run. Run them by file or by name.
- A test that brings the process down (a second panic in a guard, a stack overflow) now ends the whole integration run instead of one file's; the guards already avoid a second panic (decision 0066).
- **`impact` names the whole binary for Beacon's own tests.** By decision 0041 (V2), a file of a test target's folder other than its `main.rs` is no test to run of its own, so `impact` of `src/locate.rs` lists `tests/it/main.rs` ("imports an importer") and the line `cargo test --test it`: the whole integration suite, where it used to name `--test locate`, `--test docs` and the like. A module filter per file (`cargo test --test it locate::`) would need a change to `impact` for every Rust repo; the coarser answer is kept for 0.2.6 (audit 35). Since 2026-12-05 it names the module (Changes, below).
- **The sweep runs once per run, at its start.** Before, a folder one test binary left was taken by the sweep of a later binary of the same run; now a folder a run leaves waits for the next run's sweep. So every test removes its own: audit 35 found two that a later binary's sweep had covered for. `cold_index_of_3000_files` (`tests/it/index.rs`) made `beacon-index-<pid>-3000` by hand and now takes it from `common::folder`; `a_killed_run_leaves_the_output_so_far_in_its_log` (`tests/it/run.rs`) killed `beacon run` but left its command, `run_fixture`, sleeping 20 s with the test's folder as its current folder, which Windows will not delete. The fixture now writes its pid (`--pid-file`, its own without `--spawn-sleeper`), sleeps 10 s, and the test waits for it to end. Since then a full run leaves no folder: five full runs back to back on Windows with `TMP` and `TEMP` in a scratch folder left it empty after each.

## Changes

- **2026-12-05: `impact` names one module of a test binary.** A Rust file in a test target's folder other than its root (`tests/<name>/…` beside `tests/<name>/main.rs`, or beside `tests/<name>.rs`, which declares it through `#[path]`) that holds tests of its own (`#[test]` functions, which the symbol graph tells: `SymbolGraph::holds_tests`) is a test to run by its module path (`impact::test_module`). `impact` of `src/locate.rs` lists `tests/it/locate.rs` (as an importer, and by name: `tests/<target>/<stem>.rs` joins the Rust same-name rule beside `tests/<stem>.rs`) and runs `cargo test --test it locate::`, no longer `tests/it/main.rs` and the whole binary.
  - **The root.** It is not listed for a module of its own that is (`impact tests/it/locate.rs` lists the file itself, `its own tests`, in its place). A module without tests (shared helpers in the target's folder) is left out as before, and the root, which declares it, is listed and runs the whole target: the tests using the helpers may reach them in ways the graph does not see. A module importing its own root (an item of the root, or `use crate::common;` naming a module `#[path]` declares, which the resolver does not follow and takes for the root) does not import an importer through it: in Beacon's own tests every module reaches `tests/it/main.rs` so, and `impact tests/it/locate.rs` listed all 37 others.
  - **Several modules of one target: one command.** libtest takes several filters and runs the tests matching any of them, so the modules of one target go in one command at the place of the first, `cargo test --test it -- locate:: docs::`, split past 8,000 characters as the other commands are. Not one command per module: each would build and start the binary again and print its own summary. Not the narrowest common prefix: for `locate::` and `docs::` that is the whole binary, today's answer. A module filter beside its target run whole is left out, as a `src/` filter another one holds already was.
  - **What a filter matches.** A filter is a substring of the test's name, as a `src/` filter already is: `locate::` also runs a module `x_locate`'s tests. The module path is the default layout's (`tests/it/store/mod.rs`: `store::`; `tests/it/store/deep.rs`: `store::deep::`); a module `#[path]` declares is taken to be named after its file, since the extractor does not read `#[path]`.
  - **Unchanged:** a flat `tests/<name>.rs` (`cargo test --test <name>`), unit tests under `src/` (one `cargo test <module>::` each), a Rust file of `tests/` outside a target's folder (`tests/common/mod.rs`, no test to run, decision 0041 V2), and `impact --changed --json`'s contract v1 (decision 0050): `tests` lists the module files and `run` the commands, strings as before.
  - Tests (`tests/it/rust_imports.rs`): `a_module_of_one_test_binary_is_run_by_its_module_path` (a symbol and a file with modules of `it`, one in a folder, a `#[path]` module of `api` and a flat target; the module file itself), `a_helper_module_of_one_test_binary_runs_the_whole_binary`, `a_changed_module_of_one_test_binary_is_run_by_its_module_path` (text and JSON).
