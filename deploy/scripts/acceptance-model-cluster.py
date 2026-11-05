#!/usr/bin/env python3
"""Acceptance: does a model cluster actually route? (package M4)

    python3 deploy/scripts/acceptance-model-cluster.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --docker 'ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker'

The question is the data path, not the screens. A cluster is two members of one
model behind one endpoint, `http://<box>:18099/c/<cluster_id>` (contract C7); the
accounting proxy asks the control API which members exist and which are healthy,
picks one by the strategy and forwards the request to that member's provider
endpoint. This script proves exactly that, with upstreams it owns:

1. It starts two stub HTTP upstreams **inside the accounting proxy container**,
   on its loopback, so the proxy can reach them without any image, package or
   published port. Each stub answers `/v1/chat/completions` with its own name.
2. A member of a cluster is a `model_installs` row whose provider profile points
   at that endpoint, and an install can only be created by installing a model on
   a node. The script therefore plants two throw-away nodes, two installs of an
   existing model and their two provider profiles (status `reachable`) with SQL,
   and records their ids so it can delete them again. Everything it plants is
   named `acc-<tag>` where `<tag>` is six random hex characters.
3. It creates the cluster **through the API** (`POST /model-clusters`, strategy
   `round_robin`, the two installs as members) and reads it back: two members,
   two healthy, the endpoint ending in `/c/<id>`. The create body carries
   `"source": "acceptance"`; the cluster is named `acc-<tag>`, which is how the
   console shows it while the run lasts.
4. Ten requests go through `/c/<id>/v1/chat/completions`. Every one must answer
   200, and both members must have answered.
5. One stub is stopped. The next requests must still answer 200, served by the
   member that is left: the proxy retries once when a member refuses the
   connection (it marks it down for 30 s).
6. The cluster is removed through the API and every planted row and process is
   deleted. Cleanup also runs when a check failed.

Every check prints ``ok <name>: <message>``, ``WARN <name>: <message>`` or
``FAIL <name>: <message>`` and the exit code is 1 when at least one failed.
Standard library only; the API token is never printed, and the accounting proxy's
own token never leaves its container.

A FAIL of ``06-ten-requests`` or ``07-failover`` is the finding this package was
sent to look for: it means the data path does not route, and no console text may
claim that it does.
"""
from __future__ import annotations

import argparse
import json
import secrets
import shlex
import subprocess
import sys
import time
import uuid
import urllib.error
import urllib.request

DEFAULT_BASE = "http://192.168.55.50:8080"
# The services on the appliance (see deploy/docker-compose.yml).
PROXY_CONTAINER = "nestbox-accounting-proxy-1"
POSTGRES_CONTAINER = "nestbox-postgres-1"
DB_USER = "nestbox"
DB_NAME = "nestbox"
# The proxy's own port inside the container; the host publishes 18099.
PROXY_PORT_ENV = "NESTBOX_ACCOUNTING_PROXY_PORT"
PROXY_PORT_DEFAULT = "8099"

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = ""
DOCKER = "docker"
FAILURES: list[str] = []
WARNINGS: list[str] = []
PASSED: list[str] = []

# What the run planted, so cleanup can remove it whatever happened.
RUN: dict[str, object] = {
    "tag": "",
    "cluster_id": "",
    "nodes": [],
    "installs": [],
    "profiles": [],
    "ports": [],
}


# ---------------------------------------------------------------------------
# Plumbing (copied from acceptance-control-center.py so the two scripts read
# the same)
# ---------------------------------------------------------------------------


def raw(path: str, method: str = "GET", body: object | None = None, timeout: int = 60) -> tuple[int, bytes]:
    """One HTTP call, with the bearer token; a failure status is an answer, not an exception."""
    headers = {"accept": "application/json"}
    data = None
    if body is not None:
        data = json.dumps(body).encode()
        headers["content-type"] = "application/json"
    if TOKEN:
        headers["authorization"] = f"Bearer {TOKEN}"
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
    return text[:200]


def docker(arguments: list[str], stdin: str | None = None, timeout: int = 120) -> subprocess.CompletedProcess:
    """Run one Docker CLI call, however --docker says the CLI is reached."""
    command = shlex.split(DOCKER) + arguments
    try:
        return subprocess.run(command, input=stdin, capture_output=True, text=True, timeout=timeout)
    except FileNotFoundError:
        raise AssertionError(f"no Docker CLI here; pass --docker, for example --docker '{DOCKER}'")
    except subprocess.TimeoutExpired:
        raise AssertionError(f"docker {arguments[0]} timed out after {timeout}s")


