Place `geoip.dat` and `geosite.dat` here before running `packaging/install.sh`.

They are available in the mihomo container image:

```bash
podman run --rm --entrypoint /bin/cat docker.io/metacubex/mihomo:v1.19.33 /root/.config/mihomo/geoip.dat > data/geodata/geoip.dat
podman run --rm --entrypoint /bin/cat docker.io/metacubex/mihomo:v1.19.33 /root/.config/mihomo/geosite.dat > data/geodata/geosite.dat
```

Without them, set `geodata_mode = false` and `ru_direct = false` in
`/etc/vpn-split/config.toml` (RU direct will not work).
