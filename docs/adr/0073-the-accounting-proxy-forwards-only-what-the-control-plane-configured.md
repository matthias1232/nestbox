# ADR 0073 — The accounting proxy forwards only what the control plane configured, and a sandbox proves its name

Status: Accepted
Date: 2026-11-05

## Context

The accounting proxy was reachable from a sandbox as an open way out. Measured on the
appliance: a request from `desktop-01` to `example.com` through the egress proxy answered
`403` with a decision and an alert; the same request through `http://accounting-proxy:8099`
answered `200` with no decision and no alert.

Two properties made that possible.

* **Any upstream was accepted.** `upstream_for` built the destination from the path family
  (`/v1/messages` is Anthropic, `/v1/chat/completions` is OpenAI) and let an
  `X-Nestbox-Upstream` header or a `/u/<scheme>/<host>/` segment override it with any
  `http(s)` host. The service sits on the `control` network, which has a default route, and
  its port is published on `127.0.0.1:18099` and forwarded to gateway sandboxes at
  `host.openshell.internal:18099`. So a sandbox's traffic left the appliance without the
  egress policy ever being consulted.
* **The name in `/s/<name>/` was not authenticated.** `routes_for` and `record_row` took the
  name as given. By the code, one sandbox could ask the router for another sandbox's
  grants — including the `Authorization` value `route_authorization` injects — and book
  usage on it. The same held for `handle_cluster` (`/c/<cluster>/…`), which also read a
  sandbox name from a header.

The accounting proxy exists to make model traffic *accounted* and *privacy-checked*. A
destination it invented, and an identity it believed, defeat both purposes at once: nothing
is decided, and what is written into the ledger can be another workload's.

## Decision

* **The upstream is what the control plane configured for that sandbox.** A new internal
  route `GET /api/v1/internal/accounting/upstreams/{sandbox}` (accounting token, the same
  bearer the proxy already uses for `/internal/accounting/models/{sandbox}`) answers the
  upstream bases that belong to one sandbox — the endpoints of its effective model grants
  and the inference gateway its environment was created with. The proxy caches the answer
  for 10 s, exactly as it caches the model routes. A destination matches only on scheme,
  host and port; anything else is `403 upstream.not_allowed` and nothing is forwarded. An
  empty or unreachable list refuses too: the proxy never falls back to "the caller
  probably meant the default".
* **A sandbox proves who it is.** The path becomes `/s/<name>.<mac>/…`, where `<mac>` is the
  truncated HMAC-SHA256 of the sandbox id under the appliance's secret master key
  (`vault_key` in the secret directory), derived on every use and never stored. The proxy
  does not hold the key: it presents name and mac to the control API in the same upstreams
  call, which resolves the sandbox, recomputes the mac and compares it in constant time.
  A missing or wrong mac answers `401`, with no routing and no row. The mac is 16 hex
  characters (64 bits) — enough that it cannot be guessed, and it is not a bearer credential
  in the sense of rule 7: it authorises nothing but the one path prefix that names its own
  sandbox.
* **No new secret file.** The key already exists (`vault_key`, 64 hex characters, generated
  by `init-data`, never in the database, never rotated without re-encrypting the store). The
  mac is derived from it with the domain separator `nestbox-accounting-mac:v1:`, so a
  deployment has nothing to provision and the derivation cannot be reused for another
  purpose.
* **`X-Nestbox-Upstream` is no caller input.** A sandbox's header is dropped and ignored.
  The header survives only on a request that also presents the accounting token in
  `X-Nestbox-Accounting-Token`, which is the operator path (a probe from the box); a sandbox
  holds neither that token nor the ability to set `X-Nestbox-*` through the egress proxy,
  which already drops them.
* **A refusal leaves a trace an operator sees.** Every refused relay reports one `network`
  deny event for that sandbox with channel `accounting`, so it appears in `GET /alerts` and
  can be answered like any other refused destination. A refusal that cannot be attributed
  (no name, no mac) is logged and nothing is stored.
* **`/c/<cluster>/…` is not an open way out and is left without a mac.** Its destination is
  never the caller's choice: it is the member list of one cluster the control plane defined,
  resolved through the accounting token, and no credential is injected — the caller's own
  `Authorization` is forwarded as on any path. The only forgeable part was the sandbox name
  in a header, so `handle_cluster` stops reading `x-nestbox-sandbox`: a cluster row is
  attributed by cluster id and install id, which the console already shows, rather than by a
  name the caller typed. It gets no mac because the endpoint is written by
  `model_cluster_service::endpoint_for` into a cluster's published `endpoint` — a URL an
  operator may have copied — and a mac in it would have to be re-issued per sandbox; the
  destination being fixed is what makes that acceptable.

