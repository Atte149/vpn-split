"""Live mihomo proxy tests against the real subscription.

Run with VPNSPLIT_SUB_URL=... python3 research/recon_proxy.py
Credentials stay in /tmp and are removed at the end.
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))
from subparse import parse_subscription, to_mihomo_proxy  # noqa: E402

MIHOMO = Path(__file__).parent / "mihomo"
WORK = Path("/tmp/mihomo-recon")
API = "http://127.0.0.1:19090"
SECRET = "recon-secret"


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


def run_case(name: str, proxy: dict) -> dict:
    case = WORK / name
    shutil.rmtree(case, ignore_errors=True)
    case.mkdir(parents=True)
    config = {
        "mixed-port": 17890,
        "allow-lan": False,
        "mode": "rule",
        "log-level": "info",
        "ipv6": False,
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "profile": {"store-selected": True},
        "dns": {"enable": False},
        "proxies": [proxy],
        "rules": [f"MATCH,{proxy['name']}"],
    }
    config_path = case / "config.yaml"
    import yaml

    config_path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    os.chmod(config_path, 0o600)

    probe = subprocess.run(
        [str(MIHOMO), "-t", "-d", str(case), "-f", str(config_path)],
        capture_output=True,
        text=True,
        timeout=20,
    )
    if probe.returncode != 0:
        return {"name": name, "stage": "validate", "error": probe.stdout + probe.stderr}

    log_path = case / "mihomo.log"
    with log_path.open("w") as log_file:
        proc = subprocess.Popen(
            [str(MIHOMO), "-d", str(case), "-f", str(config_path)],
            stdout=log_file,
            stderr=subprocess.STDOUT,
        )
    try:
        if not wait_api():
            return {"name": name, "stage": "start", "error": log_path.read_text()[-2000:]}
        result = subprocess.run(
            [
                "curl", "-sS", "--max-time", "25",
                "--socks5-hostname", "127.0.0.1:17890",
                "https://ifconfig.me/ip",
            ],
            capture_output=True,
            text=True,
        )
        out = {
            "name": name,
            "stage": "done",
            "curl_rc": result.returncode,
            "exit_ip": result.stdout.strip(),
            "curl_err": result.stderr.strip()[:300],
        }
        try:
            proxies = api("/proxies")
            out["proxy_alive"] = proxies.get("proxies", {}).get(proxy["name"], {}).get("alive")
        except Exception as exc:
            out["proxy_alive_error"] = str(exc)
        return out
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        out["log_tail"] = log_path.read_text(errors="replace").splitlines()[-6:]


def main() -> None:
    url = os.environ.get("VPNSPLIT_SUB_URL")
    if not url:
        print("set VPNSPLIT_SUB_URL", file=sys.stderr)
        raise SystemExit(2)
    servers, headers = parse_subscription(url)
    print(f"subscription servers={len(servers)} userinfo={headers.get('subscription-userinfo', '')}")

    def pick(pred):
        for s in servers:
            if not s.is_placeholder and pred(s):
                return s
        return None

    cases = [
        ("hysteria2", pick(lambda s: s.scheme == "hysteria2")),
        ("vless-tls", pick(lambda s: s.scheme == "vless" and s.network == "tcp" and s.security == "tls")),
        ("vless-xhttp", pick(lambda s: s.scheme == "vless" and s.network == "xhttp")),
    ]
    results = []
    for name, server in cases:
        if server is None:
            results.append({"name": name, "stage": "pick", "error": "not found"})
            continue
        print(f"--- {name}: {server.name} {server.host}:{server.port} net={server.network} sec={server.security}")
        results.append(run_case(name, to_mihomo_proxy(server)))
    print(json.dumps(results, indent=2, ensure_ascii=False))
    shutil.rmtree(WORK, ignore_errors=True)


if __name__ == "__main__":
    main()
