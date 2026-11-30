#!/usr/bin/env bash
setup_paths() {
  mkdir -p "$OUT_DIR"
}

# Builds the release archive.
# Writes it under OUT_DIR.
build_archive() {
  tar -czf "$OUT_DIR/app.tgz" .
}

function publish {
  echo "publishing"
}

#
#   Prints the usage text.
function show_help() {
  cat <<EOF
usage: tool [build|publish]
fake() { :; }
# not a doc comment
EOF
}

VERSION=1 # trailing note
check_env()
{
  case "$1" in
    ci) echo "ci" ;;
    *) echo "local" ;;
  esac
}

if [ -n "$CI" ]; then
  # Only on CI.
  ci_cache() {
    echo "cache"
  }
fi

outer() {
  inner() {
    echo "inner"
  }
  inner
}

case "$MODE" in
  fast) quick() { echo "quick"; } ;;
esac

# Before a blank line.

after_blank() ( echo "subshell body" )
