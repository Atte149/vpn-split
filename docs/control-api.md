# Control API

Unix socket: `/run/vpn-split/control.sock` (`root:vpnsplit`, mode `0660`, fallback to `wheel`/`sudo`).
Protocol: one JSON object per line, one JSON response per line.

```json
{ "ok": true, "data": { ... } }
{ "ok": false, "error": "..." }
```

## Commands

| Command | Arguments | Result |
|---|---|---|
| `status` | — | `configs`, `version`, counts (`apps`, `destinations`, `servers`) |
| `ui_status` | — | `connection` (incl. `unconfigured`), `configured`, `nft_available`, preset, server, latency, traffic, uptime, IPv6 |
| `reload` | — | rebuild config + providers, validate, hot-restart `mihomo`, close stale connections |
| `why` | `key` | destination rule + learning state |
| `apps_list` | — | include-list apps |
| `apps_add` | `id`, `name`, `process_names[]`, `process_path_regex[]` | upsert app, hot-update `apps` provider, close stale connections |
| `apps_update` | `id`, `enabled` | enable/disable app, hot-update provider, close stale connections |
| `apps_delete` | `id` | remove app, hot-update provider, close stale connections |
| `processes_list` | — | processes of the caller UID with `flatpak_id`, `helper` and `already_added`; GUI-oriented path filter |
| `domains_list` | — | all manual + learned destinations (domains and IPs) |
| `domains_add` | `key`, `route` (`direct`/`proxy`), `pinned?` | manual rule, hot update |
| `domains_add_many` | `keys[]`, `route`, `pinned?` | batch add with one provider refresh; returns `{added, skipped, failed}` |
| `domains_delete` | `key` | delete manual rule |
| `learned_list` | — | learned rules with `frozen`, `frozen_until`, `switches_24h` |
| `learned_reset` | `key` | delete one learned rule, hot update |
| `learned_reset_all` | — | delete every `source=learned` rule, keep manual pins |
| `learned_history` | `key?`, `limit?` | recent learning events |
| `servers_list` | — | stored servers, live provider state, `selected` flag |
| `server_select` | `group` (`auto`/`manual`/`proxy`), `name` | select a server/group |
| `servers_ping_all` | — | force URL health check on `auto` group |
| `refresh_subscription` | — | trigger an immediate refresh |
| `subscription_info` | — | used/total/expiry, masked endpoint, server count |
| `subscription_validate` | `input`, `hwid?`, `profile?`, `user_agent?` | validate URL/URI/base64/Clash YAML without saving; returns preview |
| `subscription_set` | `input`, `hwid?`, `profile?`, `user_agent?` | save URL or inline profile, update cache/DB, hot-reload `mihomo` |
| `subscription_clear` | — | clear subscription, cache, servers; enter `unconfigured` idle mode |
| `geodata_update` | — | trigger immediate atomic download of `geoip.dat`/`geosite.dat` |
| `export_rules` | — | export apps + manual/pinned domains as JSON |
| `import_rules` | `apps[]`, `domains[]` | import apps + domains and refresh providers |
| `diagnostics` | — | sanitized JSON (versions, OS, flags, redacted last 100 log lines) |
| `routing_get` | — | preset, app scope, default route, RU-direct, learning, IPv6 |
| `routing_set` | any of `preset`, `app_scope`, `default_route`, `ru_direct`, `learning`, `ipv6_block` | write config and hot-reload `mihomo` |
| `logs_tail` | `lines?` | parsed mihomo log tail |
| `notifications` | `after?` | `{last_id, notices}` |
| `settings_get` | — | masked URL, `hwid`, `subscription_profile`, `subscription_user_agent`, refresh interval, DNS, GeoData settings, paths |
| `settings_set` | `subscription_url?`, `hwid?`, `subscription_profile?`, `subscription_user_agent?`, `refresh_hours?`, `direct_dns?`, `proxy_dns?`, `ipv6_block?`, `geodata_auto_update?`, `geodata_update_hours?` | write config and hot-reload `mihomo` |
| `set_mode` | `mode` (`rule`/`direct`) | logical connect/disconnect without stopping TUN |
| `connect` / `disconnect` | — | aliases for `set_mode rule` / `direct` |
| `pin` / `unpin` | `key`, `route` | aliases for `domains_add` / `domains_delete` |
| `antigravity_cleanup_hosts` | — | clean legacy `/etc/hosts` block |
| `stop` | — | stop the daemon (systemd restarts it) |

## Examples

```json
{"cmd":"ui_status"}
{"cmd":"subscription_validate","input":"https://provider.example/sub/token","profile":"happ"}
{"cmd":"subscription_set","input":"vless://uuid@example.com:443?type=tcp&security=tls#Solo"}
{"cmd":"reload"}
{"cmd":"servers_ping_all"}
{"cmd":"geodata_update"}
{"cmd":"diagnostics"}
```

## Socket lifecycle

`vpn-split.socket` listens on `/run/vpn-split/control.sock` (`SocketGroup=vpnsplit`) and starts
`vpn-split.service` on the first connection. The daemon accepts the inherited fd 3
(`LISTEN_FDS=1`, `LISTEN_PID`). If started manually, it binds and chowns the socket to
`vpnsplit` (falling back to `wheel` or `sudo`).

Even with an empty or missing subscription, `vpnsplitd` keeps the control socket alive in
`unconfigured` idle mode so the UI can onboard the user directly.
