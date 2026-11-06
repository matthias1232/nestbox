#!/usr/bin/env python3
"""Acceptance of a network gateway, end to end (ADR 0072, package G12).

    python3 deploy/scripts/acceptance-gateway.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --gateway-host 192.168.55.156 --node-host 192.168.55.205 \\
        --lan-host 192.168.99.13 --ssh-key ~/.ssh/core

The run is the whole story a person goes through, in the order the console offers it:

1. Create a network gateway (``POST /network-gateways``) and join the machine that runs it
   with the one-time ``join_command`` the answer carries. The machine must end up running the
   gateway package: ``/opt/nestbox-gateway``, the overlay hub container, the 15-second sync
   timer, the health answer on its overlay address. A gateway with the ordinary node package
   instead fails at ``gateway.package`` and the run stops there, because nothing behind it can
   work.
2. Join ``--node-host`` behind that gateway in **both directions**: first with a join token in
   ``node_dials`` (the script path; the node dials the gateway), then, after a clean teardown
   of that node, with ``POST /nodes/connect`` in ``gateway_dials`` (the connect path; the API
   knows the machine's address *and* the gateway dials it). Both must end with a running
   sandbox, a tunnel the hub reports as ``up``, and the node's ``/32`` in the gateway's own
   ``peers.conf`` -- which is what proves ``GET /gateway/peers`` reached the machine.
3. Join ``--lan-host`` behind the same gateway with ``attach=lan``: no tunnel, the runner
   answers on its LAN address and the tunnel the hub reports is ``none``. That machine is only
   reachable through ``--gateway-host``, so the join and the reset travel over ``ssh -J``.
   A LAN node that stays offline is the failure this checks: it means the gateway does not
   forward for its LAN.
4. On every node with a runner, create a ``ubuntu-dev`` sandbox, run a marker command in it,
   and read the exit IP the sandbox really uses. On ``--node-host`` that must be the gateway's
   own exit (the node is under ``strict`` and its default route is the gateway); on
   ``--lan-host`` the same, because the design routes a LAN node's default through its gateway.
5. Ask ``GET /nodes/{id}/access`` for each node and run **every command of every way
   verbatim**, through ``/bin/sh -c``, with no rewrite. Anything that needs a key gets it from
   an ssh-agent this script starts and loads ``--ssh-key`` and ``--access-key`` into, so the
   literal line renders and runs exactly as the Access tab shows it. A way with an address and
   no command is a ``SKIP`` that says so.
6. Issue a client WireGuard profile for the gateway (``POST /network-gateways/{id}/peers``),
   write it to a private temp file, and -- when this host has ``wg-quick``, ``ip`` and root --
   bring it up in a throw-away network namespace, reach the node's overlay address through it,
   revoke it, and prove the same address no longer answers. Without those tools both
   connectivity checks are a ``SKIP`` with the reason, never a pass.
7. Move a sandbox across gateways by running A13's ``acceptance-moves.py`` as a subprocess
   against the joined node: local -> ``--node-host`` -> local, with its own marker, terminal
   and forced-failure scenes. Its output streams through; this run grades its exit code.
8. Tear everything down in reverse: sandboxes, the LAN node, the node behind the gateway, the
   gateway's own node (its row cascades with it), then the machines.

The gateway is also asked to refuse a sandbox: a ``gateway`` role runs no workloads (ADR 0072,
``nb_node_usable``). Until M01 lands that refusal, the attempt is reported as a ``WARN`` and
the sandbox it wrongly created is deleted again, so another package's pending work does not
turn this run red.

Repeatability. A run must equal a first run on a machine an earlier run touched. Before every
join the script deletes a node of the same name through the API and takes the machine back to
the state before a join (``--no-reset`` keeps the package). A leftover gateway row of the same
name is deleted after its nodes are gone. The cleaner reset is still the VM snapshot, and that
belongs to the coordinator: ``qm snapshot``/``qm rollback`` are deliberately not called here.

Every step prints ``PASS <name>: <what was found>``, ``FAIL <name>: <what was expected>``,
``SKIP <name>: <why>`` or ``WARN <name>: <what to look at>``. The exit code is 1 when at least
one step failed; a run with only skips and warnings exits 0. Standard library only. A token, a
join command and the contents of a profile are never printed: only the exit code and the last
lines of an output that failed are shown.

``--list-steps`` prints the steps this run would grade, in order, and exits without touching
anything.
"""
from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import shlex
import shutil
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
NODE_PREFIX = "nbt-"
SANDBOX_PREFIX = "nbt-g12-"
SANDBOX_PACK = "ubuntu-dev"
POLL_SECONDS = 5
TAIL_LINES = 30
# The gateway's overlay health listener (G01); it answers on the gateway's own overlay address.
GATEWAY_HEALTH_PORT = 9190

# The steps a full run prints, in order. Kept here so `--list-steps` can show the shape of a
# run without a control plane; the names are the ones `report.ok`/`report.fail` use, with the
# per-way and per-command names expanded by the run itself.
STEP_LIST = [
    "auth", "site", "agent",
    "clean.nodes", "clean.gateway", "clean.machines",
    "gateway.create", "gateway.join", "gateway.package", "gateway.online",
    "gateway.uplink", "gateway.health", "gateway.refuses-sandbox",
    "node-wg.clean", "node-wg.reset", "node-wg.token", "node-wg.join", "node-wg.online",
    "node-wg.attrs", "node-wg.tunnel", "node-wg.gateway-peers",
    "node-wg.sandbox", "node-wg.sandbox-running", "node-wg.exec",
    "node-wg.exit-ip", "node-wg.access", "node-wg.access-<way>-<n>",
    "node-wg.profile", "node-wg.profile-reach", "node-wg.profile-revoked",
    "node-wg.profile-after-revoke",
    "move.across-gateways",
    "node-wg.teardown", "node-wg-teardown.reset", "node-wg-rejoin.connect",
    "node-wg-rejoin.online", "node-wg-rejoin.attrs", "node-wg-rejoin.tunnel",
    "node-wg-rejoin.gateway-peers", "node-wg-rejoin.sandbox",
    "node-wg-rejoin.sandbox-running", "node-wg-rejoin.exec",
    "node-wg-rejoin.exit-ip", "node-wg-rejoin.access", "node-wg-rejoin.profile",
    "node-lan.clean", "node-lan.reset", "node-lan.reach", "node-lan.token", "node-lan.join",
    "node-lan.online", "node-lan.attrs", "node-lan.tunnel", "node-lan.sandbox",
    "node-lan.sandbox-running", "node-lan.exec", "node-lan.exit-ip",
    "node-lan.access",
    "teardown.sandboxes", "teardown.node-lan", "teardown.node-wg",
    "teardown.gateway", "teardown.gateway-row", "teardown.list",
    "teardown.machines",
]


class Api:
    """A small JSON client: every call returns ``(status, payload)`` and never raises for HTTP."""

    def __init__(self, base: str, token: str, environment: str | None, timeout: float = 120.0):
        self.base = base.rstrip("/")
        self.token = token
        self.environment = environment
        self.timeout = timeout

    def call(self, method: str, path: str, body: dict | None = None, timeout: float | None = None):
        data = json.dumps(body).encode() if body is not None else None
        request = urllib.request.Request(self.base + "/api/v1" + path, data=data, method=method)
        request.add_header("authorization", f"Bearer {self.token}")
        request.add_header("accept", "application/json")
        if data is not None:
            request.add_header("content-type", "application/json")
        if self.environment:
            request.add_header("x-nestbox-environment", self.environment)
        try:
            with urllib.request.urlopen(request, timeout=timeout or self.timeout) as answer:
                raw = answer.read()
                status = answer.status
        except urllib.error.HTTPError as error:
            raw = error.read()
            status = error.code
        except (urllib.error.URLError, TimeoutError, OSError) as error:
            return 0, {"message": str(error)}
        text = raw.decode("utf-8", "replace") if raw else ""
        try:
            payload = json.loads(text) if text else None
        except json.JSONDecodeError:
            payload = {"message": text}
        return status, payload

    def get(self, path: str, timeout: float | None = None):
        return self.call("GET", path, timeout=timeout)

    def post(self, path: str, body: dict | None = None, timeout: float | None = None):
        return self.call("POST", path, body, timeout)

    def put(self, path: str, body: dict | None = None, timeout: float | None = None):
        return self.call("PUT", path, body, timeout)

    def delete(self, path: str, timeout: float | None = None):
        return self.call("DELETE", path, timeout=timeout)


