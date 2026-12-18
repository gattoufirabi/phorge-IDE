#!/usr/bin/env bash
# Builds a Linux release of Phorge:
#   dist/phorge-<version>-linux-<arch>.tar.gz   (portable, with install.sh)
#   dist/phorge_<version>_<debarch>.deb         (when dpkg-deb is available)
#   dist/Phorge-<version>-<arch>.AppImage       (when appimagetool is available)
#
# Usage:
#   scripts/build-linux.sh [--target <triple>] [--out <dir>] [--install-deps] [--no-deb] [--no-appimage]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET=""
OUT="$ROOT/dist"
INSTALL_DEPS=0
DEB=1
APPIMAGE=1

while [ $# -gt 0 ]; do
  case "$1" in
    --target) TARGET="$2"; shift 2 ;;
    --out) OUT="$2"; shift 2 ;;
    --install-deps) INSTALL_DEPS=1; shift ;;
    --no-deb) DEB=0; shift ;;
    --no-appimage) APPIMAGE=0; shift ;;
    -h|--help) sed -n '2,10p' "$0"; exit 0 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
done

fail() { echo "error: $*" >&2; exit 1; }
info() { printf '\033[36m%s\033[0m\n' "$*"; }
ok() { printf '\033[32m%s\033[0m\n' "$*"; }

# Build dependencies: a C compiler (tree-sitter grammars) and the X11 /
# Wayland / OpenGL headers the GUI links against at run time.
if [ "$INSTALL_DEPS" = 1 ]; then
  if command -v apt-get >/dev/null; then
    sudo apt-get update
    sudo apt-get install -y build-essential pkg-config libxkbcommon-dev libwayland-dev \
      libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgl1-mesa-dev
  elif command -v dnf >/dev/null; then
    sudo dnf install -y gcc gcc-c++ make pkgconf-pkg-config libxkbcommon-devel wayland-devel \
      libxcb-devel mesa-libGL-devel
  elif command -v pacman >/dev/null; then
    sudo pacman -S --needed --noconfirm base-devel libxkbcommon wayland libxcb mesa
  else
    fail "unknown distribution: install a C compiler and the libxkbcommon, wayland, xcb and GL development packages"
  fi
fi

command -v cargo >/dev/null || fail "cargo not found: install Rust from https://rustup.rs"
command -v cc >/dev/null || fail "no C compiler: run with --install-deps (or install gcc / clang)"

VERSION="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/Cargo.toml" | head -n1)"
[ -n "$VERSION" ] || fail "no version in Cargo.toml"
ARCH="${TARGET%%-*}"
[ -n "$ARCH" ] || ARCH="$(uname -m)"
case "$ARCH" in
  x86_64) DEBARCH=amd64 ;;
  aarch64|arm64) ARCH=aarch64; DEBARCH=arm64 ;;
  *) DEBARCH="$ARCH" ;;
esac
NAME="phorge-$VERSION-linux-$ARCH"

info "Building Phorge $VERSION ($ARCH)..."
CARGO_ARGS=(build --release --locked -p phorge)
[ -n "$TARGET" ] && CARGO_ARGS+=(--target "$TARGET")
(cd "$ROOT" && cargo "${CARGO_ARGS[@]}")

TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target}"
BIN="$TARGET_DIR/${TARGET:+$TARGET/}release/phorge"
[ -x "$BIN" ] || fail "built binary not found at $BIN"

# Stage an FHS-like tree: bin/, share/applications, share/icons.
STAGE="$OUT/$NAME"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/share/applications" "$STAGE/share/icons/hicolor/scalable/apps" "$STAGE/share/doc/phorge"
install -m 755 "$BIN" "$STAGE/bin/phorge"
install -m 644 "$ROOT/packaging/linux/phorge.desktop" "$STAGE/share/applications/phorge.desktop"
install -m 644 "$ROOT/packaging/phorge.svg" "$STAGE/share/icons/hicolor/scalable/apps/phorge.svg"
install -m 644 "$ROOT/README.md" "$STAGE/share/doc/phorge/README.md"
for f in LICENSE LICENSE.md CHANGELOG.md; do
  [ -f "$ROOT/$f" ] && install -m 644 "$ROOT/$f" "$STAGE/share/doc/phorge/$f"
done
cp -r "$ROOT/plugins" "$STAGE/share/doc/phorge/plugins"

