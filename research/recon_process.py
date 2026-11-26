"""Isolate mihomo process matching behaviour."""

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
WORK = Path("/tmp/mihomo-proc")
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


def run(binary: str, args: list[str], timeout: int = 20) -> str:
    r = subprocess.run([binary, "-sS", "--max-time", str(timeout), *args], capture_output=True, text=True)
    return (r.stdout.strip() or f"rc={r.returncode} err={r.stderr.strip()[:120]}")


def case(name: str, rules: list[str], sub_rules: dict | None = None, find_mode: str = "always") -> dict:
    shutil.rmtree(WORK, ignore_errors=True)
    WORK.mkdir(parents=True)
    shutil.copy2("/usr/bin/curl", WORK / "mycurl")
    config = {
        "mixed-port": 17890,
        "allow-lan": False,
        "mode": "rule",
        "log-level": "info",
        "find-process-mode": find_mode,
        "external-controller": "127.0.0.1:19090",
        "secret": SECRET,
        "dns": {"enable": False},
        "proxies": [PROXY],
        "rules": rules,
    }
    if sub_rules:
        config["sub-rules"] = sub_rules
    path = WORK / "config.yaml"
    path.write_text(yaml.safe_dump(config, allow_unicode=True, sort_keys=False))
    os.chmod(path, 0o600)
    probe = subprocess.run([str(MIHOMO), "-t", "-d", str(WORK), "-f", str(path)], capture_output=True, text=True, timeout=20)
    if probe.returncode != 0:
        return {"case": name, "error": probe.stdout[-500:] + probe.stderr[-500:]}
    log = WORK / "log"
    with log.open("w") as lf:
        proc = subprocess.Popen([str(MIHOMO), "-d", str(WORK), "-f", str(path)], stdout=lf, stderr=subprocess.STDOUT)
    try:
        if not wait_api():
            return {"case": name, "error": "api not up: " + log.read_text()[-800:]}
        curl_ip = run("curl", ["--socks5-hostname", "127.0.0.1:17890", "https://ifconfig.me/ip"])
        my_ip = run(str(WORK / "mycurl"), ["--socks5-hostname", "127.0.0.1:17890", "https://ifconfig.me/ip"])
        rules = api("/rules")
        return {"case": name, "curl": curl_ip, "mycurl": my_ip, "rules": rules.get("rules")}
    finally:
        proc.send_signal(signal.SIGTERM)
        try:
            proc.wait(5)
        except subprocess.TimeoutExpired:
            proc.kill()
        shutil.rmtree(WORK, ignore_errors=True)


def main() -> None:
    global PROXY
    servers, _ = parse_subscription(os.environ["VPNSPLIT_SUB_URL"])
    s = next(x for x in servers if not x.is_placeholder and x.scheme == "vless" and x.network == "tcp" and x.security == "tls")
    PROXY = to_mihomo_proxy(s)
    PROXY["name"] = "p1"
    proxy_ip = "proxy"
    print("cases:")
    for name, rules, subs, mode in [
        ("top-process-name", ["PROCESS-NAME,curl,p1", "MATCH,DIRECT"], None, "always"),
        ("top-process-name-mycurl", ["PROCESS-NAME,mycurl,p1", "MATCH,DIRECT"], None, "always"),
        ("top-process-regex", ["PROCESS-NAME-REGEX,^mycurl$,p1", "MATCH,DIRECT"], None, "always"),
        ("top-process-regex-curl", ["PROCESS-NAME-REGEX,^curl$,p1", "MATCH,DIRECT"], None, "always"),
        ("subrule-process-name", ["SUB-RULE,(PROCESS-NAME,mycurl),vpn", "MATCH,DIRECT"], {"vpn": ["MATCH,p1"]}, "always"),
        ("subrule-process-regex", ["SUB-RULE,(PROCESS-NAME-REGEX,^mycurl$),vpn", "MATCH,DIRECT"], {"vpn": ["MATCH,p1"]}, "always"),
        ("top-process-name-strict", ["PROCESS-NAME,mycurl,p1", "MATCH,DIRECT"], None, "strict"),
    ]:
        print(json.dumps(case(name, rules, subs, mode), ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
