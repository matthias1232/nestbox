#!/usr/bin/env python3
"""Acceptance of the sandbox desktop stream: connect, paint, disconnect, N times.

    python3 deploy/scripts/acceptance-desktop-stream.py \\
        --base http://192.168.55.50:8080 \\
        --token "$(sudo -n cat /opt/nestbox/site/deploy/secrets/control-api-token)" \\
        --environment 00000000-0000-0000-0000-000000000002 \\
        --runner nestbox-sandbox-runner-1 \\
        --container nestbox-sandbox-desktop-01

The smoke run opens the desktop once. This script opens it fifty times, one
after another, and measures what a person would notice: how long the picture
takes to appear, and whether it appears at all. A run that leaves the viewer on
"Connecting…" prints a `stall` line for that cycle instead of a time.

It first attaches `--terminals` (default 10) terminal sessions and closes them.
The desktop and the terminal share one runner process and one thread pool, and a
closed terminal that is not cleaned up is what filled that pool and left the
desktop on "Connecting…"; ten cycles cross the old pool size, so the regression
shows up as a stall on the first desktop cycle.

Every cycle is a complete viewer: WebSocket upgrade through the control API, the
RFB handshake against the VNC server inside the sandbox, one
`FramebufferUpdateRequest`, and the close. Nothing is drawn and no key is sent
unless `--interactive` says so; the pixels only have to arrive. `--abrupt` ends
each cycle by dropping the socket without a close frame, like a tab that is
closed: that is the close the runner got wrong, and the one that filled its
thread pool until the desktop stopped connecting at all.

Standard library only, like the other acceptance scripts: the appliance has no
WebSocket client, and a second dependency is a second thing to install. The token
comes from `--token`, `NESTBOX_TOKEN` or `--token-file`, and is never printed.

`--container` adds the check that separates a slow close from a broken one: it
counts the `nestbox-vnc-bridge-<tag>` processes inside that container before the
run and after the last cycle. One bridge left behind per viewer is what made the
desktop stop accepting viewers at all; the count must not grow. `--runner` does
the same for the leak itself: it reads how many threads of the runner's main
process are blocked in a socket read, before and after. One per closed viewer is
exactly the slot the pool loses; the count must not grow.

Exit code 0 only when every cycle painted and (with `--container`) no bridge was
left over.
"""
from __future__ import annotations

import argparse
import base64
import json
import os
import shutil
import socket
import ssl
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
DEFAULT_SANDBOX = "desktop-01"
DEFAULT_CYCLES = 50
DEFAULT_TERMINALS = 10
DEFAULT_TERMINAL_TAB = "acceptance"
DEFAULT_TIMEOUT = 20.0
DEFAULT_PAUSE = 0.25


class Refused(Exception):
    """The stream never became a picture; the message says where it stopped."""


# --- WebSocket, the part this script needs ---------------------------------


