#!/usr/bin/env bash
#
# build-appimage.sh — build Xbox360Suite-<version>-x86_64.AppImage.
#
# Usage: gui/packaging/build-appimage.sh [output_dir]
#
# Set UPDATE_INFORMATION (for example
# "gh-releases-zsync|owner|repo|latest|Xbox360Suite-*-x86_64.AppImage.zsync")
# to embed it, so AppImageUpdate and similar tools can update the app; with
# zsyncmake installed, a matching .zsync file is written next to the AppImage.
#
# Needs cargo. Downloads appimagetool if it isn't on PATH. Build on the
# oldest distro you want to support (the CI uses Ubuntu 22.04): the
# AppImage runs on systems with that glibc version or newer.

set -euo pipefail

PKG_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
GUI_DIR="$(dirname "$PKG_DIR")"
OUT_DIR="$(realpath -m "${1:-$GUI_DIR/dist}")"
ARCH="$(uname -m)"
VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$GUI_DIR/Cargo.toml" | head -1)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT
APPDIR="$WORK/AppDir"

echo "Building xbox360-suite $VERSION ($ARCH)…"
cargo build --release --locked --manifest-path "$GUI_DIR/Cargo.toml"

install -Dm755 "$GUI_DIR/target/release/xbox360-suite"   "$APPDIR/usr/bin/xbox360-suite"
install -Dm755 "$PKG_DIR/AppRun"                          "$APPDIR/AppRun"
install -Dm644 "$PKG_DIR/xbox360-suite.desktop"           "$APPDIR/usr/share/applications/xbox360-suite.desktop"
install -Dm644 "$GUI_DIR/assets/icon-256.png"             "$APPDIR/usr/share/icons/hicolor/256x256/apps/xbox360-suite.png"
install -Dm644 "$GUI_DIR/assets/icon.svg"                 "$APPDIR/usr/share/icons/hicolor/scalable/apps/xbox360-suite.svg"
cp "$PKG_DIR/xbox360-suite.desktop" "$APPDIR/"
cp "$GUI_DIR/assets/icon-256.png" "$APPDIR/xbox360-suite.png"
ln -s xbox360-suite.png "$APPDIR/.DirIcon"

# winit dlopen()s these, so they are not linked and some minimal systems
# lack them. Ship fallbacks (see AppRun).
mkdir -p "$APPDIR/usr/lib/fallback"
for lib in libxkbcommon-x11.so.0 libxkbcommon.so.0 libxcb-xkb.so.1; do
  path="$(ldconfig -p | awk -v l="$lib" '$1 == l && /x86-64|aarch64/ { print $NF; exit }')"
  if [[ -n "$path" ]]; then
    cp -L "$path" "$APPDIR/usr/lib/fallback/"
  else
    echo "Note: $lib not found on this system, not bundled." >&2
  fi
done

TOOL="$(command -v appimagetool || true)"
if [[ -z "$TOOL" ]]; then
  TOOL="$WORK/appimagetool"
  echo "Downloading appimagetool…"
  curl -fsSL -o "$TOOL" "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-$ARCH.AppImage"
  chmod +x "$TOOL"
fi

mkdir -p "$OUT_DIR"
OUT="$OUT_DIR/Xbox360Suite-$VERSION-$ARCH.AppImage"
# Extract-and-run works without FUSE (containers, CI).
UPDATE_ARGS=()
if [[ -n "${UPDATE_INFORMATION:-}" ]]; then
  UPDATE_ARGS=(--updateinformation "$UPDATE_INFORMATION")
fi
# appimagetool writes the .zsync file to the current directory.
cd "$OUT_DIR"
APPIMAGE_EXTRACT_AND_RUN=1 ARCH="$ARCH" "$TOOL" --no-appstream "${UPDATE_ARGS[@]}" "$APPDIR" "$OUT"
echo "Built $OUT"
