#!/usr/bin/env python3
"""One TCP connection attempt for the forwarding test.

Prints ``ok`` and exits 0 when the listener answers, prints ``fail <reason>`` and exits 1 when the
packet did not get through. The timeout is short on purpose: a dropped packet is silent, and the
test must not wait for the kernel's retry schedule.

Arguments: host port timeout-seconds
"""
import socket
import sys

host, port, timeout = sys.argv[1], int(sys.argv[2]), float(sys.argv[3])

sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
sock.settimeout(timeout)
try:
    sock.connect((host, port))
    answer = sock.recv(16).strip().decode("utf-8", "replace")
except OSError as error:
    print("fail", type(error).__name__)
    sys.exit(1)
finally:
    sock.close()

if answer != "ok":
    print("fail", "answered", answer)
    sys.exit(1)
print("ok")
