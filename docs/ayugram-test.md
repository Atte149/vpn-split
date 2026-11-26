# AyuGram under mihomo TUN — live test

Date: 2026-11-09. Isolated network namespace created by `pasta` inside a user
namespace (`unshare -r pasta --config-net --runas 0`), so the host routing was
not touched.

## Setup

- mihomo v1.19.33, TUN `vpnsayu0`, `auto-route`, `auto-redirect`,
  `strict-route`, `dns-mode: disabled`.
- One Hysteria2 server (`srv-10`, Finland, `<vpn-server-ip>`).
- App include-list: `PROCESS-NAME,AyuGram`.
- Rules: `deepseek` direct, `SUB-RULE,(RULE-SET,apps),vpn-apps`,
  `vpn-apps: MATCH,proxy`, `MATCH,DIRECT`.

## Result

AyuGram started inside the namespace, matched by process name, and all Telegram
DC connections went through `proxy[srv-10]` with real data transfer.

```text
--- links
enp5s0       192.168.1.100/24
vpnsayu0     198.18.0.1/30

--- sockets
ESTAB 0 0 198.18.0.1:51210 149.154.167.50:443 users:(("AyuGram",pid=23,fd=70))
  bytes_sent:4420 bytes_acked:4421 bytes_received:6319
ESTAB 0 0 198.18.0.1:58570 104.21.51.156:443 users:(("AyuGram",pid=23,fd=32))
  bytes_sent:777 bytes_acked:778 bytes_received:47084

--- mihomo log
[TCP] 198.18.0.1:58570(AyuGram) --> 104.21.51.156:443 match SubRules((RULE-SET,apps)) using proxy[srv-10]
[TCP] 198.18.0.1:49780(AyuGram) --> 149.154.167.41:80 match SubRules((RULE-SET,apps)) using proxy[srv-10]
[TCP] 198.18.0.1:34630(AyuGram) --> 149.154.167.50:80 match SubRules((RULE-SET,apps)) using proxy[srv-10]
[TCP] 198.18.0.1:60014(AyuGram) --> 149.154.167.41:443 match SubRules((RULE-SET,apps)) using proxy[srv-10]
[TCP] 198.18.0.1:51210(AyuGram) --> 149.154.167.50:443 match SubRules((RULE-SET,apps)) using proxy[srv-10]
```

## Existing profile (account) test — the important one

The first run in the namespace showed the **login window** because the agent
shell exports `XDG_DATA_HOME=/var/home/.../opencode-v2/data`; AyuGram looked
for its profile there instead of `~/.local/share/AyuGramDesktop`.

Fix:

```bash
env -u XDG_DATA_HOME -u XDG_CONFIG_HOME \
  AyuGram -workdir ~/.local/share/AyuGramDesktop --
```

With the existing profile and the system VPN disabled, the app loaded the account
and worked through mihomo TUN:

```text
ESTAB 198.18.0.1:60808 149.154.167.35:443 users:(("AyuGram",pid=21))
  bytes_sent:6403 bytes_received:2887793
ESTAB 198.18.0.1:60810 149.154.167.35:443 users:(("AyuGram",pid=21))
  bytes_sent:4175 bytes_received:2099538
ESTAB 198.18.0.1:60826 149.154.167.35:443 users:(("AyuGram",pid=21))
  bytes_sent:815 bytes_received:525131

[TCP] 198.18.0.1:60808(AyuGram) --> 149.154.167.35:443 match SubRules((RULE-SET,apps)) using proxy[srv-x]
```

So the account, the TUN, process matching and the proxy all work together.
The earlier run with the host VPN on proved the same path; this run proves it on
the direct host network with the host VPN off.

## System service test (final)

After installing `vpn-split.service`, AyuGram was launched on the host with
the same existing profile. The first attempt matched nothing because the
systemd unit was missing `CAP_SYS_PTRACE`/`CAP_DAC_READ_SEARCH`: TUN log lines
had no process name and fell through to `MATCH,DIRECT`, so Telegram timed out.
Adding those capabilities fixed it:

```text
[TCP] 198.18.0.1:35162(AyuGram, uid=1000) --> www.google.com:443 match SubRules((RULE-SET,apps)) using proxy[srv-221051a9]
[TCP] 198.18.0.1:35192(AyuGram, uid=1000) --> 149.154.175.53:443 match SubRules((RULE-SET,apps)) using proxy[srv-221051a9]
[TCP] 198.18.0.1:39868(AyuGram, uid=1000) --> 149.154.167.41:443 match SubRules((RULE-SET,apps)) using proxy[srv-221051a9]
[TCP] 198.18.0.1:50418(AyuGram, uid=1000) --> 149.154.167.50:443 match SubRules((RULE-SET,apps)) using proxy[srv-221051a9]
[TCP] 198.18.0.1:42320(ag_proxy, uid=1000) --> dns.dns-ai.ru:443 match RuleSet(learned-proxy) using proxy[srv-8c7c0120]
```

`ag_proxy` is AyuGram's network helper; the app bundle matches both
`AyuGram` and `ag_proxy`. The `dns.dns-ai.ru` line is the learning engine
working live: it probed, persisted `learned-proxy`, and the next request used
the new top-level domain rule.

`curl` is not in the app list and stays direct (`<isp-external-ip>`);
`api.deepseek.com` returns 401 direct. This is the production-like setup:
systemd + TUN + mihomo + include-list + domain include-list + direct
everything else.

## Persistent test launch

The working test instance is intentionally left running in the background:

```bash
nohup unshare -r pasta --config-net --runas 0 -- bash -c '
  /path/to/mihomo -d /tmp/ayugram-net/home -f /tmp/ayugram-net/home/config.yaml &
  env -u XDG_DATA_HOME -u XDG_CONFIG_HOME \
    AyuGram -workdir ~/.local/share/AyuGramDesktop --
' &
```

Stop it with:

```bash
pkill -f 'AyuGram -workdir'
pkill -f 'mihomo -d /tmp/ayugram-net'
pkill -f 'pasta --config-net --runas 0'
```

This is a test harness, not the final service. The systemd service will do the
same thing without `pasta`/userns once the root TUN acceptance test is done.


- The app printed DBus/Wayland warnings inside the fresh user namespace, but
  ran and transferred data.
- After the netns tests, AyuGram was moved to the installed system service:
  it now runs on the host through `vpnsplit0` and the `apps` rule set.
  The host VPN client was re-enabled during debugging; the service works
  with it on, and direct `curl`/deepseek traffic stays direct.
- This proves the include-list + process matching + TUN path works for a real
  GUI app, not just `curl`.
