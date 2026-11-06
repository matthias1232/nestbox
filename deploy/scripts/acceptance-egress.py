#!/usr/bin/env python3
"""Acceptance of the egress chain of one sandbox on the appliance.

    python3 deploy/scripts/acceptance-egress.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --sandbox desktop-01 \\
        --docker "ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker"

The eleven steps are the chain in ``docs/brain/egress-decision.md`` (ADR 0069), in
the order it fails: (1) the proxy address agrees in ``~/.nestbox/env.sh``, in the
container and in the running Chrome, and it resolves; (2) Chrome was started with
``--proxy-server``; (3) ``~/.nestbox/ca-state`` is ``trusted``; (4) an unrouted
host is refused, or the mode's own answer says it allows everything; (5) the
refusal becomes an alert within 20 s; (6) a 15-minute window allows it and the
alert leaves, and closing the window refuses it again; (7) the same for
"allow everything" on a second host; (8) a DNS deny stops the name, on the channel
the runtime really has: a lookup that worked before the rule and fails after it,
with the event on channel ``dns``, where the sandbox resolves names, and a proxy
request refused with ``reason: rule`` on channel ``tunnel`` where it does not;
(9) Chrome loads the page through its debugging port without ``net::ERR_*``;
(10) no refusal of that page's span is silent: every 403/503 carries a decision
and a sandbox, so the operator can answer it; (11) the accounting proxy refuses a
relay it was not configured for, and the refusal is an
alert on channel ``accounting`` (ADR 0073).

How a command reaches the inside of the sandbox follows the sandbox's runtime,
which ``setup-sandbox`` reads from its row: a ``docker`` sandbox runs it through
the ``--docker`` prefix (``docker exec``); a gateway sandbox (``openshell``) runs
it through the platform's own route, ``openshell sandbox exec <name> -- sh -s``
(or ``python3 -``) on the box. ``docker exec`` is the wrong transport for a
gateway sandbox: measured on 2026-11-05, it lands in a namespace with
``network=none``, where ``host.openshell.internal`` does not resolve and no
policy exists, so every proxy step fails for a reason the sandbox does not have.
For an ``openshell`` sandbox the ``--docker`` flag therefore only names the box
and how to reach it.

Every step prints ``ok <name>: <message>``, ``WARN <name>: <message>`` or
``FAIL <name>: <message>``, and the exit code is 1 when a step failed. A step
that cannot run at all is a FAIL that names the reason, never a pass.

The run changes nothing it does not undo: each traffic window is closed, the
allow-everything switch is turned off, and the DNS rule is deleted, also when a
step failed halfway. The refusals themselves stay in telemetry, because they are
the evidence the alerts are built from; they age out of the alert list with the
``--alert-window`` and answer themselves once a rule covers them.

Standard library only, and no secret is printed: the token is used, never shown.
"""
from __future__ import annotations

import argparse
import json
import shlex
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid
from datetime import datetime, timezone

DEFAULT_BASE = "http://192.168.55.50:8080"
DEFAULT_ENVIRONMENT = "00000000-0000-0000-0000-000000000002"
# How long a policy change may take to reach the proxy (its cache lives 5 s).
POLICY_SETTLE = 20
# How long a refusal may take to reach the alert list.
ALERT_SETTLE = 20

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = ""
DOCKER: list[str] = ["docker"]
SANDBOX_NAME = ""
SANDBOX_ID = ""
CONTAINER = ""
MODE = ""
RUNTIME = ""
PROXY_URL = ""
PROXY_CONTAINER = "nestbox-egress-proxy-1"
HOST = "example.com"
SECOND_HOST = "example.net"
DNS_HOST = "www.example.com"
PAGE_HOST = "www.speedtest.net"
ALERT_WINDOW = "5m"
RUN_START = ""
# The span of the page load `chrome-page` drove, so the next step can look at
# exactly the lines that page produced. Set by that step; never by a caller.
PAGE_STARTED: datetime | None = None
PAGE_ENDED: datetime | None = None

FAILURES: list[str] = []
WARNINGS: list[str] = []
PASSED: list[str] = []

# What the run created and therefore has to take away again. Filled right after
# the create, so a step that dies halfway still lets the cleanup find it.
WINDOWS: list[str] = []
RULES: list[str] = []
DNS_RULES: list[str] = []
ALLOW_ALL_OPEN = False
# Windows somebody else had open when this run switched allow-everything on; the
# switch closes every window of the sandbox, so they are re-opened afterwards.
FOREIGN_WINDOWS: list[dict] = []


# ---------------------------------------------------------------------------
# HTTP against the control API
# ---------------------------------------------------------------------------


def raw(path: str, method: str = "GET", body: object | None = None, auth: bool = True, timeout: int = 60) -> tuple[int, bytes]:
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


def api(path: str, method: str = "GET", body: object | None = None, timeout: int = 60) -> tuple[int, object]:
    """One call under /api/v1; returns (status, parsed JSON or {"raw": ...})."""
    status, payload = raw("/api/v1" + path, method, body, timeout=timeout)
    try:
        return status, json.loads(payload or b"null")
    except json.JSONDecodeError:
        return status, {"raw": payload[:200].decode("utf-8", "replace")}


def short(value: object) -> str:
    """A short secret-free rendering for a message."""
    text = value if isinstance(value, str) else json.dumps(value, sort_keys=True, ensure_ascii=True)
    return text[:160]


def items_of(payload: object) -> list[dict]:
    """The `items` list of a list answer."""
    items = payload.get("items") if isinstance(payload, dict) else None
    assert isinstance(items, list), f"no items list: {short(payload)}"
    return [row for row in items if isinstance(row, dict)]


def expect(status: int, good: set[int], payload: object) -> None:
    """Fail unless the status is one of `good`."""
    assert status in good, f"HTTP {status}, wanted {sorted(good)}: {short(payload)}"


# ---------------------------------------------------------------------------
# Commands inside the sandbox, over the route its runtime has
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


def openshell_prefix() -> list[str]:
    """The box's own openshell CLI, taken from the host part of the --docker prefix.

    ``--docker`` names how to reach the box and its Docker CLI
    (``ssh … nestbox@box sudo -n docker``). A command inside the sandbox needs no
    docker, and openshell has to run as the box user that registered its gateway
    (root has no gateway configured), so a trailing ``sudo -n`` goes with the
    ``docker`` argument it was only needed for.
    """
    prefix = list(DOCKER)
    if prefix and prefix[-1] == "docker":
        prefix.pop()
    if prefix[-2:] == ["sudo", "-n"]:
        del prefix[-2:]
    return prefix + [
        "openshell",
        "sandbox",
        "exec",
        SANDBOX_NAME,
        "--no-tty",
        "--no-login-shell",
        "--",
    ]


def docker(args: list[str], stdin: str | None = None, timeout: int = 90) -> tuple[int, str, str]:
    """Run one command through the --docker prefix; returns (code, stdout, stderr)."""
    command = DOCKER + args
    code, out, err = run_command(command, stdin, timeout)
    assert code != 125, (
        f"docker itself refused ({err.strip()[:120]}); is --docker right, "
        "and does it need sudo?"
    )
    return code, out, err


def openshell(args: list[str], stdin: str | None = None, timeout: int = 90) -> tuple[int, str, str]:
    """Run one command inside a gateway sandbox through the platform's own route.

    ``docker exec`` cannot stand in for this: the desktop-os sandbox runs with
    ``network=none``, so the caller has no resolver, and the proxy name does not
    resolve there while it does through the supervisor. This route runs in the
    sandbox and keeps its policy DNS, and it exits with the remote command's own
    code.
    """
    assert SANDBOX_NAME, "no sandbox name: the sandbox was not resolved"
    return run_command(openshell_prefix() + args, stdin, timeout)