class WebSocket:
    """A WebSocket client for binary frames, on a plain socket.

    Only what the desktop stream uses: the upgrade, binary payloads, ping and
    close. The masking and length rules are the RFC 6455 ones; a server frame
    is never masked, a client frame always is.
    """

    def __init__(self, sock: socket.socket, rest: bytes = b"") -> None:
        self.sock = sock
        self.buffer = bytearray(rest)

    @classmethod
    def connect(cls, url: str, headers: dict[str, str], timeout: float) -> "WebSocket":
        parts = urllib.parse.urlsplit(url)
        secure = parts.scheme == "wss"
        host = parts.hostname or ""
        port = parts.port or (443 if secure else 80)
        raw = socket.create_connection((host, port), timeout=timeout)
        if secure:
            raw = ssl.create_default_context().wrap_socket(raw, server_hostname=host)
        key = base64.b64encode(os.urandom(16)).decode()
        target = parts.path or "/"
        if parts.query:
            target += "?" + parts.query
        lines = [
            f"GET {target} HTTP/1.1",
            f"Host: {host}:{port}",
            "Upgrade: websocket",
            "Connection: Upgrade",
            f"Sec-WebSocket-Key: {key}",
            "Sec-WebSocket-Version: 13",
        ]
        lines += [f"{name}: {value}" for name, value in headers.items()]
        raw.sendall(("\r\n".join(lines) + "\r\n\r\n").encode())
        answer = b""
        while b"\r\n\r\n" not in answer:
            chunk = raw.recv(4096)
            if not chunk:
                raw.close()
                raise Refused("the server closed during the WebSocket upgrade")
            answer += chunk
            if len(answer) > 65536:
                raw.close()
                raise Refused("the WebSocket upgrade answer is too large")
        head, _, rest = answer.partition(b"\r\n\r\n")
        status = head.split(b"\r\n", 1)[0].decode(errors="replace")
        if " 101 " not in status:
            raw.close()
            raise Refused(f"the WebSocket upgrade was refused: {status}")
        return cls(raw, rest)

    def _take(self, size: int) -> bytes:
        while len(self.buffer) < size:
            chunk = self.sock.recv(max(4096, size - len(self.buffer)))
            if not chunk:
                raise Refused("the server closed the stream")
            self.buffer += chunk
        out = bytes(self.buffer[:size])
        del self.buffer[:size]
        return out

    def _frame(self) -> tuple[int, bytes]:
        first, second = self._take(2)
        opcode = first & 0x0F
        masked = bool(second & 0x80)
        length = second & 0x7F
        if length == 126:
            length = struct.unpack(">H", self._take(2))[0]
        elif length == 127:
            length = struct.unpack(">Q", self._take(8))[0]
        mask = self._take(4) if masked else b""
        payload = self._take(length) if length else b""
        if masked:
            payload = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        return opcode, payload

    def send(self, opcode: int, payload: bytes = b"") -> None:
        header = bytearray([0x80 | opcode])
        length = len(payload)
        mask = os.urandom(4)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header += struct.pack(">H", length)
        else:
            header.append(0x80 | 127)
            header += struct.pack(">Q", length)
        header += mask
        masked = bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def send_binary(self, payload: bytes) -> None:
        self.send(0x2, payload)

    def read_binary(self, timeout: float) -> bytes:
        """The next binary payload; answers a ping and refuses a close."""
        self.sock.settimeout(timeout)
        while True:
            opcode, payload = self._frame()
            if opcode == 0x2:
                return payload
            if opcode == 0x0:
                return payload
            if opcode == 0x9:
                self.send(0xA, payload)
                continue
            if opcode == 0x8:
                code = struct.unpack(">H", payload[:2])[0] if len(payload) >= 2 else None
                reason = payload[2:].decode(errors="replace").strip()
                raise Refused(f"the server closed the stream ({code} {reason})".strip())
            # Text and pong frames carry nothing this check needs.

    def close(self, graceful: bool = True) -> None:
        """One close frame, then the socket — or just the socket.

        `graceful=False` models the viewer this stream really loses: a tab that
        is closed, a laptop that sleeps, a network that drops. No close frame
        arrives, the TCP connection just goes away, and the runner has to end
        the session and its bridge without one.
        """
        if graceful:
            try:
                self.send(0x8, struct.pack(">H", 1000))
            except OSError:
                pass
        else:
            try:
                self.sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        try:
            self.sock.close()
        except OSError:
            pass


# --- RFB, the part that proves a picture arrived ----------------------------


