# Egress: from a click to a page that loads

What breaks a sandbox's internet access, in the order it fails, and what to check
when a release looks like it did nothing. Every step here has cost a session
before it was written down (ADR 0069).

## The chain

1. **The proxy address in the sandbox.** `write_agent_files` writes
   `$HOME/.nestbox/env.sh` from `sandbox_proxy_url(mode, exit, hop_port)`, which
   asks the sandbox's *runtime*: a container gets `http://egress-proxy:3128`, a
   gateway sandbox gets `http://host.openshell.internal:<its own pool port>`
   (ADR 0072). `18087` is still published but granted to no sandbox, so it
   refuses. The launcher re-reads the file on every agent start, and a start
   rewrites it. A container told about the gateway address resolves nothing:
   Chrome says "proxy error", no request reaches Envoy, no decision exists, no
   alert exists.
   In a gateway sandbox the name is not in `/etc/hosts` and the sandbox has no
   interface: OpenShell's policy DNS answers it with a synthetic address and the
   supervisor connects from the host's own network namespace to the loopback
   publish. `docker exec <sandbox> getent hosts` is therefore not the sandbox's
   view; ask `openshell sandbox exec` instead.
2. **The gateway policy hop.** Before the sandbox's bytes reach Envoy, OpenShell
   checks the connection against the sandbox policy. The hop must be there and
   must be a relay: `tls: skip` without a request protocol. A `protocol: tcp`
   entry is still read as an HTTP request to `host.openshell.internal`, and the
   proxy's absolute-form target and `CONNECT` fail as
   `request_authority_mismatch` with a 403 that never reaches the proxy. That is
   the shape a compiled policy had (ADR 0069, amendment 2026-11-05).
3. **Chrome's own configuration.** `nestbox-desktop` passes `--proxy-server` from
   that environment plus a loopback bypass list, so a Chrome that ignores the
   variables does not go direct.
4. **The CA in Chrome's store.** In `transparent` and `hybrid` the broker re-signs
   every connection. Chrome ignores `SSL_CERT_FILE`, so `nestbox-desktop` imports
   `/run/secrets/egress-ca.crt` into `~/.pki/nssdb` and verifies it; the outcome is
   in `~/.nestbox/ca-state` (`trusted` / `failed` / `missing`). An untrusted CA
   looks like a block but the proxy logged `allow`, so no alert appears.
5. **The decision.** Envoy asks `GET /api/v1/internal/policy/check/` with the
   sandbox's source IP (a gateway sandbox's hop comes from the box's loopback and
   carries no such IP — see "Checking a gateway sandbox"). Order: a DNS deny beats
   everything except `off_allow_all`;
   then a covering window; then the first matching rule by priority; otherwise
   default deny. `deny` → 403, `allow` → the request proceeds, and in an inspecting
   mode the broker terminates and re-encrypts.
   The DNS rules are consulted only when the answer so far is not a deny
   (`policy_service::check`, `response.decision != Deny`): a deny cannot be
   sharpened, and the request is refused either way. So a DNS deny is visible as a
   request that *would have been allowed* — a window or a network rule let it
   through — and is refused with `reason: "rule"` and the explanation "The name
   … is blocked by the DNS rule …".
6. **The answer.** A stored rule answers the alert when it matches the host exactly
   or through its `*.site` pattern and was created after the first refusal; a
   window answers it when its channel is `all`, the alert's channel, or the
   `proxy`/`tunnel`/`inspected` family. A `CONNECT` is logged as `tunnel`, which is
   why a window opened on `proxy` alone used to leave the alert standing.

## Where a DNS deny is visible

The rule is one rule on both runtimes; the place where the name is denied is not.

- **A gateway sandbox (`openshell`) resolves names itself.** OpenShell's policy
  DNS answers the lookup, the refusal is a DNS event, and the alert is on channel
  `dns`. A working resolver is the precondition, so a lookup that fails for a
  reason of its own proves nothing.
- **A Docker sandbox has no resolver.** Its network is the internal `runtime`
  network, which has no DNS server beyond Docker's own container names, so
  `socket.gethostbyname` fails for every external name — with or without a rule.
  Nothing can be learnt from a lookup there, and the proxy is the only party that
  sees the destination: it resolves the name itself after the decision. The deny
  is therefore proved at the proxy, by a request that a window allows and the
  rule then refuses (`reason: "rule"`).
- **The alert lands on the channel the proxy logged.** A refused HTTPS request is
  a `CONNECT` the proxy answered with 403 before any TLS, so the channel is
  `tunnel` — a refused `CONNECT` never reaches the terminator and is never
  `inspected`. A refused plain-HTTP request is `proxy`. `dns` is the channel of a
  resolver event and cannot appear on this runtime.

