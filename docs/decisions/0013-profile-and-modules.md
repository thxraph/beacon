# 0013: Profiles are looked up by path, then folder name, then in the repo; modules live in the daemon's memory

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 2.1 adds the per-repo profile and modules. A profile must be able to live outside the repo, because Beacon never writes into a repo it indexes and many repos will never carry a Beacon file, yet a repo that wants to ship one should be able to. Modules come from three sources of different trust: folder layout, workspace package files, and TypeScript manifest files that are real code. The daemon is long-running, so a profile edited by hand must take effect without a restart. `locate` should get better at "where in module X is Y" without hiding results when a word in the query happens to match a module.

## Decision

- **Lookup order:** a home profile whose `[repo] path` is the checkout's common git dir; then a home profile named after the repository's folder and carrying no path; then `.beacon.toml` at the worktree root; then none. The most specific home file wins, and a home file always beats the in-repo one, so a user can override what a repo ships. Every home profile is parsed during lookup, and any parse error fails the call rather than falling back.
- **Unknown keys are errors** (serde `deny_unknown_fields`), so a typo is reported with the key and the file instead of being ignored.
- **Modules are kept in memory and recomputed, not stored.** No new tables. The daemon caches each worktree's profile with the size and modification time of the profile files, and its modules with a hash of the effective view. A request reloads the profile when a stamp changed; a refresh recomputes the modules when the view hash or the profile changed.
- **The manifest is read as a fixed shape through the TypeScript grammar, never evaluated.** Only the `export default` object literal (directly or as a call's first argument) and its `kind`, `requires` and `uses` literals are read. Anything else contributes nothing.
- **The workspace list is read by line** from `pnpm-workspace.yaml` (a top-level `packages:` key and its `- item` lines), with no YAML parser dependency.
- **Picked modules boost instead of restricting.** A query that names a module (by its squashed name or by words of its name and summary) adds +30 to hits inside it and announces `modules: …` first; hits outside still appear. Restricting is what `--module` is for.
- **`never_index` leaves the blob not indexed** rather than marking it skipped, because a blob is shared by every path and worktree that holds the same content, and removing the rule should make the file searchable again without a rebuild.

## Consequences

- A repo can be given a profile without touching it, and the same profile applies to all of its linked worktrees, since they share the common dir.
- One broken file in `<home>/profiles/` breaks every repo's calls until it is fixed. That is loud on purpose; it also means an unrelated profile can block work.
- Recomputing modules costs one pass over the view per refresh that changed something, plus reading the few manifest or `package.json` files; the module list is never stale by more than the refresh window.
- A manifest written in another style (spreading a shared object, building arrays in code, `satisfies` around the object) gives no kind or needs. That is the price of not running code; the shape can be widened when a real repo needs it.
- `status` counts a `never_index` file's blob as not yet indexed.
- A +30 boost can still lose to a better match outside the module, and a common word that equals a module name boosts that module whenever it is typed.