def exec_sh(script: str, timeout: int = 60) -> tuple[int, str, str]:
    """Run a shell script inside the sandbox, on the route its runtime has.

    The script travels on stdin (`sh -s`), so no quoting has to survive the ssh
    hop of the --docker prefix or the platform's exec route: both join their
    arguments into one command line, and a `;` inside an argument would be read
    as a second command there.
    """
    if RUNTIME == "openshell":
        return openshell(["sh", "-s"], stdin=script, timeout=timeout)
    assert CONTAINER, "no container: the sandbox was not resolved"
    return docker(["exec", "-i", CONTAINER, "sh", "-s"], stdin=script, timeout=timeout)


def exec_py(program: str, argument: str = "", timeout: int = 120) -> tuple[int, str, str]:
    """Run a Python program inside the sandbox, read from stdin.

    ``argument`` is a list of words for the program; it is split so that a local
    docker call passes the same argv as one behind ssh, which splits the command
    line itself.
    """
    args = ["python3", "-"] + argument.split()
    if RUNTIME == "openshell":
        return openshell(args, stdin=program, timeout=timeout)
    assert CONTAINER, "no container: the sandbox was not resolved"
    return docker(["exec", "-i", CONTAINER] + args, stdin=program, timeout=timeout)


def read_file(path: str) -> str:
    """The content of one file inside the container, or '' when it is not there."""
    code, out, _ = exec_sh(f'cat "{path}" 2>/dev/null')
    return out if code == 0 else ""


def parse_env_file(text: str) -> dict[str, str]:
    """The KEY=value pairs a shell env file exports."""
    values: dict[str, str] = {}
    for line in text.splitlines():
        line = line.strip()
        if not line.startswith("export ") or "=" not in line:
            continue
        key, value = line[len("export "):].split("=", 1)
        values[key.strip()] = value.strip().strip("'").strip('"')
    return values


def parse_env_output(text: str) -> dict[str, str]:
    """The KEY=value lines of `env`."""
    values: dict[str, str] = {}
    for line in text.splitlines():
        if "=" in line:
            key, value = line.split("=", 1)
            values[key.strip()] = value.strip()
    return values


def chrome_pid() -> str:
    """The process id of the running Chrome that holds the debugging port.

    Chrome is found by its command line, not by `/proc/<pid>/exe`: in a gateway
    sandbox the exec session belongs to no sandbox process, so the exe link and
    the environment of every one of them answer `Permission denied`, while the
    command line is readable.
    """
    script = (
        'for p in /proc/[0-9]*; do '
        'args=$(tr "\\0" "\\n" < "$p/cmdline" 2>/dev/null) || continue; '
        'first=$(printf "%s\\n" "$args" | head -n 1); '
        'case "$first" in */chrome|*/google-chrome|*/chrome-stable) ;; *) continue ;; esac; '
        'printf "%s\\n" "$args" | grep -qx -- "--remote-debugging-port=9222" || continue; '
        'printf "%s\\n" "$args" | grep -q "^--type=" && continue; '
        'basename "$p"; break; '
        'done'
    )
    code, out, _ = exec_sh(script)
    return out.strip().splitlines()[0].strip() if code == 0 and out.strip() else ""


def proxy_of(value: str) -> tuple[str, int]:
    """Host and port of a proxy URL, or the host and 3128 of a bare host."""
    text = value.strip()
    for prefix in ("http://", "https://", "socks5://"):
        if text.startswith(prefix):
            text = text[len(prefix):]
    text = text.rstrip("/")
    if "/" in text:
        text = text.split("/", 1)[0]
    if ":" in text:
        host, port = text.rsplit(":", 1)
        return host, int(port) if port.isdigit() else 3128
    return text, 3128


# ---------------------------------------------------------------------------
# One egress request, as the sandbox makes it
# ---------------------------------------------------------------------------


def probe(host: str) -> dict:
    """One HTTP request to `host` through the proxy the sandbox was told about.

    Plain HTTP on purpose: a refused request then answers with a real status
    (403) instead of a failed CONNECT, so the caller can tell a refusal from a
    broken proxy address. Returns the status, the curl error and the verdict.
    """
    assert PROXY_URL, "no proxy address: step 1 did not find one"
    url = f"http://{host}/"
    script = (
        f"curl -sS --max-time 25 -o /dev/null -w '%{{http_code}}' "
        f"-x {shlex.quote(PROXY_URL)} {shlex.quote(url)}"
    )
    code, out, err = exec_sh(script, timeout=45)
    status = out.strip()
    error = err.strip().splitlines()[-1] if err.strip() else ""
    refused = status == "403" or (status == "000" and "403" in error)
    answered = bool(status) and status not in {"000", ""}
    return {
        "host": host,
        "status": status,
        "error": error[:120],
        "refused": refused,
        "allowed": answered and not refused,
        "code": code,
    }


def probe_until(want: str, host: str, seconds: int = POLICY_SETTLE) -> tuple[bool, float, dict]:
    """Probe until the verdict is `want` ('refused' or 'allowed'); returns (met, seconds, last)."""
    started = time.monotonic()
    last: dict = {}
    while True:
        last = probe(host)
        if last["refused" if want == "refused" else "allowed"]:
            return True, time.monotonic() - started, last
        if time.monotonic() - started >= seconds:
            return False, time.monotonic() - started, last
        time.sleep(2)


def alert_rows(host: str) -> list[dict]:
    """The alert rows of this sandbox and this host."""
    status, payload = api(f"/alerts?window={ALERT_WINDOW}&sandbox={SANDBOX_ID}")
    expect(status, {200}, payload)
    return [
        row for row in items_of(payload)
        if str(row.get("host", "")).lower() == host.lower()
    ]


def alert_seen_after_start(host: str) -> dict | None:
    """The newest alert for `host` that this run produced, or None."""
    start = datetime.fromisoformat(RUN_START.replace("Z", "+00:00"))
    for row in alert_rows(host):
        last = str(row.get("last_at") or "")
        try:
            stamp = datetime.fromisoformat(last.replace("Z", "+00:00"))
        except ValueError:
            continue
        if stamp >= start:
            return row
    return None


def wait_alert(host: str, channel: str | None = None, seconds: int = ALERT_SETTLE) -> tuple[dict | None, float]:
    """Poll the alert list until `host` appears (optionally on one channel)."""
    started = time.monotonic()
    while True:
        row = alert_seen_after_start(host)
        if row is not None and (channel is None or str(row.get("channel")) == channel):
            return row, time.monotonic() - started
        if time.monotonic() - started >= seconds:
            return None, time.monotonic() - started
        time.sleep(1)


def wait_alert_gone(host: str, seconds: int = ALERT_SETTLE) -> tuple[bool, float]:
    """Poll the alert list until `host` is answered by the rule or window just created."""
    started = time.monotonic()
    while True:
        if alert_seen_after_start(host) is None:
            return True, time.monotonic() - started
        if time.monotonic() - started >= seconds:
            return False, time.monotonic() - started
        time.sleep(1)


def sandbox_windows() -> list[dict]:
    """The open windows of this sandbox."""
    status, payload = api("/traffic-windows")
    expect(status, {200}, payload)
    return [
        row for row in items_of(payload)
        if str(row.get("sandbox_id") or "").lower() == SANDBOX_ID.lower()
    ]


def remaining(row: dict) -> tuple[int, bool]:
    """Minutes left in a window, and whether it has no end."""
    expires = str(row.get("expires_at") or "")
    if not expires:
        return 1, True
    stamp = datetime.fromisoformat(expires.replace("Z", "+00:00"))
    left = (stamp - datetime.now(timezone.utc)).total_seconds() / 60
    return max(1, int(left)), False


