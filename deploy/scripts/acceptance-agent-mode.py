#!/usr/bin/env python3
"""Acceptance of an agent's switchable sign-in mode against the running appliance.

    python3 deploy/scripts/acceptance-agent-mode.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --sandbox <name or uuid> [--environment <uuid>] [--agent claude] \\
        [--docker 'sudo -n docker']

Proves on the live box what a unit test cannot: that switching an agent between
the gateway and the user's own subscription really reaches the launcher, that the
credential ends up only in the mode that may use it and is routed through the
accounting proxy, that the OpenShell policy is pushed again, that the console's
control summary names the new mode, and that a tiny prompt answers in each mode.
The gateway prompt starts the way the agent does: through the launcher, which
carries the model endpoint this runtime can reach. Where the sandbox runs on
Docker that is the accounting proxy's compose address, because the
deployment-wide address names the gateway and does not resolve there (ADR 0069).
The endpoint is the launcher's, not ``env.sh``'s: a file every login shell sources
cannot follow the sign-in mode (ADR 0055). In subscription mode the real agent
answers, because only its own stored login can; a sandbox without that login says
``not signed in`` and names the command that signs it in (``claude auth login``,
``codex login``, ``opencode auth login``), and the prompt is a SKIP, never a
silent success.

Every assertion prints exactly one line, ``PASS <name>: <what was found>`` or
``FAIL <name>: <what was expected>``; ``SKIP <name>: <why>`` marks a check this
box cannot answer (it is reported, never counted as a pass). The exit code is 1
when at least one assertion failed.

The run switches gateway -> subscription -> gateway with restart policy ``idle``
and ends in the mode it started in, even when an assertion in between failed. The
only state it changes is that agent's mode, and that change is undone.

Read-only towards the appliance: no sandbox is created or removed, no service is
restarted. The one box command is ``docker logs`` for the control API, reached
through ``--docker`` (``sudo -n docker`` on the host, or an ``ssh ... sudo -n
docker`` prefix from elsewhere). No secret is ever printed: the sandbox probe says
``set``/``unset`` per key and prints the base URL, which is a URL.
"""
from __future__ import annotations

import argparse
import json
import re
import shlex
import subprocess
import sys
import time
import urllib.error
import urllib.parse
import urllib.request

DEFAULT_BASE = "http://192.168.55.50:8080"
# The control API container whose log carries the OpenShell push.
API_CONTAINER = "nestbox-control-api-1"
# The proxy that posts one accounting row per forwarded request.
ACCOUNTING_CONTAINER = "nestbox-accounting-proxy-1"
CALL_TIMEOUT = 60
# How many providers one run may ask before it gives up: enough to skip a plan whose
# quota is spent, bounded so a dead gateway cannot spin.
MODEL_ATTEMPTS = 8
# How long a pushed policy or a written usage row may take to show up.
POLICY_WAIT_SECONDS = 25
USAGE_WAIT_SECONDS = 60

# The gateway keys the launcher strips per agent in subscription mode, taken from
# `domain/agent_auth.rs::strip_for_modes`, which is the code that decides it.
GATEWAY_KEYS: dict[str, list[str]] = {
    "claude": [
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_MODEL",
        "ANTHROPIC_SMALL_FAST_MODEL",
    ],
    "opencode": [
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENAI_API_BASE",
        "OPENAI_MODEL",
    ],
    "codex": [],
}
# The key that carries the endpoint; its value is printed so the routing shows.
BASE_URL_KEY = {"claude": "ANTHROPIC_BASE_URL", "opencode": "OPENAI_BASE_URL", "codex": ""}
# The keys that carry the credential; any of them may appear.
TOKEN_KEYS = ("ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_API_KEY", "OPENAI_API_KEY")
# The packs the control plane gives an inference environment at create
# (`sandbox_service::pack_needs_inference`). Only such a sandbox can prove the
# gateway side: the others never receive a credential to begin with.
INFERENCE_PACKS = {"claude-code", "opencode", "hermes", "openchamber"}

