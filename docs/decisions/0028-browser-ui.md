# 0028: The page is served by the daemon on request, locked to this machine and one token, with no framework

- **Date:** 2026-11-14
- **Status:** accepted

## Context

The user chose a real UI in the browser, served by the same binary, to add, remove, pause and resume repos, see and forget worktrees, and edit what is left out. The page can delete index data and edit profiles. A local HTTP server can be reached by every web page the user opens (cross-site requests, DNS rebinding) and by other users of the machine. Later waves add statistics panels and maybe a graph view.

## Decision

- **Served by the daemon, only when asked.** `beacon ui` asks the daemon for the page's address. The daemon starts the listener the first time and keeps it until it stops. A daemon that was never asked opens no port. Requests go to the same handler (`ops::Ops`) the socket requests use.
- **`tiny_http` 0.12** for the listener: small, blocking, no async runtime. That fits the thread-per-connection daemon (decision 0006). Each request gets its own thread, so a 30-second `repo.add` does not block the page's other requests (the store mutex still serialises index work). Responses always carry a `Content-Length`.
- **Access rules.**
  - Bind `127.0.0.1` on a port the system picks.
  - A token of 32 bytes from `getrandom` 0.4 (added as a direct dependency), in hex, made when the listener starts. `GET /` needs it as `?t=`; otherwise a short page says to run `beacon ui`.
  - API calls must be `POST`, `Content-Type: application/json`, with the token in `X-Beacon-Token`, compared in constant time.
  - The `Host` must be `127.0.0.1:<port>` or `localhost:<port>`, which defeats DNS rebinding. An `Origin` other than the page's own is refused.
  - No CORS headers.
  - On every response: CSP `default-src 'self'; frame-ancestors 'none'`, `nosniff`, `no-referrer`, `no-store`.
  - Bodies are limited to 64 KB. Unknown paths get 404.

  A cross-site form cannot set the header or the JSON type, and a cross-site script cannot read an answer or get past the preflight.
- **The token lives in the tab.** The page stores it in `sessionStorage` and removes it from the address bar. A reload of `/` has no token, so the server sends the short page; that page loads `app.js`, which takes the token out of `sessionStorage` and loads `/?t=<token>` once. The token is removed before that retry, so a token that went stale with a restarted daemon shows the message instead of looping.
- **No framework, no build step.** Three files embedded with `include_str!`: `assets/ui/index.html`, `app.css`, `app.js`. Plain DOM code, every server value set as text, no inline script or style (the CSP forbids both), no requests anywhere but the page's own server. A new panel is one more view function and one more tab link.
- **Two page-only API methods**, answered in `src/ui.rs` rather than as socket methods: `daemon` (version, pid, uptime, home, list file, index size) and `fs.list` (folder names under a path, git repos marked; the home folder and Windows drives with no path). A browser cannot hand over a real folder path, so the add dialog browses through `fs.list`. It returns names only, never file contents.
- **OS-specific code in `src/desktop.rs`:** opening the default browser (`cmd /c start "" <url>` on Windows, `xdg-open` on Linux) and listing the Windows drives. If opening fails, `beacon ui` still prints the address and succeeds.

## Consequences

