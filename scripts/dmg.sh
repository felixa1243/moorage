#!/bin/bash
# Builds and verifies dist/Moorage-<version>-universal.dmg.
set -euo pipefail
cd "$(dirname "$0")/.."

scripts/bundle.sh
name="Moorage.app"
app="target/release/$name"
version=$(plutil -extract CFBundleShortVersionString raw "$app/Contents/Info.plist")
dmg=dist/Moorage-$version-universal.dmg
work=$(mktemp -d)
mount=$work/mount
trap 'hdiutil detach -quiet "$mount" 2>/dev/null || true; rm -rf "$work/stage"; rmdir "$mount" "$work" 2>/dev/null || true' EXIT

mkdir -p dist "$work/stage" "$mount"
ditto "$app" "$work/stage/$name"
ln -s /Applications "$work/stage/Applications"
cat >"$work/stage/Read Me First.txt" <<'EOF'
Moorage: first open

1. Drag "Moorage" onto Applications.
2. Open it. The app is ad-hoc signed and not notarized, so macOS blocks it once.
   - macOS 15 and later: System Settings -> Privacy & Security -> Open Anyway.
   - macOS 12 to 14: right-click the app -> Open.
   - Or, in Terminal:
     xattr -dr com.apple.quarantine "/Applications/Moorage.app"

It needs a Docker engine: Colima (from Homebrew or MacPorts), Docker Desktop or OrbStack.
Container shells also need the docker command.
EOF
hdiutil create -quiet -ov -format UDZO -volname "Moorage" \
    -srcfolder "$work/stage" "$dmg"

hdiutil verify -quiet "$dmg"
hdiutil attach -quiet -readonly -nobrowse -mountpoint "$mount" "$dmg"
codesign --verify --deep --strict --all-architectures "$mount/$name"
[ "$(readlink "$mount/Applications")" = /Applications ]
[ -s "$mount/Read Me First.txt" ]
hdiutil detach -quiet "$mount"
echo "$dmg"
