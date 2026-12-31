#!/usr/bin/env bash
set -euo pipefail

# Universal installer for vpn-split (daemon + CLI + mihomo + geodata + Flatpak UI).
#
# One-command install (latest release):
#   curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash
#
# Upgrade (preserves /etc/vpn-split/config.toml and rules DB):
#   curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash -s -- --upgrade
#
# Uninstall (keep config/state):
#   sudo ./packaging/install.sh --uninstall
#
# Uninstall and delete all config/data:
#   sudo ./packaging/install.sh --uninstall --purge
#
# Local build install:
#   sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh --local

REPO="${VPNSPLIT_REPO:-Atte149/vpn-split}"
APP_ID="io.github.vpnsplit.VpnSplit"
MIHOMO_VERSION="${MIHOMO_VERSION:-v1.19.10}"
PREFIX="${PREFIX:-/usr/local}"
LIBEXEC="$PREFIX/libexec/vpn-split"
SHAREDIR="$PREFIX/share/vpn-split/geodata"
BINDIR="$PREFIX/bin"
CONFDIR=/etc/vpn-split
STATEDIR=/var/lib/vpn-split
RUNTIMEDIR=/run/vpn-split
GROUP_NAME=vpnsplit

MODE="install"
PURGE=0
LOCAL=0
NO_UI=0
VERSION=""

usage() {
  cat <<'EOF'
Usage: install.sh [OPTIONS]

Options:
  --upgrade          Upgrade binaries/units/UI without overwriting config or DB
  --uninstall        Stop and remove vpn-split binaries, units, and Flatpak UI
  --purge            With --uninstall, also remove /etc/vpn-split and /var/lib/vpn-split
  --local            Install from local cargo release build instead of GitHub Releases
  --no-ui            Do not install the Flatpak desktop client
  --version <tag>    Install a specific GitHub release tag (e.g. v0.2.0)
  -h, --help         Show this help
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --upgrade) MODE="upgrade"; shift ;;
    --uninstall) MODE="uninstall"; shift ;;
    --purge) PURGE=1; shift ;;
    --local) LOCAL=1; shift ;;
    --no-ui) NO_UI=1; shift ;;
    --version) VERSION="${2:-}"; shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown option: $1" >&2; usage; exit 1 ;;
  esac
done

if [[ $EUID -ne 0 ]]; then
  echo "Please run as root (e.g. sudo bash ...)" >&2
  exit 1
fi

log() { echo "==> $*"; }
warn() { echo "WARN: $*" >&2; }

uninstall_all() {
  log "Stopping and disabling systemd units"
  systemctl stop vpn-split.service vpn-split.socket 2>/dev/null || true
  systemctl disable vpn-split.service vpn-split.socket vpn-split-resume.service 2>/dev/null || true
  rm -f /etc/systemd/system/vpn-split.service \
        /etc/systemd/system/vpn-split.socket \
        /etc/systemd/system/vpn-split-resume.service \
        /etc/NetworkManager/dispatcher.d/90-vpn-split
  systemctl daemon-reload 2>/dev/null || true

  log "Removing binaries"
  rm -f "$BINDIR/vpnctl"
  rm -rf "$LIBEXEC" "$PREFIX/share/vpn-split"

  if command -v flatpak >/dev/null 2>&1; then
    if [[ -n "${SUDO_USER:-}" ]]; then
      sudo -u "$SUDO_USER" flatpak uninstall --user -y "$APP_ID" 2>/dev/null || true
      sudo -u "$SUDO_USER" flatpak uninstall --user -y "io.github.vpnsplit.UiPrototype" 2>/dev/null || true
    fi
    flatpak uninstall --system -y "$APP_ID" 2>/dev/null || true
    flatpak uninstall --system -y "io.github.vpnsplit.UiPrototype" 2>/dev/null || true
  fi

  if [[ $PURGE -eq 1 ]]; then
    log "Purging config and state directories"
    rm -rf "$CONFDIR" "$STATEDIR" "$RUNTIMEDIR"
  else
    log "Kept $CONFDIR and $STATEDIR (use --purge to delete them)"
  fi
  log "vpn-split uninstalled."
}

