#!/bin/bash
# Run the package scripts without touching the real app, LaunchAgents or login session.
set -euo pipefail
scripts=${1:-packaging/macos}
temp=$(mktemp -d)
trap 'rm -rf "$temp"' EXIT
export HOME="$temp/test home"
app="$HOME/Peglane.app"
export label=com.owayo.peglane.daemon
export plist="$HOME/Library/LaunchAgents/$label.plist"
mkdir -p "$temp/bin" "$app/Contents/MacOS" "$app/Contents/Resources" "${plist%/*}"
touch "$app/Contents/MacOS/peglane"
for script in preinstall postinstall agent.sh; do
    sed 's|^app=/Applications/Peglane.app$|app="$HOME/Peglane.app"|; s|/usr/local/bin|"$HOME/bin"|g' \
        "$scripts/$script" > "$temp/$script"
done

# Git Bash may copy a file instead of creating a symbolic link.
cat > "$temp/bin/ln" <<'EOF'
#!/bin/bash
[[ $1 == -s && $3 == "$HOME/bin/peglane" ]] || exit 2
echo "$2" > "$3"
EOF
cat > "$temp/bin/readlink" <<'EOF'
#!/bin/bash
cat "$1"
EOF
cat > "$temp/bin/stat" <<'EOF'
#!/bin/bash
id -u
EOF
cat > "$temp/bin/plutil" <<'EOF'
#!/bin/bash
set -eu
case "$2" in
    CFBundleIdentifier) echo com.owayo.peglane ;;
    PeglaneLocalInstall) [[ ${local_copy:-} == true ]] || exit 1; echo true ;;
    ProgramArguments.0)
        [[ ${as_user:-} == true && $4 == "$plist" ]]
        if [[ $(cat "$plist") == foreign ]]; then
            echo /other/peglane
        else
            echo "$HOME/Peglane.app/Contents/MacOS/peglane"
        fi
        ;;
    ProgramArguments.1) echo daemon ;;
    Label) echo "$label" ;;
    EnvironmentVariables.PATH) if [[ $1 == -extract ]]; then echo /usr/bin; fi ;;
    *) exit 2 ;;
esac
EOF
cat > "$temp/bin/launchctl" <<'EOF'
#!/bin/bash
set -eu
uid=$(id -u)
case "$1" in
    asuser)
        [[ $2 == "$uid" && $3 == /usr/bin/sudo && $4 == -H && $5 == -u && $6 == "#$uid" && $7 == -- && $8 == /bin/bash ]]
        shift 7
        export as_user=true
        exec "$@"
        ;;
    print) [[ $2 == "gui/$uid/$label" && -f $HOME/loaded ]] ;;
    bootout)
        [[ ${as_user:-} == true && $2 == "gui/$uid/$label" ]]
        rm "$HOME/loaded"
        echo bootout >> "$HOME/actions"
        ;;
    bootstrap)
        [[ ${as_user:-} == true && $2 == "gui/$uid" && $3 == "$plist" && ! -e $HOME/loaded ]]
        echo "bootstrap $(cat "$3")" >> "$HOME/actions"
        cp "$3" "$HOME/loaded"
        ;;
    *) exit 2 ;;
esac
EOF
cat > "$temp/stop-peglane" <<'EOF'
#!/bin/bash
[[ $1 == "$HOME/Peglane.app/Contents/MacOS" && ! -e $HOME/loaded ]] || exit 2
echo stop >> "$HOME/actions"
if [[ -f $HOME/replace ]]; then echo foreign > "$plist"; fi
exit "$stop_status"
EOF
chmod +x "$temp/bin/"* "$temp/stop-peglane"
export PATH="$temp/bin:$PATH"
[[ $(command -v launchctl) == "$temp/bin/launchctl" ]]

preinstall() {
    local status=0
    : > "$HOME/actions"
    stop_status=$1 bash "$temp/preinstall" package /Applications / 2>"$temp/error" || status=$?
    [[ $status == "$2" && $(cat "$HOME/actions") == "$3" ]] || {
        echo "Unexpected preinstall status $status or actions:" >&2
        cat "$HOME/actions" "$temp/error" >&2
        exit 1
    }
}

echo old > "$plist"
cp "$plist" "$HOME/loaded"
# The component must still reject a local copy if it appeared after preflight.
local_copy=true preinstall 0 1 ''
[[ $(cat "$HOME/loaded") == old && $(cat "$temp/error") == *"make uninstall"* ]]

preinstall 17 17 $'bootout\nstop\nbootstrap old'
[[ $(cat "$HOME/loaded") == old && $(cat "$plist") == old ]]

# Do not unload a job that cannot be identified as this installation.
echo foreign > "$plist"
preinstall 17 1 ''
[[ $(cat "$HOME/loaded") == old ]]
echo old > "$plist"

# Never bootstrap a different plist substituted while the helper was running.
touch "$HOME/replace"
preinstall 17 17 $'bootout\nstop'
[[ ! -e $HOME/loaded && $(cat "$plist") == foreign ]]
[[ $(cat "$temp/error") == *"Could not restore"* ]]
rm "$HOME/replace"

# A failed update of an unloaded job must leave it unloaded.
echo old > "$plist"
preinstall 17 17 stop
[[ ! -e $HOME/loaded ]]

cp "$plist" "$HOME/loaded"
preinstall 0 0 $'bootout\nstop'
[[ ! -e $HOME/loaded ]]
cp "$temp/agent.sh" "$app/Contents/Resources/"
echo new > "$app/Contents/Resources/$label.plist"
bash "$temp/postinstall" package /Applications /
[[ $(cat "$HOME/actions") == $'bootout\nstop\nbootstrap new' && $(cat "$HOME/loaded") == new ]]
echo "PKG upgrade checks passed."
