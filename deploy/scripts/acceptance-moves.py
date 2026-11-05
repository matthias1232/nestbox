#!/usr/bin/env python3
"""Acceptance of sandbox moves on the appliance.

    python3 deploy/scripts/acceptance-moves.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --target-node nbt-node-wg \\
        --target-ssh "ssh -i ~/.ssh/nestbox_builder nestbox@nbt-node-wg"

The script proves the four promises the Moves page makes (ADR 0049):

1. A sandbox with a persistent root and a marker file travels local -> the target
   node -> local. The marker is read before, between and after the two moves, so
   the folders really moved with the sandbox rather than staying behind.
2. The terminal opens on both sides of a move. The check attaches the real
   terminal WebSocket and types a command; exec is used only for the marker and
   policy probes, because exec is not the terminal path.
3. Policy rules stay attached: a deny rule made before the move is listed after
   it, and a client in the sandbox is still refused by it.
4. A move that fails mid-restore rolls back. The target's runner is stopped just
   before the restore step, so the failure happens after the stop but before the
   switch-over; the move must end failed with the sandbox back on the source and
   the marker intact. The runner is started again in a finally block.

The same round trip is repeated with a Claude Code sandbox. Its persistent agent
home is where the sign-in state lives, so a marker written to `.claude.json` and
`.claude/` stands in for a real login: after a move those files must still exist.
A real OAuth token is not needed to prove that the directory travels.

``--recipe NAME`` adds the builder-recipe scene. It is honest about today's
limit: a builder image is built on one node and never pushed to the registry, so
the preflight of a move to a second node answers ``image_missing``. That is the
preflight doing its job; the scene reports the blocker and leaves the check as a
WARN instead of pretending the image was there. Every other scene uses the
``ubuntu-dev`` pack, whose image is on every node by policy.

Every check prints ``ok <name>: <message>``, ``WARN <name>: <message>`` or
``FAIL <name>: <message>``. The exit code is 1 when at least one check failed.
Standard library only; no secret is ever printed. Jobs started by this script
carry no ``source`` tag (the move route has no field for one), so their ids are
printed at the end for the runbook; they are the subject of the run, not stray
operator work.
"""
from __future__ import annotations

import argparse
import base64
import http.client
import json
import os
import shlex
import socket
import struct
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
DEFAULT_ENVIRONMENT = "00000000-0000-0000-0000-000000000002"
DEFAULT_LOCAL_NODE = "local"
DEFAULT_TARGET_NODE = "nbt-node-wg"
DEFAULT_RECIPE_MOUNT = "/workspace"
# The node package from `services/control-api-rust/src/services/node_join/apply.sh`.
NODE_DIR = "/opt/nestbox-node"

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = ""
TARGET_SSH = ""
KEEP = False

RESULTS: list[tuple[str, str, str]] = []
SANDBOXES: list[str] = []
ROOTS: list[str] = []
PREFIX = ""


def check(name: str, condition: bool, ok: str, fail: str = "") -> bool:
    """Record one assertion and print its line."""
    if condition:
        RESULTS.append(("ok", name, ok))
        print(f"ok {name}: {ok}")
    else:
        RESULTS.append(("FAIL", name, fail or ok))
        print(f"FAIL {name}: {fail or ok}")
    return condition


def warn(name: str, message: str) -> None:
    """Record a check that could not run, and why. Never changes the exit code."""
    RESULTS.append(("WARN", name, message))
    print(f"WARN {name}: {message}")


def skip(name: str, reason: str) -> None:
    """A WARN with the word "skip" in front, for a scene with a precondition."""
    warn(name, f"skipped: {reason}")


def describe(payload: object) -> str:
    """A short, secret-free rendering of a body for a FAIL line."""
    text = payload if isinstance(payload, str) else json.dumps(payload, ensure_ascii=True, sort_keys=True)
    return text[:240]