class Report:
    """The one line per step, and the counters that decide the exit code."""

    def __init__(self, quiet: bool = False):
        self.quiet = quiet
        self.passed = 0
        self.failed = 0
        self.skipped = 0
        self.warned = 0

    def ok(self, name: str, message: str):
        self.passed += 1
        if not self.quiet:
            print(f"PASS {name}: {message}")

    def fail(self, name: str, message: str):
        self.failed += 1
        print(f"FAIL {name}: {message}")

    def skip(self, name: str, why: str):
        self.skipped += 1
        if not self.quiet:
            print(f"SKIP {name}: {why}")

    def warn(self, name: str, message: str):
        self.warned += 1
        if not self.quiet:
            print(f"WARN {name}: {message}")


class Context:
    """What the phases share: the client, the report, the site and what the run created."""

    def __init__(self, args, api: Api, report: Report, token: str):
        self.args = args
        self.api = api
        self.report = report
        self.token = token
        self.site_id: str | None = None
        self.gateway: dict | None = None
        # (sandbox id, label) in creation order.
        self.sandboxes: list[tuple[str, str]] = []
        # The environment the literal Access commands run in: the agent, when one was started.
        self.shell_env = dict(os.environ)
        self.agent_pid: int | None = None
        self.agent_sock: str | None = None
        self.run_id = uuid.uuid4().hex[:6]


def short(value) -> str:
    """A one-line rendering of an API payload, for a failure message."""
    text = json.dumps(value, sort_keys=True) if not isinstance(value, str) else value
    return text if len(text) <= 240 else text[:237] + "..."


def error_message(payload) -> str:
    if isinstance(payload, dict):
        error = payload.get("error")
        if isinstance(error, dict) and error.get("message"):
            return str(error["message"])
        return str(payload.get("message") or payload)
    return short(payload)


def tail(text: str, lines: int = TAIL_LINES) -> str:
    rows = [row for row in str(text).splitlines() if row.strip()]
    return "\n".join(rows[-lines:])


def quote_line(command: str, limit: int = 160) -> str:
    """A command as it is shown in a PASS line: backticked and short enough to read."""
    one = " ".join(command.split())
    return one if len(one) <= limit else one[: limit - 3] + "..."


def expanded_key(args) -> str:
    return os.path.expanduser(args.ssh_key) if args.ssh_key else ""


# ---------------------------------------------------------------------------
# SSH, local commands, and the agent the literal Access commands need
# ---------------------------------------------------------------------------


def ssh_argv(args, host: str, jump: str | None = None) -> list[str]:
    """The ssh command for a machine, with an explicit jump host when one is given.

    ``-J`` is not used: it applies ``-i`` to the destination only, so the jump leg would offer
    the agent and fail on a host with no key of its own. An explicit ``ProxyCommand`` carries
    the same key on both legs.
    """
    key = expanded_key(args)
    argv = [
        "ssh",
        "-o", "BatchMode=yes",
        "-o", "StrictHostKeyChecking=accept-new",
        "-o", "ConnectTimeout=15",
        "-p", str(args.ssh_port),
    ]
    if jump:
        proxy = [
            "ssh",
            "-o", "BatchMode=yes",
            "-o", "StrictHostKeyChecking=accept-new",
            "-o", "ConnectTimeout=15",
        ]
        if key:
            proxy += ["-i", key]
        proxy += ["-W", "%h:%p", f"{args.ssh_user}@{jump}"]
        argv += ["-o", "ProxyCommand=" + " ".join(shlex.quote(part) for part in proxy)]
    if key:
        argv += ["-i", key]
    argv.append(f"{args.ssh_user}@{host}")
    return argv


def run(argv: list[str], timeout: float, input_text: str | None = None,
        env: dict | None = None) -> tuple[int, str]:
    """Run one command, capture both streams, and never raise for a non-zero exit."""
    try:
        done = subprocess.run(
            argv,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
            input=input_text,
            stdin=None if input_text is not None else subprocess.DEVNULL,
            env=env,
        )
    except FileNotFoundError:
        return 127, f"{argv[0]} is not installed on this host"
    except subprocess.TimeoutExpired as expired:
        output = (expired.stdout or "") + (expired.stderr or "")
        if isinstance(output, bytes):
            output = output.decode("utf-8", "replace")
        return 124, f"timed out after {int(timeout)} s\n{output}"
    return done.returncode, (done.stdout or "") + (done.stderr or "")


def ssh(args, host: str, remote: str, timeout: float, jump: str | None = None) -> tuple[int, str]:
    return run(ssh_argv(args, host, jump) + [remote], timeout)


def ssh_root(args, host: str, text: str, timeout: float, jump: str | None = None) -> tuple[int, str]:
    """Run shell text as root on a machine: the join one-liner, a reset, a read.

    The text travels on stdin, so the quoting of a one-liner that already quotes its URL never
    has to survive a second layer. ``sudo -n`` is the non-interactive form of the ``sudo`` the
    line itself carries -- a line pasted as root behaves the same.
    """
    return run(ssh_argv(args, host, jump) + ["sudo -n bash -s"], timeout, input_text=text)


# The files one node package owns, nothing else. Safe on a machine that was never joined, and
# the only reason a second run starts from the same state as the first. The gateway's chain and
# masquerade rules go too; the snapshot reset is still the clean way, and it is the
# coordinator's.
RESET_MACHINE = r"""
set +e
if [ -f /opt/nestbox-node/docker-compose.yml ] && command -v docker >/dev/null 2>&1; then
  (cd /opt/nestbox-node && docker compose down -v --remove-orphans) >/dev/null 2>&1
fi
if [ -f /opt/nestbox-gateway/docker-compose.yml ] && command -v docker >/dev/null 2>&1; then
  (cd /opt/nestbox-gateway && docker compose down -v --remove-orphans) >/dev/null 2>&1
fi
systemctl disable --now nestbox-node-sync.timer nestbox-gateway-sync.timer >/dev/null 2>&1
rm -f /etc/systemd/system/nestbox-node-sync.timer /etc/systemd/system/nestbox-node-sync.service
rm -f /etc/systemd/system/nestbox-gateway-sync.timer /etc/systemd/system/nestbox-gateway-sync.service
systemctl daemon-reload >/dev/null 2>&1
wg-quick down nb0 >/dev/null 2>&1
ip link delete nb0 >/dev/null 2>&1
ip route del 10.77.0.1/32 >/dev/null 2>&1
rm -rf /opt/nestbox-node /opt/nestbox-gateway /etc/nestbox /var/lib/nestbox /var/lib/nestbox-runner
rm -f /etc/wireguard/nb0.conf /etc/wireguard/nb0.key
rm -f /usr/local/bin/nestbox-node-lock /usr/local/bin/nestbox-node-sync
rm -f /usr/local/bin/nestbox-gateway-lock /usr/local/bin/nestbox-gateway-sync
iptables -F DOCKER-USER >/dev/null 2>&1
iptables -F NB-GW-FWD >/dev/null 2>&1
iptables -X NB-GW-FWD >/dev/null 2>&1
exit 0
"""


def reset_machine(ctx, host: str, label: str, jump: str | None = None) -> bool:
    """Take a machine back to the state before a join, so a rerun equals a first run."""
    args, report = ctx.args, ctx.report
    if not args.reset:
        report.skip(f"{label}.reset", "--no-reset: the machine keeps whatever an earlier run installed")
        return True
    code, output = ssh_root(args, host, RESET_MACHINE, timeout=300, jump=jump)
    if code != 0:
        report.fail(f"{label}.reset", f"{host} did not reset: {tail(output, 8)}")
        return False
    if args.verbose:
        print(f"     reset {host}")
    return True