ANSI = re.compile(r"\x1b\[[0-9;]*[A-Za-z]")
UUID = re.compile(r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$")
MODES = ("gateway", "subscription")
# The command that starts an agent's own login. A "not signed in" subscription
# must offer the real one: `claude login` is not a command any more, it is
# `claude auth login`, and the wrong hint is the silent failure a person hits next.
LOGIN_COMMAND = {
    "claude": "claude auth login",
    "codex": "codex login",
    "opencode": "opencode auth login",
}
# The non-interactive form of one tiny question, per agent. Used in subscription
# mode, where the user's own account answers and the gateway credential is absent.
PROMPT_ARGUMENTS = {
    "claude": ["-p", "Reply with exactly OK"],
    "codex": ["exec", "--skip-git-repo-check", "Reply with exactly OK"],
    "opencode": ["run", "Reply with exactly OK"],
    "hermes": ["-z", "Reply with exactly OK"],
}

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = ""
DOCKER = "docker"

PASSED: list[str] = []
FAILURES: list[str] = []
SKIPPED: list[str] = []
# Set once the Docker CLI turns out not to be reachable through `--docker`; the
# later policy checks then say so instead of waiting for a log nobody can read.
DOCKER_UNREACHABLE = False


# ---------------------------------------------------------------------------
# Lines the operator reads
# ---------------------------------------------------------------------------


def check(name: str, condition: bool, found: str, expected: str = "") -> bool:
    """One assertion: a PASS line with what was found, a FAIL line with what was expected."""
    if condition:
        PASSED.append(name)
        print(f"PASS {name}: {found}")
        return True
    FAILURES.append(f"{name}: {expected or found}")
    print(f"FAIL {name}: {expected or found}")
    return False


def skip(name: str, reason: str) -> None:
    """An assertion this box cannot answer; reported, but never counted as a pass."""
    SKIPPED.append(f"{name}: {reason}")
    print(f"SKIP {name}: {reason}")


def scene(title: str) -> None:
    """A heading between the assertion lines, so a long run stays readable."""
    print(f"\n== {title}")


# ---------------------------------------------------------------------------
# Transport
# ---------------------------------------------------------------------------


def wait_ready(seconds: int = 240) -> None:
    """Wait until the control plane answers health again.

    The box is shared, so a parallel deploy may restart the API mid-run. Waiting
    is what keeps that from reading as a feature failure.
    """
    started = time.time()
    while time.time() - started < seconds:
        try:
            with urllib.request.urlopen(BASE + "/api/v1/healthz", timeout=5) as answer:
                if answer.status == 200:
                    return
        except OSError:
            pass
        time.sleep(5)
    raise SystemExit(f"the API at {BASE} did not answer within {seconds} s")


def api(path: str, method: str = "GET", body: object | None = None, timeout: int = CALL_TIMEOUT) -> tuple[int, object]:
    """One call against the API; returns (status, parsed body).

    An HTTP error is an answer, not an exception: the assertions want the status.
    ``--environment`` rides on every call, so no request can change tenant.
    """
    data = None if body is None else json.dumps(body).encode()
    headers = {"authorization": f"Bearer {TOKEN}", "accept": "application/json"}
    if data is not None:
        headers["content-type"] = "application/json"
    if ENVIRONMENT:
        headers["x-nestbox-environment"] = ENVIRONMENT

    def attempt() -> tuple[int, bytes]:
        request = urllib.request.Request(BASE + "/api/v1" + path, data=data, method=method, headers=headers)
        try:
            with urllib.request.urlopen(request, timeout=timeout) as answer:
                return answer.status, answer.read()
        except urllib.error.HTTPError as error:
            return error.code, error.read()

    try:
        status, payload = attempt()
    except (ConnectionResetError, TimeoutError, urllib.error.URLError):
        wait_ready()
        status, payload = attempt()
    if status in {502, 504}:
        wait_ready()
        status, payload = attempt()
    try:
        return status, json.loads(payload or b"null")
    except json.JSONDecodeError:
        return status, {"raw": payload[:200].decode("utf-8", "replace")}


def describe(payload: object) -> str:
    """A short, secret-free rendering of a body for a FAIL line."""
    text = payload if isinstance(payload, str) else json.dumps(payload, ensure_ascii=True, sort_keys=True)
    return (text or "")[:200]


def exec_in(sandbox_id: str, script: str, timeout_seconds: int = 30) -> tuple[int | None, str]:
    """Run one fixed shell script inside a sandbox; returns (exit code, output)."""
    status, payload = api(
        f"/sandboxes/{sandbox_id}/exec",
        "POST",
        {"command": ["sh", "-c", script], "timeout_seconds": timeout_seconds},
        timeout=timeout_seconds + 60,
    )
    if status != 200 or not isinstance(payload, dict):
        return None, f"HTTP {status}: {describe(payload)}"
    return payload.get("exit_code"), str(payload.get("output") or "").strip()


# ---------------------------------------------------------------------------
# Small readers
# ---------------------------------------------------------------------------


def resolve_sandbox(reference: str) -> dict:
    """The sandbox detail for an id or an exact name; {} when it cannot be found."""
    wanted = reference.strip()
    if UUID.match(wanted.lower()):
        status, payload = api(f"/sandboxes/{wanted}")
        return payload if status == 200 and isinstance(payload, dict) else {}
    status, payload = api(f"/sandboxes?search={urllib.parse.quote(wanted)}&limit=50")
    items = payload.get("items") if isinstance(payload, dict) else None
    for row in items if isinstance(items, list) else []:
        if isinstance(row, dict) and str(row.get("name")) == wanted:
            status, detail = api(f"/sandboxes/{row['id']}")
            return detail if status == 200 and isinstance(detail, dict) else {}
    return {}


def modes_of(sandbox_id: str) -> tuple[dict[str, str], int]:
    """The sign-in mode of every switchable agent of one sandbox."""
    status, payload = api(f"/sandboxes/{sandbox_id}/agents/auth")
    if status != 200 or not isinstance(payload, list):
        return {}, status
    modes = {str(entry.get("agent")): str(entry.get("mode")) for entry in payload if isinstance(entry, dict)}
    return modes, status


def control_summary(sandbox_id: str) -> tuple[dict, int]:
    """The control summary of one sandbox, the call the Workbox page makes."""
    status, payload = api(f"/sandboxes/{sandbox_id}/control")
    return (payload if isinstance(payload, dict) else {}), status


def offered_models(sandbox_id: str) -> tuple[list[dict], int]:
    """The models the sandbox's reachable providers serve."""
    status, payload = api(f"/sandboxes/{sandbox_id}/models/offered")
    rows = [row for row in payload if isinstance(row, dict)] if isinstance(payload, list) else []
    return rows, status


def effective_models(sandbox_id: str) -> list[str]:
    """The names of the models a sandbox may use, after inheritance."""
    status, payload = api(f"/sandboxes/{sandbox_id}/models")
    if status != 200 or not isinstance(payload, list):
        return []
    return [str(row.get("model_name")) for row in payload if isinstance(row, dict) and row.get("model_name")]


def candidate_models(sandbox_id: str) -> list[str]:
    """The models one completion may ask for, in the order a user would try them.

    A granted model comes first: it is the one this sandbox may use, so the row it
    leaves says something about this sandbox. The offered ones follow in the
    gateway's own order; a gateway lists more than it can answer, and asking the
    first one only would measure that upstream's health rather than the route.
    """
    models = list(effective_models(sandbox_id))
    rows, _ = offered_models(sandbox_id)
    for row in rows:
        if "omniroute" in str(row.get("profile_name") or "").lower():
            models += [str(model) for model in row.get("models") or []]
    seen: set[str] = set()
    ordered: list[str] = []
    for model in models:
        if model and model not in seen:
            seen.add(model)
            ordered.append(model)
    return ordered


def usage_requests(sandbox_id: str) -> tuple[int | None, list[dict]]:
    """The recorded request count of one sandbox and the rows behind it."""
    status, payload = api(f"/accounting/usage?timeframe=1h&group_by=model&sandbox_id={sandbox_id}")
    if status != 200 or not isinstance(payload, dict):
        return None, []
    totals = payload.get("totals") if isinstance(payload.get("totals"), dict) else {}
    rows = [row for row in payload.get("rows") or [] if isinstance(row, dict)]
    try:
        return int(totals.get("requests") or 0), rows
    except (TypeError, ValueError):
        return None, rows


def runtime_of(sandbox: dict) -> dict:
    """The runtime facts of a sandbox detail, or an empty map when the runner is away."""
    runtime = sandbox.get("runtime")
    return runtime if isinstance(runtime, dict) else {}


def container_ids(sandbox_id: str) -> tuple[str, str]:
    """(runtime id, container name) of a sandbox, as the runner reports them."""
    runtime = runtime_of(resolve_sandbox(sandbox_id))
    return str(runtime.get("id") or ""), str(runtime.get("container_name") or "")


# ---------------------------------------------------------------------------
# The launcher probe: what the agent process will really see
# ---------------------------------------------------------------------------


def probe_script(agent: str) -> str:
    """A shell script that runs the launcher against a stub and reports its environment.

    The launcher reads the mode file and strips the gateway variables itself
    (ADR 0055), so reading the container environment would answer the wrong
    question: in subscription mode it keeps those variables on purpose. The stub
    prints whether a key is set and the value of the base URL, which is a URL.
    """
    keys = GATEWAY_KEYS.get(agent, [])
    base_key = BASE_URL_KEY.get(agent, "")
    lines = [
        "set -u",
        f'agent={shlex.quote(agent)}',
        'if [ ! -x "$HOME/.nestbox/bin/$agent" ]; then echo "probe: launcher missing"; exit 2; fi',
        'd=$(mktemp -d 2>/dev/null) || { echo "probe: no temp dir"; exit 1; }',
        'trap \'rm -rf "$d"\' EXIT',
        'cat > "$d/$agent" <<\'STUB\'',
        "#!/bin/sh",
    ]
    for key in keys:
        if key == base_key:
            lines.append(f'if [ -n "${{{key}-}}" ]; then echo "{key}=${{{key}}}"; else echo "{key}=unset"; fi')
        else:
            lines.append(f'if [ -n "${{{key}-}}" ]; then echo "{key}=set"; else echo "{key}=unset"; fi')
    lines += [
        "STUB",
        'chmod +x "$d/$agent"',
        'PATH="$d:$PATH" "$HOME/.nestbox/bin/$agent" 2>&1',
    ]
    return "\n".join(lines) + "\n"


def launcher_environment(sandbox_id: str, agent: str) -> tuple[dict[str, str] | None, str]:
    """Run the launcher probe once; returns (keys it saw, failure text)."""
    code, output = exec_in(sandbox_id, probe_script(agent))
    if code is None:
        return None, f"the exec route did not answer: {output}"
    if code != 0:
        return None, f"the launcher probe exited {code}: {output[:200]}"
    seen: dict[str, str] = {}
    for line in output.splitlines():
        name, _, value = line.strip().partition("=")
        if name in GATEWAY_KEYS.get(agent, []):
            seen[name] = value
    return seen, ""


def credential_state(agent: str, seen: dict[str, str]) -> str:
    """`set` when a credential key arrived, `unset` when none did, `unknown` when the agent carries none."""
    keys = [key for key in GATEWAY_KEYS.get(agent, []) if key in TOKEN_KEYS]
    if not keys:
        return "unknown"
    return "set" if any(seen.get(key) == "set" for key in keys) else "unset"


# ---------------------------------------------------------------------------
# The one place that changes box state
# ---------------------------------------------------------------------------


def switch(sandbox_id: str, agent: str, mode: str) -> tuple[int, object]:
    """Switch one agent, always with the restart policy `idle`."""
    return api(f"/sandboxes/{sandbox_id}/agents/{agent}/auth", "PUT", {"mode": mode, "restart": "idle"})


def switch_name(from_mode: str, to_mode: str) -> str:
    """A stable assertion name for one switch."""
    return f"switch {from_mode} -> {to_mode}"


# ---------------------------------------------------------------------------
# The API log
# ---------------------------------------------------------------------------


def docker_output(arguments: list[str], timeout: int = 60) -> str:
    """Run one Docker command through `--docker`; empty text when it is out of reach."""
    global DOCKER_UNREACHABLE
    if DOCKER_UNREACHABLE:
        return ""
    command = shlex.split(DOCKER) + arguments
    try:
        done = subprocess.run(command, capture_output=True, text=True, timeout=timeout)
    except (FileNotFoundError, subprocess.TimeoutExpired, OSError):
        DOCKER_UNREACHABLE = True
        return ""
    if done.returncode != 0:
        DOCKER_UNREACHABLE = True
        return ""
    # stderr is dropped on purpose: it is the one place a token could appear.
    return ANSI.sub("", done.stdout or "")


def policy_pushes(sandbox_name: str, since: int) -> tuple[list[str], list[str]]:
    """The API log lines since `since` that name this sandbox's policy push.

    Returns (pushed lines, refused lines); both ANSI-free and free of the value of
    anything, because the line only carries the sandbox name and counters.
    """
    text = docker_output(["logs", "--since", str(since), API_CONTAINER])
    markers = (f"sandbox={sandbox_name}", f'sandbox="{sandbox_name}"')
    pushed: list[str] = []
    refused: list[str] = []
    for line in text.splitlines():
        if not any(marker in line for marker in markers):
            continue
        if "pushed the OpenShell policy" in line:
            pushed.append(line.strip())
        elif "could not push the OpenShell policy" in line:
            refused.append(line.strip()[:240])
    return pushed, refused


def wait_for_push(sandbox_name: str, since: int) -> tuple[bool, str]:
    """Poll the API log until the sandbox's policy push shows up, or the wait runs out."""
    started = time.time()
    last = "no push line in the control API log"
    while time.time() - started < POLICY_WAIT_SECONDS:
        pushed, refused = policy_pushes(sandbox_name, since)
        if pushed:
            return True, pushed[-1]
        if refused:
            return False, refused[-1]
        if DOCKER_UNREACHABLE:
            break
        time.sleep(3)
    return False, last


# ---------------------------------------------------------------------------
# The gateway completion
# ---------------------------------------------------------------------------


def completion_script(agent: str, model: str) -> str:
    """A shell script that sends one tiny completion the way the agent is started.

    It runs the real launcher with a stub of the agent's name first on ``PATH``, so
    the request leaves with exactly the environment the agent gets: the mode file
    decides whether the gateway variables survive, and the launcher carries the
    model endpoint this runtime can reach (ADR 0055; the Docker address is ADR 0069).
    Reading the endpoint from the launcher is the point: what an agent can reach is
    what its launcher hands it, not what some file further down says.

    The credential and the endpoint are read inside the container, so neither
    crosses into the API call, into the command text or into this script's output.
    Only the HTTP status, the first line of a refusal and, when present, the
    response's usage block are printed.
    """
    base_key = BASE_URL_KEY.get(agent, "ANTHROPIC_BASE_URL")
    body = '{"model":"%s","max_tokens":1,"messages":[{"role":"user","content":"ping"}]}' % model
    stub = [
        "#!/bin/sh",
        f'base="${{{base_key}-}}"',
        'token="${ANTHROPIC_AUTH_TOKEN-}"',
        '[ -n "$token" ] || token="${ANTHROPIC_API_KEY-}"',
        '[ -n "$token" ] || token="${OPENAI_API_KEY-}"',
        'if [ -z "$base" ]; then echo "result=no-endpoint"; exit 3; fi',
        'if [ -z "$token" ]; then echo "result=no-credential"; exit 4; fi',
        f"body={shlex.quote(body)}",
        "out=$(curl -sS --noproxy '*' --max-time 90 -o /tmp/nb-agent-mode.out -w '%{http_code}' "
        '-H "content-type: application/json" -H "x-api-key: $token" -d "$body" "$base/v1/messages" 2>&1) '
        '|| { echo "result=curl-failed"; exit 5; }',
        'echo "result=http-$out"',
        'case "$out" in 2*) ;; *) printf \'reason=\'; head -c 160 /tmp/nb-agent-mode.out 2>/dev/null | tr -d \'\\n\'; echo ;; esac',
        'grep -o \'"usage"[^}]*}\' /tmp/nb-agent-mode.out 2>/dev/null | head -1',
        'rm -f /tmp/nb-agent-mode.out',
    ]
    lines = [
        "set -u",
        f'agent={shlex.quote(agent)}',
        'if [ ! -x "$HOME/.nestbox/bin/$agent" ]; then echo "result=no-launcher"; exit 2; fi',
        'd=$(mktemp -d 2>/dev/null) || { echo "result=no-temp-dir"; exit 1; }',
        "trap 'rm -rf \"$d\"' EXIT",
        'cat > "$d/$agent" <<\'STUB\'',
    ]
    lines += stub
    lines += [
        "STUB",
        'chmod +x "$d/$agent"',
        'PATH="$d:$PATH" "$HOME/.nestbox/bin/$agent"',
    ]
    return "\n".join(lines) + "\n"


def send_completion(sandbox_id: str, agent: str, model: str) -> tuple[int | None, str]:
    """Send the tiny completion inside the sandbox; returns (exit code, output)."""
    return exec_in(sandbox_id, completion_script(agent, model), timeout_seconds=120)


# ---------------------------------------------------------------------------
# Scene 1: what this sandbox and this token can answer
# ---------------------------------------------------------------------------


def scene_basics(asked: str) -> tuple[str, str, str]:
    """Check 1: environment, sandbox, modes and the offered models.

    Returns (sandbox id, sandbox name, pack key); empty strings when the run cannot
    continue.
    """
    scene("1. Sandbox, Modi und angebotene Modelle")
    status, me = api("/auth/me")
    acting = str(me.get("environment_id") or "") if isinstance(me, dict) else ""
    in_tenant = not ENVIRONMENT or acting.lower() == ENVIRONMENT.lower()
    if not check("environment", status == 200 and bool(acting) and in_tenant,
                 f"the token acts in {acting or 'no data center'}",
                 f"HTTP {status}: /auth/me must name the data center: {describe(me)}"
                 if status != 200 or not acting else
                 f"the token acts in {acting}, but --environment asks for {ENVIRONMENT}; "
                 "stopped instead of grading the wrong data center"):
        return "", "", ""

    detail = resolve_sandbox(asked)
    sandbox_id = str(detail.get("id") or "")
    name = str(detail.get("name") or "")
    pack = str(detail.get("pack_key") or "")
    if not check("sandbox", bool(sandbox_id), f"{name} ({sandbox_id[:8]}, pack {pack})",
                 f"no sandbox named or numbered {asked!r} in this data center"):
        return "", "", ""
    check("sandbox running", str(detail.get("status")) == "running", f"{name} is running",
          f"{name} is {detail.get('status')!r}; a switch only reaches a running sandbox")

    modes, modes_status = modes_of(sandbox_id)
    if modes:
        check("modes", True, f"{name} reports {sorted(modes.items())}")
    else:
        skip("modes", f"{name} (pack {pack}) reports no switchable agent (HTTP {modes_status}); "
                       "only claude, codex and opencode have a sign-in mode to switch")
        skip("models offered", "no switchable agent, so there is no gateway completion to route")
        return sandbox_id, name, pack

    rows, offered_status = offered_models(sandbox_id)
    omniroute = [row for row in rows if "omniroute" in str(row.get("profile_name") or "").lower()]
    models = [str(model) for row in omniroute for model in row.get("models") or []]
    names = [str(row.get("profile_name")) for row in rows]
    check("models offered", bool(models),
          f"omniroute offers {len(models)} model(s), first {models[0]}" if models else "",
          f"HTTP {offered_status} listed {names}; none is omniroute with a non-empty model list "
          f"({describe(rows)[:160]})")
    return sandbox_id, name, pack


def pick_agent(modes: dict[str, str], asked: str) -> str:
    """The agent this run switches: `--agent`, else claude, else the first listed."""
    if asked:
        return asked if asked in modes else ""
    for candidate in ("claude", "opencode", "codex"):
        if candidate in modes and GATEWAY_KEYS.get(candidate):
            return candidate
    return next(iter(modes), "")


def login_path(agent: str) -> str:
    """The command that signs one agent in, as a person would type it."""
    return LOGIN_COMMAND.get(agent, f"{agent} auth login")


def account_name(account: object) -> str:
    """The account as a sentence can use it, or a neutral word when it names none.

    The probe says "signed in" when the agent's own status command confirms a login
    but does not say who; printing "signed in as signed in" is noise, not evidence.
    """
    if isinstance(account, str):
        name = account.strip()
        if name and name.lower() not in ("signed in", "an account"):
            return name
    return "an account"


def prompt_script(agent: str) -> str:
    """A shell script that asks the real agent one tiny question through its launcher.

    A subscription agent has no gateway credential to send to a stub: its answer
    comes from the account stored in the sandbox. The launcher is used on purpose,
    so the mode that is being asserted is the mode that runs.
    """
    arguments = PROMPT_ARGUMENTS.get(agent)
    quoted = " ".join(shlex.quote(argument) for argument in arguments or [])
    return "\n".join([
        "set -u",
        f'agent={shlex.quote(agent)}',
        'if [ ! -x "$HOME/.nestbox/bin/$agent" ]; then echo "prompt=no-launcher"; exit 2; fi',
        'cd "$HOME" || exit 1',
        f'out=$("$HOME/.nestbox/bin/$agent" {quoted} 2>&1)',
        'status=$?',
        'printf "prompt-exit=%s\\n" "$status"',
        'printf "%s\\n" "$out" | tail -c 1600',
        'exit "$status"',
        "",
    ])


def agent_login_state(sandbox_id: str, agent: str) -> tuple[bool | None, str | None, str]:
    """(signed_in, account, failure) for one agent of the control summary."""
    summary, status = control_summary(sandbox_id)
    agents = summary.get("agents") if isinstance(summary.get("agents"), list) else []
    named = next((entry for entry in agents if isinstance(entry, dict) and entry.get("agent") == agent), None)
    if not isinstance(named, dict):
        return None, None, f"the control summary names no {agent} (HTTP {status})"
    signed = named.get("signed_in")
    return (signed if isinstance(signed, bool) else None), named.get("account"), ""


# ---------------------------------------------------------------------------
# Scene 2: one mode, asserted from four sides
# ---------------------------------------------------------------------------


def assert_mode(sandbox_id: str, name: str, agent: str, mode: str) -> None:
    """Assert one mode on the mode file, env.sh, the launcher and the control summary."""
    file_code, file_text = exec_in(sandbox_id, f'cat "$HOME/.nestbox/mode/{agent}" 2>/dev/null')
    check(f"mode file ({mode})", file_code == 0 and file_text.strip() == mode,
          f"~/.nestbox/mode/{agent} reads {file_text.strip()}",
          f"~/.nestbox/mode/{agent} reads {file_text.strip()!r}, expected {mode!r}")

    env_code, env_text = exec_in(sandbox_id, 'cat "$HOME/.nestbox/env.sh" 2>/dev/null')
    gateway_keys = GATEWAY_KEYS.get(agent, [])
    leaked = [key for key in gateway_keys if re.search(rf"\b{re.escape(key)}=", env_text or "")]
    check(f"env.sh ({mode})", env_code == 0 and not leaked,
          "env.sh carries the proxy and the trust bundle, no gateway credential",
          f"env.sh assigns {leaked or 'nothing, but the file could not be read'}; a credential belongs in the "
          "environment or the agent's own config, never in a file the launcher sources (ADR 0055)")

    seen, failure = launcher_environment(sandbox_id, agent)
    base_key = BASE_URL_KEY.get(agent, "")
    if seen is None:
        check(f"launcher environment ({mode})", False, "", f"the launcher probe failed: {failure}")
    elif credential_state(agent, seen) == "unknown":
        skip(f"launcher environment ({mode})",
             f"{agent} carries no gateway key the launcher strips, so the probe proves nothing")
    elif mode == "gateway":
        base = seen.get(base_key, "unset") if base_key else "unset"
        routed = f"/s/{name}/" in base
        check(f"launcher environment ({mode})", credential_state(agent, seen) == "set" and routed,
              f"credential set, {base_key}={base} (the accounting proxy route for {name})",
              f"credential {credential_state(agent, seen)}, {base_key}={base}; expected a credential and a base "
              f"URL routed through the accounting proxy as /s/{name}/…")
    else:
        base = seen.get(base_key, "unset") if base_key else "unset"
        check(f"launcher environment ({mode})", credential_state(agent, seen) == "unset" and base == "unset",
              f"the launcher strips all {len(gateway_keys)} gateway keys, {base_key} unset",
              f"credential {credential_state(agent, seen)}, {base_key}={base}; the launcher must strip both in "
              "subscription mode")

    summary, summary_status = control_summary(sandbox_id)
    agents = summary.get("agents") if isinstance(summary.get("agents"), list) else []
    named = next((entry for entry in agents if isinstance(entry, dict) and entry.get("agent") == agent), None)
    check(f"control summary ({mode})", isinstance(named, dict) and named.get("mode") == mode,
          f"the control summary names {agent} = {mode}",
          f"HTTP {summary_status}; the control summary names {agent} = "
          f"{named.get('mode') if isinstance(named, dict) else 'nothing'}, expected {mode} "
          f"(errors: {describe(summary.get('errors'))[:120]})")


def assert_subscription_login(sandbox_id: str, agent: str) -> None:
    """Say whether the subscription mode has a login, and name the way to get one.

    A subscription without a login is not a bug in the switch: it is a state the
    console must name, with the command that ends it. A silent "switched" here is
    what makes the next prompt look like a network failure.
    """
    signed, account, failure = agent_login_state(sandbox_id, agent)
    path = login_path(agent)
    inside = " (or `/login` inside Claude Code)" if agent == "claude" else ""
    if signed is False:
        check("subscription login", False, "",
              f"not signed in; sign in with `{path}` in the sandbox{inside} and rerun. "
              "The switch itself worked, but a subscription cannot answer without its own login")
    elif signed is True:
        check("subscription login", True, f"signed in as {account_name(account)}", "")
    else:
        skip("subscription login",
             f"the login probe did not answer ({failure or 'no signed_in value'}), so this run cannot say "
             f"whether {agent} is signed in; sign in with `{path}` if the next prompt is refused")


def assert_subscription_prompt(sandbox_id: str, agent: str) -> None:
    """Ask the real agent one tiny question in subscription mode.

    The gateway mode's completion goes through the launcher with a stub and the
    gateway credential; a subscription has no such credential, so only the agent
    itself can answer. Missing login is a SKIP with the login path, never a FAIL
    that leaves the reader guessing.
    """
    signed, _, failure = agent_login_state(sandbox_id, agent)
    path = login_path(agent)
    if signed is False:
        skip("prompt (subscription)",
             f"not signed in; sign in with `{path}` in the sandbox, then rerun (the mode is kept)")
        return
    if signed is None:
        skip("prompt (subscription)",
             f"the login probe did not answer ({failure or 'no signed_in value'}); sign in with `{path}` if needed")
        return
    if agent not in PROMPT_ARGUMENTS:
        skip("prompt (subscription)", f"this script has no non-interactive prompt for {agent}")
        return
    code, output = exec_in(sandbox_id, prompt_script(agent), timeout_seconds=180)
    answered = code == 0 and "prompt-exit=0" in (output or "")
    answer = ""
    for line in (output or "").splitlines():
        if line.strip() and not line.startswith("prompt-exit="):
            answer = line.strip()[:120]
            break
    check("prompt (subscription)", answered,
          f"{agent} answered a tiny prompt{(': ' + answer) if answer else ''}",
          f"the {agent} prompt exited {code}: {(output or '')[:200]}; a signed-in subscription must answer")


def assert_policy_push(name: str, container_name: str, mode: str, since: int) -> None:
    """Assert that the switch made the control plane push the OpenShell policy again."""
    if not container_name.startswith("openshell-default--"):
        skip(f"openshell policy ({mode})",
             f"{name} runs on Docker ({container_name or 'no container seen'}), so there is no OpenShell policy to push")
        return
    pushed, why = wait_for_push(name, since)
    if not pushed and DOCKER_UNREACHABLE:
        skip(f"openshell policy ({mode})",
             f"the API log could not be read through --docker {DOCKER!r} (try --docker 'sudo -n docker')")
        return
    check(f"openshell policy ({mode})", pushed, why,
          f"no 'pushed the OpenShell policy sandbox={name}' line in {API_CONTAINER} within "
          f"{POLICY_WAIT_SECONDS} s: {why}")


# ---------------------------------------------------------------------------
# Scene 3: the usage row behind a gateway completion
# ---------------------------------------------------------------------------


def refusal(output: str) -> str:
    """The gateway's reason for refusing one completion, with any key masked.

    The reason is what makes a failure readable ("weekly usage limit", "cooling
    down") instead of one number. Error bodies are vendor text, so a key-shaped
    run of characters is masked before it can reach a terminal or a report.
    """
    for line in (output or "").splitlines():
        if line.startswith("reason="):
            return re.sub(r"sk-[A-Za-z0-9_-]{8,}", "sk-<redacted>", line[len("reason="):])[:120]
    return ""


def dropped_row_reason() -> str:
    """The last row the accounting proxy could not record, in its own words.

    Read only when the row is missing: it separates a slow report from a refused
    row, which is the difference between waiting another minute and a bug.
    """
    text = docker_output(["logs", "--tail", "200", ACCOUNTING_CONTAINER])
    lines = [line.strip() for line in text.splitlines() if "accounting row dropped" in line]
    return lines[-1][:160] if lines else ""


def scene_completion(sandbox_id: str, agent: str, pack: str) -> None:
    """Check 3: one tiny completion in gateway mode leaves an accounting row behind."""
    scene("3. Eine winzige Completion im Gateway-Modus")
    if pack not in INFERENCE_PACKS:
        skip("completion", f"pack {pack!r} receives no inference environment, so gateway mode has no endpoint")
        skip("usage row", f"pack {pack!r} receives no inference environment")
        return
    before, _ = usage_requests(sandbox_id)
    if before is None:
        skip("completion", "the usage report did not answer, so a row could not be attributed")
        skip("usage row", "the usage report did not answer")
        return
    models = candidate_models(sandbox_id)
    if not models:
        skip("completion", "no granted and no offered model to ask for")
        skip("usage row", "no model to ask for")
        return

    # A gateway lists whole plans at the front of its catalogue, and today the first
    # five models all answer 429 from one exhausted plan. Asking five models of one
    # plan measures that plan, not the route, so at most one model per provider is
    # tried, in the order the gateway lists them. Every refusal is printed with its
    # reason, so an expired plan is visible instead of hidden behind a retry.
    answered = ""
    output = ""
    reason = ""
    providers: list[str] = []
    attempts = 0
    for model in models:
        if attempts >= MODEL_ATTEMPTS:
            break
        provider = model.split("/", 1)[0]
        if provider in providers:
            continue
        providers.append(provider)
        attempts += 1
        code, output = send_completion(sandbox_id, agent, model)
        if re.search(r"result=http-2\d\d", output or ""):
            answered = model
            break
        reason = refusal(output) or (output.splitlines()[0] if output else f"exit {code}")
        print(f"  {model}: {reason}")
    status = next((line for line in (output or "").splitlines() if line.startswith("result=")), "no result")
    check("completion", bool(answered),
          f"{answered} answered {status} on attempt {attempts} of at most {MODEL_ATTEMPTS}, one model per provider",
          f"none of {attempts} model(s) from {len(providers)} provider(s) answered 2xx; the last said {reason or status}")
    if not answered:
        skip("usage row", "no completion answered 2xx, so no row could be attributed to it")
        return

    started = time.time()
    after, rows = before, []
    while time.time() - started < USAGE_WAIT_SECONDS:
        after, rows = usage_requests(sandbox_id)
        if after is not None and after > before:
            break
        time.sleep(5)
    hit = [row for row in rows if int(row.get("requests") or 0) > 0]
    dropped = "" if after is not None and after > before else dropped_row_reason()
    check("usage row", after is not None and after > before and bool(hit),
          f"the sandbox's request count rose {before} -> {after} "
          f"(rows: {[(row.get('key'), row.get('requests')) for row in hit][:3]})",
          f"the sandbox's request count stayed {before} for {USAGE_WAIT_SECONDS} s; no accounting row for this "
          f"sandbox ({len(rows)} row(s) seen)"
          + (f"; the proxy dropped the row: {dropped}" if dropped else ""))


# ---------------------------------------------------------------------------
# The run
# ---------------------------------------------------------------------------


def verdict() -> int:
    """Print the tally and the failure list, and return the exit code."""
    print(f"\npassed {len(PASSED)}, skipped {len(SKIPPED)}, failed {len(FAILURES)}")
    for line in FAILURES:
        print(f"  FAIL {line}")
    return 1 if FAILURES else 0


def main() -> int:
    """Parse the arguments, run the sequence, undo the switches, print the verdict."""
    global BASE, TOKEN, ENVIRONMENT, DOCKER
    parser = argparse.ArgumentParser(description="Acceptance of a switchable agent sign-in mode.")
    parser.add_argument("--base", default=DEFAULT_BASE)
    parser.add_argument("--token", required=True, help="Admin bearer token.")
    parser.add_argument("--environment", default="", help="Data center uuid; sent as x-nestbox-environment.")
    parser.add_argument("--sandbox", required=True, help="Sandbox name or uuid with a switchable agent.")
    parser.add_argument(
        "--agent",
        default="",
        help="claude, codex or opencode; run once per agent. Default is the sandbox's claude.",
    )
    parser.add_argument(
        "--docker",
        default="docker",
        help="How to reach the Docker CLI for the API log, e.g. 'sudo -n docker' or an 'ssh ... sudo -n docker' prefix.",
    )
    arguments = parser.parse_args()
    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token.strip()
    ENVIRONMENT = arguments.environment.strip()
    DOCKER = arguments.docker.strip() or "docker"
    target = f" (data center {ENVIRONMENT})" if ENVIRONMENT else ""
    print(f"Agent sign-in acceptance against {BASE}{target}")

    sandbox_id, name, pack = scene_basics(arguments.sandbox)
    if not sandbox_id:
        print("\nstopped: no sandbox to switch, the later assertions would prove nothing")
        return verdict()

    modes, _ = modes_of(sandbox_id)
    agent = pick_agent(modes, arguments.agent)
    if not agent:
        if not modes and not arguments.agent:
            # A tool image such as hermes has no agent whose sign-in can be
            # switched. That is a clean skip, not a quiet pass: the run says what
            # it could not grade, and the other sandboxes are graded normally.
            skip("agent", f"{name} (pack {pack}) has no switchable agent; nothing to switch")
            print("\nstopped: no switchable agent on this sandbox, the mode assertions do not apply")
            return verdict()
        check("agent", False, "",
              f"{arguments.agent or 'claude'} is not a switchable agent of {name} (it reports {sorted(modes)})")
        print("\nstopped: no agent to switch")
        return verdict()
    start_mode = modes.get(agent, "")
    check("agent", start_mode in MODES, f"{agent}, starting in {start_mode}",
          f"{agent} reports {start_mode!r}, expected one of {MODES}")

    container, container_name = container_ids(sandbox_id)
    switched = False
    try:
        scene("2. gateway -> subscription -> gateway")
        for mode in ("gateway", "subscription", "gateway"):
            since = int(time.time()) - 2
            current = modes_of(sandbox_id)[0].get(agent, "?")
            status, payload = switch(sandbox_id, agent, mode)
            switched = True
            if not check(switch_name(current, mode), status == 200, f"HTTP 200, {agent} is now {mode}",
                         f"HTTP {status}: {describe(payload)}"):
                continue
            listed = next((entry for entry in payload if isinstance(entry, dict) and entry.get("agent") == agent),
                          None)
            # This is the answer the AgentsCard re-renders after the segmented
            # control is clicked: the same PUT, the same list body. A stale mode
            # here is a switch that looks clicked but changed nothing.
            check(f"switch smoke ({mode})", isinstance(listed, dict) and listed.get("mode") == mode,
                  f"the switch answer names {agent} = {mode}",
                  f"the switch answer names {agent} = {listed.get('mode') if isinstance(listed, dict) else 'nothing'}")
            assert_mode(sandbox_id, name, agent, mode)
            if mode == "subscription":
                assert_subscription_login(sandbox_id, agent)
                assert_subscription_prompt(sandbox_id, agent)
            now_container, now_name = container_ids(sandbox_id)
            check(f"container kept ({mode})", not container or now_container == container,
                  f"{name} kept container {container[:12] if container else 'unknown'}",
                  f"{name} changed container {container[:12]} -> {now_container[:12]}; a mode change is a file the "
                  "launcher reads, not a new container (ADR 0055)")
            container_name = now_name or container_name
            assert_policy_push(name, container_name, mode, since)

        scene_completion(sandbox_id, agent, pack)
    finally:
        if switched:
            current = modes_of(sandbox_id)[0].get(agent, "?")
            if current != start_mode:
                scene("4. Undo")
                status, payload = switch(sandbox_id, agent, start_mode)
                check(switch_name(current, start_mode), status == 200,
                      f"HTTP 200, {agent} is back in {start_mode}",
                      f"HTTP {status}: {describe(payload)}; the run must end in the mode it started in")
                modes_now, _ = modes_of(sandbox_id)
                check(f"restored ({start_mode})", modes_now.get(agent) == start_mode,
                      f"{agent} is back in {start_mode}",
                      f"{agent} is in {modes_now.get(agent)!r}, expected {start_mode!r}")

    return verdict()


if __name__ == "__main__":
    sys.exit(main())