def api(path: str, method: str = "GET", body: object | None = None, timeout: int = 120) -> tuple[int, object]:
    """One call against the API; returns (status, parsed body)."""
    data = None if body is None else json.dumps(body).encode()
    headers = {
        "authorization": f"Bearer {TOKEN}",
        "accept": "application/json",
        "content-type": "application/json",
    }
    if ENVIRONMENT:
        headers["x-nestbox-environment"] = ENVIRONMENT
    request = urllib.request.Request(BASE + "/api/v1" + path, data=data, method=method, headers=headers)
    try:
        with urllib.request.urlopen(request, timeout=timeout) as answer:
            status, raw = answer.status, answer.read()
    except urllib.error.HTTPError as error:
        status, raw = error.code, error.read()
    try:
        return status, json.loads(raw or b"null")
    except json.JSONDecodeError:
        return status, {"raw": raw[:300].decode("utf-8", "replace")}


def answered(name: str, status: int, payload: object, good: set[int], message: str) -> bool:
    """Assert one call answered with a status from `good`."""
    if status in good:
        return check(name, True, message)
    return check(name, False, message, f"HTTP {status}: {describe(payload)}")


# ---------------------------------------------------------------------------
# Sandboxes, roots and jobs
# ---------------------------------------------------------------------------

def create_sandbox(name: str, pack_key: str, node: str, login: str | None = None) -> tuple[str, str]:
    """Create one sandbox on `node`; returns (id, failure text)."""
    body: dict[str, object] = {
        "name": name,
        "pack_key": pack_key,
        "node": node,
        "memory_limit": "1Gi",
        "cpu_limit": 1.0,
        "pids_limit": 256,
        # Forward proxy so the deny rule in the policy check is enforced by the
        # egress path the sandbox actually has, not left to a direct route.
        "egress_mode": "forward_proxy",
    }
    if login:
        body["login"] = login
    status, payload = api("/sandboxes", "POST", body, timeout=300)
    if status != 201 or not isinstance(payload, dict) or not payload.get("id"):
        return "", f"HTTP {status}: {describe(payload)}"
    SANDBOXES.append(str(payload["id"]))
    return str(payload["id"]), ""


def sandbox(sandbox_id: str) -> tuple[int, dict]:
    """Read one sandbox row."""
    status, payload = api(f"/sandboxes/{sandbox_id}")
    return status, payload if isinstance(payload, dict) else {}


def wait_status(sandbox_id: str, wanted: set[str], seconds: int = 240) -> str:
    """Poll a sandbox until its status is one of `wanted`; returns the last status seen."""
    deadline = time.time() + seconds
    last = "unknown"
    while time.time() < deadline:
        _, row = sandbox(sandbox_id)
        last = str(row.get("status") or "unknown")
        if last in wanted:
            return last
        time.sleep(2)
    return last


def exec_in(sandbox_id: str, command: list[str], timeout: int = 60) -> tuple[int | None, str]:
    """Run one argument vector inside a sandbox; returns (exit code, output)."""
    status, payload = api(
        f"/sandboxes/{sandbox_id}/exec",
        "POST",
        {"command": command, "timeout_seconds": timeout},
        timeout=timeout + 15,
    )
    if status != 200 or not isinstance(payload, dict):
        return None, f"HTTP {status}: {describe(payload)}"
    return payload.get("exit_code"), str(payload.get("output") or "")


def create_root(node: str, slug: str) -> tuple[str, str]:
    """Create one project root on a node; returns (id, failure text)."""
    status, payload = api("/persistent-roots", "POST", {"kind": "project", "node": node, "slug": slug})
    if status != 201 or not isinstance(payload, dict) or not payload.get("id"):
        return "", f"HTTP {status}: {describe(payload)}"
    ROOTS.append(str(payload["id"]))
    return str(payload["id"]), ""


def mount_root(root_id: str, sandbox_id: str, path: str) -> tuple[int, object]:
    """Mount a root into a sandbox at an absolute path."""
    return api(
        f"/persistent-roots/{root_id}/mount",
        "POST",
        {"sandbox_id": sandbox_id, "mount_path": path, "read_only": False},
    )


def recreate(sandbox_id: str) -> tuple[int, object]:
    """Recreate a sandbox so a new mount row reaches its container."""
    return api(f"/sandboxes/{sandbox_id}/recreate", "POST", {}, timeout=300)


