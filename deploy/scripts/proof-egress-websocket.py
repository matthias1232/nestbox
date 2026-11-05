#!/usr/bin/env python3
"""Prove that the inspected egress hop carries a WebSocket handshake.

    sudo -n docker exec -i nestbox-sandbox-desktop-01 python3 - \
        < deploy/scripts/proof-egress-websocket.py

The script travels on stdin because the container has no websocket client and
copying a file into a sandbox is a change to that sandbox; the one hop that
matters is the decrypted one. It asks the proxy for `CONNECT host:443`, trusts
the node CA the sandbox image already trusts, sends one upgrade request, asserts
`101`, then sends one masked text frame and asserts the payload comes back.

The four lines it prints are the chain in `docs/brain/egress-decision.md`:
`connect:` says the tunnel was decided, `tls:` says the broker minted a leaf for
the name, `handshake:` says the terminated listener carried the upgrade, and
`echo:` says the socket is two-way. A failure prints the step it died at and
exits 1, so a run that hangs shows up as the missing line after it.

What it cannot see is the decision: that is in the proxy's log, one line with
`"listener":"terminated"` and `"decision":"allow"` for the same host:

    sudo -n docker logs --since 5m nestbox-egress-proxy-1 2>&1 | grep echo.websocket.org
"""

import argparse
import base64
import os
import socket
import ssl
import sys
import urllib.parse


def fail(step, message):
    print(f"{step}: {message}")
    sys.exit(1)


def connect(proxy, host, timeout):
    """Ask the proxy for a tunnel to `host:443` and return the socket."""
    parts = urllib.parse.urlsplit(proxy)
    sock = socket.create_connection((parts.hostname, parts.port or 3128), timeout=timeout)
    sock.sendall(f"CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n".encode())
    reply = b""
    while b"\r\n\r\n" not in reply:
        chunk = sock.recv(4096)
        if not chunk:
            fail("connect", "the proxy closed before it answered")
        reply += chunk
    line = reply.split(b"\r\n")[0].decode(errors="replace")
    print("connect:", line)
    if " 200 " not in line:
        fail("connect", "the tunnel was refused; the upgrade was never reached")
    return sock


def handshake(sock, host, ca):
    """Speak TLS with the name the tunnel was opened for and send the upgrade."""
    context = ssl.create_default_context()
    if ca:
        try:
            context.load_verify_locations(ca)
        except OSError as exc:
            print("ca:", exc)
    tls = context.wrap_socket(sock, server_hostname=host)
    print("tls:", tls.version())
    key = base64.b64encode(os.urandom(16)).decode()
    tls.sendall(
        (
            f"GET / HTTP/1.1\r\nHost: {host}\r\n"
            "Upgrade: websocket\r\nConnection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        ).encode()
    )
    head = b""
    while b"\r\n\r\n" not in head:
        chunk = tls.recv(4096)
        if not chunk:
            fail(
                "handshake",
                "closed without a status line: the terminated hop did not carry the upgrade",
            )
        head += chunk
    headers, rest = head.split(b"\r\n\r\n", 1)
    status = headers.split(b"\r\n")[0].decode(errors="replace")
    print("handshake:", status)
    if " 101 " not in status:
        fail("handshake", "no upgrade: the request left as a plain GET")
    return tls, rest


def echo(tls, rest, timeout):
    """Send one masked text frame and read frames until the payload returns."""

    def read(count):
        nonlocal rest
        while len(rest) < count:
            chunk = tls.recv(4096)
            if not chunk:
                fail("echo", "the socket closed before a frame arrived")
            rest += chunk
        out, rest = rest[:count], rest[count:]
        return out

    payload = b"nestbox-websocket-proof"
    mask = os.urandom(4)
    tls.sendall(
        bytes([0x81, 0x80 | len(payload)])
        + mask
        + bytes(byte ^ mask[index % 4] for index, byte in enumerate(payload))
    )
    tls.settimeout(timeout)
    for _ in range(4):
        first, second = read(2)
        length = second & 0x7F
        if length == 126:
            length = int.from_bytes(read(2), "big")
        elif length == 127:
            length = int.from_bytes(read(8), "big")
        data = read(length)
        print("frame:", first & 0x0F, data[:120])
        if data == payload:
            print("echo: OK")
            return
    fail("echo", "no frame carried the payload back")


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--host", default="echo.websocket.org", help="the name to tunnel to")
    parser.add_argument(
        "--proxy",
        default=os.environ.get("https_proxy") or os.environ.get("http_proxy") or "http://egress-proxy:3128",
        help="the forward proxy, as the sandbox was told it",
    )
    parser.add_argument(
        "--ca",
        default="/run/secrets/nestbox-ca-bundle.crt",
        help="the node CA bundle the sandbox trusts; empty for the system roots",
    )
    parser.add_argument("--timeout", type=float, default=20.0)
    args = parser.parse_args()

    sock = connect(args.proxy, args.host, args.timeout)
    sock.settimeout(args.timeout)
    tls, rest = handshake(sock, args.host, args.ca)
    echo(tls, rest, args.timeout)


if __name__ == "__main__":
    main()
