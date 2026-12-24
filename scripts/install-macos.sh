#!/bin/bash
# Builds RustMTM and installs it on this Mac.
#
#   scripts/install-macos.sh              build and install (asks for sudo)
#   scripts/install-macos.sh --build-only only make target/macos/RustMTM.app
#   scripts/install-macos.sh --uninstall  remove it, but keep its data
#
# Run it as yourself, not with sudo. What it installs:
#   /Applications/RustMTM.app                     the window
#   /Library/PrivilegedHelperTools/RustMTM/       the service and `mtm`
#   /Library/LaunchDaemons/RustMTM.plist          starts the service
#   /Library/Application Support/RustMTM/         config, logs and history
set -euo pipefail

app=/Applications/RustMTM.app
tools=/Library/PrivilegedHelperTools/RustMTM
data="/Library/Application Support/RustMTM"
daemon=/Library/LaunchDaemons/RustMTM.plist

die() {
    echo "install-macos: $*" >&2
    exit 1
}

[ "$(uname -s)" = Darwin ] || die "this script is for macOS"
[ "$(id -u)" -ne 0 ] || die "run it as yourself; it asks for sudo when it needs it"
cd "$(dirname "$0")/.."

# Stops the service, which hands the fans back to the Mac first.
remove_service() {
    if [ -e "$daemon" ]; then
        [ -x "$tools/mtm-service" ] || die "$daemon is there, but not $tools/mtm-service"
        sudo "$tools/mtm-service" uninstall
    fi
}

# Closes every open copy, also one that runs as root. One can hang while it
# ends, so it is checked, and forced after five seconds.
close_app() {
    local open="^$app/Contents/MacOS/rustmtm" signal try
    pgrep -f "$open" >/dev/null || return 0
    for signal in TERM KILL; do
        sudo pkill -$signal -f "$open" || true
        for try in 1 2 3 4 5 6 7 8 9 10; do
            if ! pgrep -f "$open" >/dev/null; then
                echo "Closed the RustMTM window that was open."
                return 0
            fi
            sleep 0.5
        done
    done
    die "RustMTM is still open (process $(pgrep -f "$open" | xargs)); close it and run this again"
}

build() {
    cargo build --release --locked \
        -p wtm-gui -p wtm-service -p wtm-hardware -p wtm-cli

    local version icons size
    version=$(sed -n 's/^version = "\(.*\)"$/\1/p' Cargo.toml | head -1)
    [ -n "$version" ] || die "no version in Cargo.toml"

    rm -rf "$out"
    mkdir -p "$out/RustMTM.app/Contents/MacOS" "$out/RustMTM.app/Contents/Resources"
    # The window reads the sensors itself while there is no service.
    cp "$release/rustwtm" "$out/RustMTM.app/Contents/MacOS/rustmtm"
    cp "$release/wtm-hardware" "$out/RustMTM.app/Contents/MacOS/mtm-hardware"
    cp LICENSE "$out/RustMTM.app/Contents/Resources/LICENSE"

    icons=$out/RustMTM.iconset
    mkdir "$icons"
    sips -s format png assets/rustwtm.ico --out "$out/icon.png" >/dev/null
    for size in 16 32 128 256; do
        sips -z $size $size "$out/icon.png" --out "$icons/icon_${size}x${size}.png" >/dev/null
    done
    for size in 16 128; do
        sips -z $((size * 2)) $((size * 2)) "$out/icon.png" \
            --out "$icons/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$icons" -o "$out/RustMTM.app/Contents/Resources/RustMTM.icns"
    rm -r "$icons" "$out/icon.png"

    cat >"$out/RustMTM.app/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleIdentifier</key>
    <string>com.rustmtm.app</string>
    <key>CFBundleName</key>
    <string>RustMTM</string>
    <key>CFBundleExecutable</key>
    <string>rustmtm</string>
    <key>CFBundleIconFile</key>
    <string>RustMTM</string>
    <key>CFBundlePackageType</key>
    <string>APPL</string>
    <key>CFBundleShortVersionString</key>
    <string>$version</string>
    <key>CFBundleVersion</key>
    <string>$version</string>
    <key>NSHumanReadableCopyright</key>
    <string>Copyright (c) 2026 Ersin KOÇ
Copyright (c) 2026 yaroze (macOS port)</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
PLIST
    # Signed for this Mac only; other Macs would need a developer's name.
    codesign --force --sign - "$out/RustMTM.app/Contents/MacOS/mtm-hardware"
    codesign --force --sign - "$out/RustMTM.app"
    codesign --verify --strict "$out/RustMTM.app"
}

release=target/release
out=target/macos

case "${1:-}" in
--build-only)
    build
    echo "Built $PWD/$out/RustMTM.app"
    exit
    ;;
--uninstall)
    remove_service
    sudo rm -rf "$tools" "$app"
    echo "RustMTM is removed. Its config and history are still in $data."
    exit
    ;;
"") ;;
*) die "unknown option $1" ;;
esac

build
echo "Installing needs your password: the service sets the fans as root."
sudo -v
remove_service

# Refuses a folder that anybody but root could have changed.
sudo "$release/wtm-service" prepare-install-dir "$tools"
# Cargo still builds them under the names of RustWTM's programs.
for program in mtm-service mtm-hardware mtm; do
    sudo install -o root -g wheel -m 755 "$release/wtm${program#mtm}" "$tools/$program"
done

if ! sudo test -e "$data/config.toml"; then
    sudo install -d -o root -g wheel -m 755 "$data"
    sudo install -o root -g wheel -m 644 scripts/macos-config.toml "$data/config.toml"
fi

# An open copy keeps running from the old files, and only one can be open.
close_app
sudo rm -rf "$app"
sudo ditto "$out/RustMTM.app" "$app"
sudo chown -R root:wheel "$app"

sudo "$tools/mtm-service" install
echo "Installed. Open it with: open $app"
