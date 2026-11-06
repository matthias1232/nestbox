#!/usr/bin/env python3
"""Acceptance of the SSH and SFTP access path of one sandbox, from a dev host.

    python3 deploy/scripts/acceptance-access.py \\
        --base http://192.168.55.50:8080 --token <ADMIN_BEARER_TOKEN> \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --sandbox desktop-01

The run proves the parts a person actually uses, on the live box, with the real
clients rather than through the API alone:

1. the door answers, and the fingerprint the panel shows is the one a client
   sees on its first-connect prompt;
2. the downloaded `.ppk` is a PuTTY v3 key file that `puttygen -L` reads (or, on
   a host without puttygen, one whose header and MAC length are checked);
3. the downloaded `.pem` opens a shell: `ssh … echo ok` prints `ok`;
4. a temporary user name and password opens the same shell through `sshpass`;
5. `sftp` puts a file into the sandbox and gets it back byte for byte — the way
   WinSCP and FileZilla copy files.

The script changes state on purpose: it downloads the one-time key (rotating it
first only if it was already downloaded) and it issues and revokes a temporary
login, because the one-time download cannot be proved without spending it. Every
line it prints names a fact, never a secret; the password a temporary login
answers with is used and dropped.

Exit code 0 when every step that could run held, 1 otherwise. A step whose tool
is missing on this host prints `SKIP` with the reason and does not fail the run.
"""
from __future__ import annotations

import argparse
import json
import os
import pathlib
import secrets
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
DEFAULT_ENVIRONMENT = "00000000-0000-0000-0000-000000000002"
CALL_TIMEOUT = 60

BASE = DEFAULT_BASE
TOKEN = ""
ENVIRONMENT = DEFAULT_ENVIRONMENT

PASSED: list[str] = []
FAILURES: list[str] = []
SKIPPED: list[str] = []


# ---------------------------------------------------------------------------
# Lines the operator reads
# ---------------------------------------------------------------------------

def check(name: str, condition: bool, detail: str = "") -> bool:
    """One assertion: a PASS line, or a FAIL line that says what was seen."""
    if condition:
        PASSED.append(name)
        print(f"PASS  {name}")
    else:
        FAILURES.append(name)
        print(f"FAIL  {name}{(': ' + detail) if detail else ''}")
    return condition


def skip(name: str, why: str) -> None:
    """One step this host cannot run, and the reason, so it is not silent."""
    SKIPPED.append(name)
    print(f"SKIP  {name}: {why}")


def note(text: str) -> None:
    """A fact worth printing that is not itself an assertion."""
    print(f"      {text}")


# ---------------------------------------------------------------------------
# The API
# ---------------------------------------------------------------------------

def api(path: str, method: str = "GET", body: object | None = None, timeout: int = CALL_TIMEOUT) -> tuple[int, object]:
    """One call under /api/v1; returns (status, parsed body). HTTP errors are answers."""
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(
        BASE + "/api/v1" + path,
        data=data,
        method=method,
        headers={
            "authorization": f"Bearer {TOKEN}",
            "x-nestbox-environment": ENVIRONMENT,
            "accept": "application/json",
            "content-type": "application/json",
        },
    )
    try:
        with urllib.request.urlopen(request, timeout=timeout) as answer:
            payload = answer.read()
            status = answer.status
    except urllib.error.HTTPError as error:
        return error.code, _parsed(error.read())
    except urllib.error.URLError as error:
        raise SystemExit(f"the API at {BASE} is not reachable: {error.reason}") from error
    return status, _parsed(payload)


def _parsed(payload: bytes) -> object:
    try:
        return json.loads(payload or b"null")
    except json.JSONDecodeError:
        return {"raw": payload[:200].decode("utf-8", "replace")}


def describe(payload: object) -> str:
    """A short, secret-free rendering of a body for a FAIL line."""
    text = payload if isinstance(payload, str) else json.dumps(payload, ensure_ascii=True, sort_keys=True)
    return text[:200]


def resolve_sandbox(reference: str) -> tuple[str, str] | None:
    """The sandbox id and name, from an id or a name."""
    try:
        uuid.UUID(reference)
        return reference, reference
    except ValueError:
        pass
    status, payload = api("/sandboxes?limit=200")
    if status != 200 or not isinstance(payload, dict):
        note(f"listing sandboxes answered HTTP {status}: {describe(payload)}")
        return None
    for row in payload.get("items") or []:
        if row.get("name") == reference:
            return str(row["id"]), str(row["name"])
    return None