- The page works with any modern browser and no network.
- Anyone who can read the address `beacon ui` printed (the terminal, the browser's history before the address is cleaned) can use the API until the daemon stops. That is the same user, on the same machine.
- Another local user can connect to the port but has no token. The token is not a password; it stops other web pages, not someone who can read this user's memory.
- Each daemon restart (a rebuilt binary, `beacon daemon --stop`) needs `beacon ui` again.
- `tiny_http` sets no limit on the size of the request line or headers, no read timeout, and starts one thread per connection. Another process on the same machine could open many slow connections and exhaust the daemon's threads or memory; nothing off the machine can reach the listener. Accepted as a known limit (audit finding C8).

## Changes

- 2026-11-14 (audit finding C10): the retry from the short page keeps the address's `#...`, so a reload shows the same tab and repo; a malformed `#repo/...` shows the default tab instead of throwing.
- 2026-11-14 (wave 7.3b): a fourth embedded file, `assets/ui/graph.js`, holds the Graph tab; `app.js` hands it its helpers. It is served at `/graph.js` like the other assets.
- 2026-11-15 (second audit U2): every `route()` starts a new generation, and each view checks it after every answer, so a late answer never draws into, or rewrites the address of, a tab that was left. Activity's own redraws go through `route()` too.
- 2026-11-15 (second audit U5, U14, U15): the Graph tab keeps its top row across moves inside the tab and puts the focus in a fixed place after each move; asks `repo.list` and the level's method together; matches the address's `repo` as the daemon compares paths. One shared `Intl.NumberFormat` formats numbers.
- 2026-11-15 (second audit U4, U6, U8, U13): the Graph's drawing is one tab stop with arrow keys between its nodes (roving tabindex), Shift with an arrow key pans, and a node focused from the keyboard is moved inside the canvas; Fit returns to the level's opening view; the second click of a double click is ignored where a click already opens; a drag ends when the button is found released.
- 2026-11-15 (second audit U7): a module's force layouts are made once per answer, and a resize relayout (packing, scaling, names) runs at most once per animation frame.
- 2026-11-15 (second audit U3, U11, U12): modules with no edge are drawn in a labelled grid beside or under the layered module graph; the two edges of a mutual dependency are bent apart; a module's boxes of other modules are left out of a canvas too narrow for them.
- 2026-11-15 (second audit U9, U10): the Graph's search results for an earlier text are dimmed and Enter and ArrowDown ignore them until the new answer is in; signatures, panel titles and search results wrap inside their boxes.
- 2026-11-15 (second audit U16, U17, U18): `graph.js` uses `app.js`'s `panel` and legend item, one module-figures line labelled `code files`, one frame for the two three-column levels and one list-section helper; arrowhead and edge colours live in `app.css` only; dead code and rules removed; `docs/ui.md` corrected.
- 2026-11-15 (second audit U1, page side): the Graph tab opens a symbol with the `target` field the daemon hands out on every node of the `graph.*` answers, instead of building `path:start-end` itself, so two symbols on the same lines each open as themselves.
- 2026-11-15 (second audit U1, checked): with the daemon's `target` (`path:start-end#label`, `#n` for twins) two symbols on the same lines each open as themselves; the symbol view notes a `stale` pointer, the matches list says how many the daemon cut (`matches_total`), the search results end with `N more … match` (`symbols_total`, `files_total`), and an empty module graph names the profile's `adapter`.
- 2026-11-17 ([decision 0039](0039-daemon-outlives-sessions-and-stable-page.md)): the port and token are remembered in `<home>/ui.json` (mode 600 on Linux) once `beacon ui` has run, and every later daemon start serves the page again at the same address, so a daemon restart no longer needs `beacon ui` again. A taken port is replaced by one the system picks, keeping the token. The access rules are unchanged. Deleting the file and stopping the daemon stops serving the page.
- 2026-11-18 ([decision 0043](0043-page-read-only-on-the-lan.md)): the listener binds `0.0.0.0` (exclusively, on Windows with `SO_EXCLUSIVEADDRUSE`), not `127.0.0.1`. A request from this machine (a loopback peer) keeps every rule above and every method; a request from another computer on the LAN needs the same token, a `Host` naming the address it connected to or the machine's name, and gets only the read-only methods (`ui::READ_ONLY_METHODS`; 403 for `fs.list` and every method that changes something). `tiny_http` is replaced by Beacon's own listener, one request per connection, with a 16 KB header cap, a 10 s limit per request and, for LAN peers, at most 16 connections per address and 64 in all, which closes the known limit in Consequences (audit C8) for the LAN. The `daemon` answer gains `read_only`, `machine` and, for this machine, `lan`; the page hides every control that changes something when read-only.
