<div align="center">

[English](README.md) | **Русский**

<br/>

# vpn-split

**Системное раздельное туннелирование на `mihomo` для Linux — Rust-демон, CLI и GTK4/Libadwaita клиент.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![CI](https://github.com/Atte149/vpn-split/actions/workflows/ci.yml/badge.svg)](https://github.com/Atte149/vpn-split/actions/workflows/ci.yml)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Направляет выбранные десктоп-приложения (включая Flatpak и AppImage) и домены через
VPN-туннель (`vpnsplit0` TUN), оставляя остальной трафик — плюс RU-домены и LAN — напрямую.

## Возможности

- **Установка, обновление и удаление одной командой** — ставит `vpnsplitd`, `vpnctl`,
  проверенную версию `mihomo`, `geoip.dat`/`geosite.dat`, systemd-юниты, кросс-дистрибутивную
  группу `vpnsplit` (+ `setfacl` для работы без перелогина) и Flatpak UI.
- **Работа без подписки (`unconfigured`) + hot-reload** — демон запускается сразу,
  держит `/run/vpn-split/control.sock` открытым, а подписка или ключ вставляются прямо
  в UI с мгновенным hot-reload ядра `mihomo` (без `systemctl restart`).
- **Протоколы и форматы** — `vless://` (TCP/TLS/REALITY/xhttp/WS/gRPC), `hysteria2://` /
  `hy2://`, `trojan://`, `ss://` (SIP002 и legacy), `vmess://`, списки ключей, base64 и
  **Clash/Mihomo YAML**.
- **Совместимые заголовки Incy / Happ / Custom** + управление HWID прямо в UI.
- **Автообновление GeoData** — фоновое и ручное атомарное обновление `geoip.dat` и
  `geosite.dat` для правила `ru_direct`.
- **Обучение v2 по доменам** — учится по сбоям доменов из `/connections`, проверяет
  маршрут пробой перед записью в SQLite, не перезаписывает ручные правила.
- **Автопереключение (failover)** — следит за активным сервером и при сбоях переключается
  на лучший живой с уведомлением в трее.
- **GTK4 / Libadwaita клиент + трей** — экран первого запуска, кнопка «Перезагрузить ядро»,
  «Пинг всех» и поиск серверов, автозапуск в трей (`--minimized`), экспорт/импорт правил
  в JSON и копирование обезличенной диагностики.
- **CLI (`vpnctl`)** — `status`, `reload`, `why`, `apps`, `domains`, `learned`, `pin`,
  `unpin`, `connect`, `disconnect`, `logs`, `sub fetch|validate|set|clear`,
  `geodata update`, `diagnostics`.

## Скриншоты

<div align="center">
<img src="ui/shots/dashboard.png" alt="Обзор" width="49%"/>
<img src="ui/shots/apps.png" alt="Приложения" width="49%"/>
<br/>
<img src="ui/shots/servers.png" alt="Серверы и квота" width="49%"/>
<img src="ui/shots/routes.png" alt="Маршруты и защита от утечек" width="49%"/>
</div>

## Установка

### Одной командой (рекомендуется)

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash
```

Обновление (сохраняет `/etc/vpn-split/config.toml` и базу правил):

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash -s -- --upgrade
```

Удаление (с `--purge` также удаляет `/etc/vpn-split` и `/var/lib/vpn-split`):

```bash
curl -fsSL https://raw.githubusercontent.com/Atte149/vpn-split/main/packaging/install.sh | sudo bash -s -- --uninstall
```

### Из исходников

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split
cargo build --release
sudo ./packaging/install.sh --local
```

Сборка Flatpak UI:

```bash
FORCE_BUILD=1 ./packaging/flatpak/build-flatpak.sh
flatpak install --user dist/vpn-split-ui.flatpak
flatpak run io.github.vpnsplit.VpnSplit
```

## Первый запуск

1. Откройте **VPN Split** из меню приложений.
2. Вставьте ссылку на подписку (`https://...`), одиночный ключ (`vless://`, `hy2://`,
   `trojan://`, `ss://`, `vmess://`) или Clash YAML в карточку приветствия.
3. При необходимости раскройте **Дополнительно**, чтобы указать **HWID** или выбрать
   профиль заголовков (**Incy** / **Happ** / **Custom**).
4. Нажмите **Проверить**, чтобы увидеть число серверов и квоту, затем **Подключить**.

То же самое через CLI:

```bash
vpnctl sub validate "https://provider.example/sub/..." --profile happ
vpnctl sub set "https://provider.example/sub/..." --profile happ
vpnctl reload
vpnctl status
```

## Конфигурация

Шаблон лежит в [`data/config.toml.example`](data/config.toml.example) (ставится в
`/etc/vpn-split/config.toml`, права `0600`):

| Ключ | Назначение |
|---|---|
| `subscription_url` | ссылка на подписку (редактируется из UI/CLI) |
| `subscription_profile` | профиль заголовков: `incy` / `happ` / `custom` |
| `subscription_user_agent` | свой User-Agent (для `custom`) |
| `hwid` | опциональный HWID (иначе генерируется UUID в `/var/lib/vpn-split/device_id`) |
| `app_scope` | `include` / `exclude` / `all` |
| `default_route` | `proxy` или `direct` |
| `ru_direct` | отправлять RU geosite/geoip напрямую |
| `geodata_auto_update` | автообновление `geoip.dat` и `geosite.dat` |
| `geodata_update_hours` | интервал обновления в часах (по умолчанию `168`) |
| `learning` | `off` / `normal` / `aggressive` |
| `ipv6_block` | блокировка внешнего IPv6 через `nftables` |
| `server_failover` | автопереключение при сбоях активного сервера |

## Архитектура

```text
vpn-split/
├── crates/
│   ├── core/          # парсер URI и Clash YAML, профили заголовков, конфиг mihomo, SQLite
│   ├── daemon/        # vpnsplitd: idle/reload supervisor, learning v2, geodata updater, IPC
│   └── cli/           # CLI-клиент vpnctl
├── ui/                # GTK4 / Libadwaita клиент + трей StatusNotifierItem
├── data/              # config.toml.example, systemd-юниты, NetworkManager dispatcher
├── packaging/         # универсальный install.sh, сборщик Flatpak, Containerfile
└── docs/              # architecture, control-api, mihomo-recon
```

## Документация

- [`docs/architecture.md`](docs/architecture.md) — модули, поток данных, обучение, безопасность
- [`docs/control-api.md`](docs/control-api.md) — протокол управляющего Unix-сокета
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — особенности API/логов `mihomo`

## Лицензия

[MIT](LICENSE)
