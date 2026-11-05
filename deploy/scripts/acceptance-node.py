#!/usr/bin/env python3
"""Acceptance of adding a node and deleting it again on the running appliance.

    python3 deploy/scripts/acceptance-node.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --script-host 192.168.55.205 --connect-host 192.168.55.156 \\
        --ssh-user ubuntu --ssh-key ~/.ssh/core \\
        [--operator-token <OPERATOR_BEARER_TOKEN>] \\
        [--peers-file /opt/nestbox/site/deploy/data/overlay/peers.conf]

The script proves the two ways a person gets a node, then uses the node it made and removes it
again. For the ``script`` source it asks ``POST /nodes/quick`` for the one line, runs that line
over SSH on ``--script-host`` and waits for the job. For the ``connect`` source it hands the
address and the key to ``POST /nodes/quick`` and the control plane installs the machine itself.
Each run then waits for ``online``, for the tunnel to read ``up``, measures the hardware again
with ``POST /nodes/{id}/probe``, creates a ``nbt-`` sandbox on the new node, runs one command in
it, stops and deletes it, deletes the node, and checks that the machine is gone from the hub's
peer list.

Everything the script creates starts with ``nbt-``. Before a run it removes a leftover node of
the same name and resets the machine to the state before a join (``--no-reset`` keeps it). The
run is therefore repeatable on a test machine without reverting a snapshot first; the snapshot
is still the cleaner way to start.

Every assertion prints ``PASS <name>: <what was found>`` or ``FAIL <name>: <what was expected>``;
``SKIP <name>: <why>`` marks a check this host cannot answer, and ``WARN`` marks a check that
does not decide the exit code. The exit code is 1 when at least one assertion failed.

The peer list lives on the appliance host: ``/overlay/peers.conf`` inside the control-api
container is ``deploy/data/overlay/peers.conf`` on the host. The script finds the host path when
it runs on the appliance; elsewhere pass ``--peers-file`` or ``--peers-command`` (for example
``--peers-command 'ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n cat
/opt/nestbox/site/deploy/data/overlay/peers.conf'``). Without either it skips the two peer-list
assertions and says so.

The operator matrix in ``--operator-token`` is optional. It checks exactly what ADR 0064 says:
``NodeRead`` routes answer an operator, ``NodeManage`` routes (probe, rename, drain, delete) do
not answer 403, and the deploy routes (``quick``, ``connect``) plus the egress lock refuse an
operator with 403 because they need ``EnvironmentManage``. An admin token cannot prove this and
is refused as an operator token. ``--source none`` grades only the site and that matrix, without
touching a machine.

Standard library only. A token, a join command and an SSH key are never printed: the join command
carries a one-time token, so only the exit code and the last lines of its output are shown.
"""
from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys
import time
import urllib.error
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
NODE_PREFIX = "nbt-"
SANDBOX_PACK = "ubuntu-dev"
POLL_SECONDS = 5
# How many lines of a failed job or a failed SSH command are printed.
TAIL_LINES = 30
# The peer list inside the control-api container is this path on the appliance host.
HOST_PEERS = "/opt/nestbox/site/deploy/data/overlay/peers.conf"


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
    """The one line per check, and the counters that decide the exit code."""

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


def short(value) -> str:
    """A one-line rendering of an API payload, for a failure message."""
    text = json.dumps(value, sort_keys=True) if not isinstance(value, str) else value
    return text if len(text) <= 240 else text[:237] + "..."


def error_message(payload) -> str:
    if isinstance(payload, dict):
        return str(payload.get("message") or payload.get("error") or payload)
    return short(payload)


def tail(text: str, lines: int = TAIL_LINES) -> str:
    rows = [row for row in text.splitlines() if row.strip()]
    return "\n".join(rows[-lines:])


