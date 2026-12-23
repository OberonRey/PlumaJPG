#!/usr/bin/env bash
# Builds the Linux packages from already compiled binaries:
#   dist/plumajpg-VERSION-linux-x64.tar.gz   (plain folder)
#   dist/plumajpg_VERSION_amd64.deb          (Debian, Ubuntu, Mint…)
#   dist/PlumaJPG-VERSION-x86_64.AppImage    (any distribution, no install)
# Usage: packaging/linux/package.sh <main binary> <compatible binary> <version>
set -euo pipefail

main_bin=$1
compat_bin=$2
version=$3
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
work=$(mktemp -d)
mkdir -p "$root/dist"

python3 "$root/scripts/third_party_licenses.py" x86_64-unknown-linux-gnu "$work/THIRD_PARTY_LICENSES.txt"

# Plain folder.
name="plumajpg-$version-linux-x64"
mkdir -p "$work/$name"
install -m755 "$main_bin" "$work/$name/plumajpg"
install -m755 "$compat_bin" "$work/$name/plumajpg-compatible"
cp "$root/README.md" "$root/LICENSE" "$work/THIRD_PARTY_LICENSES.txt" "$work/$name/"
tar -C "$work" -czf "$root/dist/$name.tar.gz" "$name"

# Debian package. Both binaries live in /usr/lib/plumajpg so the main one finds the
# compatible build beside it; /usr/bin/plumajpg is a link.
deb="$work/deb"
mkdir -p "$deb/DEBIAN" "$deb/usr/lib/plumajpg" "$deb/usr/bin" \
  "$deb/usr/share/applications" "$deb/usr/share/icons/hicolor/256x256/apps" \
  "$deb/usr/share/doc/plumajpg"
install -m755 "$main_bin" "$deb/usr/lib/plumajpg/plumajpg"
install -m755 "$compat_bin" "$deb/usr/lib/plumajpg/plumajpg-compatible"
ln -s ../lib/plumajpg/plumajpg "$deb/usr/bin/plumajpg"
install -m644 "$here/plumajpg.desktop" "$deb/usr/share/applications/plumajpg.desktop"
install -m644 "$root/assets/icon.png" "$deb/usr/share/icons/hicolor/256x256/apps/plumajpg.png"
cat "$root/LICENSE" "$work/THIRD_PARTY_LICENSES.txt" > "$deb/usr/share/doc/plumajpg/copyright"
size_kb=$(du -sk "$deb/usr" | cut -f1)
cat > "$deb/DEBIAN/control" <<CONTROL
Package: plumajpg
Version: $version
Section: graphics
Priority: optional
Architecture: amd64
Installed-Size: $size_kb
Depends: libc6, libgl1, libxkbcommon0
Recommends: xdg-desktop-portal
Maintainer: OberonRey <367198120+OberonRey@users.noreply.github.com>
Homepage: https://github.com/OberonRey/PlumaJPG
Description: Perceptual JPEG optimizer
 PlumaJPG makes photos much lighter while keeping their visual quality: for
 each photo it finds the lowest JPEG quality that stays above a perceptual
 (SSIMULACRA2) threshold. Desktop app and command line.
CONTROL
dpkg-deb --root-owner-group --build "$deb" "$root/dist/plumajpg_${version}_amd64.deb"

# AppImage.
app="$work/PlumaJPG.AppDir"
mkdir -p "$app/usr/bin"
install -m755 "$main_bin" "$app/usr/bin/plumajpg"
install -m755 "$compat_bin" "$app/usr/bin/plumajpg-compatible"
cp "$here/plumajpg.desktop" "$app/plumajpg.desktop"
cp "$root/assets/icon.png" "$app/plumajpg.png"
cp "$root/README.md" "$root/LICENSE" "$work/THIRD_PARTY_LICENSES.txt" "$app/usr/bin/"
cat > "$app/AppRun" <<'APPRUN'
#!/bin/sh
here=$(dirname "$(readlink -f "$0")")
exec "$here/usr/bin/plumajpg" "$@"
APPRUN
chmod 755 "$app/AppRun"
tool="$work/appimagetool"
curl -sSL -o "$tool" https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage
chmod +x "$tool"
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$tool" --no-appstream "$app" "$root/dist/PlumaJPG-$version-x86_64.AppImage"

rm -rf "$work"
ls -l "$root/dist"