if [[ "$MODE" == "uninstall" ]]; then
  uninstall_all
  exit 0
fi

# Detect architecture
UNAME_ARCH="$(uname -m)"
case "$UNAME_ARCH" in
  x86_64|amd64) ARCH="x86_64"; MIHOMO_ARCH="amd64" ;;
  aarch64|arm64) ARCH="aarch64"; MIHOMO_ARCH="arm64" ;;
  *) echo "Unsupported architecture: $UNAME_ARCH" >&2; exit 1 ;;
esac

if ! command -v systemctl >/dev/null 2>&1; then
  echo "systemd is required." >&2
  exit 1
fi
command -v ip >/dev/null 2>&1 || warn "iproute2 ('ip') not found; LAN-socket routing rules will be unavailable."
command -v nft >/dev/null 2>&1 || warn "nftables ('nft') not found; IPv6 blocking will be unavailable."

TMPDIR="$(mktemp -d)"
chmod 0755 "$TMPDIR"
trap 'rm -rf "$TMPDIR"' EXIT

# Ensure distro-independent group for control socket access
if ! getent group "$GROUP_NAME" >/dev/null 2>&1; then
  log "Creating system group '$GROUP_NAME'"
  groupadd -r "$GROUP_NAME"
fi
if [[ -n "${SUDO_USER:-}" && "$SUDO_USER" != "root" ]]; then
  if ! id -nG "$SUDO_USER" | tr ' ' '\n' | grep -qx "$GROUP_NAME"; then
    log "Adding $SUDO_USER to group '$GROUP_NAME'"
    usermod -aG "$GROUP_NAME" "$SUDO_USER"
  fi
fi

resolve_release_tag() {
  if [[ -n "$VERSION" ]]; then
    echo "$VERSION"
    return
  fi
  local tag
  tag="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
    | sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
  if [[ -z "$tag" ]]; then
    echo "Could not resolve latest release tag for ${REPO}. Pass --version <tag> or --local." >&2
    exit 1
  fi
  echo "$tag"
}

download_mihomo() {
  local target="$1"
  local url="https://github.com/MetaCubeX/mihomo/releases/download/${MIHOMO_VERSION}/mihomo-linux-${MIHOMO_ARCH}-${MIHOMO_VERSION}.gz"
  log "Downloading mihomo ${MIHOMO_VERSION} (${MIHOMO_ARCH})"
  curl -fsSL -o "$TMPDIR/mihomo.gz" "$url"
  gzip -dc "$TMPDIR/mihomo.gz" >"$target"
  chmod 0755 "$target"
}

download_geodata() {
  local out_dir="$1"
  mkdir -p "$out_dir"
  local base="https://github.com/MetaCubeX/meta-rules-dat/releases/download/latest"
  for name in geoip.dat geosite.dat; do
    if [[ ! -s "$out_dir/$name" ]]; then
      log "Downloading $name"
      curl -fsSL -o "$out_dir/$name" "$base/$name"
    fi
  done
}

install -d -m 0755 "$LIBEXEC" "$SHAREDIR" "$BINDIR" "$RUNTIMEDIR"
install -d -m 0700 "$CONFDIR" "$STATEDIR"

