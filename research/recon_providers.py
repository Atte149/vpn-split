"""Test mihomo rule-provider and proxy-provider hot updates."""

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
WORK = Path("/tmp/mihomo-prov")
API = "http://127.0.0.1:19090"
SECRET = "recon-secret"


def api(path: str, method: str = "GET", data: bytes | None = None) -> dict:
    req = urllib.request.Request(
        API + path,
        method=method,
        data=data,
        headers={"Authorization": f"Bearer {SECRET}"},
    )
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


def curl(binary: str = "curl", timeout: int = 20) -> str:
    r = subprocess.run(
        [binary, "-sS", "--max-time", str(timeout), "--socks5-hostname", "127.0.0.1:17890",
         "https://ifconfig.me/ip"],
        capture_output=True, text=True,
    )
    return r.stdout.strip() or f"rc={r.returncode} {r.stderr.strip()[:120]}"


def start(config: dict, extra_files: dict[str, str]) -> subprocess.Popen:
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    shutil.copy2("/usr/bin/curl", WORK / "mycurl")
    for name, content in extra_files.items():
        (WORK / name).write_text(content)
    path = WORK / "config.yaml"
    path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    os.chmod(path, 0o600)
    probe = subprocess.run([str(MIHOMO), "-t", "-d", str(WORK), "-f", str(path)], capture_output=True, text=True, timeout=20)
    if probe.returncode != 0:
        raise RuntimeError(probe.stdout[-800:] + probe.stderr[-800:])
    log = WORK / "log"
    lf = log.open("w")
    proc = subprocess.Popen([str(MIHOMO), "-d", str(WORK), "-f", str(path)], stdout=lf, stderr=subprocess.STDOUT)
    if not wait_api():
        raise RuntimeError("api not up: " + log.read_text()[-1200:])
    return proc


def stop(proc: subprocess.Popen) -> None:
    proc.send_signal(signal.SIGTERM)
    try:
        proc.wait(5)
    except subprocess.TimeoutExpired:
        proc.kill()


def main() -> None:
    servers, _ = parse_subscription(os.environ["VPNSPLIT_SUB_URL"])
    vless = next(x for x in servers if not x.is_placeholder and x.scheme == "vless" and x.network == "tcp" and x.security == "tls")
    hy = next(x for x in servers if not x.is_placeholder and x.scheme == "hysteria2")
    p1 = to_mihomo_proxy(vless); p1["name"] = "p1"
    p2 = to_mihomo_proxy(hy); p2["name"] = "p2"

    base = {
        "mixed-port": 17890,
        "allow-lan": False,
        "mode": "rule",
        "log-level": "info",
        "find-process-mode": "always",
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "dns": {"enable": False},
        "proxies": [p1],
        "rule-providers": {},
        "proxy-providers": {},
        "proxy-groups": [],
        "rules": [],
        "sub-rules": {},
    }

    # --- rule provider (domain) ---
    rp = base | {
        "rule-providers": {
            "learned": {"type": "file", "behavior": "domain", "path": "./learned.yaml"},
        },
        "rules": ["RULE-SET,learned,p1", "MATCH,DIRECT"],
    }
    proc = start(rp, {"learned.yaml": "payload:\n  - example.org\n"})
    try:
        print("RP before:", curl())
        (WORK / "learned.yaml").write_text("payload:\n  - example.org\n  - ifconfig.me\n")
        api("/providers/rules/learned", "PUT")
        time.sleep(0.3)
        print("RP after:", curl())
        print("RP providers:", json.dumps(api("/providers/rules"), ensure_ascii=False)[:600])
    finally:
        stop(proc)

    # --- rule provider (classical, process) used as SUB-RULE condition ---
    app = base | {
        "rule-providers": {
            "apps": {"type": "file", "behavior": "classical", "path": "./apps.yaml"},
        },
        "rules": ["SUB-RULE,(RULE-SET,apps),vpn", "MATCH,DIRECT"],
        "sub-rules": {"vpn": ["MATCH,p1"]},
    }
    proc = start(app, {"apps.yaml": "payload:\n  - PROCESS-NAME,mycurl\n"})
    try:
        print("APP curl:", curl())
        print("APP mycurl:", curl(str(WORK / "mycurl")))
        (WORK / "apps.yaml").write_text("payload:\n  - PROCESS-NAME,curl\n")
        api("/providers/rules/apps", "PUT")
        time.sleep(0.3)
        print("APP after update curl:", curl())
        print("APP after update mycurl:", curl(str(WORK / "mycurl")))
    finally:
        stop(proc)

    # --- proxy provider (file) + url-test group ---
    pp = base | {
        "proxies": [],
        "proxy-providers": {
            "servers": {"type": "file", "path": "./servers.yaml", "health-check": {"enable": True, "url": "https://www.gstatic.com/generate_204", "interval": 30}},
        },
        "proxy-groups": [{"name": "auto", "type": "url-test", "use": ["servers"], "url": "https://www.gstatic.com/generate_204", "interval": 30}],
        "rules": ["MATCH,auto"],
    }
    servers_yaml = yaml.safe_dump({"proxies": [p1]}, allow_unicode=True, sort_keys=False)
    proc = start(pp, {"servers.yaml": servers_yaml})
    try:
        print("PP p1:", curl())
        (WORK / "servers.yaml").write_text(yaml.safe_dump({"proxies": [p2]}, allow_unicode=True, sort_keys=False))
        api("/providers/proxies/servers", "PUT")
        time.sleep(1.0)
        print("PP p2:", curl())
        print("PP proxies:", json.dumps(api("/providers/proxies/servers"), ensure_ascii=False)[:700])
    finally:
        stop(proc)
        shutil.rmtree(WORK, ignore_errors=True)


if __name__ == "__main__":
    main()