def wait_move(move_id: str, seconds: int = 1200, stop_at: set[str] | None = None, on_step=None) -> dict:
    """Poll one move until it is terminal, or until `stop_at` is reached."""
    deadline = time.time() + seconds
    last = ""
    while time.time() < deadline:
        status, payload = api(f"/sandbox-moves/{move_id}")
        if status != 200 or not isinstance(payload, dict):
            return {"state": "unknown", "error": f"HTTP {status}: {describe(payload)}", "step": ""}
        step = str(payload.get("step") or "")
        if step and step != last:
            print(f"    move {move_id[:8]} step {step} ({payload.get('state')})")
            last = step
        if on_step and step in (stop_at or set()):
            on_step(payload)
            on_step = None
        if payload.get("state") in {"done", "failed"}:
            return payload
        time.sleep(1)
    return {"state": "timeout", "error": f"move {move_id} did not finish in {seconds}s", "step": last}


def start_move(sandbox_id: str, target: str) -> tuple[str, str]:
    """Start one move; returns (move id, failure text)."""
    status, payload = api(f"/sandboxes/{sandbox_id}/move", "POST", {"node": target}, timeout=120)
    if status != 202 or not isinstance(payload, dict) or not payload.get("id"):
        return "", f"HTTP {status}: {describe(payload)}"
    return str(payload["id"]), ""


def preflight(sandbox_id: str, target: str) -> tuple[int, dict]:
    """Ask whether a move can work, before anything stops."""
    status, payload = api(f"/sandboxes/{sandbox_id}/move-preflight?node={urllib.parse.quote(target)}")
    return status, payload if isinstance(payload, dict) else {}


def blocker_codes(answer: dict) -> list[str]:
    """The stable codes of a preflight's blockers."""
    return [str(item.get("code")) for item in answer.get("blockers") or [] if isinstance(item, dict)]


# ---------------------------------------------------------------------------
# The terminal WebSocket, because that is the path a person actually uses
# ---------------------------------------------------------------------------

def _ws_frame(text: str) -> bytes:
    """One masked client text frame."""
    payload = text.encode()
    mask = os.urandom(4)
    header = bytearray([0x81])
    length = len(payload)
    if length < 126:
        header.append(0x80 | length)
    elif length < 65536:
        header.append(0x80 | 126)
        header += struct.pack(">H", length)
    else:
        header.append(0x80 | 127)
        header += struct.pack(">Q", length)
    header += mask
    return bytes(header) + bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))


def _ws_read(sock: socket.socket) -> tuple[int, bytes] | None:
    """One server frame as (opcode, payload), or None when the peer closed."""
    head = sock.recv(2)
    if len(head) < 2:
        return None
    first, second = head[0], head[1]
    opcode = first & 0x0F
    length = second & 0x7F
    if length == 126:
        length = struct.unpack(">H", sock.recv(2))[0]
    elif length == 127:
        length = struct.unpack(">Q", sock.recv(8))[0]
    masked = bool(second & 0x80)
    mask = sock.recv(4) if masked else b""
    body = b""
    while len(body) < length:
        chunk = sock.recv(length - len(body))
        if not chunk:
            break
        body += chunk
    if masked:
        body = bytes(byte ^ mask[index % 4] for index, byte in enumerate(body))
    return opcode, body


def terminal_expect(sandbox_id: str, command: str, expected: str, seconds: int = 30) -> tuple[bool, str]:
    """Attach the terminal WebSocket, type one command and look for its output."""
    parsed = urllib.parse.urlparse(BASE)
    secure = parsed.scheme == "https"
    host = parsed.hostname or "127.0.0.1"
    port = parsed.port or (443 if secure else 80)
    tab = f"acc-{uuid.uuid4().hex[:8]}"
    path = f"/api/v1/sandboxes/{sandbox_id}/terminal?tab={tab}"
    key = base64.b64encode(os.urandom(16)).decode()
    headers = {
        "authorization": f"Bearer {TOKEN}",
        "accept": "*/*",
        "connection": "Upgrade",
        "upgrade": "websocket",
        "sec-websocket-key": key,
        "sec-websocket-version": "13",
        "sec-websocket-protocol": "nestbox-terminal",
    }
    if ENVIRONMENT:
        headers["x-nestbox-environment"] = ENVIRONMENT
    if secure:
        connection = http.client.HTTPSConnection(host, port, timeout=seconds)
    else:
        connection = http.client.HTTPConnection(host, port, timeout=seconds)
    try:
        connection.request("GET", path, headers=headers)
        answer = connection.getresponse()
        if answer.status != 101:
            body = answer.read()[:200].decode("utf-8", "replace")
            return False, f"HTTP {answer.status}: {body}"
        sock = connection.sock
        sock.settimeout(1.0)
        sock.sendall(_ws_frame(command + "\n"))
        deadline = time.time() + seconds
        seen = ""
        while time.time() < deadline:
            try:
                frame = _ws_read(sock)
            except socket.timeout:
                continue
            except OSError as error:
                return False, f"socket: {error}"
            if frame is None:
                break
            opcode, body = frame
            if opcode == 0x8:
                break
            if opcode == 0x1:
                seen += body.decode("utf-8", "replace")
                if expected in seen:
                    return True, seen[-200:]
        return False, f"no {expected!r} in terminal output: {seen[-200:]!r}"
    finally:
        connection.close()