def start_agent(ctx) -> None:
    """Start a throw-away ssh-agent and load the keys the literal Access commands may need.

    The commands from ``GET /nodes/{id}/access`` name no key on purpose -- the operator has it
    in an agent or in ``~/.ssh/config``. This run makes the same assumption true by putting the
    keys it holds into an agent and exporting it, so the line runs verbatim and a login failure
    is a real failure rather than a missing identity.
    """
    args, report = ctx.args, ctx.report
    keys = [expanded_key(args)]
    if args.access_key:
        keys.append(os.path.expanduser(args.access_key))
    keys = [key for key in keys if key and pathlib.Path(key).exists()]
    if not shutil.which("ssh-agent") or not shutil.which("ssh-add"):
        report.warn("agent", "no ssh-agent/ssh-add here; the Access commands run with the ambient identity")
        return
    code, output = run(["ssh-agent", "-s"], 20)
    if code != 0:
        report.warn("agent", f"ssh-agent did not start: {tail(output, 4)}")
        return
    sock = re.search(r"SSH_AUTH_SOCK=([^;\n]+)", output)
    pid = re.search(r"SSH_AGENT_PID=([0-9]+)", output)
    if not sock:
        report.warn("agent", "ssh-agent printed no socket")
        return
    ctx.agent_sock = sock.group(1)
    ctx.agent_pid = int(pid.group(1)) if pid else None
    ctx.shell_env = dict(os.environ, SSH_AUTH_SOCK=ctx.agent_sock)
    added = 0
    for key in keys:
        code, output = run(["ssh-add", key], 20, env=ctx.shell_env)
        if code == 0:
            added += 1
    if added:
        report.ok("agent", f"{added} key(s) loaded, so the Access commands run verbatim")
    else:
        report.warn("agent", "no usable key to load; the Access commands run with the ambient identity")


def stop_agent(ctx) -> None:
    if ctx.agent_pid:
        try:
            os.kill(ctx.agent_pid, 15)
        except OSError:
            pass


# ---------------------------------------------------------------------------
# Nodes and gateways through the API
# ---------------------------------------------------------------------------


def list_nodes(api: Api):
    status, payload = api.get("/nodes")
    if status != 200 or not isinstance(payload, dict):
        return None, f"GET /nodes answered {status}: {error_message(payload)}"
    return payload.get("items") or [], None


def find_node(api: Api, name: str):
    rows, problem = list_nodes(api)
    if problem:
        return None, problem
    return next((row for row in rows if row.get("name") == name), None), None


def find_gateway(api: Api, name: str):
    status, payload = api.get("/network-gateways")
    if status != 200 or not isinstance(payload, dict):
        return None, f"GET /network-gateways answered {status}: {error_message(payload)}"
    return next((row for row in payload.get("items") or [] if row.get("name") == name), None), None


def delete_sandboxes_on(api: Api, node_name: str) -> None:
    """Delete every sandbox a node still lists, so the node itself can go."""
    status, page = api.get(f"/sandboxes?node={node_name}&limit=200")
    if status != 200 or not isinstance(page, dict):
        return
    for sandbox in page.get("items") or []:
        if sandbox.get("status") != "deleted":
            api.delete(f"/sandboxes/{sandbox['id']}", timeout=900)


def delete_node(api: Api, node: dict) -> tuple[int, object]:
    """Delete one node; its sandboxes go first, because a node with data is refused."""
    delete_sandboxes_on(api, str(node.get("name")))
    return api.delete(f"/nodes/{node['id']}", timeout=300)


def clear_node(ctx, name: str, label: str) -> bool:
    """Delete a node an earlier run left behind, so the same name can be used again."""
    api, report = ctx.api, ctx.report
    if not name.startswith(NODE_PREFIX):
        report.fail(f"{label}.reset", f"refuse to touch node '{name}': it does not start with {NODE_PREFIX}")
        return False
    node, problem = find_node(api, name)
    if problem:
        report.fail(f"{label}.reset", problem)
        return False
    if node is None:
        return True
    status, payload = delete_node(api, node)
    if status not in (200, 204):
        report.fail(f"{label}.reset", f"leftover node '{name}' could not be deleted: {status} {error_message(payload)}")
        return False
    deadline = time.monotonic() + 180
    while time.monotonic() < deadline:
        gone, problem = find_node(api, name)
        if not problem and gone is None:
            return True
        time.sleep(POLL_SECONDS)
    report.fail(f"{label}.reset", f"leftover node '{name}' is still listed after the delete")
    return False


def wait_for_node_online(api: Api, node_id: str, deadline: float):
    last = None
    while time.monotonic() < deadline:
        status, node = api.get(f"/nodes/{node_id}")
        if status == 200 and isinstance(node, dict):
            last = node
            if node.get("status") == "online":
                return node
        time.sleep(POLL_SECONDS)
    return last


def tunnel_of(api: Api, node_id: str):
    status, payload = api.get("/nodes/tunnels")
    if status != 200 or not isinstance(payload, list):
        return None, f"GET /nodes/tunnels answered {status}: {error_message(payload)}"
    return next((row for row in payload if row.get("node_id") == node_id), None), None


def wait_for_tunnel(api: Api, node_id: str, deadline: float):
    last = None
    while time.monotonic() < deadline:
        row, problem = tunnel_of(api, node_id)
        if problem:
            return None, problem
        if row is not None:
            last = row
            if row.get("state") == "up":
                return row, None
        time.sleep(POLL_SECONDS)
    return last, None


def sandbox_status(api: Api, sandbox_id: str):
    status, payload = api.get(f"/sandboxes/{sandbox_id}")
    if status == 404:
        return "deleted", None
    if status != 200 or not isinstance(payload, dict):
        return None, f"GET /sandboxes/{sandbox_id} answered {status}: {error_message(payload)}"
    return payload.get("status"), payload


def wait_for_sandbox(api: Api, sandbox_id: str, wanted: set[str], deadline: float):
    last = None
    while time.monotonic() < deadline:
        state, payload = sandbox_status(api, sandbox_id)
        if state in wanted:
            return state, payload
        if state in (None, "failed"):
            return state, payload
        last = state
        time.sleep(POLL_SECONDS)
    return last, None


# ---------------------------------------------------------------------------
# The gateway
# ---------------------------------------------------------------------------


