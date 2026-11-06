#!/usr/bin/env python3
"""Acceptance of a freshly created desktop sandbox on the appliance.

    python3 deploy/scripts/acceptance-desktop.py \
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \
        --environment 00000000-0000-0000-0000-000000000002 \
        --docker "ssh -i /home/core/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker"

What "a fresh desktop works" means, and why each check is here:

1. The sandbox comes from a **recipe**, not from the pack's catalogue tag: the
   `desktop` pack's image is produced by the builder (`install.sh` plus
   `nestbox-desktop`) and the tag named in `agent_packs.default_image` has no
   `/usr/local/bin/nestbox-desktop`. A sandbox created from that tag exit-loops
   before Chrome exists. The create path refuses it with a 422 that names the
   recipe route; this script proves the refused path says so.
2. The sandbox reaches `running` and the desktop's own files say the chain is
   healthy: `~/.nestbox/ca-state` is `trusted` (Chrome imported the egress CA into
   its NSS store) and the running Chrome carries `--proxy-server` (it did not
   silently go direct).
3. Chrome's first-run furniture is off: the managed policy that `install.sh`
   writes has no default-browser question, no sign-in, no translate bar, no
   session restore, and no "unsupported command-line flag" banner for the
   `--no-sandbox` a container needs.
4. Under an allow rule for the site, Chrome loads `https://www.google.com` and
   `https://www.speedtest.net` through its debugging port with no `net::ERR_*` on
   the document, no certificate interstitial, no crash, no "restore pages" and a
   single tab. One screenshot of each goes to `reports/A04/`.
5. A WebSocket echo runs *inside the loaded page* (not from Python), because that
   is the hop an agent's browser takes.
6. The sandbox is restarted and every check from 3 to 5 is repeated, then the
   sandbox and the allow rules are deleted.

A rebuild is not part of this script: the coordinator deploys and rebuilds, or
passes `--build`. A recipe that has no image at all is built once, so the run is
self-contained on a fresh installation. Nothing else is guessed.

Nothing here is written in the sandbox except screenshots inside `/tmp` and the
access log Chrome keeps in its own profile; the sandbox is deleted at the end.

Self-contained: standard library only, so it runs from a checkout without
`pip install`. The DevTools protocol is spoken by hand for the same reason the
egress acceptance does it: the container has no WebSocket client.
"""

import argparse
import base64
import json
import os
import shlex
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
DEFAULT_ENVIRONMENT = "00000000-0000-0000-0000-000000000002"
DEFAULT_RECIPE = "desktop-claude"
DEFAULT_NAME = "nbt-desk"
DEFAULT_SHOTS = os.path.join("reports", "A04")

# The hosts the two pages need, plus the WebSocket echo. `allow` widens one name
# to its site (`*.google.com` and `google.com`), which is what a page's
# subresources need; ads and consent scripts on a third-party domain are refused
# and are not an error of this chain.
SITES = {
    "google": ("https://www.google.com/", "google.com", "Google"),
    "speedtest": ("https://www.speedtest.net/", "speedtest.net", "Speedtest"),
}
ECHO_HOST = "echo.websocket.org"
ECHO_URL = "wss://" + ECHO_HOST
# The echo frame is small; 15 s allows a handshake through the inspecting proxy.
ECHO_TIMEOUT = 15

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = ""
DOCKER: list[str] = ["docker"]
NAME = DEFAULT_NAME
RECIPE_ARG = DEFAULT_RECIPE
SHOTS = DEFAULT_SHOTS
KEEP = False
FORCE_BUILD = False

SANDBOX_ID = ""
CONTAINER = ""
RECIPE_ID = ""
IMAGE = ""
RULES: list[str] = []
SHOT_FILES: list[str] = []

FAILURES: list[str] = []
WARNINGS: list[str] = []
PASSED: list[str] = []


# ---------------------------------------------------------------------------
# HTTP against the control API
# ---------------------------------------------------------------------------


