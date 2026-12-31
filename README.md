<div align="center">

**English** | [Русский](README.ru.md)

<br/>

# vpn-split

**System-level split tunneling on `mihomo` for Linux — Rust daemon, CLI, and GTK4/Libadwaita client.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![CI](https://github.com/Atte149/vpn-split/actions/workflows/ci.yml/badge.svg)](https://github.com/Atte149/vpn-split/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Route selected desktop applications (including Flatpak / AppImage helpers) and domains
through a VPN tunnel (`vpnsplit0` TUN) while keeping everything else — plus RU geosites and
LAN ranges — on your direct connection.

## Features

- **One-command install, upgrade & uninstall** — installs `vpnsplitd`, `vpnctl`, pinned
  `mihomo`, `geoip.dat`/`geosite.dat`, systemd units, cross-distro `vpnsplit` socket group
  (+ `setfacl` for immediate access), and the Flatpak desktop client.
- **Unconfigured-first daemon (`vpnsplitd`) + hot-reload** — starts cleanly without a
  subscription, keeps `/run/vpn-split/control.sock` ready, lets you paste your subscription
  URL or key right inside the UI onboarding card, and applies changes via in-process
  hot-reload (no `systemctl restart`).
- **Broad protocol & format support** — `vless://` (TCP/TLS/REALITY/xhttp/WS/gRPC),
  `hysteria2://` / `hy2://`, `trojan://`, `ss://` (SIP002 & legacy), `vmess://`, raw URI
  lists, base64, and **Clash/Mihomo YAML** subscriptions.
- **Compatible subscription header profiles** — choose **Incy**, **Happ**, or **Custom**
  User-Agent plus optional HWID directly in the UI.
- **GeoData auto-update** — periodic & on-demand atomic updates of `geoip.dat` and
  `geosite.dat` for `ru_direct`.
- **Domain-level Learning v2** — learns failing destination domains from mihomo
  `/connections`, probes candidates before saving to SQLite, protects manual pins, and
  prevents flapping.
- **Server health & failover** — monitors active server health and auto-switches on
  repeated failures with tray notifications.
- **GTK4 / Libadwaita desktop app + SNI tray** — onboarding, manual core reload, ping-all
  & search on Servers, autostart minimized to tray (`--minimized`), JSON rules export/import,
  and sanitized diagnostics copy.
- **CLI (`vpnctl`)** — `status`, `reload`, `why`, `apps`, `domains`, `learned`, `pin`,
  `unpin`, `connect`, `disconnect`, `logs`, `sub fetch|validate|set|clear`,
  `geodata update`, `diagnostics`.

## Screenshots

<div align="center">
<img src="ui/shots/dashboard.png" alt="Dashboard" width="49%"/>
<img src="ui/shots/apps.png" alt="Applications split-tunneling" width="49%"/>
<br/>
<img src="ui/shots/servers.png" alt="Servers and subscription quota" width="49%"/>
<img src="ui/shots/routes.png" alt="Routing policy and leak protection" width="49%"/>
</div>

## Installation

### One-command install (recommended)

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash
```

Upgrade (preserves `/etc/vpn-split/config.toml` and SQLite rules):

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash -s -- --upgrade
```

Uninstall (add `--purge` to also remove `/etc/vpn-split` and `/var/lib/vpn-split`):

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash -s -- --uninstall
```

### Local build install

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split
cargo build --release
sudo ./packaging/install.sh --local
```

For the Flatpak UI from source:

```bash
FORCE_BUILD=1 ./packaging/flatpak/build-flatpak.sh
flatpak install --user dist/vpn-split-ui.flatpak
flatpak run io.github.vpnsplit.VpnSplit
```

## First Run

1. Open **VPN Split** from your app menu (or run `flatpak run io.github.vpnsplit.VpnSplit`).
2. Paste your subscription URL (`https://...`), single proxy URI (`vless://`, `hy2://`,
   `trojan://`, `ss://`, `vmess://`), or Clash YAML right into the onboarding card.
3. Optionally expand **Дополнительно** to set a custom **HWID** or switch the header
   profile (**Incy** / **Happ** / **Custom**).
4. Click **Проверить** to verify server count & quota, then **Подключить**.

Or configure from the CLI:

```bash
vpnctl sub validate "https://provider.example/sub/..." --profile happ
vpnctl sub set "https://provider.example/sub/..." --profile happ
vpnctl status
```

## Configuration

Daemon config lives at `/etc/vpn-split/config.toml` (mode `0600`; template in
[`data/config.toml.example`](data/config.toml.example)):

| Key | Purpose |
|---|---|
| `subscription_url` | provider subscription endpoint (editable from UI/CLI) |
| `subscription_profile` | `incy` / `happ` / `custom` compatible header profile |
| `subscription_user_agent` | custom User-Agent when profile is `custom` |
| `hwid` | optional device ID (defaults to generated UUID in `/var/lib/vpn-split/device_id`) |
| `app_scope` | `include` / `exclude` / `all` |
| `default_route` | `proxy` or `direct` |
| `ru_direct` | bypass RU geosite/geoip rules straight to direct |
| `geodata_auto_update` | auto-update `geoip.dat` & `geosite.dat` |
| `geodata_update_hours` | update interval in hours (default `168`) |
| `learning` | `off` / `normal` / `aggressive` domain auto-learning |
| `ipv6_block` | drop external IPv6 via `nftables` while the tunnel is active |
| `server_failover` | auto-switch on repeated server health failures |

## Architecture

```text
vpn-split/
├── crates/
│   ├── core/          # URI & Clash YAML parser, header profiles, mihomo config, SQLite
│   ├── daemon/        # vpnsplitd: idle/reload supervisor, learning v2, geodata updater, IPC
│   └── cli/           # vpnctl CLI client
├── ui/                # GTK4 / Libadwaita desktop app + StatusNotifierItem tray
├── data/              # config.toml.example, systemd units, NetworkManager dispatcher
├── packaging/         # universal install.sh, Flatpak builder, Containerfile
└── docs/              # architecture, control-api, mihomo-recon
```

## Documentation

- [`docs/architecture.md`](docs/architecture.md) — modules, data flow, learning policy, security
- [`docs/control-api.md`](docs/control-api.md) — Unix control socket protocol
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — `mihomo` API/log/connection behavior

## License

[MIT](LICENSE)