def docker_ok(arguments: list[str], stdin: str | None = None, timeout: int = 120) -> str:
    """Run a Docker call that must succeed and return its stdout."""
    done = docker(arguments, stdin=stdin, timeout=timeout)
    if done.returncode != 0:
        detail = (done.stderr or done.stdout or "").strip().splitlines()
        raise AssertionError(f"docker {arguments[0]} exited {done.returncode}: {detail[-1] if detail else 'no output'}")
    return done.stdout


def psql(sql: str) -> str:
    """Run SQL as the database owner (inside the postgres container) and return the rows."""
    arguments = [
        "exec", "-i", POSTGRES_CONTAINER, "psql",
        "-U", DB_USER, "-d", DB_NAME, "-A", "-t", "-q", "-v", "ON_ERROR_STOP=1",
    ]
    return docker_ok(arguments, stdin=sql, timeout=180).strip()


def proxy_python(program: str, timeout: int = 180) -> str:
    """Run a standard-library Python program inside the proxy container.

    The program travels on stdin, so neither a shell nor an ssh hop has to quote
    it and no argument of it can end up in a process list.
    """
    return docker_ok(["exec", "-i", PROXY_CONTAINER, "python3", "-"], stdin=program, timeout=timeout)


def proxy_port() -> str:
    """The port the proxy listens on inside its container."""
    program = (
        "import os\n"
        f"print(os.environ.get({PROXY_PORT_ENV!r}, {PROXY_PORT_DEFAULT!r}))\n"
    )
    return proxy_python(program, timeout=60).strip() or PROXY_PORT_DEFAULT


def free_loopback_port() -> int:
    """A port that is free on the proxy's loopback right now."""
    program = (
        "import socket\n"
        "s = socket.socket()\n"
        "s.bind(('127.0.0.1', 0))\n"
        "print(s.getsockname()[1])\n"
        "s.close()\n"
    )
    answer = proxy_python(program, timeout=60).strip()
    assert answer.isdigit(), f"could not reserve a port in {PROXY_CONTAINER}: {short(answer)}"
    return int(answer)


def run(name: str, function) -> None:
    """Run one check; it returns a message, raises AssertionError for FAIL or Warning for WARN."""
    try:
        message = function()
    except Warning as warning:
        WARNINGS.append(name)
        print(f"WARN {name}: {warning}")
    except AssertionError as failure:
        FAILURES.append(name)
        print(f"FAIL {name}: {failure}")
    except Exception as failure:  # noqa: BLE001 - one broken check must not stop the run
        FAILURES.append(name)
        print(f"FAIL {name}: exception {type(failure).__name__}: {failure}"[:300])
    else:
        PASSED.append(name)
        print(f"ok {name}: {message}")


def expect(status: int, good: set[int], payload: object, what: str) -> None:
    """Fail unless the status is one of `good`."""
    assert status in good, f"{what}: HTTP {status}: {short(payload)}"


# ---------------------------------------------------------------------------
# The stub upstream
# ---------------------------------------------------------------------------

STUB = r"""
import json
import os
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, HTTPServer

port = int(sys.argv[1])
marker = sys.argv[2]


class Stub(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.0"

    def _answer(self):
        length = int(self.headers.get("content-length") or 0)
        if length:
            self.rfile.read(length)
        if self.path.split("?")[0].endswith("/__stop"):
            self.send_response(200)
            self.send_header("content-length", "0")
            self.end_headers()
            self.wfile.flush()
            def bye():
                time.sleep(0.1)
                os._exit(0)
            threading.Thread(target=bye, daemon=True).start()
            return
        body = json.dumps({"served_by": marker, "object": "chat.completion"}).encode()
        self.send_response(200)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    do_GET = _answer
    do_POST = _answer

    def log_message(self, *_):
        pass


HTTPServer(("127.0.0.1", port), Stub).serve_forever()
"""


def stub_file(marker: str) -> str:
    """Where the stub program for one marker lives inside the proxy container.

    The program has line breaks, and an ssh hop joins every argument it gets
    into one remote shell line, so the program cannot travel as an argument: the
    remote shell would read it. It arrives on stdin instead (`tee` writes stdin
    to the file) and the detached start passes only the path.
    """
    return f"/tmp/acc-stub-{marker}.py"


