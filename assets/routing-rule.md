Beacon indexes this repository. Use its tools to find and open code:
- For "where is X" and "how does X work" questions, call `locate` instead of running `grep -r`, `rg` or `find` through the shell.
- Open code with `read` and a pointer from `locate` instead of `cat`, `sed -n` or reading a whole file, unless you will change most of the file.
- To find an exact identifier you already know, grep for it directly.
- A pointer's line numbers are for the worktree you called from.
