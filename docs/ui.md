# The repo list and the page

Beacon keeps a list of the repos it tracks. `beacon repo` manages it from the command line, and `beacon ui` opens a page in the browser that does the same through the same daemon methods. Decisions [0027](decisions/0027-repo-list-and-states.md) and [0028](decisions/0028-browser-ui.md) record why.

## The list and the three states

The list is `~/.beacon/repos.toml` (or `<BEACON_HOME>/repos.toml`):

```toml
unlisted = "track"            # or "ignore"; a missing file or key means "track"

[[repo]]
path = "D:/work/shop/.git"    # the repository's common dir, as `beacon status` prints it
paused = false
```

- **active**: listed and not paused. Beacon serves it.
- **paused**: listed with `paused = true`. Beacon does not sync, index or answer for it.
- **unlisted**: no entry. With `unlisted = "track"` (the default) it is served and tracked on first use, as before the list existed. With `unlisted = "ignore"` it is treated like a paused repo.

For a paused or ignored repo:

- `locate`, `read`, `pack`, `schema`, `impact`, `note` and `index` answer one line, not an error, and write no ledger row. Paused: ``Beacon is paused for this repository; run `beacon repo resume <name>` to use it again``. Ignored: ``Beacon does not track this repository; run `beacon repo add` in it to track it``.
- `beacon status` still works; its `state:` line says `active`, `paused`, `unlisted (tracked on use)` or `unlisted (ignored)`.
- The two hooks do nothing.
- `beacon serve --mcp` sends no routing rule and an empty tool list, so the session does not carry Beacon at all. The MCP process reads the list when it starts: a pause or resume takes effect for sessions started afterwards.
- `beacon doctor` prints one line with the state.

Paths in the list are compared like a profile's `[repo] path`: `/` or `\`, a trailing `/` and case do not matter. Beacon edits the file keeping its comments and order, and replaces it atomically. The daemon reads it again when its size or modification time changes, so a hand edit counts on the next call.

## `beacon repo`

`<repo>` is a repo's name (its profile's `[repo] name`, else the repository's folder name), its common dir, or a path inside it. A name or common dir of a known repo always means that repo; the argument is taken as a path (relative to the current folder) only when no known repo has that name, so `beacon repo pause docs` pauses the repo named `docs` even inside a repo with a `docs/` folder, while `.`, `./docs` and `src` are paths. Every subcommand works outside a git worktree.

| Command | What it does |
| --- | --- |
| `beacon repo list` | Every repo Beacon knows (listed, or in the index): name, common dir, state, whether its folder exists, its profile, synced worktrees, files and symbols in the main worktree's view, last call |
| `beacon repo add [<path>] [--dry-run]` | Writes a proposed profile if none applies (never overwrites one), lists the repo as active, then syncs and indexes that worktree. `--dry-run` only prints what it would do, with the proposed profile |
| `beacon repo remove <repo> [--profile]` | Removes the entry and the index data of the repo's worktrees, then prunes. `--profile` also deletes its profile in the Beacon home, but only one whose `[repo] path` is this repo's common dir; a home profile without that path applies to every repo of the same folder name, so it is kept and the answer says why. Notes, ledger rows, task packs and an in-repo `.beacon.toml` are never touched. With `unlisted = "track"` the repo is tracked again on its next call |
| `beacon repo pause <repo>`, `resume <repo>` | Sets `paused`; lists the repo first if it was unlisted |
| `beacon repo worktrees <repo>` | Its synced worktrees: root, whether the folder exists, tracked files, uncommitted entries, folders left out for size, last call; and how many of git's worktrees are not synced yet |
| `beacon repo forget <worktree root>` | Drops that worktree's index data and prunes. It is synced again on its next call |
| `beacon repo sync <worktree root>` | Syncs and indexes that worktree now, as `beacon index` in it does |
| `beacon repo exclude <repo> [--search G]... [--never G]... [--remove G]...` | Prints the profile's `[exclude] search` and `never_index` and the folders left out for size; the flags add patterns, `--remove` takes one out of both lists |
| `beacon repo folders <repo> [<path>]` | The folders under `<path>` in the main worktree's view, each with its file count and state: `indexed`, `search-excluded`, `never-indexed`, `left-out` (more than 500 untracked files, decision 0023) or `mixed` |
| `beacon repo unlisted [track\|ignore]` | Prints or sets the policy for unlisted repos |