def start_stub(port: int, marker: str) -> None:
    """Start one stub upstream on the proxy's loopback and wait until it answers."""
    path = stub_file(marker)
    docker_ok(["exec", "-i", PROXY_CONTAINER, "tee", path], stdin=STUB, timeout=60)
    docker_ok(["exec", "-d", PROXY_CONTAINER, "python3", "-u", path, str(port), marker], timeout=60)
    probe = (
        "import urllib.request\n"
        f"print(urllib.request.urlopen('http://127.0.0.1:{port}/healthz', timeout=2).status)\n"
    )
    for _ in range(40):
        try:
            if proxy_python(probe, timeout=30).strip() == "200":
                return
        except AssertionError:
            pass
        time.sleep(0.25)
    raise AssertionError(f"the stub on 127.0.0.1:{port} inside {PROXY_CONTAINER} never answered")


def stub_down(port: int) -> bool:
    """True when the stub on that port no longer answers."""
    probe = (
        "import urllib.request\n"
        "try:\n"
        f"    urllib.request.urlopen('http://127.0.0.1:{port}/healthz', timeout=2)\n"
        "    print('up')\n"
        "except OSError:\n"
        "    print('down')\n"
    )
    try:
        return proxy_python(probe, timeout=30).strip() == "down"
    except AssertionError:
        return False


def stop_stub(port: int, marker: str) -> None:
    """Stop one stub: ask it to exit, then kill whatever still carries the marker."""
    try:
        proxy_python(
            "import urllib.request\n"
            f"urllib.request.urlopen('http://127.0.0.1:{port}/__stop', timeout=2)\n",
            timeout=30,
        )
    except AssertionError:
        pass
    program = (
        "import os, signal\n"
        f"marker = {marker!r}\n"
        "me = str(os.getpid())\n"
        "for pid in os.listdir('/proc'):\n"
        "    if not pid.isdigit() or pid == me:\n"
        "        continue\n"
        "    try:\n"
        "        cmdline = open('/proc/' + pid + '/cmdline', 'rb').read().decode('utf-8', 'replace')\n"
        "    except OSError:\n"
        "        continue\n"
        "    if marker in cmdline:\n"
        "        try:\n"
        "            os.kill(int(pid), signal.SIGTERM)\n"
        "        except OSError:\n"
        "            pass\n"
    )
    try:
        proxy_python(program, timeout=30)
    except AssertionError:
        pass


def stub_file_gone(marker: str) -> bool:
    """True when the stub program written for that marker is no longer there."""
    program = (
        "import os\n"
        f"print('gone' if not os.path.exists({stub_file(marker)!r}) else 'there')\n"
    )
    try:
        return proxy_python(program, timeout=30).strip() == "gone"
    except AssertionError:
        return False


def remove_stub_file(marker: str) -> None:
    """Delete the stub program written for one marker (best effort)."""
    try:
        docker_ok(["exec", PROXY_CONTAINER, "rm", "-f", stub_file(marker)], timeout=30)
    except AssertionError:
        pass


# ---------------------------------------------------------------------------
# Checks
# ---------------------------------------------------------------------------


def check_environment() -> str:
    """Check 0: which data center the token acts in (the API proves it, not the script)."""
    status, payload = api("/auth/me")
    expect(status, {200}, payload, "auth/me")
    acting = str(payload.get("environment_id") or "")
    assert acting.lower() == ENVIRONMENT.lower(), f"the token acts in {acting or 'unknown'}, wanted {ENVIRONMENT}"
    return f"the token acts in {acting}"


def check_proxy_build() -> str:
    """Check 1: the running proxy image actually contains the cluster route."""
    program = (
        "source = open('/app/server.py', encoding='utf-8').read()\n"
        "print('ok' if 'def handle_cluster' in source and '/api/v1/internal/accounting/clusters/' in source else 'missing')\n"
    )
    answer = proxy_python(program, timeout=60).strip()
    assert answer == "ok", f"{PROXY_CONTAINER} runs a proxy without the cluster route ({answer})"
    return "the proxy image has /c/<cluster_id> and the cluster view call"


def check_schema() -> str:
    """Check 2: the cluster tables and the cross-tenant lookup exist in the database."""
    rows = psql(
        "SELECT to_regclass('public.model_clusters') IS NOT NULL, "
        "to_regclass('public.model_cluster_members') IS NOT NULL, "
        "EXISTS (SELECT 1 FROM pg_proc WHERE proname = 'nb_cluster_environment');\n"
    )
    parts = rows.replace("\n", "|").split("|")
    assert len(parts) >= 3, f"unexpected answer: {short(rows)}"
    tables, members, lookup = parts[0], parts[1], parts[2]
    assert tables == "t" and members == "t", "the model_clusters or model_cluster_members table is missing"
    note = "with nb_cluster_environment" if lookup == "t" else "without nb_cluster_environment (media bridge fallback)"
    return f"both cluster tables exist {note}"


