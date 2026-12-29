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
FORMATS="${FORMATS:-tar deb rpm}"
STRICT="${STRICT:-0}"

if [[ ! -x "$BIN" ]]; then
  echo "No se encontró el binario: $BIN" >&2
  echo "Compila primero con: cargo build --release --locked" >&2
  exit 1
fi

mkdir -p "$OUT_DIR"
OUT_DIR="$(cd "$OUT_DIR" && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

ARCH_RAW="$(uname -m)"
case "$ARCH_RAW" in
  x86_64|amd64)
    ARCH_LABEL="x64"
    DEB_ARCH="amd64"
    ;;
  aarch64|arm64)
    ARCH_LABEL="arm64"
    DEB_ARCH="arm64"
    ;;
  *)
    ARCH_LABEL="$ARCH_RAW"
    DEB_ARCH="$ARCH_RAW"
    ;;
esac

stage_common() {
  local root="$1"
  install -Dm755 "$BIN" "$root/usr/bin/dbruster"
  install -Dm644 "$ROOT/packaging/linux/dbruster.desktop" \
    "$root/usr/share/applications/dbruster.desktop"
  for size in 128 256 512; do
    install -Dm644 "$ROOT/crates/app/assets/icon-${size}.png" \
      "$root/usr/share/icons/hicolor/${size}x${size}/apps/dbruster.png"
  done
  install -Dm644 "$ROOT/LICENSE" "$root/usr/share/licenses/dbruster/LICENSE"
}

package_tar() {
  local dir="$TMP/dbruster-${VERSION}-linux-${ARCH_LABEL}"
  mkdir -p "$dir"
  install -m755 "$BIN" "$dir/dbruster"
  install -m644 "$ROOT/LICENSE" "$dir/LICENSE"
  install -m644 "$ROOT/README.md" "$dir/README.md"
  install -m644 "$ROOT/packaging/linux/dbruster.desktop" "$dir/dbruster.desktop"
  install -m644 "$ROOT/crates/app/assets/icon-256.png" "$dir/dbruster.png"
  tar -C "$TMP" -czf "$OUT_DIR/dbruster-${VERSION}-linux-${ARCH_LABEL}.tar.gz" \
    "dbruster-${VERSION}-linux-${ARCH_LABEL}"
  echo "  → dbruster-${VERSION}-linux-${ARCH_LABEL}.tar.gz"
}

package_deb() {
  local pkg="$TMP/deb"
  stage_common "$pkg"
  mkdir -p "$pkg/DEBIAN"
  local installed_size
  installed_size="$(du -sk "$pkg/usr" | cut -f1)"
  cat > "$pkg/DEBIAN/control" <<CONTROL
Package: dbruster
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Maintainer: Ferro contributors <maintainers@dbruster.dev>
Installed-Size: ${installed_size}
Depends: libc6 (>= 2.35), libgcc-s1
Recommends: libgl1, libxkbcommon0, libx11-6, libxcb1, libwayland-client0
Homepage: https://github.com/
Description: Gestor de bases de datos multi-motor
 DbRuster es una aplicación de escritorio ligera escrita en Rust para
 gestionar PostgreSQL, MySQL/MariaDB, SQLite, SQL Server, MongoDB y Redis
 desde una única interfaz, sin JVM ni navegador.
CONTROL
  dpkg-deb --root-owner-group --build "$pkg" \
    "$OUT_DIR/dbruster_${VERSION}_${DEB_ARCH}.deb" >/dev/null
  echo "  → dbruster_${VERSION}_${DEB_ARCH}.deb"
}

package_rpm() {
  local top="$TMP/rpmbuild"
  mkdir -p "$top"/{BUILD,RPMS,SOURCES,SPECS,SRPMS}
  install -m755 "$BIN" "$top/SOURCES/dbruster"
  install -m644 "$ROOT/packaging/linux/dbruster.desktop" "$top/SOURCES/dbruster.desktop"
  install -m644 "$ROOT/crates/app/assets/icon-128.png" "$top/SOURCES/icon-128.png"
  install -m644 "$ROOT/crates/app/assets/icon-256.png" "$top/SOURCES/icon-256.png"
  install -m644 "$ROOT/crates/app/assets/icon-512.png" "$top/SOURCES/icon-512.png"
  install -m644 "$ROOT/LICENSE" "$top/SOURCES/LICENSE"
  local rpm_version="${VERSION//-/~}"
  rpmbuild -bb \
    --define "_topdir $top" \
    --define "version $rpm_version" \
    "$ROOT/packaging/linux/dbruster.spec" >/dev/null
  local rpm_file
  rpm_file="$(find "$top/RPMS" -name '*.rpm' -type f | head -n1)"
  if [[ -z "$rpm_file" ]]; then
    echo "rpmbuild no generó ningún paquete" >&2
    return 1
  fi
  cp "$rpm_file" "$OUT_DIR/"
  echo "  → $(basename "$rpm_file")"
}

echo "Empaquetando DbRuster ${VERSION} (linux-${ARCH_LABEL}) en ${OUT_DIR}"
for format in $FORMATS; do
  case "$format" in
    tar)
      package_tar
      ;;
    deb)
      if command -v dpkg-deb >/dev/null 2>&1; then
        package_deb
      elif [[ "$STRICT" == "1" ]]; then
        echo "Falta dpkg-deb (instala dpkg-dev)" >&2
        exit 1
      else
        echo "  ! dpkg-deb no disponible; se omite .deb"
      fi
      ;;
    rpm)
      if command -v rpmbuild >/dev/null 2>&1; then
        package_rpm
      elif [[ "$STRICT" == "1" ]]; then
        echo "Falta rpmbuild (instala rpm)" >&2
        exit 1
      else
        echo "  ! rpmbuild no disponible; se omite .rpm"
      fi
      ;;
    *)
      echo "Formato desconocido: $format" >&2
      exit 2
      ;;
  esac
done
