#!/bin/bash
# Exercise the real upgrade command with an unresponsive installed MCP server
# and a portable server that must survive. Neither server receives requests.
set -euo pipefail
cli=${1:?Missing CLI}
shift
temp=$(mktemp -d)
installed=
portable=
cleanup() {
    for child in "$installed" "$portable"; do
        if [[ -n $child ]]; then
            kill -KILL "$child" 2>/dev/null || true
            wait "$child" 2>/dev/null || true
        fi
    done
    rm -rf "$temp"
}
trap cleanup EXIT
cp "$cli" "$temp/peglane"
mkfifo "$temp/input"
exec 9<>"$temp/input"
PEGLANE_HOME="$temp/home" "$cli" mcp <&9 &
installed=$!
PEGLANE_HOME="$temp/home" "$temp/peglane" mcp <&9 &
portable=$!
sleep 0.5
kill -0 "$portable"
kill -STOP "$installed"
"$@"
if kill -0 "$installed" 2>/dev/null; then
    echo "Upgrade left the installed MCP server running." >&2
    exit 1
fi
wait "$installed" 2>/dev/null || true
installed=
kill -0 "$portable"
echo "Upgrade stopped the installed MCP server and preserved the portable copy."
