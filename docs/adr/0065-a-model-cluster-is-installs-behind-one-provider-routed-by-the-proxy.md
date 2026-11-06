# ADR 0065 — A model cluster is installs behind one provider, routed by the proxy

Status: Accepted
Date: 2026-11-02


## Context

One local model on one node is a point of failure and a ceiling. An operator who installs
the same model on four GPU nodes wants a sandbox to use "the model" and get any of the
four. Models are granted per scope and reached through the accounting proxy's router
(ADR 0057); a local model is published on the overlay (ADR 0058). Nothing yet let several
installs share one name.

Not to be confused with a *site*, which the console shows where users say "cluster"
(ADR 0064), or the old gateway `clusters` table.

## Decision

* **A model cluster is a named set of installs of one model** in one data center
  (`model_clusters`, `model_cluster_members`). Every member is an install of the
  cluster's `model_key`; members carry a weight. The strategy is `round_robin`,
  `least_loaded` or `failover`.
* **One provider profile points at the cluster.** Creating a cluster creates one
  `local_openai_compatible` profile named after it, with the proxy's cluster path
  (`/c/<cluster_id>`) as endpoint and no secret. Granting a model works as before;
  deleting the cluster deletes the profile unless sandboxes still use it (409).
* **The proxy picks a member per request.** `/c/<id>/<rest>` behaves like the per-sandbox
  router path but chooses the upstream by strategy: weighted round robin (in-memory
  counter), fewest in-flight requests, or first healthy in member order. On a connection
  error the next member is tried once. The answer names the member in
  `x-nestbox-cluster-member`, and accounting records the install id.
* **Health is what is already known**: install state `installed` and provider status
  `reachable`. The proxy reads the cluster through an internal node-token route and caches
  it for 10 seconds.

## Why the proxy and not the control API

The proxy already sits in the model path, already holds the per-sandbox router, and
already attaches keys the sandbox must never see (ADR 0016, 0057). Putting selection in
the control API would put every model request through the control plane and add a hop
that does not scale with token streams.

## Alternatives rejected

* **A load balancer container per cluster.** Another thing to deploy, monitor and secure
  per cluster; the proxy is already there.
* **Several providers and a client-side choice.** The agent would have to know the
  members, and membership changes would rewrite agent configuration.
* **Sticky sessions.** Inference requests are independent; stickiness only unbalances.

## Consequences

Adding or removing a member is live within the cache window and changes no sandbox. A
cluster is a single failure domain for permissions: granting the model grants the cluster.
Round-robin counters are per proxy process, so balance is approximate with several proxies.

## Not built

Clusters across data centers, health probes beyond provider status, autoscaling members
up or down with load.

## Invalidation conditions

If inference moves to a gateway that does its own upstream selection, the proxy's picker
is removed and the cluster only defines membership.

## Amendment 2026-11-06 — the cluster path is served in process, and failover is measured

Measured on the test appliance, where every real installation stores
`http://<node>:8080/v1` as its endpoint. The decision above described the picker;
this amendment records what the running path did instead and what it does now.

### A member base is one `/v1`, whichever form was stored

A profile stores its OpenAI base with `/v1`, and the proxy appends the family's
own `/v1/chat/completions`, so requests went to `/v1/v1/chat/completions` and the
model server answered 404. A base is now normalised where the request is built: a
trailing `/v1` is dropped before the request path is appended, so
`http://n:8080`, `http://n:8080/`, `http://n:8080/v1` and `http://n:8080/v1/` all
reach `/v1/chat/completions`. The same helper builds the grant route and the
member route, so the two cannot drift apart again.

### A sandbox route to a cluster runs in this process

`/s/<sandbox>/r/…` used to forward a cluster grant by HTTP to the proxy's own
`http://accounting-proxy:8099/c/<id>`. That is one hop through a container name
the proxy cannot always resolve, and it wrote **two** accounting rows: one
without a sandbox on the `/c/` path and one with it on the router path. The route
document now names the cluster (`cluster_id`; the `/c/<id>` path is recognised as
the fallback, so a new proxy works with an older control API), and the router
hands the already-inspected request to the member picker in the same process. One
request writes one row, naming the sandbox, the install **and** the node. The
fallback port of a cluster endpoint is 8099 — the port the proxy listens on — not
the 18092 of an earlier draft, which nothing inside the network serves.

### Failover: every healthy member once, and only before the first byte

A request tries members in strategy order, each at most once.

* The connect has its own timeout, `NESTBOX_CLUSTER_CONNECT_TIMEOUT` (5 s). After
  the connection the socket waits `NESTBOX_UPSTREAM_TIMEOUT` as on every other
  path, so a five-second connect limit never cuts a slow answer.
* A connection that is refused or does not open is a member failure: mark it down
  and try the next member.
* `502`, `503` and `504` are also "not serving" and are retried — but only while
  nothing has been sent to the client, which holds until the status line is
  relayed.
* A `500` and every `4xx` are the member's own answer and go straight back. A
  model that says "no" is not a routing failure, and retrying it would run the
  same prompt twice.
* A failure after the connect (the send or the status read) is **not** retried:
  the member may already hold the request, so a retry could produce a second
  completion. The client gets `502 cluster.member_failed`, naming the member.
* Nothing is ever retried once a byte has reached the client.

Answers carry `x-nestbox-member: <install_id>`. The older
`x-nestbox-cluster-member` stays as an alias until the console help text and the
first acceptance script stop reading it.

### Passive health: 30 s, then one trial

A member that failed sits out `UNHEALTHY_FOR` (30 s), and round robin, least
loaded and failover all skip it while it does. When the window has passed, the
next request that picks the member is its **one** trial: the window is re-armed
before the attempt, so ten concurrent requests do not all hammer a member that is
still dead. A successful answer clears the mark, so a member that comes back needs
no probe and no operator. With no healthy member the answer is
`503 cluster.no_healthy_member`, and the sentence names every member with what the
proxy knows about it ("dgx-1 (…) did not answer, dgx-2 (…) sits out").

### `/c/<id>` is not an open door

A grant is the whole permission (ADR 0057), so the published cluster path serves
only a caller that presents `NESTBOX_ACCOUNTING_TOKEN` as a bearer token. A
sandbox never needs it: its router dispatch is a function call, so the node token
stays a node secret. With no token configured the path is closed, not open.

### What "least loaded" means

`least_loaded` picks the healthy member with the fewest **in-flight requests in
this proxy process**, counted per install from the moment the request is picked
until its answer is fully relayed. It is not a load average, not GPU utilisation
and not a cluster-wide number: two proxy processes keep two independent counts,
the same approximation round robin already lives with. The count is per install,
so a member that belongs to two clusters carries the requests of both.

## Addendum (2026-11-06, ADR 0076)

A cluster is still "members behind one provider profile routed by the proxy", but a
member no longer has to be an install. `model_cluster_members` carries either
`install_id` or a provider pair (`provider_profile_id`, `upstream_model`), and
`model_clusters.model_key` is nullable, so a virtual model may route to the gateway or
mix models. `position` is the failover order and replaces `added_at, node name` as the
ordering; the migration backfilled it from that order, so an existing cluster behaves as
before. The proxy view keeps `install_id` for install members and adds `member_id`,
`node` and `upstream_model`; a member keyed by a provider pair reports `install_id: null`
and the proxy keys it by `member_id` (MV1 completes that path).
