#!/usr/bin/env bash
# Opt in with a previously registered, idle Codex Web workspace.
set -euo pipefail
: "${DOCK_LIVE_WORKSPACE:?set DOCK_LIVE_WORKSPACE to a registered browser workspace}"
: "${DOCK_LIVE_CWD:?set DOCK_LIVE_CWD to the expected checkout root}"
: "${DOCK_LIVE_REVISION:?set DOCK_LIVE_REVISION to the expected full Git SHA}"
dock=${1:-target/debug/dock}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
"$dock" ls --json | python3 -c '
import json, os, sys
if not any(w["name"] == os.environ["DOCK_LIVE_WORKSPACE"] and w["transport"] == "browser"
           for w in json.load(sys.stdin)):
    sys.exit("expected a browser workspace")
'
"$dock" exec "$DOCK_LIVE_WORKSPACE" -- pwd >"$tmp/cwd"
printf '%s\n' "$DOCK_LIVE_CWD" | diff -u - "$tmp/cwd"
rc=0
"$dock" exec "$DOCK_LIVE_WORKSPACE" -- sh -c \
  'git rev-parse --show-toplevel HEAD && printf "%s\n" "$1" && printf "remote stderr\n" >&2 && exit 37' \
  dock 'literal $HOME; *' >"$tmp/out" 2>"$tmp/err" || rc=$?
if [[ $rc != 37 ]]; then
    cat "$tmp/err" >&2
    echo "Expected remote status 37, received $rc" >&2
    exit 1
fi
printf '%s\n' "$DOCK_LIVE_CWD" "$DOCK_LIVE_REVISION" 'literal $HOME; *' | diff -u - "$tmp/out"
printf 'remote stderr\n' | diff -u - "$tmp/err"
echo "Verified $DOCK_LIVE_CWD at $DOCK_LIVE_REVISION, literal arguments, stdout, stderr and exit 37."