### Where the mac is written, and ADR 0055

The mac belongs in the model base URL, because that is the value the agent hands to the
proxy. `provider_service::environment_for_sandbox` is the one function that rewrites those
bases (`route_through_accounting` for a gateway, `apply_model_grants` for the router), so it
appends the mac once and every consumer follows: the container environment, the launcher's
per-mode block and the agent config files (`~/.claude/settings.json`,
`~/.config/opencode/opencode.json`).

The launcher rewrites it a second time, in `gateway` mode only. A container's environment is
written when the sandbox is created, so a sandbox that already runs when this lands — or one
whose deployment key is replaced — would keep a base URL without the proof until it is
rebuilt. `mac_rewrite_for` turns `/s/<name>/` into `/s/<name>.<mac>/` at every agent start,
which is cheap, idempotent, and the same place the runtime-specific origin is repaired
(ADR 0069). A pack with no model endpoint (a desktop) has no base URL at all, so it has
nothing to prove and nothing to repair; its traffic never goes through this service.

`env.sh` stays free of it. ADR 0055 keeps that file to what is true in both sign-in modes —
PATH, the proxy, the trust bundle — and forbids the gateway credential because a sourced
file cannot follow a mode. The mac is neither: it names the sandbox in an address that only
`gateway` mode uses, so it is written where the address is (the launcher block and the agent
config), not into the file every login shell reads.

## Why not the alternatives

* **Matching the source address.** The obvious "only the sandbox whose container IP this is
  may relay" does not survive the two runtimes. A Docker sandbox has its own address on
  `nestbox_runtime`, but a gateway sandbox's hop arrives from loopback (`socat` on
  `host.openshell.internal:18099`), and on a joined node the hop arrives from that node. The
  proxy would have to trust an address that is either shared by everything on the box or
  absent. It cannot distinguish two Docker sandboxes behind the same NAT address either.
* **Routing this service through Envoy.** The desired end state is one policy point, and
  Envoy already is that point for `proxy` and `tunnel` traffic. But the proxy speaks the
  provider's dialect and needs the *grant's* credential, so Envoy would have to terminate TLS
  and re-originate with a per-sandbox credential — turning a policy proxy into a credential
  holder. The egress chain is also not present for a joined node's `accounting-proxy:8099`.
  The allow list keeps the decision where the credential and the grant already are.
* **Trusting the name because the egress proxy dropped the headers.** The name is in the
  *path*, not a header, so nothing between the sandbox and this service can strip it. Any
  process on `nestbox_runtime` can type another sandbox's name.

## Consequences

* A model request is refused while the control API is unreachable and nothing is cached
  (10 s). That is the intended trade: the control plane is the only authority on what a
  sandbox may reach, and a proxy that guesses during an outage is exactly the hole this ADR
  closes. A cached answer keeps working for its 10 s.
* The mac changes if the sandbox id changes or the secret master key is replaced, and the
  agent config is rewritten by the next `write_agent_files` — which a restart already runs.
* `deploy/scripts/acceptance-egress.py` gains the `accounting-bypass` step: the four probes
  (own prefix with a foreign upstream, the same with the header, no mac and a foreign mac
  answered `401`, and the refusal in `/alerts`) run from inside the sandbox on both runtimes.
  `acceptance-agent-mode.py` now requires the mac in the base URL it finds. A sandbox
  without a model endpoint has no proof to present, so the egress step reports a WARN there
  (both refusals still hold) and the full set is proved on an agent sandbox.
* The ledger can no longer be booked on a name a caller typed, and the credential of one
  sandbox's grant can no longer be borrowed by another.
* The alert's wording is generic: the event carries `rule_name`
  `accounting.upstream_not_allowed`, while the alert list's `reason` word falls back to
  `no_rule` because it reads `detail->>'reason'`, a key a network event does not have. The
  channel (`accounting`) is what tells it apart; widening the alert query is a separate
  change.

## Invalidation

Revisit if the accounting proxy is merged into the egress proxy's process (one policy point,
one credential holder), or if a sandbox's identity becomes available to the network layer
(per-sandbox network namespaces with a resolvable name), which would make the mac
unnecessary.
