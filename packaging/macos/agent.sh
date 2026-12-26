#!/bin/bash
# This script always runs as the logged-in user, even during package installation.
set -euo pipefail
[[ $EUID != 0 ]] || { echo "Run this as the logged-in user." >&2; exit 1; }
label=com.owayo.peglane.daemon
domain=gui/$(id -u)
dir="$HOME/Library/LaunchAgents"
plist="$dir/$label.plist"
app=/Applications/Peglane.app
cli="$app/Contents/MacOS/peglane"
link=/usr/local/bin/peglane

if [[ -L "$plist" ]] || [[ -e "$plist" && "$(plutil -extract ProgramArguments.0 raw "$plist")" != "$cli" ]]; then
    echo "A different LaunchAgent exists at $plist." >&2
    exit 1
fi

stop_agent() {
    if launchctl print "$domain/$label" >/dev/null 2>&1; then
        [[ -f "$plist" ]] || { echo "Unrecognized LaunchAgent $label." >&2; exit 1; }
        launchctl bootout "$domain/$label"
    fi
}

case "$1" in
    bootout|restore)
        [[ -f "$plist" && $(plutil -extract Label raw "$plist") == "$label" &&
           $(plutil -extract ProgramArguments.1 raw "$plist") == daemon ]] ||
            { echo "Unrecognized LaunchAgent $label." >&2; exit 1; }
        if [[ $1 == bootout ]]; then
            launchctl bootout "$domain/$label"
        else
            launchctl bootstrap "$domain" "$plist"
        fi
        ;;
    install)
        stop_agent
        mkdir -p "$dir"
        install -m 644 "$app/Contents/Resources/$label.plist" "$plist"
        # launchd does not read the user's interactive shell startup files.
        paths=$(plutil -extract EnvironmentVariables.PATH raw "$plist")
        plutil -replace EnvironmentVariables.PATH -string "$HOME/.local/bin:$HOME/.local/share/mise/shims:$paths" "$plist"
        launchctl bootstrap "$domain" "$plist"
        ;;
    uninstall)
        [[ "$(plutil -extract CFBundleIdentifier raw "$app/Contents/Info.plist")" == com.owayo.peglane ]]
        [[ ! -L "$app" ]]
        sudo -v
        stop_agent
        rm -f "$plist"
        if [[ -L "$link" && "$(readlink "$link")" == "$cli" ]]; then sudo rm "$link"; fi
        sudo rm -rf /Applications/Peglane.app
        if pkgutil --pkg-info com.owayo.peglane.pkg >/dev/null 2>&1; then
            sudo pkgutil --forget com.owayo.peglane.pkg
        fi
        ;;
    *) echo "Expected bootout, restore, install or uninstall." >&2; exit 2 ;;
esac
