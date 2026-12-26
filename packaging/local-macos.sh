#!/bin/bash
# Install the signed app as the logged-in user. The PKG has its own lifecycle.
set -euo pipefail

fail() { echo "$*" >&2; exit 1; }

action=${1:?Missing action}
directory=${INSTALL_DIR:?Set INSTALL_DIR to a writable application folder}
[[ $EUID != 0 ]] || fail "Run make $action as the logged-in user."
if [[ $directory == \~/* ]]; then directory="$HOME/${directory:2}"; fi
if [[ $action == install ]]; then mkdir -p -- "$directory"; fi
if [[ $action == uninstall && ! -d $directory ]]; then exit 0; fi
directory=$(cd -- "$directory" && pwd -P)
app="$directory/Peglane.app"
cli="$app/Contents/MacOS/peglane"
link="$HOME/.local/bin/peglane"
label=com.owayo.peglane.daemon
domain="gui/$(id -u)"
plist="$HOME/Library/LaunchAgents/$label.plist"

check_local_app() {
    local info="$1/Contents/Info.plist"
    [[ -d $1 && ! -L $1 && -O $1 && -f $info &&
       $(plutil -extract CFBundleIdentifier raw "$info") == com.owayo.peglane &&
       $(plutil -extract PeglaneLocalInstall raw "$info" 2>/dev/null) == true ]] ||
        fail "Not a local Peglane installation: $1. Remove the existing app first."
}

if [[ -e $app || -L $app ]]; then
    check_local_app "$app"
    if [[ $action == run ]]; then exec open "$app"; fi
    if [[ $action == uninstall ]] &&
        ps -U "$UID" -ww -o comm= | awk -v exe="$cli-desktop" '$0 == exe { found=1 } END { exit !found }'; then
        fail "Quit Peglane from the menu bar before removing it."
    fi
elif [[ $action == uninstall ]]; then
    exit 0
fi
[[ $action == install || $action == uninstall ]] || fail "Expected install or uninstall."

if [[ -e $link || -L $link ]]; then
    [[ -L $link && $(readlink "$link") == "$cli" ]] || fail "Refusing to replace $link."
fi
if [[ -e $plist || -L $plist ]]; then
    [[ -f $plist && ! -L $plist && $(plutil -extract ProgramArguments.0 raw "$plist") == "$cli" ]] ||
        fail "A different LaunchAgent exists at $plist."
fi
loaded=false
if launchctl print "$domain/$label" >/dev/null 2>&1; then
    [[ -f $plist ]] || fail "Unrecognized LaunchAgent $label."
    loaded=true
fi

if [[ $action == uninstall ]]; then
    if $loaded; then launchctl bootout "$domain/$label"; fi
    rm -f "$plist" "$link"
    rm -rf "$app"
    exit
fi

[[ -w $directory ]] || fail "Choose a writable folder with INSTALL_DIR=$HOME/Applications."
mkdir -p "$HOME/.local/bin" "$HOME/Library/LaunchAgents"
stage=$(mktemp -d "$directory/.peglane.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
ditto "${2:?Missing signed bundle}" "$stage/Peglane.app"
check_local_app "$stage/Peglane.app"
codesign --verify --deep --strict "$stage/Peglane.app"

# Customize only the user's copy of the LaunchAgent, keeping the signature intact.
cp "$stage/Peglane.app/Contents/Resources/$label.plist" "$stage/new.plist"
paths=$(plutil -extract EnvironmentVariables.PATH raw "$stage/new.plist")
paths="$HOME/.local/bin:$HOME/.local/share/mise/shims:${cli%/*}:${paths#*:}"
# Some versions of plutil insert at array indices even with -replace.
plutil -remove ProgramArguments.0 "$stage/new.plist"
plutil -insert ProgramArguments.0 -string "$cli" "$stage/new.plist"
plutil -replace EnvironmentVariables.PATH -string "$paths" "$stage/new.plist"
if [[ -f $plist ]]; then cp "$plist" "$stage/previous.plist"; fi

rollback() {
    echo "Installation failed. Restoring the previous installation." >&2
    if [[ ! -d $stage/Peglane.app ]]; then mv "$app" "$stage/Peglane.app"; fi
    if [[ -d $stage/previous.app ]]; then mv "$stage/previous.app" "$app"; fi
    if $linked; then rm "$link"; fi
    if [[ -f $stage/previous.plist ]]; then
        cp "$stage/previous.plist" "$plist"
    else
        rm -f "$plist"
    fi
    if $loaded; then launchctl bootstrap "$domain" "$plist"; fi
    rm -rf "$stage"
}

linked=false
stop_helper=${3:?Missing process helper}
[[ -x $stop_helper ]] || fail "Missing process helper."
if $loaded; then launchctl bootout "$domain/$label"; fi
trap rollback EXIT
if [[ -d $app ]]; then
    "$stop_helper" "$app/Contents/MacOS"
    mv "$app" "$stage/previous.app"
fi
mv "$stage/Peglane.app" "$directory/"
if [[ ! -L $link ]]; then
    ln -s "$cli" "$link"
    linked=true
fi
install -m 644 "$stage/new.plist" "$plist"
launchctl bootstrap "$domain" "$plist"
trap - EXIT
rm -rf "$stage"
echo "Installed $app and $link"
if [[ :$PATH: != *":$HOME/.local/bin:"* ]]; then
    echo "Add $HOME/.local/bin to PATH to run peglane from a terminal."
fi
