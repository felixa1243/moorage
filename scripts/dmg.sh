#!/bin/bash
# Builds and verifies dist/TinyColimaManager-<version>-universal.dmg.
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/bundle.sh
name="Tiny Colima Manager.app"
app="target/release/$name"
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
dmg=dist/TinyColimaManager-$version-universal.dmg
work=$(mktemp -d)
mount=$work/mount
trap 'hdiutil detach -quiet "$mount" 2>/dev/null || true; rm -rf "$work/stage"; rmdir "$mount" "$work" 2>/dev/null || true' EXIT

mkdir -p dist "$work/stage" "$mount"
ditto "$app" "$work/stage/$name"
ln -s /Applications "$work/stage/Applications"
cat >"$work/stage/Read Me First.txt" <<'EOF'
Tiny Colima Manager: first open

1. Drag "Tiny Colima Manager" onto Applications.
2. Open it. The app is ad-hoc signed and not notarized, so macOS blocks it once.
   - macOS 15 and later: System Settings -> Privacy & Security -> Open Anyway.
   - macOS 12 to 14: right-click the app -> Open.
   - Or, in Terminal:
     xattr -dr com.apple.quarantine "/Applications/Tiny Colima Manager.app"

It needs colima and docker, installed with Homebrew or MacPorts.
EOF
hdiutil create -quiet -ov -format UDZO -volname "Tiny Colima Manager" \
    -srcfolder "$work/stage" "$dmg"

hdiutil verify -quiet "$dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
codesign --verify --deep --strict --all-architectures "$mount/$name"
[ "$(readlink "$mount/Applications")" = /Applications ]
[ -s "$mount/Read Me First.txt" ]
hdiutil detach -quiet "$mount"
echo "$dmg"
