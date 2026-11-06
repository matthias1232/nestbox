#!/usr/bin/env python3
"""Acceptance: does a model cluster actually route? (package M4, repaired by MC)

    python3 deploy/scripts/acceptance-model-cluster.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --docker 'ssh -i ~/.ssh/nestbox_builder nestbox@192.168.55.50 sudo -n docker'

    # a gateway sandbox on OpenShell reaches the proxy through the loopback publish
    python3 deploy/scripts/acceptance-model-cluster.py ... \\
        --sandbox nbt-agent-1 --sandbox-proxy-url http://host.openshell.internal:18099

The question is the data path, not the screens. A cluster is two members of one
model behind one endpoint (contract C7); the accounting proxy asks the control
API which members exist and which are healthy, picks one by the strategy and
forwards the request to that member's provider endpoint. This script proves
exactly that, with upstreams it owns:

1. It starts two stub HTTP upstreams **inside the accounting proxy container**,
   on its loopback, so the proxy can reach them without any image, package or
   published port. Each stub answers `/v1/chat/completions` with its own name and
   answers a doubled `/v1/v1/...` with 404, so the defect that started this
   package cannot come back unnoticed.
2. A member of a cluster is a `model_installs` row whose provider profile points
   at that endpoint, and an install can only be created by installing a model on
   a node. The script therefore plants two throw-away nodes, two installs of an
   existing model and their two provider profiles (status `reachable`) with SQL,
   and records their ids so it can delete them again; step 7 plants a third the
   same way. Every endpoint is written the way a real installation writes it:
   `http://127.0.0.1:<port>/v1`. Everything
   it plants is named `acc-<tag>` where `<tag>` is six random hex characters.
3. It creates the cluster **through the API** (`POST /model-clusters`, strategy
   `round_robin`, the two installs as members) and reads it back: two members,
   two healthy, the endpoint ending in `/c/<id>`. The create body carries
   `"source": "acceptance"`; the cluster is named `acc-<tag>`, which is how the
   console shows it while the run lasts.
4. It finds a real sandbox (`--sandbox`, else the first `nbt-` one) and grants
   it the cluster's model through the API, so the sandbox's model router has the
   model. Then **ten requests go through `/s/<sandbox>/r/v1/chat/completions`**:
   every one must answer 200, both members must have answered, and each request
   must leave exactly **one** accounting row (`detail->>'cluster_id'` names the
   cluster, `detail->>'node'` the node). A proxy older than this repair answered
   `/v1/v1/...`, needed a container name to resolve and wrote two rows.
   The requests run inside the sandbox itself when `/sandboxes/<id>/exec` can
   start `python3` there, and inside the proxy container otherwise (the WARN
   says which).
5. One stub is stopped. The next requests must still answer 200, served by the
   member that is left: nothing reaches the client as an error.
6. The stub is started again. Within 60 s a request must be served by it again,
   with no probe and no operator: a failed member sits out 30 s and then gets
   one trial.
7. A third member is added through the API and the first two are stopped. The
   sandbox route must still answer 200 from the third, one accounting row per
   request, and the row must name the member that served it. After both dead
   members have failed their one attempt they sit out, so the next request
   reaches the survivor without touching them again. This is the case the review
   asked for; it also proves that failover retries do not multiply the rows.
8. The cluster and the grant are removed through the API, and every planted row
   and process is deleted. Cleanup also runs when a check failed.

Every check prints ``ok <name>: <message>``, ``WARN <name>: <message>`` or
``FAIL <name>: <message>`` and the exit code is 1 when at least one failed.
Standard library only; the API token is never printed, and the accounting proxy's
own token never leaves its container.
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
# What the sandbox itself uses to reach the accounting proxy. `accounting-proxy`
# is the compose name on the sandbox network; a gateway sandbox on OpenShell
# reaches the loopback publish instead and passes the other value.
DEFAULT_SANDBOX_PROXY_URL = "http://accounting-proxy:8099"
SANDBOX_PROXY_URL = DEFAULT_SANDBOX_PROXY_URL
SANDBOX_REFERENCE = ""
FAILURES: list[str] = []
WARNINGS: list[str] = []
PASSED: list[str] = []

# What the run planted, so cleanup can remove it whatever happened.
RUN: dict[str, object] = {
    "tag": "",
    "cluster_id": "",
    "profile_id": "",
    "nodes": [],
    "installs": [],
    "profiles": [],
    "ports": [],
    "sandbox": "",
    "sandbox_id": "",
    "grant_id": "",
    "grant_name": "",
    "sandbox_transport": False,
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
        path = self.path.split("?")[0]
        if "/v1/v1/" in path:
            # A doubled base is the defect this package repaired: name it
            # instead of quietly answering from a path nobody asked for.
            body = json.dumps({"error": "double-v1", "path": path}).encode()
            self.send_response(404)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)
            return
        if path.endswith("/__stop"):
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
    """Check 1: the running proxy image contains the repaired cluster path."""
    program = (
        "source = open('/app/server.py', encoding='utf-8').read()\n"
        "wanted = ['def serve_cluster', 'def upstream_target', 'def handle_cluster',\n"
        "          '/api/v1/internal/accounting/clusters/', 'NESTBOX_CLUSTER_CONNECT_TIMEOUT']\n"
        "missing = [name for name in wanted if name not in source]\n"
        "print('ok' if not missing else 'missing: ' + ', '.join(missing))\n"
    )
    answer = proxy_python(program, timeout=60).strip()
    assert answer == "ok", f"{PROXY_CONTAINER} runs a proxy without the repaired cluster path ({answer})"
    return "the proxy image has serve_cluster, upstream_target, /c/<cluster_id> and the connect timeout"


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


def plant_member(letter: str, port: int, tag: str, model: str) -> tuple[str, str, str]:
    """Insert one throw-away node, its install and its provider profile.

    A member is a `model_installs` row whose provider profile points at a stub,
    and an install needs the node it lives on; so the three rows go in together,
    in one transaction, written the way a real installation writes them. The ids
    come back so the caller can record them for cleanup.
    """
    node_id, install_id, profile_id = str(uuid.uuid4()), str(uuid.uuid4()), str(uuid.uuid4())
    psql(
        "BEGIN;\n"
        "INSERT INTO nodes (id, name, display_name, kind, environment_id) VALUES "
        f"('{node_id}', 'acc-{tag}-{letter}', 'acceptance stub {letter}', 'local', '{ENVIRONMENT}');\n"
        "INSERT INTO model_installs (id, environment_id, model_key, node_id, state, installed_version) VALUES "
        f"('{install_id}', '{ENVIRONMENT}', '{model}', '{node_id}', 'installed', 'acceptance');\n"
        "INSERT INTO provider_profiles (id, environment_id, name, kind, endpoint, model, status, node_id, model_install_id) VALUES "
        f"('{profile_id}', '{ENVIRONMENT}', 'acc-{tag}-{letter}', 'openai_compatible', "
        f"'http://127.0.0.1:{port}/v1', '{model}', 'reachable', '{node_id}', '{install_id}');\n"
        f"UPDATE model_installs SET provider_profile_id = '{profile_id}' WHERE id = '{install_id}';\n"
        "COMMIT;\n"
    )
    return node_id, install_id, profile_id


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
    nodes, installs, profiles = [], [], []
    for letter, port in zip("ab", ports):
        node_id, install_id, profile_id = plant_member(letter, port, tag, model)
        nodes.append(node_id)
        installs.append(install_id)
        profiles.append(profile_id)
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
    RUN["profile_id"] = str(payload.get("provider_profile_id") or "")
    assert RUN["profile_id"], f"the cluster names no provider profile: {short(payload)}"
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


def resolve_sandbox() -> str:
    """Check 5: a real sandbox whose model router can be exercised."""
    wanted = SANDBOX_REFERENCE.strip()
    status, payload = api("/sandboxes?limit=200")
    expect(status, {200}, payload, "list sandboxes")
    items = payload.get("items") if isinstance(payload, dict) else None
    rows = [row for row in items if isinstance(row, dict)] if isinstance(items, list) else []
    chosen = None
    if wanted:
        for row in rows:
            if str(row.get("name")) == wanted or str(row.get("id")) == wanted:
                chosen = row
                break
        assert chosen is not None, f"no sandbox named {wanted}"
    else:
        for row in rows:
            if str(row.get("name") or "").startswith("nbt-") and row.get("status") == "running":
                chosen = row
                break
        if chosen is None:
            for row in rows:
                if row.get("status") == "running":
                    chosen = row
                    break
    assert chosen is not None, "the data center has no running sandbox to send requests from"
    RUN["sandbox"] = str(chosen.get("name"))
    RUN["sandbox_id"] = str(chosen.get("id"))
    return f"requests route from the sandbox {RUN['sandbox']} ({chosen.get('status')})"


def check_sandbox() -> str:
    """Check 5: pick the sandbox and find out whether it can run its own client."""
    message = resolve_sandbox()
    code, output = exec_in_sandbox("python3 --version")
    if code == 0:
        RUN["sandbox_transport"] = True
        return f"{message}; its exec route runs {short(output)}"
    raise Warning(
        f"{message}; its exec route has no python3 ({short(output)}), "
        "so the requests run inside the proxy container instead"
    )


def grant_model() -> str:
    """Check 6: the sandbox may use the cluster's model, so its router offers it.

    The grant carries a name of its own (`acc-<tag>`), so it cannot collide with a
    grant that sandbox already has, and the model the member serves travels as
    `upstream_model`; the proxy renames the body before it forwards.
    """
    status, payload = api(
        "/model-grants",
        "POST",
        {
            "scope": "sandbox",
            "sandbox_id": RUN["sandbox_id"],
            "model_name": RUN["grant_name"],
            "provider_profile_id": RUN["profile_id"],
            "upstream_model": RUN["model"],
            "is_default": False,
        },
    )
    expect(status, {201}, payload, "grant the cluster model to the sandbox")
    assert isinstance(payload, dict) and payload.get("id"), f"no grant id in {short(payload)}"
    RUN["grant_id"] = str(payload["id"])
    return f"{RUN['grant_name']} -> {RUN['model']} is granted to {RUN['sandbox']}"


def routed_request() -> dict:
    """One request through the router, waiting for its 10 s grant cache to catch up."""
    deadline = time.monotonic() + 40
    last: dict = {}
    while time.monotonic() < deadline:
        last = send(1)[0]
        if last.get("status") != 404:
            return last
        time.sleep(2)
    raise AssertionError(f"the router never offered {RUN['grant_name']}: {short(last)}")


def check_sandbox_route() -> str:
    """Check 6: the sandbox's own router reaches a cluster member, in one hop."""
    message = grant_model()
    answer = routed_request()
    assert answer.get("status") == 200, f"the router answered {short(answer)}"
    assert answer.get("member"), f"the answer names no member: {short(answer)}"
    return f"{message}; the router answered 200 from member {answer['member']}"