def gateway_phase(ctx) -> bool:
    args, api, report = ctx.args, ctx.api, ctx.report
    body = {
        "name": args.gateway_name,
        "site_id": ctx.site_id,
        "public_endpoint": args.gateway_endpoint,
        "wg_listen_port": args.gateway_port,
        "lan_cidrs": [args.gateway_lan],
    }
    status, answer = api.post("/network-gateways", body, timeout=60)
    if status not in (200, 201) or not isinstance(answer, dict) or not answer.get("id"):
        report.fail("gateway.create", f"POST /network-gateways answered {status}: {error_message(answer)}")
        return False
    ctx.gateway = answer
    missing = [key for key in ("overlay_cidr", "overlay_ip", "join_command") if not answer.get(key)]
    if missing:
        report.fail("gateway.create", f"the answer lacks {', '.join(missing)}: {short(answer)}")
        return False
    if answer.get("kind") and answer["kind"] != "gateway":
        report.fail("gateway.create", f"the new row reads kind '{answer['kind']}', not 'gateway'")
        return False
    report.ok(
        "gateway.create",
        f"{answer.get('name')} owns {answer.get('overlay_cidr')} at {answer.get('overlay_ip')} on UDP "
        f"{answer.get('wg_listen_port')}, with a one-time join line (not printed)",
    )

    code, output = ssh_root(args, args.gateway_host, answer["join_command"] + "\n", timeout=args.timeout)
    if code != 0:
        report.fail("gateway.join", f"the one-line join exited {code} on {args.gateway_host}: {tail(output)}")
        return False
    report.ok("gateway.join", f"the one-line join finished on {args.gateway_host}")

    node, problem = find_node(api, args.gateway_name)
    if problem:
        report.fail("gateway.package", problem)
        return False
    if node is None:
        report.fail("gateway.package", f"the join finished but no node '{args.gateway_name}' is listed")
        return False

    code, output = ssh(
        args,
        args.gateway_host,
        "test -d /opt/nestbox-gateway && echo package-ok; "
        "docker ps --format '{{.Names}}' 2>/dev/null | tr '\\n' ' '; echo; "
        "systemctl is-active nestbox-gateway-sync.timer 2>/dev/null",
        90,
    )
    if code != 0 or "package-ok" not in output or "overlay" not in output or node.get("role") != "gateway":
        report.fail(
            "gateway.package",
            "the machine runs no network gateway: /opt/nestbox-gateway or its overlay-hub container is "
            "missing (or the node's role is not 'gateway'), so the join line installed the ordinary node "
            f"package. G03 must choose the gateway package by nodes.role; saw: {short(tail(output, 6))}",
        )
        return False
    report.ok("gateway.package", "the gateway package is installed, its overlay-hub runs, the node role is 'gateway'")

    deadline = time.monotonic() + args.timeout
    gateway = None
    while time.monotonic() < deadline:
        status, payload = api.get(f"/network-gateways/{answer['id']}")
        if status == 200 and isinstance(payload, dict):
            gateway = payload
            if payload.get("status") == "online":
                break
        time.sleep(POLL_SECONDS)
    if not isinstance(gateway, dict) or gateway.get("status") != "online":
        seen = (gateway or {}).get("status")
        report.fail(
            "gateway.online",
            f"the gateway reads '{seen}', not 'online'; the status push (POST /gateway/status) did not arrive",
        )
        return False
    ctx.gateway = gateway
    report.ok("gateway.online", f"the gateway is online, last seen {gateway.get('last_seen_at')}")

    uplink = gateway.get("tunnel") or {}
    if uplink.get("state") != "up":
        report.fail("gateway.uplink", f"the gateway's own tunnel reads '{uplink.get('state')}', not 'up'")
        return False
    report.ok("gateway.uplink", f"the gateway's uplink to the hub is up ({uplink.get('handshake_age_seconds')} s ago)")

    code, output = ssh(
        args,
        args.gateway_host,
        f"curl -s -m 5 http://{gateway['overlay_ip']}:{GATEWAY_HEALTH_PORT} || true",
        60,
    )
    health = output.strip().splitlines()[-1] if output.strip() else ""
    if code != 0 or not health.startswith("ok"):
        report.fail("gateway.health", f"the health answer on {gateway['overlay_ip']}:{GATEWAY_HEALTH_PORT} was '{health}'")
    else:
        report.ok("gateway.health", f"the gateway answers '{health}'")

    # A gateway routes; it runs no sandboxes (ADR 0072). M01 lands the refusal; until then this
    # is a warning with the sandbox deleted again, not a red run for another package's work.
    status, sandbox = api.post(
        "/sandboxes",
        {
            "name": f"{SANDBOX_PREFIX}gw-{ctx.run_id}",
            "pack_key": SANDBOX_PACK,
            "node": args.gateway_name,
            "memory_limit": "1Gi",
            "cpu_limit": 1.0,
            "pids_limit": 256,
        },
        timeout=300,
    )
    if status in (403, 409, 422):
        report.ok("gateway.refuses-sandbox", f"a sandbox on a gateway node is refused ({status})")
    elif status in (200, 201) and isinstance(sandbox, dict) and sandbox.get("id"):
        api.delete(f"/sandboxes/{sandbox['id']}", timeout=900)
        report.warn(
            "gateway.refuses-sandbox",
            "the gateway accepted a sandbox; M01's nb_node_usable refusal is not in place yet (deleted again)",
        )
    else:
        report.warn("gateway.refuses-sandbox", f"POST /sandboxes on the gateway answered {status}: {error_message(sandbox)}")
    return True


# ---------------------------------------------------------------------------
# One node behind the gateway
# ---------------------------------------------------------------------------


def join_with_token(ctx, name: str, host: str, jump: str | None, body: dict, label: str) -> dict | None:
    """Ask for a token, run the one line on the machine, and return the node row."""
    args, api, report = ctx.args, ctx.api, ctx.report
    status, answer = api.post("/node-join-tokens", body, timeout=60)
    if status not in (200, 201) or not isinstance(answer, dict) or not answer.get("command"):
        report.fail(f"{label}.token", f"POST /node-join-tokens answered {status}: {error_message(answer)}")
        return None
    report.ok(
        f"{label}.token",
        f"token for {answer.get('role')}/{answer.get('attach')}/{answer.get('dial_direction')} "
        f"(not printed: it carries the credential)",
    )

    code, output = ssh_root(args, host, answer["command"] + "\n", timeout=args.timeout, jump=jump)
    if code != 0:
        report.fail(f"{label}.join", f"the one-line join exited {code} on {host}: {tail(output)}")
        return None
    report.ok(f"{label}.join", f"the one-line join finished on {host}")

    node, problem = find_node(api, name)
    if problem:
        report.fail(f"{label}.join", problem)
        return None
    if node is None:
        report.fail(f"{label}.join", f"the join finished but no node '{name}' is listed")
        return None
    return node


def connect_with_api(ctx, name: str, host: str, direction: str, label: str) -> dict | None:
    """Install the machine by address (``POST /nodes/connect``); the API does the SSH work."""
    args, api, report = ctx.args, ctx.api, ctx.report
    key = pathlib.Path(expanded_key(args))
    try:
        key_text = key.read_text()
    except OSError as error:
        report.fail(f"{label}.connect", f"cannot read the SSH key {key}: {error}")
        return None
    body = {
        "node_name": name,
        "site_id": ctx.site_id,
        "host": host,
        "ssh_port": args.ssh_port,
        "ssh_user": args.ssh_user,
        "private_key": key_text,
        "gateway_id": ctx.gateway["id"],
        "attach": "wireguard",
        "dial_direction": direction,
        "ssh_path": "via_gateway",
        "role": "sandbox",
        "wg_listen_port": args.node_listen_port,
        "egress_lock": "strict",
    }
    status, answer = api.post("/nodes/connect", body, timeout=60)
    if status not in (200, 202):
        report.fail(f"{label}.connect", f"POST /nodes/connect answered {status}: {error_message(answer)}")
        return None
    report.ok(
        f"{label}.connect",
        f"the control plane installs {host} itself for {direction} (202, {short(answer)})",
    )
    # The connect answer names no node id: the row appears while the install runs, so the
    # password-free way to wait is to look for the name.
    node = None
    deadline = time.monotonic() + args.timeout
    while time.monotonic() < deadline:
        found, problem = find_node(api, name)
        if problem:
            report.fail(f"{label}.online", problem)
            return None
        if found is not None:
            node = found
            break
        time.sleep(POLL_SECONDS)
    if not isinstance(node, dict):
        report.fail(f"{label}.online", f"node '{name}' never appeared after POST /nodes/connect")
        return None
    return node


def check_online(ctx, node: dict, label: str) -> dict | None:
    api, report, args = ctx.api, ctx.report, ctx.args
    if node.get("status") != "online":
        node = wait_for_node_online(api, node["id"], time.monotonic() + args.timeout)
    if not isinstance(node, dict) or node.get("status") != "online":
        report.fail(f"{label}.online", f"the node reads '{node.get('status') if isinstance(node, dict) else 'unknown'}', not 'online'")
        return None
    report.ok(f"{label}.online", f"node {node.get('name')} is online (role {node.get('role')}, attach {node.get('attach')})")
    return node