# ---------------------------------------------------------------------------
# The target's runner, for the forced-failure scene
# ---------------------------------------------------------------------------

def target_ssh(command: str, timeout: int = 90) -> tuple[int, str]:
    """Run one command on the target over SSH; returns (exit code, output)."""
    argv = shlex.split(TARGET_SSH) + [command]
    try:
        done = subprocess.run(argv, capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as error:
        return 127, str(error)
    return done.returncode, (done.stdout + done.stderr).strip()


def target_runner(action: str) -> tuple[bool, str]:
    """Stop or start the runner container of the node package."""
    compose = f"sudo -n docker compose -f {NODE_DIR}/docker-compose.yml"
    code, output = target_ssh(f"{compose} {action} sandbox-runner")
    if code != 0 and action == "start":
        code, output = target_ssh(f"{compose} up -d --no-recreate sandbox-runner")
    return code == 0, output[-300:]


# ---------------------------------------------------------------------------
# Scenes
# ---------------------------------------------------------------------------

def scene_auth(nodes: dict[str, dict], local_name: str, target_name: str) -> tuple[dict, dict] | None:
    """Prove the token works in the data center and find both nodes."""
    status, me = api("/auth/me")
    if not answered("auth", status, me, {200}, "the token answers"):
        return None
    if not check(
        "environment",
        str(me.get("environment_id")) == ENVIRONMENT,
        f"acting in {ENVIRONMENT}",
        f"the token acts in {me.get('environment_id')}, not {ENVIRONMENT}",
    ):
        return None
    local = nodes.get(local_name)
    target = nodes.get(target_name)
    if not check("local-node", bool(local), f"{local_name} exists", f"{local_name} is missing"):
        return None
    if not check("target-node", bool(target), f"{target_name} exists", f"{target_name} is missing"):
        return None
    check(
        "nodes-online",
        local.get("status") == "online" and target.get("status") == "online",
        "both nodes are online",
        f"local={local.get('status')} target={target.get('status')}",
    )
    if local.get("status") != "online" or target.get("status") != "online":
        return None
    return local, target


def prepare_sandbox(name: str, pack_key: str, login: str | None, root_slug: str | None, node: str) -> tuple[str, str, str]:
    """Create a sandbox, give it a persistent root and a marker; returns (id, root id, failure)."""
    sandbox_id, failure = create_sandbox(name, pack_key, node, login)
    if failure:
        return "", "", failure
    if wait_status(sandbox_id, {"running"}, 300) != "running":
        return sandbox_id, "", f"{name} did not start"
    if root_slug is None:
        return sandbox_id, "", ""
    root_id, failure = create_root(node, root_slug)
    if failure:
        return sandbox_id, "", f"the root could not be created: {failure}"
    status, payload = mount_root(root_id, sandbox_id, DEFAULT_RECIPE_MOUNT)
    if status not in {200, 201}:
        return sandbox_id, root_id, f"the root could not be mounted: HTTP {status}: {describe(payload)}"
    status, payload = recreate(sandbox_id)
    if status not in {200, 202}:
        return sandbox_id, root_id, f"the sandbox could not be recreated with the mount: HTTP {status}: {describe(payload)}"
    if wait_status(sandbox_id, {"running"}, 300) != "running":
        return sandbox_id, root_id, "the sandbox did not start again after the mount"
    return sandbox_id, root_id, ""


def write_marker(sandbox_id: str, path: str) -> tuple[bool, str]:
    """Write a random marker to a path; returns (worked, marker or failure text)."""
    marker = f"{PREFIX}-{uuid.uuid4().hex[:10]}"
    code, output = exec_in(sandbox_id, ["sh", "-lc", f"mkdir -p \"$(dirname {shlex.quote(path)})\" && printf '%s' {shlex.quote(marker)} > {shlex.quote(path)} && cat {shlex.quote(path)}"])
    if code != 0:
        return False, f"exit {code}: {output[-160:]}"
    return marker in output, marker


def read_marker(sandbox_id: str, path: str) -> tuple[str, str]:
    """Read a marker file; returns (marker, failure)."""
    code, output = exec_in(sandbox_id, ["sh", "-lc", f"cat {shlex.quote(path)}"])
    if code != 0:
        return "", f"exit {code}: {output[-160:]}"
    return output.strip(), ""


def move_round_trip(tag: str, sandbox_id: str, marker_path: str, marker: str, source: str, target: str) -> bool:
    """Move to the target, verify, move back, verify. Returns whether both moves held."""
    ok = True
    status, answer = preflight(sandbox_id, target)
    if not answered(f"{tag}-preflight", status, answer, {200}, "the preflight answers"):
        return False
    if not check(
        f"{tag}-preflight-ok",
        bool(answer.get("ok")),
        "the preflight permits the move",
        f"blockers: {blocker_codes(answer)}",
    ):
        return False
    ok = check(
        f"{tag}-preflight-image",
        "image_missing" not in blocker_codes(answer),
        "the target holds the image",
        "the preflight names a missing image",
    ) and ok

    move_id, failure = start_move(sandbox_id, target)
    if not check(f"{tag}-to-target-start", not failure, f"move {move_id[:8]} started", failure):
        return False
    move = wait_move(move_id)
    ok = check(
        f"{tag}-to-target",
        move.get("state") == "done",
        "the move to the target finished",
        f"state={move.get('state')} {move.get('error') or ''}",
    ) and ok
    if move.get("state") != "done":
        return False
    _, row = sandbox(sandbox_id)
    ok = check(f"{tag}-at-target", row.get("node_name") == target, f"the sandbox is on {target}", f"node is {row.get('node_name')}") and ok
    seen, failure = read_marker(sandbox_id, marker_path)
    ok = check(f"{tag}-target-marker", seen == marker, "the marker is intact on the target", failure or "the marker changed") and ok
    worked, terminal = terminal_expect(sandbox_id, f"cat {marker_path}", marker)
    ok = check(f"{tag}-target-terminal", worked, "the terminal answers on the target", terminal) and ok

    move_id, failure = start_move(sandbox_id, source)
    if not check(f"{tag}-to-source-start", not failure, f"move {move_id[:8]} started", failure):
        return False
    move = wait_move(move_id)
    ok = check(
        f"{tag}-to-source",
        move.get("state") == "done",
        "the move back to the source finished",
        f"state={move.get('state')} {move.get('error') or ''}",
    ) and ok
    if move.get("state") != "done":
        return False
    _, row = sandbox(sandbox_id)
    ok = check(f"{tag}-at-source", row.get("node_name") == source, f"the sandbox is back on {source}", f"node is {row.get('node_name')}") and ok
    seen, failure = read_marker(sandbox_id, marker_path)
    ok = check(f"{tag}-source-marker", seen == marker, "the marker is intact on the source", failure or "the marker changed") and ok
    worked, terminal = terminal_expect(sandbox_id, f"cat {marker_path}", marker)
    ok = check(f"{tag}-source-terminal", worked, "the terminal answers on the source", terminal) and ok
    return ok


def policy_check(sandbox_id: str, host: str) -> bool:
    """Prove a deny rule is still attached and still refuses after a move."""
    status, rules = api(f"/sandboxes/{sandbox_id}/rules")
    if not answered("policy-rules", status, rules, {200}, "the rules are readable"):
        return False
    items = rules.get("items") if isinstance(rules, dict) else None
    listed = any(
        isinstance(rule, dict) and str(rule.get("host")) == host and str(rule.get("action")) in {"deny", "block"}
        for rule in (items or [])
    )
    ok = check("policy-still-attached", listed, f"the deny rule for {host} survived the move", "the deny rule is gone")
    script = (
        "if command -v curl >/dev/null 2>&1; then "
        f"curl -sS -o /dev/null --max-time 10 http://{host}/; "
        "elif command -v python3 >/dev/null 2>&1; then "
        f"python3 -c 'import urllib.request; urllib.request.urlopen(\"http://{host}/\", timeout=10)'; "
        "else exit 97; fi"
    )
    code, output = exec_in(sandbox_id, ["sh", "-lc", script], timeout=40)
    if code == 97:
        warn("policy-refuses", "no curl or python3 in the sandbox; the rule was checked, the refusal was not")
    elif code is None:
        warn("policy-refuses", f"the probe did not run: {output[-160:]}")
    else:
        ok = check(
            "policy-refuses",
            code != 0,
            f"{host} is still refused through the egress path",
            f"the sandbox reached {host} despite the deny rule",
        ) and ok
    return ok


def scene_pack(local: str, target: str) -> bool:
    """The main round trip: a pack sandbox with a persistent root and a marker."""
    tag = f"{PREFIX}-pack"
    sandbox_id, root_id, failure = prepare_sandbox(tag, "ubuntu-dev", None, f"{tag}-root", local)
    if not check("pack-ready", not failure, f"{tag} is running with {DEFAULT_RECIPE_MOUNT}", failure):
        return False
    worked, marker = write_marker(sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker")
    if not check("pack-marker", worked, "the marker was written", marker):
        return False
    status, rule = api(f"/sandboxes/{sandbox_id}/deny", "POST", {"host": "example.com"})
    check("pack-deny-rule", status in {200, 201}, "a deny rule for example.com is attached", f"HTTP {status}: {describe(rule)}")
    ok = move_round_trip("pack", sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker", marker, local, target)
    ok = policy_check(sandbox_id, "example.com") and ok
    if not KEEP:
        delete_sandbox(sandbox_id)
        if root_id:
            delete_root(root_id)
    return ok


def scene_claude(local: str, target: str) -> bool:
    """A Claude sandbox: the persistent home that holds the sign-in state travels."""
    tag = f"{PREFIX}-claude"
    sandbox_id, failure = create_sandbox(tag, "claude-code", local, "own_account")
    if not check("claude-ready", not failure, f"{tag} is running", failure):
        return False
    if wait_status(sandbox_id, {"running"}, 300) != "running":
        check("claude-ready", False, "", "the sandbox did not start")
        return False
    # `.claude.json` and `.claude/` are the pack's persistent home paths; a real
    # login writes them, and a move that loses the home would sign the user out.
    worked, marker_or_error = write_marker(sandbox_id, "/home/nestbox/.claude.json")
    if not check("claude-marker", worked, "the sign-in file was written", marker_or_error):
        return False
    marker = marker_or_error
    worked, state_or_error = write_marker(sandbox_id, "/home/nestbox/.claude/acc-state")
    if not check("claude-state-file", worked, "the sign-in state directory was written", state_or_error):
        return False
    state = state_or_error
    ok = move_round_trip("claude", sandbox_id, "/home/nestbox/.claude.json", marker, local, target) and ok
    seen, failure = read_marker(sandbox_id, "/home/nestbox/.claude/acc-state")
    ok = check("claude-state-after", seen == state, "the sign-in state survived the round trip", failure or "the state file changed") and ok
    if not KEEP:
        delete_sandbox(sandbox_id)
    return ok


def scene_recipe(recipe_name: str, local: str, target: str) -> bool:
    """The builder-recipe scene, or an honest WARN about today's image limit."""
    if not recipe_name:
        skip("recipe", "no --recipe named; a builder image is not pushed to the node registry yet")
        return True
    status, payload = api("/recipes")
    if status != 200 or not isinstance(payload, dict):
        return check("recipe-list", False, "", f"HTTP {status}: {describe(payload)}")
    recipes = [row for row in payload.get("items") or [] if isinstance(row, dict) and row.get("name") == recipe_name]
    if not check("recipe-found", bool(recipes), f"recipe {recipe_name} exists", "no recipe with that name"):
        return False
    recipe = recipes[0]
    if not check("recipe-built", bool(recipe.get("image_ref")), f"recipe {recipe_name} is built", "the recipe has no image"):
        return False
    name = f"{PREFIX}-recipe"
    status, payload = api(f"/recipes/{recipe['id']}/instantiate", "POST", {"name": name}, timeout=300)
    if not answered("recipe-instantiate", status, payload, {201}, "the recipe sandbox was created"):
        return False
    sandbox_id = str(payload["id"])
    SANDBOXES.append(sandbox_id)
    if wait_status(sandbox_id, {"running"}, 300) != "running":
        return check("recipe-running", False, "", "the recipe sandbox did not start")
    status, answer = preflight(sandbox_id, target)
    codes = blocker_codes(answer)
    if "image_missing" in codes:
        skip(
            "recipe-move",
            f"the preflight blocks the move with image_missing: {answer.get('blockers')}; "
            "the builder builds on one node and does not push the image",
        )
        # The marker is written and read locally, so the recipe itself is not in doubt.
        worked, marker = write_marker(sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker")
        check("recipe-local-marker", worked, "the recipe sandbox writes and reads its marker locally", marker)
        if not KEEP:
            delete_sandbox(sandbox_id)
        return True
    worked, marker = write_marker(sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker")
    if not check("recipe-marker", worked, "the recipe marker was written", marker):
        return False
    ok = move_round_trip("recipe", sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker", marker, local, target)
    if not KEEP:
        delete_sandbox(sandbox_id)
    return ok


def scene_forced_failure(local: str, target: str) -> bool:
    """Stop the target's runner before the restore; the move must roll back."""
    if not TARGET_SSH:
        skip("forced-failure", "no --target-ssh; the target's runner cannot be stopped from here")
        return True
    tag = f"{PREFIX}-forced"
    sandbox_id, root_id, failure = prepare_sandbox(tag, "ubuntu-dev", None, f"{tag}-root", local)
    if not check("forced-ready", not failure, f"{tag} is running", failure):
        return False
    worked, marker = write_marker(sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker")
    if not check("forced-marker", worked, "the marker was written", marker):
        return False
    move_id, failure = start_move(sandbox_id, target)
    if not check("forced-start", not failure, f"move {move_id[:8]} started", failure):
        return False

    stopped = {"done": False}

    def stop_runner(_payload: dict) -> None:
        """Stop the target's runner as soon as the move reaches the restore steps."""
        running, output = target_runner("stop")
        stopped["done"] = running
        check("forced-runner-stopped", running, "the target's runner was stopped mid-restore", output)

    move = wait_move(move_id, seconds=900, stop_at={"delta", "restore"}, on_step=stop_runner)
    restarted = False
    try:
        if not stopped["done"]:
            # The step can pass faster than the poll; stop the runner anyway before grading.
            running, output = target_runner("stop")
            stopped["done"] = running
            check("forced-runner-stopped", running, "the target's runner was stopped", output)
        move = wait_move(move_id, seconds=900)
    finally:
        running, output = target_runner("start")
        restarted = running
        check("forced-runner-restarted", running, "the target's runner was started again", output)

    ok = check(
        "forced-failed",
        move.get("state") == "failed",
        "the interrupted move ended failed",
        f"state={move.get('state')} {move.get('error') or ''}",
    )
    error = str(move.get("error") or "")
    ok = check(
        "forced-rollback-named",
        "rollback state:" in error or "back on" in error,
        "the failure names the rollback state",
        f"error does not name it: {error[:200]}",
    ) and ok
    status = wait_status(sandbox_id, {"running"}, 240)
    ok = check("forced-running", status == "running", "the sandbox runs again", f"status={status}") and ok
    _, row = sandbox(sandbox_id)
    ok = check("forced-rolled-back", row.get("node_name") == local, f"the sandbox is back on {local}", f"node is {row.get('node_name')}") and ok
    seen, failure = read_marker(sandbox_id, f"{DEFAULT_RECIPE_MOUNT}/marker")
    ok = check("forced-marker", seen == marker, "the marker survived the rollback", failure or "the marker changed") and ok
    if not restarted:
        warn("forced-cleanup", "the target's runner is still stopped; start it by hand")
    if not KEEP:
        delete_sandbox(sandbox_id)
        if root_id:
            delete_root(root_id)
    return ok


def delete_sandbox(sandbox_id: str) -> int:
    """Stop and delete one sandbox, retrying while it is still stopping."""
    api(f"/sandboxes/{sandbox_id}/actions", "POST", {"action": "stop"}, timeout=180)
    status = 0
    for attempt in range(4):
        status, _ = api(f"/sandboxes/{sandbox_id}", "DELETE", timeout=180)
        if status not in {409, 423, 503}:
            return status
        if attempt < 3:
            time.sleep(4)
    return status


def delete_root(root_id: str) -> int:
    """Archive one root after its sandbox is gone; the data stays as an archive."""
    status, _ = api(f"/persistent-roots/{root_id}", "DELETE", timeout=120)
    return status


def print_jobs() -> None:
    """Print the sandbox_move job rows this run produced, which the report quotes."""
    status, payload = api("/jobs?limit=100")
    if status != 200 or not isinstance(payload, dict):
        print(f"job rows: HTTP {status}: {describe(payload)}")
        return
    rows = []
    for job in payload.get("items") or []:
        if not isinstance(job, dict) or job.get("kind") != "sandbox_move":
            continue
        move = job.get("payload") or {}
        if not str(move.get("sandbox") or "").startswith(PREFIX):
            continue
        rows.append(job)
    print("job rows (kind=sandbox_move):")
    print("  id | status | sandbox | from -> to | error")
    for job in rows:
        move = job.get("payload") or {}
        print(
            "  {id} | {status} | {sandbox} | {frm} -> {to} | {error}".format(
                id=job.get("id"),
                status=job.get("status"),
                sandbox=move.get("sandbox"),
                frm=move.get("from"),
                to=move.get("to"),
                error=(job.get("error") or "")[:160],
            )
        )


def summary() -> int:
    """Print the counts and return the process status."""
    failed = [item for item in RESULTS if item[0] == "FAIL"]
    warned = [item for item in RESULTS if item[0] == "WARN"]
    passed = [item for item in RESULTS if item[0] == "ok"]
    print(f"\n{len(passed)} ok, {len(warned)} WARN, {len(failed)} FAIL")
    return 1 if failed else 0


def main() -> int:
    global BASE, TOKEN, ENVIRONMENT, TARGET_SSH, KEEP, PREFIX
    parser = argparse.ArgumentParser(description="Acceptance of sandbox moves on the appliance")
    parser.add_argument("--base", default=DEFAULT_BASE)
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN", ""))
    parser.add_argument("--environment", default=DEFAULT_ENVIRONMENT)
    parser.add_argument("--local-node", default=DEFAULT_LOCAL_NODE)
    parser.add_argument("--target-node", default=DEFAULT_TARGET_NODE)
    parser.add_argument("--target-ssh", default=os.environ.get("NESTBOX_TARGET_SSH", ""))
    parser.add_argument("--recipe", default="", help="an existing built builder recipe to move as well")
    parser.add_argument("--keep", action="store_true", help="leave the sandboxes and roots behind")
    args = parser.parse_args()
    if not args.token:
        parser.error("--token (or NESTBOX_TOKEN) is required")
    BASE = args.base.rstrip("/")
    TOKEN = args.token
    ENVIRONMENT = args.environment
    TARGET_SSH = args.target_ssh
    KEEP = args.keep
    PREFIX = f"acc-moves-{uuid.uuid4().hex[:6]}"
    print(f"acceptance prefix {PREFIX}, base {BASE}, environment {ENVIRONMENT}")

    status, payload = api("/nodes")
    nodes = {}
    if status == 200 and isinstance(payload, dict):
        nodes = {str(row.get("name")): row for row in payload.get("items") or [] if isinstance(row, dict)}
    pair = scene_auth(nodes, args.local_node, args.target_node)
    if pair is None:
        return summary()
    local, target = pair
    local_name = str(local.get("name"))
    target_name = str(target.get("name"))

    scene_pack(local_name, target_name)
    scene_claude(local_name, target_name)
    scene_recipe(args.recipe, local_name, target_name)
    scene_forced_failure(local_name, target_name)

    print_jobs()
    return summary()


if __name__ == "__main__":
    sys.exit(main())
