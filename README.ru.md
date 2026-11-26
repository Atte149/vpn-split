<div align="center">

[English](README.md) | **Русский**

<br/>

# vpn-split

**Системное раздельное туннелирование (split tunneling) на `mihomo` для Linux — Rust-демон, CLI и клиент на GTK4/Libadwaita.**

[![License: GPL-3.0-or-later](https://img.shields.io/badge/license-GPL--3.0--or--later-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Направляет выбранные приложения (включая Flatpak и AppImage) и домены через VPN-туннель
(`vpnsplit0` TUN), оставляя всё остальное — а также локальные сети и RU-геосайты — напрямую.

## ✨ Возможности

- **Системный демон (`vpnsplitd`) + socket activation** — поднимается по требованию через
  `vpn-split.socket` при запуске GUI или `vpnctl`; управляет процессом `mihomo`, обновляет
  подписки (`vless://` TCP/TLS/REALITY/xhttp, `hysteria2://`) и горячо перезагружает
  rule-providers без обрыва туннеля.
- **Самообучение доменов (Learning v2)** — учит только домены (никогда голые IP) через
  mihomo `/connections`, проверяет маршрут пробником до сохранения в SQLite, не
  перезаписывает ручные правила и защищает от флаппинга.
- **Мониторинг и failover серверов** — каждые 12 с проверяет выбранный вручную сервер и
  при серии отказов переключается на самый быстрый живой узел с уведомлением в трее.
- **Клиент GTK4 / Libadwaita + трей (SNI)** — интерфейс на русском: Обзор, Приложения
  (поиск по `.desktop` со значками Flatpak/System/User), Домены, Обучение, Серверы,
  Маршруты, Журнал и Настройки.
- **CLI (`vpnctl`)** — `status`, `why`, `apps`, `domains`, `learned`, `pin`, `unpin`,
  `connect`, `disconnect`, `logs`, `sub fetch`.
- **Инварианты безопасности** — LAN-диапазоны идут напрямую, IPv6 блокируется на время
  работы туннеля, а заданные direct-эндпоинты (`#DIRECT` DoH) работают в обход прокси.

## 📸 Скриншоты

<div align="center">
<img src="ui-prototype/shots/dashboard.png" alt="Обзор" width="49%"/>
<img src="ui-prototype/shots/apps.png" alt="Приложения" width="49%"/>
<br/>
<img src="ui-prototype/shots/servers.png" alt="Серверы и квота" width="49%"/>
<img src="ui-prototype/shots/routes.png" alt="Маршруты и защита от утечек" width="49%"/>
</div>

## 🚀 Быстрый старт

### Сборка и тесты бэкенда

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split

cargo test --workspace
cargo build --release -p vpnsplit-daemon
cargo build --release
```

Проверка генератора конфига `mihomo`:

```bash
cargo run -p vpnsplit-core --example gen_config /tmp/vpnsplit-gen
mihomo -t -d /tmp/vpnsplit-gen -f /tmp/vpnsplit-gen/config.yaml
```

### Установка демона и systemd-сокета

Потребуются бинарник `mihomo` и (опционально) `geoip.dat` / `geosite.dat` в `data/geodata/`:

```bash
sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh
sudoedit /etc/vpn-split/config.toml   # впишите subscription_url (и при необходимости hwid)
```

Скрипт включает `vpn-split.socket` (запуск демона при первом обращении UI или `vpnctl`).
Если нужен автозапуск туннеля при старте системы:

```bash
sudo systemctl enable vpn-split.service
```

### Сборка и установка GTK4-клиента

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

## ⚙️ Конфигурация

Шаблон конфига — [`data/config.toml.example`](data/config.toml.example)
(ставится в `/etc/vpn-split/config.toml`, права `0600`):

| Параметр | Назначение |
|---|---|
| `subscription_url` | URL подписки провайдера (секрет) |
| `app_scope` | `include` / `exclude` / `all` |
| `default_route` | `proxy` или `direct` |
| `ru_direct` | пускать RU-геосайты напрямую |
| `learning` | `off` / `normal` / `aggressive` (автообучение доменов) |
| `ipv6_block` | блокировать внешний IPv6 при активном туннеле |
| `server_failover` | автопереключение сервера при отказах |

## 🏗 Архитектура

```text
vpn-split/
├── crates/
│   ├── core/          # парсер подписки, генератор конфига mihomo, правила, модели SQLite
│   ├── daemon/        # vpnsplitd: супервизор mihomo, Learning v2, health failover, сокет
│   └── cli/           # CLI-клиент vpnctl
├── ui-prototype/      # GTK4 / Libadwaita клиент + трей StatusNotifierItem
├── data/              # config.toml.example, systemd-юниты, NetworkManager dispatcher
├── packaging/         # install.sh, Containerfile
└── docs/              # architecture, control-api, mihomo-recon
```

## 📚 Документация

- [`docs/architecture.md`](docs/architecture.md) — модули, потоки данных, политика обучения, безопасность
- [`docs/control-api.md`](docs/control-api.md) — протокол управляющего Unix-сокета
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — форматы API/логов/соединений `mihomo`
- [`ui-prototype/docs/ui-prototype.md`](ui-prototype/docs/ui-prototype.md) — контракт и экраны клиента

## 🗺 Статус и планы

- **Готово:** демон `vpnsplitd`, CLI `vpnctl`, socket activation, Learning v2 + SQLite,
  failover серверов, GTK4/Libadwaita интерфейс + трей, 67 тестов (бэкенд + UI).
- **Дальше:** опциональный fail-closed kill switch, проверка прав процесса на управляющем
  сокете, загрузка подписки через чистый DoH до старта `mihomo`.

## 📄 Лицензия

[GPL-3.0-or-later](LICENSE)