**Profile edits** (`exclude`, and the page's folder buttons) go to the home profile, `~/.beacon/profiles/<name>.toml`, keeping its comments. If only an in-repo `.beacon.toml` applies, it is copied to the home profile with `[repo] path` set, and the copy is edited; the answer says so. If no profile applies, a proposed one is created as `repo add` would. An edit whose result does not parse is not written, and the error says why.

`beacon init` lists the repo too: it is `beacon repo add` plus the install question.

## `beacon ui`

```
beacon ui            # prints the address and opens it in the default browser
beacon ui --no-open  # only prints it
```

The daemon starts its HTTP listener the first time it is asked and keeps it until it stops. Without `beacon ui` it listens on nothing but its socket. If the browser cannot be started, the address is still printed. A daemon restart (`beacon daemon --stop`, or a rebuilt binary) gives a new address; run `beacon ui` again.

### Sections

The tabs, in order: Overview (shown first), Repos, Graph, Activity, Token use, Benchmark, Settings. The statistics tabs are described under [Statistics](#statistics), the Graph tab under [Graph](#graph).

- **Header:** version, the daemon's pid and uptime, the Beacon home.
- **Repos:** every repo with its state, worktrees, files, symbols and last call, and Pause or Resume and Remove per row. **Add folder** opens a dialog with a path box and a folder browser (git repos are marked); **Check folder** shows what tracking would do, with the proposed profile, and **Track** adds and indexes it. **Remove** asks first, says what is deleted and kept, and offers to delete the profile too.
- **Repo detail** (click a repo's name): state, counts, the profile's path and text; **Worktrees** with Sync now and Forget; **Folders**, browsable, with Leave out of search, Never index and Include again per folder (each adds or removes the pattern `<folder>/**` that `repo.folders` gives as the folder's `pattern`, with `[ ] * ? { }` in the folder's path escaped as `[[]`, `[]]`, `[*]`, `[?]`, `[{]`, `[}]`, so a folder named `[id]` means that folder only); **Patterns**, the two lists with a box for other globs.
- **Settings:** the policy for unlisted repos, and the list file's path.

The page is plain HTML, CSS and JavaScript embedded in the binary (`assets/ui/`: `index.html`, `app.css`, `app.js`, `graph.js` and `graph3d.js` for the Graph tab, and `favicon.svg`). It loads nothing from anywhere else. The tab icon is the header's beacon mark, served at `/favicon.svg`. After every change it reloads what it shows from the daemon. While a view or an action waits for the daemon, its message line shows `Loading…` after 300 ms and `Still waiting for the daemon. It may be indexing a repo.` after 3 s, as a status rather than an alert; a faster answer shows nothing, and the line is cleared or shows the error when the answer comes. Several actions can share one line (the Sync now buttons of the worktrees, the Add folder dialog's browse, check and Track, the Pause buttons): the one started last owns it, so an earlier one's wait or success does not touch it, and an error from any of them is shown as an alert and stays until another action starts on that line. Every move to another address (another tab, another level of the Graph tab) aborts the calls the page still waits for: their answers are dropped, so a late answer never changes the page, and many fast moves leave no call queued in the browser. An action sent just before such a move may still be done by the daemon; the page shows its result after the next reload of the view.

### Access rules

The page can remove index data and edit profiles, so only this machine, and only the address `beacon ui` printed, can use it:

- The listener binds `127.0.0.1` on a port the system picks.
- A random token (32 bytes from the system's random source, in hex) is made when the listener starts. `GET /` serves the page only with `?t=<token>`; otherwise a short page says to run `beacon ui`.
- Every `/api/<method>` call must be a `POST` with `Content-Type: application/json` and the token in `X-Beacon-Token`. Tokens are compared in constant time. Bodies over 64 KB are refused.
- A request whose `Host` is not `127.0.0.1:<port>` or `localhost:<port>` is refused, which stops DNS rebinding. A request with an `Origin` other than the page's own is refused. No CORS headers are sent, so another web page cannot read an answer or send the custom header.
- Every response carries `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'`, `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer` and `Cache-Control: no-store`. The page puts every value into the document as text, never as markup.
- The page keeps the token in the tab's `sessionStorage` and takes it out of the address bar. On a reload the server sees no token and sends the short page; its script finds the token in `sessionStorage`, removes it and loads `/?t=<token>` once, keeping the address's `#...`, so a reload shows the same tab and repo and a stale token cannot loop. A malformed address (`#repo/%`) shows the default tab.

### API

`POST /api/<method>` with a JSON object, answered `{"ok": true, "result": …}` or `{"ok": false, "error": "…"}`. The methods are the `repo.*` methods above (`repo.list`, `repo.add`, `repo.remove`, `repo.pause`, `repo.resume`, `repo.worktrees`, `repo.forget`, `repo.sync`, `repo.exclude`, `repo.folders`, `repo.unlisted`), the `stats.*` methods below (`stats.overview`, `stats.activity`, `stats.baseline`, `stats.bench`, `stats.misses`), the `graph.*` methods (`graph.modules`, `graph.module`, `graph.file`, `graph.symbol`, `graph.find`, `graph.map`, `graph.changed`; see [architecture.md](architecture.md#the-graph-methods)), plus:

- `daemon`: version, pid, uptime, home folder, list file, index file size.
- `fs.list {path}`: the folders directly under an absolute `path` (names only, never files or contents), each marked when it holds `.git`, and the parent. Without `path`: the home folder, then the drives on Windows or the root folder elsewhere.

## Statistics

Four tabs show what Beacon already records; nothing new is measured for them. Each is one daemon method (Token use two), and `beacon stats <overview|activity|baseline|bench|misses>` prints the same figures as text (`--json` for the method's answer; `--days N` and `--repo <repo>` for `activity`). How the methods work is in [architecture.md](architecture.md#statistics).

Charts are inline SVG drawn by the page. Each tool has one colour in every chart and legend; every bar has a tooltip with its exact value, and a table with the same numbers sits under each chart. An empty period or a missing file gives a sentence, not empty axes.

### Overview (`stats.overview`)

| Figure | Meaning and source |
| --- | --- |
| Daemon | Version, pid, uptime, Beacon home |
| Repos | Every repo Beacon knows (`repo.list`), by state |
| Worktrees synced | Rows of the index's `worktree` table |
| Files in views | Paths in all synced worktrees' effective views, summed over worktrees (a file in two worktrees counts twice) |
| Distinct contents | Rows of `blob`: each distinct file content once, however many worktrees hold it; split into indexed, skipped (binary, too large) and still to index |
| Symbols, doc sections | Rows of `symbol` and `doc_section` (per distinct content) |
| Index size, Index file | The pages of `index.db` by table (`dbstat`, write-ahead log included), grouped into search text, symbols, symbol uses, doc sections, views, the rest and free pages; one stacked bar and a table. The file on disk can be smaller while pages sit in the write-ahead log |
| Needs attention | One sentence per problem, with its repo: a repo folder or a worktree that is gone, a folder left out for size (more than 500 untracked files), a profile that does not parse, contents still to index. Or "Nothing needs attention" |

### Activity (`stats.activity`)

A period switch (today, 7 days, 30 days, all) and a repo filter. A period of N days is today and the N - 1 days before it, cut at midnight local time (UTC where the daemon cannot read the local offset; the page says which). All figures come from the ledger in `state.db` (one row per Beacon tool call) and, for the last panel, the hooks' touch log.

| Figure | Meaning and source |
| --- | --- |
| Calls per day | Ledger rows per day, stacked by tool; the switch shows tokens served instead |
| Per tool | Calls, tokens served (`budget::tokens` of the answer), median and 95th-percentile milliseconds in the handler, failed calls |
| read against whole files | The tokens `read` served against the tokens of the whole files it named (their bytes / 4), as `beacon ledger` prints it. A comparison, not a measured saving: an agent might not have read the whole files otherwise. Only rows that recorded the file sizes count |
| Sessions | Sessions with a ledger row in the period (command-line calls, session `cli`, not counted), and the 20 most recent with first and last call, calls and tokens (`cli` included, as in `beacon ledger`) |
| What still goes around Beacon | Only when the hooks recorded rows in the period, else one sentence why (not installed, or nothing in this period). Sessions the hooks saw and how many of them called a Beacon tool (matched on the session id; after a `/clear` the hooks record a new id that the ledger never has, since the MCP process keeps its old one, so this count is low for sessions that were cleared); bytes of files opened through Beacon's `read` (bytes served) against the built-in Read and shell reads (`cat`, `sed`, `head`, ... as the hook classifies them); the hook's rows per action; the ten files read most often through the built-in Read and the shell, with reads and the largest size one read returned (the log does not record whether a read took the whole file) |

### Token use (`stats.baseline`, `stats.misses`)

The newest `baseline-<date>.json` that `beacon baseline` writes beside its report: where tool output went by category (bytes, est. tokens = bytes / 4, share), input tokens (uncached, written to cache, total), the share re-read from cache (cache read / total input), input tokens per turn, output tokens, subagent runs by agent type with median turns and input tokens, the window the report covers and its date. With no JSON the tab names the command to run; a Markdown report from an older build needs `beacon baseline` again.

Below it, **What went around Beacon**: the newest `misses-<date>.json` that `beacon misses` writes ([benchmark.md](benchmark.md#misses)). The report's date and window, its summary lines, and one table per repo (with a total row when there are several) for searches for a name Beacon knows (with a sentence for the searches for names defined in more than 5 places, which are not counted), whole reads of indexed code and test files over 16 KB, repeat whole reads, `locate` answers not followed (calls, with pointers, not followed, share; a sentence when there was no `locate` call) and use (sessions and subagent runs, how many called Beacon, Beacon calls by tool); a sentence with the hooks' note actions when there are any; the 20 names searched for with their definitions, the bytes returned and the bytes of Beacon's `locate` answer; the 20 files read whole; and every misses report, newest first. With no report the panel names the command to run. A report the page cannot use (cut short, of another version, or a failed `stats.misses` call) gives one sentence in this panel, naming the file and why; the baseline's panels above it are drawn either way. The figures are counts by the rules of [decision 0034](decisions/0034-misses-report.md), not measured savings.

### Benchmark (`stats.bench`)

Per suite under `<home>/bench/`, its newest results folder: every run (task, arm, check, turns, input tokens, cost), and for each task with runs with Beacon both off and on, the median turns and input tokens and the passes per arm side by side. Medians count runs where the agent ran and left a transcript, as in the bench report. With no results, one sentence.

## Graph

The Graph tab draws the module, file and symbol graphs of the `graph.*` methods ([architecture.md](architecture.md#the-graph-methods)); it adds no figures of its own. A module's `files` count from these methods covers code and test files only, so the page labels it `code files`. The code is `assets/ui/graph.js`, which `app.js` hands its helpers (API call, element builders, palette), and `assets/ui/graph3d.js`, the 3D renderer (see [In 3D](#in-3d) below and decision [0035](decisions/0035-graph-in-3d.md)).

**Address:** `#graph?repo=<repo>&level=<level>&target=<target>`, with `repo` the common dir `repo.list` gives, `level` one of `modules`, `module`, `file` or `symbol` (left out for the map, the level the tab opens on: see [The map](#the-map); with the 2D drawing chosen it shows the module graph), and `target` the module name, the file path, or for a symbol the `target` string the `graph.*` answers give with each node: `path:start-end#label`, `label` being its name or `Class.name`, with `#n` added for the n-th symbol of the file with the same lines and label, so two symbols on the same lines each have their own. The page never builds a symbol's target itself; one typed by hand (a name, `Class.method`, `path:start-end`, a file path) is resolved by `graph.symbol` as the daemon resolves it. On the module graph, `target` is the chosen module; on the map, the chosen module or file (a module name first, then a path). The map and the module level add `impact=users` or `impact=needs` and `changed=1` while those overlays are on, and the module level `file=<path>` for the file chosen in 3D with `]` and `[` (where its impact starts). Every move is a new address, so the back button and a copied address return to the same view. `#graph` alone opens the repo last shown in this tab, else the first active repo; an address without `repo` gets one added and keeps its level and target. A `repo` spelled another way (`\` for `/`, a trailing `/`, other case) is taken as the listed repo and the address is rewritten with `repo.list`'s spelling. The page asks `repo.list` and the level's method together.

**Top row:** a repo picker (the active repos of `repo.list`), a search box (`graph.find` with `limit` 10, 200 ms after the last key; symbols and files, arrow keys and Enter to choose; a symbol opens at level 4, a file at level 3; until the results for the text typed are in, the shown ones are dimmed and the keys do not act on them; a list the daemon cut ends with `N more symbols match` or `N more files match`), and the breadcrumb `map › modules › module › file › symbol`, each part a link. The picker and the search box stay in place while you move inside the tab; only the breadcrumb and what is under it are drawn again. After a move inside the tab the focus goes to the picker after a picker change, to the search box after choosing a search result, to the drawing's current node after a move started in the drawing, and otherwise (a list entry, the breadcrumb, Back) to the first heading of the lists. Entering the tab from another one moves no focus.

Each level is a drawing on the left and the same content as lists on the right; the lists are the route for the keyboard and screen readers and stay readable when the drawing is crowded. Below 1,000 px the lists go under the drawing.

| Level | Method | Drawing | Lists |
| --- | --- | --- | --- |
| Modules | `graph.modules {repo}` | One circle per module, its radius growing with the log of its code file count, coloured by kind (legend; more than five kinds or none: grey). One arrow per edge from the importing module to the needed one, width by the log of `imports`; the two edges of a mutual dependency are bent apart. Modules with no edge go in a labelled grid (`no import to or from another module`) under or beside the rest. When some edge is declared: an undeclared edge dashed in the accent colour, a declared need with no import dotted grey, both in the legend. Hovering or focusing a module lights its edges and neighbours and dims the rest | The chosen module: kind, code files, symbols, Open module, what it depends on and what depends on it, each with imports, uses and `declared`, `not declared in the profile` or `declared but never imported`; then every module. No modules: one sentence that search still reaches files and symbols |
| A module | `graph.module {repo, module}` | Its files as circles (size by imports in and out; code and test files coloured, named in the list), arrows for the imports among them; groups of files that import each other drawn apart, files with no import among the drawn ones in a grid strip under them; names for the 12 files with most imports among the drawn ones and for the one under the pointer or focused. One box per other module, with its in and out counts, in a column at the left edge (modules importing this one) and the right edge (modules it imports); more than fit end in an `N more, in the list` box. When fewer than 240 px would be left for the files between them, the boxes are left out and the drawing says the modules around it are in the list | The module's figures (kind, code files, symbols), `more` as a sentence, its files with kind, symbols, in and out, and the other modules |
| A file | `graph.file {repo, path}` | Three columns: the files that import it, the file with one row per symbol (name, kind, lines, `uses / used by`, a bar for exported ones), the files it imports | The file, its symbols, importers and imports; a list the daemon cut ends with an `N more` sentence |
| A symbol | `graph.symbol {repo, target}` | Three columns: what uses it, the symbol (signature and pointer line), what it uses, neighbours grouped under their file with kind and module, curved links between the columns | The symbol with its signature and pointer line and a Copy button, users and uses grouped by file, `N more` sentences for `used_by_total` and `uses_total`. A name several files define lists the `matches` to choose from (with `matches_total` when the daemon cut them). When the address holds a pointer made from an older content of the file (`stale`), a note says the view shows what its lines hold now |

**Choosing.** On the module graph a click or Space chooses a module and Enter or a double click opens it; on the other levels a click or Enter opens a file, module or symbol (a file at level 3 and a neighbour at level 4 recentre the view). Where a click already opens, the second click of a double click is ignored, in the drawing and in the lists, since it would land on what the first one drew. The drawing is one stop of the Tab key: the arrow keys move the focus to the nearest node in that direction, and a node that takes the focus from the keyboard is moved inside the canvas. Every drawn node has a `<title>` with its exact figures; every edge has one too.

**Pan and zoom (2D).** Drag to pan, the wheel zooms around the pointer; from the keyboard, Shift with an arrow key pans by 80 px while a node has the focus, and three buttons zoom in and out about the centre and return to the opening view (Fit). The module graph opens centred with its larger side at 90% of the canvas, a module's files at 1:1 as laid out for the canvas; the three-column levels open fitted to the width at most 1:1, showing the top. Fit returns to that view. Both graphs are laid out for the canvas's size and laid out again when it changes, at most once per animation frame; the page keeps its scrollbar gutter so a scrollbar that comes and goes does not resize them.

**Layout (2D).** Both layouts are deterministic: the same answer in a canvas of the same size gives the same picture.

- *Modules: layers.* Arrows point right, from importer to needed module, so the drawing reads as the dependency direction. Cycles are broken by a greedy order (sinks last, sources first, else the module with most more outgoing than incoming edges); a module's layer is its longest path from a source, and a source sits just left of its nearest target. There are as many columns as suit the canvas's shape: a deeper graph has consecutive layers folded into fewer columns of about equal size, and edges inside a column are arcs. Then the columns, or the rows, are spread out (at most 2.5 times) so the drawing has the canvas's shape. Twelve sweeps order each column by the mean position of its neighbours, and six passes move each module towards its neighbours' height without overlap. Only modules with an edge are layered; the others go in a grid under or beside the layers, with as many columns, and on the side, that give the whole drawing the shape closest to the canvas's. Chosen over a force layout because the direction of the dependencies stays visible, and a chain of modules does not become a long thin strip once folded.
- *A module's files: groups, forces, packing.* Laid out in the canvas's own pixels between the two box columns. Files with no import among the drawn ones go in a grid strip (`no imports among these files`). The rest split into groups that import each other (connected components); each group gets a force layout: a start on a fixed spiral (most connected first, in the middle), 300 steps of repulsion, springs along imports and a pull to the middle, then overlaps pushed apart. The groups are packed in rows, largest first, at the row width that lets them fill the space best, and the whole is scaled (at most 3 times; radii and text keep their size) to fill it, with overlaps pushed apart again when it shrinks. Names are placed beside their circle where they cover no circle and no other name. Chosen because real modules are not one blob: two folders that never import each other, and many tests with one import, were thrown to the edges by one force layout over everything, and the fit then shrank the drawing to specks. A barrel imported by most of a module would put a hundred files in one layer, so layers were not used. The force layouts do not depend on the canvas's size, so they are made once per answer; a resize only packs, scales and places names again. Measured in headless Edge on the development machine with the profiler running: a module of 200 files and 1,600 imports takes about 160 to 240 ms of page script to draw the first time (most of it the force layouts) and about 30 ms per relayout when the window is resized.

### In 3D

Each level is drawn in 3D by default when the browser can create a WebGL2 context; the 2D drawing above stays as the fallback and as a choice. The buttons at the bottom right of the canvas are `Fit`, `Lines` and `Pause` (3D only), then `2D | 3D` and `Full` (see [The full window](#the-full-window)). The choice of `2D` or `3D` is kept in `localStorage` under `beacon-graph-mode`; without storage the page starts in 3D. When WebGL2 cannot be created, or the context is lost and not restored within 2 seconds, the tab shows the 2D drawing, the `3D` button is disabled, and the canvas says `3D is not available in this browser.`. A context restored later draws the tab again in 3D, and whether the map can be drawn is decided when its answer comes, so a context back by then gives the map, not its 2D stand-in. The legend and the note under the canvas change with the drawing. The lists, the address and what choosing and opening do are the same in both.

`graph3d.js` draws a scene it is handed; `graph.js` builds one per level from the same answer as the 2D drawing. Sizes and colours mean what they mean in 2D, and each node's tooltip is the 2D `<title>` text. Arrows run from the importer to what it needs, with small pulses travelling the same way; an undeclared module edge is amber and dashed, a declared need with no import dotted grey. Nodes are shaded spheres with a glow; far things fade into the background, a faint chart of rings sits under the scene (sized to where most of the nodes stand), and the scene turns slowly after 5 seconds without input. Names are drawn beside the nodes: the chosen and hovered node always, then the most important ones that do not cover each other, smaller and fainter with distance. Layouts are deterministic: the same answer gives the same scene.

| Level | 3D drawing |
| --- | --- |
| Modules | A force layout in 3D over the module edges: a start on a Fibonacci sphere with the most connected modules nearest the middle, 300 steps (above 300 modules 90,000 divided by their count, at least 60) of repulsion (stronger for well connected modules, so the hubs do not sit on each other), springs along the edges and a pull to the middle, then overlaps pushed apart. Each step also moves every module a part of the way to its height by dependency: the 2D layers' greedy order breaks the cycles, an edge going back in it is left out, and a module's height is its longest chain of needs below it, so what others need sits low on the chart and what needs it stands above, and the arrows run downwards from any angle the scene is turned to. Modules with no edge sit on a ring on the ground around the rest, named in the legend and beside the ring. Every module is named while the names fit. The opening view keeps the angle of the scene before |
| A module | The largest group of files that import each other by the same force layout, with springs at a hub weakened (a barrel imported by most files does not pull them into a ball) and the spheres pushed apart; the other groups and the files with no import among the drawn ones, each laid out on its own, on a shell just outside it. The other modules are spheres just outside the files (their distance follows the files' extent, their size against the files'): those importing this module on a cap to the left, those it imports to the right, each named with `in N · out M`, joined by one thin, quiet line each (width capped, no pulses) to the files' edge. Names for the 12 files with most imports and every other module that fits. The opening view frames the files and the modules around them |
| A file | The file in the middle, its symbols on rings around it in the plane facing the view, with their orbits drawn (exported ones green, size by `uses + used by`, capped so neighbours never meet; a ring holds as many as it has room for, then the next ring); with more than 16 symbols only the 10 most used are named, and the one under the pointer. The files that import it to the left and the files it imports to the right: a fan for up to 12, a compact cloud for more, with thin quiet lines |
| A symbol | The symbol in the middle, what uses it to the left and what it uses to the right; several from one file sit inside a translucent shell named after the file |

Levels 2 to 4 open seen from a fixed angle, so left and right keep their meaning. The opening view and `Fit` centre what they frame on the canvas as projected (not the middle of its box) and fill it, keeping a margin of 70 px at the sides and 28 px above and below for names; the chart under the scene may be cut by the canvas's edge. Where the daemon cut a list, the scene shows what the answer has and says how many more are in the list.

| Input | 3D |
| --- | --- |
| Drag | Turns the scene around its middle, with inertia |
| Right-drag, or Shift and drag | Pans |
| Wheel | Zooms towards the pointer |
| Double click on empty space | Fits the whole scene |
| One finger / two fingers | Turns / pinches to zoom and pans; three or more do nothing |
| Hover | Lights the node, its neighbours and its edges, dims the rest, and shows the node's exact figures |
| Click, double click | As in 2D: on the module graph a click chooses and a double click opens; on the other levels a click opens |
| Tab | The canvas is one stop of the Tab key, with a focus ring; it has `role="application"` and `aria-roledescription="3D graph"`, since it takes keys |
| Arrow keys | Turn the scene; with Shift, pan by 80 px (at the depth of the camera's target), as in 2D. A key the canvas does not handle leaves the slow turn alone |
| `+` and `-`, `0` | Zoom in and out, fit |
| `]` and `[` | Move to the next or previous node in order of importance, the camera following; on the module graph this chooses it; a live region names it, and any other choice too (`Nothing chosen` after Escape) |
| Enter, Space, Escape | Open the current node, choose it, clear the choice |
| `F` | Fills the browser window with the drawing, or gives the page back, as `Full` does (in 2D too) |
| `Fit` | Fits the whole scene |
| `Lines` | Shows every line, or only those of the node under the pointer or chosen (kept for the page; the map always opens with only those). The overlays' marked lines are drawn either way and do not change the choice |
| `Pause` / `Turn` | Stops or allows the slow turn and the pulses (disabled with reduced motion) |

Opening a level flies the camera from where it was to the new scene in about 650 ms. With `prefers-reduced-motion: reduce` there is no slow turn and no pulses, and a level opens without a flight. The same holds when the browser draws slowly: when frames keep coming more than 100 ms apart for 2 seconds while the scene moves (a software renderer, as on a remote desktop, or a weak GPU), the view stops the turn and the pulses, cuts instead of flying, draws only when something changes, presses `Pause`, and says under the canvas `3D draws slowly in this browser, so the scene stays still until you move it (Turn starts it again). The 2D button shows the flat drawing.`; the scenes after it in the page stay still too until `Turn` is pressed.

The page uses one canvas and one WebGL context; a new scene frees the buffers of the one before. The render loop runs only while something moves (a flight, inertia, the slow turn, pulses; with `Pause` pressed only the first two) and stops when the browser tab is hidden, the canvas is off screen or the Graph tab is left. Picking is done on the CPU from the projected node positions. The canvas follows its box and the device pixel ratio (at most 2), the latter also while the loop sleeps; while the camera is where the opening view or `Fit` put it (or on its way there), a box that changes size is fitted again.

### The full window

`Full`, in the bar at the bottom right of the drawing (2D and 3D), or the key `F` while the focus is in the drawing (not in the search box or another input, and not with Ctrl, Alt or Meta held) makes the drawing box cover the whole browser window, above Beacon's header and tabs; either again gives the page back. It fills the window, not the screen: the browser's Fullscreen API is not used, so Escape keeps its meaning (it clears the choice, closes the search results) and F11 gives the whole monitor. The mode is kept in memory only, not in the address or in storage: a reload ends it, and so does leaving the Graph tab by any route (back and forward, an edited address); coming back shows the normal layout.

- **Shown:** the drawing's own controls as in the normal layout (the bar, the 2D zoom buttons, `Impact` and `Changed`, the note on the canvas), and the top row (repo picker, search box with its results, breadcrumb) on a card at the top left, at most 900 px wide; a long breadcrumb wraps inside it. The page's loading and error line sits under the top row, and the `Impact` and `Changed` buttons (in 2D the note on the canvas) under that, so nothing covers anything else.
- **Hidden:** the legend above the drawing and the note under it, and the lists. The page behind does not scroll and keeps no scrollbar gutter.
- **Lists:** `Lists`, shown only in this mode, shows the lists as a panel over the right edge of the window: 320 px wide (at most the window's width), full height, scrolling inside itself. It lies over the drawing, so the drawing box keeps its size and the scene is not laid out again; the bar moves left of it and the top row stays clear of it. The lists are closed when the mode is entered and stay open or closed across moves.
- **Moving:** a move to another level (a double click or Enter on a node, the breadcrumb, a search result, a list entry, back and forward) comes up in the mode, and the window stays covered while the level's answer is on its way. A move after which there is nothing to draw (an error, no active repo, a repo with no modules, a module with no imports among its files) ends the mode, so its message shows in the normal layout. With the lists closed, a move that would put the focus on the lists' first heading puts it on the drawing.

### The map

The level above the module graph, `#graph?repo=<repo>` with no `level`, and the one the tab opens on in 3D. It draws the whole view from one `graph.map` call ([architecture.md](architecture.md#the-graph-methods)): every code and test file the daemon lists (at most 20,000, most connected first) as a point, inside a translucent shell per module. There is no 2D map: with the 2D drawing chosen, the address shows the module graph and the canvas says `The map needs 3D.`; the `3D` button there opens the map, and a module chosen there keeps the map's address (`target`). A repo with no modules gets one cloud of files.

- **Layout.** The shells are placed as the module graph places its modules (the same forces over the module edges, the same pull to a height by dependency, modules with no edge on a ring on the ground; above 300 linked modules the forces are worked out once and shared with the module graph, each scaled to its own spacing), a shell's radius growing with the cube root of its file count so the files are about as dense everywhere, and the shells pushed apart so none intersect. Files in no module form their own shell, `no module`. Inside a shell the files start on a Fibonacci ball, the most connected nearest the middle (the direction scrambled by a step prime to the count, so it does not follow the order), moved as a whole so that their middle is the shell's (a module's only file sits in the middle), then take three relaxation steps over the links inside the module: each file moves a fifth of the way to the middle of the files it shares links with, and stays inside its shell. On the 20,000-file synthetic repo this takes about 35 ms in the page.
- **Drawing.** A file's size grows with the log of `in + out`, code and test coloured as on the module level; a shell and its name take the module's kind colour. Module edges are drawn between the shells' surfaces as on the module graph (pulses, undeclared ones amber and dashed, declared needs with no import dotted grey), quieter than there; file links are drawn only for the file under the pointer or chosen, and for the overlays below. Names: every module while the names fit (the focused one always), a file's name when hovered or chosen, and the five most connected files of a module once the camera is near or inside its shell.
- **Choosing.** A click on a shell or its name chooses the module: it, its edges and neighbours light up, the rest dims, and the lists show its figures, `Open module` and what it depends on and what depends on it, as on the module graph. A double click or Enter flies into the shell and opens the module level. A click on a point chooses the file (its links light up; the lists show its module, kind, symbols, in and out and `Open file`); a double click or Enter opens the file level. Escape clears the choice. In the search box a file is found in place: the camera flies to it and chooses it, the map stays and the focus goes back to the search box; a symbol opens the symbol level as on the other levels.
- **Lists.** The totals (modules, files, import links, and a sentence with the count the daemon left out), the chosen module or file, the overlays' panels, then every module as on the module graph.

**Impact.** With a file or a module chosen, the `Impact` button lights everything that depends on it, transitively through the import links, coloured by distance (chosen, 1 hop, 2 hops, 3 or more, in the legend), and dims the rest; the button beside it flips the direction (`what depends on it` / `what it depends on`). A module starts from all its files. The links along which the walk first reached each file are drawn in the ramp's amber, from the importer to the file it imports. It is worked out in the page by a breadth-first walk over the links, held as compressed rows of typed arrays built once per answer: the walk alone takes about 0.3 ms for a module of 600 files on the 20,000-file map, and a whole choice with Impact on (the walk, restyling the scene and the panel) takes 3 to 11 ms of page script there on the development machine (it was 45 to 60 ms before the third audit, which made a restyle work out again only the lines at a node whose size changed). The panel gives the count per distance, then the files by distance with the tests first, each opening its file level, cut at 200 rows with the count of the rest, and a sentence on its limits: file level, through resolved imports only (dynamic forms Beacon does not resolve and external packages are not followed), and only among the files on the map when the daemon left some out. With nothing chosen and `Changed` on, it starts from the changed files: what the working tree touches.

**Changed.** The `Changed` button asks `graph.changed` and rings each changed file the scene has (modified or added; drawn larger so the ring shows on a whole map), lighting the files that import one directly one step dimmer. The panel lists the changed files by change (`modified`, `added`, `deleted`), marking those not drawn (other kinds, deleted, or not among the drawn files), each code or test file opening its file level, then the tests that import a changed file and the other files that do, each list cut at 200 rows with the count of the rest; with nothing changed, one sentence. The panel is built again only when the answer changes, not on every choice. It is asked again when the browser tab is shown again and with `Refresh`, never by polling.

Both overlays also work on the module level, over the files it draws: `Changed` as on the map, and `Impact` from the file chosen with `]` and `[`, else from the changed files; a switch to 2D and back keeps both and the chosen file. Their buttons sit at the top left of the canvas in 3D; their lists work in 2D too. A status line that is not shown announces what they found (`Impact: N files depend on …`, `Asking what changed…`, `N changed files`). With a module chosen that has no file on the map, the Impact panel says so; the files in no module are named `the files in no module`.