cat > "$STAGE/install.sh" <<'INSTALL'
#!/usr/bin/env bash
# Installs Phorge into PREFIX (default: ~/.local; use sudo PREFIX=/usr/local for everyone).
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
install -Dm755 "$HERE/bin/phorge" "$PREFIX/bin/phorge"
install -Dm644 "$HERE/share/applications/phorge.desktop" "$PREFIX/share/applications/phorge.desktop"
install -Dm644 "$HERE/share/icons/hicolor/scalable/apps/phorge.svg" "$PREFIX/share/icons/hicolor/scalable/apps/phorge.svg"
command -v update-desktop-database >/dev/null && update-desktop-database "$PREFIX/share/applications" || true
command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q "$PREFIX/share/icons/hicolor" 2>/dev/null || true
echo "Phorge installed in $PREFIX/bin/phorge"
case ":$PATH:" in *":$PREFIX/bin:"*) ;; *) echo "Add $PREFIX/bin to your PATH to run 'phorge' from a terminal." ;; esac
INSTALL
cat > "$STAGE/uninstall.sh" <<'UNINSTALL'
#!/usr/bin/env bash
set -euo pipefail
PREFIX="${PREFIX:-$HOME/.local}"
rm -f "$PREFIX/bin/phorge" "$PREFIX/share/applications/phorge.desktop" "$PREFIX/share/icons/hicolor/scalable/apps/phorge.svg"
echo "Phorge removed from $PREFIX"
UNINSTALL
chmod 755 "$STAGE/install.sh" "$STAGE/uninstall.sh"

mkdir -p "$OUT"
TARBALL="$OUT/$NAME.tar.gz"
tar -C "$OUT" -czf "$TARBALL" "$NAME"
(cd "$OUT" && sha256sum "$NAME.tar.gz" > "$NAME.tar.gz.sha256")
ok "Portable:  $TARBALL"

# .deb
if [ "$DEB" = 1 ] && command -v dpkg-deb >/dev/null; then
  PKG="$OUT/deb-$NAME"
  rm -rf "$PKG"
  mkdir -p "$PKG/DEBIAN" "$PKG/usr"
  cp -r "$STAGE/bin" "$STAGE/share" "$PKG/usr/"
  SIZE="$(du -sk "$PKG/usr" | cut -f1)"
  cat > "$PKG/DEBIAN/control" <<CONTROL
Package: phorge
Version: $VERSION
Section: devel
Priority: optional
Architecture: $DEBARCH
Installed-Size: $SIZE
Depends: libc6, libxkbcommon0, libxkbcommon-x11-0, libgl1, libegl1, libwayland-client0, libwayland-egl1, libx11-6, libx11-xcb1, libxcursor1, libxrandr2, libxi6
Recommends: php-cli, git
Maintainer: Phorge <phorge@localhost>
Description: Fast, customizable IDE for PHP, JavaScript / TypeScript, Python and Go
 Phorge is a Rust IDE with PhpStorm-style features: code intelligence,
 refactoring, debugging, testing, Git, databases and plugins.
CONTROL
  DEBFILE="$OUT/phorge_${VERSION}_${DEBARCH}.deb"
  dpkg-deb --root-owner-group --build "$PKG" "$DEBFILE" >/dev/null
  rm -rf "$PKG"
  ok "Debian:    $DEBFILE"
elif [ "$DEB" = 1 ]; then
  echo "Debian:    skipped (dpkg-deb not found)"
fi

# AppImage
if [ "$APPIMAGE" = 1 ] && command -v appimagetool >/dev/null; then
  APPDIR="$OUT/$NAME.AppDir"
  rm -rf "$APPDIR"
  mkdir -p "$APPDIR/usr"
  cp -r "$STAGE/bin" "$STAGE/share" "$APPDIR/usr/"
  cp "$STAGE/share/applications/phorge.desktop" "$APPDIR/"
  cp "$STAGE/share/icons/hicolor/scalable/apps/phorge.svg" "$APPDIR/phorge.svg"
  cp "$ROOT/packaging/phorge.png" "$APPDIR/.DirIcon"
  printf '#!/bin/sh\nHERE="$(dirname "$(readlink -f "$0")")"\nexec "$HERE/usr/bin/phorge" "$@"\n' > "$APPDIR/AppRun"
  chmod 755 "$APPDIR/AppRun"
  APPIMAGE_FILE="$OUT/Phorge-$VERSION-$ARCH.AppImage"
  ARCH="$ARCH" appimagetool "$APPDIR" "$APPIMAGE_FILE" >/dev/null
  rm -rf "$APPDIR"
  ok "AppImage:  $APPIMAGE_FILE"
elif [ "$APPIMAGE" = 1 ]; then
  echo "AppImage:  skipped (appimagetool not found)"
fi