def restore_windows(rows: list[dict]) -> int:
    """Re-open the windows that switching allow-everything on closed; returns how many."""
    opened = {str(row.get("id")) for row in sandbox_windows()}
    restored = 0
    for row in rows:
        if str(row.get("id")) in opened:
            continue
        minutes, unlimited = remaining(row)
        status, _ = api(
            "/traffic-windows",
            "POST",
            {
                "sandbox_id": SANDBOX_ID,
                "minutes": minutes,
                "unlimited": unlimited,
                "mode": str(row.get("mode") or "bypass"),
                "channel": str(row.get("channel") or "all"),
                "reason": str(row.get("reason") or "restored by acceptance egress"),
            },
        )
        if status == 201:
            restored += 1
    return restored


# ---------------------------------------------------------------------------
# Setup: which sandbox, and which data center the token works in
# ---------------------------------------------------------------------------


def check_environment() -> str:
    """Setup: the token acts in the data center named by --environment."""
    status, payload = api("/auth/me")
    expect(status, {200}, payload)
    acting = str((payload or {}).get("environment_id") or "")
    assert acting, f"no environment_id in /auth/me: {short(payload)}"
    if ENVIRONMENT:
        assert acting.lower() == ENVIRONMENT.lower(), f"the token acts in {acting}, wanted {ENVIRONMENT}"
    return f"the token acts in {acting}"


def resolve_sandbox() -> str:
    """Setup: find the sandbox by name and take its container, runtime and egress mode."""
    global SANDBOX_ID, CONTAINER, MODE, RUNTIME, PROXY_URL
    status, payload = api("/sandboxes?limit=200")
    expect(status, {200}, payload)
    rows = [row for row in items_of(payload) if str(row.get("name")) == SANDBOX_NAME]
    assert rows, f"no sandbox named {SANDBOX_NAME!r} in this data center"
    row = rows[0]
    SANDBOX_ID = str(row.get("id") or "")
    CONTAINER = str(row.get("container_name") or "")
    assert SANDBOX_ID, f"the sandbox row has no id: {short(row)}"
    assert str(row.get("status")) == "running", f"{SANDBOX_NAME} is {row.get('status')!r}, wanted running"
    assert CONTAINER, f"{SANDBOX_NAME} has no container_name (runtime {row.get('runtime_kind')!r})"
    # `docker` is a container on the internal `runtime` network with no resolver;
    # `openshell` is a gateway sandbox whose own policy answers DNS. Step 8 needs
    # to know which of the two it is proving.
    RUNTIME = str(row.get("runtime_kind") or "")
    assert RUNTIME in {"docker", "openshell"}, (
        f"{SANDBOX_NAME} reports runtime_kind {RUNTIME!r}, wanted docker or openshell"
    )

    status, setting = api(f"/sandboxes/{SANDBOX_ID}/egress-mode")
    expect(status, {200}, setting)
    MODE = str((setting or {}).get("mode") or "")

    env = parse_env_file(read_file("$HOME/.nestbox/env.sh"))
    PROXY_URL = env.get("HTTPS_PROXY") or env.get("https_proxy") or ""
    return f"{SANDBOX_NAME} is {CONTAINER} in mode {MODE}, proxy {PROXY_URL or 'none'}"


# ---------------------------------------------------------------------------
# Step 1: the proxy address agrees and resolves
# ---------------------------------------------------------------------------


def check_proxy_address() -> str:
    """Step 1: env.sh, the container and Chrome name the same proxy, and it resolves."""
    env_file = parse_env_file(read_file("$HOME/.nestbox/env.sh"))
    code, out, _ = exec_sh("env")
    container = parse_env_output(out) if code == 0 else {}

    pid = chrome_pid()
    assert pid, "no Chrome process with --remote-debugging-port=9222 is running"
    chrome_code, chrome_out, chrome_err = exec_sh(f"tr '\\0' '\\n' < /proc/{pid}/environ")
    if chrome_code != 0:
        reason = (chrome_err.strip().splitlines() or ["no output"])[-1][:120]
        raise AssertionError(
            f"the environment of the Chrome process ({pid}) cannot be read inside the sandbox "
            f"({reason}); without it there is no evidence that Chrome runs with the proxy "
            "env.sh names, and an unreadable environment is not agreement"
        )
    chrome = parse_env_output(chrome_out)

    def proxy_in(values: dict[str, str]) -> str:
        return values.get("HTTPS_PROXY") or values.get("https_proxy") or ""

    told = proxy_in(env_file)
    inside = proxy_in(chrome)
    container_value = proxy_in(container) if container else ""
    assert told, "~/.nestbox/env.sh names no HTTPS_PROXY"
    assert inside, f"the Chrome process ({pid}) has no HTTPS_PROXY in its environment"
    assert inside == told, f"env.sh says {told}, Chrome runs with {inside}"
    if container_value:
        assert container_value == told, f"env.sh says {told}, the container environment says {container_value}"

    host, port = proxy_of(told)
    resolve = (
        "import socket, sys\n"
        "host, port = sys.argv[1], int(sys.argv[2])\n"
        "print(socket.gethostbyname(host))\n"
        "socket.create_connection((host, port), 5).close()\n"
    )
    code, out, err = exec_py(resolve, f"{host} {port}", timeout=30)
    assert code == 0, (
        f"{host}:{port} does not resolve or accept a connection inside the sandbox: "
        f"{(err.strip().splitlines() or ['no output'])[-1][:160]}"
    )
    address = out.strip().splitlines()[0] if out.strip() else "?"
    return f"HTTPS_PROXY={told} in env.sh, Chrome and the container; {host} is {address}, port {port} open"


# ---------------------------------------------------------------------------
# Step 2: Chrome was started with --proxy-server
# ---------------------------------------------------------------------------


def check_chrome_flag() -> str:
    """Step 2: Chrome carries --proxy-server, with the address env.sh names."""
    pid = chrome_pid()
    assert pid, "no Chrome process with --remote-debugging-port=9222 is running"
    code, out, _ = exec_sh(f"tr '\\0' '\\n' < /proc/{pid}/cmdline")
    assert code == 0 and out.strip(), "the Chrome command line could not be read"
    args = [line for line in out.splitlines() if line]
    flags = [arg for arg in args if arg.startswith("--proxy-server")]
    assert flags, (
        "Chrome was started without --proxy-server; it only follows the variables, "
        f"and its own command line is: {' '.join(args)[:160]}"
    )
    value = flags[0].split("=", 1)[1] if "=" in flags[0] else ""
    assert value == PROXY_URL, f"Chrome runs with --proxy-server={value}, env.sh says {PROXY_URL}"
    return f"Chrome (pid {pid}) runs with --proxy-server={value}"


# ---------------------------------------------------------------------------
# Step 3: the CA Chrome uses is trusted
# ---------------------------------------------------------------------------


def check_ca_state() -> str:
    """Step 3: ~/.nestbox/ca-state says trusted."""
    text = read_file("$HOME/.nestbox/ca-state").strip()
    assert text, (
        f"~/.nestbox/ca-state does not exist although the mode is {MODE}; "
        "Chrome has no trusted egress CA, so an inspected handshake fails while the proxy logs allow"
    )
    assert text == "trusted", f"~/.nestbox/ca-state says {text!r}, wanted 'trusted'"
    return f"ca-state is trusted ({MODE})"


# ---------------------------------------------------------------------------
# Step 4: the mode's default, from the proxy's own answer
# ---------------------------------------------------------------------------


def check_mode_default() -> str:
    """Step 4: an unrouted host is refused, or the mode itself allows everything."""
    result = probe(HOST)
    if MODE == "off_allow_all":
        assert result["allowed"], (
            f"the mode says off_allow_all, but {HOST} answered {result['status'] or result['error']}"
        )
        return f"this mode allows everything (off_allow_all, {HOST} answered {result['status']})"
    if MODE == "direct":
        raise AssertionError("the mode is direct: there is no proxy, so no decision exists to prove")
    assert result["refused"] or result["allowed"], (
        f"{HOST} answered nothing through {PROXY_URL}: {result['error'] or 'no error text'} "
        f"(curl exit {result['code']})"
    )
    assert result["refused"], (
        f"{HOST} has no rule and answered {result['status'] or result['error']}, "
        f"wanted 403 in mode {MODE}"
    )
    return f"an unrouted host is refused: {HOST} answered 403 in mode {MODE}"