def ssh_base(args, host: str) -> list[str]:
    command = [
        "ssh",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=accept-new",
        "-o",
        "ConnectTimeout=15",
        "-p",
        str(args.ssh_port),
    ]
    if args.ssh_key:
        command += ["-i", os.path.expanduser(args.ssh_key)]
    command.append(f"{args.ssh_user}@{host}")
    return command


def run_ssh(args, host: str, remote: str, timeout: float) -> tuple[int, str]:
    """Run one command over SSH and return its exit code and combined output."""
    command = ssh_base(args, host) + [remote]
    try:
        finished = subprocess.run(
            command,
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except FileNotFoundError:
        return 127, "ssh is not installed on this host"
    except subprocess.TimeoutExpired as expired:
        output = (expired.stdout or "") + (expired.stderr or "")
        return 124, f"timed out after {int(timeout)} s\n{output}"
    return finished.returncode, (finished.stdout or "") + (finished.stderr or "")


# The paths and units the node package owns, nothing else. Safe to run on a machine that was
# never joined, and the only way a second run starts from the same state as the first.
RESET_SCRIPT = r"""
set -eu
if [ -f /opt/nestbox-node/docker-compose.yml ] && command -v docker >/dev/null 2>&1; then
  (cd /opt/nestbox-node && docker compose down -v --remove-orphans) >/dev/null 2>&1 || true
fi
systemctl disable --now nestbox-node-sync.timer >/dev/null 2>&1 || true
rm -f /etc/systemd/system/nestbox-node-sync.timer /etc/systemd/system/nestbox-node-sync.service
systemctl daemon-reload >/dev/null 2>&1 || true
wg-quick down nb0 >/dev/null 2>&1 || true
ip link delete nb0 >/dev/null 2>&1 || true
rm -rf /opt/nestbox-node /etc/nestbox /var/lib/nestbox /var/lib/nestbox-runner
rm -f /etc/wireguard/nb0.conf /etc/wireguard/nb0.key
rm -f /usr/local/bin/nestbox-node-lock /usr/local/bin/nestbox-node-sync
iptables -F DOCKER-USER >/dev/null 2>&1 || true
exit 0
"""


def reset_machine(args, host: str, report: Report, label: str) -> bool:
    """Take the machine back to the state before a join, so a rerun is the same as a first run."""
    code, output = run_ssh(
        args,
        host,
        "sudo -n sh -s <<'NESTBOX_RESET'\n" + RESET_SCRIPT + "\nNESTBOX_RESET\n",
        timeout=180,
    )
    if code != 0:
        report.fail(f"{label}.reset", f"the test machine did not reset: {tail(output, 8)}")
        return False
    if args.verbose:
        print(f"     reset {host}")
    return True


def node_rows(api: Api, name: str | None = None):
    status, payload = api.get("/nodes")
    if status != 200 or not isinstance(payload, dict):
        return None, f"GET /nodes answered {status}: {error_message(payload)}"
    rows = payload.get("items") or []
    if name is None:
        return rows, None
    return [row for row in rows if row.get("name") == name], None


def find_node(api: Api, name: str):
    rows, problem = node_rows(api, name)
    if problem:
        return None, problem
    return (rows[0] if rows else None), None


def delete_node(api: Api, node: dict):
    """Delete one node; delete its sandboxes first, because a node with data is refused."""
    status, page = api.get(f"/sandboxes?node={node['name']}&limit=200")
    if status == 200 and isinstance(page, dict):
        for sandbox in page.get("items") or []:
            if sandbox.get("status") != "deleted":
                api.delete(f"/sandboxes/{sandbox['id']}", timeout=900)
    status, payload = api.delete(f"/nodes/{node['id']}")
    return status, payload


def reset_previous(api: Api, name: str, report: Report, label: str) -> bool:
    """Delete a node a previous run left behind, so the same name can be used again."""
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
    deadline = time.monotonic() + 120
    while time.monotonic() < deadline:
        gone, problem = find_node(api, name)
        if not problem and gone is None:
            return True
        time.sleep(POLL_SECONDS)
    report.fail(f"{label}.reset", f"leftover node '{name}' is still listed after the delete")
    return False


def wait_for_job(api: Api, job_id: str, deadline: float):
    """Poll one job until it is terminal; returns the job or the last payload."""
    last = None
    while time.monotonic() < deadline:
        status, job = api.get(f"/jobs/{job_id}")
        if status == 200 and isinstance(job, dict):
            last = job
            if job.get("status") in ("succeeded", "failed", "partial", "cancelled"):
                return job
        time.sleep(POLL_SECONDS)
    return last


def job_failure(api: Api, job: dict) -> str:
    """The last few log lines of a job, for the sentence that says why it failed."""
    status, payload = api.get(f"/jobs/{job['id']}/logs?limit=100")
    if status != 200 or not isinstance(payload, dict):
        return short(job)
    lines = []
    for row in payload.get("items") or []:
        if isinstance(row, dict):
            lines.append(str(row.get("message") or row))
        else:
            lines.append(str(row))
    return " | ".join(lines[-TAIL_LINES:]) or short(job)


def wait_for_node(api: Api, node_id: str, deadline: float):
    """Poll one node until its status is online; returns the node or the last payload."""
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
    for row in payload:
        if row.get("node_id") == node_id:
            return row, None
    return None, None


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
        status, payload = sandbox_status(api, sandbox_id)
        if status in wanted:
            return status, payload
        if status in (None, "failed"):
            return status, payload
        last = status
        time.sleep(POLL_SECONDS)
    return last, None


def peers_source(args):
    """Return ``(description, text)`` for the hub's peer list, or ``(None, why)``."""
    if args.peers_command:
        try:
            finished = subprocess.run(
                args.peers_command,
                shell=True,
                capture_output=True,
                text=True,
                timeout=60,
                check=False,
            )
        except subprocess.TimeoutExpired:
            return None, "the peer command timed out"
        if finished.returncode != 0:
            return None, f"the peer command exited {finished.returncode}: {tail(finished.stderr, 4)}"
        return args.peers_command, finished.stdout
    candidates = []
    if args.peers_file:
        candidates.append(pathlib.Path(args.peers_file))
    else:
        overlay = os.environ.get("NESTBOX_OVERLAY_DIR")
        if overlay:
            candidates.append(pathlib.Path(overlay) / "peers.conf")
        candidates += [pathlib.Path("/overlay/peers.conf"), pathlib.Path(HOST_PEERS)]
    for path in candidates:
        try:
            return str(path), path.read_text()
        except PermissionError:
            continue
        except OSError:
            continue
    return None, "no peer list found; pass --peers-file or --peers-command"


def peer_has(text: str, name: str) -> bool:
    return re.search(rf"^# {re.escape(name)}$", text, re.MULTILINE) is not None


def check_operator_matrix(args, site_id: str, report: Report):
    """ADR 0064: an operator may read and manage a node, but not deploy one or set its lock."""
    if not args.operator_token:
        report.skip("operator", "no --operator-token given; the NodeManage/EnvironmentManage split is not graded")
        return
    operator = Api(args.base, args.operator_token, args.environment, timeout=30)
    status, me = operator.get("/auth/me")
    if status != 200 or not isinstance(me, dict):
        report.fail("operator.me", f"GET /auth/me answered {status}: {error_message(me)}")
        return
    if me.get("role") != "operator":
        report.skip("operator", f"the operator token has role '{me.get('role')}', not 'operator'")
        return
    report.ok("operator.me", "the operator token is an operator")

    status, payload = operator.get("/nodes")
    if status == 200:
        report.ok("operator.nodes", "GET /nodes answers an operator")
    else:
        report.fail("operator.nodes", f"GET /nodes answered {status}: {error_message(payload)}")

    status, _ = operator.get("/nodes/tunnels")
    if status == 200:
        report.ok("operator.tunnels", "GET /nodes/tunnels answers an operator")
    else:
        report.fail("operator.tunnels", f"GET /nodes/tunnels answered {status}")

    missing = str(uuid.uuid4())
    manage = [
        ("probe", "POST", f"/nodes/{missing}/probe", None),
        ("display", "PUT", f"/nodes/{missing}/display", {"display_name": "x"}),
        ("drain", "POST", f"/nodes/{missing}/drain", {"stop_only": True}),
        ("delete", "DELETE", f"/nodes/{missing}", None),
    ]
    for name, method, path, body in manage:
        status, payload = operator.call(method, path, body, timeout=30)
        if status == 403:
            report.fail(f"operator.{name}", f"{method} {path} refused the operator with 403; ADR 0064 keeps this at NodeManage")
        elif status == 404 or (status == 422 and name != "delete"):
            report.ok(f"operator.{name}", f"{method} {path} reached the node layer ({status})")
        else:
            report.fail(f"operator.{name}", f"{method} {path} answered {status}: {error_message(payload)}")

    # The deploy routes need EnvironmentManage. An empty body is enough: the permission check
    # runs before the body is read, so this cannot create a job even if it were allowed.
    admin_only = [
        ("quick", "POST", "/nodes/quick", {}),
        (
            "connect",
            "POST",
            "/nodes/connect",
            {
                "node_name": "nbt-permission-check",
                "site_id": site_id,
                "host": "",
                "ssh_user": "root",
                "password": "not-a-real-password",
            },
        ),
        ("egress-lock", "PUT", f"/nodes/{missing}/egress-lock", {"lock": "strict"}),
    ]
    for name, method, path, body in admin_only:
        status, payload = operator.call(method, path, body, timeout=30)
        if status == 403:
            report.ok(f"operator.{name}", f"{method} {path} is refused to an operator")
        else:
            report.fail(f"operator.{name}", f"{method} {path} answered {status}, expected 403 for an operator")


def run_one(args, api: Api, site_id: str, source: str, host: str, report: Report) -> bool:
    """One add-use-remove cycle for one source. Returns True when every step held."""
    label = f"{source}"
    node_name = args.node_name_script if source == "script" else args.node_name_connect
    sandbox_name = "nbt-a12-" + ("scr" if source == "script" else "con") + "-" + uuid.uuid4().hex[:4]
    sandbox_id = None
    node = None
    try:
        report.ok(f"{label}.start", f"target {args.ssh_user}@{host}, node {node_name}, sandbox {sandbox_name}")

        if not reset_previous(api, node_name, report, label):
            return False
        report.ok(f"{label}.reset-node", f"no node named {node_name} is left behind")

        if args.reset:
            if not reset_machine(args, host, report, label):
                return False
            report.ok(f"{label}.reset-machine", "the test machine is back to the state before a join")
        else:
            report.skip(f"{label}.reset-machine", "--no-reset: the machine keeps whatever an earlier run installed")

        body = {"site_id": site_id, "name": node_name, "wait_minutes": max(1, args.timeout // 60)}
        if source == "script":
            body["source"] = {"kind": "script"}
        else:
            body["source"] = {
                "kind": "connect",
                "address": host,
                "ssh_port": args.ssh_port,
                "ssh_user": args.ssh_user,
                "egress_lock": args.egress_lock,
            }
            if args.ssh_key:
                key = pathlib.Path(os.path.expanduser(args.ssh_key))
                try:
                    body["source"]["ssh_private_key"] = key.read_text()
                except OSError as error:
                    report.fail(f"{label}.quick", f"cannot read the SSH key {key}: {error}")
                    return False
            elif args.ssh_password:
                body["source"]["ssh_password"] = args.ssh_password
            else:
                report.fail(f"{label}.quick", "connect needs --ssh-key or --ssh-password")
                return False
        status, answer = api.post("/nodes/quick", body, timeout=60)
        if status not in (200, 202) or not isinstance(answer, dict) or not answer.get("job_id"):
            report.fail(f"{label}.quick", f"POST /nodes/quick answered {status}: {error_message(answer)}")
            return False
        job_id = answer["job_id"]
        report.ok(f"{label}.quick", f"job {job_id} created for source {source}")

        if source == "script":
            join_command = answer.get("join_command")
            if not join_command:
                report.fail(f"{label}.join", "the script source returned no join command")
                return False
            report.ok(f"{label}.join-command", "the one-line join command is present (not printed: it carries the token)")
            code, output = run_ssh(args, host, join_command, timeout=max(600, args.timeout))
            if code != 0:
                report.fail(f"{label}.join", f"the join command exited {code}: {tail(output)}")
                return False
            report.ok(f"{label}.join", "the one-line join command finished on the machine")
        else:
            report.ok(f"{label}.join", "the control plane installs the machine over SSH")

        deadline = time.monotonic() + args.timeout
        job = wait_for_job(api, job_id, deadline)
        if not isinstance(job, dict):
            report.fail(f"{label}.job", "the job could not be read before the timeout")
            return False
        if job.get("status") != "succeeded":
            report.fail(f"{label}.job", f"job ended {job.get('status')}: {job_failure(api, job)}")
            return False
        report.ok(f"{label}.job", "the quick-deploy job succeeded")

        node, problem = find_node(api, node_name)
        if problem:
            report.fail(f"{label}.node", problem)
            return False
        if not node:
            report.fail(f"{label}.node", f"the job succeeded but node '{node_name}' is not listed")
            return False
        node_id = node["id"]
        if node.get("status") != "online":
            online = wait_for_node(api, node_id, time.monotonic() + 180)
            if not isinstance(online, dict) or online.get("status") != "online":
                report.fail(f"{label}.online", f"node status is '{node.get('status')}', not 'online'")
                return False
            node = online
        report.ok(f"{label}.online", f"node {node_name} is online")

        tunnel, problem = wait_for_tunnel(api, node_id, time.monotonic() + 180)
        if problem:
            report.fail(f"{label}.tunnel", problem)
            return False
        if not tunnel:
            report.fail(f"{label}.tunnel", "the hub reports no tunnel for the new node")
            return False
        if tunnel.get("state") != "up":
            report.fail(f"{label}.tunnel", f"tunnel state is '{tunnel.get('state')}', not 'up'")
            return False
        report.ok(f"{label}.tunnel", f"tunnel is up (handshake {tunnel.get('handshake_age_seconds')} s ago)")

        status, summary = api.get(f"/nodes/{node_id}/summary")
        expected_lock = args.egress_lock if source == "connect" else "strict"
        tunnel_part = summary.get("tunnel") if isinstance(summary, dict) else None
        actual_lock = (tunnel_part or {}).get("egress_lock")
        if status != 200 or actual_lock != expected_lock:
            report.fail(f"{label}.lock", f"egress lock is '{actual_lock}', expected '{expected_lock}'")
            return False
        report.ok(f"{label}.lock", f"the node runs under the {actual_lock} egress lock")

        status, probe = api.post(f"/nodes/{node_id}/probe", timeout=300)
        if status != 200 or not isinstance(probe, dict):
            report.fail(f"{label}.probe", f"POST /nodes/{node_id}/probe answered {status}: {error_message(probe)}")
            return False
        if probe.get("node_status") != "online" or not probe.get("cpu_cores"):
            report.fail(f"{label}.probe", f"the probe did not measure an online node: {short(probe)}")
            return False
        report.ok(f"{label}.probe", f"the probe measured {probe.get('cpu_cores')} cores and {probe.get('hostname')}")

        peers_name, peers_text = peers_source(args)
        if peers_name:
            if peer_has(peers_text, node_name):
                report.ok(f"{label}.peer-added", f"{node_name} is in the hub's peer list")
            else:
                report.fail(f"{label}.peer-added", f"{node_name} is missing from the hub's peer list")
                return False
        else:
            report.skip(f"{label}.peer-added", peers_text)

        status, sandbox = api.post(
            "/sandboxes",
            {
                "name": sandbox_name,
                "pack_key": SANDBOX_PACK,
                "node": node_name,
                "memory_limit": "1Gi",
                "cpu_limit": 1.0,
                "pids_limit": 256,
            },
            timeout=1800,
        )
        if status != 201 or not isinstance(sandbox, dict) or not sandbox.get("id"):
            report.fail(f"{label}.sandbox-create", f"POST /sandboxes answered {status}: {error_message(sandbox)}")
            return False
        sandbox_id = sandbox["id"]
        report.ok(f"{label}.sandbox-create", f"sandbox {sandbox_name} was created on {node_name}")

        state, sandbox = wait_for_sandbox(api, sandbox_id, {"running"}, time.monotonic() + 600)
        if state != "running":
            report.fail(f"{label}.sandbox-running", f"sandbox status is '{state}', not 'running'")
            return False
        if sandbox.get("node_id") != node_id:
            report.fail(f"{label}.sandbox-node", f"sandbox reports node {sandbox.get('node_id')}, expected {node_id}")
            return False
        report.ok(f"{label}.sandbox-node", f"sandbox runs on {node_name}")

        marker = "nbt-acceptance-" + uuid.uuid4().hex[:8]
        status, result = api.post(
            f"/sandboxes/{sandbox_id}/exec",
            {"command": ["bash", "-lc", f"echo {marker} && test -f /etc/os-release && echo os-ok"], "timeout_seconds": 60},
            timeout=120,
        )
        if status != 200 or not isinstance(result, dict):
            report.fail(f"{label}.exec", f"POST /sandboxes/{sandbox_id}/exec answered {status}: {error_message(result)}")
            return False
        output = result.get("output") or ""
        if result.get("exit_code") != 0 or marker not in output:
            report.fail(f"{label}.exec", f"exec exited {result.get('exit_code')} with output {short(output)}")
            return False
        report.ok(f"{label}.exec", f"the command ran inside the sandbox (exit 0, marker seen)")

        status, payload = api.post(f"/sandboxes/{sandbox_id}/actions", {"action": "stop"}, timeout=300)
        if status not in (200, 202):
            report.fail(f"{label}.stop", f"stop answered {status}: {error_message(payload)}")
            return False
        state, _ = wait_for_sandbox(api, sandbox_id, {"stopped"}, time.monotonic() + 300)
        if state != "stopped":
            report.fail(f"{label}.stop", f"sandbox status is '{state}', not 'stopped'")
            return False
        report.ok(f"{label}.stop", "the sandbox stopped")

        status, payload = api.delete(f"/sandboxes/{sandbox_id}", timeout=900)
        if status not in (200, 204):
            report.fail(f"{label}.sandbox-delete", f"DELETE /sandboxes/{sandbox_id} answered {status}: {error_message(payload)}")
            return False
        gone, _ = wait_for_sandbox(api, sandbox_id, {"deleted"}, time.monotonic() + 300)
        if gone not in ("deleted", None):
            report.fail(f"{label}.sandbox-delete", f"sandbox status is '{gone}' after the delete")
            return False
        report.ok(f"{label}.sandbox-delete", "the sandbox is deleted")
        sandbox_id = None

        status, payload = api.delete(f"/nodes/{node_id}", timeout=300)
        if status not in (200, 204):
            report.fail(f"{label}.node-delete", f"DELETE /nodes/{node_id} answered {status}: {error_message(payload)}")
            return False
        deadline_gone = time.monotonic() + 180
        while time.monotonic() < deadline_gone:
            status, _ = api.get(f"/nodes/{node_id}")
            if status == 404:
                break
            time.sleep(POLL_SECONDS)
        if status != 404:
            report.fail(f"{label}.node-delete", "the node is still readable after the delete")
            return False
        report.ok(f"{label}.node-delete", f"node {node_name} is gone")

        if peers_name:
            after_name, after_text = peers_source(args)
            if not after_name:
                report.skip(f"{label}.peer-removed", after_text)
            elif peer_has(after_text, node_name):
                report.fail(f"{label}.peer-removed", f"{node_name} is still in the hub's peer list")
                return False
            else:
                report.ok(f"{label}.peer-removed", f"{node_name} left the hub's peer list")
        else:
            report.skip(f"{label}.peer-removed", "no peer list found; the removal cannot be read from here")
        node = None
        return True
    finally:
        if not args.keep:
            if sandbox_id:
                api.delete(f"/sandboxes/{sandbox_id}", timeout=900)
            if node:
                api.delete(f"/nodes/{node['id']}", timeout=300)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", default=os.environ.get("NESTBOX_BASE", DEFAULT_BASE))
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN"))
    parser.add_argument("--token-file", help="read the token from this file instead of --token")
    parser.add_argument("--environment", default=os.environ.get("NESTBOX_ENVIRONMENT"))
    parser.add_argument("--operator-token", default=os.environ.get("NESTBOX_OPERATOR_TOKEN"))
    parser.add_argument("--site", help="site id or name; default: the first site of the data center")
    parser.add_argument("--source", choices=["script", "connect", "both", "none"], default="both",
                        help="which way to add a node; 'none' grades only the rights and the site")
    parser.add_argument("--script-host", default="192.168.55.205")
    parser.add_argument("--connect-host", default="192.168.55.156")
    parser.add_argument("--node-name-script", default="nbt-a12-script")
    parser.add_argument("--node-name-connect", default="nbt-a12-connect")
    parser.add_argument("--ssh-user", default="ubuntu")
    parser.add_argument("--ssh-port", type=int, default=22)
    parser.add_argument("--ssh-key", default="~/.ssh/core")
    parser.add_argument("--ssh-password", help="only for the connect source; prefer --ssh-key")
    parser.add_argument("--egress-lock", choices=["strict", "exit_local"], default="strict")
    parser.add_argument("--peers-file")
    parser.add_argument("--peers-command")
    parser.add_argument("--timeout", type=int, default=1800, help="seconds per source, including the install")
    parser.add_argument("--reset", dest="reset", action="store_true", default=True)
    parser.add_argument("--no-reset", dest="reset", action="store_false")
    parser.add_argument("--keep", action="store_true", help="do not delete the sandbox or node after a failed step")
    parser.add_argument("--quiet", action="store_true")
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args()

    if not args.token and args.token_file:
        try:
            args.token = pathlib.Path(args.token_file).read_text().strip()
        except OSError as error:
            print(f"cannot read --token-file: {error}", file=sys.stderr)
            return 2
    if not args.token:
        print("give the admin token with --token or --token-file (or NESTBOX_TOKEN)", file=sys.stderr)
        return 2
    if not args.node_name_script.startswith(NODE_PREFIX) or not args.node_name_connect.startswith(NODE_PREFIX):
        print(f"both node names must start with {NODE_PREFIX}", file=sys.stderr)
        return 2

    api = Api(args.base, args.token, args.environment)
    report = Report(args.quiet)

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
    site = None
    if args.site:
        site = next((row for row in sites if row.get("id") == args.site or row.get("name") == args.site), None)
        if not site:
            print(f"FAIL site: no site called '{args.site}'", file=sys.stderr)
            return 1
    else:
        site = sites[0]
    site_id = site.get("id")
    report.ok("site", f"using {site.get('name')} ({site_id})")

    check_operator_matrix(args, site_id, report)

    ok = True
    if args.source in ("script", "both"):
        ok = run_one(args, api, site_id, "script", args.script_host, report) and ok
    if args.source in ("connect", "both"):
        ok = run_one(args, api, site_id, "connect", args.connect_host, report) and ok

    print(
        f"\n{report.passed} passed, {report.failed} failed, {report.skipped} skipped, {report.warned} warned",
        file=sys.stderr if report.failed else sys.stdout,
    )
    return 0 if ok and report.failed == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