`deploy/scripts/acceptance-egress.py` branches on `runtime_kind` for this reason:
step 8 reads the resolver on a gateway sandbox and drives the proxy on Docker, and
asserts the channel the decision really recorded rather than any channel. On a
gateway sandbox it also requires the lookup to fail *after* the rule was created:
the resolver there is OpenShell's policy DNS, and a name it refuses on its own
(e.g. `policy_dns_ineligible`) produces an alert that proves nothing about a
Nestbox rule.

## Checking a gateway sandbox

The sandbox's own commands must go through the platform's route,
`openshell sandbox exec <name> --no-tty --no-login-shell -- sh -s`, never through
`docker exec`: a gateway sandbox runs with `network=none`, so `docker exec` sees a
namespace where `host.openshell.internal` does not resolve, no policy DNS exists,
and every proxy step fails for a reason the sandbox does not have. Measured on
`desktop-os` on 2026-11-05: `docker exec … getent hosts host.openshell.internal`
fails, the platform route answers `198.18.0.9` and connects to 18087.

One limit of that route remains open (R2-19); a second was closed by ADR 0072:

- **The proxy cannot tell which sandbox is calling, without the hop pool.** The
  supervisor dials the loopback publish from the box's own network namespace, so
  Envoy has no sandbox source IP to send. ADR 0072 closes this: each gateway
  sandbox has its own published port, its policy allows only that port, and
  `mcp.lua` reports the local port as `x-nestbox-hop-port`; `internal_check`
  resolves that port to the sandbox for the authenticated node. A sandbox without
  an assignment is still logged with `"sandbox": null` and refused before any
  rule or window, so a missing assignment is a failure, not an unattributed
  allow.
  This entry stays here as the fallback diagnosis; it is no longer an open
  limit.
- **A process's environment cannot be read.** `/proc/<pid>/exe` and
  `/proc/<pid>/environ` of every sandbox process are `Permission denied` from the
  exec session (a sibling started by another exec is denied too), while
  `/proc/<pid>/cmdline` is readable. Step 1 therefore cannot see Chrome's
  environment through this route and says so; it does not treat that as
  agreement.
- **Policy DNS does not read the control API's DNS rules.** A lookup of a denied
  name still resolves to a `198.18.0.x` synthetic address, and the only `dns`
  alert is OpenShell's own `policy_dns_ineligible`, which appears without any
  Nestbox rule. A DNS deny is enforced at the proxy for a Docker sandbox, but a
  gateway sandbox's resolver does not enforce it.

## The hop pool (ADR 0072)

`18100-18163` on the host loopback, one port per gateway sandbox. Compose
publishes the range, Envoy listens on all of it with the same `egress` filter
chain, and the assignment is the row in `sandbox_hop_ports`. The sandbox's
OpenShell policy allows only its own port, so the gateway — not a header — is what
enforces the identity. `mcp.lua` strips a client-written `x-nestbox-hop-port` and
sets it from `downstreamLocalAddress()`; `internal_check` maps
`(node_id, port)` to the sandbox without asking a runner. A pool port with no
assignment is refused.

What to check when it does not work:

- `SELECT node_id, port, sandbox_id FROM sandbox_hop_ports;` — is the sandbox in
  the pool, and is the port the one `env.sh` names?
- The policy's only relay must be `host.openshell.internal:<that port>` with
  `tls: skip` (step 2 above).
- `env.sh` is rewritten on the next start. A sandbox that only received a port
  from the backfill keeps the old `18087` in its running environment until then.
- An exhausted pool is a `409 port.pool_exhausted` at create; it is not a proxy
  fault.

## When the check is slow or does not answer

A refusal an operator cannot act on is a bug, even when the refusal is correct.
Three facts keep a slow check from becoming a silent one, and one of them is a
cache that hides no miss.

- **The address cache (API).** `internal_check` learns who is asking from the
  sandbox's address when no hop port names it. That used to mean one runtime
  listing per request, and a listing can take seconds on a node with many
  images, so the check timed out. `policy_service::sandbox_name_for_address`
  keeps a per-node address → sandbox-name map for **5 s**, refreshes it one call
  at a time, and never stores a miss: an address the listing does not name is
  absent, and the next call lists again. This is a short-lived copy of a runtime
  fact, not control state — PostgreSQL stays the single control store, and the
  map being lost costs one listing.