def check_stubs() -> str:
    """Check 3: two stub upstreams answer on the proxy's loopback."""
    tag = str(RUN["tag"])
    ports = [free_loopback_port(), free_loopback_port()]
    while ports[0] == ports[1]:
        ports[1] = free_loopback_port()
    RUN["ports"] = ports
    for port, letter in zip(ports, "ab"):
        start_stub(port, f"acc-{tag}-{letter}")
    return f"two stubs answer inside {PROXY_CONTAINER} on ports {ports[0]} and {ports[1]}"


def plant_members() -> str:
    """Check 4: two throw-away nodes, installs and provider profiles point at the stubs."""
    tag = str(RUN["tag"])
    ports = [int(port) for port in RUN["ports"]]
    assert len(ports) == 2, "the stubs did not start, so there is nothing to point at"
    model = psql(
        "SELECT key FROM models "
        f"WHERE environment_id IS NULL OR environment_id = '{ENVIRONMENT}' "
        "ORDER BY environment_id IS NULL, key LIMIT 1;\n"
    )
    assert model, "the catalogue holds no model, so a cluster cannot be made of installs"
    rows: list[str] = ["BEGIN;"]
    nodes, installs, profiles = [], [], []
    for letter, port in zip("ab", ports):
        node_id, install_id, profile_id = str(uuid.uuid4()), str(uuid.uuid4()), str(uuid.uuid4())
        nodes.append(node_id)
        installs.append(install_id)
        profiles.append(profile_id)
        rows.append(
            "INSERT INTO nodes (id, name, display_name, kind, environment_id) VALUES "
            f"('{node_id}', 'acc-{tag}-{letter}', 'acceptance stub {letter}', 'local', '{ENVIRONMENT}');"
        )
        rows.append(
            "INSERT INTO model_installs (id, environment_id, model_key, node_id, state, installed_version) VALUES "
            f"('{install_id}', '{ENVIRONMENT}', '{model}', '{node_id}', 'installed', 'acceptance');"
        )
        rows.append(
            "INSERT INTO provider_profiles (id, environment_id, name, kind, endpoint, model, status, node_id, model_install_id) VALUES "
            f"('{profile_id}', '{ENVIRONMENT}', 'acc-{tag}-{letter}', 'openai_compatible', "
            f"'http://127.0.0.1:{port}', '{model}', 'reachable', '{node_id}', '{install_id}');"
        )
        rows.append(f"UPDATE model_installs SET provider_profile_id = '{profile_id}' WHERE id = '{install_id}';")
    rows.append("COMMIT;")
    psql("\n".join(rows) + "\n")
    RUN["nodes"], RUN["installs"], RUN["profiles"], RUN["model"] = nodes, installs, profiles, model
    return f"two members of {model} on acc-{tag}-a and acc-{tag}-b, both reachable"


def check_create() -> str:
    """Check 5: the API creates the cluster and reports two healthy members."""
    tag = str(RUN["tag"])
    installs = list(RUN["installs"])
    model = str(RUN["model"])
    name = f"acc-{tag}"
    status, payload = api(
        "/model-clusters",
        "POST",
        {
            "name": name,
            "model_key": model,
            "strategy": "round_robin",
            "install_ids": installs,
            # The console's tasks list reads this on job params; a cluster has no
            # params field, so here it only labels the intent.
            "source": "acceptance",
        },
    )
    expect(status, {201}, payload, "create cluster")
    assert isinstance(payload, dict) and payload.get("id"), f"no id in {short(payload)}"
    RUN["cluster_id"] = str(payload["id"])
    status, payload = api(f"/model-clusters/{RUN['cluster_id']}")
    expect(status, {200}, payload, "read back the cluster")
    assert payload.get("strategy") == "round_robin", f"strategy is {payload.get('strategy')}"
    members = payload.get("members") or []
    RUN["order"] = [str(member.get("install_id")) for member in members]
    assert len(members) == 2, f"{len(members)} member(s), wanted 2"
    assert payload.get("healthy_members") == 2, f"{payload.get('healthy_members')} healthy member(s), wanted 2"
    endpoint = str(payload.get("endpoint") or "")
    assert endpoint.endswith(f"/c/{RUN['cluster_id']}"), f"endpoint {endpoint} does not end in /c/<id>"
    return f"{name} has 2 healthy members and the endpoint {short(endpoint)}"


