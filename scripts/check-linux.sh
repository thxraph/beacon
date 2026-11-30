#!/usr/bin/env bash
# Runs Beacon's checks on Linux on the ssh host `linuxbox` (docs/development.md, "Linux on
# linuxbox"): pushes the commit to linuxbox's ~/beacon-ci as check/<name>-<short commit>-<pid>
# (the local shell's pid: each run has its own branch), runs `cargo fmt --check`,
# `cargo clippy --all-targets -- -D warnings` and `cargo test` in a private run folder under
# ~/beacon-ci-runs (the clone, the build and the tests' temp folders inside it, removed at its
# end), prints the tested commit and a summary, and deletes the check branch at the end, passed
# or failed. Exits with the run's status.
#
# Usage: scripts/check-linux.sh [--dry-run] <branch-or-commit>
#   --dry-run  print the commands it would run and run none of them
set -euo pipefail

host=linuxbox
usage() {
    echo "usage: scripts/check-linux.sh [--dry-run] <branch-or-commit>" >&2
    exit 2
}

dry=0
if [ "${1-}" = --dry-run ]; then
    dry=1
    shift
fi
[ $# -eq 1 ] || usage
case $1 in -*) usage ;; esac
ref=$1
commit=$(git rev-parse --verify --quiet "$ref^{commit}") || {
    echo "check-linux: not a commit: $ref" >&2
    exit 2
}
short=$(git rev-parse --short "$commit")
# `dev` itself cannot be pushed to ~/beacon-ci, which has it checked out: every run gets its own
# branch, named from the argument with only letters, digits, `.` (never two in a row), `_` and
# `-`, and the shell's pid, so two runs of one commit do not share (and delete) one branch.
name=$(printf '%s' "$ref" | sed -e 's/[^A-Za-z0-9._-]\{1,\}/-/g' -e 's/\.\.*/./g' -e 's/^[-.]*//' -e 's/[-.]*$//')
case $commit in "$ref"*) name=commit ;; esac
branch="check/${name:-commit}-$short-$$"

# Run by `bash -s` on linuxbox. The whole script is one function, read before it runs, and runs
# with stdin from /dev/null, so nothing it starts can read the rest of the script.
remote=$(
    cat <<EOF
main() {
    set -eo pipefail
    . "\$HOME/.cargo/env"
    mkdir -p "\$HOME/beacon-ci-runs"
    T=\$(mktemp -d "\$HOME/beacon-ci-runs/run.XXXXXX")
    step=clone
    trap 'rc=\$?; cd /; rm -rf "\$T"; if [ \$rc -eq 0 ]; then echo "check-linux: passed"; else echo "check-linux: failed at \$step (exit \$rc)"; fi; exit \$rc' EXIT
    git clone -q --no-checkout "\$HOME/beacon-ci" "\$T/src"
    cd "\$T/src"
    git checkout -q --detach "origin/$branch"
    test "\$(git rev-parse HEAD)" = "$commit"
    echo "check-linux: testing \$(git log --oneline -1)"
    export TMPDIR="\$T" CARGO_TARGET_DIR="\$T/target"
    step=fmt
    cargo fmt --check
    step=clippy
    cargo clippy --all-targets -- -D warnings
    step=test
    cargo test
}
main </dev/null
EOF
)

push=(git push -q -f "$host:beacon-ci" "$commit:refs/heads/$branch")
run=(ssh -o BatchMode=yes "$host" bash -s)
delete=(git push -q "$host:beacon-ci" --delete "$branch")

if [ $dry -eq 1 ]; then
    echo "check-linux: would test $short ($ref) as $branch"
    printf '%q ' "${push[@]}"
    echo
    printf '%q ' "${run[@]}"
    echo "<<'SCRIPT'"
    printf '%s\n' "$remote"
    echo SCRIPT
    printf '%q ' "${delete[@]}"
    echo
    exit 0
fi

echo "check-linux: testing $short ($ref) on $host as $branch"
trap '"${delete[@]}" || echo "check-linux: could not delete $branch on $host" >&2' EXIT
"${push[@]}"
status=0
printf '%s\n' "$remote" | "${run[@]}" || status=$?
if [ $status -eq 0 ]; then
    echo "check-linux: $short ($ref) passed fmt, clippy and the tests on Linux"
else
    echo "check-linux: $short ($ref) FAILED on Linux (exit $status)"
fi
exit $status
