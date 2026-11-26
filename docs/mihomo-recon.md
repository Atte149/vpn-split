# Mihomo reconnaissance for vpn-split

Status: research complete for Phase 0/1. Tested on Fedora Silverblue 44,
kernel 7.2.7, mihomo **v1.19.33** (linux/amd64, go1.26.10, `with_gvisor`).

All credentials and subscription tokens are omitted. Tests that needed real
servers used the user's subscription and temporary files under `/tmp`, removed
afterwards.

## 1. Subscription

### 1.1 Required request shape

The provider (`sub.vpngrizzly.com`) serves the real list only when the request
looks like the Incy client:

```http
GET /<token> HTTP/1.1
User-Agent: Incy/3.2.2
x-hwid: <stable device id>
x-device-os: linux
x-ver-os: Fedora 44
x-device-model: pc
x-app-version: 3.2.2
```

Observed behaviour:

| Request | Result |
|---|---|
| `User-Agent: clash-meta/1.19.0` | `text/yaml`, a stub config with one dummy proxy named `Приложение не поддерживается` |
| `User-Agent: sing-box/1.12` | base64 list with 1 placeholder VLESS |
| `User-Agent: v2rayN` | base64 list with 1 placeholder VLESS |
| `User-Agent: Mozilla/5.0` | HTTP 502 |
| Incy UA + full header set | base64 list, **23 servers** |
| Incy UA + a new/unknown `x-hwid` | base64 list with 1 server named `Достигнут лимит устройств` |

Consequences for the backend:

- The subscription parser **must** send the Incy headers, not a Clash/sing-box UA.
- `x-hwid` is the device identity. Reuse the existing Incy HWID on migration,
  otherwise the provider's device limit returns a one-server placeholder.
- The parser must detect the placeholder responses:
  - `Достигнут лимит устройств`
  - `Приложение не поддерживается`
  - a single server with `0.0.0.0:1` or `host == "virtual"`.
  On detection: keep the last good cache, surface a clear error, do not
  overwrite the server list.
- Response header `subscription-userinfo` contains
  `upload=...; download=...; total=...; expire=<unix>`. Parse and show it in the
  UI. `total=0` means unlimited for this provider.
- Body length is ~13.6 KB for 23 servers; cache it atomically with mode 0600.

### 1.2 Server mix (observed)

23 entries:

- 4 × Hysteria2 (UDP/QUIC, TLS, SNI).
- 15 × VLESS over TCP + TLS (some with `flow=xtls-rprx-vision`, `alpn`,
  `fp=chrome|firefox`).
- 2 × VLESS over TCP + REALITY.
- 2 × VLESS over xhttp + TLS (`mode=packet-up`, `path`, `host`, `extra`
  with padding/upload settings).
- 2 × "Автовыбор" placeholders with `host=virtual` — **not real servers**.
- Names are URL-encoded and often have leading spaces; trim them and use
  stable internal names (`srv-01`, ...) for mihomo. Display names stay in the
  database. Never use raw provider names in rule strings (commas/spaces break
  parsing).

### 1.3 `fm` (finalmask / TCP fragmentation)

Every VLESS entry carries:

```json
{"tcp":[{"type":"fragment","settings":{"delay":"10-20","length":"100-200","packets":"tlshello"}}]}
```

This is Incy's Xray `finalmask` extension. **mihomo does not implement it.**
Live tests show it is not required on the current network:

