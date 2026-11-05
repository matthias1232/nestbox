# ADR 0069 — The egress address follows the sandbox's runtime, and a release covers the site

Status: Accepted
Date: 2026-11-04

## Context

Two defects made the policy layer look broken while every part of it worked.

The first: the environment file a sandbox reads (`$HOME/.nestbox/env.sh`, written by
`write_agent_files`) named the egress proxy through the deploy-wide default. On an
installation whose default runtime is the OpenShell gateway that default is
`http://host.openshell.internal:18087`, an address that exists only inside a gateway
sandbox. A container sandbox in `transparent` therefore pointed Chrome and every agent
launcher at a name it could not resolve. The browser reported a proxy error, not one byte
arrived at the proxy, no decision was recorded, and no alert could exist — while "Allow"
and "Allow all" were stored correctly and had nothing to act on.

The second: the one-click release wrote an exact host and the exact port of the refused
request. A page is almost never one host. `google.com` answers with a redirect to
`www.google.com`; a speed test talks to CDN and test hosts of its own. Each host the rule
missed became a new refusal, a new alert, and (because a `CONNECT` is logged with channel
`tunnel` while the release window was opened on channel `proxy`) an alert the window did
not even dismiss. A single click looked like it did nothing.

## Decision

* **The proxy address is a property of the sandbox, not of the installation.**
  `write_agent_files` derives it through `sandbox_proxy_url(mode, exit)`, which asks the
  sandbox's runtime: a container names the compose service, a gateway sandbox names the
  host. The deploy-wide default stays for the paths that build a *new* container, where the
  runtime is chosen in the same step. An architecture test fails if `write_agent_files`
  names the default again.
* **Starting a sandbox rewrites its agent files.** The launcher reads `env.sh` on every
  agent start, so a start also repairs a sandbox whose environment was written by an
  earlier version. Best effort: a failed write is logged and does not fail the start.
* **A release covers the site.** `POST /sandboxes/{id}/allow` takes `cover`, default
  `site`: the stored rules are `*.host` and `host`, both on every port and every
  protocol. Two rules, because the decider's `*` matches at least one character, so
  `*.example.com` covers the subdomains and `example.com` covers the apex. One label is
  widened: `cdn.assets.example.co.uk` becomes `*.assets.example.co.uk` plus that name.
  An address and a single label are not widened; `*.co.uk` would cover the internet and
  `*.1.2.3.4` nothing. An explicit `cover: "host"` keeps the exact destination.
* **An answer counts whatever its shape.** A rule answers an alert if it matches the
  destination (exact, or a site pattern that contains it), if it was created after the
  first refusal, and whether it belongs to the sandbox or to the whole environment. A
  window answers an alert if its channel is `all`, the alert's own channel, or the
  `proxy`/`tunnel`/`inspected` family that is one hop wearing three names.
* **The gateway policy hop names the gateway address.** `openshell_proxy_endpoint()`
  parses `openshell_proxy_url()`, not `egress_proxy_url()`. The latter follows the
  deploy-wide default runtime, so on a box whose default is Docker while gateway
  sandboxes keep running it granted `egress-proxy:3128` — a hop no gateway sandbox uses.
  The gateway policy is about gateway sandboxes, so it names their address. (Amendment
  2026-11-05, found on the appliance.)
* **The proxy hop is a relay, not an inspected endpoint.** The egress proxy is the one
  destination in a gateway policy that is not an API: its client sends absolute-form
  requests and `CONNECT` for other hosts. A compiled `protocol: tcp` entry still has its
  bytes read as an HTTP request to the endpoint, which OpenShell refuses as
  `request_authority_mismatch` with a 403 before any byte reaches Envoy: no decision, no
  alert, and the sandbox looks offline. Every compiled entry for
  `host.openshell.internal:18087` is therefore written as `tls: skip` without a request
  protocol — OpenShell's documented relay. The destination stays allowed, the request is
  not inspected twice, and the decision stays in the proxy (ADR 0058).
* **The publish stays loopback.** `127.0.0.1:18087:3128` is correct even though the
  sandbox is on no network: OpenShell's policy DNS resolves `host.openshell.internal`
  inside the sandbox to a synthetic address the supervisor connects from the host's own
  network namespace, so the loopback listener answers. Moving the publish to the bridge
  address would expose the proxy to every LAN host and answer a question nobody asked
  (ADR 0058: loopback only, never a LAN interface).
* **The name is resolvable only after the policy is applied.** Policy DNS answers
  a name because the *applied* policy names it, and a new sandbox starts from
  `base_policy_file()` with `network_policies: {}`. The relay entry therefore
  exists only after `sync_openshell_policies` has pushed the compiled policy; a
  recreate followed immediately by a request fails in DNS with "Could not resolve
  proxy: host.openshell.internal", before Envoy and before any decision. Measured
  on `desktop-os` on 2026-11-05: the sandbox started at 20:43:58, the first push
  happened at 21:06:12, and the name answered `198.18.0.9` afterwards.
  `ensure_proxy_hop` guarantees the entry is in every compiled gateway policy;
  the creation-to-push window remains and is named in ADR 0052's amendment
  (2026-11-05).

## Why not the alternatives

* *Keep the deploy default and teach the container to resolve the gateway name* — the
  container runs on an `internal` network with no route and no DNS for that name; it would
  mean publishing the proxy where the runtime network cannot reach it.
* *Widen every rule a caller creates* — an operator who names one host means one host.
  Widening belongs to the click that says "site", not to the storage layer.
* *Let the console send the wildcard itself* — then the API would accept patterns from any
  caller, and "plain host name" would stop being a rule the server can hold.
* *One `*` pattern for everything* — the decider's glob needs at least one character, so
  a single pattern can cover the subdomains or the apex, never both.
* *Leave `tunnel` out of the window family* — the names describe the same hop from
  different listeners; a user who releases "all traffic for 15 minutes" means the whole hop.

## Invalidation

Revisit the widening rule if a host matcher ever gains an explicit wildcard semantics that
distinguishes zero labels, or if a public-suffix list becomes available: `*.co.uk` is
broader than its user expects and a suffix-aware widening would be more precise than the
label-count rule used here.

Revisit the alert exclusion for the proxy host once the OpenShell gateway forwards
`CONNECT`: the leak disappears with the defect, and the exclusion is then dead code.
Amendment 2026-11-05: the relay above forwards it, so the denial that exclusion was meant
for should no longer appear — drop the exclusion wherever the alert filter still has it,
with the next change there, not as part of this fix.
