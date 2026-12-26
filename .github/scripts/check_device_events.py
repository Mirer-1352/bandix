"""Run the packaged Bandix daemon in an empty, disposable Linux network namespace."""

import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.request import urlopen

BRIDGE = "br-test"
MAC = "02:00:00:00:00:02"
ADDRESS = "192.0.2.100"


def run(*args):
    subprocess.run(args, check=True, timeout=10)


class Receiver(BaseHTTPRequestHandler):
    def do_POST(self):
        assert self.path == "/events"
        assert self.headers.get_content_type() == "application/json"
        self.server.event = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.send_response(204)
        self.end_headers()


def expect(server, event, port, previous=None):
    server.event = None
    server.timeout = 45  # Production polling interval is 30 seconds.
    server.handle_request()
    body = server.event
    print("Webhook:", body, flush=True)
    assert body and body["event"] == event
    assert body["mac"] == MAC and body["ip"] == ADDRESS
    assert body["ts_ms"] > 0 and isinstance(body["hostname"], str)
    assert body["uplink"] == port
    if port:
        assert body["connection_type"] == "wired"
    assert body["wifi_channel"] == body["wifi_frequency_mhz"] == 0
    assert body["wifi_band"] == ""
    if previous:
        assert body["previous_uplink"] == previous
    else:
        assert "previous_uplink" not in body


def exercise(binary, data_dir, server):
    run("ip", "link", "add", BRIDGE, "type", "bridge")
    for name in ("lan2", "lan3"):
        run("ip", "link", "add", name, "type", "dummy")
        run("ip", "link", "set", name, "master", BRIDGE)
        run("ip", "link", "set", name, "up")
    run("ip", "addr", "add", "192.0.2.1/24", "dev", BRIDGE)
    run("ip", "link", "set", BRIDGE, "up")
    url = f"http://127.0.0.1:{server.server_port}/events"
    proc = subprocess.Popen([
        binary, "--iface", BRIDGE, "--enable-traffic", "--data-dir", data_dir,
        "--host", "127.0.0.1", "--traffic-event-url", url,
    ])
    try:
        for _ in range(80):
            assert proc.poll() is None, "Daemon failed to start"
            try:
                with urlopen("http://127.0.0.1:8686/api/system/info", timeout=1) as response:
                    version = json.load(response)["data"]["version"]
                break
            except OSError:
                time.sleep(0.25)
        else:
            raise RuntimeError("No response from Bandix")
        assert subprocess.check_output([binary, "--version"], text=True).strip() == f"bandix {version}"
        time.sleep(2)  # Let the startup snapshot finish before introducing the client.
        run("bridge", "fdb", "replace", MAC, "dev", "lan2", "master", "static")
        run("ip", "neigh", "replace", ADDRESS, "lladdr", MAC, "nud", "stale", "dev", BRIDGE)
        run("brctl", "showmacs", BRIDGE)
        expect(server, "online", "lan2")

        run("bridge", "fdb", "replace", MAC, "dev", "lan3", "master", "static")
        run("brctl", "showmacs", BRIDGE)
        expect(server, "uplink_changed", "lan3", "lan2")

        run("bridge", "fdb", "del", MAC, "dev", "lan3", "master")
        run("ip", "neigh", "del", ADDRESS, "dev", BRIDGE)
        expect(server, "offline", "")
        assert proc.poll() is None
    finally:
        if proc.poll() is None:
            proc.send_signal(signal.SIGINT)
            try:
                proc.wait(timeout=15)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
    assert proc.returncode == 0


if __name__ == "__main__":
    if os.path.samefile("/proc/self/ns/net", "/proc/1/ns/net") or os.listdir("/sys/class/net") != ["lo"]:
        sys.exit("Run only inside a fresh network namespace")
    run("ip", "link", "set", "lo", "up")
    with tempfile.TemporaryDirectory() as directory, HTTPServer(("127.0.0.1", 0), Receiver) as receiver:
        exercise(Path(sys.argv[1]).resolve(strict=True), directory, receiver)
