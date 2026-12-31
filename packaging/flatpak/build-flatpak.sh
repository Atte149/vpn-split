#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APP_ID="io.github.vpnsplit.VpnSplit"
RUNTIME_VER="51"
BUILD_DIR="$ROOT/target/flatpak-build"
REPO_DIR="$ROOT/target/flatpak-repo"
DIST_DIR="$ROOT/dist"
BUNDLE_PATH="$DIST_DIR/vpn-split-ui.flatpak"
UI_BIN="$ROOT/ui/target/release/vpn-split-ui"

if [[ "${FORCE_BUILD:-0}" == "1" || ! -x "$UI_BIN" ]]; then
    echo "==> Building vpn-split-ui in a Fedora container"
    podman build --jobs 2 --memory 6g -t vpn-split-ui-builder:latest \
        -f "$ROOT/ui/Containerfile.dev" "$ROOT"
    mkdir -p "${CARGO_HOME:-$HOME/.cargo}"
    podman run --rm --security-opt label=disable \
        -v "$ROOT/ui:/work" \
        -v "${CARGO_HOME:-$HOME/.cargo}:/cargo" \
        -v "${RUSTUP_HOME:-$HOME/.rustup}:/rustup" \
        -e CARGO_HOME=/cargo -e RUSTUP_HOME=/rustup \
        -e CARGO_BUILD_JOBS=4 \
        -e PATH=/cargo/bin:/usr/local/bin:/usr/bin:/bin \
        -w /work vpn-split-ui-builder:latest cargo build --release
fi

rm -rf "$BUILD_DIR" "$REPO_DIR"
mkdir -p "$DIST_DIR"

flatpak build-init "$BUILD_DIR" "$APP_ID" org.gnome.Sdk org.gnome.Platform "$RUNTIME_VER"

install -Dm755 "$UI_BIN" "$BUILD_DIR/files/bin/vpn-split-ui"
install -Dm644 "$ROOT/ui/resources/${APP_ID}.desktop" \
    "$BUILD_DIR/files/share/applications/${APP_ID}.desktop"
install -Dm644 "$ROOT/packaging/flatpak/${APP_ID}.metainfo.xml" \
    "$BUILD_DIR/files/share/metainfo/${APP_ID}.metainfo.xml"
install -Dm644 "$ROOT/ui/resources/${APP_ID}.svg" \
    "$BUILD_DIR/files/share/icons/hicolor/scalable/apps/${APP_ID}.svg"

flatpak build-finish "$BUILD_DIR" \
    --command=vpn-split-ui \
    --socket=wayland \
    --socket=fallback-x11 \
    --device=dri \
    --filesystem=/run/vpn-split \
    --filesystem=xdg-data/applications:ro \
    --filesystem=/usr/share/applications:ro \
    --filesystem=xdg-data/icons:ro \
    --filesystem=xdg-config/autostart:create \
    --talk-name=org.kde.StatusNotifierWatcher \
    --talk-name=org.freedesktop.Notifications

flatpak build-export "$REPO_DIR" "$BUILD_DIR"
flatpak build-bundle "$REPO_DIR" "$BUNDLE_PATH" "$APP_ID"

echo "Flatpak built: $BUNDLE_PATH"
echo "Install: flatpak install --user $BUNDLE_PATH"
