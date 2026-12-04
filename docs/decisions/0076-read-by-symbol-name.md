# 0076: `read` takes a symbol name alone, defined in one place

- **Date:** 2026-12-04
- **Status:** accepted

## Context

Agents look up a name they already know with `locate`, then `read` a pointer it returned: two calls for one definition. `read` took a pointer, a path, `path#symbol` or a path with `symbol`, never a name alone; a name gave `<name> is not a file in this worktree`. The user approved letting `read` take the name directly when it is defined in one place.

Counted from 14 days of the user's session logs (2026-11-20 to 2026-12-04, both Claude Code folders, read-only, by a throwaway script; each log file's agents apart, the main agent and each subagent), against a copy of the current index:

| | Calls |
| --- | --- |
| `locate` calls | 4,962 |
| with a query that is one identifier or qualified name (`Cart`, `Cart.total`, `Cart::total`) | 739 |
| of those, the same agent's next Beacon call a `read` of a pointer of that answer (or `path#name`, 8 of them) | 72 |
| of those 72, the name defined in one place in the session's worktree today (one definition, or one in code beside tests) | 42 |
| several definitions | 12 |
| none today (renamed or removed since, or not a symbol) | 12 |
| session folder in no indexed worktree | 6 |

So the change saves about 42 round trips in 14 days, 3 a day, on today's habits: most single-name `locate` calls (503 of the 675 in a known worktree name one definition) were not followed by Beacon's `read` at all, the agent going on with the built-in Read or another search. Agents that learn `read` takes a name would skip the `locate` too; the count above cannot show that.

## Decision

- **A target that names no file is tried as a symbol name** (`read::answer`). Only a target without `symbol` whose resolution as before ends in `<path> is not a file in this worktree` (no file of the view, not a folder, no pointer, and for `x#y` no file `x`): every target that answered before answers the same, so a file named like an identifier (`Makefile`, `README`) is read as the file even when a symbol has that name.
- **What counts as a name:** an identifier (letters, digits, `_`, `$`, not starting with a digit), or a qualified name as `locate` reads one (`locate::qualified`, `locate::exact_of`): `Cart.total`, `Cart::total`, `Cart#total`, `Cart->total`, `cart.Cart.total` (the parent is the part before the name), `App\Models\User` (no parent after `\`), each part an identifier. A word a path of the view holds (`cart.ts`) or with an all-digit part (`v1.2`) stays a path, as in `locate`.
- **Where it is looked for:** the symbols named exactly so (case-sensitive, through the `symbol_name` index) in the view's code and test files that `locate` may return, with the parent for a qualified name; one per path and start line. Markdown sections are not looked up by name; `path#Heading` stays the way to them.
- **One definition, or exactly one in code beside ones in test files:** read as `path#symbol` reads it, the header being the pointer line as `locate` prints it (`src/cart.ts:8-10  Cart.total(): number  # Sum of the items.  [2c86f1a]`) so the agent knows where it is. Budget, session dedup, `missed` and the ledger's `full_bytes` are those of the same `path#symbol` read.
- **Several:** no error. One line `<name> has N definitions:` (`<name> has N definitions, the first 10:` past ten) and their pointer lines as `locate` prints them (body cut to 160 characters), at most ten, code before tests, then `locate`'s tie order (exported, code before tests, shorter path, path, line). Not deduplicated; counts no ledger bytes.
- **None:** the error of a missing path, still the typed `NotAFile` (so `failure::kind` and the read-time walk for an untracked file are unchanged), with a second line `no symbol is named <name> either`; among several targets it is one line, as every error there.
- **Text the agent sees:** the MCP `read` tool's `target` reads "Pointer, path, path#symbol or a name defined once": the overhead every session pays went from 691 to 696 tokens (cap 700). The routing rule is unchanged: it says only to open `locate`'s pointers with `read`, and has 4 tokens of room left. `beacon read <name>` goes through the same daemon handler.

## Consequences

- A known name is one call instead of two when it is defined once; when it is not, the second call reads one of the pointers listed, as after `locate`.
- The CLAUDE.md section `init` offers is left as it was (it lists a path, `path:N` and `path#symbol`): about 3 round trips a day are not worth every installed section reporting as an older wording in `beacon doctor` until the user runs `init` again, and the MCP tool's `target` description already tells agents.
- The error for a target that is neither says both a file and a symbol were looked for; a target that is not name-shaped (`src/gone.ts`) keeps the one-line error.
- Not covered: a name defined twice in code where one copy is test code inside a code file (a Rust `#[cfg(test)]` helper) lists both; `locate`'s place bonus (a path holding the name, a module the query picks) does not order the list; names are case-sensitive (`locate` also takes another case, at a lower score).
- Tests: `tests/it/locate.rs` (`a_symbol_name_alone_reads_its_one_definition_or_lists_several`), `tests/it/mcp.rs` (`read_of_a_symbol_name_through_the_mcp_process_and_the_command_line`).
