"""Verify that deepseek.com is always DIRECT in mihomo.

Uses DoH via 1.1.1.1 to avoid the host's fake-IP DNS (the current WG
connection returns 198.18.x.x for everything).
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import time
import urllib.parse
import urllib.request
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).parent))
from subparse import parse_uri, to_mihomo_proxy  # noqa: E402

MIHOMO = Path(__file__).parent / "mihomo"
WORK = Path("/tmp/deepseek-direct")
API = "http://127.0.0.1:19090"
SECRET = "deepseek-test"
DOH = "https://1.1.1.1/dns-query"
DOH_DIRECT = DOH + "#DIRECT"


def doh_a(name: str) -> str:
    url = f"{DOH}?name={name}&type=A"
    out = subprocess.run(
        ["curl", "-sS", "--max-time", "15", "-H", "accept: application/dns-json", url],
        capture_output=True, text=True, check=True,
    ).stdout
    data = json.loads(out)
    for ans in data.get("Answer", []):
        if ans.get("type") == 1:
            return ans["data"]
    raise RuntimeError(f"no A record for {name}: {out[:300]}")


def fetch_subscription(url: str) -> str:
    host = urllib.parse.urlparse(url).hostname
    ip = doh_a(host)
    r = subprocess.run(
        [
            "curl", "-sS", "--max-time", "30", "--resolve", f"{host}:443:{ip}",
            "-H", "User-Agent: Incy/3.2.2",
            "-H", f"x-hwid: {os.environ['VPNSPLIT_HWID']}",
            "-H", "x-device-os: linux",
            "-H", "x-ver-os: Fedora 44",
            "-H", "x-device-model: pc",
            "-H", "x-app-version: 3.2.2",
            url,
        ],
        capture_output=True, text=True, check=True,
    )
    return r.stdout


def api(path: str) -> dict:
    req = urllib.request.Request(API + path, headers={"Authorization": f"Bearer {SECRET}"})
    with urllib.request.urlopen(req, timeout=5) as r:
        return json.loads(r.read() or b"{}")


def wait_api(timeout: float = 15.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            api("/version")
            return True
        except Exception:
            time.sleep(0.2)
    return False


def main() -> None:
    url = os.environ["VPNSPLIT_SUB_URL"]
    raw = fetch_subscription(url)
    import base64

    text = base64.b64decode(raw, validate=False).decode("utf-8", "replace") if "://" not in raw else raw
    servers = [s for s in (parse_uri(line.strip()) for line in text.splitlines() if "://" in line) if s]
    real = [s for s in servers if not s.is_placeholder]
    hy = next(s for s in real if s.scheme == "hysteria2")
    proxy = to_mihomo_proxy(hy)
    proxy["name"] = "srv-01"

    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    config = {
        "mixed-port": 17890,
        "allow-lan": False,
        "bind-address": "127.0.0.1",
        "mode": "rule",
        "log-level": "info",
        "find-process-mode": "always",
        "ipv6": False,
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "dns": {
            "enable": True,
            "listen": "127.0.0.1:1053",
            "ipv6": False,
            "enhanced-mode": "redir-host",
            "respect-rules": True,
            "default-nameserver": ["1.1.1.1", "8.8.8.8"],
            "proxy-server-nameserver": [DOH_DIRECT],
            "direct-nameserver": [DOH_DIRECT],
            "nameserver": [DOH_DIRECT],
            "nameserver-policy": {
                "+.deepseek.com": [DOH_DIRECT],
                "+.deepseek.ai": [DOH_DIRECT],
            },
        },
        "proxies": [proxy],
        "rules": [
            "DOMAIN-SUFFIX,deepseek.com,DIRECT",
            "DOMAIN-SUFFIX,deepseek.ai,DIRECT",
            "MATCH,srv-01",
        ],
    }
    config_path = WORK / "config.yaml"
    config_path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    os.chmod(config_path, 0o600)

    probe = subprocess.run(
        [str(MIHOMO), "-t", "-d", str(WORK), "-f", str(config_path)],
        capture_output=True, text=True, timeout=30,
    )
    print("validate rc:", probe.returncode)
    if probe.returncode != 0:
        print((probe.stdout + probe.stderr)[-1200:])
        return

    log = WORK / "mihomo.log"
    with log.open("w") as lf:
        proc = subprocess.Popen(
            [str(MIHOMO), "-d", str(WORK), "-f", str(config_path)],
            stdout=lf, stderr=subprocess.STDOUT,
        )
    try:
        if not wait_api():
            print("mihomo API did not start")
            print(log.read_text()[-2000:])
            return

        print("dns api.deepseek.com:",
              api("/dns/query?name=api.deepseek.com&type=A").get("Answer", [])[:2])
        print("dns ifconfig.me:",
              api("/dns/query?name=ifconfig.me&type=A").get("Answer", [])[:2])

        def curl(url: str) -> subprocess.CompletedProcess:
            return subprocess.run(
                ["curl", "-sS", "--max-time", "20", "--socks5-hostname", "127.0.0.1:17890",
                 "-o", "/dev/null", "-w", "%{http_code}", url],
                capture_output=True, text=True,
            )

        ds = curl("https://api.deepseek.com/")
        print("deepseek status:", ds.stdout.strip(), ds.stderr.strip()[:100])
        ifc = curl("https://ifconfig.me/ip")
        print("ifconfig status:", ifc.stdout.strip(), ifc.stderr.strip()[:100])

        print("rules:", json.dumps(api("/rules"), ensure_ascii=False, indent=1)[:2500])
        print("providers:", json.dumps(api("/providers/proxies"), ensure_ascii=False)[:500])
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        print("log tail:")
        print("\n".join(log.read_text(errors="replace").splitlines()[-14:]))
        shutil.rmtree(WORK, ignore_errors=True)


if __name__ == "__main__":
    main()
