# 0018: Surface files are named in the profile, re-exports are followed one level, packs name cards instead of inlining them, contract cards are files in the home folder, and nothing is cached

- **Date:** 2026-11-14
- **Status:** accepted

## Context

Wave 2.4 builds `beacon pack <module>`, the ready-made context an agent asks for when it starts work on a module, and `beacon pack <module> --card`, the short public surface of a module others depend on. Both must fit a token budget (1500 and 400 by default) on a repo of 40 modules, where a module's public surface is spread over a few known files (`index.ts`, `contract.ts`, …) that mostly re-export from deeper files. The index stores each blob's symbols and import specifiers, but not the names a file re-exports. Some things an agent depends on are not modules of the repo at all (an external API, a protocol), and nothing in the repo describes them in a form Beacon can read. Beacon never writes into a repo it indexes.

## Decision

- **Surface files are named in the profile**, `[modules] surface`, default `["index.ts"]`, looked for directly inside each member folder. Guessing them from imports or from what other modules use would be slower and less predictable; a repo's convention is one line of profile.
- **Re-exports are followed one level**, by parsing the surface file's text with the TypeScript grammar when the card is built: `export { a, b as c } from` and `export * from` point at the target file's own exported symbols. The specifier is resolved against the view (as written, `.js` to `.ts`/`.tsx`, then `.ts`, `.tsx`, `/index.ts` appended); anything else is skipped. Following chains or storing re-export names would mean an index schema change for a case the target repo does not need yet.
- **Cards are referenced by name from a pack, never inlined.** A pack's `needs` section names `(pack <x> --card)` for each needed module with a surface file; the agent fetches only the cards it needs, and the pack stays within its budget whatever the module depends on. The pack's own `surface` section shows the module's card lines, cut to half of what the other sections leave.
- **Contract cards are hand-written Markdown files** in `<home>/cards/<profile file stem>/<name>.md`, served when no module has the name; a module's own card wins. They live in the home folder, next to the profile, because Beacon does not write into the repo and the user owns their content.
- **Cuts are by priority.** A card that does not fit keeps functions and classes, then types, then constants. A pack that does not fit drops whole sections from the bottom (decisions, tests, needs, surface, files), never its first three lines. The module list never drops a module: it shortens summaries, then drops them, then drops `requires` and `uses`.
- **No cache.** Packs and cards are built on every call from the effective view, which the daemon already keeps fresh.

## Consequences

- Measured with the ignored test `pack_and_card_timing` (release build, Windows): on a generated repo of 5,000 TypeScript files in 40 modules, with 20 `export *` re-exports per surface file, a pack takes a median of 20.2 ms (min 16.7, max 27.8) and a card 18.6 ms (min 13.7, max 20.2) over 20 calls. Both are under the 50 ms threshold set for caching, so there is no per-worktree cache to invalidate. Each call reads the whole view from the store; if the time grows, a cache would key on the view hash and profile stamp the daemon already keeps for modules.
- A symbol re-exported through two levels (`index.ts` → `routes/index.ts` → `routes/a.ts`) is missing from the card unless the middle file is itself a surface file.
- A named re-export is shown with the target's own name; `b as c` shows `b`.
- The `slots` line reads only the manifest shape `slots: [call({ name: '…' }), …]`; other shapes give no slots.
- Contract cards are per profile file, so a repo without a profile has none, and two repos sharing a profile share their cards.

## Changes

- **2026-11-14:** Re-export specifiers are resolved by `impact::resolve` (decision 0019), the one resolver for relative specifiers, instead of a copy with fewer rules. Cards of repos whose surface files re-export from `.jsx` files (written `.jsx` or without an extension), from `index.tsx` or `index.js` folders, or from `.js`/`.mjs` files now show those symbols, where they were silently missing. `export { default as X } from` now shows the target's `export default` symbol instead of nothing.