def check_attrs(ctx, node: dict, label: str, attach: str, direction: str | None) -> bool:
    report, args = ctx.report, ctx.args
    wrong = []
    if node.get("role") != "sandbox":
        wrong.append(f"role '{node.get('role')}'")
    if node.get("attach") != attach:
        wrong.append(f"attach '{node.get('attach')}'")
    if direction and node.get("dial_direction") != direction:
        wrong.append(f"dial_direction '{node.get('dial_direction')}'")
    overlay = str(node.get("overlay_ip") or "")
    if attach == "lan":
        # `inet` renders without its mask; strip one if a control plane ever sends it.
        lan = str(node.get("lan_address") or "").split("/")[0]
        if lan != args.lan_host:
            wrong.append(f"lan_address '{node.get('lan_address')}'")
    else:
        prefix = (ctx.gateway or {}).get("overlay_cidr", "").rsplit(".", 1)[0]
        if prefix and not overlay.startswith(prefix + "."):
            wrong.append(f"overlay_ip '{overlay}' outside {ctx.gateway.get('overlay_cidr')}")
    if wrong:
        report.fail(f"{label}.attrs", f"the node reads {', '.join(wrong)}")
        return False
    report.ok(
        f"{label}.attrs",
        f"{node.get('role')}/{node.get('attach')}/{node.get('dial_direction') or '-'} at "
        f"{node.get('overlay_ip') or node.get('lan_address')}",
    )
    return True


def check_tunnel(ctx, node: dict, label: str, want: bool) -> bool:
    api, report = ctx.api, ctx.report
    if not want:
        row, problem = tunnel_of(api, node["id"])
        if problem:
            report.fail(f"{label}.tunnel", problem)
            return False
        if row is not None and row.get("state") == "up":
            report.fail(f"{label}.tunnel", "a LAN-attached node reports an up tunnel; it should have none")
            return False
        report.ok(f"{label}.tunnel", "no tunnel, as a LAN attach should have")
        return True
    tunnel, problem = wait_for_tunnel(api, node["id"], time.monotonic() + 240)
    if problem:
        report.fail(f"{label}.tunnel", problem)
        return False
    if not tunnel or tunnel.get("state") != "up":
        seen = (tunnel or {}).get("state")
        report.fail(f"{label}.tunnel", f"the hub reports tunnel state '{seen}', not 'up'")
        return False
    report.ok(f"{label}.tunnel", f"tunnel up (handshake {tunnel.get('handshake_age_seconds')} s ago, endpoint {tunnel.get('endpoint')})")
    return True


def check_gateway_peers(ctx, node: dict, label: str) -> bool:
    """The node's /32 in the gateway's peers.conf: G02's ``GET /gateway/peers`` end to end."""
    args, report = ctx.args, ctx.report
    overlay = str(node.get("overlay_ip") or "")
    code, output = ssh(
        args,
        args.gateway_host,
        "sudo -n cat /opt/nestbox-gateway/overlay/peers.conf 2>/dev/null || true",
        60,
    )
    if code != 0 or overlay not in output:
        report.fail(
            f"{label}.gateway-peers",
            f"the gateway's peers.conf does not name {overlay}; the sync timer's GET /gateway/peers did not apply it",
        )
        return False
    report.ok(f"{label}.gateway-peers", f"the gateway's peers.conf carries {overlay}/32")
    return True


def create_sandbox(ctx, node: dict, label: str) -> dict | None:
    api, report = ctx.api, ctx.report
    name = f"{SANDBOX_PREFIX}{label.replace('-', '')[:10]}-{ctx.run_id}"
    status, sandbox = api.post(
        "/sandboxes",
        {
            "name": name,
            "pack_key": ctx.args.pack,
            "node": node["name"],
            "memory_limit": "1Gi",
            "cpu_limit": 1.0,
            "pids_limit": 256,
        },
        timeout=1800,
    )
    if status != 201 or not isinstance(sandbox, dict) or not sandbox.get("id"):
        report.fail(f"{label}.sandbox", f"POST /sandboxes answered {status}: {error_message(sandbox)}")
        return None
    ctx.sandboxes.append((sandbox["id"], label))
    report.ok(f"{label}.sandbox", f"sandbox {name} was created on {node['name']}")

    state, sandbox = wait_for_sandbox(api, sandbox["id"], {"running"}, time.monotonic() + 900)
    if state != "running" or not isinstance(sandbox, dict):
        report.fail(f"{label}.sandbox-running", f"sandbox status is '{state}', not 'running'")
        return None
    if sandbox.get("node_id") != node["id"]:
        report.fail(f"{label}.sandbox-running", f"the sandbox reports node {sandbox.get('node_id')}, expected {node['id']}")
        return None
    report.ok(f"{label}.sandbox-running", f"the sandbox runs on {node['name']}")
    return sandbox


def exec_in(ctx, sandbox: dict, label: str, command: list[str], timeout: int = 120) -> dict | None:
    api, report = ctx.api, ctx.report
    status, result = api.post(
        f"/sandboxes/{sandbox['id']}/exec",
        {"command": command, "timeout_seconds": timeout},
        timeout=timeout + 30,
    )
    if status != 200 or not isinstance(result, dict):
        report.fail(f"{label}.exec", f"POST /sandboxes/.../exec answered {status}: {error_message(result)}")
        return None
    if result.get("exit_code") != 0:
        report.fail(f"{label}.exec", f"exec exited {result.get('exit_code')}: {short(result.get('output') or '')}")
        return None
    return result


def check_exec(ctx, sandbox: dict, label: str) -> bool:
    marker = "nbt-gw-" + uuid.uuid4().hex[:8]
    result = exec_in(
        ctx,
        sandbox,
        label,
        ["bash", "-lc", f"echo {marker} && test -f /etc/os-release && echo os-ok"],
        60,
    )
    if result is None:
        return False
    if marker not in (result.get("output") or ""):
        ctx.report.fail(f"{label}.exec", f"the marker is missing from the output: {short(result.get('output'))}")
        return False
    ctx.report.ok(f"{label}.exec", "the command ran inside the sandbox (exit 0, marker seen)")
    return True


def gateway_exit_ip(ctx) -> str:
    args = ctx.args
    code, output = ssh(args, args.gateway_host, "curl -4 -s -m 10 ifconfig.me || true", 60)
    text = output.strip().splitlines()[-1] if output.strip() else ""
    return text if code == 0 else ""


def check_exit_ip(ctx, sandbox: dict, label: str, expected: str) -> bool:
    api, report = ctx.api, ctx.report
    status, result = api.post(
        f"/sandboxes/{sandbox['id']}/exec",
        {"command": ["bash", "-lc", "curl -4 -s -m 10 ifconfig.me"], "timeout_seconds": 40},
        timeout=90,
    )
    if status != 200 or not isinstance(result, dict) or result.get("exit_code") != 0:
        report.fail(f"{label}.exit-ip", f"the exit measurement failed ({status}): {short(result)}")
        return False
    found = re.findall(r"\b(?:\d{1,3}\.){3}\d{1,3}\b", result.get("output") or "")
    actual = found[-1] if found else ""
    if not actual:
        ctx.report.fail(f"{label}.exit-ip", f"the sandbox reported no IPv4 exit: {short(result.get('output') or '')}")
        return False
    if not expected:
        ctx.report.fail(f"{label}.exit-ip", f"the gateway's own exit could not be read; the sandbox says {actual}")
        return False
    if actual != expected:
        ctx.report.fail(
            f"{label}.exit-ip",
            f"the sandbox exits at {actual}, the gateway at {expected}; the traffic does not leave through the gateway",
        )
        return False
    ctx.report.ok(f"{label}.exit-ip", f"the sandbox exits at {actual}, the gateway's own exit")
    return True