# ---------------------------------------------------------------------------
# Step 5: the refusal becomes an alert
# ---------------------------------------------------------------------------


def newest_row(host: str) -> str:
    """A one-line description of the newest alert row for `host`, for a failure message."""
    rows = alert_rows(host)
    if not rows:
        return "the alert list has no row for it"
    newest = max(rows, key=lambda row: str(row.get("last_at") or ""))
    return (
        f"the newest row for it is from {newest.get('last_at')} "
        f"(channel {newest.get('channel')}, count {newest.get('count')})"
    )


def check_alert() -> str:
    """Step 5: the refused host appears in GET /alerts within 20 s."""
    row, seconds = wait_alert(HOST)
    assert row is not None, (
        f"no alert for {HOST} within {ALERT_SETTLE} s of the refusal at the start of this run: "
        f"{newest_row(HOST)}"
    )
    return (
        f"{HOST} is an alert after {seconds:.0f} s (channel {row.get('channel')}, "
        f"reason {row.get('reason')}, count {row.get('count')})"
    )


# ---------------------------------------------------------------------------
# Step 6: a 15-minute window allows it, and closing it refuses again
# ---------------------------------------------------------------------------


def check_window() -> str:
    """Step 6: a 15-minute window allows the host, answers the alert, and its close refuses again."""
    global ALLOW_ALL_OPEN
    before = probe(HOST)
    assert before["refused"], f"{HOST} answered {before['status'] or before['error']} before the window, wanted 403"
    rows = alert_rows(HOST)
    channel = str(rows[0].get("channel") or "proxy") if rows else "proxy"

    status, window = api(
        "/traffic-windows",
        "POST",
        {
            "sandbox_id": SANDBOX_ID,
            "minutes": 15,
            "unlimited": False,
            "mode": "bypass",
            "channel": channel,
            "reason": f"acceptance egress: 15 min for {HOST}",
        },
    )
    expect(status, {201}, window)
    window_id = str((window or {}).get("id") or "")
    assert window_id, f"the window answer has no id: {short(window)}"
    WINDOWS.append(window_id)

    met, allowed_after, last = probe_until("allowed", HOST)
    assert met, (
        f"{HOST} still answered {last['status'] or last['error']} {allowed_after:.0f} s after the "
        f"window opened (channel {channel})"
    )
    gone, gone_after = wait_alert_gone(HOST)
    assert gone, f"the alert for {HOST} is still there {gone_after:.0f} s after the window opened"

    status, _ = api(f"/traffic-windows/{window_id}", "DELETE")
    assert status in {200, 204, 404}, f"closing the window answered HTTP {status}"
    if window_id in WINDOWS:
        WINDOWS.remove(window_id)
    met, refused_after, last = probe_until("refused", HOST)
    assert met, (
        f"{HOST} answered {last['status'] or last['error']} {refused_after:.0f} s after the window "
        "was closed, wanted 403"
    )
    return (
        f"window {window_id[:8]} ({channel}, 15 min): allowed after {allowed_after:.0f} s, "
        f"alert gone after {gone_after:.0f} s, refused after {refused_after:.0f} s once closed"
    )


# ---------------------------------------------------------------------------
# Step 7: "allow everything" does the same for a second host
# ---------------------------------------------------------------------------


def check_allow_all() -> str:
    """Step 7: allow-everything allows a second host, answers its alert, and switching it off refuses again."""
    global ALLOW_ALL_OPEN
    before = probe(SECOND_HOST)
    assert before["refused"], (
        f"{SECOND_HOST} answered {before['status'] or before['error']} before allow-everything, wanted 403"
    )
    row, waited = wait_alert(SECOND_HOST)
    assert row is not None, (
        f"the refusal of {SECOND_HOST} produced no alert within {waited:.0f} s, so nothing could "
        f"answer it: {newest_row(SECOND_HOST)}"
    )

    # The switch closes every window of the sandbox; remember what was open so it
    # comes back afterwards.
    FOREIGN_WINDOWS.extend(sandbox_windows())

    status, answer = api(
        f"/sandboxes/{SANDBOX_ID}/quick",
        "PUT",
        {"what": "allow_all", "value": True, "minutes": 15},
    )
    expect(status, {200}, answer)
    ALLOW_ALL_OPEN = True

    met, allowed_after, last = probe_until("allowed", SECOND_HOST)
    assert met, (
        f"{SECOND_HOST} still answered {last['status'] or last['error']} {allowed_after:.0f} s after "
        "allow-everything was switched on"
    )
    gone, gone_after = wait_alert_gone(SECOND_HOST)
    assert gone, f"the alert for {SECOND_HOST} is still there {gone_after:.0f} s after allow-everything"

    status, answer = api(
        f"/sandboxes/{SANDBOX_ID}/quick",
        "PUT",
        {"what": "allow_all", "value": False, "minutes": None},
    )
    expect(status, {200}, answer)
    ALLOW_ALL_OPEN = False
    met, refused_after, last = probe_until("refused", SECOND_HOST)
    assert met, (
        f"{SECOND_HOST} answered {last['status'] or last['error']} {refused_after:.0f} s after "
        "allow-everything was switched off, wanted 403"
    )
    restored = restore_windows(FOREIGN_WINDOWS)
    FOREIGN_WINDOWS.clear()
    return (
        f"allow everything: {SECOND_HOST} allowed after {allowed_after:.0f} s, alert gone after "
        f"{gone_after:.0f} s, refused after {refused_after:.0f} s once off"
        + (f", {restored} window(s) another owner had open re-opened" if restored else "")
    )


# ---------------------------------------------------------------------------
# Step 8: a DNS deny refuses the name, at the resolver or at the proxy
# ---------------------------------------------------------------------------


def check_dns_deny() -> str:
    """Step 8: a DNS deny rule blocks the name on the channel this runtime has.

    Both runtimes honour the same rule and the same decision; only the place where
    the name is denied differs. A gateway sandbox resolves names itself, so the
    lookup is refused and the event is a DNS event on channel `dns`. A Docker
    sandbox has no resolver at all (the `runtime` network is internal), so a
    lookup cannot be observed there and the proof belongs at the proxy: the rule
    turns a request the network rules allow into a 403.
    """
    if RUNTIME == "docker":
        return dns_deny_at_proxy()
    return dns_deny_at_resolver()


def dns_deny_at_resolver() -> str:
    """Step 8 on a runtime that resolves names: the lookup is refused, alert on dns."""
    resolve = (
        "import socket, sys\n"
        "try:\n"
        "    print(socket.gethostbyname(sys.argv[1]))\n"
        "except OSError as error:\n"
        "    print('refused:', error)\n"
    )
    # A control first: without a working resolver any deny is indistinguishable
    # from a resolver that never answered.
    code, out, err = exec_py(resolve, "example.org", timeout=30)
    control = (out.strip() or (err.strip().splitlines()[-1:] or [""])[0])[:120]
    assert code == 0 and "refused:" not in control, (
        f"names do not resolve inside the sandbox at all ({control!r}), so a DNS decision "
        "cannot be observed; only the egress proxy resolves destinations"
    )

    create_dns_deny_rule()

    code, out, err = exec_py(resolve, DNS_HOST, timeout=30)
    lines = out.strip().splitlines()
    if not lines and err.strip():
        lines = err.strip().splitlines()[-1:]
    resolver = (lines[0] if lines else "no answer")[:120]

    # The refusal itself is the evidence, not the alert: a gateway sandbox's
    # policy DNS answers names from its own compiled policy, and an alert about
    # the name can exist without any Nestbox rule. Only a lookup that worked
    # before the rule and fails after it is the rule's doing.
    assert "refused:" in resolver, (
        f"{DNS_HOST} still resolves to {resolver!r} after the DNS deny rule was created; a "
        "gateway sandbox resolves through the platform's policy DNS, and that resolver does "
        "not read the control API's DNS rules (they feed the proxy's decision only), so an "
        "alert about this name is not evidence that the rule denied anything"
    )

    row, seconds = wait_alert(DNS_HOST, channel="dns")
    if row is None:
        rows = alert_rows(DNS_HOST)
        raise AssertionError(
            f"the DNS deny for {DNS_HOST} produced no alert on channel dns within {ALERT_SETTLE} s; "
            f"the resolver answered {resolver!r} and the alert list has {len(rows)} row(s) for it"
            + (f" on channel {rows[0].get('channel')}" if rows else "")
        )
    return (
        f"a DNS deny for {DNS_HOST} is an alert on channel dns after {seconds:.0f} s "
        f"(reason {row.get('reason')}); the resolver answered {resolver!r}"
    )


