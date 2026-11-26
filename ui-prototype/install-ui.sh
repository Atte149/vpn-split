#!/usr/bin/env bash
set -euo pipefail

# Install the GTK client for the current user.
# Usage: ./install-ui.sh [path-to-vpn-split-ui]

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
BIN_DIR="${BIN_DIR:-$HOME/.local/bin}"
UI_BIN="${1:-$ROOT/target/release/vpn-split-ui}"

if [[ ! -x "$UI_BIN" ]]; then
  echo "UI binary not found: $UI_BIN" >&2
  echo "Build it in the container first, or pass the binary path." >&2
  exit 1
fi

install -Dm0755 "$UI_BIN" "$BIN_DIR/vpn-split-ui"
DESKTOP_TMP="$(mktemp)"
trap 'rm -f "$DESKTOP_TMP"' EXIT
sed "s|^Exec=.*|Exec=$BIN_DIR/vpn-split-ui|" \
  "$ROOT/resources/io.github.vpnsplit.UiPrototype.desktop" >"$DESKTOP_TMP"
install -Dm0644 "$DESKTOP_TMP" \
  "$DATA_HOME/applications/io.github.vpnsplit.UiPrototype.desktop"
install -Dm0644 "$ROOT/resources/io.github.vpnsplit.UiPrototype.svg" \
  "$DATA_HOME/icons/hicolor/scalable/apps/io.github.vpnsplit.UiPrototype.svg"

if command -v update-desktop-database >/dev/null 2>&1; then
  update-desktop-database "$DATA_HOME/applications" >/dev/null 2>&1 || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
  gtk-update-icon-cache -q "$DATA_HOME/icons/hicolor" >/dev/null 2>&1 || true
fi

echo "Installed:"
echo "  $BIN_DIR/vpn-split-ui"
echo "  $DATA_HOME/applications/io.github.vpnsplit.UiPrototype.desktop"
echo "  $DATA_HOME/icons/hicolor/scalable/apps/io.github.vpnsplit.UiPrototype.svg"
