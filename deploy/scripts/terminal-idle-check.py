#!/usr/bin/env python3
"""Prove that a browser terminal stays connected through ten minutes of no input.

    NESTBOX_TOKEN=$(sudo cat /opt/nestbox/site/deploy/secrets/control-api-token) \\
    python3 deploy/scripts/terminal-idle-check.py \\
        --sandbox 02d0aa5e-8377-479c-9e47-71e0178a4f8d

The smoke suite must stay short, so the one property it cannot show is the one a
person relies on for a long task: an unattended tab is still there. This script
opens the same WebSocket the console opens, types a command to prove the shell
answers, waits ten minutes without sending a single byte, and types another
command. It prints the connected state at both ends:

    connected before: yes (terminal answered in 812 ms)
    idle: 600 s without input
    connected after: yes (terminal answered in 240 ms)

The idle limit is the control plane's (`NESTBOX_TERMINAL_IDLE_SECONDS`, thirty
minutes by default), so ten minutes must pass with the socket untouched. A close
frame ends the run early and prints why; the exit code is then 1.

The tab id is fixed (`t-idlecheck`), and the shell is told to exit at the end, so
a run leaves no stray tmux session behind. Standard library only, and no secret is
ever printed: the token comes from the environment or `--token`.
"""
from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import select
import socket
import ssl
import struct
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import uuid

DEFAULT_BASE = "http://192.168.55.50:8080"
# The data center the control center shows first on the appliance; the header is
# what makes a token act in that one rather than in whichever sorts first.
DEFAULT_ENVIRONMENT = "00000000-0000-0000-0000-000000000002"
# The desktop sandbox the smoke suite uses, as its default `{{desktop01}}`.
DEFAULT_SANDBOX = os.environ.get("SMOKE_DESKTOP", "")
TAB_PREFIX = "t-idle"
SUBPROTOCOL = "nestbox-terminal"
GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"


def fail(step: str, message: str) -> None:
    """Say where the run died and exit 1."""
    print(f"{step}: {message}")
    sys.exit(1)