class Rfb:
    """The smallest RFB 3.8 client that gets a FramebufferUpdate.

    No pixels are interpreted. The point is that the server sent them, which is
    exactly what "the picture appeared" means.
    """

    def __init__(self, ws: WebSocket, timeout: float) -> None:
        self.ws = ws
        self.timeout = timeout
        self.buffer = bytearray()
        self.width = 0
        self.height = 0
        self.bytes_per_pixel = 4

    def _take(self, size: int, deadline: float | None = None) -> bytes:
        while len(self.buffer) < size:
            timeout = self.timeout
            if deadline is not None:
                timeout = deadline - time.monotonic()
                if timeout <= 0:
                    raise Refused("the desktop stopped sending within the timeout")
            data = self.ws.read_binary(timeout)
            if not data:
                raise Refused("the server sent an empty frame")
            self.buffer += data
        out = bytes(self.buffer[:size])
        del self.buffer[:size]
        return out

    def handshake(self) -> tuple[int, int, str]:
        banner = self._take(12)
        if not banner.startswith(b"RFB "):
            raise Refused(f"the stream is not RFB: {banner[:16]!r}")
        version = banner[4:11]
        answer = b"RFB 003.008\n" if version >= b"003.007" else b"RFB 003.003\n"
        self.ws.send_binary(answer)
        count = self._take(1)[0]
        if count == 0:
            length = struct.unpack(">I", self._take(4))[0]
            raise Refused("the desktop refused the viewer: " + self._take(length).decode(errors="replace"))
        types = self._take(count)
        if 1 not in types:
            raise Refused(f"the desktop offers no 'None' security type: {sorted(types)}")
        self.ws.send_binary(bytes([1]))
        result = struct.unpack(">I", self._take(4))[0]
        if result != 0:
            raise Refused(f"the desktop refused the security handshake ({result})")
        self.ws.send_binary(bytes([1]))  # shared: the operator's own viewer may stay
        self.width, self.height = struct.unpack(">HH", self._take(4))
        pixel_format = self._take(16)
        self.bytes_per_pixel = (pixel_format[0] or 32) // 8
        name_length = struct.unpack(">I", self._take(4))[0]
        name = self._take(name_length).decode(errors="replace") if name_length else ""
        if not self.width or not self.height:
            raise Refused("the desktop reports an empty framebuffer")
        return self.width, self.height, name

    def first_frame(self) -> int:
        """Ask for a small region and wait until its pixels arrive."""
        # SetEncodings: one encoding, raw — nothing to decode, nothing to guess.
        self.ws.send_binary(struct.pack(">BBH", 2, 0, 1) + struct.pack(">i", 0))
        width = min(64, self.width)
        height = min(64, self.height)
        self.ws.send_binary(struct.pack(">BBHHHH", 3, 0, 0, 0, width, height))
        deadline = time.monotonic() + self.timeout
        while True:
            kind = self._take(1, deadline)[0]
            if kind == 0:  # FramebufferUpdate
                self._take(1, deadline)
                rectangles = struct.unpack(">H", self._take(2, deadline))[0]
                for _ in range(rectangles):
                    _, _, width, height, encoding = struct.unpack(">HHHHi", self._take(12, deadline))
                    if encoding == 0:
                        self._take(width * height * self.bytes_per_pixel, deadline)
                    elif encoding != -223:
                        raise Refused(f"the desktop answered with encoding {encoding}")
                return rectangles
            if kind == 1:  # SetColourMapEntries
                self._take(3, deadline)
                colours = struct.unpack(">H", self._take(2, deadline))[0]
                self._take(colours * 6, deadline)
            elif kind == 2:  # Bell
                continue
            elif kind == 3:  # ServerCutText
                self._take(3, deadline)
                length = struct.unpack(">I", self._take(4, deadline))[0]
                self._take(length, deadline)
            else:
                raise Refused(f"the desktop sent an unknown message {kind}")


# --- the run ----------------------------------------------------------------


def api_json(base: str, path: str, token: str, environment: str, timeout: float) -> dict:
    request = urllib.request.Request(
        base.rstrip("/") + path,
        headers={
            "authorization": f"Bearer {token}",
            "x-nestbox-environment": environment,
            "accept": "application/json",
        },
    )
    with urllib.request.urlopen(request, timeout=timeout) as response:
        return json.load(response)


