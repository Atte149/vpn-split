"""Check how proxy-provider updates affect proxy-group membership."""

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

import yaml

sys.path.insert(0, str(Path(__file__).parent))
from subparse import parse_subscription, to_mihomo_proxy  # noqa: E402

MIHOMO = Path(__file__).parent / "mihomo"
WORK = Path("/tmp/mihomo-group")
API = "http://127.0.0.1:19090"
SECRET = "recon-secret"


def api(path: str, method: str = "GET", data: bytes | None = None) -> dict:
    req = urllib.request.Request(API + path, method=method, data=data, headers={"Authorization": f"Bearer {SECRET}"})
    with urllib.request.urlopen(req, timeout=10) as r:
        body = r.read()
        return json.loads(body) if body else {}


def wait_api(timeout: float = 15.0) -> bool:
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            api("/version")
            return True
        except Exception:
            time.sleep(0.2)
    return False


def curl(timeout: int = 20) -> str:
    r = subprocess.run(
        ["curl", "-sS", "--max-time", str(timeout), "--socks5-hostname", "127.0.0.1:17890",
         "https://ifconfig.me/ip"],
        capture_output=True, text=True,
    )
    return r.stdout.strip() or f"rc={r.returncode} {r.stderr.strip()[:120]}"


def group(name: str) -> dict:
    data = api(f"/proxies/{name}")
    return {"now": data.get("now"), "all": data.get("all"), "type": data.get("type")}


def main() -> None:
    servers, _ = parse_subscription(os.environ["VPNSPLIT_SUB_URL"])
    vless = next(x for x in servers if not x.is_placeholder and x.scheme == "vless" and x.network == "tcp" and x.security == "tls")
    hy = next(x for x in servers if not x.is_placeholder and x.scheme == "hysteria2")
    p1 = to_mihomo_proxy(vless); p1["name"] = "p1"
    p2 = to_mihomo_proxy(hy); p2["name"] = "p2"

    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    config = {
        "mixed-port": 17890,
        "allow-lan": False,
        "mode": "rule",
        "log-level": "info",
        "find-process-mode": "always",
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "dns": {"enable": False},
        "proxies": [],
        "proxy-providers": {
            "servers": {
                "type": "file",
                "path": "./servers.yaml",
                "health-check": {"enable": True, "url": "https://www.gstatic.com/generate_204", "interval": 10},
            }
        },
        "proxy-groups": [
            {"name": "auto", "type": "url-test", "use": ["servers"], "url": "https://www.gstatic.com/generate_204", "interval": 10},
            {"name": "manual", "type": "select", "use": ["servers"]},
        ],
        "rules": ["MATCH,auto"],
    }
    (WORK / "servers.yaml").write_text(yaml.safe_dump({"proxies": [p1]}, allow_unicode=True, sort_keys=False))
    path = WORK / "config.yaml"
    path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    probe = subprocess.run([str(MIHOMO), "-t", "-d", str(WORK), "-f", str(path)], capture_output=True, text=True, timeout=20)
    print("validate rc", probe.returncode, probe.stdout[-200:], probe.stderr[-200:])
    log = WORK / "log"
    lf = log.open("w")
    proc = subprocess.Popen([str(MIHOMO), "-d", str(WORK), "-f", str(path)], stdout=lf, stderr=subprocess.STDOUT)
    try:
        assert wait_api()
        print("start auto:", group("auto"), "manual:", group("manual"))
        print("start curl:", curl())
        (WORK / "servers.yaml").write_text(yaml.safe_dump({"proxies": [p2]}, allow_unicode=True, sort_keys=False))
        api("/providers/proxies/servers", "PUT")
        for i in range(8):
            time.sleep(1)
            print(f"after {i+1}s auto:", group("auto"), "manual:", group("manual"), "curl:", curl())
        print("force health:", api("/group/auto/delay?url=https%3A%2F%2Fwww.gstatic.com%2Fgenerate_204&timeout=5000"))
        time.sleep(1)
        print("after health auto:", group("auto"), "curl:", curl())
        api("/proxies/manual", "PUT", json.dumps({"name": "p2"}).encode())
        print("manual selected p2, curl:", curl())
        # full reload with same file
        api("/configs?force=true", "PUT", json.dumps({"path": str(path), "payload": ""}).encode())
        time.sleep(1)
        print("after full reload auto:", group("auto"), "manual:", group("manual"), "curl:", curl())
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        print("log tail:", "\n".join(log.read_text(errors="replace").splitlines()[-10:]))
        shutil.rmtree(WORK, ignore_errors=True)


if __name__ == "__main__":
    main()
