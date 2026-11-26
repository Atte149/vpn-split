<div align="center">

**English** | [Русский](README.ru.md)

<br/>

# vpn-split

**System-level split tunneling on `mihomo` for Linux — Rust daemon, CLI, and GTK4/Libadwaita client.**

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Route selected desktop applications (including Flatpak / AppImage helpers) and domains
through a VPN tunnel (`vpnsplit0` TUN) while keeping everything else — plus RU geosites and
LAN ranges — on your direct connection.

## ✨ Features

- **System daemon (`vpnsplitd`) + socket activation** — starts on demand via
  `vpn-split.socket` when you open the UI or run `vpnctl`; supervises `mihomo`, refreshes
  subscriptions (`vless://` TCP/TLS/REALITY/xhttp, `hysteria2://`), and hot-reloads
  rule providers via the mihomo API without restarting the tunnel.
- **Domain-level Learning v2** — learns failing destination domains (never raw IPs) from
  mihomo `/connections`, probes candidate routes before persisting them to SQLite, protects
  manual pins from being overwritten, and prevents route flapping.
- **Server health & failover** — monitors the active server every 12 s and switches to the
  fastest healthy server from the automatic group on repeated failures, emitting a desktop
  tray notification.
- **GTK4 / Libadwaita desktop app + SNI tray** — Russian UI covering Dashboard,
  Applications (searchable `.desktop` catalog with Flatpak/System/User badges), Domains,
  Learning history, Servers (subscription quota & latency), Routes, Logs, and Settings.
- **CLI (`vpnctl`)** — `status`, `why`, `apps`, `domains`, `learned`, `pin`, `unpin`,
  `connect`, `disconnect`, `logs`, `sub fetch`.
- **Safety invariants** — management/LAN ranges bypass the tunnel, IPv6 queries/traffic are
  dropped while the tunnel runs, and configured direct-AI/DoH endpoints (`#DIRECT`) bypass
  proxy rules.

## 📸 Screenshots

<div align="center">
<img src="ui-prototype/shots/dashboard.png" alt="Dashboard" width="49%"/>
<img src="ui-prototype/shots/apps.png" alt="Applications split-tunneling" width="49%"/>
<br/>
<img src="ui-prototype/shots/servers.png" alt="Servers and subscription quota" width="49%"/>
<img src="ui-prototype/shots/routes.png" alt="Routing policy and leak protection" width="49%"/>
</div>

## 🚀 Quickstart

### Build & Test Backend

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split

cargo test --workspace
cargo build --release -p vpnsplit-daemon
cargo build --release
```

Generate and validate a sample `mihomo` config:

```bash
cargo run -p vpnsplit-core --example gen_config /tmp/vpnsplit-gen
mihomo -t -d /tmp/vpnsplit-gen -f /tmp/vpnsplit-gen/config.yaml
```

### Install Daemon & Systemd Socket

Requires a `mihomo` binary and optional `geoip.dat` / `geosite.dat` in `data/geodata/`:

```bash
sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh
sudoedit /etc/vpn-split/config.toml   # set subscription_url (and optional hwid)
```

`install.sh` enables `vpn-split.socket` (on-demand start on first `vpnctl` or UI connection).
To start the tunnel automatically at boot:

```bash
sudo systemctl enable vpn-split.service
```

### Build & Install GTK4 UI

```bash
podman build -t vpn-split-ui-builder:latest -f ui-prototype/Containerfile.dev .
podman run --rm --security-opt label=disable \
  -v "$PWD/ui-prototype":/work \
  -v "$HOME/.cargo":/cargo -v "$HOME/.rustup":/rustup \
  -e CARGO_HOME=/cargo -e RUSTUP_HOME=/rustup \
  -e PATH=/cargo/bin:/usr/local/bin:/usr/bin:/bin \
  -w /work vpn-split-ui-builder:latest cargo build --release
cd ui-prototype && ./install-ui.sh
```

## ⚙️ Configuration

Daemon config template lives in [`data/config.toml.example`](data/config.toml.example)
(installed to `/etc/vpn-split/config.toml`, mode `0600`):

| Key | Purpose |
|---|---|
| `subscription_url` | provider subscription endpoint (secret) |
| `app_scope` | `include` / `exclude` / `all` |
| `default_route` | `proxy` or `direct` |
| `ru_direct` | bypass RU geosite rules straight to direct |
| `learning` | `off` / `normal` / `aggressive` domain auto-learning |
| `ipv6_block` | drop external IPv6 while the tunnel is active |
| `server_failover` | auto-switch on repeated server health failures |

## 🏗 Architecture

```text
vpn-split/
├── crates/
│   ├── core/          # subscription parser, mihomo config generator, rules, SQLite models
│   ├── daemon/        # vpnsplitd: mihomo supervisor, learning v2, health failover, Unix socket
│   └── cli/           # vpnctl CLI client
├── ui-prototype/      # GTK4 / Libadwaita desktop app + StatusNotifierItem tray
├── data/              # config.toml.example, systemd units, NetworkManager dispatcher
├── packaging/         # install.sh, Containerfile
└── docs/              # architecture, control-api, mihomo-recon
```

## 📚 Documentation

- [`docs/architecture.md`](docs/architecture.md) — modules, data flow, learning policy, security
- [`docs/control-api.md`](docs/control-api.md) — Unix control socket protocol
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — `mihomo` API/log/connection behavior
- [`ui-prototype/docs/ui-prototype.md`](ui-prototype/docs/ui-prototype.md) — desktop UI contract & screens

## 🗺 Status & Roadmap

- **Done:** Rust daemon (`vpnsplitd`), `vpnctl` CLI, socket activation, Learning v2 + SQLite
  persistence, manual server failover, GTK4/Libadwaita UI + tray, 67 tests (backend + UI).
- **Planned:** optional fail-closed kill switch, peer-credential authorization on the
  control socket, clean DoH bootstrap when `mihomo` is not yet running.

## 📄 License

[GPL-3.0-or-later](LICENSE)
