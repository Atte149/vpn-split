# Контракт клиента и управляющего сокета

Клиент общается с `vpnsplitd` только через трейт `DaemonClient`
(`src/client.rs`). `UnixSocketDaemonClient` — реальный транспорт,
`MockDaemonClient` — необязательный режим для разработки без демона.

## Транспорт

- Unix stream socket, по умолчанию `/run/vpn-split/control.sock`, владелец
  `root:wheel`, режим `0660`.
- JSON по одной строке: запрос — строка, ответ — строка.
- Демон поддерживает несколько запросов в одном соединении; клиент открывает
  отдельное соединение на вызов, чтобы проще обрабатывать таймауты.
- Успех: `{"ok":true,"data":{...}}`
- Ошибка: `{"ok":false,"error":"..."}`
- `VPNSPLIT_API_SECRET` добавляет поле `"auth"` в запрос. Демон пока его не
  проверяет.

## Команды демона

| Команда | Ответ `data` |
| --- | --- |
| `status` | `{configs, version, apps, destinations, servers}` |
| `ui_status` | состояние подключения, режим, сервер, задержка, трафик, uptime, IPv6/fail-open |
| `why {key}` | `{rule, policy}` |
| `apps_list` | `{apps: [AppRule]}` |
| `apps_add {id,name,process_names,process_path_regex}` | `{app: AppRule}` |
| `apps_update {id,enabled}` | `{id,enabled}` |
| `apps_delete {id}` | `{deleted: id}` |
| `processes_list` | `{processes: [{pid,name,exe,flatpak_id,already_added}]}`; только процессы вызывающего UID, без системного шума |
| `domains_list` | `{domains: [LearnedRule]}` — домены и IP |
| `domains_add {key,route,pinned?}` | `{rule: LearnedRule}` |
| `domains_add_many {keys,route,pinned?}` | `{added, skipped, failed}`; один refresh провайдера |
| `domains_delete {key}` | `{deleted: key}` |
| `learned_list` | `{learned: [{..., frozen, frozen_until, switches_24h}]}` |
| `learned_reset {key}` | `{reset: key}` |
| `learned_reset_all` | `{removed}`; manual-правила остаются |
| `learned_history {key?,limit?}` | `{events: [{key,route,outcome,error_class,destination,process,ts}]}` |
| `notifications {after?}` | `{last_id, notices}`; трей опрашивает новые уведомления о смене сервера |
| `servers_list` | `{servers: [{id,display_name,uri,runtime,selected}]}` |
| `server_select {group,name}` | `{group,selected}`; `manual`/`auto` дополнительно переключает группу `proxy` |
| `refresh_subscription` | `{accepted:true}` |
| `subscription_info` | `{used_bytes,total_bytes,expire_at,updated_at,url_masked,server_count}` |
| `routing_get` | `{preset,app_scope,default_route,ru_direct,learning,ipv6_blocked,fail_open}` |
| `routing_set {preset?,app_scope?,default_route?,ru_direct?,learning?,ipv6_block?}` | `{restarting:true}`; пишет `/etc/vpn-split/config.toml` и перезапускает службу |
| `set_mode {mode}` | `{mode}`; `rule` или `direct` |
| `connect` / `disconnect` | то же, что `set_mode` |
| `pin {key,route}` | `{rule: LearnedRule}`; всегда закрепляет |
| `unpin {key}` | `{deleted: key}` |
| `logs_tail {lines?}` | `{logs: [{at,level,kind,message,detail}]}` |
| `settings_get` | `{subscription_url_masked,refresh_hours,direct_dns,proxy_dns,ipv6_blocked,fail_open,api_secret_set,core_path,socket_path,config_path}` |
| `settings_set {subscription_url?,refresh_hours?,direct_dns?,proxy_dns?,ipv6_block?}` | `{restarting:true}` |
| `stop` | `{stopping:true}` |

`AppRule`: `id`, `display_name`, `process_names`, `process_path_regex`,
`enabled`.

`LearnedRule`: `key`, `kind` (`domain`/`ip`), `route`
(`direct`/`proxy`/`block`), `source`
(`manual`/`learned`/`geosite`/`default`), `pinned`, `confidence`,
`last_error`, `last_error_at`, `updated_at`.

## Соответствие методам клиента

| Метод `DaemonClient` | Экран | Команда |
| --- | --- | --- |
| `status` | Обзор | `ui_status` |
| `list_apps` / `add_app` / `set_app_enabled` / `remove_app` | Приложения | `apps_list` / `apps_add` / `apps_update` / `apps_delete` |
| `list_processes` | Приложения | `processes_list` |
| `list_domains` / `add_domain` / `remove_domain` | Домены | `domains_list` / `domains_add` / `domains_delete` |
| `add_domains` | Домены | `domains_add_many` |
| `list_learned` / `learned_history` / `reset_all_learned` | Обучение | `learned_list` / `learned_history` / `learned_reset_all` |
| `pin` / `remove_domain` (learned) | Обучение | `pin` / `learned_reset` |
| `list_servers` / `select_server` / `set_server_group` | Серверы | `servers_list` / `server_select` |
| `subscription` / `refresh_subscription` | Серверы | `subscription_info` / `refresh_subscription` |
| `routing` / `update_routing` | Маршруты | `routing_get` / `routing_set` |
| `logs` | Журнал | `logs_tail` |
| `settings` / `save_settings` | Настройки | `settings_get` / `settings_set` |
| `connect` / `disconnect` | Обзор | `set_mode` |

## Трей

`src/tray.rs` использует `ksni` (StatusNotifierItem/KStatusNotifierItem) и
блокирующий API в отдельном потоке. Меню: открыть окно, статус, включить или
отключить VPN, автовыбор и топ-5 серверов по задержке, выход из клиента.
Опрос `ui_status`/`servers_list` идёт раз в 2/6 секунд и не запускает
остановленный сервис: перед подключением к сокету проверяется
`systemctl is-active vpn-split.service`.

Закрытие окна скрывает клиент и оставляет процесс для трея. Если
StatusNotifierWatcher недоступен, окно закрывается обычным образом.

## Ограничения

- `call()` выполняется в фоновом worker-потоке; GTK main loop не блокируется
  даже при старте сервиса или недоступном демоне (таймаут 20 с).
- При открытии UI первый запрос к control-сокету запускает
  `vpn-split.service` через systemd socket activation.
- `routing_set` и `settings_set` перезапускают службу. Клиент показывает
  уведомление и перезагружает экран через 5 секунд.
- `auto-redirect` остаётся выключенным из-за конфликта nftables с firewalld.
- Блокировка направлений (`route=block`) в интерфейсе не предлагается: в
  текущем генераторе конфигурации для неё нет провайдера.
