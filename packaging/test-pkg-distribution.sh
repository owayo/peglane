#!/bin/bash
# Exercise Installer's own preflight without installing or examining the real app.
set -euo pipefail
root=$(cd "${2:?Missing test directory}" && pwd -P)
probe="$root/probe"
pkgutil --expand "$1" "$probe"
for language in en ja; do
    plutil -lint "$probe/Resources/$language.lproj/Localizable.strings"
done

# Redirect only the plist lookup in a disposable copy of the shipped package.
info="$root/probe.plist"
python3 - "$probe/Distribution" "$info" <<'PY'
import json
from pathlib import Path
import sys

path = Path(sys.argv[1])
xml = path.read_text()
source = '"/Applications/Peglane.app/Contents/Info.plist"'
if xml.count(source) != 1:
    sys.exit("Missing Installer check for a local app")
path.write_text(xml.replace(source, json.dumps(sys.argv[2])))
PY
pkgutil --flatten "$probe" "$root/probe.pkg"
check=(/usr/sbin/installer -showChoicesXML -pkg "$root/probe.pkg" -target /)

"${check[@]}" >/dev/null
cp "$root/Peglane.app/Contents/Info.plist" "$info"
"${check[@]}" >/dev/null
plutil -insert PeglaneLocalInstall -bool true "$info"
if message=$("${check[@]}" 2>&1) || [[ $message != *"make uninstall"* || $message != *MCP* ]]; then
    echo "Expected Installer to explain how to remove the local copy. Got $message" >&2
    exit 1
fi
plutil -replace CFBundleIdentifier -string com.example.other "$info"
"${check[@]}" >/dev/null
echo "PKG preflight checks passed."
