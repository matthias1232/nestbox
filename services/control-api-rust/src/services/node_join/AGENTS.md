# node_join — the package a machine runs to become a node

## Purpose

The shell a machine runs when it joins a data center (ADR 0057, ADR 0072). Nothing here is
compiled: the control API embeds the files with `include_str!` in `node_join_service` and serves
them from the join path, so a machine with `curl` and a one-time token needs no agent installed
first.

`join.sh` is the whole join: it prepares the machine, trades the token for an identity, and runs
the apply half with the answer's `NB_*` variables. The two halves are spliced in by the control
plane at the markers `__PREPARE__` and `__APPLY__`; a "connect by IP" run over SSH splices the
same apply half around a different prepare, so the two ways in share one implementation.

Keep these rules:

- Every fact arrives as an `NB_*` variable. Nothing is looked up or asked in the apply half, and a
  missing required variable is a clear refusal rather than a guess.
- A second run with the same values is safe. The token is single-use, so `join.sh` stops before
  making a second node; `apply.sh` rewrites its files and restarts its containers.
- The private WireGuard key never leaves the machine; only the public half goes to the control
  plane.
- Never write a marker token (`__PREPARE__`, `__APPLY__`, `__CONTROL_URL__`, `__TOKEN__`) in a
  comment. The service replaces every occurrence, and a replaced marker in a comment splices a
  script into the line.

## Files

| File | What it does |
|---|---|
| `join.sh` | The one file an operator downloads and pipes to `sudo bash`: prepares the machine, asks the control plane for the join answer, exports the `NB_*` variables and runs the apply half. It also carries the `NB_*` middleware and the "connect by IP" entry point. |
| `prepare.sh` | The first half alone: packages, Docker, forwarding and this machine's WireGuard key, plus the key-only `nestbox-admin` account. Prints exactly one machine-readable line, `NESTBOX_PUBKEY=<key>`. |
| `apply.sh` | The second half: the tunnel in the direction the join answer names, the egress lock, the node's secrets and compose file, and the runner and egress proxy. `--selftest` checks the argument parsing without root or a network. |
| `compose.yml` | The node's own services and profiles: `sandbox`, `model`, `gateway`, `all`. A gateway role starts no runner. |
| `gateway/` | The network-gateway package (ADR 0072), with its own `AGENTS.md`. |
