#!/bin/bash
# Builds and verifies dist/TinyColimaManager-<version>-universal.dmg.
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/bundle.sh
app=target/release/colimabar.app
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
dmg=dist/TinyColimaManager-$version-universal.dmg
work=$(mktemp -d)
mount=$work/mount
trap 'hdiutil detach -quiet "$mount" 2>/dev/null || true; rm -rf "$work/stage"; rmdir "$mount" "$work" 2>/dev/null || true' EXIT

mkdir -p dist "$work/stage" "$mount"
ditto "$app" "$work/stage/colimabar.app"
ln -s /Applications "$work/stage/Applications"
hdiutil create -quiet -ov -format UDZO -volname "Tiny Colima Manager" \
    -srcfolder "$work/stage" "$dmg"

hdiutil verify -quiet "$dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
codesign --verify --deep --strict --all-architectures "$mount/colimabar.app"
[ "$(readlink "$mount/Applications")" = /Applications ]
hdiutil detach -quiet "$mount"
echo "$dmg"
