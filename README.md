<div align="center">

**English** | [Русский](README.ru.md)

<br/>

# vpn-split

**System-level split tunneling on `mihomo` for Linux — Rust daemon, CLI, and GTK4/Libadwaita client.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Route selected desktop applications (including Flatpak / AppImage helpers) and domains
through a VPN tunnel (`vpnsplit0` TUN) while keeping everything else — plus RU geosites and
LAN ranges — on your direct connection.

## Features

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

## Screenshots

<div align="center">
<img src="ui-prototype/shots/dashboard.png" alt="Dashboard" width="49%"/>
<img src="ui-prototype/shots/apps.png" alt="Applications split-tunneling" width="49%"/>
<br/>
<img src="ui-prototype/shots/servers.png" alt="Servers and subscription quota" width="49%"/>
<img src="ui-prototype/shots/routes.png" alt="Routing policy and leak protection" width="49%"/>
</div>

## Installation

### 1. Requirements

- Linux with `systemd`.
- A `mihomo` binary (path passed to the installer).
- Optional `geoip.dat` / `geosite.dat` in `data/geodata/`.
- For the UI: Flatpak (recommended) or GTK4 build dependencies for a native build.

### 2. Install the daemon

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split

sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh
sudoedit /etc/vpn-split/config.toml
```

Set your subscription URL in `/etc/vpn-split/config.toml`:

```toml
subscription_url = "https://provider.example/sub/..."
# hwid = "..."          # optional, if the provider binds by device
```

Start the daemon and check that it is alive:

```bash
sudo systemctl enable --now vpn-split.service
vpnctl status
```

`install.sh` installs `vpnsplitd`, `vpnctl`, the systemd units and enables
`vpn-split.socket` (on-demand start on the first UI or `vpnctl` call).
`vpn-split.service` is only needed if you want the tunnel to start at boot.

### 3. Install the UI

**Flatpak (recommended):**

```bash
# download the latest vpn-split-ui-<version>.flatpak from GitHub Releases
flatpak install --user vpn-split-ui-<version>.flatpak
flatpak run io.github.vpnsplit.UiPrototype
```

The Flatpak is **only the GUI**. The daemon must be installed on the host (step 2);
the UI talks to it through `/run/vpn-split/control.sock`.

**Native build:**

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

### 4. First run

Open **vpn-split** from the app menu. The **Dashboard** should show the daemon state.
If it says the control socket is not responding, check:

```bash
systemctl status vpn-split.socket
vpnctl status
```

## How to use

1. **Servers** — press **Refresh subscription**. The daemon fetches the subscription and
   shows the available servers, traffic quota and expiry date. Pick a server.
2. **Applications** — add the applications whose traffic should go through the tunnel
   (Flatpak, system and user `.desktop` entries are supported). Everything else stays direct.
3. **Domains** — add domains that must use the tunnel; **Routes** shows the routing policy
   and leak protection.
4. **Dashboard** — toggle **Tunnel** and watch the active server, latency, traffic and uptime.
5. **Learning** — automatic domain learning; **Logs** — daemon events;
   **Settings** — mode, IPv6 blocking and server failover.

### Subscription

- The subscription URL is stored only in `/etc/vpn-split/config.toml`; the UI never displays it.
- After changing `subscription_url`, restart the daemon:

  ```bash
  sudo systemctl restart vpn-split.service
  ```

- Quota and expiry are read from the provider's `subscription-userinfo` header.
- If your provider binds the subscription to a device, set `hwid` in the same config.

## Configuration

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

## Architecture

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

## Documentation

- [`docs/architecture.md`](docs/architecture.md) — modules, data flow, learning policy, security
- [`docs/control-api.md`](docs/control-api.md) — Unix control socket protocol
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — `mihomo` API/log/connection behavior
- [`ui-prototype/docs/ui-prototype.md`](ui-prototype/docs/ui-prototype.md) — desktop UI contract & screens

## License

[MIT](LICENSE)
