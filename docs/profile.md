# The profile

A profile tells Beacon how one repository is divided into modules, what to leave out of search, and which budgets to use. It is one TOML file. Every section and key is optional; an unknown section or key is an error that names it and the file. The code is in `src/profile.rs` (format and lookup) and `src/modules.rs` (adapters). Decision [0013](decisions/0013-profile-and-modules.md) records why it works this way.

## Where profiles are looked up

For a checkout, the first match wins:

1. A file `<home>/profiles/*.toml` whose `[repo] path` equals the checkout's common git dir. The two are compared with `/` separators, without a trailing `/`, ignoring case.
2. A file `<home>/profiles/<name>.toml` with no `[repo] path`, where `<name>` is the repository's folder name: the folder holding `.git` for a normal repo (linked worktrees share it), or a bare repo's folder name without a trailing `.git`.
3. A file `.beacon.toml` at the worktree's root, read from the working tree.
4. None: no modules, no exclusions, default budgets.

`<home>` is `BEACON_HOME` or `~/.beacon`. Every file in `<home>/profiles/` is parsed to look for a matching path, so one that fails to parse makes every lookup fail with its error.

The daemon keeps each worktree's profile in memory and checks the size and modification time of `<home>/profiles/*.toml` and `.beacon.toml` on every request, so an added, changed or removed profile is picked up on the next call. A profile that fails to parse makes `index`, `status`, `locate`, `read`, `schema` and `beacon pack` fail with the parse error; Beacon never falls back to no profile.

**Edited by Beacon.** `beacon repo exclude` and the page's folder and pattern buttons ([ui.md](ui.md)) change `[exclude]` in the home profile, keeping its comments. When only an in-repo `.beacon.toml` applies, they copy it to `<home>/profiles/<name>.toml` with `[repo] path` set and edit the copy, which wins from then on; the in-repo file is never written. An edit whose result does not parse is not written; one that does replaces the file atomically. A file name made from a repo name keeps only letters, digits, `-`, `_` and `.` ([architecture.md](architecture.md#init-and-doctor)), so a profile is always written directly in `<home>/profiles/`.

## Keys

```toml
[repo]
name = "shop"
path = "D:/work/shop/.git"
default_branch = "main"

[exclude]
search = ["**/*.min.*", "vendor/**"]
never_index = [".env*", "**/*.pem", "**/secrets/**"]

[modules]
adapter = "manifest"
roots = ["apps/api/src/modules/*", "apps/web/src/modules/*"]
tests = ["tests/{module}/**"]
manifest = "manifest.ts"
surface = ["index.ts"]

[schema]
source = "docs/schema.sql"

[tests]
pattern = ["**/*.test.*"]
command = "pnpm exec vitest run {files}"

[budgets]
answer = 800
pack = 1500
card = 400
task = 1000

[hooks]
read_gate = false
```