# ---------------------------------------------------------------------------
# SSH and SFTP on this host
# ---------------------------------------------------------------------------

def ssh_options() -> list[str]:
    """The options every client here uses: no prompt, no known_hosts write.

    The host key is checked by comparing the API's fingerprint with what the
    server presents (step 1), not by trusting a file this script would have to
    create. A throwaway known-hosts file keeps an operator's own file untouched.
    """
    return [
        "-o", "StrictHostKeyChecking=no",
        "-o", "UserKnownHostsFile=/dev/null",
        "-o", "LogLevel=ERROR",
        "-o", "ConnectTimeout=10",
    ]


def client(host: str, port: int | None = None) -> str:
    """`host` as a dial address; a bare IPv6 literal needs its brackets."""
    return f"[{host}]" if ":" in host and not host.startswith("[") else host


def run(argv: list[str], input_text: str | None = None, timeout: int = 60) -> subprocess.CompletedProcess:
    """Run one client and return it, never raising on a non-zero exit."""
    try:
        return subprocess.run(  # noqa: S603 - fixed argv built here, no shell
            argv,
            input=None if input_text is None else input_text.encode(),
            capture_output=True,
            timeout=timeout,
            check=False,
        )
    except subprocess.TimeoutExpired as expired:
        return subprocess.CompletedProcess(argv, 124, expired.stdout or b"", b"timed out")


def text(value: bytes | None) -> str:
    return (value or b"").decode("utf-8", "replace").strip()


def validate_ppk(path: pathlib.Path, expected_fingerprint: str = "") -> tuple[bool, str]:
    """Check the file as a PPK v3 key, with puttygen when this host has it.

    PuTTY's own tool is the only authority on the format, so it is used first.
    Without it the structure is checked strictly enough to catch a wrong header,
    a missing MAC or a MAC of the wrong length — the three ways this file could
    be silently broken.
    """
    content = path.read_text(encoding="utf-8", errors="replace")
    lines = content.splitlines()
    if not lines or not lines[0].startswith("PuTTY-User-Key-File-3: ssh-ed25519"):
        return False, f"first line is {lines[0] if lines else 'empty'!r}, not a v3 ed25519 header"
    if "Encryption: none" not in lines:
        return False, "the file does not say Encryption: none"
    mac = next((line for line in lines if line.startswith("Private-MAC: ")), "")
    if len(mac.removeprefix("Private-MAC: ")) != 64:
        return False, "Private-MAC is missing or not 64 hex characters"

    puttygen = shutil.which("puttygen")
    if puttygen:
        done = run([puttygen, str(path), "-L"])
        public = text(done.stdout)
        if done.returncode != 0 or not public.startswith("ssh-ed25519 "):
            return False, f"puttygen -L answered {done.returncode}: {text(done.stderr)[:160]}"
        listed = run([puttygen, str(path), "-l"])
        fingerprint = next((field for field in text(listed.stdout).split() if field.startswith("SHA256:")), "")
        if expected_fingerprint and fingerprint != expected_fingerprint:
            return False, f"puttygen reads {fingerprint}, the API says {expected_fingerprint}"
        return True, f"puttygen reads {fingerprint or public.split()[1][:24]}"
    return True, "header and MAC length (puttygen is not installed here)"


def key_fingerprint_of(path: pathlib.Path) -> str:
    """The SHA256 fingerprint of a private key file, as the API reports it."""
    done = run(["ssh-keygen", "-lf", str(path)])
    return next((field for field in text(done.stdout).split() if field.startswith("SHA256:")), "")


# ---------------------------------------------------------------------------
# The steps
# ---------------------------------------------------------------------------

def step_connect(sandbox_id: str) -> dict | None:
    """Read how to reach the sandbox; every later step needs these numbers."""
    status, payload = api(f"/sandboxes/{sandbox_id}/connect")
    if status != 200 or not isinstance(payload, dict):
        check("connect-info", False, f"HTTP {status}: {describe(payload)}")
        return None
    ports = payload.get("ports") or []
    ssh_port = next((port for port in ports if port.get("purpose") == "ssh"), None)
    host = payload.get("host")
    ok = check(
        "connect-info",
        bool(host and ssh_port and ssh_port.get("public_port")),
        f"host={host} ssh_port={(ssh_port or {}).get('public_port')} hint={payload.get('hint')}",
    )
    if not ok:
        return None
    note(f"host {host}, ssh port {ssh_port['public_port']}, user {payload.get('ssh_user')}")
    return payload