def api(base: str, path: str, token: str, environment: str, timeout: float = 20.0) -> bytes:
    """One authenticated API call; raises on a non-200 answer."""
    request = urllib.request.Request(
        f"{base.rstrip('/')}{path}",
        headers={
            "Authorization": f"Bearer {token}",
            "x-nestbox-environment": environment,
            "accept": "application/json",
        },
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return response.read()


class Reader:
    """Frame reader with a short timeout, so the idle wait can be polled."""

    def __init__(self, sock: socket.socket) -> None:
        self.sock = sock
        self.buffer = b""

    def _fill(self, timeout: float) -> bool:
        """Wait for bytes and append them; False on the deadline, raises on a close."""
        ready, _, _ = select.select([self.sock], [], [], max(timeout, 0))
        if not ready:
            return False
        chunk = self.sock.recv(65536)
        if not chunk:
            raise ConnectionError("the server closed the TCP connection")
        self.buffer += chunk
        return True

    def _exact(self, size: int) -> bytes:
        while len(self.buffer) < size:
            self._fill(5.0)
        head, self.buffer = self.buffer[:size], self.buffer[size:]
        return head

    def next(self, timeout: float) -> tuple[bool, int, bytes] | None:
        """The next frame as (final, opcode, payload), or None when `timeout` passes."""
        deadline = time.monotonic() + timeout
        if not self.buffer:
            remaining = max(deadline - time.monotonic(), 0)
            if not self._fill(remaining):
                return None
        first, second = self._exact(2)
        final = bool(first & 0x80)
        opcode = first & 0x0F
        length = second & 0x7F
        if length == 126:
            length = struct.unpack("!H", self._exact(2))[0]
        elif length == 127:
            length = struct.unpack("!Q", self._exact(8))[0]
        masked = bool(second & 0x80)
        mask = self._exact(4) if masked else b""
        payload = self._exact(length) if length else b""
        if masked:
            payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        return final, opcode, payload

    def text(self, timeout: float) -> str | None:
        """The next complete text message, or None when `timeout` passes."""
        deadline = time.monotonic() + timeout
        parts: list[bytes] = []
        while True:
            remaining = max(deadline - time.monotonic(), 0)
            frame = self.next(remaining)
            if frame is None:
                return None
            final, opcode, payload = frame
            if opcode == 0x8:
                raise ConnectionError(f"close frame: {payload[2:].decode(errors='replace') or 'no reason'}")
            if opcode == 0x9:
                send_frame(self.sock, 0xA, payload)
                continue
            if opcode == 0xA:
                continue
            if opcode in (0x1, 0x2, 0x0):
                parts.append(payload)
            else:
                continue
            if final:
                return b"".join(parts).decode("utf-8", "replace")


def send_frame(sock: socket.socket, opcode: int, payload: bytes) -> None:
    """One masked client frame (RFC 6455 requires masking from a client)."""
    mask = os.urandom(4)
    length = len(payload)
    header = bytes([0x80 | opcode])
    if length < 126:
        header += bytes([0x80 | length])
    elif length < 65536:
        header += bytes([0x80 | 126]) + struct.pack("!H", length)
    else:
        header += bytes([0x80 | 127]) + struct.pack("!Q", length)
    masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    sock.sendall(header + mask + masked)


def connect(base: str, path: str, token: str, environment: str, timeout: float) -> Reader:
    """Open the console's terminal WebSocket with a bearer token, not a cookie."""
    parts = urllib.parse.urlsplit(base)
    secure = parts.scheme == "https"
    host = parts.hostname or ""
    port = parts.port or (443 if secure else 80)
    key = base64.b64encode(os.urandom(16)).decode()
    raw = socket.create_connection((host, port), timeout=timeout)
    if secure:
        raw = ssl.create_default_context().wrap_socket(raw, server_hostname=host)
    request = (
        f"GET {path} HTTP/1.1\r\n"
        f"Host: {host}:{port}\r\n"
        "Upgrade: websocket\r\n"
        "Connection: Upgrade\r\n"
        f"Sec-WebSocket-Key: {key}\r\n"
        "Sec-WebSocket-Version: 13\r\n"
        f"Sec-WebSocket-Protocol: {SUBPROTOCOL}\r\n"
        f"Authorization: Bearer {token}\r\n"
        f"x-nestbox-environment: {environment}\r\n\r\n"
    )
    raw.sendall(request.encode())
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = raw.recv(4096)
        if not chunk:
            fail("handshake", "closed without a status line")
        head += chunk
    header, rest = head.split(b"\r\n\r\n", 1)
    lines = header.decode("latin-1").split("\r\n")
    status = lines[0]
    if " 101 " not in f"{status} ":
        fail("handshake", f"the upgrade was refused: {status}")
    expected = base64.b64encode(hashlib.sha1(f"{key}{GUID}".encode()).digest()).decode()
    fields = {}
    for line in lines[1:]:
        name, _, value = line.partition(":")
        fields[name.strip().lower()] = value.strip()
    if fields.get("sec-websocket-accept") != expected:
        fail("handshake", "the server did not return the key it was given")
    if fields.get("sec-websocket-protocol") != SUBPROTOCOL:
        fail("handshake", f"the server answered subprotocol {fields.get('sec-websocket-protocol')!r}")
    reader = Reader(raw)
    reader.buffer = rest
    return reader


def wait_for(reader: Reader, token: str, timeout: float) -> tuple[bool, float]:
    """Read output until `token` appears; returns (seen, elapsed ms)."""
    started = time.monotonic()
    seen = ""
    while time.monotonic() - started < timeout:
        text = reader.text(min(2.0, max(timeout - (time.monotonic() - started), 0.1)))
        if text is None:
            continue
        seen += text
        if token in seen:
            return True, (time.monotonic() - started) * 1000
    return False, (time.monotonic() - started) * 1000


def main() -> None:
    parser = argparse.ArgumentParser(description="Check that a terminal survives ten idle minutes.")
    parser.add_argument("--base", default=DEFAULT_BASE, help="console base URL")
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN", ""), help="control API bearer token")
    parser.add_argument("--environment", default=DEFAULT_ENVIRONMENT, help="data center id")
    parser.add_argument("--sandbox", default=DEFAULT_SANDBOX, help="sandbox id (or SMOKE_DESKTOP)")
    parser.add_argument("--minutes", type=float, default=10.0, help="idle minutes (default 10)")
    parser.add_argument("--timeout", type=float, default=30.0, help="socket and command timeout")
    args = parser.parse_args()

    if not args.token:
        fail("auth", "no token: pass --token or set NESTBOX_TOKEN")
    if not args.sandbox:
        fail("sandbox", "no sandbox: pass --sandbox or set SMOKE_DESKTOP")

    try:
        me = json.loads(api(args.base, "/api/v1/auth/me", args.token, args.environment))
    except urllib.error.HTTPError as exc:
        fail("auth", f"the control API answered {exc.code}")
    except (urllib.error.URLError, json.JSONDecodeError) as exc:
        fail("auth", f"the control API could not be reached: {exc}")
    who = me.get("user", {}).get("email") or me.get("email") or "the token"
    print(f"auth: ok ({who})")

    # A tab of this run's own, so it can never attach to an operator's shell.
    # The runner names the tmux session `nestbox-<tab>`, which is also what the
    # cleanup kills, so a run leaves nothing behind.
    tab = f"{TAB_PREFIX}{uuid.uuid4().hex[:10]}"
    path = f"/api/v1/sandboxes/{urllib.parse.quote(args.sandbox)}/terminal?tab={tab}"
    try:
        reader = connect(args.base, path, args.token, args.environment, args.timeout)
    except (OSError, ConnectionError) as exc:
        fail("connect", str(exc))
    print(f"connect: ok (tab {tab}, sandbox {args.sandbox})")

    nonce = uuid.uuid4().hex[:8]
    before = f"NESTBOX_IDLE_BEFORE_{nonce}"
    after = f"NESTBOX_IDLE_AFTER_{nonce}"
    send_frame(reader.sock, 0x1, json.dumps({"type": "resize", "cols": 120, "rows": 30}).encode())
    send_frame(reader.sock, 0x1, f"echo {before}\r".encode())
    seen, elapsed = wait_for(reader, before, args.timeout)
    if not seen:
        fail("connected before", "the shell did not answer the first command")
    print(f"connected before: yes (terminal answered in {elapsed:.0f} ms)")

    idle = max(args.minutes, 0) * 60
    print(f"idle: {idle:.0f} s without input")
    deadline = time.monotonic() + idle
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            break
        try:
            reader.text(min(30.0, remaining))
        except ConnectionError as exc:
            print(f"connected after: no (closed after {idle - remaining:.0f} s: {exc})")
            sys.exit(1)

    send_frame(reader.sock, 0x1, f"echo {after}\r".encode())
    seen, elapsed = wait_for(reader, after, args.timeout)
    if not seen:
        print("connected after: no (the second command was not answered)")
        sys.exit(1)
    print(f"connected after: yes (terminal answered in {elapsed:.0f} ms)")

    # The shell this check opened is its own tmux session; end it so a run does
    # not leave a session nobody asked for. `exit` covers an image without tmux,
    # where the tab is a plain shell.
    send_frame(reader.sock, 0x1, f"tmux kill-session -t nestbox-{tab} 2>/dev/null; exit\r".encode())
    time.sleep(1.0)
    try:
        send_frame(reader.sock, 0x8, struct.pack("!H", 1000))
    except OSError:
        pass
    reader.sock.close()
    print("cleanup: ok (the check tab was closed)")


if __name__ == "__main__":
    main()