def access_phase(ctx, node: dict, label: str) -> bool:
    """Ask for the node's ways to be reached and run every command of every way verbatim."""
    args, api, report = ctx.args, ctx.api, ctx.report
    status, payload = api.get(f"/nodes/{node['id']}/access", timeout=60)
    if status == 501:
        report.fail(f"{label}.access", f"GET /nodes/{node['id']}/access is not built yet (G08): {error_message(payload)}")
        return False
    if status != 200 or not isinstance(payload, dict):
        report.fail(f"{label}.access", f"GET /nodes/{node['id']}/access answered {status}: {error_message(payload)}")
        return False
    ways = payload.get("ways") or []
    if not ways:
        report.fail(f"{label}.access", "the answer carries no way to reach the node")
        return False
    report.ok(f"{label}.access", f"{len(ways)} ways: {', '.join(str(way.get('kind')) for way in ways)}")

    ok = True
    for way in ways:
        kind = str(way.get("kind") or "way")
        commands = way.get("commands") or []
        if not commands:
            report.skip(
                f"{label}.access-{kind}",
                f"names {way.get('address') or 'nothing'} and runs no command; nothing to execute",
            )
            continue
        for index, command in enumerate(commands, start=1):
            code, output = run(["/bin/sh", "-c", command], args.access_timeout, env=ctx.shell_env)
            if code != 0:
                report.fail(
                    f"{label}.access-{kind}-{index}",
                    f"`{quote_line(command)}` exited {code}: {short(tail(output, 8))}",
                )
                ok = False
            else:
                report.ok(f"{label}.access-{kind}-{index}", f"`{quote_line(command)}` exited 0")
    return ok


def profile_text(answer) -> str | None:
    """The profile body from a create answer, whichever name the answer gives it."""
    if isinstance(answer, list):
        for item in answer:
            found = profile_text(item)
            if found:
                return found
        return None
    if not isinstance(answer, dict):
        return None
    for key in ("profile", "config", "wireguard_config", "profile_text", "content", "text", "download"):
        value = answer.get(key)
        if isinstance(value, str) and "[Interface]" in value:
            return value
    for value in answer.values():
        if isinstance(value, (dict, list)):
            found = profile_text(value)
            if found:
                return found
    return None


def can_root() -> bool:
    if os.geteuid() == 0:
        return True
    if not shutil.which("sudo"):
        return False
    code, _ = run(["sudo", "-n", "true"], 10)
    return code == 0


def root_prefix() -> list[str]:
    return [] if os.geteuid() == 0 else ["sudo", "-n"]


def profile_phase(ctx, node: dict, label: str) -> bool:
    """Issue a client profile, prove it reaches the node, revoke it, prove it stops."""
    api, report = ctx.api, ctx.report
    gateway = ctx.gateway or {}
    name = f"{SANDBOX_PREFIX}client-{ctx.run_id}"
    status, answer = api.post(f"/network-gateways/{gateway.get('id')}/peers", {"name": name}, timeout=120)
    if status == 501:
        report.fail(f"{label}.profile", f"client WireGuard profiles are not built yet (G08): {error_message(answer)}")
        return False
    if status not in (200, 201) or not isinstance(answer, dict):
        report.fail(f"{label}.profile", f"POST /network-gateways/.../peers answered {status}: {error_message(answer)}")
        return False
    body = profile_text(answer)
    peer = answer.get("peer") if isinstance(answer.get("peer"), dict) else answer
    peer_id = peer.get("id")
    expires = peer.get("expires_at") or answer.get("expires_at")
    if not body or not peer_id:
        report.fail(
            f"{label}.profile",
            f"the answer carries no profile body or no peer id (keys: {', '.join(sorted(answer))})",
        )
        return False
    report.ok(f"{label}.profile", f"profile '{name}' issued, expiring {expires} (private key not printed)")

    directory = pathlib.Path(tempfile.mkdtemp(prefix="nbt-g12-profile-"))
    path = directory / "client.conf"
    path.write_text(body)
    path.chmod(0o600)

    can_prove = bool(shutil.which("wg-quick") and shutil.which("ip") and can_root())
    missing = [
        tool
        for tool, present in (("wg-quick", shutil.which("wg-quick")), ("ip", shutil.which("ip")))
        if not present
    ]
    prefix = root_prefix()
    namespace = f"nbt-g12-{ctx.run_id}"
    overlay = str(node.get("overlay_ip") or "")
    up = False
    created = False
    try:
        if not can_prove:
            reason = f"missing {', '.join(missing)}" if missing else "no passwordless root"
            report.skip(f"{label}.profile-reach", f"{reason}; the profile cannot be brought up on this host")
            report.skip(f"{label}.profile-after-revoke", f"{reason}; nothing was connected, so nothing can be proven revoked")
        else:
            code, output = run(prefix + ["ip", "netns", "add", namespace], 30)
            created = code == 0
            if not created:
                report.skip(f"{label}.profile-reach", f"ip netns add failed: {short(tail(output, 4))}")
                report.skip(f"{label}.profile-after-revoke", "no throw-away namespace to connect from")
            else:
                code, output = run(prefix + ["ip", "netns", "exec", namespace, "wg-quick", "up", str(path)], 60)
                if code != 0:
                    report.fail(f"{label}.profile-reach", f"wg-quick up in the namespace failed: {short(tail(output, 6))}")
                else:
                    up = True
                    code, output = reach_overlay(prefix, namespace, overlay)
                    if code == 0:
                        report.ok(f"{label}.profile-reach", f"{overlay}:9000 answers through the profile (HTTP {output.strip()})")
                    else:
                        report.fail(
                            f"{label}.profile-reach",
                            f"{overlay}:9000 does not answer through the profile: {short(tail(output, 6))}",
                        )
        # Revoked in every case: a profile issued and never revoked is a leak, whether the
        # reach check could run or not.
        status, revoked = api.delete(f"/network-gateways/{gateway.get('id')}/peers/{peer_id}", timeout=60)
        if status not in (200, 204):
            report.fail(f"{label}.profile-revoked", f"DELETE .../peers/{peer_id} answered {status}: {error_message(revoked)}")
        else:
            report.ok(f"{label}.profile-revoked", "the profile is revoked")
        if up:
            run(prefix + ["ip", "netns", "exec", namespace, "wg-quick", "down", str(path)], 60)
            code, output = run(prefix + ["ip", "netns", "exec", namespace, "wg-quick", "up", str(path)], 60)
            if code != 0:
                report.skip(f"{label}.profile-after-revoke", "the profile could not be brought up again to prove the revocation")
            else:
                code, output = reach_overlay(prefix, namespace, overlay)
                if code == 0:
                    report.fail(f"{label}.profile-after-revoke", f"{overlay} still answers after the revoke: {short(output)}")
                else:
                    report.ok(f"{label}.profile-after-revoke", f"{overlay} no longer answers after the revoke")
    finally:
        if up:
            run(prefix + ["ip", "netns", "exec", namespace, "wg-quick", "down", str(path)], 30)
        if created:
            run(prefix + ["ip", "netns", "del", namespace], 30)
    shutil.rmtree(directory, ignore_errors=True)
    return True


def reach_overlay(prefix: list[str], namespace: str, address: str) -> tuple[int, str]:
    """One HTTP request to the node's runner from inside the throw-away namespace."""
    if not address:
        return 1, "the node reports no overlay address"
    return run(
        prefix
        + [
            "ip", "netns", "exec", namespace,
            "curl", "-sS", "-m", "8", "-o", "/dev/null", "-w", "%{http_code}",
            f"http://{address}:9000/v1/health",
        ],
        30,
    )


def node_phase(ctx, name: str, host: str, direction: str, label: str,
               prepare_machine: bool = True) -> bool:
    """One node behind the gateway: join, tunnel, sandbox, exit, access, profile."""
    args, report = ctx.args, ctx.report
    if prepare_machine:
        if not clear_node(ctx, name, label):
            return False
        if not reset_machine(ctx, host, label):
            return False
        report.ok(f"{label}.clean", f"{host} carries no node named {name} and no earlier package")

    body = {
        "node_name": name,
        "site_id": ctx.site_id,
        "gateway_id": ctx.gateway["id"],
        "attach": "wireguard",
        "dial_direction": direction,
        "ssh_path": "via_gateway",
        "role": "sandbox",
        "listen_port": args.node_listen_port,
    }
    if direction == "node_dials":
        node = join_with_token(ctx, name, host, None, body, label)
    else:
        node = connect_with_api(ctx, name, host, direction, label)
    if node is None:
        return False

    node = check_online(ctx, node, label)
    if node is None:
        return False
    if not check_attrs(ctx, node, label, "wireguard", direction):
        return False
    if not check_tunnel(ctx, node, label, want=True):
        return False
    if not check_gateway_peers(ctx, node, label):
        return False

    sandbox = create_sandbox(ctx, node, label)
    if sandbox is None:
        return False
    if not check_exec(ctx, sandbox, label):
        return False
    if not check_exit_ip(ctx, sandbox, label, gateway_exit_ip(ctx)):
        return False
    if not access_phase(ctx, node, label):
        return False
    return profile_phase(ctx, node, label)


