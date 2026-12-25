#!/bin/bash
# Builds "target/release/Tiny Colima Manager.app" for Intel and Apple Silicon.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
export MACOSX_DEPLOYMENT_TARGET=12.0

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
app="target/release/Tiny Colima Manager.app"
iconset=target/release/AppIcon.iconset

cargo build --release --locked -p colimabar \
    --target x86_64-apple-darwin --target aarch64-apple-darwin

rm -rf "$app" "$iconset"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources" "$iconset"

/usr/bin/lipo -create -output "$app/Contents/MacOS/colimabar" \
    target/{x86_64,aarch64}-apple-darwin/release/colimabar

for size in 16 32 128 256 512; do
    for scale in 1 2; do
        name=icon_${size}x${size}
        [ "$scale" = 2 ] && name+=@2x
        sips -s format png -z $((size * scale)) $((size * scale)) assets/icon.svg \
            --out "$iconset/$name.png" >/dev/null
    done
done
iconutil -c icns -o "$app/Contents/Resources/AppIcon.icns" "$iconset"

cat >"$app/Contents/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key><string>en</string>
    <key>CFBundleDisplayName</key><string>Tiny Colima Manager</string>
    <key>CFBundleExecutable</key><string>colimabar</string>
    <key>CFBundleIconFile</key><string>AppIcon</string>
    <key>CFBundleIdentifier</key><string>dev.colimabar.app</string>
    <key>CFBundleInfoDictionaryVersion</key><string>6.0</string>
    <key>CFBundleName</key><string>Tiny Colima Manager</string>
    <key>CFBundlePackageType</key><string>APPL</string>
    <key>CFBundleShortVersionString</key><string>$version</string>
    <key>CFBundleVersion</key><string>$version</string>
    <key>LSMinimumSystemVersion</key><string>$MACOSX_DEPLOYMENT_TARGET</string>
    <key>NSAppleEventsUsageDescription</key><string>Opens a container shell in Terminal or iTerm2.</string>
    <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
EOF
plutil -lint -s "$app/Contents/Info.plist"

# Ad-hoc and without the hardened runtime, so Apple events need no entitlement.
codesign --force -s - "$app"
codesign --verify --deep --strict --all-architectures "$app"
/usr/bin/lipo "$app/Contents/MacOS/colimabar" -verify_arch x86_64 arm64
echo "$app"
