#!/bin/bash
# Builds dist/moorage_<version>_<arch>.deb and .tar.gz. Runs on Debian or Ubuntu; the packages work
# on that release and newer ones.
set -euo pipefail
cd "$(dirname "$0")/.."
export PATH="$HOME/.cargo/bin:$PATH"
# Keeps the name of the user who builds out of the panic messages in the binary.
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=~"

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
arch=$(dpkg --print-architecture)
name=moorage_${version}_$arch
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
root=$work/$name

cargo build --release --locked -p moorage

install -Dm755 "${CARGO_TARGET_DIR:-target}/release/moorage" "$root/usr/bin/moorage"
install -Dm644 assets/icon.svg "$root/usr/share/icons/hicolor/scalable/apps/moorage.svg"
install -Dm644 LICENSE "$root/usr/share/doc/moorage/copyright"
install -d "$root/usr/share/applications"
cat >"$root/usr/share/applications/moorage.desktop" <<'DESKTOP'
[Desktop Entry]
Type=Application
Name=Moorage
Comment=Manage Docker containers, images and volumes
Exec=moorage
Icon=moorage
Terminal=false
Categories=Development;
Keywords=docker;container;
StartupWMClass=moorage
DESKTOP
chmod 644 "$root/usr/share/applications/moorage.desktop"

mkdir -p dist
tar -C "$work" --owner=0 --group=0 -czf "dist/$name.tar.gz" "$name"

# The linked libraries; dpkg-shlibdeps insists on a debian/control.
mkdir "$work/debian"
echo "Source: moorage" >"$work/debian/control"
linked=$(cd "$work" && dpkg-shlibdeps -O "$root/usr/bin/moorage" | sed -n 's/^shlibs:Depends=//p')
[ -n "$linked" ]
install -d "$root/DEBIAN"
# The other libraries are loaded at run time, so nothing links to them.
cat >"$root/DEBIAN/control" <<CONTROL
Package: moorage
Version: $version
Architecture: $arch
Maintainer: Moorage <moorage@localhost>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $linked, libwayland-client0, libwayland-egl1, libegl1, libvulkan1
Recommends: mesa-vulkan-drivers
Suggests: docker-ce-cli | docker.io
Section: utils
Priority: optional
Description: Lightweight Docker manager
 Lists and controls the containers, images and volumes of the Docker engines on
 this computer.
CONTROL
dpkg-deb --root-owner-group --build "$root" "dist/$name.deb" >/dev/null
echo "dist/$name.deb"
echo "dist/$name.tar.gz"
