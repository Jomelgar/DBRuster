#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
VERSION="${1:-}"
if [[ -z "$VERSION" ]]; then
  VERSION="$(sed -n 's/^version = "\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n1)"
fi
VERSION="${VERSION#v}"
OUT_DIR="${2:-$ROOT/dist}"
TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="${BIN:-$TARGET_DIR/release/dbruster}"
ARCH_RAW="$(uname -m)"

if [[ "$ARCH_RAW" != "x86_64" ]]; then
  echo "AppImage solo está configurado para x86_64 (host: $ARCH_RAW)" >&2
  exit 1
fi
if [[ ! -x "$BIN" ]]; then
  echo "No se encontró el binario: $BIN" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

APPDIR="$TMP/DbRuster.AppDir"
mkdir -p "$APPDIR/usr/bin"
install -m755 "$BIN" "$APPDIR/usr/bin/dbruster"
install -m644 "$ROOT/packaging/linux/dbruster.desktop" "$APPDIR/dbruster.desktop"
install -m644 "$ROOT/crates/app/assets/icon-256.png" "$APPDIR/dbruster.png"
ln -s dbruster.png "$APPDIR/.DirIcon"
cat > "$APPDIR/AppRun" <<'APPRUN'
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
export APPDIR="$HERE"
exec "$HERE/usr/bin/dbruster" "$@"
APPRUN
chmod +x "$APPDIR/AppRun"

TOOL="${APPIMAGETOOL:-}"
if [[ -z "$TOOL" || ! -x "$TOOL" ]]; then
  TOOL="$TMP/appimagetool-x86_64.AppImage"
  curl -fsSL --retry 3 -o "$TOOL" \
    "https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
  chmod +x "$TOOL"
fi

OUT_FILE="$OUT_DIR/dbruster-${VERSION}-linux-x64.AppImage"
ARCH=x86_64 "$TOOL" --appimage-extract-and-run --no-appstream "$APPDIR" "$OUT_FILE"
chmod +x "$OUT_FILE"
echo "  → $(basename "$OUT_FILE")"
