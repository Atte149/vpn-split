#!/usr/bin/env bash
set -euo pipefail

# Install vpn-split from a local release build.
# Usage: sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh
# Optional: GEODATA_DIR=/path/to/geodata (geoip.dat + geosite.dat)

PREFIX="${PREFIX:-/usr/local}"
LIBEXEC="$PREFIX/libexec/vpn-split"
SHAREDIR="$PREFIX/share/vpn-split/geodata"
BINDIR="$PREFIX/bin"
CONFDIR=/etc/vpn-split
STATEDIR=/var/lib/vpn-split
RUNTIMEDIR=/run/vpn-split

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MIHOMO_BIN="${MIHOMO_BIN:-$ROOT/research/mihomo}"
GEODATA_DIR="${GEODATA_DIR:-$ROOT/data/geodata}"

if [[ $EUID -ne 0 ]]; then
  echo "run as root" >&2
  exit 1
fi

if [[ ! -x "$ROOT/target/release/vpnsplitd" ]]; then
  echo "build first: cargo build --release" >&2
  exit 1
fi
if [[ ! -x "$MIHOMO_BIN" ]]; then
  echo "mihomo binary not found: $MIHOMO_BIN (set MIHOMO_BIN=...)" >&2
  exit 1
fi

install -d -m 0755 "$LIBEXEC" "$SHAREDIR" "$BINDIR" "$RUNTIMEDIR"
install -d -m 0700 "$CONFDIR" "$STATEDIR"
install -m 0755 "$ROOT/target/release/vpnsplitd" "$LIBEXEC/vpnsplitd"
install -m 0755 "$ROOT/target/release/vpnctl" "$BINDIR/vpnctl"
install -m 0755 "$MIHOMO_BIN" "$LIBEXEC/mihomo"

if [[ -d "$GEODATA_DIR" ]]; then
  install -m 0644 "$GEODATA_DIR/geoip.dat" "$SHAREDIR/geoip.dat" 2>/dev/null || true
  install -m 0644 "$GEODATA_DIR/geosite.dat" "$SHAREDIR/geosite.dat" 2>/dev/null || true
fi

# Reuse the existing Incy HWID to avoid the provider's device limit.
if [[ -n "${SUDO_USER:-}" ]]; then
  for home in "/home/$SUDO_USER" "/var/home/$SUDO_USER"; do
    if [[ -f "$home/.config/incy/hwid" ]]; then
      install -m 0600 "$home/.config/incy/hwid" "$STATEDIR/device_id" || true
      break
    fi
  done
fi

if [[ ! -f "$CONFDIR/config.toml" ]]; then
  install -m 0600 "$ROOT/data/config.toml.example" "$CONFDIR/config.toml"
  SECRET="$(openssl rand -hex 32 2>/dev/null || uuidgen | tr -d '-')"
  sed -i "s|^api_secret = .*|api_secret = \"$SECRET\"|" "$CONFDIR/config.toml"
  echo "created $CONFDIR/config.toml"
  echo "  fill subscription_url + hwid, then: systemctl restart vpn-split"
else
  echo "keeping existing $CONFDIR/config.toml"
fi

install -m 0644 "$ROOT/data/systemd/vpn-split.service" /etc/systemd/system/vpn-split.service
install -m 0644 "$ROOT/data/systemd/vpn-split.socket" /etc/systemd/system/vpn-split.socket
install -m 0644 "$ROOT/data/systemd/vpn-split-resume.service" /etc/systemd/system/vpn-split-resume.service
if [[ -d /etc/NetworkManager/dispatcher.d ]]; then
  install -m 0755 "$ROOT/data/NetworkManager/dispatcher.d/90-vpn-split" /etc/NetworkManager/dispatcher.d/90-vpn-split
fi
systemctl daemon-reload
# The socket is the boot-time entry point: opening the UI (or any client)
# starts the tunnel on demand. The service itself is not enabled at boot.
systemctl enable vpn-split.socket
systemctl disable vpn-split.service 2>/dev/null || true
systemctl enable vpn-split-resume.service
systemctl stop vpn-split.service 2>/dev/null || true
systemctl restart vpn-split.socket || true
systemctl start vpn-split.service || true

echo
echo "installed."
echo "status:  systemctl status vpn-split"
echo "logs:    journalctl -u vpn-split -f"
echo "cli:     vpnctl status"
