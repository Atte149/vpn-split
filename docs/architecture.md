# Backend architecture

Status: learning v2, pin persistence, socket activation and GTK client are
implemented. 55 backend tests and 12 UI tests pass.

## Modules

```
crates/core
  model.rs          Server, AppRule, LearnedRule, ModeSettings, RuntimeConfig
  uri.rs            vless://, hysteria2:// parser (xhttp/REALITY/extra)
  subscription.rs   Incy-format fetch/parse, HWID, device-limit detection
  rules.rs          rule-provider payloads, normalization, atomic writes
  mihomo/
    config.rs       full mihomo YAML generator + provider files + -t validation
    api.rs          blocking REST client (rules, proxies, connections, DNS)
  learning/
    event.rs        mihomo log parser and proxy-hop-aware classifier
    policy.rs       domain-only state machine: thresholds, probe, anti-flap
    store.rs        SQLite destinations/events/apps/servers/meta
  apps.rs           include-list matcher, /proc scan, Flatpak inner process

crates/daemon
  config.rs         TOML daemon config
  supervisor.rs     mihomo spawn/restart, stdout/stderr forwarding, log rotation
  server_health.rs  manual-server probe, failover and tray notices
  learning.rs       /connections map + logs -> policy -> probe -> SQLite -> hot update
  control.rs        Unix socket JSON control API
  main.rs           load subscription, build/validate config, run

crates/cli
  vpnctl            sub fetch, status, why, apps, pin/unpin
```

## Data flow

```
subscription (Incy headers + x-hwid)
        |
        v
  core::subscription  --servers-->  core::mihomo::config
        |                                  |
        |                                  +--> config.yaml
        |                                  +--> servers.yaml (proxy-provider)
        |                                  +--> apps.yaml (classical)
        |                                  +--> manual/learned domain/ip providers
        v
  vpnsplitd --validate(mihomo -t)--> supervisor --spawn--> mihomo
        |                                                     |
        |<---------- stdout /logs /connections ----------------+
        |
        +--> learning::event -> policy -> SQLite
        |                              |
        |                              +--> provider file + PUT /providers/rules/*
        |
        +--> control.sock (vpnctl / GUI)
```

## Hard invariants

1. **Management direct rule.** The first rules are always:
   `DOMAIN-SUFFIX,deepseek.com,DIRECT`, `DOMAIN-SUFFIX,deepseek.ai,DIRECT`.
   DNS policy for these domains uses `#DIRECT`. Verified: the rule is hit and
   the API returns 401, not a timeout.
2. **Stable server names.** Provider display names are never used in rules;
   internal names are `srv-01...`. This avoids spaces/commas/emoji and preserves
   selection across subscription refresh.
3. **No TTL for learned rules.** `confidence`, `last_error`, `updated_at` are
   display/diagnostic only. Removal is manual or anti-flap freeze.
4. **Fail-open.** No IPv4 kill switch by default. If mihomo exits, TUN and its
   routes are removed.
5. **Hot updates, not restarts.** App list and learned rules are classical /
   domain / ipcidr providers updated with `PUT /providers/rules/<name>`.
   Server refresh uses `PUT /providers/proxies/servers` + forced health check.
6. **Process matching.** `find-process-mode: always`; app include-list is a
   classical provider evaluated by `SUB-RULE,(RULE-SET,apps),vpn-apps`.

## Modes

Independent toggles:

- `app_scope`: `all` | `include` | `exclude`.
- `default_route`: `proxy` | `direct`.
- `ru_direct`: emit `GEOSITE,category-ru,DIRECT` and `GEOIP,RU,DIRECT`.
- `learning`: `off` | `normal` | `aggressive`.

Presets (GUI later): Selected apps (default), All via VPN, All except selected,
Direct-first, Custom.

Rule shape:

