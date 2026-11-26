"""Mihomo rule/process/API reconnaissance.

Run with VPNSPLIT_SUB_URL=... VPNSPLIT_HWID=...
"""

from __future__ import annotations

import json
import os
import shutil
import signal
import subprocess
import sys
import threading
import time
import urllib.request
from pathlib import Path

import yaml

sys.path.insert(0, str(Path(__file__).parent))
from subparse import parse_subscription, to_mihomo_proxy  # noqa: E402

MIHOMO = Path(__file__).parent / "mihomo"
WORK = Path("/tmp/mihomo-rules")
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


def curl(args: list[str], timeout: int = 25) -> subprocess.CompletedProcess:
    return subprocess.run(["curl", "-sS", "--max-time", str(timeout), *args], capture_output=True, text=True)


def run_bin(binary: Path, args: list[str], timeout: int = 25) -> subprocess.CompletedProcess:
    return subprocess.run([str(binary), "-sS", "--max-time", str(timeout), *args], capture_output=True, text=True)


def main() -> None:
    url = os.environ["VPNSPLIT_SUB_URL"]
    servers, _ = parse_subscription(url)
    server = next(
        s for s in servers
        if not s.is_placeholder and s.scheme == "vless" and s.network == "tcp" and s.security == "tls"
    )
    proxy = to_mihomo_proxy(server)
    proxy["name"] = "p1"
    dead = {"name": "dead", "type": "socks5", "server": "127.0.0.1", "port": 1}

    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    config = {
        "mixed-port": 17890,
        "allow-lan": False,
        "mode": "rule",
        "log-level": "info",
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "dns": {"enable": False},
        "proxies": [proxy, dead],
        "rules": [
            "SUB-RULE,(PROCESS-NAME-REGEX,^mycurl$),vpn-apps",
            "DOMAIN,example.com,dead",
            "MATCH,DIRECT",
        ],
        "sub-rules": {"vpn-apps": ["MATCH,p1"]},
    }
    config_path = WORK / "config.yaml"
    config_path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    os.chmod(config_path, 0o600)
    shutil.copy2("/usr/bin/curl", WORK / "mycurl")

    log_path = WORK / "mihomo.log"
    with log_path.open("w") as log_file:
        proc = subprocess.Popen(
            [str(MIHOMO), "-d", str(WORK), "-f", str(config_path)],
            stdout=log_file,
            stderr=subprocess.STDOUT,
        )
    try:
        assert wait_api(), "mihomo API did not start"
        print("direct curl:", curl(["--socks5-hostname", "127.0.0.1:17890", "https://ifconfig.me/ip"]).stdout.strip())
        print("mycurl:", run_bin(WORK / "mycurl", ["--socks5-hostname", "127.0.0.1:17890", "https://ifconfig.me/ip"]).stdout.strip())

        # capture /connections during a slow request
        slow = subprocess.Popen(
            ["curl", "-sS", "--max-time", "12", "--socks5-hostname", "127.0.0.1:17890",
             "https://httpbin.org/delay/4"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        connections = None
        for _ in range(40):
            time.sleep(0.25)
            data = api("/connections")
            if data.get("connections"):
                connections = data
                break
        slow.kill()
        print("connections:", json.dumps(connections, ensure_ascii=False, indent=2)[:4000] if connections else "none")

        # capture /logs while making a deliberately failing request
        log_stream = WORK / "api-logs.txt"
        streamer = subprocess.Popen(
            ["curl", "-sN", "--max-time", "8", "-H", f"Authorization: Bearer {SECRET}",
             f"{API}/logs?level=info"],
            stdout=log_stream.open("w"),
            stderr=subprocess.DEVNULL,
        )
        time.sleep(0.5)
        failed = curl(["--socks5-hostname", "127.0.0.1:17890", "https://example.com"], timeout=10)
        time.sleep(2)
        streamer.kill()
        print("failed curl rc:", failed.returncode, "err:", failed.stderr.strip()[:200])
        print("api logs tail:")
        print("\n".join(log_stream.read_text(errors="replace").splitlines()[-10:]))

        print("rules:", json.dumps(api("/rules"), ensure_ascii=False)[:1200])
        print("providers/rules:", json.dumps(api("/providers/rules"), ensure_ascii=False)[:800])
        print("providers/proxies:", json.dumps(api("/providers/proxies"), ensure_ascii=False)[:800])
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        print("mihomo log tail:")
        print("\n".join(log_path.read_text(errors="replace").splitlines()[-8:]))
        shutil.rmtree(WORK, ignore_errors=True)


if __name__ == "__main__":
    main()
