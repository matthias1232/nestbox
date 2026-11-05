# 0072 — A gateway sandbox is identified by its own proxy port

Status: Accepted
Date: 2026-11-05

## Context

The egress decider attributes a request to a sandbox by the address the request
came from (`resolve_source`, ADR 0013). A Docker sandbox keeps its address on the
runtime network, so that works. A gateway sandbox does not: its workload has no
route out, the OpenShell supervisor dials the proxy from the box's own network
namespace, and the published listener sees the host bridge, not the sandbox. The
check therefore answered `sandbox: null` and refused before any rule, window or
allow-everything mode was read. The console showed an explanation ("The proxy did
not identify a sandbox, so no window or rule applies"), no alert was created, and
a window did not change the outcome. That is the original complaint this round
closes.

A second way to name the caller was needed, and it had to be one the sandbox
cannot forge and that needs no trust in the client.

## Decision

**One published proxy port per gateway sandbox, and the sandbox's own gateway
policy allows only that port.**

* The pool is `18100-18163` inclusive, 64 ports, per node. The compose file
  publishes it on the host loopback only (`127.0.0.1:18100-18163:18100-18163`).
  `3128` remains the address for Docker sandboxes and `18087` remains published
  but granted to nobody, so it keeps refusing as it does today.
* Envoy has **one** `egress` listener whose `address` is `0.0.0.0:3128` and whose
  `additional_addresses` are the 64 pool ports. A connection to any of them is
  the same filter chain; only the local port differs, and the local port is the
  identity.
* The assignment lives in `sandbox_hop_ports (node_id, port, sandbox_id,
  environment_id)`, unique on `(node_id, port)` and on `sandbox_id`. It is written
  in the create transaction by a `SECURITY DEFINER` allocator, because the pool is
  per node and crosses tenants. Deleting a sandbox cascades the row and frees the
  port. An exhausted pool is a `409 port.pool_exhausted` at create, never a shared
  port.
* `gateway_proxy_rules` and `relay_proxy_hop` grant exactly the sandbox's own
  port. A gateway sandbox with no assignment gets no hop rule: reaching the proxy
  fails at the gateway, which is loud, instead of being attributed to nobody.
* `mcp.lua` removes any client-sent `x-nestbox-hop-port`, sets it from
  `downstreamLocalAddress()` when that port is in the pool, and sends it with the
  tunnel check. On the terminated listener the local port is `10000`, so the
  header is not set and the source address still identifies a Docker sandbox.
* `internal_check` resolves a pool port in `x-nestbox-hop-port` to its sandbox for
  the authenticated node, without a runner call. An unassigned pool port stays a
  refusal. Without the header it falls back to `resolve_source` as before.
* `write_agent_files` and the create path write the sandbox's own
  `http://host.openshell.internal:<port>` into `env.sh` and the runtime
  environment. The address and the policy therefore cannot disagree.

This is an enforcement in the gateway, not a claim in a header: the supervisor
refuses a connection to any port the sandbox's policy does not list, and each
policy lists one port. A client that writes `x-nestbox-hop-port` itself is stripped
before the check.

## Rejected alternatives

* **Proxy credentials in the URL.** Chrome ignores credentials in
  `--proxy-server`, and `env.sh` may hold no credential (ADR 0055). A URL that one
  client honours and another drops is not an identity.
* **Correlating Envoy's source port with supervisor events.** The supervisor's
  event stream and the proxy's connection log are different clocks; a match is a
  guess under load, and a wrong match attributes one sandbox's traffic to another.

## Pool size

64 is the ceiling for one node in this phase. It is the number of published
loopback ports, one per gateway sandbox, and it bounds the allocation without a
second table. With Docker's userland proxy enabled the publish rule also creates
one forwarding process per port; 64 is accepted for a single node and is the first
thing to re-measure if the host shows forwarding pressure. Raising it means
changing four places together: this range, the compose publish, the listener's
additional addresses and `mcp.lua`. The migration and the Lua constants name them.
The backfill refuses a node that already has more than 64 gateway sandboxes, so a
node cannot silently keep a live sandbox without a port.

## Limits and invalidation

* Inspecting modes (`transparent`, `hybrid`) stay on the Docker runtime (ADR 0052).
  A gateway sandbox is `forward_proxy`; the port identifies the CONNECT and the
  plain request on the `egress` listener, not a decrypted inner request.
* A stopped sandbox keeps its assignment until it is deleted, so a resume does not
  need a new allocation and a recreate keeps the same URL.
* **Invalidation:** an OpenShell version that passes the workload's identity to
  the proxy itself (a verified peer credential or socket identity on the
  supervisor hop) makes the pool unnecessary. Then the header and the table go,
  and `resolve_source` becomes sufficient again.

## Consequences

* Every gateway sandbox consumes one of 64 ports per node.
* An existing gateway sandbox (`desktop-os`) gets a port from the migration
  backfill, but its already-written `env.sh` still names `18087` until the launcher
  rewrites it on the next start. This is a start, not a recreate: no image change.
* The identity is per node and per port; a sandbox moved to another node keeps its
  row and the target node's pool must have that port free (the unique key is
  `(node_id, port)`).
* A missing assignment is a failed sandbox, not an unattributed one: the gateway
  refuses the hop and the console shows a reachability problem (ADR 0069).