FLATPAK_ASSET=""
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ $LOCAL -eq 1 ]]; then
  ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
  MIHOMO_BIN="${MIHOMO_BIN:-$ROOT/research/mihomo}"
  GEODATA_DIR="${GEODATA_DIR:-$ROOT/data/geodata}"
  if [[ ! -x "$ROOT/target/release/vpnsplitd" ]]; then
    echo "Local build not found. Run: cargo build --release" >&2
    exit 1
  fi
  if [[ ! -x "$MIHOMO_BIN" ]]; then
    download_mihomo "$TMPDIR/mihomo"
    MIHOMO_BIN="$TMPDIR/mihomo"
  fi
  install -m 0755 "$ROOT/target/release/vpnsplitd" "$LIBEXEC/vpnsplitd"
  install -m 0755 "$ROOT/target/release/vpnctl" "$BINDIR/vpnctl"
  install -m 0755 "$MIHOMO_BIN" "$LIBEXEC/mihomo"

  for name in geoip.dat geosite.dat; do
    if [[ -s "$GEODATA_DIR/$name" ]]; then
      install -m 0644 "$GEODATA_DIR/$name" "$SHAREDIR/$name"
    fi
  done
  download_geodata "$SHAREDIR"

  CONFIG_EXAMPLE="$ROOT/data/config.toml.example"
  SYSTEMD_DIR="$ROOT/data/systemd"
  NM_SCRIPT="$ROOT/data/NetworkManager/dispatcher.d/90-vpn-split"
  if [[ -f "$ROOT/dist/vpn-split-ui.flatpak" ]]; then
    FLATPAK_ASSET="$ROOT/dist/vpn-split-ui.flatpak"
  fi
else
  TAG="$(resolve_release_tag)"
  VER="${TAG#v}"
  BASE_URL="https://github.com/${REPO}/releases/download/${TAG}"
  TARBALL="vpn-split-daemon-linux-${ARCH}.tar.gz"
  log "Installing vpn-split ${TAG} (${ARCH})"
  curl -fsSL -o "$TMPDIR/$TARBALL" "${BASE_URL}/${TARBALL}"
  if curl -fsSL -o "$TMPDIR/SHA256SUMS" "${BASE_URL}/SHA256SUMS"; then
    log "Verifying SHA-256 checksums"
    (cd "$TMPDIR" && grep " ${TARBALL}\$" SHA256SUMS | sha256sum -c -)
  else
    warn "SHA256SUMS not found for ${TAG}; skipping checksum verification"
  fi
  mkdir -p "$TMPDIR/pkg"
  tar -xzf "$TMPDIR/$TARBALL" -C "$TMPDIR/pkg"

  install -m 0755 "$TMPDIR/pkg/vpnsplitd" "$LIBEXEC/vpnsplitd"
  install -m 0755 "$TMPDIR/pkg/vpnctl" "$BINDIR/vpnctl"

  if [[ -n "${MIHOMO_BIN:-}" && -x "$MIHOMO_BIN" ]]; then
    install -m 0755 "$MIHOMO_BIN" "$LIBEXEC/mihomo"
  elif [[ -x "$LIBEXEC/mihomo" && "$MODE" == "upgrade" ]]; then
    log "Keeping existing $LIBEXEC/mihomo"
  else
    download_mihomo "$TMPDIR/mihomo"
    install -m 0755 "$TMPDIR/mihomo" "$LIBEXEC/mihomo"
  fi

  for name in geoip.dat geosite.dat; do
    if [[ -s "$TMPDIR/pkg/geodata/$name" ]]; then
      install -m 0644 "$TMPDIR/pkg/geodata/$name" "$SHAREDIR/$name"
    fi
  done
  download_geodata "$SHAREDIR"

  CONFIG_EXAMPLE="$TMPDIR/pkg/config.toml.example"
  SYSTEMD_DIR="$TMPDIR/pkg/systemd"
  NM_SCRIPT="$TMPDIR/pkg/90-vpn-split"

  if [[ $NO_UI -eq 0 ]]; then
    FP_NAME="vpn-split-ui-${VER}.flatpak"
    if curl -fsSL -o "$TMPDIR/$FP_NAME" "${BASE_URL}/${FP_NAME}"; then
      if [[ -f "$TMPDIR/SHA256SUMS" ]] && grep -q " ${FP_NAME}\$" "$TMPDIR/SHA256SUMS"; then
        (cd "$TMPDIR" && grep " ${FP_NAME}\$" SHA256SUMS | sha256sum -c -)
      fi
      chmod 0644 "$TMPDIR/$FP_NAME"
      FLATPAK_ASSET="$TMPDIR/$FP_NAME"
    else
      warn "Flatpak asset ${FP_NAME} not found in release ${TAG}; skipping UI install"
    fi
  fi