def step_host_key(sandbox_id: str, host: str, port: int) -> None:
    """The fingerprint the panel shows is the one the server presents."""
    status, payload = api(f"/sandboxes/{sandbox_id}/ssh-access")
    shown = payload.get("host_key_fingerprint") if isinstance(payload, dict) else None
    if status != 200:
        check("host-key-in-api", False, f"HTTP {status}: {describe(payload)}")
        return
    check("host-key-in-api", bool(shown), "the runner reported no host key fingerprint")

    keyscan = shutil.which("ssh-keyscan")
    if not keyscan or not shutil.which("ssh-keygen"):
        skip("host-key-matches", "ssh-keyscan or ssh-keygen is not installed here")
        return
    scan = run([keyscan, "-T", "5", "-p", str(port), client(host, port)])
    if scan.returncode != 0 or not scan.stdout:
        check("host-key-matches", False, f"ssh-keyscan answered {scan.returncode}")
        return
    listing = run(["ssh-keygen", "-lf", "-"], input_text=scan.stdout.decode("utf-8", "replace"))
    seen = next((field for field in text(listing.stdout).split() if field.startswith("SHA256:")), "")
    check(
        "host-key-matches",
        bool(shown) and seen == shown,
        f"api says {shown}, the door presents {seen or 'nothing readable'}",
    )


def step_keys(sandbox_id: str, info: dict, workdir: pathlib.Path) -> tuple[pathlib.Path | None, str]:
    """Download the key as .ppk and as .pem, rotating only when it is spent."""
    key_state = info.get("key") or {}
    if not key_state.get("downloadable"):
        status, payload = api(f"/sandboxes/{sandbox_id}/ssh-key/rotate", "POST")
        check("key-rotate", status in (200, 201), f"HTTP {status}: {describe(payload)}")
        if status not in (200, 201):
            return None, ""

    status, payload = api(f"/sandboxes/{sandbox_id}/ssh-key/download?format=ppk")
    if status != 200 or not isinstance(payload, dict) or not payload.get("putty_key"):
        check("key-download-ppk", False, f"HTTP {status}: {describe(payload)}")
        return None, ""
    ppk = workdir / str(payload.get("filename") or "nestbox.ppk")
    ppk.write_text(str(payload["putty_key"]), encoding="utf-8")
    ok, detail = validate_ppk(ppk, str(payload.get("fingerprint") or ""))
    check("key-download-ppk", ok and ppk.suffix == ".ppk", detail if not ok else f"{ppk.name} ({detail})")

    # The PEM is a separate one-time download of the same key: rotate so the
    # operator's single chance is not spent by the format that was just used.
    status, payload = api(f"/sandboxes/{sandbox_id}/ssh-key/rotate", "POST")
    if status not in (200, 201):
        check("key-rotate-for-pem", False, f"HTTP {status}: {describe(payload)}")
        return None, ""
    status, payload = api(f"/sandboxes/{sandbox_id}/ssh-key/download")
    if status != 200 or not isinstance(payload, dict) or not payload.get("private_key_pem"):
        check("key-download-pem", False, f"HTTP {status}: {describe(payload)}")
        return None, ""
    pem = workdir / str(payload.get("filename") or "nestbox.key")
    pem.write_text(str(payload["private_key_pem"]), encoding="utf-8")
    os.chmod(pem, 0o600)
    fingerprint = key_fingerprint_of(pem)
    check(
        "key-download-pem",
        fingerprint == payload.get("fingerprint"),
        f"the file is {fingerprint}, the API says {payload.get('fingerprint')}",
    )
    return pem, str(payload.get("fingerprint") or "")


def step_ssh(host: str, port: int, user: str, key: pathlib.Path) -> None:
    """The downloaded key opens a shell that runs a command and prints `ok`."""
    done = run(
        ["ssh", *ssh_options(), "-i", str(key), "-p", str(port), "-o", "BatchMode=yes",
         f"{user}@{client(host)}", "echo ok"]
    )
    check(
        "ssh-with-key",
        done.returncode == 0 and text(done.stdout) == "ok",
        f"exit {done.returncode}: {text(done.stderr)[:160]}",
    )


