# Finding and opening code: use Beacon

When the `mcp__beacon__*` tools are available (every repo Beacon tracks), they are the required way to find and open code, for the main session and for every subagent. When you brief a subagent, tell it to use Beacon's `locate` and `read`.

- **Find with `locate`** (a name you know, or a few words). Do not use `grep`, `rg`, `find`, `Select-String`, `Get-ChildItem -Recurse` or the Grep tool to find code. Grep only to list every occurrence of a literal string (for example before a rename), and only after `locate`.
- **Open with `read`**, giving it the pointers `locate` returned, several per call through `targets`; it also takes a path, `path:N`, `path#symbol` or a symbol name defined in one place. Do not use `cat`, `head`, `tail`, `sed -n`, `Get-Content` or the Read tool to look at code. Use the Read tool only on a file you are about to edit.
- **Markdown docs too:** to find something in the docs (specs, rules, handoffs, READMEs), call `locate` with `kind: "docs"` and `read` the section pointers it returns. Do not `grep -n` or `sed -n` through `.md` files.
- **Start on a module** with `pack <module>`; a table's shape with `schema`; who uses a symbol and which tests to run with `impact` (after a change, `impact --changed`).
- If Beacon says the session's folder is not in a git repo and it follows the repo once the session has read or edited a file there, or searched with a path inside it, do that once in the repo you work in (for example read one file there) and call Beacon again. Do not give up on Beacon for that.
- If Beacon finds nothing useful, fall back to the shell and say so in one line.
