# VPN Split — GTK client

GTK4 + libadwaita desktop client for `vpnsplitd`. The interface is fully in
Russian; the daemon protocol and log details stay machine-readable.

The crate is a self-contained Cargo workspace (`[workspace]` in `Cargo.toml`),
so the repository root workspace is untouched.

## Status

- Builds and runs on Fedora 44 with GTK 4.22.5 and libadwaita 1.9.4.
- `cargo test` passes.
- The real control-socket backend is the default.
- Screens: Обзор, Приложения, Домены, Обучение, Серверы, Маршруты, Журнал,
  Настройки.
- All `DaemonClient` methods are wired to `vpnsplitd` commands.
- The daemon client runs socket I/O on a worker thread; the GTK main loop
  never blocks on a starting service.
- Opening the UI starts `vpn-split.service` through socket activation. A
  fallback button calls `systemctl start` if the socket unit is missing.
- App selection uses the numpad++ pattern: searchable `.desktop` catalog with
  icons, localized names and System/User/Flatpak badges.
- Domains contains only manually pinned rules; Learning contains learned
  domains with route, error, switch count, freeze state and history.
- Server selection writes the `manual` group and switches the `proxy` group to it.
- Tray: StatusNotifierItem via `ksni` (no GTK3/libappindicator). Closing the
  window hides the client; the VPN daemon keeps running. The tray menu has
  Open, VPN on/off, top-5 servers + auto and "Выход из клиента". New daemon
  notices (forced server failover) are shown as desktop notifications.
- On GNOME the AppIndicator extension is required; it is already active on
  this host. If it is missing, the window closes normally instead of hiding.

## Build

On a Fedora host without GTK development headers, build in a container:

```sh
podman run --rm --security-opt label=disable \
  -v "$PWD":/work -w /work \
  registry.fedoraproject.org/fedora-toolbox:44 \
  bash -lc '
    dnf install -y --setopt=install_weak_deps=False --exclude=openh264\* \
      gtk4-devel libadwaita-devel cargo rustc gcc pkgconf-pkg-config
    cargo build --release
  '
```

The binary is `target/release/vpn-split-ui`.

## Run

```sh
./target/release/vpn-split-ui
```

Environment variables:

| Variable | Meaning |
| --- | --- |
| `VPNSPLIT_CLIENT=unix` | Default. Use the real control socket. |
| `VPNSPLIT_CLIENT=mock` | In-memory data, every action succeeds. Useful for UI work without the daemon. |
| `VPNSPLIT_MOCK=fail` | Make every mock call fail, to inspect error pages. |
| `VPNSPLIT_SOCKET=/path` | Override the control socket (default `/run/vpn-split/control.sock`). |
| `VPNSPLIT_API_SECRET=...` | Sent as `auth` on each request; the daemon does not validate it yet. |

## Install for the current user

```sh
./install-ui.sh
```

The script installs:

- `~/.local/bin/vpn-split-ui`
- `~/.local/share/applications/io.github.vpnsplit.UiPrototype.desktop`
- `~/.local/share/icons/hicolor/scalable/apps/io.github.vpnsplit.UiPrototype.svg`

## Headless smoke test

```sh
Xvfb :99 -screen 0 1400x900x24 &
DISPLAY=:99 GDK_BACKEND=x11 GSK_RENDERER=cairo GSETTINGS_BACKEND=memory \
  GTK_A11Y=none dbus-run-session -- ./target/release/vpn-split-ui &
DISPLAY=:99 import -window root shot.png
```

## Screens

| Screen | What it does |
| --- | --- |
| Обзор | Live connection state, selected server, traffic totals/rates, latency, uptime, IPv6 and fail-open state, tunnel switch; service-start fallback. |
| Приложения | Include list, enable/disable, remove. Searchable `.desktop` chooser with icons and System/User/Flatpak badges; running-process fallback for helpers. |
| Домены | Только закреплённые вручную правила. Route dropdown, удаление возвращает домен обучению, одиночное и пакетное добавление списком/из файла. |
| Обучение | Learned domains, current route, last error, switches/24h, frozen state, recent decisions and per-domain history; pin/delete/reset all. |
| Серверы | Subscription quota, server list, latency, переключатель «Автовыбор / Вручную», server selection, manual refresh. Россия исключена из автовыбора, но остаётся в ручном списке. |
| Маршруты | Preset, RU-direct, learning mode, default route, IPv6 blocking. Changes are written to `/etc/vpn-split/config.toml` and the service restarts. |
| Журнал | Recent mihomo log tail with level/kind filters. Technical messages remain in the original language. |
| Настройки | Refresh interval, DNS endpoints, IPv6, read-only daemon paths, masked API state. Saving restarts the service. |
| Трей | StatusNotifierItem: статус, подключение/отключение, топ-5 серверов и автовыбор, открыть окно, выход из клиента. |

Fail-open is intentionally always on: when the tunnel dies, traffic is not
blocked. The switch is shown as a disabled, active row so the behaviour is
explicit.
