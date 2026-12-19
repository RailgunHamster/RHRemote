"""Exercise the installed Ubuntu packages on Xvfb in a loopback-only network namespace."""
import base64
import contextlib
import http.client
import json
import os
from pathlib import Path
import runpy
import secrets
import socket
import ssl
import subprocess
import sys
import tempfile
import time


SERVER = Path("/usr/lib/rhremote/server")
ADDRESS = "127.0.0.2"  # Keep 127.0.0.1 free for the client's local-device check.


def wait_for(label, probe, timeout=25):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            result = probe()
            if result:
                return result
        except (ConnectionError, FileNotFoundError):
            pass
        time.sleep(0.2)
    raise RuntimeError(f"Timed out waiting for {label}")


def request(connection, path, authorization, body=None, **headers):
    headers.update({"Authorization": authorization, "Content-Type": "application/json"})
    with contextlib.closing(connection):
        connection.request("POST" if body else "GET", path, json.dumps(body) if body else None, headers)
        response = connection.getresponse()
        if response.status != 200:
            raise RuntimeError(f"{path} returned HTTP {response.status}")
        return json.loads(response.read())


@contextlib.contextmanager
def process(args, log, **variables):
    with log.open("w") as stream:
        child = subprocess.Popen(args, env={**os.environ, **variables}, stdout=stream, stderr=stream)
        try:
            yield child
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    child.kill()
                    child.wait()


def smoke(home):
    runtime = home / "run"
    runtime.mkdir(mode=0o700)
    os.environ.update(HOME=str(home), XDG_RUNTIME_DIR=str(runtime), XDG_SESSION_TYPE="x11",
                      XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "data"))
    launcher = runpy.run_path("/usr/bin/rhremote-server")
    inventory = json.loads(subprocess.check_output([SERVER / "RHRemoteDisplay"]))
    if not any(row["available"] for row in inventory["displays"]):
        raise RuntimeError("No active X11 output")

    directory = launcher["prepare"]()
    config = directory / "sunshine.conf"
    template = config.read_text().replace("address_family = both", "address_family = ipv4")
    config.write_text(template.replace("capture = x11\n", "") + f"bind_address = {ADDRESS}\n"
                      "encoder = software\nmouse = disabled\ngamepad = disabled\n")
    password = secrets.token_hex(32)
    token = secrets.token_hex(32)
    subprocess.run([SERVER / "sunshine", config, "--creds", "fixture", password],
                   stdout=subprocess.DEVNULL, check=True)

    def web(path, body=None):
        context = ssl.create_default_context(cafile=directory / "credentials/cacert.pem")
        context.check_hostname = False  # Trust only this fixture's self-signed certificate.
        https = http.client.HTTPSConnection(ADDRESS, 47990, context=context, timeout=5)
        auth = base64.b64encode(f"fixture:{password}".encode()).decode()
        headers = {"X-CSRF-Token": web("csrf-token")["csrf_token"]} if body else {}
        return request(https, "/api/" + path, "Basic " + auth, body, **headers)

    def client(action=None, **args):
        connection = http.client.HTTPConnection("127.0.0.1", 39788, timeout=5)
        body = {"id": action, "args": args} if action else None
        result = request(connection, "/v1/action" if action else "/v1/state", "Bearer " + token, body)
        if not result["ok"]:
            raise RuntimeError(f"Client action failed: {action}")
        return result.get("state")

    with process(["rhremote-server", "run"], home / "host.log"):
        wait_for("Sunshine Web UI", lambda: web("pin"))
        # Give the client its own X server so only remote input can reach xev.
        with process(["xvfb-run", "-a", "rhremote"], home / "client.log", RHREMOTE_CONTROL_PORT="39788",
                     RHREMOTE_CONTROL_TOKEN=token, XDG_CONFIG_HOME=str(home / "client"),
                     LIBGL_ALWAYS_SOFTWARE="1", QT_QUICK_BACKEND="software", SDL_AUDIODRIVER="dummy") as ui:
            wait_for("Slint client", lambda: client()["platform"] == "linux")
            client("device.add.open")
            client("device.add.submit", address=ADDRESS)
            device = wait_for("device lookup", lambda: client()["devices"])[0]
            uuid = device["uuid"]
            client("device.pair", uuid=uuid)
            pairing = wait_for("pending pairing", lambda: web("pin")["pairings"])[0]
            pin = wait_for("client PIN", lambda: client().get("pairPin"))
            if not web("pin", {"pairing_id": pairing["id"], "pin": pin, "name": "UbuntuTest"})["status"]:
                raise RuntimeError("Sunshine rejected the pairing")
            wait_for("paired device", lambda: client()["devices"][0]["paired"])
            client("device.settings.open", uuid=uuid)
            for key, value in {"decoder": "software", "codec": "H.264", "width": 1280,
                               "height": 720, "fps": 30, "audioEnabled": False}.items():
                client("settings.set", key=key, value=value)
            client("settings.save")
            client("device.connect", uuid=uuid)
            wait_for("first frame", lambda: client()["connection"]["firstFrame"], timeout=45)
            events = home / "events.log"
            with process(["stdbuf", "-oL", "xev", "-root", "-event", "keyboard"], events):
                time.sleep(0.5)
                client("stream.shortcut", shortcut="arrow-up")
                wait_for("XTest key release", lambda: "KeyRelease" in events.read_text(), timeout=5)
                if events.read_text().count("keysym 0xff52, Up") != 2:
                    raise RuntimeError("Expected an Up key press and release on the server")
                wait_for("idle client", lambda: not client()["controlAction"]["busy"])
                client("stream.keyboard.floating.set", enabled=True)
                client("stream.keyboard.press", key="shift-right")
                wait_for("selected Shift", lambda: client()["keyboardModifiers"] == ["shift"])
                client("stream.keyboard.press", key="digit-1")
                wait_for("Shift+1 on host", lambda: "keysym 0x21, exclam" in events.read_text(), timeout=5)
                wait_for("one-shot reset", lambda: not client()["keyboardModifiers"] and
                         not client()["controlAction"]["busy"])
                client("stream.keyboard.press", key="digit-1")
                wait_for("unshifted 1 on host", lambda: events.read_text().count("keysym 0x31, 1") >= 2, timeout=5)
            client("stream.disconnect")
            wait_for("disconnect", lambda: not client()["streaming"] and not client()["connecting"])
            client("window.close")
            if ui.wait(timeout=10) != 0:
                raise RuntimeError("Client did not exit normally")
    print("PASS: X11, discovery, pairing, H.264 software first frame, XTest arrow, Shift+1 and one-shot reset, disconnect and exit")


if __name__ == "__main__":
    if os.geteuid() == 0 or {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise SystemExit("Run as an ordinary user in a fresh loopback-only network namespace.")
    if os.access("/dev/uinput", os.W_OK) or any(k.startswith("RHREMOTE_") for k in os.environ):
        raise SystemExit("Use an isolated XTest fixture without uinput access or RHREMOTE_* variables.")
    if len(sys.argv) == 1:
        os.execvp("xvfb-run", ["xvfb-run", "-a", "-s", "-screen 0 1280x720x24 -nolisten tcp",
                                "python3", __file__, "--xvfb"])
    if sys.argv[1:] != ["--xvfb"] or not os.environ.get("DISPLAY"):
        raise SystemExit("Run test-linux-stream.py without arguments.")
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="rhremote-stream-") as folder:
        smoke(Path(folder))
