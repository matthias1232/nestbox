#!/usr/bin/env python3
"""One throwaway TCP listener for the forwarding test.

The test needs a port that answers only for the source address the real rules promise, because
that is what a node's own firewall does with port 9000: it accepts the gateway's address and
drops everything else. This listener records every source it sees and closes the ones that do
not match ``require`` (an empty ``require`` accepts all).

Arguments: host port require record ready
It writes ``ready`` once it is bound, so the test does not race its own client.
"""
import socket
import sys

host, port, require, record, ready = (
    sys.argv[1],
    int(sys.argv[2]),
    sys.argv[3],
    sys.argv[4],
    sys.argv[5],
)

server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
server.bind((host, port))
server.listen(16)

with open(ready, "w", encoding="utf-8") as handle:
    handle.write("ready\n")

while True:
    conn, peer = server.accept()
    with open(record, "a", encoding="utf-8") as handle:
        handle.write(peer[0] + "\n")
    if require and peer[0] != require:
        conn.close()
        continue
    conn.sendall(b"ok\n")
    conn.close()
