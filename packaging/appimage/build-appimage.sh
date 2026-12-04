#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Copyright (C) 2026 The Anvil contributors (see AUTHORS)
# Build Anvil-x86_64.AppImage: Anvil's GUI and CLI. The GUI is built with
# Slint and needs only libraries every Linux desktop has (fontconfig,
# FreeType, X11 or Wayland, OpenGL), so nothing else is bundled. The
# encoding tools (FFmpeg, x265, MKVToolNix,
# VapourSynth...) come from your system, as VapourSynth's Python plugins
# cannot be bundled reliably; the Tools page lists anything missing. For a
# build with every tool inside, use the Flatpak.
#
# Needs: Rust, curl. Works without FUSE (extract-and-run).
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
OUT=${OUT:-$ROOT/dist}
TOOLS=${TOOLS:-$ROOT/target/appimage-tools}
APPDIR=$ROOT/target/AppDir
ID=io.github.anvil_video.Anvil
export APPIMAGE_EXTRACT_AND_RUN=1

mkdir -p "$OUT" "$TOOLS"
fetch() {
    [ -x "$TOOLS/$1" ] && return
    echo "==> Downloading $1"
    curl -fsSL -o "$TOOLS/$1" "$2"
    chmod +x "$TOOLS/$1"
}
fetch linuxdeploy-x86_64.AppImage https://github.com/linuxdeploy/linuxdeploy/releases/download/continuous/linuxdeploy-x86_64.AppImage

echo "==> Building release binaries"
(cd "$ROOT" && cargo build --release -p anvil-cli -p anvil-gui)

rm -rf "$APPDIR"
install -Dm755 "$ROOT/target/release/anvil" "$APPDIR/usr/bin/anvil"
install -Dm755 "$ROOT/target/release/anvil-gui" "$APPDIR/usr/bin/anvil-gui"
install -Dm644 "$ROOT/packaging/$ID.desktop" "$APPDIR/usr/share/applications/$ID.desktop"
install -Dm644 "$ROOT/packaging/$ID.metainfo.xml" "$APPDIR/usr/share/metainfo/$ID.appdata.xml"
# Licence, authors and third-party notices.
install -Dm644 -t "$APPDIR/usr/share/doc/anvil" "$ROOT/LICENSE" "$ROOT/AUTHORS" "$ROOT/THIRD-PARTY.md"
for s in 16 32 48 64 128 256 512; do
    install -Dm644 "$ROOT/packaging/icons/anvil-$s.png" "$APPDIR/usr/share/icons/hicolor/${s}x$s/apps/$ID.png"
done

echo "==> Making the AppImage"
export LDAI_OUTPUT="$OUT/Anvil-x86_64.AppImage"
export OUTPUT="$LDAI_OUTPUT"
cd "$TOOLS"
./linuxdeploy-x86_64.AppImage --appdir "$APPDIR" \
    --executable "$APPDIR/usr/bin/anvil-gui" \
    --executable "$APPDIR/usr/bin/anvil" \
    --desktop-file "$APPDIR/usr/share/applications/$ID.desktop" \
    --icon-file "$APPDIR/usr/share/icons/hicolor/256x256/apps/$ID.png" \
    --custom-apprun "$ROOT/packaging/appimage/AppRun" \
    --output appimage
echo "==> Built $LDAI_OUTPUT"
