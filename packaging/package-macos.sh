#!/bin/bash
set -euo pipefail
cd "$(dirname "$0")/.."
version=$(awk -F '"' '/^version = / { print $2; exit }' Cargo.toml)
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
dist="$PWD/target/dist"
archive="$dist/peglane-$version-aarch64-apple-darwin.tar.gz"
pkg="$dist/peglane-$version-macos-arm64.pkg"
installed=/Applications/Peglane.app

verify_app() {
    local bundle=$1 bin
    codesign --verify --deep --strict "$bundle"
    [[ "$(plutil -extract CFBundleVersion raw "$bundle/Contents/Info.plist")" == "$version" ]]
    for bin in peglane peglane-desktop; do
        [[ "$(lipo -archs "$bundle/Contents/MacOS/$bin")" == arm64 ]]
    done
    cmp LICENSE "$bundle/Contents/Resources/LICENSE"
    test -s "$bundle/Contents/Resources/Peglane.icns"
    plutil -lint "$bundle/Contents/Resources/com.owayo.peglane.daemon.plist"
}

case "$1" in
    bundle|install|test-install)
        stage=$(mktemp -d)
        trap 'rm -rf "$stage"' EXIT
        ;;
esac
case "$1" in
    bundle)
        app="$stage/root/Peglane.app"
        mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$stage/scripts"
        sed "s/@VERSION@/$version/g" packaging/macos/Info.plist > "$app/Contents/Info.plist"
        for bin in peglane peglane-desktop; do
            install -m 755 "target/release/$bin" "$app/Contents/MacOS/$bin"
        done
        install -m 644 LICENSE packaging/macos/com.owayo.peglane.daemon.plist "$app/Contents/Resources/"
        install -m 644 packaging/macos/agent.sh "$app/Contents/Resources/"
        icons="$stage/Peglane.iconset"
        mkdir "$icons"
        for size in 16 32 128 256 512; do
            sips -z "$size" "$size" crates/desktop/assets/peglane.png \
                --out "$icons/icon_${size}x${size}.png" >/dev/null
            sips -z "$((2*size))" "$((2*size))" crates/desktop/assets/peglane.png \
                --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
        done
        iconutil -c icns "$icons" -o "$app/Contents/Resources/Peglane.icns"
        codesign --force --sign - "$app/Contents/MacOS/peglane"
        codesign --force --sign - "$app"
        verify_app "$app"
        xcrun clang -Wall -Wextra -Werror -Os packaging/macos/stop-peglane.c -o "$stage/scripts/stop-peglane"
        codesign --force --sign - "$stage/scripts/stop-peglane"
        mkdir -p "$dist"
        tar -czf "$archive" -C "$stage/root" Peglane.app
        # Avoid relocating the package to an unrelated portable copy on this Mac.
        pkgbuild --analyze --root "$stage/root" "$stage/components.plist"
        plutil -replace 0.BundleIsRelocatable -bool false "$stage/components.plist"
        plutil -replace 0.BundleIsVersionChecked -bool true "$stage/components.plist"
        plutil -replace 0.BundleOverwriteAction -string upgrade "$stage/components.plist"
        install -m 755 packaging/macos/preinstall packaging/macos/postinstall packaging/macos/agent.sh "$stage/scripts/"
        pkgbuild --root "$stage/root" --component-plist "$stage/components.plist" \
            --identifier com.owayo.peglane.pkg --version "$version" --install-location /Applications \
            --ownership recommended --scripts "$stage/scripts" "$stage/Peglane.pkg"
        # Installer can show a localized reason before the component's preinstall runs.
        productbuild --distribution packaging/macos/Distribution.xml \
            --package-path "$stage" --resources packaging/macos/resources "$pkg"
        ;;
    install|test-install)
        pkgutil --expand-full "$pkg" "$stage/check"
        component="$stage/check/Peglane.pkg"
        app="$component/Payload/Peglane.app"
        verify_app "$app"
        for name in preinstall postinstall agent.sh; do
            test -x "$component/Scripts/$name"
            cmp "packaging/macos/$name" "$component/Scripts/$name"
        done
        test -x "$component/Scripts/stop-peglane"
        codesign --verify --strict "$component/Scripts/stop-peglane"
        if [[ $1 == install ]]; then
            # Only the local copy belongs to make uninstall. It has no package receipt.
            rm "$app/Contents/Resources/agent.sh"
            plutil -insert PeglaneLocalInstall -bool true "$app/Contents/Info.plist"
            codesign --force --sign - "$app"
            verify_app "$app"
            bash packaging/local-macos.sh install "$app" "$component/Scripts/stop-peglane"
            exit
        fi
        tar -xzf "$archive" -C "$stage"
        verify_app "$stage/Peglane.app"
        for bin in peglane peglane-desktop; do
            cmp "$stage/Peglane.app/Contents/MacOS/$bin" "$app/Contents/MacOS/$bin"
        done
        bash packaging/test-pkg-distribution.sh "$pkg" "$stage"
        bash packaging/test-pkg-upgrade.sh "$component/Scripts"
        bash packaging/test-install-macos.sh "$stage" "$component/Scripts/stop-peglane"
        ;;
    uninstall|run) bash packaging/local-macos.sh "$1" ;;
    checksums)
        # Compare the exact PKG and archive across runners without sending local paths.
        openssl dgst -sha256 "$pkg" "$archive" | awk '{print $NF}' | paste -sd ' ' -
        ;;
    verify-ci)
        [[ "${GITHUB_ACTIONS:-}" == true && "${RUNNER_ENVIRONMENT:-}" == github-hosted ]]
        [[ ! -e "$installed" && ! -e /usr/local/bin/peglane ]]
        agent="$HOME/Library/LaunchAgents/com.owayo.peglane.daemon.plist"
        [[ ! -e "$agent" ]]
        for pass in 1 2; do
            echo "Testing installation $pass"
            if [[ $pass == 2 ]]; then
                bash packaging/test-running-upgrade.sh /usr/local/bin/peglane sudo installer -pkg "$pkg" -target /
            else
                sudo installer -pkg "$pkg" -target /
            fi
            verify_app "$installed"
            test -f "$agent"
            /usr/local/bin/peglane status --json
            if [[ $pass == 1 ]]; then
                job="gui/$(id -u)/com.owayo.peglane.daemon"
                launchctl kill SIGTERM "$job"
                for ((i=0; i<100; i++)); do
                    pid=$(launchctl print "$job" | awk '$1 == "pid" && $2 == "=" {print $3}')
                    [[ -z "$pid" ]] && break
                    sleep 0.1
                done
                [[ -z "$pid" ]]
                /usr/local/bin/peglane status --json
            fi
        done
        bash "$installed/Contents/Resources/agent.sh" uninstall
        [[ ! -e "$installed" && ! -L /usr/local/bin/peglane && ! -e "$agent" ]]
        ;;
    *) echo "Unknown packaging action." >&2; exit 2 ;;
esac
