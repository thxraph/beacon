# 0045: A call Beacon can answer usefully is answered, with one line saying what was made of it

- **Date:** 2026-11-19
- **Status:** accepted

## Context

In the 36 hours after the last install, the user's sessions got errors from Beacon where a useful answer was possible:

- 33 `locate` calls passed a `module` that is no module: folder paths (`apps/web`, `apps/server`, `docs` with kind docs), package names without their scope (`ui-core`, `ui-components`), and names of nothing (`testing`, `web`). Each got `no module named X; modules: …`.
- 9 answers were refused by Claude Code itself: it rejects an MCP tool answer over `MAX_MCP_OUTPUT_TOKENS` of its tokens (25,000 by default) and the session sees `Error: result (… characters …) exceeds maximum allowed tokens`. Two of them: a `read` of 138,745 characters at budget 40000 and one of 62,423 characters at budget 30000. Beacon's budget counts bytes / 4, but Claude Code counted at least 25,000 tokens in 62,423 characters: 2.5 characters a token or fewer on code.
- 6 `schema` calls came from dashboard and kioskapp, whose profiles name no `[schema] source`. kioskapp keeps its PostgreSQL schema as Drizzle's SQL migrations (`CREATE TABLE`, `ALTER TABLE … ADD COLUMN`, `ADD CONSTRAINT`, a few `DROP COLUMN`, one `DROP CONSTRAINT` and `--> statement-breakpoint` comments) next to the Drizzle TypeScript schema; dashboard keeps its SQLite schema as SQL text in a list of migrations inside a TypeScript file, with no `.sql` file at all.
- 3 `note` calls of kind handoff carried a `module` and got `a handoff has no module`.

## Decision

- **`locate --module` that names no module** is answered, never refused. In order: a folder of the worktree's view keeps the files under it; else the one module whose name is close to it; else the whole repo, with modules picked as without `--module`. "Close": the two names equal, or the last `/` segment of either equal to the other or to its last segment, ignoring case with `-` and `_` the same (`modules::close`). Two or more close modules count as none. The answer's first line says which happened (`no module named ui-core; answered for the module @acme/ui-core`); a repo without modules says so in that line and still takes a folder.
- **`pack <name>`** takes a module one of whose member folders the name is, else the one close module, after modules, task packs and contract cards, and says so in its first line. Anything else keeps the error that sends to the module list: a pack of a folder that is no module, or of the whole repo, would not be a pack.
- **Over MCP, every answer stays under Claude Code's limit.** The MCP process sizes an answer at 2 characters a token: `2 × MAX_MCP_OUTPUT_TOKENS` bytes (50,000 for 25,000), the variable read from its own environment, which Claude Code passes on. 2 is a fifth under the worst rate seen (2.5); a character is at least a byte, so counting bytes is safe for any text. A call's `budget` is lowered to nine tenths of that room in Beacon's tokens (11,250 by default), so the tool cuts its own answer and its existing note says where the rest is (`read <path>:<n>-<end> for the rest`, the left-out targets). An answer still over the room, possible only when a profile sets a larger default budget and the call sets none, is cut at its last whole line with a note naming the cap. The command line keeps its budgets. The routing rule does not name the cap: it depends on the variable, and the rule is held to its token allowance.
- **`schema` without a `[schema] source`** looks for one in the view, cheaply and predictably: the one `.sql` file outside migration folders named with `schema`, `structure` or `dump`; else every `.sql` file under a folder named `migrations`, `migration` or `drizzle`, in path order, down migrations left out, fed to the existing scanner as one script. The first line of the answer says what was read. Several dump-named files and no migrations, or nothing, is an error that says where it looked and which profile key to set. The parsed schema stays cached per worktree, keyed by every file's path and blob.
- **The scanner follows migrations in sequence**: besides what it read before, `ALTER TABLE … DROP [COLUMN]`, `RENAME [COLUMN] x TO y`, `RENAME TO t` and `DROP TABLE`. Each table keeps the file of its `CREATE TABLE`, so its pointer names that migration.
- **`note` of kind handoff with a module** drops the module and says so in the answer's first line. The command line keeps refusing `--module` on a handoff as a usage error: a person there gets the usage text.

## Consequences

- The 51 failed calls of the period would each have had an answer. An agent that guesses a module name gets a narrower or a wider search than it asked for, and the first line tells it which.
- A folder name that is also a module's member folder is answered as the folder, which holds the same files.
- Schema discovery finds nothing in dashboard: its migrations live in a TypeScript file. Reading SQL out of template strings, or `schema.source` naming such a file, is left open; the error tells the session which key to set, but no key can name that file usefully today.
- Discovery can take the wrong files in a repo with SQL that is not its schema under a migrations folder, or a stray `dump.sql`; the first line names them, and `[schema] source` overrides. Migrations of two databases in one repo are read as one script.
- Not followed in migrations: `DROP CONSTRAINT`, `ALTER COLUMN … TYPE`, `DROP INDEX` and `RENAME CONSTRAINT`, so a dropped constraint or index still shows and a changed type shows the first one.
- The MCP cap reads `MAX_MCP_OUTPUT_TOKENS` on every call; a session started with a higher limit gets larger answers. If Claude Code's own counting changes, `CHARS_PER_TOKEN` in `src/mcp.rs` is the figure to revisit.
