# 0080: The card map: a board of cards in three columns, Used by · Inside · Uses, from the index alone

- **Date:** 2026-12-08
- **Status:** accepted

## Context

The Graph tab draws the module, file and symbol graphs correctly (decisions 0028, 0031, 0035), but a real module comes out as a dense ball, and nobody uses the tab by hand. The user picked a readable map (Dashboard artifact 127, picks A, B.1, C, D, E; artifact 130, the card extras): cards with a name, a one-line description and counts, three columns at every level (what imports into the level, what it holds, what it imports), a double click to go down a level. The idea is Floorplan's (github.com/haydenschmitty/floorplan, MIT); no code or assets are taken from it. The spec is Dashboard artifact 129, version 2 (revised after one critic round). Everything must come from the index Beacon already keeps: no AI, no tokens, nothing written into the repo.

The spec is built in three waves:

- **1a (this decision):** the board, descriptions from the index only, the change tags, Open in editor, and four card extras: the front door, focus on select, search lights the board, copy for the agent.
- **1b:** leading comments and READMEs as descriptions, outside packages (from `Cargo.toml` and `package.json`), semantic zoom, the import lists a line carries, the test badge and the notes badge.
- **D:** Recent work (decision 0081 when built), with heat and "agents miss this". These read what sessions did, not the code.

## Decision

### The daemon method

- **`graph.board {repo|worktree|cwd, module?, folder?, direct?, file?}`** answers one level, and `beacon graph board [--module M] [--folder P [--direct]] [--file F] [--json]` prints it (`src/board.rs`). No parameter: the repo. `module`: a module's files. `folder` (repo-relative, `\` read as `/`, a trailing `/` dropped): the files under it of the module given, or of no module when none is (an empty `folder` is the files in no module from the root); with `direct`, only those right in it. `file`: one file's top-level symbols. It is on the LAN's read-only list (decision 0043).
- **The answer:** `{worktree, level ("repo"|"module"|"folder"|"file"), title, doc, defines, inside: [Card], used_by: [Pill], uses: [Pill], inside_more, used_by_more, uses_more, folded, links: [{from, to, count}], changed: {added, modified, deleted}, module, folder, direct, file, with_modules}`. `Card = {id, kind, label, sub, doc, defines, files, symbols, lines, change, changed, open, path, line, front}`; a symbol's card adds `name`, `parent`, `start`, `end` and `target`, as the graph nodes carry them. `Pill = {id, kind, label, count, open}`. Ids (`c0`, `u0`, `s0`) hold for one answer only. `module`, `folder`, `direct` and `file` say which level was answered (a file's level gives its module); `with_modules` whether the repo has modules.
- **`open` is an object of the address's parameters** (`{"module": "core"}`, `{"module": "core", "folder": "src/core/model"}`, `{"folder": "src", "direct": true}`, `{"file": "src/a.ts"}`), or null; the page builds the address from it. The spec said "the address part"; an object leaves the encoding to the page (below) and reads the same from the command line.
- **Kinds:** `module`, `folder`, `code`, `test`, `symbol`, and `more` for the `N more` card. The `(no module)` card is a `folder` card with no path.
- **Errors and empty states:** an unknown module (`no module named X; modules: …`), a folder with no code or test file (`no code or test file under P/ in module M`), a file not in the view, or not code or a test, is an error naming it; a module asked of a repo without modules gives `this repo has no modules …`. An empty repo or module gives an empty `inside`, and the page says so.
- **Refreshed as the tools are** (decision 0062): within the 2-second refresh window the snapshot is not refreshed, and a new untracked file waits for the next walk (decision 0047), unlike `graph.changed`, which syncs on every call; syncing on every call would cost a `git status` per level (about 60 ms on 20,000 files) against the 50 ms target. An edit an agent makes reaches it through the hooks as it reaches the tools.
- **What is kept:** the answer without what changed against `HEAD`, per level, in `ops::Graphs` (a `Mutex<HashMap>`, at most 64 levels, cleared when full; `Graphs` is rebuilt for each change counter and profile, decision 0058). What changed is worked out on every request and laid over a copy: `HEAD` can move without the change counter moving (a `reset --soft`). There is no separate `graph.changed` call on the board.

### Levels and grouping