def router_path() -> str:
    """The sandbox router path of the granted model, as an agent asks for it."""
    return f"/s/{RUN['sandbox']}/r/v1/chat/completions"


def client_program(url: str, count: int) -> str:
    """A standard-library client that prints one JSON line per request."""
    name = str(RUN["grant_name"])
    return (
        "import json, urllib.error, urllib.request\n"
        f"url = {url!r}\n"
        f"model = {name!r}\n"
        f"count = {count!r}\n"
        "for index in range(count):\n"
        "    body = json.dumps({'model': model, 'messages': [{'role': 'user', 'content': 'acceptance ping'}]}).encode()\n"
        "    request = urllib.request.Request(url, data=body, method='POST',\n"
        "        headers={'content-type': 'application/json', 'authorization': 'Bearer acceptance'})\n"
        "    try:\n"
        "        with urllib.request.urlopen(request, timeout=40) as answer:\n"
        "            payload = json.loads(answer.read() or b'{}')\n"
        "            member = (answer.headers.get('x-nestbox-member')\n"
        "                or answer.headers.get('x-nestbox-cluster-member'))\n"
        "            print(json.dumps({'index': index, 'status': answer.status,\n"
        "                'member': member, 'served_by': payload.get('served_by')}))\n"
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


def parse_answers(output: str, where: str) -> list[dict]:
    """The JSON lines one client run printed, or a FAIL naming what it printed."""
    answers = []
    for line in output.splitlines():
        line = line.strip()
        if not line:
            continue
        try:
            answers.append(json.loads(line))
        except json.JSONDecodeError:
            raise AssertionError(f"unreadable answer from {where}: {short(line)}")
    assert answers, f"{where} answered nothing: {short(output)}"
    return answers


def exec_in_sandbox(script: str, timeout: int = 120) -> tuple[int | None, str]:
    """Run one fixed shell script inside the chosen sandbox; (exit code, output)."""
    status, payload = api(
        f"/sandboxes/{RUN['sandbox_id']}/exec",
        "POST",
        {"command": ["sh", "-c", script], "timeout_seconds": timeout},
        timeout=timeout + 60,
    )
    if status != 200 or not isinstance(payload, dict):
        return None, f"HTTP {status}: {short(payload)}"
    return payload.get("exit_code"), str(payload.get("output") or "").strip()


def send(count: int) -> list[dict]:
    """Send `count` requests to the sandbox router, from the sandbox when it can.

    The sandbox is the honest origin: its own `/s/<name>/r` path, its own network
    to the proxy. When `/sandboxes/<id>/exec` cannot run a client there, the same
    URL is called inside the proxy container instead — still the router path,
    still one row per request — and `05-sandbox` says so.
    """
    assert RUN["sandbox"], "no sandbox was chosen, so nothing can be routed"
    path = router_path()
    if RUN["sandbox_transport"]:
        program = "python3 - <<'PY'\n" + client_program(SANDBOX_PROXY_URL + path, count) + "PY\n"
        code, output = exec_in_sandbox(program, timeout=240)
        if code != 0:
            raise AssertionError(f"the client in the sandbox exited {code}: {short(output)}")
        return parse_answers(output, f"the sandbox {RUN['sandbox']}")
    url = f"http://127.0.0.1:{proxy_port()}{path}"
    return parse_answers(proxy_python(client_program(url, count), timeout=400), "the proxy")


def rows_for_cluster() -> int:
    """How many accounting rows this run's cluster wrote in the chosen sandbox."""
    answer = psql(
        "SELECT count(*) FROM accounting_requests "
        f"WHERE environment_id = '{ENVIRONMENT}' AND sandbox_id = '{RUN['sandbox_id']}' "
        f"AND detail->>'cluster_id' = '{RUN['cluster_id']}';"
    )
    digits = "".join(ch for ch in answer if ch.isdigit())
    return int(digits or "0")


def wait_rows(expected: int, seconds: int = 30) -> int:
    """Wait until the accounting table holds `expected` rows of this run."""
    deadline = time.monotonic() + seconds
    seen = rows_for_cluster()
    while time.monotonic() < deadline and seen < expected:
        time.sleep(0.5)
        seen = rows_for_cluster()
    return seen


def newest_row() -> tuple[int, dict]:
    """The status and detail of the newest accounting row this run wrote.

    The proxy posts a row after its client has the answer, so a caller reads this
    only once `wait_rows` has seen the row. `detail->>'attempted'` is the list of
    members the request tried, in order, which is what proves a retry and what
    proves a member sat out.
    """
    answer = psql(
        "SELECT status, detail::text FROM accounting_requests "
        f"WHERE environment_id = '{ENVIRONMENT}' AND sandbox_id = '{RUN['sandbox_id']}' "
        f"AND detail->>'cluster_id' = '{RUN['cluster_id']}' "
        "ORDER BY created_at DESC LIMIT 1;"
    )
    assert answer, "the request wrote no accounting row"
    status, _, detail = answer.partition("|")
    assert status.strip().isdigit() and detail.strip(), f"unreadable row: {short(answer)}"
    return int(status), json.loads(detail)


def check_ten_requests() -> str:
    """Check 7: ten requests all answer, both members answer, one row each.

    A row is written after the client has its answer, so the count is a *delta*
    taken before the ten requests: the count of a previous check must not be
    credited to this one.
    """
    installs = list(RUN["installs"])
    # A row is posted right after its client has the answer, so the previous
    # check's row may still be in flight: let it land, then take the baseline.
    time.sleep(1.0)
    before = rows_for_cluster()
    answers = send(10)
    bad = [a for a in answers if a.get("status") != 200]
    if bad and "double-v1" in str(bad[0].get("error")):
        raise AssertionError(f"the member base doubled /v1: {short(bad[0])}")
    assert not bad, f"{len(bad)} of 10 answered {short(bad[0])}"
    members = {str(a.get("member")) for a in answers}
    assert members == set(installs), f"answers came from {short(sorted(members))}, wanted both members"
    served = {str(a.get("served_by")) for a in answers}
    assert served == {f"acc-{RUN['tag']}-a", f"acc-{RUN['tag']}-b"}, f"the stubs served {short(sorted(served))}"
    counts = {install: sum(1 for a in answers if str(a.get("member")) == install) for install in installs}
    written = wait_rows(before + 10) - before
    assert written == 10, f"{written} accounting rows for 10 requests"
    unnamed = psql(
        "SELECT count(*) FROM accounting_requests "
        f"WHERE environment_id = '{ENVIRONMENT}' AND sandbox_id = '{RUN['sandbox_id']}' "
        f"AND detail->>'cluster_id' = '{RUN['cluster_id']}' "
        "AND (coalesce(detail->>'node', '') = '' OR coalesce(detail->>'install_id', '') = '');"
    )
    assert unnamed.strip() in {"0", ""}, f"{unnamed.strip()} row(s) name no install or no node"
    return f"10/10 answered 200, one row each; per member {short(counts)}, both stubs served"


def check_failover() -> str:
    """Check 8: with one member down the next requests still answer, from the survivor."""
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
    # Eleven requests reached the cluster before this check: one to prove the
    # route and ten for the alternation. This is the next round-robin slot.
    next_pick = order[11 % len(order)] if order else installs[0]
    if next_pick == installs[0]:
        note = "round robin's next pick was the stopped member, so the proxy moved on to the survivor"
    else:
        note = "round robin picked the survivor directly"
    return f"3/3 answered 200 after one member was stopped, no client error; {note}"


def check_recovery() -> str:
    """Check 9: the restarted member serves again within 60 s, with no probe."""
    installs = list(RUN["installs"])
    ports = [int(port) for port in RUN["ports"]]
    assert len(ports) == 2, "the stubs never started"
    start_stub(ports[0], f"acc-{RUN['tag']}-a")
    started = time.monotonic()
    last: dict = {}
    while time.monotonic() - started < 60:
        for answer in send(2):
            last = answer
            if answer.get("status") == 200 and str(answer.get("member")) == installs[0]:
                elapsed = int(time.monotonic() - started)
                return f"member {installs[0]} served again {elapsed} s after its restart"
        time.sleep(3)
    raise AssertionError(f"the restarted member did not serve within 60 s: {short(last)}")


def check_three_members_two_dead() -> str:
    """Check 10: with three members and two dead, the route still answers from the third.

    The case the review asked for. The cluster grows a third member through the
    API, and the stubs behind the first two are stopped, so only the third can
    answer. Every request must be one answer, one accounting row and name the
    member that served it; and once both dead members have failed their one
    attempt they sit out, so the next request reaches the survivor without
    touching them again. That is also what proves a retry does not write a row.
    """
    tag = str(RUN["tag"])
    cluster_id = str(RUN["cluster_id"])
    dead = list(RUN["installs"])
    ports = [int(port) for port in RUN["ports"]]
    model = str(RUN["model"])
    assert len(dead) == 2 and len(ports) == 2, "checks 3 and 4 never planted the first two members"

    port = free_loopback_port()
    while port in ports:
        port = free_loopback_port()
    # Record the port before the stub starts, so cleanup finds it whatever happens.
    RUN["ports"] = ports + [port]
    marker = f"acc-{tag}-c"
    start_stub(port, marker)
    node_id, install_id, profile_id = plant_member("c", port, tag, model)
    RUN["nodes"] = list(RUN["nodes"]) + [node_id]
    RUN["installs"] = dead + [install_id]
    RUN["profiles"] = list(RUN["profiles"]) + [profile_id]
    status, payload = api(
        f"/model-clusters/{cluster_id}/members",
        "POST",
        {"install_id": install_id, "weight": 1},
    )
    expect(status, {200}, payload, "add the third member")
    members = payload.get("members") if isinstance(payload, dict) else None
    assert isinstance(members, list) and len(members) == 3, f"{len(members or [])} member(s) after the add, wanted 3"

    # The proxy caches a cluster view for 10 s; until it expires the proxy does
    # not know the third member, so let it expire before the other two go.
    time.sleep(12)
    for letter, index in (("a", 0), ("b", 1)):
        stop_stub(ports[index], f"acc-{tag}-{letter}")
        assert stub_down(ports[index]), f"stub {letter} is still answering, so nothing was stopped"

    # Round robin's position is unknown here, so it may take three requests
    # before both dead members have been handed out once. Each one must end on
    # the survivor, as one answer and one row.
    tried_both = False
    for _ in range(4):
        time.sleep(1.0)
        before = rows_for_cluster()
        answer = send(1)[0]
        assert answer.get("status") == 200, f"the router answered {short(answer)}"
        assert str(answer.get("member")) == install_id, f"the answer came from {short(answer.get('member'))}, wanted {install_id}"
        assert str(answer.get("served_by")) == marker, f"stub {short(answer.get('served_by'))} served, wanted {marker}"
        written = wait_rows(before + 1) - before
        assert written == 1, f"{written} accounting rows for one request"
        row_status, detail = newest_row()
        assert row_status == 200, f"the row says HTTP {row_status}"
        assert str(detail.get("install_id")) == install_id, f"the row names {short(detail.get('install_id'))}"
        assert str(detail.get("node")) == marker, f"the row names node {short(detail.get('node'))}"
        attempted = [str(value) for value in (detail.get("attempted") or [])]
        assert attempted[-1:] == [install_id], f"the request ended on {short(attempted)}, wanted the survivor"
        if set(dead) <= set(attempted):
            tried_both = True
            break
    assert tried_both, "no request tried both dead members, so their sit-out is unproven"

    # Both dead members sit out now: the next request is a single attempt, and
    # it is still one row. That is what "they sit out afterwards" means.
    time.sleep(1.0)
    before = rows_for_cluster()
    answer = send(1)[0]
    assert answer.get("status") == 200, f"the router answered {short(answer)}"
    assert str(answer.get("member")) == install_id, f"the answer came from {short(answer.get('member'))}"
    written = wait_rows(before + 1) - before
    assert written == 1, f"{written} accounting rows for the request after the sit-out"
    row_status, detail = newest_row()
    assert row_status == 200, f"the row says HTTP {row_status}"
    attempted = [str(value) for value in (detail.get("attempted") or [])]
    assert attempted == [install_id], f"the request tried {short(attempted)}, wanted only the survivor"
    return (
        f"3 members, 2 dead: the route answered 200 from {marker} every time, one row per request, "
        f"and the dead members sat out (attempted {short(attempted)})"
    )


def cleanup() -> str:
    """Check 90: remove everything the run created and prove nothing is left."""
    tag = str(RUN["tag"])
    cluster_id = str(RUN["cluster_id"])
    if not tag:
        return "nothing was created"
    # Stop the stubs first: no request should reach a row that is about to go.
    ports = [int(port) for port in RUN["ports"]]
    for port, letter in zip(ports, "abc"):
        stop_stub(port, f"acc-{tag}-{letter}")
        remove_stub_file(f"acc-{tag}-{letter}")
    # The grant first: a cluster whose profile is still granted is refused with
    # 409, which is the honest answer (ADR 0065 amendment, MF owns the FK).
    grant_id = str(RUN["grant_id"])
    if grant_id:
        status, payload = api(f"/model-grants/{grant_id}", "DELETE")
        if status not in {204, 404}:
            print(f"WARN cleanup: DELETE /model-grants/{grant_id} answered {status}: {short(payload)}")
    # The cluster through the API, where it still exists.
    if cluster_id:
        status, payload = api(f"/model-clusters/{cluster_id}", "DELETE")
        if status not in {204, 404}:
            print(f"WARN cleanup: DELETE /model-clusters/{cluster_id} answered {status}: {short(payload)}")
    rows = ["BEGIN;"]
    if RUN["sandbox_id"] and RUN["grant_name"]:
        rows.append(
            "DELETE FROM model_grants "
            f"WHERE environment_id = '{ENVIRONMENT}' AND sandbox_id = '{RUN['sandbox_id']}' "
            f"AND model_name = '{RUN['grant_name']}';"
        )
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
    if RUN["sandbox_id"] and RUN["grant_name"]:
        probes.append(
            "(SELECT count(*) FROM model_grants "
            f"WHERE sandbox_id = '{RUN['sandbox_id']}' AND model_name = '{RUN['grant_name']}')"
        )
    left = psql("SELECT " + " || ',' || ".join(probes) + ";\n")
    counts = [int(part) for part in left.replace("\n", ",").split(",") if part.strip()]
    assert counts == [0] * len(probes), f"leftovers after cleanup: clusters/nodes/profiles/installs/grant = {counts}"
    alive = [port for port in ports if not stub_down(port)]
    assert not alive, f"stub(s) still answering on {alive}"
    left_files = [f"acc-{tag}-{letter}" for letter in "abc" if not stub_file_gone(f"acc-{tag}-{letter}")]
    assert not left_files, f"stub program(s) still in the container: {left_files}"
    return "cluster, installs, profiles, nodes and every stub are gone"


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
    parser.add_argument(
        "--sandbox",
        default="",
        help="Sandbox name or id the requests are sent from "
        "(default: the first running `nbt-` sandbox).",
    )
    parser.add_argument(
        "--sandbox-proxy-url",
        default=DEFAULT_SANDBOX_PROXY_URL,
        help="How a sandbox reaches the accounting proxy "
        f"(default {DEFAULT_SANDBOX_PROXY_URL}; a gateway sandbox on OpenShell uses "
        "http://host.openshell.internal:18099).",
    )
    arguments = parser.parse_args()
    global BASE, TOKEN, ENVIRONMENT, DOCKER, SANDBOX_REFERENCE, SANDBOX_PROXY_URL
    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token.strip()
    ENVIRONMENT = arguments.environment.strip().lower()
    DOCKER = arguments.docker.strip() or "docker"
    SANDBOX_REFERENCE = arguments.sandbox.strip()
    SANDBOX_PROXY_URL = arguments.sandbox_proxy_url.strip().rstrip("/") or SANDBOX_PROXY_URL
    RUN["tag"] = secrets.token_hex(3)
    RUN["grant_name"] = f"acc-{RUN['tag']}"

    print(
        f"base {BASE}, data center {ENVIRONMENT}, tag acc-{RUN['tag']}, "
        f"sandbox proxy {SANDBOX_PROXY_URL}"
    )
    checks = [
        ("00-environment", check_environment),
        ("01-proxy-build", check_proxy_build),
        ("02-schema", check_schema),
        ("03-stubs", check_stubs),
        ("04-members", plant_members),
        ("05-cluster", check_create),
        ("05-sandbox", check_sandbox),
        ("06-sandbox-route", check_sandbox_route),
        ("07-ten-requests", check_ten_requests),
        ("08-failover", check_failover),
        ("09-recovery", check_recovery),
        ("10-three-members-two-dead", check_three_members_two_dead),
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