def step_password(sandbox_id: str, host: str, port: int) -> str | None:
    """A temporary user name and password opens the same shell."""
    status, issued = api(f"/sandboxes/{sandbox_id}/ssh-credentials", "POST", {"minutes": 15})
    if status not in (200, 201) or not isinstance(issued, dict):
        check("temp-login-issued", False, f"HTTP {status}: {describe(issued)}")
        return None
    check("temp-login-issued", bool(issued.get("username") and issued.get("password")))

    if not shutil.which("sshpass"):
        skip("ssh-with-password", "sshpass is not installed here")
        return str(issued.get("id") or "")
    done = run(
        ["sshpass", "-p", str(issued["password"]), "ssh", *ssh_options(), "-p", str(port),
         "-o", "PreferredAuthentications=password", "-o", "PubkeyAuthentication=no",
         f"{issued['username']}@{client(host)}", "echo ok"]
    )
    check(
        "ssh-with-password",
        done.returncode == 0 and text(done.stdout) == "ok",
        f"exit {done.returncode}: {text(done.stderr)[:160]}",
    )
    return str(issued.get("id") or "")


def step_sftp(host: str, port: int, user: str, key: pathlib.Path, workdir: pathlib.Path) -> None:
    """SFTP puts a file into the sandbox and gets the same bytes back."""
    if not shutil.which("sftp"):
        skip("sftp-put-get", "sftp is not installed here")
        return
    marker = secrets.token_hex(6)
    local = workdir / f"upload-{marker}.txt"
    payload = f"nestbox acceptance {marker}\n" + "0123456789abcdef" * 4096
    local.write_text(payload, encoding="utf-8")
    received = workdir / f"download-{marker}.txt"
    remote = f"nestbox-acceptance-{marker}.txt"

    batch = "\n".join([f"put {local} {remote}", f"get {remote} {received}", f"rm {remote}"]) + "\n"
    done = run(
        ["sftp", *ssh_options(), "-i", str(key), "-P", str(port), "-b", "-", f"{user}@{client(host)}"],
        input_text=batch,
    )
    got = received.read_text(encoding="utf-8", errors="replace") if received.exists() else ""
    check(
        "sftp-put-get",
        done.returncode == 0 and got == payload,
        f"exit {done.returncode}, {len(got)} of {len(payload)} bytes came back: {text(done.stderr)[:160]}",
    )


def revoke(sandbox_id: str, credential_id: str | None) -> None:
    """Take the temporary login away again; a leftover password is a finding."""
    if not credential_id:
        return
    status, _ = api(f"/sandboxes/{sandbox_id}/ssh-credentials/{credential_id}", "DELETE")
    check("temp-login-revoked", status in (200, 204), f"HTTP {status}")


# ---------------------------------------------------------------------------
# Entry
# ---------------------------------------------------------------------------

def main() -> int:
    global BASE, TOKEN, ENVIRONMENT

    parser = argparse.ArgumentParser(description="Acceptance of a sandbox's SSH and SFTP access, from a dev host.")
    parser.add_argument("--base", default=os.environ.get("NESTBOX_BASE", DEFAULT_BASE))
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN", ""))
    parser.add_argument("--environment", default=os.environ.get("NESTBOX_ENVIRONMENT", DEFAULT_ENVIRONMENT))
    parser.add_argument("--sandbox", required=True, help="Sandbox name or id.")
    arguments = parser.parse_args()

    BASE = arguments.base.rstrip("/")
    TOKEN = arguments.token
    ENVIRONMENT = arguments.environment
    if not TOKEN:
        parser.error("--token or NESTBOX_TOKEN is required (deploy/secrets/control-api-token)")

    print(f"nestbox access acceptance against {BASE}")
    found = resolve_sandbox(arguments.sandbox)
    if not found:
        print(f"FAIL  sandbox: no sandbox named {arguments.sandbox!r} in this data center")
        return 1
    sandbox_id, sandbox_name = found
    note(f"sandbox {sandbox_name} ({sandbox_id})")

    workdir = pathlib.Path(tempfile.mkdtemp(prefix="nestbox-access-"))
    credential_id: str | None = None
    try:
        info = step_connect(sandbox_id)
        if not info:
            return 1
        host = str(info["host"])
        ssh_port = next(port for port in info["ports"] if port.get("purpose") == "ssh")
        port = int(ssh_port["public_port"])
        user = str(info.get("ssh_user") or "nestbox")

        step_host_key(sandbox_id, host, port)
        key, _fingerprint = step_keys(sandbox_id, info, workdir)
        if key:
            step_ssh(host, port, user, key)
            step_sftp(host, port, user, key, workdir)
        credential_id = step_password(sandbox_id, host, port)
        revoke(sandbox_id, credential_id)
    finally:
        shutil.rmtree(workdir, ignore_errors=True)

    print(f"\n{len(PASSED)} passed, {len(FAILURES)} failed, {len(SKIPPED)} skipped")
    if FAILURES:
        print("failed: " + ", ".join(FAILURES))
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
