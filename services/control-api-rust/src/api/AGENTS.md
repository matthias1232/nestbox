# api/ — HTTP

## Purpose

Read the request, check what it claims, delegate to a service, format the answer.

Nothing here contains a rule or a query. That is not stylistic: a handler that
queries the database is a handler that can bypass the tenant scope and the
permission check, and it is the exact shape that dissolved the previous version
of this service.

## Dependencies

- May use: `services`, `domain`, `error`, `security`, `state`
- Must not use: `sqlx::*`, `store::*` directly, `runtime::*` directly

The architecture test enforces the last two.

## Security rules

1. Identity comes from the `Auth` extractor, which is the only place a credential
   is read. CSRF is enforced there too, for session requests only.
2. A handler never trusts a body to name its own environment or actor; both come
   from the principal.
3. A path parameter is parsed into a typed value (`Uuid`) by the extractor, so a
   malformed id is a 400 before any logic runs.
4. An id supplied in a create body is ignored where the database assigns one.
5. Either credential — a session cookie or an API token — may name the data
   center it works in with `x-nestbox-environment`. The extractor hands the id to
   `auth_service::principal_for_environment`, which checks membership, so the
   header can never widen what a credential reaches: a data center without a role
   is a 403 and an unknown id a 404. Without the header nothing changes, and a
   malformed header is ignored rather than refused, because a request that would
   have worked must not fail over an optional hint. The acceptance script relies
   on this: it sets the header and asserts `/auth/me.environment_id`, so a run
   cannot silently grade an empty data center.

## Files