def lan_phase(ctx) -> bool:
    """The LAN-attached node, reachable only through the gateway (``ssh -J``)."""
    args, report = ctx.args, ctx.report
    label = "node-lan"
    name, host = args.lan_name, args.lan_host
    jump = args.gateway_host

    if not clear_node(ctx, name, label):
        return False
    if not reset_machine(ctx, host, label, jump=jump):
        return False
    report.ok(f"{label}.clean", f"{host} carries no node named {name} and no earlier package")

    code, output = ssh(args, host, "hostname; hostname -I", 60, jump=jump)
    if code != 0:
        report.fail(f"{label}.reach", f"{host} is not reachable through {jump}: {tail(output, 6)}")
        return False
    report.ok(f"{label}.reach", f"{host} answers through {jump} ({output.splitlines()[0] if output.splitlines() else ''})")

    body = {
        "node_name": name,
        "site_id": ctx.site_id,
        "gateway_id": ctx.gateway["id"],
        "attach": "lan",
        "ssh_path": "via_gateway",
        "role": "sandbox",
        "lan_address": host,
    }
    node = join_with_token(ctx, name, host, jump, body, label)
    if node is None:
        return False

    node = check_online(ctx, node, label)
    if node is None:
        return False
    if not check_attrs(ctx, node, label, "lan", None):
        return False
    if not check_tunnel(ctx, node, label, want=False):
        return False

    sandbox = create_sandbox(ctx, node, label)
    if sandbox is None:
        return False
    if not check_exec(ctx, sandbox, label):
        return False
    if not check_exit_ip(ctx, sandbox, label, gateway_exit_ip(ctx)):
        return False
    return access_phase(ctx, node, label)


# ---------------------------------------------------------------------------
# The move across gateways (A13's script)
# ---------------------------------------------------------------------------


def move_phase(ctx, node_name: str, host: str) -> bool:
    """Run A13's move acceptance with the joined node as the target."""
    args, report = ctx.args, ctx.report
    script = pathlib.Path(args.moves_script)
    if not script.exists():
        report.fail("move.across-gateways", f"{script} does not exist; pass --moves-script")
        return False
    target = (
        f"ssh -i {expanded_key(args)} -o BatchMode=yes -o StrictHostKeyChecking=accept-new "
        f"-p {args.ssh_port} {args.ssh_user}@{host}"
    )
    argv = [
        sys.executable, str(script),
        "--base", args.base,
        "--token", ctx.token,
        "--target-node", node_name,
        "--target-ssh", target,
    ]
    if args.environment:
        argv += ["--environment", args.environment]
    print(f"     running {script.name} --target-node {node_name} (its own output follows)")
    try:
        done = subprocess.run(argv, check=False, timeout=args.moves_timeout)
    except subprocess.TimeoutExpired:
        report.fail("move.across-gateways", f"{script.name} did not finish within {args.moves_timeout} s")
        return False
    if done.returncode != 0:
        report.fail("move.across-gateways", f"{script.name} exited {done.returncode}; its lines above name the step")
        return False
    report.ok("move.across-gateways", f"{script.name} moved a sandbox local -> {node_name} -> local and back")
    return True


def remove_node(ctx, name: str, label: str) -> bool:
    """Delete one node and its sandboxes, and wait until it is unreadable."""
    api, report = ctx.api, ctx.report
    node, problem = find_node(api, name)
    if problem:
        report.fail(f"teardown.{label}", problem)
        return False
    if node is None:
        report.ok(f"teardown.{label}", f"no node named {name} was left behind")
        return True
    status, payload = delete_node(api, node)
    if status not in (200, 204):
        report.fail(f"teardown.{label}", f"DELETE /nodes/{node['id']} answered {status}: {error_message(payload)}")
        return False
    deadline = time.monotonic() + 240
    while time.monotonic() < deadline:
        status, _ = api.get(f"/nodes/{node['id']}")
        if status == 404:
            report.ok(f"teardown.{label}", f"node {name} and its sandboxes are gone")
            return True
        time.sleep(POLL_SECONDS)
    report.fail(f"teardown.{label}", f"node {name} is still readable after the delete")
    return False


def teardown(ctx) -> None:
    """Delete in the reverse of the order the run created things."""
    args, api, report = ctx.args, ctx.api, ctx.report
    if args.keep:
        report.skip("teardown", "--keep: the sandboxes, nodes and gateway are left in place for inspection")
        return

    remaining = [(sandbox_id, label) for sandbox_id, label in reversed(ctx.sandboxes)]
    if remaining:
        ok = True
        for sandbox_id, label in remaining:
            status, payload = api.delete(f"/sandboxes/{sandbox_id}", timeout=900)
            if status not in (200, 204) and status != 404:
                report.fail(f"teardown.sandbox-{label}", f"DELETE /sandboxes/{sandbox_id} answered {status}: {error_message(payload)}")
                ok = False
        if ok:
            report.ok("teardown.sandboxes", f"{len(remaining)} sandbox(es) deleted")
    else:
        report.skip("teardown.sandboxes", "the run created no sandbox")

    for name, label in ((args.lan_name, "node-lan"), (args.node_name, "node-wg"), (args.gateway_name, "gateway")):
        remove_node(ctx, name, label)

    gateway = ctx.gateway or {}
    if gateway.get("id"):
        status, payload = api.get(f"/network-gateways/{gateway['id']}")
        if status == 404:
            report.ok("teardown.gateway-row", "the gateway row went with its node (404)")
        elif status == 200:
            status, payload = api.delete(f"/network-gateways/{gateway['id']}", timeout=60)
            if status in (200, 204):
                report.ok("teardown.gateway-row", "the unjoined gateway row was deleted")
            else:
                report.fail("teardown.gateway-row", f"DELETE /network-gateways/{gateway['id']} answered {status}: {error_message(payload)}")
        else:
            report.fail("teardown.gateway-row", f"GET /network-gateways/{gateway['id']} answered {status}")

    rows, problem = list_nodes(api)
    ours = {args.gateway_name, args.node_name, args.lan_name}
    if problem:
        report.fail("teardown.list", problem)
    else:
        left = [row.get("name") for row in rows if str(row.get("name", "")) in ours]
        if left:
            report.fail("teardown.list", f"nodes of this run are still listed: {', '.join(str(name) for name in left)}")
        else:
            report.ok("teardown.list", f"none of {', '.join(sorted(ours))} is left")

    if args.reset:
        ok = True
        for host, jump in (
            (args.lan_host, args.gateway_host),
            (args.node_host, None),
            (args.gateway_host, None),
        ):
            code, output = ssh_root(args, host, RESET_MACHINE, timeout=300, jump=jump)
            if code != 0:
                report.fail("teardown.machines", f"{host} did not reset: {tail(output, 6)}")
                ok = False
        if ok:
            report.ok("teardown.machines", "the three machines are back to the state before a join")
    else:
        report.skip("teardown.machines", "--no-reset: the machines keep their package")


# ---------------------------------------------------------------------------
# Preparation and main
# ---------------------------------------------------------------------------


