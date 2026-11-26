"""Subscription parser used for the mihomo reconnaissance.

This is research code.  It deliberately keeps the subscription URL out of
source and only prints redacted information.
"""

from __future__ import annotations

import base64
import json
import os
import ssl
import urllib.parse
import urllib.request
from dataclasses import dataclass, field
from typing import Any

SUB_HEADERS = {
    "User-Agent": "Incy/3.2.2",
    "x-hwid": os.environ.get("VPNSPLIT_HWID", "unset-hwid"),
    "x-device-os": "linux",
    "x-ver-os": "Fedora 44",
    "x-device-model": "pc",
    "x-app-version": "3.2.2",
}


@dataclass
class Server:
    scheme: str
    name: str
    host: str
    port: int
    secret: str = ""
    params: dict[str, str] = field(default_factory=dict)
    extra: dict[str, Any] = field(default_factory=dict)

    @property
    def network(self) -> str:
        return self.params.get("type", "tcp")

    @property
    def security(self) -> str:
        return self.params.get("security", "tls")

    @property
    def is_placeholder(self) -> bool:
        return self.host in ("", "virtual", "0.0.0.0")


def fetch_subscription(url: str, timeout: int = 25) -> tuple[bytes, dict[str, str]]:
    ctx = ssl.create_default_context()
    req = urllib.request.Request(url, headers=SUB_HEADERS)
    with urllib.request.urlopen(req, timeout=timeout, context=ctx) as resp:
        headers = {k.lower(): v for k, v in resp.headers.items()}
        return resp.read(), headers


def decode_subscription(body: bytes) -> str:
    text = body.strip().decode("utf-8", "replace")
    if "://" in text:
        return text
    return base64.b64decode(body, validate=False).decode("utf-8", "replace")


def parse_subscription(url: str) -> tuple[list[Server], dict[str, str]]:
    body, headers = fetch_subscription(url)
    text = decode_subscription(body)
    servers: list[Server] = []
    for line in text.splitlines():
        line = line.strip()
        if "://" not in line:
            continue
        parsed = parse_uri(line)
        if parsed is not None:
            servers.append(parsed)
    return servers, headers


def parse_uri(uri: str) -> Server | None:
    u = urllib.parse.urlsplit(uri)
    scheme = u.scheme.lower()
    name = (urllib.parse.unquote(u.fragment) if u.fragment else "").strip()
    params = {k: v[0] for k, v in urllib.parse.parse_qs(u.query).items()}
    extra: dict[str, Any] = {}
    if params.get("extra"):
        try:
            extra = json.loads(urllib.parse.unquote(params["extra"]))
        except Exception:
            extra = {}

    if scheme == "hysteria2":
        # hysteria2://auth@host:port?sni=...
        auth = urllib.parse.unquote(u.username or "")
        if u.password:
            auth = f"{auth}:{urllib.parse.unquote(u.password)}"
        return Server(
            scheme=scheme,
            name=name,
            host=u.hostname or "",
            port=u.port or 443,
            secret=auth,
            params=params,
            extra=extra,
        )

    if scheme == "vless":
        return Server(
            scheme=scheme,
            name=name,
            host=u.hostname or "",
            port=u.port or 443,
            secret=urllib.parse.unquote(u.username or ""),
            params=params,
            extra=extra,
        )

    # unsupported schemes are kept out of the generated profile for now
    return None


def _alpn(params: dict[str, str]) -> list[str] | None:
    raw = params.get("alpn", "")
    values = [v.strip() for v in raw.split(",") if v.strip()]
    return values or None


def to_mihomo_proxy(server: Server) -> dict[str, Any]:
    if server.scheme == "hysteria2":
        proxy: dict[str, Any] = {
            "name": server.name,
            "type": "hysteria2",
            "server": server.host,
            "port": server.port,
            "password": server.secret,
            "udp": True,
        }
        if server.params.get("sni"):
            proxy["sni"] = server.params["sni"]
        if server.params.get("insecure") in ("1", "true"):
            proxy["skip-cert-verify"] = True
        if server.params.get("obfs"):
            proxy["obfs"] = server.params["obfs"]
        if server.params.get("obfs-password"):
            proxy["obfs-password"] = server.params["obfs-password"]
        alpn = _alpn(server.params)
        if alpn:
            proxy["alpn"] = alpn
        return proxy

    if server.scheme == "vless":
        proxy = {
            "name": server.name,
            "type": "vless",
            "server": server.host,
            "port": server.port,
            "uuid": server.secret,
            "udp": True,
            "network": server.network,
            "tls": server.security in ("tls", "reality"),
            "client-fingerprint": server.params.get("fp", "chrome"),
        }
        if server.params.get("sni"):
            proxy["servername"] = server.params["sni"]
        if server.params.get("flow"):
            proxy["flow"] = server.params["flow"]
        alpn = _alpn(server.params)
        if alpn:
            proxy["alpn"] = alpn
        if server.security == "reality":
            proxy["reality-opts"] = {
                "public-key": server.params.get("pbk", ""),
                "short-id": server.params.get("sid", ""),
            }
        if server.network == "xhttp":
            opts: dict[str, Any] = {}
            for src, dst in (
                ("path", "path"),
                ("host", "host"),
                ("mode", "mode"),
            ):
                if server.params.get(src):
                    opts[dst] = server.params[src]
            extra_map = {
                "xPaddingKey": "x-padding-key",
                "uplinkDataKey": "uplink-data-key",
                "xPaddingHeader": "x-padding-header",
                "xPaddingMethod": "x-padding-method",
                "uplinkHTTPMethod": "uplink-http-method",
                "xPaddingObfsMode": "x-padding-obfs-mode",
                "xPaddingPlacement": "x-padding-placement",
                "scMaxEachPostBytes": "sc-max-each-post-bytes",
                "uplinkDataPlacement": "uplink-data-placement",
                "scMinPostsIntervalMs": "sc-min-posts-interval-ms",
            }
            for src, dst in extra_map.items():
                if src in server.extra:
                    opts[dst] = server.extra[src]
            if opts:
                proxy["xhttp-opts"] = opts
        return proxy

    raise ValueError(f"unsupported scheme: {server.scheme}")


def redacted(server: Server) -> str:
    return (
        f"{server.scheme:9} {server.name[:38]:38} "
        f"net={server.network:6} sec={server.security:7} host={server.host}"
    )


if __name__ == "__main__":
    import os
    import sys

    url = os.environ.get("VPNSPLIT_SUB_URL")
    if not url:
        print("set VPNSPLIT_SUB_URL", file=sys.stderr)
        raise SystemExit(2)
    servers, headers = parse_subscription(url)
    print(f"servers={len(servers)} userinfo={headers.get('subscription-userinfo', '')}")
    for s in servers:
        if not s.is_placeholder:
            print(redacted(s))