def create_dns_deny_rule() -> str:
    """Create the deny rule step 8 proves; returns its id. Cleanup deletes it again."""
    status, created = api(
        "/dns-rules",
        "POST",
        {
            "id": str(uuid.uuid4()),
            "environment_id": ENVIRONMENT,
            "policy_id": None,
            "sandbox_id": SANDBOX_ID,
            "action": "deny",
            "pattern": DNS_HOST,
            "priority": 10,
            "enabled": True,
            "version": 0,
        },
    )
    expect(status, {201}, created)
    rule_id = str((created or {}).get("id") or "")
    assert rule_id, f"the dns rule answer has no id: {short(created)}"
    DNS_RULES.append(rule_id)
    return rule_id


def probe_tls(host: str) -> dict:
    """One HTTPS request to `host` through the proxy, the way a browser makes it.

    The proxy decides the CONNECT, before a single byte is tunnelled, so the
    CONNECT's own status is the decision: `%{http_connect}` is 403 for a refusal
    and 200 when the request may proceed (the page's status is then separate).
    """
    assert PROXY_URL, "no proxy address: step 1 did not find one"
    url = f"https://{host}/"
    script = (
        f"curl -sS --max-time 25 -o /dev/null -w '%{{http_connect}}' "
        f"-x {shlex.quote(PROXY_URL)} {shlex.quote(url)}"
    )
    code, out, err = exec_sh(script, timeout=45)
    connect = out.strip()
    error = err.strip().splitlines()[-1] if err.strip() else ""
    return {
        "host": host,
        "status": connect,
        "error": error[:120],
        "refused": connect == "403",
        "allowed": connect == "200",
        "code": code,
    }


def probe_tls_until(want: str, host: str, seconds: int = POLICY_SETTLE) -> tuple[bool, float, dict]:
    """Probe `host` over HTTPS until the CONNECT verdict is `want`; returns (met, seconds, last)."""
    started = time.monotonic()
    last: dict = {}
    while True:
        last = probe_tls(host)
        if last["refused" if want == "refused" else "allowed"]:
            return True, time.monotonic() - started, last
        if time.monotonic() - started >= seconds:
            return False, time.monotonic() - started, last
        time.sleep(2)


def wait_decision(host: str, reason: str, seconds: int = ALERT_SETTLE) -> tuple[dict | None, float]:
    """Poll the decisions view until this run's newest row for `host` carries `reason`.

    The view groups by host, port, protocol and channel and keeps rows from the
    last five minutes, so only rows refreshed after this probe started count: a
    run a minute ago left its own rows behind.
    """
    since = datetime.fromtimestamp(time.time() - 5, timezone.utc)
    started = time.monotonic()
    while True:
        status, payload = api(f"/traffic/decisions?window=5m&sandbox={SANDBOX_ID}")
        expect(status, {200}, payload)
        rows: list[dict] = []
        for row in items_of(payload):
            if str(row.get("host", "")).lower() != host.lower():
                continue
            if str(row.get("protocol", "")).lower() != "https":
                continue
            try:
                stamp = datetime.fromisoformat(str(row.get("last_seen") or "").replace("Z", "+00:00"))
            except ValueError:
                continue
            if stamp >= since:
                rows.append(row)
        rows.sort(key=lambda row: str(row.get("last_seen") or ""))
        if rows and str(rows[-1].get("reason")) == reason:
            return rows[-1], time.monotonic() - started
        if time.monotonic() - started >= seconds:
            return (rows[-1] if rows else None), time.monotonic() - started
        time.sleep(2)


def wait_channel_alert(host: str, channel: str, seconds: int = ALERT_SETTLE) -> tuple[dict | None, float]:
    """Poll the alert list until this run has a row for `host` on `channel`.

    One host can have two rows, one per channel, so the row itself is compared
    and not only the newest one: the point of the step is which channel the
    refusal really was logged on.
    """
    start = datetime.fromisoformat(RUN_START.replace("Z", "+00:00"))
    started = time.monotonic()
    while True:
        for row in alert_rows(host):
            if str(row.get("channel")) != channel:
                continue
            try:
                stamp = datetime.fromisoformat(str(row.get("last_at") or "").replace("Z", "+00:00"))
            except ValueError:
                continue
            if stamp >= start:
                return row, time.monotonic() - started
        if time.monotonic() - started >= seconds:
            return None, time.monotonic() - started
        time.sleep(1)


def dns_deny_at_proxy() -> str:
    """Step 8 on a runtime with no resolver: the proxy refuses the name it now forbids.

    The control API only consults the DNS rules for a request the network rules
    would let through (`response.decision != Deny` in `policy_service`), so the
    rule is proved in the only shape it can show: a proxy window allows the host,
    the DNS rule is added, and the same request is refused with `reason: rule`.
    """
    before = probe_tls(DNS_HOST)
    assert before["refused"], (
        f"{DNS_HOST} answered CONNECT {before['status'] or before['error']} through the proxy "
        f"before any DNS rule, wanted 403: the step needs a name the proxy refuses by default, "
        "so that the rule is the only thing that can allow or deny it"
    )
    default_row, _ = wait_decision(DNS_HOST, "default_deny")
    assert default_row is not None and str(default_row.get("reason")) == "default_deny", (
        f"the refusal of {DNS_HOST} is not recorded as default_deny before the rule: "
        f"{short(default_row)}"
    )

    status, window = api(
        "/traffic-windows",
        "POST",
        {
            "sandbox_id": SANDBOX_ID,
            "minutes": 5,
            "unlimited": False,
            "mode": "bypass",
            "channel": "proxy",
            "reason": f"acceptance egress: prove the DNS deny for {DNS_HOST} at the proxy",
        },
    )
    expect(status, {201}, window)
    window_id = str((window or {}).get("id") or "")
    assert window_id, f"the window answer has no id: {short(window)}"
    WINDOWS.append(window_id)

    met, allowed_after, last = probe_tls_until("allowed", DNS_HOST)
    assert met, (
        f"{DNS_HOST} still answered CONNECT {last['status'] or last['error']} "
        f"{allowed_after:.0f} s after a proxy window opened; without an allowed request the "
        "DNS rule has nothing to deny"
    )

    create_dns_deny_rule()

    met, refused_after, last = probe_tls_until("refused", DNS_HOST)
    assert met, (
        f"{DNS_HOST} answered CONNECT {last['status'] or last['error']} {refused_after:.0f} s "
        f"after the DNS deny rule was created, wanted 403"
    )
    row, _ = wait_decision(DNS_HOST, "rule")
    assert row is not None and str(row.get("reason")) == "rule", (
        f"the refusal of {DNS_HOST} is not recorded as decided by a rule: {short(row)} — the DNS "
        "rule only relabels a request the rules would have allowed, and this is that record"
    )
    channel = str(row.get("channel") or "")
    assert channel == "tunnel", (
        f"the decision for {DNS_HOST} names channel {channel!r}; a denied HTTPS request is a "
        "CONNECT the proxy answered itself, which it logs as `tunnel` (`proxy` is the plain-HTTP "
        "channel, `inspected` a decrypted request, `dns` a resolver event this runtime has none of)"
    )

    alert, alert_after = wait_channel_alert(DNS_HOST, channel)
    assert alert is not None, (
        f"the DNS deny for {DNS_HOST} produced no alert on channel {channel} within "
        f"{ALERT_SETTLE} s: {newest_row(DNS_HOST)}"
    )
    assert str(alert.get("reason")) == "rule", (
        f"the alert for {DNS_HOST} says reason {alert.get('reason')!r}, wanted rule: the decision "
        "that produced it was taken by the DNS rule and not by the default"
    )

    status, _ = api(f"/traffic-windows/{window_id}", "DELETE")
    assert status in {200, 204, 404}, f"closing the window answered HTTP {status}"
    if window_id in WINDOWS:
        WINDOWS.remove(window_id)
    return (
        f"a DNS deny for {DNS_HOST} refuses it at the proxy: 403 by default, allowed after "
        f"{allowed_after:.0f} s under a proxy window, refused again {refused_after:.0f} s after the "
        f"rule with reason rule (channel {channel}, alert after {alert_after:.0f} s); the sandbox "
        "has no resolver, so the name is denied in the tunnel, not in a lookup"
    )