- Hysteria2 (Finland) through mihomo: exit `179.198.51.68`.
- VLESS TCP+TLS (Switzerland) through mihomo: exit `82.163.7.145`.
- VLESS xhttp+TLS (anti-DPI #3) through mihomo: exit `2.31.192.255`.

So mihomo can use the current subscription without fragmentation. If a future
network/ISP requires the fragment, options are: use a fragment-capable Xray as
a SOCKS transport in front of mihomo, or drop those servers. Do not pretend
mihomo supports `fm`.

## 2. Protocol support verified

| Protocol / transport | Result |
|---|---|
| Hysteria2 | works, UDP, SNI, no obfs in this subscription |
| VLESS TCP + TLS + Vision | works (`flow: xtls-rprx-vision`) |
| VLESS TCP + REALITY | config accepted; `reality-opts` mapping needed |
| VLESS xhttp + TLS | works with `network: xhttp`, `xhttp-opts` |
| VLESS xhttp + REALITY | config accepted; placeholder host `virtual` in this subscription, no real endpoint to test |
| VMess/Trojan/SS | parser stub only; not used by this provider |

xhttp `extra` mapping used successfully:

| Provider key | mihomo key |
|---|---|
| `xPaddingKey` | `x-padding-key` |
| `uplinkDataKey` | `uplink-data-key` |
| `xPaddingHeader` | `x-padding-header` |
| `xPaddingMethod` | `x-padding-method` |
| `uplinkHTTPMethod` | `uplink-http-method` |
| `xPaddingObfsMode` | `x-padding-obfs-mode` |
| `xPaddingPlacement` | `x-padding-placement` |
| `scMaxEachPostBytes` | `sc-max-each-post-bytes` |
| `uplinkDataPlacement` | `uplink-data-placement` |
| `scMinPostsIntervalMs` | `sc-min-posts-interval-ms` |

Unknown extra keys are ignored.

## 3. Process matching (critical for include-list)

### 3.1 `find-process-mode`

Default is `strict`. In one test a `PROCESS-NAME-REGEX` rule did not match
until `find-process-mode` was set explicitly. In another test `strict` worked
for a SOCKS inbound. To be deterministic for TUN + Flatpak + SOCKS probes:

```yaml
find-process-mode: always
```

Cost: `/proc` lookup per connection. Acceptable on a desktop. This is a
product decision, not a default.

### 3.2 Rule forms that work

All of these matched correctly (verified by exit IP and `/rules` hit counts):

```yaml
rules:
  - PROCESS-NAME,mycurl,proxy
  - PROCESS-NAME-REGEX,^mycurl$,proxy
  - PROCESS-PATH-REGEX,^/tmp/.*/mycurl$,proxy
```

`SUB-RULE` also works with process conditions:

```yaml
rules:
  - SUB-RULE,(PROCESS-NAME-REGEX,^mycurl$),vpn-apps
  - MATCH,DIRECT
sub-rules:
  vpn-apps:
    - MATCH,proxy
```

And a classical rule provider can supply the process rules, so the app list is
hot-updatable without regenerating the main config:

```yaml
rule-providers:
  apps:
    type: file
    behavior: classical
    path: ./apps.yaml
rules:
  - SUB-RULE,(RULE-SET,apps),vpn-apps
  - MATCH,DIRECT
sub-rules:
  vpn-apps:
    - MATCH,proxy
```

`apps.yaml`:

```yaml
payload:
  - PROCESS-NAME,Telegram
  - PROCESS-NAME,mycurl
```

Verified: updating `apps.yaml` + `PUT /providers/rules/apps` switches the
matching set immediately, without restarting mihomo.

### 3.3 Flatpak / Telegram

Live test with `org.telegram.desktop` 7.4.1:

- Outer process: `bwrap --args 77 -- Telegram`, `comm=bwrap`,
  `exe=/usr/bin/bwrap`.
- Inner process: `comm=Telegram`, `exe=/app/bin/Telegram`,
  cgroup `app-flatpak-org.telegram.desktop-...scope`, UID 1000.
- Network sockets are held by the **inner** process (`ss -tp` shows
  `users:(("Telegram",pid=...))`).

Therefore match Flatpak apps by their inner process name/path, not `bwrap`:

```yaml
PROCESS-NAME,Telegram
PROCESS-PATH-REGEX,^/app/bin/Telegram$
```

Keep a bundle per app (`Telegram`, `telegram-desktop`,
`org.telegram.desktop`, `/app/.*Telegram`) and let the GUI add all matches.

## 4. Rule providers and hot updates

### 4.1 Rule provider

```yaml
rule-providers:
  learned-direct:
    type: file
    behavior: domain
    path: ./learned-direct.yaml
  learned-direct-ip:
    type: file
    behavior: ipcidr
    path: ./learned-direct-ip.yaml
```

`behavior`: `domain`, `ipcidr`, `classical`. File paths are relative to
mihomo's `-d` home directory (or need `SAFE_PATHS`).

Update:

```http
PUT /providers/rules/learned-direct
Authorization: Bearer <secret>
```

Verified: after updating the file and calling PUT, the next connection used
the new rule immediately. `/providers/rules` reports `ruleCount` and
`updatedAt`.

### 4.2 Server provider

```yaml
proxy-providers:
  servers:
    type: file
    path: ./servers.yaml
    health-check:
      enable: true
      url: https://www.gstatic.com/generate_204
      interval: 300
      timeout: 5000
      lazy: false
```

Update:

```http
PUT /providers/proxies/servers
```

Verified:

- `all` in the `url-test` group updates immediately to the new provider set.
- `now` can still point at the old proxy for ~6–7 seconds until the next URL
  test. `GET /group/auto/delay?url=...&timeout=5000` forces a health check and
  switches immediately.
- A `select` group whose selected proxy disappeared auto-selects the first
  new proxy. Stable internal names (`srv-01`) preserve user selection across
  refresh.
- Do **not** rely on `PUT /providers/proxies` alone for an immediate switch;
  always follow with `GET /group/<auto>/delay`.

## 5. API surface used by the backend

Base: `http://127.0.0.1:<port>`, `Authorization: Bearer <secret>`.

| Endpoint | Use |
|---|---|
| `GET /version` | health check |
| `GET /configs` | current mode/log level |
| `PUT /configs?force=true` `{"path": "...", "payload": ""}` | full config reload (fallback) |
| `GET /proxies` | all proxies/groups, `now`, `all`, `history`, `alive` |
| `GET /proxies/<name>` | group state |
| `PUT /proxies/<name>` `{"name":"srv-02"}` | select a proxy in a Selector |
| `GET /group/<name>/delay?url=...&timeout=5000` | force health check |
| `GET /providers/proxies` / `/providers/proxies/<name>` | server provider state |
| `PUT /providers/proxies/<name>` | reload server provider |
| `GET /providers/rules` / `/providers/rules/<name>` | rule provider state |
| `PUT /providers/rules/<name>` | reload rule provider |
| `GET /rules` | rule list with `hitCount`/`missCount` |
| `GET /connections` | active connections with metadata |
| `GET /logs?level=info` | JSON-lines log stream (also WebSocket) |
| `GET /traffic`, `GET /memory` | counters |
| `GET /dns/query?name=...&type=A` | DNS query through mihomo |

### 5.1 `/connections` metadata (verified)

```json
{
  "metadata": {
    "network": "tcp",
    "type": "Socks5",
    "sourceIP": "127.0.0.1",
    "destinationIP": "",
    "destinationPort": "443",
    "host": "httpbin.org",
    "remoteDestination": "3.221.253.123",
    "uid": 1000,
    "process": "curl",
    "processPath": "/usr/bin/curl",
    "sniffHost": ""
  },
  "upload": 1575,
  "download": 0,
  "start": "2026-11-09T22:35:12+03:00",
  "chains": ["DIRECT"],
  "providerChains": [""],
  "rule": "Match",
  "rulePayload": ""
}
```

Useful for learning: `host`, `destinationIP`, `remoteDestination`,
`process`, `processPath`, `uid`, `chains`, `rule`, `rulePayload`,
`upload`/`download`, `start`.

`destinationIP` may be empty for SOCKS hostname connections; `host` and
`remoteDestination` are then the useful fields. For TUN connections the
destination IP is present and `host`/`sniffHost` appear after sniffing.

### 5.2 Log format (verified)

Success:

```text
[TCP] 127.0.0.1:57424(curl, uid=1000) --> ifconfig.me:443 match Match using p1
[TCP] 127.0.0.1:57420(curl, uid=1000) --> yandex.ru:443 match GeoSite(category-ru) using DIRECT
```

Failure:

```json
{"type":"warning","payload":"[TCP] dial dead (match Domain/example.com) 127.0.0.1:38120(curl, uid=1000) --> example.com:443 error: 127.0.0.1:1 connect error: dial tcp 127.0.0.1:1: connect: connection refused"}
```

Regex fields for the classifier:

```text
^\[(?P<net>TCP|UDP)\] dial (?P<outbound>\S+) \(match (?P<rule>[^)]*)\) (?P<src>\S+)\((?P<proc>[^,]+), uid=(?P<uid>\d+)\) --> (?P<dest>\S+) error: (?P<err>.*)$
```

Success line regex:

```text
^\[(?P<net>TCP|UDP)\] (?P<src>\S+)\((?P<proc>[^,]+), uid=(?P<uid>\d+)\) --> (?P<dest>\S+) match (?P<rule>.*) using (?P<outbound>.+)$
```

Notes:

- One failed request can produce many identical log lines; deduplicate by
  `(dest, outbound, error class)` within a short window.
- The outbound in `dial <outbound>` is the proxy name or `DIRECT`.
- `match <rule>` tells which rule caused the route.
- A proxy-hop failure contains the proxy endpoint address in the error
  (`dial tcp <proxy-ip>:<port> ...`); a target failure does not. Use this to
  distinguish "destination failed" from "server failed".

## 6. TUN

Validated with `mihomo -t` and started inside an isolated user+network
namespace (`unshare -n -r`):

```yaml
tun:
  enable: true
  stack: system
  device: vpnsplit0
  auto-route: true
  auto-redirect: false
  auto-detect-interface: true
  strict-route: true
  dns-mode: hijack
  dns-hijack: ["any:53"]
  mtu: 1500
  route-exclude-address:
    - 192.168.0.0/16
    - 10.0.0.0/8
    - 172.16.0.0/12
    - 169.254.0.0/16
    - 127.0.0.0/8
    - 224.0.0.0/4
    - 255.255.255.255/32
```

Observed inside the namespace:

- `vpnsplit0` created, address `198.18.0.1/30`.
- ip rules `9000-9010` and table `2022` created.
- `auto-redirect` accepted (no nftables error in the namespace).

### Host deployment findings

- On the real host, `auto-redirect: true` fails with
  `Start TUN listening error: auto redirect: conn.Receive: netlink receive: file exists`
  because of the existing firewalld / WireGuard nftables state. `auto-route`
  still captures traffic with `auto-redirect: false`, and TUN `vpnsplit0`
  plus rules `9001/9002` come up correctly. The generated config uses
  `auto-redirect: false` for now.
- Under systemd, process matching requires
  `CAP_SYS_PTRACE` and `CAP_DAC_READ_SEARCH`. Without them mihomo logs TUN
  connections without the `(AyuGram, uid=1000)` suffix and every connection
  falls through to `MATCH,DIRECT`. With the capabilities, the same app matches
  `SubRules((RULE-SET,apps))` and goes through the proxy. The unit includes
  both capabilities.
- DNS listener on `127.0.0.1:1053`.
- Mixed proxy on `127.0.0.1:7890`.
- Log `[TUN] default interface lost by monitor` is expected in a namespace
  with no default interface; in production `auto-detect-interface` binds to
  `enp5s0`.

Production caveat: run as real root (CAP_NET_ADMIN/CAP_NET_RAW), not in a
user namespace, so nftables and TUN behave normally.

## 7. Geodata / RU direct

The mihomo container image contains `geoip.dat` (~16 MB), `geosite.dat`
(~4.2 MB), `geoip.metadb`. Copy them into the mihomo home at install time.

Verified:

```yaml
geodata-mode: true
geodata-loader: memconservative
rules:
  - GEOSITE,category-ru,DIRECT
  - GEOIP,RU,DIRECT
  - MATCH,proxy
```

- `GEOSITE,category-ru`: 1158 records.
- `GEOIP,RU`: 25194 records.
- `yandex.ru` matched `GeoSite(category-ru) -> DIRECT`.
- `ifconfig.me` fell through to `MATCH -> proxy`.

This is the correct RU policy. It fixes Incy's bug: Incy generated only a
static 1387-domain list, never `geoip:ru`, and disabled TUN sniffing.

## 7.1 Mandatory management bypass: `deepseek.com` → DIRECT

The agent's inference/control channel must never depend on the proxy. This is a
hard rule in the generated config, not a user preference.

Rules (must be **before** the app include-list sub-rule and before any
`MATCH,proxy`):

```yaml
rules:
  - DOMAIN-SUFFIX,deepseek.com,DIRECT
  - DOMAIN-SUFFIX,deepseek.ai,DIRECT
  - SUB-RULE,(RULE-SET,apps),vpn-apps
  - MATCH,DIRECT
```

DNS must also be direct for those domains, otherwise the host's fake-IP DNS can
return `198.18.x.x` and the connection never reaches the real API:

```yaml
dns:
  direct-nameserver: ["https://1.1.1.1/dns-query#DIRECT"]
  nameserver: ["https://1.1.1.1/dns-query#DIRECT"]
  nameserver-policy:
    "+.deepseek.com": ["https://1.1.1.1/dns-query#DIRECT"]
    "+.deepseek.ai": ["https://1.1.1.1/dns-query#DIRECT"]
```

The `#DIRECT` suffix is important: it forces the DoH connection itself to use
the DIRECT outbound. Without it the DoH query can be routed through the proxy
(observed: `[TCP] mihomo --> 1.1.1.1:443 match Match using srv-01`).

### Verified result

With the rule and `#DIRECT` DNS:

```text
[TCP] mihomo --> 1.1.1.1:443 using DIRECT
[TCP] 127.0.0.1:44518(curl, uid=1000) --> api.deepseek.com:443 match DomainSuffix(deepseek.com) using DIRECT
[TCP] 127.0.0.1:44818(curl, uid=1000) --> ifconfig.me:443 match Match using srv-01
```

- `GET https://api.deepseek.com/` → **401** (reached the real API; 401 is the
  expected unauthenticated response), not a timeout/reset.
- `GET https://ifconfig.me/ip` → **200** through the proxy.
- `/rules`: `DomainSuffix(deepseek.com)` hitCount=1, `Match` hitCount=1.
- DNS query for `api.deepseek.com` returned real CloudFront IP
  `3.173.21.63`, not `198.18.x.x`.

This rule must be present in every generated config and must survive mode
changes (all apps / include-list / exclude-list / direct-first). It is not
editable in the UI by default; hide it behind an "advanced" flag.

## 8. Full config blueprint

Validated with `mihomo -t` and started in a namespace. Redacted:

```yaml
mixed-port: 7890
allow-lan: false
bind-address: 127.0.0.1
mode: rule
log-level: info
ipv6: false
find-process-mode: always
geodata-mode: true
geodata-loader: memconservative
geo-auto-update: false
unified-delay: true
tcp-concurrent: true
external-controller: 127.0.0.1:9090
secret: <random>
profile:
  store-selected: true
  store-fake-ip: true
sniffer:
  enable: true
  force-dns-mapping: true
  parse-pure-ip: true
  override-destination: true
  sniff:
    HTTP: { ports: [80, 8080-8880], override-destination: true }
    TLS: { ports: [443, 8443] }
    QUIC: { ports: [443, 8443] }
tun: { ... as section 6 ... }
dns:
  enable: true
  listen: 127.0.0.1:1053
  ipv6: false
  enhanced-mode: redir-host
  respect-rules: true
  use-hosts: true
  default-nameserver: [192.168.1.1, 1.1.1.1]
  proxy-server-nameserver: ["https://1.1.1.1/dns-query#DIRECT"]
  direct-nameserver: ["https://1.1.1.1/dns-query#DIRECT"]
  nameserver: ["https://1.1.1.1/dns-query#proxy"]
  nameserver-policy:
    "+.deepseek.com": ["https://1.1.1.1/dns-query#DIRECT"]
    "+.deepseek.ai": ["https://1.1.1.1/dns-query#DIRECT"]
proxy-providers:
  servers: { type: file, path: ./servers.yaml, health-check: {...} }
proxy-groups:
  - { name: auto, type: url-test, use: [servers], url: ..., interval: 300, tolerance: 50 }
  - { name: manual, type: select, use: [servers] }
  - { name: proxy, type: select, proxies: [auto, manual] }
rule-providers:
  apps: { type: file, behavior: classical, path: ./apps.yaml }
  manual-direct: { type: file, behavior: domain, path: ./manual-direct.yaml }
  manual-proxy: { type: file, behavior: domain, path: ./manual-proxy.yaml }
  learned-direct: { type: file, behavior: domain, path: ./learned-direct.yaml }
  learned-proxy: { type: file, behavior: domain, path: ./learned-proxy.yaml }
  learned-direct-ip: { type: file, behavior: ipcidr, path: ./learned-direct-ip.yaml }
  learned-proxy-ip: { type: file, behavior: ipcidr, path: ./learned-proxy-ip.yaml }
rules:
  - DOMAIN-SUFFIX,deepseek.com,DIRECT
  - DOMAIN-SUFFIX,deepseek.ai,DIRECT
  - SUB-RULE,(RULE-SET,apps),vpn-apps
  - MATCH,DIRECT
sub-rules:
  vpn-apps:
    - RULE-SET,manual-direct,DIRECT
    - RULE-SET,learned-direct,DIRECT
    - RULE-SET,learned-direct-ip,DIRECT
    - RULE-SET,manual-proxy,proxy
    - RULE-SET,learned-proxy,proxy
    - RULE-SET,learned-proxy-ip,proxy
    - GEOSITE,category-ru,DIRECT
    - GEOIP,RU,DIRECT
    - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
    - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
    - IP-CIDR,172.16.0.0/12,DIRECT,no-resolve
    - IP-CIDR,169.254.0.0/16,DIRECT,no-resolve
    - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
    - IP-CIDR,224.0.0.0/4,DIRECT,no-resolve
    - MATCH,proxy
```

This is the exact shape the Rust config generator should produce.

## 9. Product decisions derived from tests

1. **Stable internal server names** (`srv-01`) — avoids spaces/commas/emoji in
   rules and preserves selection on subscription refresh.
2. **`find-process-mode: always`** — deterministic process matching for
   include-list and probes.
3. **App include-list as a classical rule provider** — hot update without
   config reload.
4. **Apps + domains include-list.** Selected apps through VPN, selected
   domains through VPN, everything else direct. The domain proxy list
   (`manual-proxy`, `learned-proxy`, `learned-proxy-ip`) is evaluated
   **before** the app sub-rule, so it applies to any process. The app
   sub-rule then adds RU-direct/private/direct rules for the selected apps.
   Verified live: pinning `ifconfig.me` to proxy changed the exit IP to
   `<vpn-exit-ip>`; unpinning/deleting returned direct `<isp-external-ip>`.
5. **Learned rules as domain/ipcidr rule providers** — hot update without
   restart.
5. **No TTL** on learned rules (product decision). Keep `last_error`,
   `confidence`, `updated_at` for display; remove only manually or freeze on
   flapping.
6. **No kill switch by default** (fail-open). IPv6 is dropped while the
   service runs.
7. **Subscription refresh** = update `servers.yaml` + `PUT /providers/proxies`
   + force health check. Do not use `client=clash` (stub).
8. **Device identity** = reuse existing Incy HWID on migration; store it
   root-only.
9. **`fm` is ignored**; mark servers that fail without it. Current network
   does not need it.
10. **Probe policy** = any HTTP response status < 500 counts as reachable;
    5xx and network errors are failures. No TTL.

## 10. Open items for the root test

- Process-aware DNS under `respect-rules` with TUN (non-listed apps must use
  direct DNS). Test on the real root service; fallback is a cgroup/nftables
  bypass for non-listed apps.
- `auto-redirect` is disabled on the host because of the firewalld/WG
  nftables collision; `auto-route` works. Re-enable only after isolating the
  nftables table conflict.
- Telegram UDP through Hysteria2/VLESS.
- Sleep/resume and NetworkManager reconnect behaviour.
- `SO_MARK` probe path that bypasses TUN without `strict-route` capture.