fi

# Config (never overwrite on upgrade/existing install)
if [[ ! -f "$CONFDIR/config.toml" ]]; then
  install -m 0600 "$CONFIG_EXAMPLE" "$CONFDIR/config.toml"
  SECRET="$(openssl rand -hex 32 2>/dev/null || cat /proc/sys/kernel/random/uuid | tr -d '-')"
  sed -i "s|^api_secret = .*|api_secret = \"$SECRET\"|" "$CONFDIR/config.toml"
  log "Created $CONFDIR/config.toml (configure your subscription directly in the UI)"
else
  log "Keeping existing $CONFDIR/config.toml"
fi

# Systemd units & NetworkManager dispatcher
install -m 0644 "$SYSTEMD_DIR/vpn-split.service" /etc/systemd/system/vpn-split.service
install -m 0644 "$SYSTEMD_DIR/vpn-split.socket" /etc/systemd/system/vpn-split.socket
install -m 0644 "$SYSTEMD_DIR/vpn-split-resume.service" /etc/systemd/system/vpn-split-resume.service
if [[ -d /etc/NetworkManager/dispatcher.d && -f "$NM_SCRIPT" ]]; then
  install -m 0755 "$NM_SCRIPT" /etc/NetworkManager/dispatcher.d/90-vpn-split
fi

systemctl daemon-reload
systemctl enable vpn-split.socket
systemctl disable vpn-split.service 2>/dev/null || true
systemctl enable vpn-split-resume.service
systemctl stop vpn-split.service 2>/dev/null || true
systemctl restart vpn-split.socket || true
systemctl restart vpn-split.service || true

# Grant immediate socket access without requiring logout/login
if [[ -n "${SUDO_USER:-}" && "$SUDO_USER" != "root" && -S "$RUNTIMEDIR/control.sock" ]]; then
  if command -v setfacl >/dev/null 2>&1; then
    setfacl -m "u:${SUDO_USER}:rw" "$RUNTIMEDIR/control.sock" 2>/dev/null || true
  fi
fi

# Install Flatpak UI if available
if [[ $NO_UI -eq 0 && -n "$FLATPAK_ASSET" ]]; then
  if command -v flatpak >/dev/null 2>&1; then
    log "Installing Flatpak UI ($APP_ID)"
    if [[ -n "${SUDO_USER:-}" && "$SUDO_USER" != "root" ]]; then
      sudo -u "$SUDO_USER" flatpak remote-add --user --if-not-exists flathub \
        https://dl.flathub.org/repo/flathub.flatpakrepo 2>/dev/null || true
      sudo -u "$SUDO_USER" flatpak install --user -y "$FLATPAK_ASSET" || \
        flatpak install --system -y "$FLATPAK_ASSET" || \
        warn "Flatpak install failed. Run manually: flatpak install --user $FLATPAK_ASSET"
    else
      flatpak remote-add --system --if-not-exists flathub \
        https://dl.flathub.org/repo/flathub.flatpakrepo 2>/dev/null || true
      flatpak install --system -y "$FLATPAK_ASSET" || \
        warn "Flatpak install failed. Run manually: flatpak install $FLATPAK_ASSET"
    fi
  else
    warn "flatpak not installed; skipping UI install."
  fi
fi

echo
echo "vpn-split is installed and running."
echo "Open 'VPN Split' from your app menu and paste your subscription URL or key."
echo
echo "  status:  vpnctl status"
echo "  logs:    journalctl -u vpn-split -f"
echo "  reload:  vpnctl reload"
if [[ -n "${SUDO_USER:-}" && "$SUDO_USER" != "root" ]]; then
  echo "  note:    you were added to group '$GROUP_NAME' (re-login if socket access is denied)."
fi