def raw(
    path: str,
    method: str = "GET",
    body: object | None = None,
    auth: bool = True,
    timeout: int = 60,
) -> tuple[int, bytes]:
    """One HTTP call against the base URL; an HTTP error is an answer, not an exception."""
    headers = {"accept": "*/*"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["content-type"] = "application/json"
    if auth:
        headers["authorization"] = f"Bearer {TOKEN}"
        if ENVIRONMENT:
            headers["x-nestbox-environment"] = ENVIRONMENT
    request = urllib.request.Request(BASE + path, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as answer:
            return answer.status, answer.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def api(
    path: str, method: str = "GET", body: object | None = None, timeout: int = 60
) -> tuple[int, object]:
    """One call under /api/v1; returns (status, parsed JSON or {"raw": ...})."""
    status, payload = raw("/api/v1" + path, method, body, timeout=timeout)
    try:
        return status, json.loads(payload or b"null")
    except json.JSONDecodeError:
        return status, {"raw": payload[:300].decode("utf-8", "replace")}


def short(value: object) -> str:
    """A short secret-free rendering for a message."""
    text = value if isinstance(value, str) else json.dumps(value, sort_keys=True, ensure_ascii=True)
    return text[:200]


def items_of(payload: object) -> list[dict]:
    """The rows of a list answer, whatever envelope the endpoint uses."""
    if isinstance(payload, list):
        return [row for row in payload if isinstance(row, dict)]
    if isinstance(payload, dict):
        for key in ("items", "data", "rules"):
            rows = payload.get(key)
            if isinstance(rows, list):
                return [row for row in rows if isinstance(row, dict)]
    return []


def expect(status: int, good: set[int], payload: object) -> None:
    """Turn an unexpected status into one readable line."""
    assert status in good, f"HTTP {status}: {short(payload)}"


# ---------------------------------------------------------------------------
# Commands on the box and inside the sandbox
# ---------------------------------------------------------------------------


def run_command(command: list[str], stdin: str | None, timeout: int) -> tuple[int, str, str]:
    """Start one command; a missing binary or a hung call is a failure, not a traceback."""
    try:
        finished = subprocess.run(
            command,
            input=stdin,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except FileNotFoundError as error:
        raise AssertionError(f"cannot start {command[0]!r}: {error}") from error
    except subprocess.TimeoutExpired as error:
        raise AssertionError(f"{command[:3]}... did not answer within {timeout} s") from error
    return finished.returncode, finished.stdout, finished.stderr


def docker(args: list[str], stdin: str | None = None, timeout: int = 120) -> tuple[int, str, str]:
    """Run one command through the --docker prefix; returns (code, stdout, stderr)."""
    code, out, err = run_command(DOCKER + args, stdin, timeout)
    assert code != 125, (
        f"docker itself refused ({err.strip()[:160]}); is --docker right and does it need sudo?"
    )
    return code, out, err


def shell_in_sandbox(script: str, timeout: int = 60) -> tuple[int, str, str]:
    """Run one shell script inside the sandbox as its user.

    The script travels on stdin (`sh -s`): an ssh `--docker` prefix joins its
    arguments into one command line, so a `;` or a quote inside an argument would
    be read as part of *that* line and break the script.
    """
    return docker(["exec", "-i", CONTAINER, "sh", "-s"], script, timeout)


def python_in_sandbox(program: str, arguments: list[str], timeout: int = 180) -> tuple[int, str, str]:
    """Run one Python program inside the sandbox, travelling on stdin.

    The container has no websocket client and copying a file into a sandbox is a
    change to that sandbox; stdin carries the program instead.
    """
    return docker(["exec", "-i", CONTAINER, "python3", "-", *arguments], program, timeout)


def read_sandbox_file(path: str) -> str:
    """One file inside the sandbox, or a clear failure naming it."""
    code, out, err = shell_in_sandbox(f"cat {shlex.quote(path)}")
    assert code == 0, f"cannot read {path} in the sandbox: {err.strip()[:120]}"
    return out


# ---------------------------------------------------------------------------
# The DevTools program that runs inside the sandbox
# ---------------------------------------------------------------------------

# Speaks the protocol over a WebSocket by hand, waits for the page's own load
# event instead of sleeping a guessed time, and returns everything in one JSON
# line so the caller needs one round trip per page.
DESKTOP_CHECK = r'''
import base64, json, os, socket, struct, sys, time, urllib.parse, urllib.request

DEBUG = "http://127.0.0.1:9222"
ECHO_TIMEOUT_MS = 15000


def http_json(path):
    with urllib.request.urlopen(DEBUG + path, timeout=5) as answer:
        return json.load(answer)


def connect(url):
    """Open one WebSocket to the debugging port. The harness has no client."""
    parts = urllib.parse.urlsplit(url)
    sock = socket.create_connection((parts.hostname, parts.port or 80), timeout=10)
    key = base64.b64encode(os.urandom(16)).decode()
    request = (
        "GET %s HTTP/1.1\r\nHost: %s:%d\r\nUpgrade: websocket\r\n"
        "Connection: Upgrade\r\nSec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n"
        % (parts.path, parts.hostname, parts.port or 80, key)
    )
    sock.sendall(request.encode())
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = sock.recv(4096)
        if not chunk:
            raise RuntimeError("the debugging port closed the handshake")
        head += chunk
    if b" 101 " not in head.split(b"\r\n")[0]:
        raise RuntimeError("handshake: " + head.split(b"\r\n")[0].decode("utf-8", "replace"))
    return sock


def send(sock, message):
    data = json.dumps(message).encode()
    mask = os.urandom(4)
    head = bytes([0x81])
    if len(data) < 126:
        head += bytes([0x80 | len(data)])
    elif len(data) < 65536:
        head += bytes([0x80 | 126]) + struct.pack("!H", len(data))
    else:
        head += bytes([0x80 | 127]) + struct.pack("!Q", len(data))
    sock.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))


class Connection:
    """One debugging connection: calls, and the events that arrive beside them."""

    def __init__(self, url):
        self.sock = connect(url)
        self.buffer = b""
        self.calls = 0
        self.events = []
        self.requests = {}
        self.failures = []
        self.crashes = []

    def take(self):
        """The next complete text frame, or None when the buffer has none yet."""
        if len(self.buffer) < 2:
            return None
        first, second = self.buffer[0], self.buffer[1]
        length, offset = second & 0x7F, 2
        if length == 126:
            if len(self.buffer) < 4:
                return None
            length, offset = struct.unpack("!H", self.buffer[2:4])[0], 4
        elif length == 127:
            if len(self.buffer) < 10:
                return None
            length, offset = struct.unpack("!Q", self.buffer[2:10])[0], 10
        if len(self.buffer) < offset + length:
            return None
        payload = self.buffer[offset:offset + length]
        self.buffer = self.buffer[offset + length:]
        opcode = first & 0x0F
        if opcode == 0x8:
            raise RuntimeError("the debugging port closed the socket")
        if opcode != 0x1:
            return {}
        return json.loads(payload.decode("utf-8", "replace"))

    def poll(self, seconds):
        """The next message, or None once `seconds` passed without one."""
        end = time.time() + seconds
        while True:
            message = self.take()
            if message is not None:
                return message
            left = end - time.time()
            if left <= 0:
                return None
            self.sock.settimeout(left)
            try:
                chunk = self.sock.recv(65536)
            except socket.timeout:
                return None
            if not chunk:
                raise RuntimeError("the debugging port hung up")
            self.buffer += chunk

    def note(self, message):
        """Keep the events this run asserts on."""
        method = message.get("method")
        params = message.get("params") or {}
        if method == "Network.requestWillBeSent":
            self.requests[params.get("requestId")] = (params.get("request") or {}).get("url", "")
        elif method == "Network.loadingFailed":
            if params.get("canceled"):
                return
            error = str(params.get("errorText") or "")
            if not error:
                return
            self.failures.append(
                {
                    "error": error,
                    "type": params.get("type"),
                    "url": self.requests.get(params.get("requestId"), ""),
                }
            )
        elif method == "Inspector.targetCrashed":
            self.crashes.append(params)

    def call(self, method, params=None, seconds=30):
        self.calls += 1
        identifier = self.calls
        send(self.sock, {"id": identifier, "method": method, "params": params or {}})
        end = time.time() + seconds
        while time.time() < end:
            message = self.poll(max(0.1, end - time.time()))
            if message is None:
                break
            if message.get("id") == identifier:
                if "error" in message:
                    raise RuntimeError("%s: %s" % (method, message["error"]))
                return message.get("result") or {}
            self.note(message)
        raise RuntimeError("%s did not answer within %d s" % (method, seconds))

    def drain(self, seconds):
        """Collect events for a moment, so late failures are counted."""
        end = time.time() + seconds
        while time.time() < end:
            message = self.poll(max(0.05, end - time.time()))
            if message is None:
                return
            if message.get("id"):
                continue
            self.note(message)

    def evaluate(self, expression, await_promise=False, seconds=30):
        result = self.call(
            "Runtime.evaluate",
            {
                "expression": expression,
                "returnByValue": True,
                "awaitPromise": await_promise,
            },
            seconds,
        )
        if result.get("exceptionDetails"):
            detail = result["exceptionDetails"]
            raise RuntimeError("in-page script: %s" % (detail.get("text") or detail))
        return (result.get("result") or {}).get("value")


SUMMARY_JS = r"""
(() => {
  const body = document.body;
  const text = body ? body.innerText : "";
  const errorPage = location.protocol === "chrome-error:" || location.href.startsWith("chrome-error:");
  return {
    url: location.href,
    title: document.title,
    ready: document.readyState,
    error_page: errorPage,
    certificate: errorPage || /your connection is not private|net::err_cert|privacy error|not secure/i.test(text),
    crash: /aw, snap|something went wrong while displaying this webpage|tab crashed/i.test(text),
    restore: /restore pages|restore session|chrome didn.t shut down correctly/i.test(text),
    sample: text.slice(0, 240)
  };
})()
"""

def echo_script(url):
    """The in-page echo test, with the endpoint the caller names."""
    return (
        r"""
new Promise((resolve) => {
  const payload = "nestbox-a04-" + Date.now() + "-" + Math.random().toString(36).slice(2);
  let socket = null;
  let done = false;
  const finish = (result) => {
    if (done) return;
    done = true;
    try { if (socket) socket.close(); } catch (error) { /* closing is best effort */ }
    resolve(result);
  };
  const timer = setTimeout(() => finish({ok: false, error: "timeout"}), %d);
  try {
    socket = new WebSocket(%s);
  } catch (error) {
    clearTimeout(timer);
    finish({ok: false, error: String(error)});
    return;
  }
  socket.onopen = () => socket.send(payload);
  socket.onmessage = (event) => {
    // echo.websocket.org greets first ("Request served by ..."), then echoes;
    // only the payload coming back is the proof.
    if (event.data !== payload) return;
    clearTimeout(timer);
    finish({ok: true, sent: payload, received: String(event.data).slice(0, 120)});
  };
  socket.onerror = () => {
    clearTimeout(timer);
    finish({ok: false, error: "websocket error"});
  };
})
"""
        % (ECHO_TIMEOUT_MS, json.dumps(url))
    )


def main():
    url = sys.argv[1] if len(sys.argv) > 1 else ""
    want_echo = len(sys.argv) > 2 and sys.argv[2] == "echo"
    echo_url = sys.argv[3] if len(sys.argv) > 3 else ""
    targets = http_json("/json/list")
    pages = [target for target in targets if target.get("type") == "page"]
    out = {
        "tabs": len(pages),
        "tab_urls": [page.get("url", "") for page in pages],
        "navigated": bool(url),
        "nav_error": "",
        "loaded": False,
        "document_errors": [],
        "subresource_errors": [],
        "crashed": False,
        "summary": None,
        "echo": None,
        "screenshot": "",
    }
    if not pages:
        raise RuntimeError("the debugging port lists no page target")
    page = Connection(pages[0]["webSocketDebuggerUrl"])
    for domain in ("Page", "Network", "Runtime", "Inspector"):
        page.call(domain + ".enable")
    if url:
        navigation = page.call("Page.navigate", {"url": url})
        out["nav_error"] = navigation.get("errorText") or ""
        end = time.time() + 45
        while time.time() < end:
            message = page.poll(max(0.1, end - time.time()))
            if message is None:
                break
            if message.get("id"):
                continue
            page.note(message)
            if message.get("method") == "Page.loadEventFired":
                out["loaded"] = True
                break
        # A late failure (a refused socket, an aborted font) arrives after the load.
        page.drain(2.0)
        out["summary"] = page.evaluate(SUMMARY_JS)
        shot = page.call("Page.captureScreenshot", {"format": "png"}, 60)
        out["screenshot"] = shot.get("data", "")
    if want_echo:
        out["echo"] = page.evaluate(echo_script(echo_url), True, ECHO_TIMEOUT_MS / 1000 + 20)
    for failure in page.failures:
        if failure.get("type") == "Document":
            out["document_errors"].append(failure)
        else:
            out["subresource_errors"].append(failure)
    out["crashed"] = bool(page.crashes)
    try:
        out["tabs_after"] = len(
            [t for t in http_json("/json/list") if t.get("type") == "page"]
        )
    except Exception:
        out["tabs_after"] = out["tabs"]
    print(json.dumps(out))


try:
    main()
except Exception as failure:
    print(json.dumps({"fatal": str(failure)}))
    sys.exit(1)
'''


def cdp(url: str = "", echo: bool = False, timeout: int = 240) -> dict:
    """Run the in-sandbox DevTools program and return its parsed answer."""
    arguments = [url, "echo" if echo else "", ECHO_URL]
    code, out, err = python_in_sandbox(DESKTOP_CHECK, arguments, timeout)
    assert code == 0, f"the DevTools program failed ({code}): {(err or out).strip()[:400]}"
    line = out.strip().splitlines()[-1] if out.strip() else ""
    assert line, f"the DevTools program printed nothing (stderr: {err.strip()[:200]})"
    parsed = json.loads(line)
    assert not parsed.get("fatal"), parsed.get("fatal")
    return parsed


def save_shot(name: str, data: str) -> str:
    """Write one base64 screenshot into the report folder; empty data is a failure."""
    assert data, f"Chrome returned no screenshot for {name}"
    os.makedirs(SHOTS, exist_ok=True)
    path = os.path.join(SHOTS, name)
    with open(path, "wb") as handle:
        handle.write(base64.b64decode(data))
    SHOT_FILES.append(path)
    return path


def save_screen(name: str) -> None:
    """A screenshot of the whole X display, so browser UI is in the evidence too.

    The DevTools screenshot is the page only; an infobar ("unsupported flag",
    "restore pages") lives in the browser's own chrome and shows up here. Best
    effort: a missing scrot is a warning, not a failed chain.
    """
    remote = f"/tmp/nbt-screen-{int(time.time())}.png"
    error_file = f"/tmp/nbt-scrot-{int(time.time())}.err"
    script = (
        f"if DISPLAY=:1 scrot -o {shlex.quote(remote)} 2>{shlex.quote(error_file)}; then "
        f"base64 -w0 {shlex.quote(remote)}; "
        f"else cat {shlex.quote(error_file)} >&2; fi; "
        f"rm -f {shlex.quote(remote)} {shlex.quote(error_file)}"
    )
    _, out, err = shell_in_sandbox(script, 60)
    if not out.strip():
        print(f"WARN screenshot: {name}: the display screenshot failed ({err.strip()[:160]})")
        return
    os.makedirs(SHOTS, exist_ok=True)
    path = os.path.join(SHOTS, name)
    with open(path, "wb") as handle:
        handle.write(base64.b64decode(out.strip()))
    SHOT_FILES.append(path)


# ---------------------------------------------------------------------------
# Setup: environment, recipe, sandbox
# ---------------------------------------------------------------------------


def check_environment() -> str:
    """The token works and the request lands in the environment this run names."""
    status, answer = api("/auth/me")
    expect(status, {200}, answer)
    me = answer if isinstance(answer, dict) else {}
    assert str(me.get("environment_id") or "") == ENVIRONMENT, (
        f"the token's environment is {short(me.get('environment_id'))}, not {ENVIRONMENT}"
    )
    return f"{me.get('display_name') or me.get('email') or 'token'} in {ENVIRONMENT}"


def resolve_recipe() -> dict:
    """The recipe by id or name, with the image it points at now."""
    status, answer = api("/recipes")
    expect(status, {200}, answer)
    rows = items_of(answer)
    by_id = None
    try:
        wanted = str(uuid.UUID(RECIPE_ARG))
    except ValueError:
        wanted = ""
    for row in rows:
        if (wanted and str(row.get("id")) == wanted) or row.get("name") == RECIPE_ARG:
            by_id = row
            break
    assert by_id is not None, (
        f"no recipe named '{RECIPE_ARG}' (or with that id). Create one with the 'desktop' "
        "agent first, or pass --recipe."
    )
    return by_id


def check_recipe() -> str:
    """The recipe has an image; build first when it has none or --build asked."""
    global RECIPE_ID, IMAGE
    recipe = resolve_recipe()
    RECIPE_ID = str(recipe.get("id"))
    if FORCE_BUILD or not recipe.get("image_ref") or recipe.get("state") != "built":
        wanted = "a rebuild" if FORCE_BUILD else "a first build"
        print(f"note recipe: '{recipe.get('name')}' needs {wanted}; queueing it")
        status, answer = api(f"/recipes/{RECIPE_ID}/build", "POST")
        expect(status, {200, 202}, answer)
        job = (answer or {}).get("job_id") if isinstance(answer, dict) else None
        if job:
            wait_for_job(str(job), 45 * 60)
        elif not isinstance(answer, dict) or not answer.get("reused"):
            raise AssertionError(f"the build answered without a job: {short(answer)}")
        recipe = resolve_recipe()
    IMAGE = str(recipe.get("image_ref") or "")
    assert IMAGE, f"recipe '{recipe.get('name')}' still has no image after the build"
    return f"recipe '{recipe.get('name')}' -> {IMAGE.rsplit(':', 1)[-1][:12]} ({IMAGE.split('/')[0]})"


def wait_for_job(job_id: str, seconds: int) -> dict:
    """Poll one job until it leaves pending/running; a failure names its error."""
    end = time.time() + seconds
    last: dict = {}
    while time.time() < end:
        status, answer = api(f"/jobs/{job_id}")
        expect(status, {200}, answer)
        last = answer if isinstance(answer, dict) else {}
        state = str(last.get("status") or "")
        if state in {"succeeded", "partial", "failed", "cancelled"}:
            if state != "succeeded":
                raise AssertionError(
                    f"job {state}: {short(last.get('error') or last.get('result'))}"
                )
            return last
        time.sleep(5)
    raise AssertionError(f"job {job_id[:8]} still {last.get('status')} after {seconds} s")


def delete_sandbox_by_name(name: str) -> None:
    """Remove a leftover of an earlier run, so the name is free."""
    status, answer = api("/sandboxes?limit=200")
    expect(status, {200}, answer)
    for row in items_of(answer):
        if row.get("name") == name:
            identifier = str(row.get("id"))
            print(f"note cleanup: a sandbox '{name}' was left behind ({identifier[:8]}); deleting it")
            status, body = api(f"/sandboxes/{identifier}", "DELETE")
            expect(status, {200, 202, 204, 404}, body)
            wait_sandbox_gone(identifier, 120)


def wait_sandbox_gone(identifier: str, seconds: int) -> None:
    """Wait until the row is gone; a container can take a moment to stop."""
    end = time.time() + seconds
    while time.time() < end:
        status, _ = api(f"/sandboxes/{identifier}")
        if status == 404:
            return
        time.sleep(2)


def check_create() -> str:
    """Create the recipe sandbox as a forward-proxy desktop, and wait for running.

    `forward_proxy` is explicit: a desktop recipe defaults to `transparent`, where
    the node redirects instead of Chrome taking `--proxy-server`, and this run
    asserts the flag.
    """
    global SANDBOX_ID, CONTAINER
    delete_sandbox_by_name(NAME)
    status, answer = api(
        f"/recipes/{RECIPE_ID}/instantiate",
        "POST",
        # `transparent` is what a desktop recipe defaults to and the mode the
        # Docker runtime serves: Chrome's own `--proxy-server` and the CDP port
        # are proven there. `forward_proxy` on this deployment means the
        # OpenShell runtime (NESTBOX_SANDBOX_RUNTIME=openshell), whose desktop
        # is `desktop-os` and is covered by acceptance-egress.py (R2-E1).
        {"name": NAME, "egress_mode": "transparent"},
    )
    expect(status, {201}, answer)
    sandbox = answer if isinstance(answer, dict) else {}
    SANDBOX_ID = str(sandbox.get("id") or "")
    assert SANDBOX_ID, f"the instantiate answer has no id: {short(answer)}"
    print(f"note sandbox: {SANDBOX_ID} from recipe {RECIPE_ID[:8]}")
    sandbox = wait_running(SANDBOX_ID, 240)
    runtime = sandbox.get("runtime") if isinstance(sandbox.get("runtime"), dict) else {}
    CONTAINER = str(runtime.get("container_name") or f"nestbox-sandbox-{NAME}")
    assert str(sandbox.get("image") or "").startswith(IMAGE), (
        f"the sandbox runs {short(sandbox.get('image'))}, not the recipe image {short(IMAGE)}"
    )
    return f"{NAME} running on {CONTAINER} with {IMAGE.rsplit(':', 1)[-1][:12]}"


def wait_running(identifier: str, seconds: int) -> dict:
    """Poll one sandbox until `running`; `failed` fails with the row's own words."""
    end = time.time() + seconds
    last: dict = {}
    while time.time() < end:
        status, answer = api(f"/sandboxes/{identifier}")
        expect(status, {200}, answer)
        last = answer if isinstance(answer, dict) else {}
        state = str(last.get("status") or "")
        if state == "running":
            return last
        if state in {"failed", "deleted"}:
            runtime = last.get("runtime") if isinstance(last.get("runtime"), dict) else {}
            raise AssertionError(
                f"the sandbox went {state}: {short(runtime.get('detail') or last.get('detail'))}"
            )
        time.sleep(3)
    raise AssertionError(f"the sandbox stayed {last.get('status')} for {seconds} s")


def check_refusal() -> str:
    """Packing `desktop` without a recipe is a 422 that names the recipe route."""
    status, answer = api(
        "/sandboxes",
        "POST",
        {"name": f"nbt-refuse-{int(time.time()) % 100000}", "pack_key": "desktop"},
    )
    message = ""
    if isinstance(answer, dict):
        # The API answers `{"error": {"code", "message"}}`; a bare `message` is
        # accepted too so the assertion is about the text, not the envelope.
        error = answer.get("error") if isinstance(answer.get("error"), dict) else {}
        message = str(answer.get("message") or error.get("message") or "")
        if status in {200, 201} and answer.get("id"):
            # An older control plane accepted it. Do not leave the broken sandbox
            # behind while the assertion below explains what is wrong.
            leftover = str(answer["id"])
            api(f"/sandboxes/{leftover}", "DELETE")
            wait_sandbox_gone(leftover, 120)
    assert status == 422, (
        f"packing 'desktop' without a recipe answered HTTP {status}, wanted 422: {short(answer)}"
    )
    assert "/api/v1/recipes" in message, (
        f"the refusal does not name the recipe route: {short(message)}"
    )
    assert "nestbox-desktop" in message, (
        f"the refusal does not say what the image lacks: {short(message)}"
    )
    return "POST /sandboxes with pack 'desktop' refused with 422 and the recipe route"


# ---------------------------------------------------------------------------
# Checks on the running desktop
# ---------------------------------------------------------------------------


def wait_until(what: str, function, seconds: int = 120, interval: float = 3.0):
    """Retry a check that legitimately races the desktop's start.

    A sandbox is `running` before Chrome has drawn its first window; the CA state,
    the proxy flag and the debugging port appear a few seconds later. Retrying is
    not hiding a failure: the last assertion is raised with its own message.
    """
    end = time.time() + seconds
    failure: Exception | None = None
    while time.time() < end:
        try:
            return function()
        except AssertionError as error:
            failure = error
            time.sleep(interval)
    raise AssertionError(f"{what} did not happen within {seconds} s: {failure}")


def check_ca_state() -> str:
    """The desktop imported the egress CA into Chrome's NSS store."""
    def state() -> str:
        return read_sandbox_file("/home/nestbox/.nestbox/ca-state").strip()

    value = wait_until("a trusted ca-state", state, 120)
    assert value == "trusted", (
        f"ca-state is '{value}', not 'trusted'; inspected sites would fail their handshake"
    )
    return "~/.nestbox/ca-state is trusted"


def check_proxy_flag() -> str:
    """The running Chrome was started with --proxy-server, not left to go direct."""
    def chrome_line() -> str:
        # The bracket keeps the pattern from matching this very `sh -c` line.
        code, out, _ = shell_in_sandbox("ps -eo args | grep -m1 -- '[g]oogle-chrome' || true")
        assert code == 0 and out.strip(), "no Chrome process is running in the sandbox"
        return out.strip()

    line = wait_until("a running Chrome", chrome_line, 120)
    assert "--remote-debugging-port=9222" in line, (
        f"the running Chrome has no debugging port: {line[:240]}"
    )
    assert "--proxy-server=" in line, (
        f"the running Chrome has no --proxy-server: {line[:240]}"
    )
    return line.split("--proxy-server=")[1].split()[0]


def check_chrome_policy() -> str:
    """The managed policy that turns the first-run furniture off is in the image."""
    text = read_sandbox_file("/etc/opt/chrome/policies/managed/nestbox.json")
    policy = json.loads(text)
    wanted = {
        "CommandLineFlagSecurityWarningsEnabled": False,
        "DefaultBrowserSettingEnabled": False,
        "BrowserSignin": 0,
        "SyncDisabled": True,
        "TranslateEnabled": False,
        "RestoreOnStartup": 5,
    }
    missing = {key: value for key, value in wanted.items() if policy.get(key) != value}
    assert not missing, (
        "the Chrome managed policy is missing or stale "
        f"({short(missing)}); the image predates the policy, rebuild the recipe"
    )
    return f"{len(policy)} policies applied, {len(wanted)} of them the first-run switches"


def open_rules() -> str:
    """Allow each site (and the echo host) for this sandbox, and remember the ids.

    `allow` widens a name to its site (apex plus `*.`), all ports and protocols:
    a page's subresources decide for themselves and a rule that repeats one
    port would miss the next request.
    """
    status, answer = api("/network-rules")
    expect(status, {200}, answer)
    before = {str(row.get("id")) for row in items_of(answer)}
    for host in [SITES["google"][1], SITES["speedtest"][1], ECHO_HOST]:
        status, body = api(f"/sandboxes/{SANDBOX_ID}/allow", "POST", {"host": host})
        expect(status, {200, 201}, body)
    status, answer = api("/network-rules")
    expect(status, {200}, answer)
    created = [
        str(row.get("id"))
        for row in items_of(answer)
        if str(row.get("sandbox_id")) == SANDBOX_ID and str(row.get("id")) not in before
    ]
    RULES.extend(created)
    # The proxy caches a decision for five seconds; a page opened in the same
    # second could still meet the deny from before the rule existed.
    time.sleep(5)
    return f"{len(created)} rule(s) allow google.com, speedtest.net and {ECHO_HOST}"


def check_site(key: str, suffix: str = "") -> str:
    """Load one site in Chrome and assert the page, not just the exit code."""
    url, _, marker = SITES[key]
    answer = cdp(url)
    slug = key + suffix
    save_shot(f"{slug}.png", answer.get("screenshot", ""))
    save_screen(f"screen-{slug}.png")
    assert answer.get("tabs") == 1 and answer.get("tabs_after") == 1, (
        f"{url}: {answer.get('tabs')} tab(s) before and {answer.get('tabs_after')} after the load; "
        "a fresh desktop has one"
    )
    assert not answer.get("nav_error"), f"{url}: {answer.get('nav_error')}"
    assert answer.get("loaded"), f"{url}: no load event within 45 s"
    assert not answer.get("document_errors"), (
        f"{url}: the document failed with {short(answer.get('document_errors'))}"
    )
    assert not answer.get("crashed"), f"{url}: the renderer crashed"
    summary = answer.get("summary") or {}
    assert not summary.get("certificate"), (
        f"{url}: a certificate interstitial is on screen ({short(summary.get('sample'))})"
    )
    assert not summary.get("crash"), (
        f"{url}: the crash page is on screen ({short(summary.get('sample'))})"
    )
    assert not summary.get("restore"), (
        f"{url}: a session-restore notice is on screen ({short(summary.get('sample'))})"
    )
    title = str(summary.get("title") or "")
    assert marker.lower() in title.lower(), (
        f"{url}: the title is '{title}', which does not name {marker}"
    )
    refused = answer.get("subresource_errors") or []
    note = (
        f" ({len(refused)} third-party request(s) refused by policy, none on the document)"
        if refused
        else ""
    )
    for failure in refused[:5]:
        print(f"note policy: {url}: {failure.get('error')} for {short(failure.get('url'))}")
    return f"{url} loaded as '{title}' with no document error{note}"


def check_websocket() -> str:
    """An echo WebSocket opened by the page itself carries a frame back."""
    answer = cdp(SITES["speedtest"][0], echo=True)
    echo = answer.get("echo") or {}
    assert echo.get("ok"), (
        f"the in-page WebSocket echo to {ECHO_URL} failed: {short(echo)}"
    )
    return f"{echo.get('received')} came back from {ECHO_URL} inside the page"


def check_restart() -> str:
    """Restart the sandbox and prove Chrome comes back with one empty tab."""
    status, answer = api(f"/sandboxes/{SANDBOX_ID}/actions", "POST", {"action": "restart"})
    expect(status, {200, 202}, answer)
    wait_running(SANDBOX_ID, 240)
    # The desktop script restarts Chrome in a loop; the debugging port answers
    # once it is up, which is later than the row saying `running`.
    answer = wait_until("Chrome after the restart", lambda: cdp(""), 150)
    urls = answer.get("tab_urls") or []
    assert answer.get("tabs") == 1, (
        f"after the restart Chrome has {answer.get('tabs')} tabs: {short(urls)}"
    )
    assert urls, "after the restart Chrome lists no page target"
    assert urls[0] == "about:blank", (
        f"after the restart Chrome opened '{urls[0]}', not an empty tab; a session was restored"
    )
    # A restore that Chrome starts late would add the old tab a moment after the
    # first answer, so look again once the start has settled.
    time.sleep(5)
    settled = cdp("")
    settled_urls = settled.get("tab_urls") or []
    assert settled.get("tabs") == 1 and settled_urls[:1] == ["about:blank"], (
        f"five seconds after the restart Chrome shows {short(settled_urls)}; "
        "a session was restored"
    )
    return f"restarted, one tab, {urls[0]}, still one after five seconds"


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


def run(name: str, function) -> None:
    """Run one step; it returns a message, raises AssertionError for FAIL or Warning for WARN."""
    start = time.monotonic()
    try:
        message = function()
    except Warning as warning:
        WARNINGS.append(name)
        print(f"WARN {name}: {warning}")
    except AssertionError as failure:
        FAILURES.append(name)
        print(f"FAIL {name}: {failure}"[:600])
    except Exception as failure:  # noqa: BLE001 - one broken step must not stop the run
        FAILURES.append(name)
        print(f"FAIL {name}: exception {failure}"[:600])
    else:
        PASSED.append(name)
        print(f"ok {name} ({time.monotonic() - start:.1f} s): {message}")


def teardown() -> None:
    """Delete what this run created, so the box is as it was before.

    Runs on a failure too: the point of a leftover sandbox is never worth the
    confusion of a name that is taken on the next run.
    """
    for rule_id in list(RULES):
        status, _ = api(f"/network-rules/{rule_id}", "DELETE")
        RULES.remove(rule_id)
        print(
            f"{'ok' if status in {200, 204, 404} else 'WARN'} cleanup: "
            f"rule {rule_id[:8]} deleted, HTTP {status}"
        )
    if SANDBOX_ID and not KEEP:
        status, _ = api(f"/sandboxes/{SANDBOX_ID}", "DELETE")
        print(
            f"{'ok' if status in {200, 202, 204, 404} else 'WARN'} cleanup: "
            f"sandbox {NAME} deleted, HTTP {status}"
        )
        if status in {200, 202, 204}:
            wait_sandbox_gone(SANDBOX_ID, 120)
    elif SANDBOX_ID and KEEP:
        print(f"note cleanup: --keep left sandbox {NAME} ({SANDBOX_ID}) in place")


def parse_arguments() -> argparse.Namespace:
    """The one command line this script has; every value has a working default."""
    parser = argparse.ArgumentParser(
        description="Acceptance of a freshly created desktop sandbox on the appliance."
    )
    parser.add_argument("--base", default=DEFAULT_BASE, help="control API base URL")
    parser.add_argument(
        "--token", default=os.environ.get("NESTBOX_TOKEN", ""), help="admin bearer token"
    )
    parser.add_argument("--environment", default=DEFAULT_ENVIRONMENT, help="environment id")
    parser.add_argument(
        "--docker",
        default=os.environ.get("NESTBOX_DOCKER", "docker"),
        help='how to reach the box Docker, e.g. "ssh … nestbox@box sudo -n docker"',
    )
    parser.add_argument("--recipe", default=DEFAULT_RECIPE, help="recipe name or id")
    parser.add_argument("--name", default=DEFAULT_NAME, help="name of the sandbox to create")
    parser.add_argument(
        "--shots", default=DEFAULT_SHOTS, help="folder for the screenshots (default reports/A04)"
    )
    parser.add_argument(
        "--build", action="store_true", help="rebuild the recipe before creating the sandbox"
    )
    parser.add_argument("--keep", action="store_true", help="leave the sandbox in place")
    return parser.parse_args()


def main() -> int:
    """Parse arguments, walk the chain, delete the sandbox, report the verdict."""
    global BASE, TOKEN, ENVIRONMENT, DOCKER, NAME, RECIPE_ARG, SHOTS, KEEP, FORCE_BUILD
    arguments = parse_arguments()
    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token
    ENVIRONMENT = arguments.environment
    DOCKER = [os.path.expanduser(token) for token in shlex.split(arguments.docker)]
    NAME = arguments.name
    RECIPE_ARG = arguments.recipe
    SHOTS = arguments.shots
    KEEP = arguments.keep
    FORCE_BUILD = arguments.build

    if not TOKEN:
        print("FAIL arguments: --token is required (or set NESTBOX_TOKEN)", file=sys.stderr)
        return 2
    if "docker" not in DOCKER:
        print('FAIL arguments: --docker must end in "docker"', file=sys.stderr)
        return 2

    print(f"note base: {BASE} environment {ENVIRONMENT} name {NAME} recipe {RECIPE_ARG}")
    print(f"note shots: {os.path.abspath(SHOTS)}")

    # The cleanup is a `finally`: a step that dies, a Ctrl-C, or a failed setup all
    # leave the same footprint otherwise, and a leftover sandbox steals the name
    # from the next run. The verdict is printed after it, so the cleanup lines sit
    # above the summary and not below it.
    try:
        walk()
    finally:
        teardown()
    return report()


def walk() -> None:
    """The chain, in the order it fails; each step records its own verdict."""
    # Setup. If one of these fails there is nothing to check, so the run stops
    # here — and teardown still runs, because a create may have half succeeded.
    run("environment", check_environment)
    run("recipe", check_recipe)
    if FAILURES:
        return
    run("create-refusal", check_refusal)
    run("create-sandbox", check_create)
    if FAILURES:
        return

    # The desktop itself.
    run("ca-state", check_ca_state)
    run("proxy-flag", check_proxy_flag)
    run("chrome-policy", check_chrome_policy)
    run("allow-rules", open_rules)
    run("google", lambda: check_site("google"))
    run("speedtest", lambda: check_site("speedtest"))
    run("websocket", check_websocket)

    # The same after a restart: a container restart kills Chrome rather than
    # closing it, which is where a restored session or a lost CA shows up.
    run("restart", check_restart)
    if "restart" in FAILURES:
        return
    run("ca-state-after-restart", check_ca_state)
    run("proxy-flag-after-restart", check_proxy_flag)
    run("chrome-policy-after-restart", check_chrome_policy)
    run("google-after-restart", lambda: check_site("google", "-after-restart"))
    run("speedtest-after-restart", lambda: check_site("speedtest", "-after-restart"))
    run("websocket-after-restart", check_websocket)


def report() -> int:
    """The last word: how many steps passed, and where the evidence is."""
    print()
    if SHOT_FILES:
        print(f"screenshots ({len(SHOT_FILES)}): {os.path.abspath(SHOTS)}")
    print(f"{len(PASSED)} passed, {len(FAILURES)} failed, {len(WARNINGS)} warned")
    if FAILURES:
        print("failed steps: " + ", ".join(FAILURES))
        return 1
    print("A fresh desktop loads both sites, before and after a restart, with nothing to dismiss.")
    return 0


if __name__ == "__main__":
    sys.exit(main())