def send(count: int) -> list[dict]:
    """Send `count` requests through the proxy's cluster path from inside the container."""
    cluster_id = str(RUN["cluster_id"])
    model = str(RUN["model"])
    port = proxy_port()
    url = f"http://127.0.0.1:{port}/c/{cluster_id}/v1/chat/completions"
    program = (
        "import json, urllib.error, urllib.request\n"
        f"url = {url!r}\n"
        f"model = {model!r}\n"
        f"count = {count!r}\n"
        "for index in range(count):\n"
        "    body = json.dumps({'model': model, 'messages': [{'role': 'user', 'content': 'acceptance ping'}]}).encode()\n"
        "    request = urllib.request.Request(url, data=body, method='POST',\n"
        "        headers={'content-type': 'application/json', 'authorization': 'Bearer acceptance'})\n"
        "    try:\n"
        "        with urllib.request.urlopen(request, timeout=40) as answer:\n"
        "            payload = json.loads(answer.read() or b'{}')\n"
        "            print(json.dumps({'index': index, 'status': answer.status,\n"
        "                'member': answer.headers.get('x-nestbox-cluster-member'),\n"
        "                'served_by': payload.get('served_by')}))\n"
        "    except urllib.error.HTTPError as error:\n"
        "        body = error.read() or b''\n"
        "        code = None\n"
        "        try:\n"
        "            code = (json.loads(body).get('error') or {}).get('code')\n"
        "        except (ValueError, AttributeError):\n"
        "            pass\n"
        "        print(json.dumps({'index': index, 'status': error.code, 'member': None,\n"
        "            'served_by': None, 'error': code or body[:200].decode('utf-8', 'replace')}))\n"
        "    except OSError as error:\n"
        "        print(json.dumps({'index': index, 'status': 0, 'member': None, 'error': str(error)}))\n"
    )
    output = proxy_python(program, timeout=400)
    answers = []
    for line in output.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            answers.append(json.loads(line))
        except json.JSONDecodeError:
            raise AssertionError(f"unreadable answer from the proxy: {short(line)}")
    return answers


def check_ten_requests() -> str:
    """Check 6: ten requests all answer, and both members answer."""
    installs = list(RUN["installs"])
    answers = send(10)
    bad = [a for a in answers if a.get("status") != 200]
    assert not bad, f"{len(bad)} of 10 answered {short(bad[0])}"
    members = {str(a.get("member")) for a in answers}
    assert members == set(installs), f"answers came from {short(sorted(members))}, wanted both members"
    served = {str(a.get("served_by")) for a in answers}
    assert served == {f"acc-{RUN['tag']}-a", f"acc-{RUN['tag']}-b"}, f"the stubs served {short(sorted(served))}"
    counts = {install: sum(1 for a in answers if str(a.get("member")) == install) for install in installs}
    return f"10/10 answered 200; per member {short(counts)}, both stubs served"


def check_failover() -> str:
    """Check 7: with one member down the next requests still answer, from the survivor."""
    installs = list(RUN["installs"])
    ports = [int(port) for port in RUN["ports"]]
    assert len(ports) == 2, "the stubs never started"
    stop_stub(ports[0], f"acc-{RUN['tag']}-a")
    assert stub_down(ports[0]), "the first stub is still answering, so nothing was stopped"
    answers = send(3)
    bad = [a for a in answers if a.get("status") != 200]
    assert not bad, f"a request after the stop answered {short(bad[0])}"
    members = {str(a.get("member")) for a in answers}
    assert members == {installs[1]}, f"answers came from {short(sorted(members))}, wanted only the surviving member"
    order = [str(value) for value in (RUN.get("order") or installs)]
    next_pick = order[10 % len(order)]
    if next_pick == installs[0]:
        note = "round robin's next pick was the stopped member, so the proxy retried onto the survivor"
    else:
        note = "round robin picked the survivor directly"
    return f"3/3 answered 200 after one member was stopped; {note}"