def sandbox_id(base: str, name: str, token: str, environment: str) -> str:
    listing = api_json(base, "/api/v1/sandboxes", token, environment, 20)
    for item in listing.get("items", []):
        if item.get("name") == name:
            return item["id"]
    raise Refused(f"no sandbox named {name} in this data center")


def bridge_count(container: str) -> int | None:
    """How many VNC bridges run in `container`; None when docker is unavailable.

    The count reads `/proc/*/cmdline` instead of `pgrep -f`: the shell that runs
    the count carries the search text in its own command line, and `pgrep` would
    count it. The pattern needs a hex character after the dash, which the shell's
    own copy (a literal `[0-9a-f]`) does not have.
    """
    if not shutil.which("docker"):
        return None
    script = (
        'n=0; for p in /proc/[0-9]*/cmdline; do '
        "if tr '\\0' ' ' < \"$p\" 2>/dev/null | grep -Eq 'nestbox-vnc-bridge-[0-9a-f]+'; "
        'then n=$((n+1)); fi; done; echo "$n"'
    )
    try:
        result = subprocess.run(
            ["docker", "exec", container, "sh", "-c", script],
            capture_output=True,
            text=True,
            timeout=15,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    text = result.stdout.strip()
    return int(text) if text.isdigit() else None


def blocked_readers(container: str) -> int | None:
    """How many threads of the runner's main process wait in a socket read.

    One such thread per closed viewer is the leak: closing a socket does not
    wake a `recv` that is already blocked in it, so the thread holds a slot of
    the loop's thread pool until the pool is full and no stream connects. The
    count is read from `/proc` in the runner's container, so it costs nothing
    and cannot be fooled by a stream that happens to work right now.
    """
    if not shutil.which("docker"):
        return None
    script = (
        'n=0; for p in /proc/1/task/*/wchan; do '
        'grep -q unix_stream_data_wait "$p" 2>/dev/null && n=$((n+1)); done; echo "$n"'
    )
    try:
        result = subprocess.run(
            ["docker", "exec", container, "sh", "-c", script],
            capture_output=True,
            text=True,
            timeout=15,
        )
    except (OSError, subprocess.TimeoutExpired):
        return None
    text = result.stdout.strip()
    return int(text) if text.isdigit() else None


def one_cycle(url: str, headers: dict[str, str], timeout: float, graceful: bool = True) -> tuple[float, str]:
    """Open the desktop once; return (milliseconds to first frame, size note)."""
    started = time.monotonic()
    ws = WebSocket.connect(url, headers, timeout)
    try:
        rfb = Rfb(ws, timeout)
        width, height, name = rfb.handshake()
        rfb.first_frame()
        elapsed = time.monotonic() - started
        return elapsed * 1000.0, f"{width}x{height} {name}"
    finally:
        ws.close(graceful)


def cleanup_tabs(container: str, tabs: list[str]) -> None:
    """End the tmux sessions the terminal cycles opened.

    A terminal tab is durable by design, so a session outlives its viewer. The
    cycles use a fresh tab each (that is what a person and the smoke do, and the
    session that stays behind is the one whose reader used to stay behind too);
    this removes them again once the counts have been read, so a run leaves the
    sandbox as it found it.
    """
    if not shutil.which("docker") or not tabs:
        return
    names = " ".join(f'"nestbox-{tab}"' for tab in tabs)
    script = f"for s in {names}; do tmux kill-session -t \"$s\" 2>/dev/null || true; done"
    try:
        subprocess.run(
            ["docker", "exec", container, "sh", "-c", script],
            capture_output=True,
            text=True,
            timeout=30,
        )
    except (OSError, subprocess.TimeoutExpired):
        pass


def one_terminal(url: str, headers: dict[str, str], timeout: float, graceful: bool = True) -> float:
    """Attach a terminal once; return milliseconds to the upgrade.

    The terminal and the desktop share one runner process and one thread pool,
    so a terminal session that is not cleaned up takes the desktop down with it.
    Attaching is enough to prove the pool still answers: the control API opens
    the runner's stream before it lets the browser's upgrade through.
    """
    started = time.monotonic()
    ws = WebSocket.connect(url, headers, timeout)
    try:
        return (time.monotonic() - started) * 1000.0
    finally:
        ws.close(graceful)


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--base", default=DEFAULT_BASE, help="control API or console base URL")
    parser.add_argument("--token", default=os.environ.get("NESTBOX_TOKEN"), help="bearer token")
    parser.add_argument("--token-file", help="file to read the bearer token from")
    parser.add_argument("--environment", default=DEFAULT_ENVIRONMENT, help="x-nestbox-environment")
    parser.add_argument("--sandbox", default=DEFAULT_SANDBOX, help="sandbox name")
    parser.add_argument("--cycles", type=int, default=DEFAULT_CYCLES, help="connect/disconnect rounds")
    parser.add_argument("--terminals", type=int, default=DEFAULT_TERMINALS, help="terminal cycles before the desktop cycles; 0 skips them")
    parser.add_argument("--terminal-tab", default=DEFAULT_TERMINAL_TAB, help="prefix of the fresh terminal tabs")
    parser.add_argument("--timeout", type=float, default=DEFAULT_TIMEOUT, help="seconds per stage")
    parser.add_argument("--pause", type=float, default=DEFAULT_PAUSE, help="seconds between rounds")
    parser.add_argument("--interactive", action="store_true", help="drive-capable stream instead of view-only")
    parser.add_argument("--abrupt", action="store_true", help="drop the socket like a closed tab instead of closing it cleanly")
    parser.add_argument("--container", help="count VNC bridges in this container before and after")
    parser.add_argument("--runner", help="runner container to read the blocked-reader count from")
    args = parser.parse_args()

    token = args.token
    if args.token_file:
        with open(args.token_file, encoding="utf-8") as handle:
            token = handle.read().strip()
    if not token:
        parser.error("a token is required: --token, NESTBOX_TOKEN or --token-file")
    if args.cycles < 1:
        parser.error("--cycles must be at least 1")
    if args.terminals < 0:
        parser.error("--terminals cannot be negative")

    try:
        identifier = sandbox_id(args.base, args.sandbox, token, args.environment)
    except (Refused, urllib.error.URLError, OSError, ValueError) as error:
        print(f"FAIL lookup: {error}")
        return 1

    scheme = "wss" if args.base.startswith("https") else "ws"
    host = urllib.parse.urlsplit(args.base).netloc
    path = f"/api/v1/sandboxes/{identifier}/desktop"
    if not args.interactive:
        path += "?view=1"
    url = f"{scheme}://{host}{path}"
    headers = {
        "Sec-WebSocket-Protocol": "binary",
        "authorization": f"Bearer {token}",
        "x-nestbox-environment": args.environment,
    }

    before = bridge_count(args.container) if args.container else None
    if args.container:
        if before is None:
            print(f"WARN bridges: could not count them in {args.container}; the check is skipped")
        else:
            print(f"ok bridges: {before} before the run")
    readers_before = blocked_readers(args.runner) if args.runner else None
    if args.runner:
        if readers_before is None:
            print(f"WARN pool: could not read the thread count in {args.runner}; the check is skipped")
        else:
            print(f"ok pool: {readers_before} reader thread(s) blocked before the run")

    print(f"run {args.cycles} cycles against {args.sandbox} ({url})")
    if args.abrupt:
        print("every cycle drops the socket without a close frame, like a closed tab")

    if args.terminals:
        # The terminal and the desktop share the runner's thread pool. A pool
        # that a closed terminal filled is exactly the "Connecting…" the desktop
        # then shows, so this runs first and fails before the long cycle list.
        run_id = uuid.uuid4().hex[:6]
        tabs = [f"{args.terminal_tab}-{run_id}-{index}" for index in range(1, args.terminals + 1)]
        terminal_headers = dict(headers)
        terminal_headers["Sec-WebSocket-Protocol"] = "nestbox-terminal"
        print(f"first {args.terminals} terminal cycles, each on a new tab ({tabs[0]} …)")
        terminal_failures = 0
        for index, tab in enumerate(tabs, start=1):
            terminal_url = (
                f"{scheme}://{host}/api/v1/sandboxes/{identifier}/terminal?tab={tab}"
            )
            try:
                milliseconds = one_terminal(terminal_url, terminal_headers, args.timeout, not args.abrupt)
            except (Refused, OSError, struct.error, ValueError) as error:
                terminal_failures += 1
                print(f"terminal {index:02d}: stall: {error}")
            else:
                print(f"terminal {index:02d}: attached in {milliseconds:4.0f} ms")
            if index < args.terminals and args.pause:
                time.sleep(args.pause)
        failed = bool(terminal_failures)
        if terminal_failures:
            print(
                f"FAIL pool: {terminal_failures} of {args.terminals} terminal sessions never attached; "
                "the runner's thread pool is full and the desktop cannot connect either"
            )
        if args.runner and readers_before is not None:
            time.sleep(0.5)
            readers_after = blocked_readers(args.runner)
            if readers_after is None:
                print(f"WARN pool: could not read the thread count in {args.runner} afterwards")
            elif readers_after > readers_before:
                failed = True
                print(
                    f"FAIL pool: {readers_after - readers_before} reader thread(s) stayed blocked after "
                    "the terminal cycles; each one holds a slot of the runner's thread pool"
                )
            else:
                print(f"ok pool: {readers_after} reader thread(s) blocked after the terminal cycles")
        if args.container:
            cleanup_tabs(args.container, tabs)
        if failed:
            return 1

    times: list[float] = []
    failures = 0
    for index in range(1, args.cycles + 1):
        try:
            milliseconds, note = one_cycle(url, headers, args.timeout, not args.abrupt)
        except (Refused, OSError, struct.error, ValueError) as error:
            failures += 1
            print(f"stall {index:02d}: {error}")
        else:
            times.append(milliseconds)
            print(f"ok {index:02d}: first frame in {milliseconds:5.0f} ms ({note})")
        if index < args.cycles and args.pause:
            time.sleep(args.pause)

    print()
    if times:
        ordered = sorted(times)
        middle = ordered[len(ordered) // 2]
        p95 = ordered[min(len(ordered) - 1, int(len(ordered) * 0.95))]
        print(
            f"first frame: median {middle:.0f} ms, p95 {p95:.0f} ms, "
            f"max {ordered[-1]:.0f} ms over {len(times)} cycles"
        )
    print(f"{args.cycles} cycles, {len(times)} first frames, {failures} stalls")
    if failures:
        print(f"FAIL stream: {failures} of {args.cycles} cycles never painted")
        return 1

    if args.container and before is not None:
        # A bridge that is still there after the socket and the viewer are gone
        # is the leftover that ends the desktop for everybody.
        time.sleep(1.0)
        after = bridge_count(args.container)
        if after is None:
            print(f"WARN bridges: could not count them in {args.container} afterwards")
        elif after > before:
            print(f"FAIL bridges: {after - before} VNC bridge(s) left over in {args.container}")
            return 1
        else:
            print(f"ok bridges: {after} after the run (none left over)")

    if args.runner and readers_before is not None:
        time.sleep(0.5)
        readers_final = blocked_readers(args.runner)
        if readers_final is None:
            print(f"WARN pool: could not read the thread count in {args.runner} at the end")
        elif readers_final > readers_before:
            print(
                f"FAIL pool: {readers_final - readers_before} reader thread(s) stayed blocked after "
                "the run; each one holds a slot of the runner's thread pool"
            )
            return 1
        else:
            print(f"ok pool: {readers_final} reader thread(s) blocked after the run")

    print("ok stream: every cycle painted and closed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
