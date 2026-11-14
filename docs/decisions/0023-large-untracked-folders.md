# 0023: A large untracked folder is left out of the view, and unchanged overlay files are not read again

- **Date:** 2026-11-14
- **Status:** accepted

## Context

On a real repository the checkout held 76,516 untracked source files in `.claude/worktrees/<name>/…`: about 140 leftover copies of the project, plain folders with no `.git` inside, not ignored. `git status` shows them as one line, `?? .claude/worktrees/`. The sync listed every one of those files, read and hashed each on every sync, and would have indexed some 65,000 copies of the project's TypeScript as if they were the project. `beacon index` did not finish in ten minutes. Two things were wrong: the cost (every sync re-read every untracked file) and the result (copies inside an untracked folder would flood `locate`).

Also, `never_index` files were hashed by the sync and only skipped by the indexer, so a secret that should never be read was read on every sync.

## Decision

- **The unit is the untracked folder as `git status` shows it**: the topmost folder that holds no tracked file. The sync no longer lets gix's status walk untracked files; it runs its own walk (`gix` dirwalk) that does not descend into such a folder and lists it instead. A folder is the unit because that is how leftover copies, generated output and unpacked downloads arrive, and because a user can see and act on it (`.gitignore` it, delete it, track part of it).
- **The count**: for each such folder, a second walk restricted to it counts the untracked files git does not ignore (`.gitignore` inside the folder applies; nested repositories are not entered), and stops as soon as the count reaches 501. A folder with more than 500 (`UNTRACKED_FOLDER_LIMIT`) is left out whole: no file in it is read or enters the view. A folder with 500 or fewer is expanded from the files that walk collected. 500 is far more than a normal new feature folder and far fewer than a copy of a project.
- **Files beside tracked files are always kept.** An untracked file directly inside a folder that holds a tracked file is a single entry, never counted. So when one file of a left-out folder is added to git's index, the folder stops being one untracked folder: its untracked files directly beside the tracked one enter the view whatever their number, and each sub-folder without a tracked file is counted and left out or kept on its own.
- **Reporting**: `SyncStats::left_out` lists the folders; they are stored per worktree in the `left_out` table (schema version 4); `beacon index` and `beacon status` print `left out <folder>/: more than 500 untracked files`; `beacon doctor` repeats each as a note, not a problem.
- **`never_index` before reading**: the sync takes the profile's `never_index` test. Matching tracked entries are removed from the in-memory index copy the status compares, so git does not read them; matching untracked files are not hashed. Neither gets an overlay row; a tracked one keeps its index row. The `[schema] source` file is exempt, because `schema` documents that it reads the source through the view whatever `never_index` says.
- **Hash reuse**: an overlay file whose hash Beacon computes (untracked, conflict, intent-to-add, type change) keeps its size and modification time (nanoseconds) in its `view` row. The next sync stats the file and reuses the stored hash when both are equal; only new or changed files are read. Modified tracked files keep the hash git's status computes, as before. Deleted files and files that became tracked drop out as before, since the overlay is rebuilt from a fresh status every sync.

## Consequences

- Measured on a generated repo (301 tracked files, one untracked folder of 20,000 small files in 100 sub-folders, 300 untracked files in 30 folders of 10), release build on Windows: first sync 120 to 136 ms, second sync with nothing changed 39 to 40 ms. The second sync reads no file; the 20,000-file folder costs one walk that stops after 501 files.
- The blind spot of the reuse: a file rewritten with the same size and its modification time restored (or rewritten twice within the file system's timestamp resolution with the same size) keeps its old hash until the size or time changes. So does an unchanged untracked file whose clean conversion changed, for example after a new `.gitattributes` rule. There is no racy-timestamp guard as git has.
  - 2026-11-14 (audit A11): while such a stale hash was kept, `read` of the file failed "try again" for ever and indexing left it pending and read it on every refresh. Now either one, on finding the content does not match, drops the row's size and time, so the next sync hashes the file again.
- A left-out folder is invisible to every tool: `read` of a path inside it answers as for any path not in the view. An agent working in such a folder must track a file in it, ignore part of it, or shrink it.
- A folder that drops to 500 files or fewer comes back on the next sync; one that grows past 500 drops out, and its blobs are pruned like any unreferenced blob.
- A large untracked folder directly beside tracked files is not protected: adding one tracked file to a flat folder of thousands of untracked files brings all of them in. The rule follows `git status`; a per-folder cap on loose files was not added.
- Each untracked folder costs one extra restricted walk per sync. A checkout with hundreds of small untracked folders pays that many walks.