- **The timers, inner before outer.** The runner listing gets **1.5 s**
  (`ADDRESS_LIST_TIMEOUT`); the tunnel check's own call and all three
  `ext_authz` filters get **4 s**. The inner timer must expire first, so the API
  can still answer "no sandbox identified" as a decision instead of the proxy
  answering with a bare status.
- **A missing answer is named.** A non-200 without `x-nestbox-decision` is not
  an answer: `check_tunnel` answers 503 with `deny` and
  `decider_unreachable`, and `ext_authz` answers 403 the same way. Ingest reads
  a 403/503 with no decision as `decider_unreachable`, and resolves a line with
  no sandbox through the same address cache using `source_ip`, so the refusal is
  attributed to its sandbox and an alert exists. The alert says: "The policy
  check did not answer in time. Allowing this destination will not help; try
  again." The allow buttons stay: the operator may still answer the destination.

### `status 0, decision null` is not this

The proxy also logs lines with `status` 0 and no decision. Measured on the box
(24 h, 4,997 stored lines): `listener: proxy`, `channel: tunnel`, no SNI, no
verdict, p50 126 ms and p95 571 ms, and the hosts are Chrome's speculative
`CONNECT`s (`www.google.com`, `clients2.google.com`, `redirector.gvt1.com`). A
`status` of 0 means Envoy wrote no response at all: the client reset the stream
(or the tunnel's 10 s idle timer closed it) while the check was in flight, so
the check was cancelled and no decision ever existed. Nothing was refused, so
no alert is owed and there is nothing to fix. The silent-refusal defect looks
different: `status` 403/503, duration at the timer (≈2000 ms before the 4 s
timers), and a host the sandbox really wanted (e.g. `r.cdnst.net`).

## What a release covers

`POST /sandboxes/{id}/allow` defaults to `cover: "site"`: `*.host`, every port,
every protocol. That is deliberate — `google.com` redirects to `www.google.com`, a
speed test talks to CDN and test hosts, and each missed host was a new refusal. A
caller that wants the narrow rule sends `cover: "host"`.

## Known limits

- `desktop-os` on the OpenShell runtime is created in `forward_proxy`; the inspecting
  modes are routed to Docker (ADR 0052). The gateway used to refuse `CONNECT` to the
  proxy at the policy boundary, and the relay in step 2 removes that refusal, so the
  runtime choice deserves a re-test before the limit is kept. Until then: a refusal in
  the policy for `host.openshell.internal` itself is a missing or non-relaying hop,
  not a destination to release.
- The inspected hop upgrades WebSockets. `egress_terminated` carries an
  `upgrade_configs` entry for `websocket` and runs the filters that decide a
  request (a handshake-only Lua filter, `ext_authz`, `router`), so a `wss://`
  connection in `transparent` is decided, logged and — with a rule for its host —
  allowed like any other request. The buffer filter is left out of that upgrade
  on purpose: a body held in a buffer cannot also be a stream, which is the same
  reason the `CONNECT` routes disable it.
- The upgrade's Lua filter is **not** `extensions/mcp.lua`. An upgraded request
  never completes its body: the bytes after the headers are the socket, so
  `handle:body()` in `mcp.lua` yields for as long as the connection lives. When
  the upgrade list named `mcp.lua`, the chain stopped there, `ext_authz` was
  never asked, and the tunnel's idle timeout closed the stream — the client's
  trace was `CONNECT 200`, `TLSv1.3`, then `handshake: closed without a status
  line`, with no decision in the log. The inline script in `envoy.yaml` does the
  header half of `mcp.lua` and nothing that reads a body; keep the header list in
  step with the file. The cost is that MCP body recognition does not run on an
  upgraded connection, which is honest: a stream has no body to read.
- A plain `ws://` is still not upgraded. It never reaches the inspecting hop
  (only `CONNECT` does), and the 3128 listener upgrades `CONNECT` alone, so the
  handshake leaves as a plain GET and the server answers 400. That listener is
  not a one-line change: it names its two Lua filters the same, and an upgrade
  filter list selects filters by name.
- The hop's timers are unchanged. An upgraded socket that sits idle is still
  closed by the timers on the way there — the route's 60 s and the `CONNECT`
  tunnel's 10 s — so a client that expects minutes of silence must send a
  keepalive or reconnect.

## Check it on the box

```sh
# what the sandbox was told
docker exec nestbox-sandbox-desktop-01 sh -c 'env | grep -i proxy; cat ~/.nestbox/ca-state'
# what Chrome does with the page
docker exec nestbox-sandbox-desktop-01 curl -s http://127.0.0.1:9222/json
# what the proxy decided
docker logs --since 5m nestbox-egress-proxy-1 2>&1 | grep -E 'decision|listener'
```