| File | Routes |
|---|---|
| `mod.rs` | Router composition and layers |
| `principal.rs` | The `Auth` extractor: session, token, CSRF, `x-nestbox-environment` |
| `auth.rs` | Login, logout, identity |
| `system.rs` | Health, readiness (database state plus `disk_free_bytes` from the host load, `null` when the runner does not answer within 2 s; the status code never depends on the disk), runtime, OpenAPI, environments, audit |
| `sandboxes.rs` | Sandbox list, detail, create (including the optional `gpu_count`), actions (`start`, `stop`, `restart`, `update_image`, each taking an optional `reason` that reaches the audit), recreate and delete (`?reason=`, delete also `?keep_data=`: false removes the roots the sandbox alone uses, container → files → rows), logs, exec, stack membership (`PUT /sandboxes/{id}/stack`) |
| `sandboxes_settings.rs` | A sandbox's supervisor settings: read the thresholds, write them back |
| `policies.rs` | Policies (with the kind derived from their sections), the revision history, rules, drafts, traffic windows, and the node-token egress check (`feat/policy-decider`); `internal_check` attributes a request by a verified `Proxy-Authorization` credential first, answers 407 for one that does not verify, and only falls back to the source address when none was presented (ADR 0075) |
| `telemetry.rs` | History, facets, ingest, and the node-token batch from an egress proxy |
| `events.rs` | SSE streams |
| `cluster.rs` | Gateways, supervisors |
| `providers.rs` | Provider profiles, probe, and `POST /providers/scan` (registered; MS1 fills it) |
| `models.rs` | Catalog per node with filters, per-node hardware, facets, requirements, installs with reservations, editing an install (`PATCH /models/{key}/install`), uninstall (`POST /models/{key}/uninstall?delete_artifact=true` removes the file on that node), sync, and `GET /models/directory` (origin, state, holders; ADR 0076) |
| `model_directory.rs` | `GET /users/me/models` (the caller's shelf) and `GET`/`PUT /environment/model-access` plus its preview: the ME1 switch and what it would cost (ADR 0076) |
| `nodes.rs` | Nodes with budget and sandbox count, one node, its sandboxes, display rename, probe through the runner |
| `packs.rs` | Baselines, agent packs, tool catalog with `?baseline=` resolution, and the live package catalogue |
| `recipes.rs` | Recipe CRUD, build, instantiate, apply-template (`feat/recipes-build`) |
| `image_templates.rs` | Image templates: list, default, create, read, replace, delete |
| `persistent_roots.rs` | Roots, mount, dismount, usage, the archived list and its restore, and restoring a snapshot into a new root |
| `sandbox_agents.rs` | Agents inside a sandbox: list, add, remove with `keep_persistent` |
| `jobs.rs` | Jobs, schedules |
| `metrics.rs` | Resource history, node sample ingest, process table |
| `inventory.rs` | Snapshot and refresh |
| `stack.rs` | `GET /sandboxes/{id}/stack-topology`, `GET /system/components`, component logs |
| `access.rs` | SSH key, one-time download (PEM, or a PuTTY `.ppk` with `?format=ppk`; either spends the single chance), rotation, ports, sessions, `GET /sandboxes/{id}/connect`, `PUT /nodes/{id}/endpoint` (`feat/sandbox-access`) |
| `traffic.rs` | Traffic rows for one sandbox and for the whole environment, the denied-destination decisions view, one body, map edges, effective policies, MCP calls (`feat/live-traffic`) |
| `mcp.rs` | MCP registry and sandbox attachments, and the discovery trigger |
| `media.rs` | Media settings, a sandbox's choice, renders and assets, and the media-token bridge |
| `sandboxes_terminal.rs` | The terminal WebSocket and the stored tab list a reload reopens (`feat/terminal`) |
| `display.rs` | `GET` and `PUT /sandboxes/{id}/display`: the monitor layout of a desktop sandbox (U10a). The `PUT` body is `{ layout, expected_applied_at }`; a stale stamp is a `409 display.changed` whose `details` carry the current layout |
| `topology.rs` | The cluster graph, its live edges (`feat/live-traffic`), and — with `?layer=network` — the network layer from `topology_service` |

The Admin Center's read endpoints (`traffic.rs`, `topology.rs`) take a window and
return a bounded page. `GET /topology` without `?live=` is the static graph
unchanged; the parameter only appends edges, so a renderer that knows the static
kinds keeps working.

`models::hardware_json` is the one shape for a machine: the catalog envelope,
`GET /models/hardware`, and `POST /nodes/{id}/probe` all use it, so it always
names the node, its status, and whether containers there can have a GPU next to
the measurement. A second shape would let those three drift apart.

## Work packages

A route may be registered and documented before its handler exists: the stub
answers `501 server.not_implemented`. This is how parallel packages share one
contract. A package fills the handler bodies in its file and touches nothing
in `mod.rs` or `openapi.rs`.

## Extending

Add the handler to the file of its resource, then add the route in `mod.rs`
**and** the operation in `openapi.rs`. The OpenAPI test fails if a route is
documented without existing, or the reverse.

## The terminal route

`GET /sandboxes/{id}/terminal` is the only WebSocket in this layer, and it is
still a handler and not a rule:

1. the `Origin` header is checked against `config.origins` and against the
   request's own host, because a WebSocket is not covered by the same-origin
   policy and a session cookie is. A request without an `Origin` is accepted only
   for a bearer token;
2. `terminal_service::open` runs **before** the upgrade, so a missing permission,
   a stopped sandbox, or a full quota is a 403, a 409, or a 429 with a message;
3. after `on_upgrade`, `BrowserSocket` adapts axum's messages to the service's
   `ClientFrame`/`ServerFrame` port, and `attach` runs the session.

The close frame the console shows comes from the service; the handler only adds
the WebSocket close. A refusal that happens before the upgrade is a normal HTTP
error with the published envelope, which is why the terminal route is the one
place in this layer where a quota is a status code rather than a frame.

`sandboxes_vnc.rs` is the desktop route. It follows the terminal's rules: the
origin is checked first, the permission and the sandbox state before the
upgrade, and then frames are moved between the browser and the runner without
being read. Driving needs `SandboxExec`; `?view=1` needs only `SandboxRead`, and
a caller without `SandboxExec` is view-only even without it — the runner then
drops all input. Each connection is a `desktop` presence row, opened after the
upgrade and closed when the stream ends; a failure there is logged and never
ends the stream. `pump` sends one close frame on each socket when either
direction ends: dropping the halves closed the TCP connection without one, so
the runner kept its bridge until its reader failed and the browser saw a clean
end as an unclean disconnect (1006) and reconnected. `GET /sandboxes/{id}/live/{kind}` (in `metrics.rs`) is the read-only
live view (`connections`); the kind is a closed list. `POST
/sandboxes/{id}/deny` creates an exact deny rule at priority 50, above the release, so a
refusal an operator said no to stays out (ADR 0069). `/sandboxes/{id}/allow` creates an
enabled allow rule in one step (idempotent) —
the one-click release from the Traffic tab. `cover` decides the width: `site` (the
default) stores `*.host` and `host`, each with every port and protocol, because a page
is never one host and one glob cannot cover both the subdomains and the apex; `host`
stores the exact destination (ADR 0069).

`display.rs` is the monitor layout of that desktop: `GET` reads it and `PUT`
replaces it, both through `display_service`. Reading needs `SandboxRead` (a
viewer already sees the same screen), writing needs `SandboxExec` (the same
permission as VNC input). The `PUT` body carries `expected_applied_at`; a
mismatch is a `409 display.changed` with the layout that is on the screen now,
so a console redraws instead of overwriting a change an agent made in between.

## Multi-tenant and multi-node routes

`tenancy.rs` (organisations, sites, grants, invitations), `oidc.rs` (sign-in providers, callback),
`node_join.rs` (join tokens and the public join routes, node package, moves), `images.rs` (registry,
assignments, matrix), `hosting.rs` (provider accounts, rented machines, cloud-init). The join routes and
the invitation preview are public on purpose: the token in the path is the credential. A join token
request may name its network gateway, attachment, direction, SSH path, role, LAN address and egress
lock; omitting all of them asks for the same token as before ADR 0072, and the join call reports the
LAN address a script detected. The lock travels in the token, so the `join` route reads it from the
token instead of hard-coding `strict` (N1); a gateway's token always reads `exit_local`.

## Workbox control routes

`agent_auth.rs`, `control.rs`, `presence.rs`, `rule_bulk.rs`, `model_grants.rs`,
`model_readiness.rs`, `node_connect.rs` and `move_preflight.rs` carry the workbox's endpoints. Each
handler parses, authorises through `Auth`, and delegates; the two internal routes
(`accounting/models/{sandbox}`, `node/egress-lock`) authenticate a service instead — `node/egress-lock`
verifies the node token in the service, with the same check that guards the node package fetch.
| `chats.rs` | Chat turns, groups, one turn, the live-watch audit |
| `model_grants.rs` | Grants list/create/delete, the sandbox's effective models, the accounting payload, and `PATCH /model-grants/{id}` / `POST /model-grants/bulk` (registered; MP1 fills them) |
| `model_directory.rs` | The caller's shelf and the environment access switch with its preview (ADR 0076) || `chat_live.rs` | The internal live report from the broker and the accounting proxy; a node may only report for a sandbox it hosts (OP A13) |
| `privacy_exceptions.rs` | DLP exceptions: list, create, delete |
| `privacy_refusal.rs` | A refusal without a finding, reported by the proxy; a node may only report one for a sandbox it hosts (OP A13) |
| `quick_allow.rs` | Allow rules with an end: `POST /sandboxes/{id}/quick-allow`, `GET /sandboxes/{id}/quick-allow` (A15) |
| `preferences.rs` | `GET`/`PUT /users/me/preferences`: the caller's own UI preferences (`alertPopups`), own row only, no permission beyond a session (A15) |

Control Center routes (Wave 0 stubs; each handler calls a service that answers 500 "not built: <package>" until its package lands):

| File | Routes |
|---|---|
| `inventory_tree.rs` | `GET /inventory/tree` (B01). Named apart from `inventory.rs`, which serves a sandbox's installed software |
| `search.rs` | `GET /search`: parses `kind` list (unknown → 422), calls `search_service` |
| `inventory_tree.rs` | `GET /inventory/tree?view=` (B01): parses the view (422 otherwise) and answers a `TreeResponse`. Named apart from `inventory.rs`, which serves a sandbox's installed software |
| `search.rs` | `GET /search` (B02) |
| `bulk.rs` | `POST /sandboxes/bulk` (B03); passes the shared config for the move action |
| `models.rs` (`install_bulk`) | `POST /models/{key}/install-bulk` (B04) |
| `model_clusters.rs` | `/model-clusters`, members, and the proxy's `GET /internal/accounting/clusters/{id}` (B05) |
| `node_ops.rs` | `GET /nodes/{id}/summary`, `POST /nodes/{id}/drain`, `POST /nodes/quick` (B07); drain and quick pass `state.config` to the service |
| `model_clusters.rs` | `/model-clusters`, members (`install_id`, optional `weight`), and the proxy's `GET /internal/accounting/clusters/{id}` (B05) |
| `node_ops.rs` | `GET /nodes/{id}/summary`, `POST /nodes/{id}/drain`, `POST /nodes/quick` (B07) |
| `alerts.rs` | `GET /alerts` (B08) |
| `node_ops.rs` | `GET /nodes/{id}/summary`, `POST /nodes/{id}/drain`, `POST /nodes/quick` (B07) |
| `alerts.rs` | `GET /alerts?window=&sandbox=` (B08; 422 on a bad window) |
| `mounts.rs` | `GET/PUT /sandboxes/{id}/mounts` (B09) |
| `mounts.rs` | `GET/PUT /sandboxes/{id}/mounts`, thin over `mount_service` (B09) |
| `policy_preview.rs` | `POST /policies/preview`, `GET /policies/{id}/compiled` (B10) |
| `policy_preview.rs` | `POST /policies/preview`, `GET /policies/{id}/compiled` (B10) | (built)
| `quick.rs` | `PUT /sandboxes/{id}/quick` (B11) |
| `permissions.rs` | `GET/PUT/DELETE /permissions` (B12), contract C13 |
| `tours.rs` | `PUT /users/me/tours/{tour}` (F18) |
| `permissions.rs` | `GET/PUT/DELETE /permissions` (B12) |
| `tours.rs` | `PUT /users/me/tours/{tour}`, `GET /users/me/tours` (`list_seen`) |


## Files added by the Control Center phase

| File | Purpose |
|---|---|
| `accounting.rs` | Accounting and the internal ingest the proxy calls; the record body keeps the proxy's `detail` object (cluster and member ids) instead of dropping it, and the data center comes from the sandbox the proxy named (`nb_sandbox_environment`, migration 0088) rather than from the environment count. `authenticated_caller` distinguishes the appliance's ingest token from a node token, and `require_hosted_by` refuses a node that names a sandbox it does not host; `inspect`, `privacy_refusal` and `chat_live` all use that pair (OP A13) |
| `backups.rs` | Backups of persistent roots. |
| `cudax.rs` | CUDA-X catalogue and per-node installation endpoints. |
| `deployments.rs` | `POST /deployments/plan`: what a deployment would create, in which order, and nothing written (ADR 0071). `POST /deployments`: the reviewed plan, validated again, queued as one job, answered `202` with the job id |
| `privacy.rs` | Content privacy (DLP): the policy, a single filter test, incidents, purge. |
| `proxies.rs` | Exit proxies over HTTP. |
| `secrets.rs` | The secret store: write-only keys. |
| `users.rs` | User administration (admin only). |

## Network gateways, node access and stores (F0)

| File | Routes |
|---|---|
| `network_gateways.rs` | `/network-gateways` (list, create), `/network-gateways/{id}` (get, update, delete), `/network-gateways/{id}/peers` and `/network-gateways/{id}/peers/{peer_id}`. List, get, create, update and delete answer with the gateway plus `kind`, `status`, `node_count`, `nodes`, `peers` and `tunnel`; create also answers `join_token`/`join_command`. Client profiles are 501 until G08. The two node-token routes `GET /gateway/peers` (`peers.conf`) and `POST /gateway/status` (raw `wg show dump` plus `x-nestbox-wg-public-key` and the optional `x-nestbox-lan-address` of the gateway's own LAN) live in the same file and authenticate the gateway's own token. This is the new network gateway, not the OpenShell gateway in `cluster.rs` |
| `node_access.rs` | `GET /nodes/{id}/access`, the ways to reach a node with literal commands (G05 fills `via_gateway`, `overlay` and `lan`; G08 adds client profiles and port maps), plus the node's admin key: `GET /nodes/{id}/ssh-key` (state), `GET /nodes/{id}/ssh-key/download` (admin only, one time, 410 afterwards) and `POST /nodes/{id}/ssh-key/rotate` (admin only) |
| `network_gateways.rs` | `/network-gateways` (list, create), `/network-gateways/{id}` (get, update, delete), `/network-gateways/{id}/peers` and `/network-gateways/{id}/peers/{peer_id}`. List, get, create, update and delete answer with the gateway plus `kind`, `status`, `node_count`, `nodes`, `peers` and `tunnel`; create also answers `join_token`/`join_command`. Client profiles are list/create/revoke (`G08`), the create answer carrying the private key once; the gateway answer also carries `port_maps`. The two node-token routes `GET /gateway/peers` (`peers.conf`) and `POST /gateway/status` (raw `wg show dump` plus `x-nestbox-wg-public-key` and the optional `x-nestbox-lan-address` of the gateway's own LAN) live in the same file and authenticate the gateway's own token. This is the new network gateway, not the OpenShell gateway in `cluster.rs` |
| `network_gateways.rs` | `/network-gateways` (list, create), `/network-gateways/{id}` (get, update, delete), `/network-gateways/{id}/peers` and `/network-gateways/{id}/peers/{peer_id}`. List, get, create, update and delete answer with the gateway plus `kind`, `status`, `node_count`, `nodes`, `peers` and `tunnel`; create also answers `join_token`/`join_command`. Client profiles are list/create/revoke (`G08`), the create answer carrying the private key once; the gateway answer also carries `port_maps`. The two node-token routes `GET /gateway/peers` (`peers.conf`) and `POST /gateway/status` (raw `wg show dump` plus `x-nestbox-wg-public-key`) live in the same file and authenticate the gateway's own token. `POST /nodes/{id}/gateway` starts a move (`202` + job id) and `GET`/`POST /node/attachment` are the node's sync side of it. This is the new network gateway, not the OpenShell gateway in `cluster.rs` |
| `node_access.rs` | `GET /nodes/{id}/access`: the three ways to reach a node with literal commands and the gateway port maps, as a pure read. `POST /nodes/{id}/access` provisions one port map (`{"map":"ssh"}` or `{"map":"forward","forward":"<id>"}`, admin, idempotent) and answers the ways again; it is a POST so it carries CSRF, after the same write used to hang off the GET as `?map=` (N4) |
| `node_connect.rs` | `POST /nodes/connect`, `GET /nodes/tunnels`, `PUT /nodes/{id}/egress-lock`, and the two node-token routes `GET /node/egress-lock` and `POST /node/exit-ip`; one `node_credentials` reader takes the node id and token, so the two node routes cannot check them differently (G09) |
| `data_stores.rs` | `/data-stores` (list with `?node_id=`, create), `/data-stores/{id}` (get, update, delete) and `/data-stores/{id}/default`; list and get answer, the writes are 501 until D01 |