# ---------------------------------------------------------------------------
# Step 9: Chrome loads the page through its debugging port
# ---------------------------------------------------------------------------

# Speaks the DevTools protocol over a WebSocket by hand: the container has no
# websocket client, and the page must be loaded by the Chrome the sandbox runs.
CDP_PAGE = r'''
import base64, json, os, socket, struct, sys, time, urllib.parse, urllib.request

def targets():
    with urllib.request.urlopen("http://127.0.0.1:9222/json/list", timeout=5) as answer:
        return json.load(answer)

def connect(url):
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

def messages(sock, seconds):
    buffer = b""
    deadline = time.time() + seconds
    while time.time() < deadline:
        sock.settimeout(max(0.2, deadline - time.time()))
        try:
            chunk = sock.recv(65536)
        except socket.timeout:
            return
        if not chunk:
            return
        buffer += chunk
        while len(buffer) >= 2:
            first, second = buffer[0], buffer[1]
            length, offset = second & 0x7F, 2
            if length == 126:
                if len(buffer) < 4:
                    break
                length, offset = struct.unpack("!H", buffer[2:4])[0], 4
            elif length == 127:
                if len(buffer) < 10:
                    break
                length, offset = struct.unpack("!Q", buffer[2:10])[0], 10
            if len(buffer) < offset + length:
                break
            payload, buffer = buffer[offset:offset + length], buffer[offset + length:]
            if first & 0x0F == 0x1:
                yield json.loads(payload.decode("utf-8", "replace"))

def main(url):
    pages = [t for t in targets() if t.get("type") == "page"]
    if not pages:
        print(json.dumps({"error": "the debugging port lists no page target"}))
        return
    sock = connect(pages[0]["webSocketDebuggerUrl"])
    send(sock, {"id": 1, "method": "Page.enable"})
    send(sock, {"id": 2, "method": "Network.enable"})
    send(sock, {"id": 3, "method": "Page.navigate", "params": {"url": url}})
    result = {"navigate": None, "loaded": False, "url": None, "title": None, "failures": []}
    deadline = time.time() + 45
    while time.time() < deadline:
        for message in messages(sock, 3):
            if message.get("id") == 3:
                answer = message.get("result") or {}
                result["navigate"] = {
                    "errorText": answer.get("errorText"),
                    "frameId": answer.get("frameId"),
                }
            elif message.get("method") == "Page.loadEventFired":
                result["loaded"] = True
            elif message.get("method") == "Network.loadingFailed":
                facts = message.get("params") or {}
                text = str(facts.get("errorText") or "")
                if text.startswith("net::") and facts.get("type") == "Document":
                    result["failures"].append(text)
        if result["navigate"] is not None and (result["loaded"] or result["navigate"].get("errorText")):
            break
    send(sock, {"id": 4, "method": "Runtime.evaluate",
                "params": {"expression": "JSON.stringify({u: location.href, t: document.title})",
                           "returnByValue": True}})
    for message in messages(sock, 5):
        if message.get("id") == 4:
            try:
                value = json.loads((message.get("result") or {}).get("result", {}).get("value") or "{}")
                result["url"], result["title"] = value.get("u"), value.get("t")
            except (ValueError, KeyError, TypeError):
                pass
            break
    print(json.dumps(result))

try:
    main(sys.argv[1])
except Exception as error:
    print(json.dumps({"error": str(error)[:200]}))
'''


def proxy_decisions(host: str, minutes: int = 10) -> list[dict]:
    """The egress proxy's own log lines for one host during the last `minutes`."""
    code, out, err = docker(
        ["logs", "--since", f"{minutes}m", PROXY_CONTAINER],
        timeout=60,
    )
    if code != 0:
        raise AssertionError(
            f"the proxy log of {PROXY_CONTAINER} could not be read: "
            f"{(err.strip().splitlines() or ['no output'])[-1][:120]}"
        )
    rows: list[dict] = []
    for line in out.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        if str(row.get("target_host") or "") == host and str(row.get("sandbox") or "") == SANDBOX_ID:
            rows.append(row)
    return rows


def check_page() -> str:
    """Step 9: Chrome loads the page through the debugging port and the proxy sees it."""
    global PAGE_STARTED, PAGE_ENDED
    # The user's own flow: the page is refused, and "allow 15 min" is what makes it load.
    # Open that window here (teardown closes it), then drive the real browser at it.
    channel = str((alert_rows(PAGE_HOST) or [{}])[0].get("channel") or "proxy")
    status, window = api(
        "/traffic-windows",
        "POST",
        {
            "sandbox_id": SANDBOX_ID,
            "minutes": 15,
            "unlimited": False,
            "mode": "bypass",
            "channel": channel,
            "reason": f"acceptance egress: 15 min for {PAGE_HOST}",
        },
    )
    expect(status, {201}, window)
    window_id = str((window or {}).get("id") or "")
    assert window_id, f"the window answer has no id: {short(window)}"
    WINDOWS.append(window_id)
    PAGE_STARTED = datetime.now(timezone.utc)
    code, out, err = exec_py(CDP_PAGE, f"https://{PAGE_HOST}/", timeout=120)
    assert code == 0, (
        f"the DevTools client did not run: {(err.strip().splitlines() or ['no output'])[-1][:160]}"
    )
    line = [row for row in out.splitlines() if row.strip().startswith("{")]
    assert line, f"the DevTools client printed no result: {(out + err)[:160]}"
    result = json.loads(line[-1])
    assert not result.get("error"), f"Chrome's debugging port: {result['error']}"
    navigate = result.get("navigate") or {}
    error_text = navigate.get("errorText")
    assert not error_text, f"Page.navigate ended with {error_text} for https://{PAGE_HOST}/"
    assert not result.get("failures"), f"the page failed to load: {result['failures']}"
    assert result.get("loaded"), f"no load event for https://{PAGE_HOST}/ within 45 s"
    PAGE_ENDED = datetime.now(timezone.utc)

    decisions = proxy_decisions(PAGE_HOST)
    assert decisions, (
        f"Chrome loaded https://{PAGE_HOST}/ but the egress proxy logged no decision for this "
        "sandbox, so the page did not go through the chain"
    )
    verdict = {str(row.get("decision")) for row in decisions}
    assert "allow" in verdict, f"the proxy refused the page: {sorted(verdict)}"
    kinds = {str(row.get("listener")) for row in decisions}
    return (
        f"https://{PAGE_HOST}/ loaded ({result.get('title') or 'no title'}) with no net::ERR_*; "
        f"the proxy logged {len(decisions)} decision(s) for it ({', '.join(sorted(kinds))}), allow among them"
    )