- **Which files:** code and test files only, as `graph.module` shows them.
- **The repo:** one card per module (every module of the profile, in name order), then `(no module)` when files are in none. A repo without modules is grouped as a folder from the root, and its `defines` says `N code and test files, by folder`.
- **A module, a folder, a repo without modules:** up to 24 files, one card per file. Past that, the files are grouped by the next path segment below their deepest common folder, so a chain of single folders is skipped by itself (the single-child collapse). Files right in that folder, beside folders, are one `(files in <prefix>)` card (`(files at the root)` at the root), which opens the same folder with `direct`. A group of one file is that file's card.
- **The spec's example did not follow its rule.** It gave Beacon's repo level as `src/index`, `src/imports`, `src/store`, `(files in src)`, `tests/…`; the written rule gives Beacon's root folders (`assets/`, `examples/`, `src/`, `tests/`, `scripts/`'s one file, `build.rs`), and `src/` then holds `daemon/`, `imports/`, `index/`, `store/`, `impact/`'s one file and `(files in src)`. The rule was built.
- **A file:** its top-level symbols. A member (a method, a Rust `impl` item, wherever it stands in the file) joins the card of the top-level symbol of the file named by its parent, whose `symbols` counts its members; a member whose holder is not in the file is a card of its own, named `Class.method`. A double click on a symbol card opens the Graph tab's symbol level (`target`).
- **At most 60 cards.** Past that, the least connected (fewest import edges across the card's border; at the file level, fewest uses and users) fold into one `N more` card, last; ties by path (a symbol's by name), the later ones fold first. `folded` lists the folded cards (at most 1,000), which the page shows when `N more` is chosen.
- **Pills:** at a module level, the other modules (and `(no module)`, last) importing into it or imported by it. At a folder level, a file of the same module (or of no module) is in the pill of the folder just below the deepest folder it shares with the level's folder, or `(files in …)` for the files right in that one; those come first, then the other modules. At a file level, the files whose symbols use its symbols or are used by them (the symbol graph), and the files it imports or that import it with no use resolved; past 12 on a side, those files are grouped per module (in a repo without modules, per folder the repo level shows: audit 46 P2). At most 12 pills a side, the most counted first; `used_by_more` and `uses_more` count the rest. A pill's count: the distinct file-to-file import edges between it and the cards (at the file level, the symbol graph's uses, and 1 for an import with none).
- **Links:** one per pair of ends that an import edge (repo, module and folder levels) or a use (file level) joins, importer to imported, with its count; the folded cards' are the `N more` card's.

### Descriptions (spec section 3, wave 1a)

- **`doc`, text from the source, which `ui::strip_source` nulls for the LAN:** a module's `summary` (decision 0013); a file's first exported symbol's stored doc that has one; a symbol's stored doc. Whitespace collapsed, at most 160 characters. Leading comments and READMEs are wave 1b.
- **`defines`, built from names only, always sent:** a module, folder or `N more` card: `N files · largest: a.ts, b.ts` (by lines); a file: `defines A, B, C` from its three largest top-level symbols (or `no symbols`); a symbol: `kind name`.
- **Names written as literals** (`graph::computed_name`, decision 0043 W2) are never put in `defines` or the front door, for anyone; a symbol card whose name is one has `defines` = its kind, and `strip_source` now also rebuilds a card's `label` when it hides such a name.

### Change tags

- `change` on a file card: `added` or `modified` (the page says `New` or `Changed`); on a symbol card at the file level: `added` when its name and parent are not in the file at `HEAD`, `modified` when its lines differ from that symbol's lines there. `changed` on a module, folder or `N more` card: how many changed files are under it, deleted ones included. The level's `changed` counts its scope's. A class card's lines hold its methods; a Rust `impl` item outside its type's lines does not mark the type's card.

### The page (`assets/ui/board.js`)

- **Address:** `#graph?repo=<repo>&level=board`, then `module` (and in it `folder`, `direct=1`) or `file`, each value through `encodeURIComponent`. Back and forward work. An address with no `level` still opens the 3D map (decision 0035). The top row has a `Board · 3D map · Graph` switch between the search box and the trail; the board's trail is `board › module › folder… › file`.
- **Layout** (hand-written, no library: decision 0028, and ELK's EPL-2.0 sits badly with GPL-3.0): SVG in the 2D drawing's `.gsvg` canvas and key handling. Three bands with headings `USED BY`, `INSIDE <title>`, `USES`. Cards with a line to another card are layered by longest path, importer left (cycles broken by depth-first back edges, visiting in the answer's order, which is by path), then ordered in each layer by the mean place of their neighbours, two sweeps down and up. A chain deeper than C = max(2, round(√(0.45 n))) columns has consecutive layers folded into C columns of about equal size, as the 2D module graph does, so a long chain of modules keeps about the canvas's shape. The others go in a grid strip under the layers. Cards are 260×96 px (the spec's "about 260×88" left no room for the front door's row) at fixed gaps; pills stack in their column in the order of the cards they join. The same answer gives the same drawing; a page check draws a board twice.
- **Lines:** square corners with rounded bends, under the cards, three widths by count. Between pills and cards always; between cards only the hovered or chosen card's, or all with `Lines`. One between two cards of a column bends round to the right; one running right to left (a cycle) goes round under the board. A line's tooltip gives its count.
- **Getting around:** a click chooses a card, a double click or `Enter` goes in, `Backspace` or the trail goes up, `0` fits (at most 1:1), `F` the full window, `/` the search box, the arrow keys move between cards; `Escape` or a click on the empty board clears the choice. Drag pans, the wheel zooms. A pill's click or `Enter` goes to its level. The bar: `Changed` (the tags) and `Lines`, then the zoom, `Lists`, `Full` and `?`; no `2D`, `3D` or `Impact`. Both toggles hold for the page while it is open.
- **The lists column:** the level's card (title, `doc`, `defines`, what changed) or the chosen card's details (its path, description, figures, front door, `Go in` or `Open symbol`, copy for the agent, Open in editor), then the lists Inside (a row chooses its card), Used by and Uses (a row goes in).
- **Focus on select (9.2):** the cards and pills with no line to the chosen card drop to 30% opacity, its lines carry their counts at the bend, its pills get the accent border.
- **Search lights the board (9.3):** with the board shown, the search box's own call (`graph.find`, ten results) marks a file or symbol card holding a hit with an amber ring and a module or folder card with `N matches inside`; `Enter` in the box goes into the first card with a hit, layers left to right, then the strip. Pills are not searched.
- **Copy for the agent (9.4):** a ⧉ on each card (for the mouse) and a button in the details copy a file's path, a symbol's `path#Name` (`Class.method`), a folder's `prefix/` or `module <name>`; nothing for `(no module)`, `(files at the root)` and `N more`. `navigator.clipboard` in a secure context (127.0.0.1); otherwise (the LAN page over plain HTTP) the text in a small selected field.
- **Front door (9.1):** `Card.front`, up to 3 symbols with the most uses from outside the card (a file's top-level symbols, its members' uses counted for them; a module's or folder's over its files), ties by name, none unused; worked out from the kept symbol graph inside the kept answer. Names, not source text: the LAN gets them.

### Open in editor (2.7)

- `<scheme>://file/<path>:<line>`, `<path>` the answer's `worktree` joined with the repo-relative path, `/` only, each segment percent-encoded but a Windows drive (`D:`), no doubled `/` after a Linux root; `idea://open?file=<encoded path>&line=<line>`. The line is 1 for a file, else the symbol's start. Schemes: `vscode` (the default), `cursor`, `zed`, `idea`, `none`, chosen in Settings (listed by scheme, since source files name no other tool) and kept in `localStorage` (`beacon.editor`); nothing else, so a link is never a web or `file:` link. Only on this machine (`daemon.read_only` false): in a file or symbol card's details, and on the Graph tab's file and symbol levels, for which `graph.file` and `graph.symbol` now give `worktree` too.

## Measured

`tests/page/speed/board.js` on the development machine, a release build, times as the page sees them (one fetch each), on the page checks' `big` repo (40 modules, 3,080 code and test files) and the 20,000-file `huge` one (60 modules), 2026-12-08:

| Call | `big` | `huge` |
| --- | --- | --- |
| The repo's board, first call of a fresh daemon (its first refresh and both graphs built in that call) | 273 to 365 ms | 727 to 752 ms |
| `graph.modules`, first call of a fresh daemon (the same refresh and graphs) | 367 ms | 739 ms |
| The repo's board, first call with the graphs kept (the level worked out) | 20 ms | 56 ms |
| A module's board, first call with the graphs kept | 16 to 17 ms | 31 to 45 ms |
| The repo's board, kept, ten calls | median 14 to 18 ms, max 17 to 25 ms | median 21 to 25 ms, max 22 to 31 ms |
| From the answer to the board drawn | 104 to 238 ms (the first after a page load the slowest) | 95 to 204 ms |

The daemon's trace of the `huge` repo's first call: `refresh=221.5 modules=81.0 symbol_graph=286.0 board=31.5 board_changed=15.3`, total 722 ms. The spec's targets (under 300 ms cold, 50 ms warm) hold for the board's own work on both repos and for a fresh daemon on `big`; on a fresh daemon with 20,000 files the first call of any graph method pays the refresh and the two graphs (about 590 ms), which the board does not change.

## Consequences

- The board answers from what `graph.*` already keeps; a level asked again while nothing changed costs the copy of its answer and the comparison with `HEAD`, which every request reads.
- A LAN peer sees the board with `defines`, counts, names and paths; every `doc` is stripped (`n1_a_lan_peer_gets_no_source_text` has markers in a manifest summary and symbol docs).
- The board is not the default view in 0.2.9; making it so is a later choice.
- Wave 1b adds leading comments and READMEs to `doc` (with a cache by content hash), outside packages as pills and cards, semantic zoom below 60%, the import lists on a line, and the test and notes badges; wave D adds Recent work (`stats.recent`), heat and "agents miss this".
- Lines between a pill and a far card pass under the cards between them.

## Audit 46 (2026-12-08)

An audit of wave 1a found no high or medium finding and seven low ones; the coordinator decided its five open points. What changed:

- **Linux lint.** A newer Rust's `needless_range_loop` flagged the loop over the files' modules in `module_cards`; it, the level's members and the pill sides in `finish` now iterate rather than index.
- **WO-1: folded symbols are hidden like cards.** A symbol folded into `N more` carries `name`, `parent`, `start` and `end` in its `folded` entry, so `ui::strip_source` rebuilds its label when the name is written as a literal (unit test `a_folded_symbol_named_by_a_literal_is_hidden_in_its_label`).
- **WO-2:** the file level's `N more` card counts the folded symbols and their members, not the members alone.
- **WO-3:** the files right at the root of `(no module)` (`{"folder": "", "direct": true}`) are titled `(files at the root)`, not `(no module)`.
- **WO-4:** the repo level's title is the repo's name as the page's picker gives it (`repo::name_from`: the profile's `[repo] name`, else the repository's folder), not the worktree's folder.
- **WO-5:** the file level's fold sums each card's uses and users in one pass over the symbols.
- **WO-6, the page:** a folder card of the files in no module counts no search hit in a module whose files lie under its path (in a repo with modules, a hit must be in no module), so `Enter` goes into a level holding the hit; dead names and a misplaced comment removed; the hover check now hovers a card with a line to another card and checks that exactly its lines show. A page check on a new generated repo `mixed` (files in no module under `src/` and `lib/`, a module under `src/modules/m/`).
- **WO-7:** a member joins its holder's card wherever it stands in the file (the holders' cards are made first, then the members), so a Rust `impl Foo` above `struct Foo` joins `Foo`'s card, as the front door already counted it.
- **P2: pills of a repo without modules.** At the file level, past 12 files on a side, the files are grouped by the folders the repo level shows (the folder right below the deepest folder holding every code and test file, or the files right in it), not into one `(no module)` pill that opened the whole repo.
- **P3: the opening fit follows the canvas.** The board, and the file and symbol levels' 2D drawings, fit again whenever the canvas changes size, until the user pans or zooms (`followSize` in graph.js's canvas; Fit and `0` start following again). The "0 fits" check compares with the Fit button at the same size, and a new check shrinks the window and expects the board fitted again. The full page checks were run three times.
- **P4:** `beacon graph board --direct` (with `--folder`) asks for a `(files in …)` level.
- **P5:** at the file level, ties in the fold go by the symbol's name (the later names fold), not by line.
- **P1** (the editor schemes `vscode`, `cursor`, `zed`, `idea` named in source files) stays as built while the user decides.

