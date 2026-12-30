#!/bin/bash
set -euo pipefail

# The packaging test owns this temporary directory and has unpacked the archive here.
root=$(cd "${1:?Missing test directory}" && pwd -P)
stop_helper=${2:?Missing process helper}
export HOME="$root/test home"
export INSTALL_DIR="$HOME/Applications 日本語"
app="$INSTALL_DIR/Peglane.app"
cli="$app/Contents/MacOS/peglane"
link="$HOME/.local/bin/peglane"
agent="$HOME/Library/LaunchAgents/com.owayo.peglane.daemon.plist"

# HOME alone does not isolate launchd. Simulate the job, including a failed upgrade.
mkdir -p "$root/bin" "$HOME/.local/bin"
cat > "$root/bin/launchctl" <<'EOF'
#!/bin/bash
set -eu
case "$1" in
    print) test -f "$HOME/loaded" ;;
    bootout) rm "$HOME/loaded" ;;
    bootstrap)
        if [[ -f $HOME/fail ]]; then rm "$HOME/fail"; exit 1; fi
        test ! -e "$HOME/loaded"
        test "$(plutil -extract ProgramArguments raw "$3")" = 2
        test -x "$(plutil -extract ProgramArguments.0 raw "$3")"
        test "$(plutil -extract ProgramArguments.1 raw "$3")" = daemon
        touch "$HOME/loaded"
        ;;
    *) exit 2 ;;
esac
EOF
chmod +x "$root/bin/launchctl"
export PATH="$root/bin:$HOME/.local/bin:$PATH"
[[ $(command -v launchctl) == "$root/bin/launchctl" ]]

expect_failure() {
    local message=$1
    shift
    if bash packaging/local-macos.sh "$@" "$stop_helper" 2>"$root/error" ||
        [[ $(cat "$root/error") != *"$message"* ]]; then
        cat "$root/error" >&2
        echo "Expected $1 to fail with '$message'." >&2
        exit 1
    fi
}

# Exercise the same package that the outer test just verified.
unset MAKEFLAGS MAKEOVERRIDES
local_make=(/usr/bin/make -o bundle SYSTEM_TOOLS=1)
"${local_make[@]}" install
[[ -f $HOME/loaded && -x $link && $(readlink "$link") == "$cli" ]]
[[ ! -e $app/Contents/Resources/agent.sh ]]
[[ $(plutil -extract PeglaneLocalInstall raw "$app/Contents/Info.plist") == true ]]
[[ -f $root/Peglane.app/Contents/Resources/agent.sh ]]
[[ $(plutil -extract ProgramArguments.0 raw "$agent") == "$cli" ]]
[[ $(plutil -extract EnvironmentVariables.PATH raw "$agent") == *":${cli%/*}:"* ]]
codesign --verify --deep --strict "$app"
old=$(stat -f %i "$cli")
cp "$agent" "$root/saved.plist"
ditto "$app" "$root/local.app"
touch "$HOME/fail"
expect_failure "Restoring" install "$root/local.app"
[[ -f $HOME/loaded && -x $link && $(stat -f %i "$cli") == "$old" ]]
cmp "$agent" "$root/saved.plist"
bash packaging/test-running-upgrade.sh "$link" "${local_make[@]}" install
[[ -f $HOME/loaded && $(stat -f %i "$cli") != "$old" ]]
codesign --verify --deep --strict "$app"
touch "$INSTALL_DIR/keep"
"${local_make[@]}" uninstall INSTALL_DIR="$INSTALL_DIR"
[[ ! -e $app && ! -L $link && ! -e $agent && ! -e $HOME/loaded && -f $INSTALL_DIR/keep ]]

touch "$HOME/fail"
expect_failure "Restoring" install "$root/local.app"
[[ ! -e $app && ! -L $link && ! -e $agent && ! -e $HOME/loaded ]]
plutil -create xml1 "$agent"
plutil -insert ProgramArguments -array "$agent"
plutil -insert ProgramArguments.0 -string /other/peglane "$agent"
expect_failure "different LaunchAgent" install "$root/local.app"
[[ $(plutil -extract ProgramArguments.0 raw "$agent") == /other/peglane ]]
rm "$agent"
echo keep > "$link"
expect_failure "Refusing to replace" install "$root/local.app"
[[ $(cat "$link") == keep && ! -e $app ]]
rm "$link"
for kind in archive symlink; do
    if [[ $kind == archive ]]; then
        ditto "$root/Peglane.app" "$app"
    else
        mv "$app" "$root/portable.app"
        ln -s "$root/local.app" "$app"
    fi
    expect_failure "Not a local Peglane" install "$root/local.app"
    expect_failure "Not a local Peglane" uninstall
    [[ -d $app && ! -L $link && ! -e $agent ]]
done
echo "Local macOS installation checks passed."