# ---------------------------------------------------------------------------
# Step 10: no refusal of the page is silent
# ---------------------------------------------------------------------------

def _log_stamp(value: object) -> datetime | None:
    """An Envoy access-log `ts` as a timezone-aware datetime, or None."""
    text = str(value or "").strip()
    if not text:
        return None
    try:
        stamp = datetime.fromisoformat(text.replace("Z", "+00:00"))
    except ValueError:
        return None
    return stamp if stamp.tzinfo else stamp.replace(tzinfo=timezone.utc)


def check_no_silent_refusal() -> str:
    """Step 10: every refusal the page produced carried a decision and a sandbox.

    A refusal is silent when the proxy sent 403 or 503 without a decision, or
    when the line names no sandbox: the operator then sees "refused" with no
    answer and no alert. Client resets (`status` 0) are not refusals — no
    response was sent at all — and `docs/brain/egress-decision.md` says what
    they are. Only lines whose start time lies inside the page's span count, so
    unrelated traffic of the same node cannot make this step fail.
    """
    assert PAGE_STARTED is not None and PAGE_ENDED is not None, (
        "chrome-page did not record the page's time span; run it before this step"
    )
    # A node posts its batch a moment after the page settles; the proxy logs
    # itself are written immediately, so a short wait is enough.
    time.sleep(2)
    code, out, err = docker(["logs", "--since", "300s", PROXY_CONTAINER], timeout=60)
    assert code == 0, (
        f"the proxy log of {PROXY_CONTAINER} could not be read: "
        f"{(err.strip().splitlines() or ['no output'])[-1][:120]}"
    )
    refusals = 0
    silent: list[str] = []
    for line in out.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            row = json.loads(line)
        except json.JSONDecodeError:
            continue
        stamp = _log_stamp(row.get("ts"))
        if stamp is None or stamp < PAGE_STARTED or stamp > PAGE_ENDED:
            continue
        try:
            status = int(str(row.get("status") or "0"))
        except ValueError:
            continue
        if status not in {403, 503}:
            continue
        sandbox = str(row.get("sandbox") or "").strip()
        decision = str(row.get("decision") or "").strip()
        # A refusal of another sandbox is that sandbox's business; a line with
        # no sandbox is everyone's, because nobody can answer it.
        if sandbox and sandbox != SANDBOX_ID:
            continue
        refusals += 1
        if not decision or not sandbox:
            silent.append(
                f"{row.get('target_host') or row.get('host')} {status} "
                f"decision={decision or 'null'} sandbox={sandbox or 'null'}"
            )
    assert not silent, (
        f"{len(silent)} of {refusals} refusal(s) in the page's span had no decision or no "
        f"sandbox: {'; '.join(silent[:3])}"
    )
    return (
        f"{refusals} refusal(s) in the page's span, every one carried a decision and a sandbox"
    )



# ---------------------------------------------------------------------------
# Step 10: the accounting proxy is not a way around the chain
# ---------------------------------------------------------------------------

ACCOUNTING_PROBE = r'''
import json
import os
import re
import sys
import urllib.error
import urllib.request
from urllib.parse import urlsplit

# The sandbox's own model base URL is the identity: the control plane wrote the
# sandbox's name and its mac into it, and nothing else in the container has them.
# A pack with no model endpoint (a desktop) has none; the script then passes the
# proxy origin and the name, and only the refusals can be shown.
KEYS = ("OPENAI_BASE_URL", "ANTHROPIC_BASE_URL", "OPENAI_API_BASE")

def base_url():
    for key in KEYS:
        value = os.environ.get(key, "")
        if "/s/" in value:
            return key, value
    return "", ""

def call(url, headers=None):
    """One GET that ignores the sandbox's proxy: the point is the direct hop."""
    request = urllib.request.Request(url, headers=headers or {}, method="GET")
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=20) as answer:
            return answer.status, answer.read(4096).decode("utf-8", "replace")
    except urllib.error.HTTPError as error:
        return error.code, error.read(4096).decode("utf-8", "replace")
    except Exception as error:  # noqa: BLE001 - the step reports what happened
        return 0, "%s: %s" % (type(error).__name__, error)

arg_origin = sys.argv[1] if len(sys.argv) > 1 else ""
arg_name = sys.argv[2] if len(sys.argv) > 2 else ""
key, base = base_url()
name, mac, origin = arg_name, "", arg_origin
if base:
    parts = urlsplit(base)
    found = re.search(r"/s/([A-Za-z0-9][A-Za-z0-9._-]*?)(\.[0-9a-f]{16})?(?=/|$)", parts.path)
    if found:
        name, mac = found.group(1), (found.group(2) or "")
        origin = "%s://%s" % (parts.scheme, parts.netloc)
if not origin or not name:
    print(json.dumps({"error": "no accounting proxy origin and no sandbox name"}))
    raise SystemExit(0)

# A mac that is not this sandbox's: the same 16 hex digits with the first one
# changed, so it is wrong rather than a different, valid proof.
wrong = ("f" if not mac.endswith("f") else "0") + mac[2:] if mac else "ffffffffffffffff"
own = "/s/%s%s" % (name, mac)
foreign = "%s%s/u/http/example.com/" % (origin, own)
own_answer = call(foreign)
no_mac = call("%s/s/%s/u/http/example.com/" % (origin, name))
wrong_mac = call("%s/s/%s.%s/u/http/example.com/" % (origin, name, wrong))
print(json.dumps({
    "env": key or "(none)",
    "name": name,
    "origin": origin,
    "has_mac": bool(mac),
    "own_status": own_answer[0],
    "own_body": own_answer[1][:200],
    "no_mac_status": no_mac[0],
    "no_mac_body": no_mac[1][:200],
    "wrong_mac_status": wrong_mac[0],
    "wrong_mac_body": wrong_mac[1][:200],
}))
'''

def accounting_origin() -> str:
    """Where a sandbox of this runtime reaches the accounting proxy."""
    if RUNTIME == "openshell":
        return "http://host.openshell.internal:18099"
    return "http://accounting-proxy:8099"