| Key | Meaning |
| --- | --- |
| `repo.name` | A name for the repo. Kept; nothing uses it yet. |
| `repo.path` | The repo's common git dir; makes a home profile apply to that repo (lookup step 1). |
| `repo.default_branch` | Kept; nothing uses it yet. |
| `exclude.search` | Globs. Matching files are never returned by `locate`, of any kind. `read` still serves them. `occurrences` searches them and counts their matching lines on one line (`+ R in F files the profile excludes (not listed)`), never listing them. |
| `exclude.never_index` | Globs. Matching files are never read by the indexer, never returned by `locate`, and `read` refuses them with `<path> is excluded by the profile`. The adapters do not read them either, and the sync does not read or hash a matching modified or untracked file. `occurrences` neither reads nor counts them: they leave its scope before anything is read, and a `path` they match answers `<path> is excluded by the profile`, as `read` does, whether or not the file exists. |
| `modules.adapter` | `directory`, `manifest` or `workspaces` (below). Without it the repo has no modules. |
| `modules.roots` | Globs matched against folders, for `directory` and `manifest`. |
| `modules.tests` | Globs with `{module}` replaced by each module's name, matched against files; each matching file joins that module. For `directory` and `manifest`. |
| `modules.manifest` | The manifest file name inside a module folder, for `manifest`. Default `manifest.ts`. |
| `modules.surface` | File names that, directly inside one of a module's member folders, hold its public surface: what its interface card shows. Default `["index.ts"]`. `beacon init` proposes it from the code files most modules hold directly in their folder ([architecture.md](architecture.md#beacon-init)), and writes no line when that is only `index.ts`. |
| `schema.source` | The repo-relative path of one SQL file, usually a `pg_dump --schema-only` dump, that `beacon schema` and the MCP tool `schema` answer from (see [architecture.md](architecture.md#schema)). Read through the worktree's view, so an uncommitted edit counts; `never_index` does not apply to it. Without it Beacon looks for one among the files `locate` could return (decision [0045](decisions/0045-lenient-answers.md)): the dump-named `.sql` file (`DatabaseSchema.sql`, `structure.sql`, `pgdump.sql`; not in a test, fixture, vendored or generated folder) with the most `CREATE TABLE` statements, else every `.sql` file under a folder named `migrations`, `migration` or `drizzle`, in version order, each up to its down section, down migrations left out; the answer's first line says what it read ([architecture.md](architecture.md#schema)). Set it when that finds nothing or the wrong files. |
| `tests.command` | The command `impact` puts on its `run:` line, with `{files}` replaced by the tests it chose (at most 20) joined by spaces. A test goes into it only when it is the command's runner's, by one rule for every language: Cargo's (the program, after any `X=y` assignments, is `cargo`), Python's (it calls `pytest`, `py.test` or `manage.py`, or its program is a Python interpreter), PHP's (a program `phpunit`, `pest`, `paratest`, `php`, `composer` or `sail`, or a word `phpunit`, `pest`, `paratest` or `artisan`), or any other's (TypeScript's tests and those of languages without imports); each other runner's tests get a line of their own after it, in the order Rust, Python, PHP, other (`run the other tests with their own runner: <files>`). Rust tests go into a Cargo command only when it has no `{files}` (Cargo takes a path for a test name filter); else `impact` names them on a line of its own, `run the Rust tests:` and one `cargo test` per test: `cargo test --test <name>` for a package's `tests/<name>.rs` or `tests/<name>/main.rs`, for the modules with tests in such a target's folder one command over all of them, `cargo test --test <name> <module path>::` when the root is `tests/<name>/main.rs` and its `mod` lines reach the module (`tests/it/locate.rs`: `cargo test --test it locate::`; several: `cargo test --test it -- locate:: docs::`), else, or with the root or a module without tests among them, `cargo test --test <name>`; `cargo test <module path>::` for a file under `src/` (`src/store/tests/mod.rs`: `cargo test store::tests::`; a filter another one holds is left out), and nothing for any other file of a package's `tests/` folder (`tests/common/helpers.rs`), which the tests that declare it run. A command with none of its own tests is kept on its `run:` line only when it has no `{files}` and is no language's runner (`just test`), the other lines after it, since it may run them all; else there is no `run:` line for it. PHP tests not for the command are named on a line `run the PHP tests: vendor/bin/pest <files>` when the repo has Pest (`vendor/bin/pest`, or `pestphp/pest` in a `composer.json`), else `vendor/bin/phpunit <files>`; Python tests on a line `run the Python tests: pytest <files>`, a `conftest.py` given as its folder. A Django command (`python manage.py test {files}`) gets Python tests as dotted labels, relative to the folder of the `manage.py` it runs, after any `cd <dir>` before it (`polls/tests.py`: `polls.tests`; `backend/polls/tests.py` under `cd backend && python manage.py test {files}`: `polls.tests`). A module pack's `run:` line uses it too, with the module's test folders, each once per language of its tests, and its Rust test files the same way. Without it there is no `run:` line. |
| `tests.pattern` | Parsed and kept for a later wave. |
| `budgets.answer` | The default budget of `locate` and `read` when a call gives none (else 800). |
| `budgets.pack` | The budget of `beacon pack`: the module list and a module pack (else 1500). |
| `budgets.card` | The budget of an interface or contract card, `beacon pack <name> --card` (else 400). |
| `budgets.task` | The budget of a task pack, `beacon pack <name>` when the name is a task pack (else 1000). |
| `hooks.read_gate` | `true` or `false`: the read gate ([decision 0048](decisions/0048-read-gate.md)) for this repo, whatever `read_gate` in the repo list says ([ui.md](ui.md)). Without it the list decides (on when it says nothing). Any other value is an error, as for every key. |

**Globs** are matched against repo-relative paths with `/`. `*` and `?` never cross a `/`; `**` does. A pattern is anchored at the repo root, so `.env*` matches `.env.local` but not `app/.env`; write `**/.env*` for every folder.

A tracked file whose content is excluded by `never_index` keeps its index row in the worktree's view (git already lists it), but its content is never indexed unless the same content sits at another, allowed path: it has no symbols or search rows (rows from before the pattern was added are dropped at the next refresh), and `beacon status` counts it as `never indexed by the profile`, not as not yet indexed. A modified or untracked file matching `never_index` is not read by the sync at all and gets no overlay row, so the view shows a modified one at its committed hash and does not hold an untracked one. An untracked folder a pattern ending in `/**` covers whole (the part before `/**` matches the folder or a folder above it: `big/**`, `**/cache/**`) is not walked at all: its files are not counted towards the 500 of a large untracked folder, and it is never left out for size or reported as such ([decision 0023](decisions/0023-large-untracked-folders.md), 2026-11-24); a pattern for some files (`big/*.log`) covers no folder. A change to the repo's `never_index` makes the next walk count every left-out folder again. The `[schema] source` file is the exception: the sync reads it whatever `never_index` says, and a folder holding it is not covered.

## Modules

A module has a name, an optional kind, an optional one-line summary, what it needs (`requires` and `uses`, two lists of module names), and member prefixes: folders, or single files added by `modules.tests`. A file belongs to the module with the longest member prefix that contains it; a file under none belongs to no module.

Modules are worked out per worktree from its effective view (the files it holds now, overlay included), kept in the daemon's memory, and recomputed when a refresh changed the view or the profile changed. Nothing about modules is stored in the database.

### `directory`

Every folder matching one of `roots` is a member of the module named after its last path segment. Folders with the same name under different roots form one module. `tests` patterns then add files. No kind, summary or needs.

### `manifest`

Members exactly as `directory`. In addition, each member folder that holds the file named by `manifest` has it parsed with the TypeScript grammar (TSX for a `.js` or `.jsx` name), and only this shape is read:

- the `export default` statement's value, when it is an object literal, or else the first argument of a call when that is an object literal (`export default defineModule({ … })`);
- from that object, the properties `kind` (a string literal), `requires` and `uses` (arrays whose elements are string literals, or object literals with a `module` property that is a string literal).

Everything else in the file is ignored, and a file without this shape contributes nothing. The code is never run.

When several folders form one module, the first manifest (in path order) that gives a kind or summary wins, and `requires` and `uses` are merged without duplicates.

**Summary:** the first sentence of the manifest's leading block comment, or else of `index.ts` in that folder, or none. Leading means the first thing in the file after whitespace and `//` line comments. The markers (`/*`, `/**`, `*/`, a leading `*` on each line) are stripped, the lines joined with single spaces, and the text cut after the first `.`, `!` or `?` followed by a space or the end, at most 160 characters.

### `workspaces`

The package globs come from `pnpm-workspace.yaml`, read line by line: a top-level `packages:` key followed by `- 'glob'` items (quotes optional, a trailing `# comment` dropped); the list ends at the first line that is not an item. A glob starting with `!` excludes folders. Without that file, `workspaces` in the root `package.json` is used: an array, or an object with `packages`.

Each matching folder that holds a `package.json` with a `name` is a module of that name, with the folder as its member. Its summary is the `description`. `requires` is the other workspace packages among its `dependencies`; `uses` the other workspace packages among its `devDependencies` and `peerDependencies`. Both are sorted.

## What uses modules

- **`locate --module <name>`** searches only that module's files, for whichever kind was asked (code, tests or docs). A name that is no module is not an error (decision [0045](decisions/0045-lenient-answers.md)): a module's member folder is that module, another folder of the worktree (`apps/web`) keeps the files under it, else the module named closest to it (`ui-core` for `@acme/ui-core`, `UI_Core` for `ui-core`) is searched, else the whole repo; the answer's first line says which, such as `no module named ui-core; answered for the module @acme/ui-core` or `no module named testing; answered for the whole repo (modules: a, b, …)`. In a repo without modules that line starts with `this repo has no modules (no profile with a module adapter)` (or `the <adapter> adapter found no modules`). The rules are in [architecture.md](architecture.md#profile-and-modules).
- **`locate` without `--module`** picks modules first; hits inside a picked module get +30 and the answer starts with `modules: a, b`. See [architecture.md](architecture.md#locate-and-read).
- **`beacon pack`** with no name lists every module, one line each: `<name>  <kind>  requires: a, b  uses: c  <N> files  # <summary>`, leaving out empty parts. `<N>` counts the module's files in the view, of every kind. When the lines do not fit the pack budget, summaries are cut to 60 characters, then left out, then `requires` and `uses` are left out; no module is ever dropped. Last lines `task packs: a, b` and `contract cards: a, b` name the task packs and the contract cards. `beacon pack <name>` is the module's pack and `beacon pack <name> --card` its interface card ([architecture.md](architecture.md#packs-and-cards)).
- **`impact`** puts the file's module after its path, and when no test covers the file names how many test files its module has (`pack <m>`).

## Contract cards

A contract card is a hand-written Markdown file, `<home>/cards/<profile file stem>/<name>.md`, for something that is not a module (an external API, a shared protocol). For the profile `<home>/profiles/shop.toml` the folder is `<home>/cards/shop/`; for an in-repo `.beacon.toml` it is `<home>/cards/.beacon/`. `beacon pack <name> --card` (and `beacon pack <name>`) serves it, cut to the card budget, when no module has that name; a module's own card wins. Only files ending in `.md` (lower case) whose names are made of letters, digits, `-`, `_`, `.` and `@`, not starting with `.`, are listed and served. A repo without a profile has no contract cards.
- **`beacon status`** shows `profile: <file>` or `profile: none`, and `modules: <N> (<adapter>)` or `modules: none`.
