<div align="center">

**Русский** | [English](README.md)

<br/>

# vpn-split

**Системное раздельное туннелирование на `mihomo` для Linux — Rust-демон, CLI и клиент на GTK4/Libadwaita.**

[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/Rust-Workspace-DEA584.svg)](https://www.rust-lang.org/)
[![GTK4](https://img.shields.io/badge/GTK4-Libadwaita-4A86CF.svg)](https://gtk.org/)
[![mihomo](https://img.shields.io/badge/core-mihomo%20TUN-2B7A78.svg)](https://wiki.metacubex.one/)

</div>

Направляет выбранные приложения (включая Flatpak и AppImage) и домены через VPN-туннель
(`vpnsplit0` TUN), оставляя всё остальное — вместе с RU-геосайтами и LAN-диапазонами —
на прямом подключении.

## Возможности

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

## Скриншоты

<div align="center">
<img src="ui-prototype/shots/dashboard.png" alt="Обзор" width="49%"/>
<img src="ui-prototype/shots/apps.png" alt="Приложения" width="49%"/>
<br/>
<img src="ui-prototype/shots/servers.png" alt="Серверы и квота" width="49%"/>
<img src="ui-prototype/shots/routes.png" alt="Маршруты и защита от утечек" width="49%"/>
</div>

## Установка

### 1. Что нужно

- Linux с `systemd`.
- Бинарник `mihomo` (путь передаётся установщику).
- Опционально `geoip.dat` / `geosite.dat` в `data/geodata/`.
- Для клиента: Flatpak (рекомендуется) или зависимости сборки GTK4 для нативной сборки.

### 2. Установка демона

```bash
git clone https://github.com/Atte149/vpn-split.git
cd vpn-split

sudo MIHOMO_BIN=/path/to/mihomo ./packaging/install.sh
sudoedit /etc/vpn-split/config.toml
```

Впишите URL подписки в `/etc/vpn-split/config.toml`:

```toml
subscription_url = "https://provider.example/sub/..."
# hwid = "..."          # опционально, если провайдер привязывает подписку к устройству
```

Запустите демон и проверьте, что он жив:

```bash
sudo systemctl enable --now vpn-split.service
vpnctl status
```

`install.sh` ставит `vpnsplitd`, `vpnctl`, systemd-юниты и включает
`vpn-split.socket` (запуск по требованию при первом обращении UI или `vpnctl`).
`vpn-split.service` нужен только для автозапуска туннеля при старте системы.

### 3. Установка клиента

**Flatpak (рекомендуется):**

```bash
# скачайте свежий vpn-split-ui-<version>.flatpak из GitHub Releases
flatpak install --user vpn-split-ui-<version>.flatpak
flatpak run io.github.vpnsplit.UiPrototype
```

Flatpak — это **только GUI**. Демон должен быть установлен на хосте (шаг 2);
клиент общается с ним через `/run/vpn-split/control.sock`.

**Нативная сборка:**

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

### 4. Первый запуск

Откройте **vpn-split** из меню приложений. На экране **Обзор** должно быть видно состояние
демона. Если написано, что управляющий сокет не отвечает, проверьте:

```bash
systemctl status vpn-split.socket
vpnctl status
```

## Как пользоваться

1. **Серверы** — нажмите **Обновить подписку**. Демон скачает подписку и покажет доступные
   серверы, израсходованный трафик и срок действия. Выберите сервер.
2. **Приложения** — добавьте приложения, чей трафик должен идти через туннель
   (поддерживаются Flatpak, системные и пользовательские `.desktop`). Остальное останется
   напрямую.
3. **Домены** — добавьте домены, которые должны идти через туннель; **Маршруты** показывают
   политику маршрутизации и защиту от утечек.
4. **Обзор** — включите **Туннель** и смотрите активный сервер, задержку, трафик и uptime.
5. **Обучение** — автообучение доменов; **Журнал** — события демона;
   **Настройки** — режим, блокировка IPv6 и failover серверов.

### Подписка

- URL подписки хранится только в `/etc/vpn-split/config.toml`; интерфейс его не показывает.
- После изменения `subscription_url` перезапустите демон:

  ```bash
  sudo systemctl restart vpn-split.service
  ```

- Квота и срок действия берутся из заголовка `subscription-userinfo`, который отдаёт провайдер.
- Если провайдер привязывает подписку к устройству, задайте `hwid` в том же конфиге.

## Конфигурация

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

## Архитектура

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

## Документация

- [`docs/architecture.md`](docs/architecture.md) — модули, потоки данных, политика обучения, безопасность
- [`docs/control-api.md`](docs/control-api.md) — протокол управляющего Unix-сокета
- [`docs/mihomo-recon.md`](docs/mihomo-recon.md) — форматы API/логов/соединений `mihomo`
- [`ui-prototype/docs/ui-prototype.md`](ui-prototype/docs/ui-prototype.md) — контракт и экраны клиента

## Лицензия

[MIT](LICENSE)