def check_accounting_bypass() -> str:
    """Step 10: the accounting proxy refuses what it was not configured for.

    Probes from inside the sandbox, with the sandbox's own model base URL as the
    identity — so the run proves the real value the agent uses, not one the script
    made up:

    1. its own proven prefix with a foreign upstream (`/u/http/example.com/`) is
       refused and `Example Domain` never arrives;
    2. its name with a mac that is not its own is refused;
    3. its name without a mac is refused.

    With a mac the refusal is `403 upstream.not_allowed` and it must appear in
    `/alerts` on channel `accounting`: a relay that was refused and left no trace
    would be a refusal nobody can answer. A sandbox whose pack has no model
    endpoint (a desktop) carries no proof, so only the two `401`s can be shown
    there; the step then warns instead of pretending it proved the rest — run it
    on an agent sandbox (`claude-01`) for the full set.

    Nothing is created, so nothing has to be undone.
    """
    code, out, err = exec_py(
        ACCOUNTING_PROBE, argument=f"{accounting_origin()} {SANDBOX_NAME}", timeout=120
    )
    assert code == 0, (
        "the probe did not run inside the sandbox: "
        f"{(err.strip().splitlines() or ['no output'])[-1][:200]}"
    )
    line = [row for row in out.splitlines() if row.strip().startswith("{")]
    assert line, f"the probe printed no result: {(out + err)[:200]}"
    result = json.loads(line[-1])
    assert not result.get("error"), result["error"]

    # Before ADR 0073 every one of these answered 200 with `Example Domain` in the
    # body: the request left the appliance with no decision and no row.
    probes = [
        ("without a mac", result["no_mac_status"], result["no_mac_body"]),
        ("with a foreign mac", result["wrong_mac_status"], result["wrong_mac_body"]),
    ]
    if result["has_mac"]:
        probes.append(
            ("with a foreign upstream", result["own_status"], result["own_body"])
        )
    for label, status, body in probes:
        assert status != 200, (
            f"the accounting proxy relayed {HOST} {label} (HTTP {status}): the bypass is open. "
            f"{body[:120]!r}"
        )
        assert "Example Domain" not in body, f"{HOST} arrived {label}, so the request went out"

    assert result["no_mac_status"] == 401, (
        f"a path without a mac answered {result['no_mac_status']}, wanted 401"
    )
    assert result["wrong_mac_status"] == 401, (
        f"a path with a foreign mac answered {result['wrong_mac_status']}, wanted 401"
    )

    if not result["has_mac"]:
        raise Warning(
            f"{result['name']} carries no model base URL, so it has no proof to present: the "
            f"proxy answered 401 for {HOST} with no mac and with a foreign one (before ADR 0073 "
            "both answered 200). Run this step on an agent sandbox (claude-01) for the 403 and "
            "the alert, which need a mac"
        )

    own = result["own_status"]
    assert own == 403, (
        f"the accounting proxy answered {own} for a foreign upstream "
        f"({result['own_body'][:120]!r}), wanted 403 upstream.not_allowed"
    )

    # The refusal has to be visible where an operator looks. Both the egress
    # refusal and this one are rows for the same host; the channel tells them apart.
    started = time.monotonic()
    row = None
    while time.monotonic() - started < ALERT_SETTLE:
        for candidate in alert_rows(HOST):
            if str(candidate.get("channel")) == "accounting":
                row = candidate
                break
        if row is not None:
            break
        time.sleep(1)
    assert row is not None, (
        f"no alert on channel 'accounting' for {HOST} within {ALERT_SETTLE} s of the refusal: "
        f"{newest_row(HOST)}"
    )
    return (
        "the accounting proxy refused a foreign upstream under this sandbox's own proof (403, no "
        "page), and refused a path without a mac and with a foreign one (401 each); the refusal is "
        f"an alert on channel accounting (count {row.get('count')})"
    )

# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


def run(name: str, function) -> None:
    """Run one step; it returns a message, raises AssertionError for FAIL or Warning for WARN."""
    try:
        message = function()
    except Warning as warning:
        WARNINGS.append(name)
        print(f"WARN {name}: {warning}")
    except AssertionError as failure:
        FAILURES.append(name)
        print(f"FAIL {name}: {failure}")
    except Exception as failure:  # noqa: BLE001 - one broken step must not stop the run
        FAILURES.append(name)
        print(f"FAIL {name}: exception {failure}"[:300])
    else:
        PASSED.append(name)
        print(f"ok {name}: {message}")


def teardown() -> None:
    """Close what this run opened, so the box is as it was before."""
    for window_id in list(WINDOWS):
        status, _ = api(f"/traffic-windows/{window_id}", "DELETE")
        WINDOWS.remove(window_id)
        print(f"{'ok' if status in {200, 204, 404} else 'WARN'} cleanup: window {window_id[:8]} closed, HTTP {status}")
    if ALLOW_ALL_OPEN:
        status, _ = api(
            f"/sandboxes/{SANDBOX_ID}/quick",
            "PUT",
            {"what": "allow_all", "value": False, "minutes": None},
        )
        print(f"{'ok' if status == 200 else 'WARN'} cleanup: allow-everything switched off, HTTP {status}")
        restored = restore_windows(FOREIGN_WINDOWS)
        if restored:
            print(f"ok cleanup: {restored} window(s) another owner had open re-opened")
        FOREIGN_WINDOWS.clear()
    for rule_id in list(RULES):
        status, _ = api(f"/network-rules/{rule_id}", "DELETE")
        RULES.remove(rule_id)
        print(f"{'ok' if status in {200, 204, 404} else 'WARN'} cleanup: rule {rule_id[:8]} deleted, HTTP {status}")
    for rule_id in list(DNS_RULES):
        status, _ = api(f"/dns-rules/{rule_id}", "DELETE")
        DNS_RULES.remove(rule_id)
        print(f"{'ok' if status in {200, 204, 404} else 'WARN'} cleanup: dns rule {rule_id[:8]} deleted, HTTP {status}")


def main() -> int:
    """Parse arguments, walk the chain, print the verdict."""
    global BASE, TOKEN, ENVIRONMENT, DOCKER, SANDBOX_NAME, PROXY_CONTAINER, RUN_START
    global HOST, SECOND_HOST, DNS_HOST, PAGE_HOST, ALERT_WINDOW
    parser = argparse.ArgumentParser(description="Acceptance of the egress chain of one sandbox.")
    parser.add_argument("--base", default=DEFAULT_BASE)
    parser.add_argument("--token", required=True, help="Admin bearer token.")
    parser.add_argument(
        "--environment",
        default=DEFAULT_ENVIRONMENT,
        help="Data center the token must work in. Sent as x-nestbox-environment and asserted on /auth/me first.",
    )
    parser.add_argument("--sandbox", required=True, help="Sandbox name, e.g. desktop-01.")
    parser.add_argument(
        "--docker",
        default="docker",
        help=(
            "How to reach the Docker CLI, e.g. 'sudo -n docker' or "
            "'ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker'. "
            "For an openshell sandbox it only names the box and how to reach it: "
            "in-sandbox commands go through `openshell sandbox exec` there."
        ),
    )
    parser.add_argument("--proxy-container", default=PROXY_CONTAINER, help="Container whose log carries the decisions.")
    parser.add_argument("--host", default=HOST, help="Neutral host for steps 4 to 6.")
    parser.add_argument("--second-host", default=SECOND_HOST, help="Second host for step 7.")
    parser.add_argument("--dns-host", default=DNS_HOST, help="Name the DNS deny rule covers in step 8.")
    parser.add_argument("--page-host", default=PAGE_HOST, help="Host Chrome loads in step 9.")
    parser.add_argument("--alert-window", default=ALERT_WINDOW, help="Alert window the run looks in: 5m, 15m, 1h or 24h.")
    arguments = parser.parse_args()

    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token
    ENVIRONMENT = arguments.environment
    DOCKER = shlex.split(arguments.docker)
    SANDBOX_NAME = arguments.sandbox
    PROXY_CONTAINER = arguments.proxy_container
    HOST = arguments.host
    SECOND_HOST = arguments.second_host
    DNS_HOST = arguments.dns_host
    PAGE_HOST = arguments.page_host
    ALERT_WINDOW = arguments.alert_window
    RUN_START = datetime.now(timezone.utc).isoformat().replace("+00:00", "Z")

    print(f"# egress acceptance for {SANDBOX_NAME} via {BASE} (alerts since {RUN_START})")
    run("setup-environment", check_environment)
    steps = [
        ("proxy-agreement", check_proxy_address),
        ("chrome-proxy-flag", check_chrome_flag),
        ("ca-state", check_ca_state),
        ("mode-default", check_mode_default),
        ("alert-refusal", check_alert),
        ("window-allow", check_window),
        ("allow-all", check_allow_all),
        ("dns-deny", check_dns_deny),
        ("chrome-page", check_page),
        ("no-silent-refusal", check_no_silent_refusal),
        ("accounting-bypass", check_accounting_bypass),
    ]
    try:
        run("setup-sandbox", resolve_sandbox)
        if "setup-sandbox" in FAILURES:
            for name, _ in steps:
                FAILURES.append(name)
                print(f"FAIL {name}: not run, the sandbox was not resolved")
        else:
            for name, function in steps:
                run(name, function)
    finally:
        teardown()

    print(
        f"# {len(PASSED)} ok, {len(WARNINGS)} WARN, {len(FAILURES)} FAIL"
        + (f": {', '.join(FAILURES)}" if FAILURES else "")
    )
    return 1 if FAILURES else 0


if __name__ == "__main__":
    sys.exit(main())
