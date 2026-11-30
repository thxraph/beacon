# Development

How to work on Beacon: for anyone changing it, people and Claude Code sessions alike. Installing Beacon and setting it up for a repo is [install.md](install.md); adding a language is [adding-a-language.md](adding-a-language.md). [CLAUDE.md](../CLAUDE.md) holds the rules in short. The last section, [The maintainer's setup](), is how the maintainer runs things on their own machines: their remotes, their Linux machine, their agents.

## Ground rules

- **Windows and Linux.** Beacon builds and passes its tests on both ([decision 0002](decisions/0002-windows-and-linux.md)). OS-specific code lives only in the files `CLAUDE.md` names (`src/ipc.rs`, `src/daemon/spawn.rs`, `src/bench.rs`, `src/run.rs`, `src/desktop.rs`); everything else is the same on both. Paths are stored repo-relative with `/`.
- **Beacon's state is in `~/.beacon/`** (or `BEACON_HOME`). Beacon never writes into a repo it indexes, and neither does anyone working on it: no checks, probes, fixtures, reports or tooling go into another repo ([decision 0003](decisions/0003-other-repos-are-read-only.md)); other repos on the machine are read-only. This repo is the one exception and gets its code, tests and docs as usual.
- **Synthetic fixtures only.** No real session-log content and no code from indexed repos goes into this repo.
- **No names of other real repos or tools in source files** (code, comments, tests and their strings, assets, `build.rs`, `Cargo.toml`): use neutral names (`shop`, `shopapp`) and cite decisions by number, not by a file name that carries such a name. Docs may name them.
- **A dependency comes with the change that first uses it.**
- **Docs with the change** ([below](#docs-and-decisions)), in the same commit.
- **Simple and surgical.** The minimum that solves the problem; touch only what the change needs; match the existing style. `CLAUDE.md`'s sections 1 to 4 (Think Before Coding to Goal-Driven Execution) say it in full.

## Branches

- `dev` is the working branch. `main` is only moved when the maintainer releases; never commit to it.
- Each piece of work gets its own branch off `dev` (`wave/<number>-<short-name>` for a planned wave, `fix/<short-name>` for a fix), in its own git worktree under `.claude/worktrees/` (ignored by git). It is merged into `dev` only after it passes [the checks](#the-checks) on both systems.
- **Contributing from outside:** the GitHub repository carries `main` only. Fork it, branch from `main`, and open a pull request with the checks passing on both systems; the maintainer brings it into `dev`.
- **`SCHEMA_VERSION` across parallel branches.** When branches made in parallel each bump `SCHEMA_VERSION` (in `src/store/mod.rs`), the merge that brings in the second and each later one sets it once more, past every value any of the branches used, even when the text merges without a conflict. An index built by a build of one branch alone carries that branch's value; if the merged build kept the same number, that index would never rebuild and would keep the contents the other branches' changes parse differently. On 2026-11-16 the Shell, Rust and Python branches each went from 7 to 8 and merged still at 8 (fourth audit L9).
- **After merging two branches that both touch a test file, compile the tests** (`cargo clippy --all-targets`): the shared helpers in `tests/common/mod.rs` mean a test file imports only what it uses, so a test added on another branch can miss an import.

## The checks

A change is done when all three pass on Windows and on Linux:

```
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

One test: `cargo test <test name>`. One test file: `cargo test --test cli`. After a change, Beacon's `impact --changed` names the tests that cover it; the full run is still what counts.

- **Both systems.** Run the checks on any Linux machine (a VM, WSL or a container works) as well as on Windows; CI is not set up. The maintainer's Linux run is `scripts/check-linux.sh`.
- **Read the lint's own output**, not only the last line: a newer Rust rejects things an older one accepts (an index loop over a slice, a needless `return`, a `mut` only a `#[cfg(windows)]` block uses), so a lint can fail on one machine alone.
- **On Windows, point the tests' temp folder at your scratch folder** ([Cleaning up](#cleaning-up)): each test removes its own folders when it ends, but a run killed mid-way leaves its folders until the next run's sweep.
- **The page checks** (`tests/page/`, [below](#the-page-checks-testspage)) when a change touches the page.

**Then `cargo clean`.** After any successful build, once its output has been used, run `cargo clean` where it was built: the main checkout, a builder's or reviewer's worktree, a scratch copy with its own `CARGO_TARGET_DIR` (or delete that folder). A sequence that uses one build several times (the checks, then the release binary for the page checks and the install) cleans at its end, not between its steps. The user's standing instruction since 2026-11-21: each version bump or Rust update starts a new set of test binaries under new hashes and cargo never removes the old ones, so 97 GB had piled up in the main checkout. Since 2026-11-30 the dev and test builds keep line tables only (`[profile.dev] debug = "line-tables-only"` in `Cargo.toml`, [decision 0066](decisions/0066-test-infrastructure.md)): a clean full test build's `target/` went from 9.7 GB to 4.6 GB on Windows (each test executable's debug file from about 120 MB to about 30 MB); its build time did not change measurably (110 to 155 s either way, measured back to back while other builds ran on the machine); backtraces keep their file and line, and `CARGO_PROFILE_DEV_DEBUG=true` gives full debug information back for a debugging session. A clean rebuild costs about 1 min 45 s for the release build and 1 min 30 s for the test build on the development machine. A failed build may keep its `target/` while it is being fixed, and is cleaned once it succeeds. On linuxbox the run folder's `trap` already removes the build.

## Docs and decisions

- **Docs change with the code.** A change to behaviour, setup or architecture updates the matching doc in `docs/` in the same commit: [architecture.md](architecture.md) for how a part works and what is stored where, [install.md](install.md) for what `init`, `doctor` or `upgrade` do, [profile.md](profile.md), [ui.md](ui.md), [benchmark.md](benchmark.md) for theirs. Docs are Markdown, in `docs/`; a new doc gets a row in [docs/README.md](README.md) and in `CLAUDE.md`'s table that says when to read it.
- **[layout.md](layout.md)** has a line for every source, test and example file and fixture folder; add, move or remove the line with the file. `tests/docs_layout.rs` fails when one is missing or names a path that does not exist.
- **Decisions.** A significant design choice gets a record in `docs/decisions/`, from [0000-template.md](decisions/0000-template.md) with the next free number (`NNNN-short-title.md`), and a row in [docs/README.md](README.md#decisions) and in `CLAUDE.md`'s list. Read the earlier decision before reversing it; a later change to a decided area adds a dated section to that decision rather than rewriting it.
- **[upgrading.md](upgrading.md)** says what an existing install must do: a change to the state file, the index format (`SCHEMA_VERSION`), the hooks `init` installs, or anything a user must know goes in the section of the next version.
- **No version bump in a change.** The Cargo version (`Cargo.toml`) is raised only when a build is released and installed, with its section in upgrading.md; a feature branch leaves it alone.
- **[handoff.md](handoff.md)** is the running log of the maintainer's sessions: current state, next steps, open questions and a dated session log. A Claude Code session working on Beacon reads it first and keeps it current (`CLAUDE.md`, "Session handoff").
- `CLAUDE.md` stays short: rules and pointers. Explanations go into a doc here.

## Test conventions

- Fixtures are hand-written and synthetic. No real session-log content and no code from other repos goes into this repo.
- Tests that need a git repo create one in a temp folder and set `core.autocrlf` explicitly, so results do not depend on the machine's git config.
- **Temp folders come from `common::folder`** (or `common::repo`, which uses it) in the integration tests and from `crate::test_folder::fresh` in the unit tests. The folder is removed when its test ends, passed or failed, after the test's own guards have stopped its daemons (a thread-local list dropped as the test's thread ends), so a test need not remove it; and the first `common::folder` call of each test binary sweeps the temp folder of the `beacon-<tag>-<pid>-<name>` folders whose process is gone ([decision 0066](decisions/0066-test-infrastructure.md)). Call them on the test's own thread: a folder goes when the thread that made it ends. A tag is lowercase words joined by `-`.
- Tests never write under the real `~/.beacon/` or `~/.claude/`: they use a temp `BEACON_HOME` and a temp Claude folder (`--claude-dir`).
- Tests never call the real `claude`. The bench tests use `examples/fake_agent.rs`, found by asking cargo where it built it (`cargo build --example fake_agent --message-format=json`), not by guessing a path.
- Shell commands used in tests must exist on both systems.
- To hold a request in a real daemon (a stopping daemon finishing a request, a page request during a shutdown), start it with `BEACON_TEST_SLEEP` set: its method `test.sleep` with `{"ms": N}` sleeps N milliseconds, and with `"lock": true` holds the store's lock meanwhile (a call held behind it, for the trace's `lock`). Without the variable the method does not exist.
- `BEACON_TEST_WMI` (Windows, tests only, not a setting), read by the client that starts the daemon when breakaway from its job is refused: `fail` makes the WMI call fail with an error COM describes (it names a class that does not exist), `late` gives the WMI call no time, so the fallback start inside the job runs at once and the WMI start lands after it. `tests/daemon.rs` sets it on a client it places in a job that refuses breakaway.
- `BEACON_TEST_HOOK_WAIT_MS` (tests only, not a setting): how long `beacon hook pre-tool` waits for the daemon, in milliseconds, instead of its fixed 150 ms. Tests that assert a note or a brief set it long (`common::HOOK_WAIT`, 10 s), so a machine busy with other builds does not make the hook give up; the tests of giving up run without it.
- `BEACON_TEST_USER_HOME` (tests only, not a setting): the user's home folder for `home::user_dir`, so the user's own Beacon home is `<it>/.beacon` and `beacon upgrade`'s default target `<it>/.cargo/bin` (decision 0053). `tests/upgrade.rs` sets it, with `BEACON_HOME` at `<it>/.beacon`, to test the development-build guard and the same-program-file rule without the real home: on Windows the system's home folder does not follow `USERPROFILE`. Never run a test with `BEACON_HOME` unset unless the command is refused before it reads the home.
- `BEACON_TEST_BROKEN_COPY` (tests only, not a setting): `beacon upgrade` writes a file that is no program in place of its copy, so the test of the rollback (the installed program does not run) needs no real failure.
- `BEACON_TEST_OFFERS_WAIT_MS` (tests only, not a setting): how long `beacon serve --mcp` waits at `initialize` for the daemon's `offers`, in milliseconds, instead of its fixed 300 ms. Tests that assert which tools are offered set it long (`Mcp::start_waiting` in `tests/mcp.rs`, 10 s); the test of the real wait runs without it.
- A test that writes untracked files in a repo without feeding the post-tool hook a write, then expects the daemon to see them, starts the daemon with `BEACON_WALK_MS=0` (every refresh walks for untracked files inside the request; any other value leaves a walk due only by age to the background thread, after the answer; decision 0047); `tests/walk.rs` tests the walk's rules themselves.
- A test that copies the binary and runs the copy starts it through `common::spawn_copy`: on Linux a process another test thread forks at that moment briefly holds the copy's write handle, and the start fails with "Text file busy" (seen on 2026-11-17 in about half the full runs); the helper retries for up to 5 s.
- **Stop every daemon a test or script starts, on every way out.** A daemon started on Windows outside the caller's job (decision 0039) is not killed with the test run or the shell, so one a test leaves running stays until `beacon daemon --stop` or a reboot. The Rust tests stop theirs through `common::Guard` (and `tests/daemon.rs`'s own `Guard`), which also runs when the test panics and then stops the daemon without asserting, since a second panic would abort the whole test binary and skip every other guard. The page scripts stop theirs through `tests/page/lib.js`, which registers each scratch home's clean-up on the process's exit, on Ctrl-C and the other signals, and on an uncaught exception or rejection. After a run, check the process list by executable path for a `beacon` of your build still running.
- **Under load, wait for the condition, not for a time.** A full run starts hundreds of processes, so a fixed sleep or a tight bound fails now and then (2026-11-30). Wait on what the next step needs (a process gone through `spawn::is_alive`, a trace line, a file), with a generous deadline. A test that a process was ended proves it by what the process would have done had it lived (a marker file it writes after a few seconds: `the_time_limit_ends_the_processes_the_command_started`), not by how soon the call returns (`beacon bench` stops reading a survivor's pipes after 5 s). A test that asserts how soon something returns keeps the wrong outcome far from its bound, and starts its clock after the work it does not measure (the build of a fixture: under load it waits on other builds). A test whose steps depend on when the daemon's view changes starts the daemon with `BEACON_REFRESH_MS` and `BEACON_WALK_MS` longer than the test and refreshes with `beacon index` (`read_gate_holds_back_once_per_agent_and_file_version`): a refresh a hook answer queued otherwise runs whenever the machine lets it.
- Windows quirk: removing a worktree whose folder is the current directory of a running shell fails with "Permission denied". Leave the folder before removing it.
- No test reaches the network. The check for a newer release (decision 0057) runs only in a build outside `target/` or with `BEACON_UPDATE_URL` set: `tests/update.rs` points it at a `file://` fixture under `tests/fixtures/update/`, which curl reads, and the page runner sets it to `off` whatever build it tests. A test that runs a copy of the binary outside `target/` (`tests/upgrade.rs`, the replaced daemon in `tests/daemon.rs`, the replaced executable in `tests/mcp.rs`) sets `BEACON_UPDATE_URL=off` on its command, so the copy and what it starts (the installed copy's `doctor`, its daemon) never call GitHub.

## Running a development build

A build under `target/debug` or `target/release` refuses your own Beacon home: run it with `BEACON_HOME` set to an absolute scratch folder, and `--claude-dir <scratch>` for `init` and `doctor` ([install.md](install.md#running-a-build-without-installing-it), [decision 0053](decisions/0053-upgrade-command.md)). Stop its daemon (`beacon daemon --stop` with the same `BEACON_HOME`) and delete the folder when done. Installing a build for your own use is `beacon upgrade` ([install.md](install.md#9-updating)).

## Cleaning up

Whoever creates something temporary for the work removes it when that work is done, on every machine it was made on, on failure as on success (the maintainer's rule, also in their global `CLAUDE.md`; it applies to every session, builder and reviewer, and to contributors). Put a run's scratch work in one folder, so it goes in one step. Before a session or a subagent reports back, it checks that nothing it started still runs and nothing it made is left, and says what it removed. Where Beacon's work creates temporary things:

| Where | What | Removed by |
| --- | --- | --- |
| This machine, `%TEMP%\beacon-*` | the tests' throwaway repos and homes, page-check homes, Edge profiles (each holding Edge's own temporary files, `Importer_0_4 (N)` folders and `cv_debug.log`, since the runner points Edge's `TMP`, `TEMP` and `TMPDIR` into it; runs before 2026-11-24 left those in `%TEMP%` itself: delete them when no page run is going) | the run that made them: each Rust test removes its folders when it ends, and the first `common::folder` call of each integration test binary removes those of runs whose process has surely ended (one that cannot be checked, such as an elevated or another account's, is kept; the unit-test binary does not sweep) ([decision 0066](decisions/0066-test-infrastructure.md)); the page runner removes its own on every exit, killing each Edge's process tree first. A run killed mid-way leaves its folders until the next run's sweep, so still point `TMP` and `TEMP` at the run's scratch folder (below); delete leftovers when no test runs |
| This machine, a scratch `BEACON_HOME` (an absolute path) | any manual run of a build that is not the installed one; a build under `target/debug` or `target/release` refuses the real `~/.beacon` on every command but `upgrade` (decision 0053), so without one it only prints the line saying so | whoever started it: `beacon daemon --stop` with that home, then delete the folder |
| This machine, `.claude/worktrees/<name>` and its branch | a builder's or reviewer's worktree (its `target/` is cleaned after each successful build, see [The checks](#the-checks)) | the builder or reviewer when it is done (`git worktree remove`), the main session after merging (`git branch -d`) |
| This machine, `.claude/audits/` (ignored by git) | reviewers' reports, one file per audit (`audit<N>-<area>.md`); not under `target/`, which `cargo clean` empties after every build (a clean on 2026-11-24 deleted two open reports) | the main session once the audit's findings are fixed and recorded in the decisions |
| This machine, `~/.cargo/bin/beacon.old*.exe` (`beacon.old` on Linux) | the previous build kept at an install, because a running MCP process may hold it, and for a rollback | the next `beacon upgrade` deletes every one no process holds |
| This machine, the main checkout's `target/` | every build and test run of the main session; each version bump or Rust update starts a new set of test binaries (about 9 GB) under new hashes and the old sets stay (97 GB had piled up by 2026-11-21) | whoever built there, `cargo clean` after any successful build once its output is used ([The checks](#the-checks)); a clean release build takes about 1 min 45 s and the test build about 1 min 30 s on this machine |

The tests' throwaway folders on Windows: in Git Bash, set `TMP` and `TEMP` to a Windows-style path inside the run's scratch folder before `cargo test`, for example `S="$(cygpath -w "$SCRATCH")\tmp"; mkdir -p "$S"; export TMP="$S" TEMP="$S"`; the tests then make their `beacon-*` folders there (one full run makes about 580) and remove them as they end; what a run killed mid-way leaves goes with the scratch folder. A POSIX-style `/c/...` value did not keep them out of `%TEMP%`; a Windows-style one did (2026-11-24). On Linux, `TMPDIR` does the same.

Daemons: a daemon started from a shell inside a job now outlives that shell (decision 0039), so every test, check and manual run stops the daemons it started; check by executable path that none of your build is left.

## Measuring speed

Every request that takes 250 ms or more appends a `trace` line to `<home>/daemon.log` with the milliseconds of each phase, whatever the daemon's environment; `lock` in it is the wait for the store's lock, so a call held behind another (or behind the background refresh) shows there, and `held` how long the call then held it (a refresh takes it several times, decision 0060). Look for `Z trace ` in the log of the running daemon first. For every request's line, start the daemon with `BEACON_TRACE=1` in its environment (stop a running one first with `beacon daemon --stop`; the next command starts it with the caller's environment). The background thread's refresh writes `trace refresh` lines under the same rule. [architecture.md](architecture.md#the-daemon) lists the names.

Ignored tests in `tests/speed.rs` build generated repos in the temp folder and print the trace lines:

- `trace_of_locate_and_sync_on_10000_files`: 10,000 TypeScript files in 40 modules with a `directory` profile, 2,000 Markdown files; ten `locate` calls and two repeat syncs.
- `trace_of_locate_after_a_pause`: the same 10,000-file repo, a daemon with `BEACON_REFRESH_MS=500` and `BEACON_WALK_MS=3000`; five rounds of a `locate` after a 3.2-second pause (the walk due by age), one past the window and one inside it, with the time each call took as the client saw it and every trace line, the background refresh's included.
- `trace_of_locate_after_an_edit`: the same 10,000-file repo; six rounds of an edit of one file, `index` (whose prune removes the previous edit's blob from the second round on) and a `locate`, with every trace line.
- `trace_of_locate_in_a_worktree_after_an_edit_in_another`: the same 10,000-file repo and a second worktree of it, a daemon with `BEACON_REFRESH_MS=0`; six rounds of an edit of one file and a `locate` in the first worktree, then a `locate` in the second, with every trace line (decision 0058).
- `trace_of_locate_in_one_repo_while_another_indexes`: a repo of 200 files and the 10,000-file repo; `locate` in the small one every 20 ms, each refreshing it, while another connection indexes the large one from cold; the calls' times as the client saw them (median, 90th percentile, maximum), the slowest call's trace, and how often and how long the cold index held the store's lock (decision 0060).
- `trace_of_sync_with_ignored_and_untracked_trees`: 500 tracked files, an ignored `node_modules` of 30,000 files, an untracked folder of 100 copies each with its own ignored `node_modules`; three repeat syncs.

```
cargo test --release --test speed -- --ignored --nocapture --test-threads 1
```

Use `--release`: a debug build's times say little about the daemon users run.

## The page in headless Edge

The page (`beacon ui`) is checked by script in headless Edge over the DevTools protocol (the checks kept in the repo: [below](#the-page-checks-testspage)), against a scratch `BEACON_HOME` (an absolute path) with synthetic repos, never the real home and never another repo on the machine.

- **Always** pass `--disable-extensions` and a fresh `--user-data-dir`; without them the installed extensions open their welcome pages.
- `--headless=new --remote-debugging-port=0`: Edge writes the port it picked to `DevToolsActivePort` in the user-data folder; `http://127.0.0.1:<port>/json/list` gives the page's WebSocket address. Node 22 and later have `WebSocket` and `fetch` built in, so a driver needs no package.
- **WebGL2 headless:** `--use-angle=swiftshader --enable-unsafe-swiftshader` gives a software context (renderer `ANGLE (Google, Vulkan 1.3.0 (SwiftShader Device (Subzero)))`). It is slow: frame times measured with it are a floor, not the real figure. On Windows `--use-angle=d3d11 --enable-gpu --ignore-gpu-blocklist` reaches the machine's GPU from headless Edge.
- `Emulation.setEmulatedMedia` with `prefers-reduced-motion: reduce` checks reduced motion; `Emulation.setTouchEmulationEnabled` with `Input.dispatchTouchEvent` checks touch.
- To check the 2D fallback, refuse WebGL2 in the run, not in the page: `Page.addScriptToEvaluateOnNewDocument` with a script that makes `HTMLCanvasElement.prototype.getContext('webgl2')` return null. Context loss: `canvas.getContext('webgl2').getExtension('WEBGL_lose_context')`, then `loseContext()` and `restoreContext()`.
- The 3D view answers scripted checks: `beaconGraph3d.inspect()` gives the current scene's number, the hovered and chosen nodes, the camera, whether it is flying or running, and each node's place on the screen; `beaconGraph3d.objects()` counts the GL buffers, arrays and programs alive (for leak checks across level changes).
- The page's files are embedded at build time; while iterating, `Fetch.enable` on `*/graph3d.js` and the other assets with `Fetch.fulfillRequest` serves them from the working tree without a rebuild (keep the CSP header on the reply).

### The page checks (`tests/page/`)

The Graph tab's script has no Rust test that can see it, so its checks are Node scripts over the DevTools protocol in `tests/page/`, run by hand and by the main session, not by `cargo test`. They need Node 22 or later (built-in `WebSocket` and `fetch`; no npm package) and Microsoft Edge (on Windows its usual install path; elsewhere `microsoft-edge` on the `PATH`, or set `BEACON_EDGE` to the browser to use).

```
cargo build --release
node tests/page/run.js target/release/beacon.exe
```

- The runner builds nothing: it takes the binary to test. It makes a scratch `BEACON_HOME` and synthetic repos (`tests/page/gen.js`: `big`, 40 modules and 3,000 files, about 30 s to make and index) under the system temp folder, runs each check of `tests/page/checks.js` in a fresh headless Edge with its own profile folder, deletes all of it afterwards, stops the daemon it started, and exits non-zero when any assertion failed. Every check also fails on an exception or console error in the page. A run that ends before its summary line (`N passed, M failed`) exits 1 and says `stopped before the summary`; a DevTools call fails when Edge exits or its socket closes, and after 120 s without an answer, so a browser that dies or hangs fails the check it was in rather than letting Node end the run with exit 0 (audit of 2026-11-24, M2).
- Names after the binary run only the checks whose name starts with one of them (`node tests/page/run.js <beacon> leaks`).
- `--assets assets/ui` serves the page's files from the working tree instead of the binary (the scripts, `app.css` and the fonts; `index.html` still comes from the binary, since a page the runner served itself could not call the daemon on the LAN address), so a change to them needs no rebuild while iterating; `--home <dir>` keeps the scratch home and repos in that folder and reuses them next time; `--sw` uses software GL (SwiftShader) instead of the GPU (the default on Windows: `--use-angle=d3d11`).
- `tests/page/speed/` holds the scripts that measure rather than check (frame times, handler times, profiles, CPU): each prints figures and asserts nothing. They take the same arguments; use `--home` there, since the `huge` repo (60 modules, 20,000 files) takes a few minutes to make and index. `map.js` (the map: answer to first frame, frames idle and with the pointer moving, the click handlers of a choice with and without Impact, a flip, ten `]` steps), `changed.js` (the Changed overlay with every file of a repo changed; restores the repo with `git checkout`), `cpu.js` (Windows: the browser's CPU while the view is left alone, with `Pause`, and with the tab left) and `layout.js` (stubbed answers of 100 to 1,000 modules: layout times and where the first modules land, to compare pictures).
- `tests/page/shots.js <beacon> <out dir> --sw` takes screenshots of the drawing on the four 2D levels of `big`; given an earlier set in `<out dir>/../before`, it says which differ, pixel for pixel. Use it when a change touches code the 2D drawing uses; use `--sw`, since the GPU's rasterizer can differ by a few pixels between two runs of the same page.
- On software GL (`--sw`, and on a machine without a GPU) the 3D view finds its frames slow and goes still by itself after 2 seconds; the checks allow for it.