def cleanup() -> str:
    """Check 90: remove everything the run created and prove nothing is left."""
    tag = str(RUN["tag"])
    cluster_id = str(RUN["cluster_id"])
    if not tag:
        return "nothing was created"
    # Stop the stubs first: no request should reach a row that is about to go.
    ports = [int(port) for port in RUN["ports"]]
    for port, letter in zip(ports, "ab"):
        stop_stub(port, f"acc-{tag}-{letter}")
        remove_stub_file(f"acc-{tag}-{letter}")
    # The cluster through the API, where it still exists.
    if cluster_id:
        status, payload = api(f"/model-clusters/{cluster_id}", "DELETE")
        if status not in {204, 404}:
            print(f"WARN cleanup: DELETE /model-clusters/{cluster_id} answered {status}: {short(payload)}")
    rows = ["BEGIN;"]
    rows.append(f"DELETE FROM model_clusters WHERE environment_id = '{ENVIRONMENT}' AND name = 'acc-{tag}';")
    if RUN["installs"]:
        ids = ", ".join(f"'{value}'" for value in RUN["installs"])
        rows.append(f"DELETE FROM model_installs WHERE id IN ({ids});")
    if RUN["profiles"]:
        ids = ", ".join(f"'{value}'" for value in RUN["profiles"])
        rows.append(f"DELETE FROM provider_profiles WHERE id IN ({ids});")
    rows.append(f"DELETE FROM provider_profiles WHERE environment_id = '{ENVIRONMENT}' AND name LIKE 'acc-{tag}%';")
    if RUN["nodes"]:
        ids = ", ".join(f"'{value}'" for value in RUN["nodes"])
        rows.append(f"DELETE FROM nodes WHERE id IN ({ids});")
    rows.append("COMMIT;")
    psql("\n".join(rows) + "\n")
    probes = [
        f"(SELECT count(*) FROM model_clusters WHERE name LIKE 'acc-{tag}%')",
        f"(SELECT count(*) FROM nodes WHERE name LIKE 'acc-{tag}%')",
        f"(SELECT count(*) FROM provider_profiles WHERE name LIKE 'acc-{tag}%')",
    ]
    if RUN["installs"]:
        ids = ", ".join(f"'{value}'" for value in RUN["installs"])
        probes.append(f"(SELECT count(*) FROM model_installs WHERE id IN ({ids}))")
    left = psql("SELECT " + " || ',' || ".join(probes) + ";\n")
    counts = [int(part) for part in left.replace("\n", ",").split(",") if part.strip()]
    assert counts == [0] * len(probes), f"leftovers after cleanup: clusters/nodes/profiles/installs = {counts}"
    alive = [port for port in ports if not stub_down(port)]
    assert not alive, f"stub(s) still answering on {alive}"
    left_files = [f"acc-{tag}-{letter}" for letter in "ab" if not stub_file_gone(f"acc-{tag}-{letter}")]
    assert not left_files, f"stub program(s) still in the container: {left_files}"
    return "cluster, installs, profiles, nodes and both stubs are gone"


# ---------------------------------------------------------------------------
# Entry point
# ---------------------------------------------------------------------------


def main() -> int:
    """Parse the arguments, run the checks in order and report."""
    parser = argparse.ArgumentParser(description="Acceptance: a model cluster routes through the accounting proxy.")
    parser.add_argument("--base", default=DEFAULT_BASE, help=f"Console/API base URL (default {DEFAULT_BASE}).")
    parser.add_argument("--token", required=True, help="Admin bearer token.")
    parser.add_argument("--environment", required=True, help="Data center the run happens in; sent as x-nestbox-environment.")
    parser.add_argument(
        "--docker",
        default="docker",
        help="How to reach the Docker CLI, e.g. 'sudo -n docker' or "
        "'ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker'.",
    )
    arguments = parser.parse_args()
    global BASE, TOKEN, ENVIRONMENT, DOCKER
    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token.strip()
    ENVIRONMENT = arguments.environment.strip().lower()
    DOCKER = arguments.docker.strip() or "docker"
    RUN["tag"] = secrets.token_hex(3)

    print(f"base {BASE}, data center {ENVIRONMENT}, tag acc-{RUN['tag']}")
    checks = [
        ("00-environment", check_environment),
        ("01-proxy-build", check_proxy_build),
        ("02-schema", check_schema),
        ("03-stubs", check_stubs),
        ("04-members", plant_members),
        ("05-cluster", check_create),
        ("06-ten-requests", check_ten_requests),
        ("07-failover", check_failover),
    ]
    started = time.time()
    try:
        for name, function in checks:
            run(name, function)
    finally:
        run("90-cleanup", cleanup)

    print(
        f"\n{len(PASSED)} ok, {len(WARNINGS)} warn, {len(FAILURES)} fail in {int(time.time() - started)}s"
    )
    if FAILURES:
        print("failed: " + ", ".join(FAILURES))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