def prepare(ctx) -> bool:
    """Nothing of an earlier run stays: no node of these names, no gateway row, no package."""
    args, api, report = ctx.args, ctx.api, ctx.report
    ok = True
    for name in (args.lan_name, args.node_name, args.gateway_name):
        if not clear_node(ctx, name, "clean"):
            ok = False
    if ok:
        report.ok("clean.nodes", f"no node named {args.gateway_name}, {args.node_name} or {args.lan_name} is left")

    gateway, problem = find_gateway(api, args.gateway_name)
    if problem:
        report.fail("clean.gateway", problem)
        ok = False
    elif gateway is None:
        report.ok("clean.gateway", f"no gateway row named {args.gateway_name} is left")
    elif gateway.get("is_hub"):
        report.fail("clean.gateway", f"a gateway row named {args.gateway_name} is the hub; refusing to delete it")
        ok = False
    else:
        status, payload = api.delete(f"/network-gateways/{gateway['id']}", timeout=60)
        if status in (200, 204):
            report.ok("clean.gateway", f"leftover gateway {args.gateway_name} deleted")
        else:
            report.fail("clean.gateway", f"leftover gateway {args.gateway_name} could not be deleted: {status} {error_message(payload)}")
            ok = False

    if not args.reset:
        report.skip("clean.machines", "--no-reset: the machines keep whatever an earlier run installed")
        return ok
    machines = True
    for host, jump in ((args.gateway_host, None), (args.node_host, None), (args.lan_host, args.gateway_host)):
        code, output = ssh_root(args, host, RESET_MACHINE, timeout=300, jump=jump)
        if code != 0:
            report.fail("clean.machines", f"{host} did not reset: {tail(output, 6)}")
            machines = False
    if machines:
        report.ok("clean.machines", "all three machines start from the state before a join")
    return ok and machines


def main() -> int:
    parser = argparse.ArgumentParser(
        description="Acceptance of a network gateway end to end: create it, join its machine, join nodes "
                    "behind it in both directions and on its LAN, run sandboxes, execute the Access tab's "
                    "commands, take a client profile, move a sandbox across it, tear everything down."
    )
    parser.add_argument("--base", default=os.environ.get("NESTBOX_BASE", DEFAULT_BASE))
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN"))
    parser.add_argument("--token-file", help="read the token from this file instead of --token")
    parser.add_argument("--environment", default=os.environ.get("NESTBOX_ENVIRONMENT"))
    parser.add_argument("--site", help="site id or name; default: the first site of the data center")
    parser.add_argument("--gateway-host", default="192.168.55.156", help="the machine that runs the gateway")
    parser.add_argument("--node-host", default="192.168.55.205", help="the machine behind the gateway")
    parser.add_argument("--lan-host", default="192.168.99.13", help="the LAN-only machine behind the gateway")
    parser.add_argument("--gateway-name", default="nbt-gw", help="the gateway row and its node")
    parser.add_argument("--node-name", default="nbt-node-wg", help="the node behind the gateway")
    parser.add_argument("--lan-name", default="nbt-node-lan", help="the LAN-attached node")
    parser.add_argument("--gateway-endpoint", help="the host nodes dial; default: --gateway-host")
    parser.add_argument("--gateway-port", type=int, default=51821, help="the gateway's WireGuard UDP port")
    parser.add_argument("--gateway-lan", default="192.168.99.0/24", help="the LAN behind the gateway, in CIDR")
    parser.add_argument("--node-listen-port", type=int, default=51820,
                        help="the UDP port a gateway-dialled node listens on")
    parser.add_argument("--ssh-user", default="ubuntu")
    parser.add_argument("--ssh-port", type=int, default=22)
    parser.add_argument("--ssh-key", default="~/.ssh/core", help="the key that reaches the test machines")
    parser.add_argument("--access-key", help="the node's nestbox-admin private key from the Access tab, for the "
                                             "literal access commands (optional; --ssh-key is loaded too)")
    parser.add_argument("--pack", default=SANDBOX_PACK)
    parser.add_argument("--moves-script", default="deploy/scripts/acceptance-moves.py")
    parser.add_argument("--moves-timeout", type=int, default=3600)
    parser.add_argument("--timeout", type=int, default=2400, help="seconds per join")
    parser.add_argument("--access-timeout", type=int, default=90, help="seconds per literal Access command")
    parser.add_argument("--reset", dest="reset", action="store_true", default=True)
    parser.add_argument("--no-reset", dest="reset", action="store_false",
                        help="keep the package on the machines instead of resetting them")
    parser.add_argument("--keep", action="store_true", help="leave the sandboxes, nodes and gateway in place")
    parser.add_argument("--list-steps", action="store_true", help="print the steps and exit")
    parser.add_argument("--quiet", action="store_true")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()

    if args.list_steps:
        for name in STEP_LIST:
            print(name)
        return 0

    if not args.token and args.token_file:
        try:
            args.token = pathlib.Path(args.token_file).read_text().strip()
        except OSError as error:
            print(f"cannot read --token-file: {error}", file=sys.stderr)
            return 2
    if not args.token:
        print("give the admin token with --token or --token-file (or NESTBOX_TOKEN)", file=sys.stderr)
        return 2
    if not args.gateway_endpoint:
        args.gateway_endpoint = args.gateway_host
    if not pathlib.Path(expanded_key(args)).exists():
        print(f"the SSH key {args.ssh_key} does not exist", file=sys.stderr)
        return 2

    api = Api(args.base, args.token, args.environment)
    report = Report(args.quiet)
    ctx = Context(args, api, report, args.token)

    status, me = api.get("/auth/me")
    if status != 200 or not isinstance(me, dict):
        print(f"FAIL auth: GET /auth/me answered {status}: {error_message(me)}", file=sys.stderr)
        return 1
    if me.get("role") != "admin":
        print(f"FAIL auth: the token has role '{me.get('role')}', an acceptance run needs 'admin'", file=sys.stderr)
        return 1
    if args.environment and me.get("environment_id") != args.environment:
        print(
            f"FAIL environment: the token acts in {me.get('environment_id')}, not {args.environment}",
            file=sys.stderr,
        )
        return 1
    report.ok("auth", f"admin token in data center {me.get('environment_id')}")

    status, payload = api.get("/sites")
    if status != 200 or not isinstance(payload, dict) or not payload.get("items"):
        print(f"FAIL site: GET /sites answered {status}: {error_message(payload)}", file=sys.stderr)
        return 1
    sites = payload["items"]
    if args.site:
        site = next((row for row in sites if row.get("id") == args.site or row.get("name") == args.site), None)
        if not site:
            print(f"FAIL site: no site called '{args.site}'", file=sys.stderr)
            return 1
    else:
        site = sites[0]
    ctx.site_id = site.get("id")
    report.ok("site", f"using {site.get('name')} ({ctx.site_id})")

    start_agent(ctx)

    ok = True
    try:
        ok = prepare(ctx) and ok
        if ok:
            ok = gateway_phase(ctx) and ok
        else:
            report.skip("gateway", "the preparation failed; nothing was created")
        if ok:
            ok = node_phase(ctx, args.node_name, args.node_host, "node_dials", "node-wg") and ok
        else:
            report.skip("node-wg", "an earlier step failed; the node behind the gateway was not joined")
        if ok:
            ok = move_phase(ctx, args.node_name, args.node_host) and ok
        else:
            report.skip("move.across-gateways", "an earlier step failed; no node to move onto")
        if ok:
            if clear_node(ctx, args.node_name, "node-wg-teardown") and reset_machine(ctx, args.node_host, "node-wg-teardown"):
                report.ok("node-wg.teardown", "the node_dials node is gone and its machine reset")
                ok = node_phase(
                    ctx, args.node_name, args.node_host, "gateway_dials", "node-wg-rejoin",
                    prepare_machine=False,
                ) and ok
            else:
                ok = False
        else:
            report.skip("node-wg-rejoin", "an earlier step failed; the second direction was not joined")
        if ok:
            ok = lan_phase(ctx) and ok
        else:
            report.skip("node-lan", "an earlier step failed; the LAN node was not joined")
    finally:
        teardown(ctx)
        stop_agent(ctx)

    print(
        f"\n{report.passed} passed, {report.failed} failed, {report.skipped} skipped, {report.warned} warned",
        file=sys.stderr if report.failed else sys.stdout,
    )
    return 0 if ok and report.failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