- Management direct: `deepseek.com` / `deepseek.ai` first, always.
- Global domain include-list: `manual-proxy`, `learned-proxy`,
  `learned-proxy-ip` -> `proxy`, before the app sub-rule. This applies to any
  process (the user's "domains through VPN" list).
- `include`: `deepseek -> global domains -> SUB-RULE(apps)->vpn-apps;
  MATCH,DIRECT`.
- `exclude`: `deepseek -> global domains -> SUB-RULE(apps)->apps-direct;
  vpn-apps...`.
- `all`: `deepseek -> global domains -> vpn-apps...`.

`vpn-apps` order: manual-direct, learned-direct, learned-direct-ip, RU direct,
private CIDRs, final `MATCH,proxy|direct`.

The systemd unit needs `CAP_SYS_PTRACE` + `CAP_DAC_READ_SEARCH` for process
matching; without them TUN connections have no process name and fall through
to `MATCH,DIRECT`. `auto-redirect` is disabled on this host because it
collides with firewalld/WG nftables (`netlink receive: file exists`);
`auto-route` still captures traffic.

Server IDs are stable hashes (`srv-<8hex>`) and the subscription refreshes
every 6 hours via `subscription_refresh_hours`.

## Learning policy (v2)

- **Domain-only.** A log line for an IP is resolved to a sniffed host via the
  `/connections` poll; without a host it is ignored. Manual IP/CIDR rules are
  still supported and are written into the IP provider together with learned
  IP rules.
- **Normal destinations:** 2 failures in 5 minutes -> probe the alternative.
  Aggressive mode uses 1 failure. RU domains use 3 failures in 30 minutes.
- **Probe before persist.** Direct probes open a TCP connection to the original
  `IP:port` on the physical interface; proxy probes check the active group.
  Only a successful probe persists a learned rule.
- **Proxy-hop failure:** the error mentions a subscription server endpoint ->
  health check, suppress destination decisions for 30s, never change routing.
- **Anti-flap:** more than 3 switches in 24h -> freeze for 30 minutes. Switch
  and failure events are stored in SQLite and replayed on startup.
- **Success:** clears the failure window.
- **Manual pin:** seeded from SQLite at startup; manual rules are never
  overwritten by `apply_learned`.
- **No TTL.** Removal is manual, or the one-time v2 reset migration.

## Error parsing

`learning::event` accepts both raw `[TCP] ...` and mihomo stdout
`time="..." level=info msg="[TCP] ..."` lines. It extracts network, destination,
process, UID, outbound, rule, outcome and error class. The exact formats are in
`docs/mihomo-recon.md` §5.2.

## Security

- Subscription URL and HWID are secrets; `/etc/vpn-split/config.toml` is 0600.
- mihomo config and provider files live in `/run/vpn-split/mihomo` (0600).
- Control socket is a Unix socket in `/run/vpn-split`, mode `0660`,
  `root:wheel`; the local desktop user (wheel) can call it. With socket
  activation systemd owns and passes the listening fd; manual starts still
  chown the socket. Peer credentials/command-level authorization are still a
  production TODO.
- State, provider and cache files are `0600`; `/var/lib/vpn-split` and the
  mihomo runtime home are `0700`. The systemd unit sets `UMask=0077`.
- mihomo API binds `127.0.0.1` with a random secret.
- systemd unit: `CAP_NET_ADMIN`, `CAP_NET_RAW`, `CAP_NET_BIND_SERVICE`,
  `NoNewPrivileges`, `ProtectSystem=full`, `ProtectHome=read-only`.

## Control API

`/run/vpn-split/control.sock`, newline-delimited JSON. Commands: `status`,
`ui_status`, `why`, `apps_list/add/update/delete`, `processes_list`,
`domains_list/add/add_many/delete`, `learned_list/history/reset/reset_all`,
`servers_list/select`, `refresh_subscription`, `routing_get/set`,
`settings_get/set`, `subscription_info`, `notifications`, `logs_tail`,
`set_mode`, `connect`, `disconnect`, `pin`, `unpin`, `stop`. Full table in
`docs/control-api.md`.

## Server failover

`server_health` runs every 12 seconds while `proxy.now == "manual"`:

1. `GET /group/manual/delay` refreshes delays for every manual server.
2. If the selected server is missing from the health map twice in a row, the
   fastest alive server from `auto.all` (which excludes the Russian server) is
   selected in `manual`; `proxy` stays on `manual`.
3. A manual selection gets a 30-second grace period; after failover a
   60-second cooldown prevents loops.
4. Failover is stored in the notice ring buffer and exposed by the
   `notifications` control command; the tray turns new notices into desktop
   notifications.
5. If no candidate is alive, the current server is kept and a
   `server_failover_failed` notice is emitted.

## Runtime guard / recovery

- IPv6: nftables table `inet vpn_split_guard` drops external IPv6 while the
  service runs (loopback allowed); the daemon's `Drop` removes it.
- Watchdog: every 15s checks mihomo `/version` and `/sys/class/net/<tun>`;
  three failures trigger a supervised mihomo restart.
- NetworkManager dispatcher restarts the service on physical link changes,
  ignoring `vpnsplit*`/`tun*`/`lo` events to avoid a feedback loop.
- `vpn-split-resume.service` restarts the service after sleep/hibernate.

## Known gaps / next steps

1. Live failure scenarios for learning v2 (proxy-hop, RU 3/30, freeze) should
   be exercised in a long-running acceptance test.
2. The startup subscription fetch still uses the system resolver; after the
   tunnel is up, the worker retries through mihomo DNS and falls back to the
   cache.
3. `deepseek.com` rule is first in every mode (test covers it).
4. Optional fail-closed kill switch (currently fail-open).
5. Control socket peer credentials / command-level authorization.
6. Re-enable `auto-redirect` after isolating the nftables table conflict.
