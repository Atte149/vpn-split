# Control API

Unix socket: `/run/vpn-split/control.sock` (root:wheel, mode 0660).
Protocol: one JSON object per line, one JSON response per line.

```json
{ "ok": true, "data": { ... } }
{ "ok": false, "error": "..." }
```

## Commands

| Command | Arguments | Result |
|---|---|---|
| `status` | — | `configs`, `version`, counts (`apps`, `destinations`, `servers`) |
| `ui_status` | — | connection, preset, server, latency, traffic, uptime, IPv6/fail-open |
| `why` | `key` | destination rule + learning state |
| `apps_list` | — | include-list apps |
| `apps_add` | `id`, `name`, `process_names[]`, `process_path_regex[]` | upsert app, hot-update `apps` provider |
| `apps_update` | `id`, `enabled` | enable/disable app, hot-update provider |
| `apps_delete` | `id` | remove app, hot-update provider |
| `processes_list` | — | processes of the caller UID with `flatpak_id`, `helper` and `already_added`; GUI-oriented path filter |
| `domains_list` | — | all manual + learned destinations (domains and IPs) |
| `domains_add` | `key`, `route` (`direct`/`proxy`), `pinned?` | manual rule, hot update; manual rules are always pinned by the UI |
| `domains_add_many` | `keys[]`, `route`, `pinned?` | batch add with one provider refresh; returns `{added, skipped, failed}` |
| `domains_delete` | `key` | delete manual rule |
| `learned_list` | — | learned rules with `frozen`, `frozen_until`, `switches_24h` |
| `learned_reset` | `key` | delete one learned rule, hot update |
| `learned_reset_all` | — | delete every `source=learned` rule, keep manual pins |
| `learned_history` | `key?`, `limit?` | recent learning events (`failure`, `probe_ok`, `probe_fail`, `switch`, `freeze`, `server_health`) |
| `servers_list` | — | stored servers, live provider state, `selected` flag |
| `server_select` | `group` (`auto`/`manual`/`proxy`), `name` | select a server/group |
| `refresh_subscription` | — | trigger an immediate refresh |
| `subscription_info` | — | used/total/expiry, masked endpoint, server count |
| `routing_get` | — | preset, app scope, default route, RU-direct, learning, IPv6 |
| `routing_set` | any of `preset`, `app_scope`, `default_route`, `ru_direct`, `learning`, `ipv6_block` | write config and restart service |
| `logs_tail` | `lines?` | parsed mihomo log tail |
| `notifications` | `after?` | `{last_id, notices}`; without `after` it seeds a client and returns no history; with `after` it returns newer server-failover notices |
| `settings_get` | — | refresh interval, DNS, paths, masked secret state |
| `settings_set` | `subscription_url?`, `refresh_hours?`, `direct_dns?`, `proxy_dns?`, `ipv6_block?` | write config and restart service |
| `set_mode` | `mode` (`rule`/`direct`) | logical connect/disconnect without stopping TUN |
| `connect` / `disconnect` | — | aliases for `set_mode rule` / `direct` |
| `pin` / `unpin` | `key`, `route` | aliases for `domains_add` / `domains_delete` |
| `stop` | — | stop the daemon (systemd restarts it) |

## Examples

```json
{"cmd":"status"}
{"cmd":"apps_add","id":"ayugram","name":"AyuGram","process_names":["AyuGram","ag_proxy"],"process_path_regex":[".*[Aa]yu[Gg]ram.*"]}
{"cmd":"domains_add","key":"example.com","route":"proxy"}
{"cmd":"servers_list"}
{"cmd":"server_select","group":"manual","name":"srv-5644ebbc"}
{"cmd":"refresh_subscription"}
{"cmd":"disconnect"}
{"cmd":"connect"}
```

## Socket lifecycle

`vpn-split.socket` listens on `/run/vpn-split/control.sock` and starts
`vpn-split.service` on the first connection. The daemon accepts the inherited
fd 3 (`LISTEN_FDS=1`, `LISTEN_PID`). If it is started manually, it binds and
chowns the socket itself.

## UI wiring notes

- Use `tokio::net::UnixStream` + newline JSON; the socket is already accessible to the `wheel` group.
- `status.configs.mode` is `rule` or `direct`; use it for the dashboard toggle.
- `domains_list` is filtered client-side: Domains shows only `source=manual &&
  pinned`, Learning shows `source=learned` via `learned_list`.
- `learned_history` without `key` returns recent decisions across all domains.
- `servers_list[].runtime` mirrors mihomo's `/providers/proxies/servers` entry (`alive`, `history`, `type`).
- `apps_list` returns process names and path regexes; `processes_list` returns only processes owned by the peer UID, with system/Electron helper noise filtered.
- `routing_set` and `settings_set` write `/etc/vpn-split/config.toml` and restart `vpn-split.service`; the reply is sent before the restart.
- `ui_status` derives traffic rates from successive `/connections` snapshots, so the first call reports zero rates.
- No peer-credential authorization yet; commands are authorized by group membership only. `processes_list` uses peer credentials only for filtering.
