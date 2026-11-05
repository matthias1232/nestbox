# Egress: from a click to a page that loads

What breaks a sandbox's internet access, in the order it fails, and what to check
when a release looks like it did nothing. Every step here has cost a session
before it was written down (ADR 0069).

## The chain

1. **The proxy address in the sandbox.** `write_agent_files` writes
   `$HOME/.nestbox/env.sh` from `sandbox_proxy_url(mode, exit)`, which asks the
   sandbox's *runtime*: a container gets `http://egress-proxy:3128`, a gateway
   sandbox gets `http://host.openshell.internal:18087`. The launcher re-reads the
   file on every agent start, and a start rewrites it. A container told about the
   gateway address resolves nothing: Chrome says "proxy error", no request reaches
   Envoy, no decision exists, no alert exists.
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
   sandbox's source IP. Order: a DNS deny beats everything except `off_allow_all`;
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
asserts the channel the decision really recorded rather than any channel.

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
