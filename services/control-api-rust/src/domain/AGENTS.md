# domain/ — pure types

## Purpose

The vocabulary of the system: sandboxes, policies, gateways, telemetry events,
and the validation that belongs to them. A type here is what a business rule is
written against.

This layer exists so that a rule can be expressed without a database and tested
without a network. It is the cheapest layer to change and the one everything
else depends on.

## Dependencies

- May use: the standard library, `serde`, `chrono`, `uuid`, `utoipa`
- Must not use: `sqlx`, `axum`, `reqwest`, `tokio`, `async fn`

The absence of `async` is deliberate. A domain type that awaits something has
acquired an execution model, and the reason this layer is testable in
microseconds is that it has none.

## Security rules

1. Validation lives here, next to the type. A `SandboxName` that validates in
   the API layer can be constructed invalid from the service layer.
2. No secret values. A type may hold a `secret_ref` (a locator); it may never
   hold a key, token, or password.
3. String length limits are enforced in the constructor, so an unbounded string
   cannot reach a query or a log.

## Conventions

- A constructor validates. `SandboxName::new(...)` returns `Result`, and the
  inner field is private.
- Enums, not stringly-typed states. A status is a Rust enum with an explicit
  database representation.
- No invariant is left to the caller when the type can carry it.

## Files

| File | Responsibility |
|---|---|
| `sandbox.rs` | Sandbox, status, health, spec, version, and the detail/summary views; the summary carries the runtime's image-update flag; `image_update_available` compares a recipe sandbox's reference with its recipe; `mint_proxy_token`/`proxy_authorization_header`/`proxy_credential_digest` are the gateway proxy credential and `attribute_egress` is "verified credential beats the address; a presented credential that fails is refused, never a fallback" (ADR 0075) |
| `gateway.rs` | Gateway, status, settings drift |
| `supervisor.rs` | Supervisor and its reported state |
| `policy.rs` | The four-section document and its validation; `hot_and_cold` splits its sections for the preview |
| `network_rule.rs` | A network rule and its enforcement mode |
| `telemetry.rs` | Network, DNS, and inference events |
| `job.rs` | Job, status, progress, the `JobKind` list (including `Deployment` and `SandboxMove`) |
| `model.rs` | Model, hardware profile, fit classification, resource bars |
| `model_install.rs` | One model on one node; reservation rule and the free budget the fit runs against |
| `node.rs` | Node, kind, status, budget (total / reserved / free). N4: a `Node` also serialises `role`, `attach` and `network_gateway_id` |
| `pack.rs` | Baseline, agent pack, pack defaults, tool and package-manager resolution |
| `builder.rs` | Recipe, agent spec, home mode, persistence, resource limits, the supervisor script (one loop per agent, PID file in `/tmp/nestbox-agents`) |
| `persist.rs` | Persistent root, mount, mount spec, path derivation |
| `pagination.rs` | Cursor, filter, sort, facet types |
| `auth.rs` | User, role, permission |
| `metrics.rs` | `docker stats` sample, node ingest batch, one-minute bucket, window with its point budget, process table, inventory probe |
| `access.rs` | SSH key record (locator, never material), published port, inventory, session |
| `egress.rs` | The pure `decide` function (rules, then a covering window, then the allow-all answer, each with `would_deny`), compiled rule set, traffic event, map edge |
| `geography.rs` | Reading a country, an AS number, and an owner out of an RDAP record; pure |
| `pack_access.rs` | A pack's words for its ports and SSH line, joined with what the runner reports is open; pure. `ForwardState` carries the SSH door's host key fingerprint when the runner reported it, and `SSH_LIMITS` says SFTP works while local forwards do not |
| `stack_topology.rs` | The stack diagram in nine layers, arranged from facts; the status vocabulary |
| `topology.rs` | The network layer of the topology (G10): gateways, tunnel edges with state/handshake/rx/tx/direction, LAN edges, node roles and client peers, built purely from `GatewayFacts`/`TunnelFacts`/`ClientPeer`; a hub sorts first, a machine that runs a gateway is one card, and the order is stable so two answers over the same rows are identical |
| `mcp.rs` | MCP server definition, sandbox attachment, tool call, JSON-RPC recognition |
| `media.rs` | Media kind, target, the sandbox-over-environment rule, the allow-list refusal |
| `agent_config.rs` | The startup files an agent gets (`settings.json`, `opencode.json`), the gateway environment, and the model-router base URLs; a granted model list beats a single profile model |

## Extending this module

Add the type with a validating constructor, then the error variants it can
produce, then a unit test that constructs it valid *and* invalid. If the type
needs a new state, add the enum variant and the database representation in the
same change, and update the `CHECK` constraint in the migration.

`tenancy.rs` holds the pure rules of the tenant tree (slugs, organisation kinds, invitation roles) and
`hosting.rs` the pure rules of rented machines (budget, lifetime, when to reap).

## Workbox control (ADR 0052-0057)

`agent_auth.rs` holds the agent kinds, sign-in modes and restart policies; `presence.rs` one open
session; `model_grant.rs` a grant, the inheritance rule (narrower scope wins, exactly one default, the
list reads by name); `node_tunnel.rs` a node's tunnel and the
"connect by address" request. `egress.rs` decides with `would_deny` and the `off_allow_all` answer.
`login.rs` turns the in-sandbox probe into a login state and names, per agent, whether an own login
exists (`Probe::accounts`).
session; `model_grant.rs` a grant and the inheritance rule; `node_tunnel.rs` a node's tunnel, the
`status.tsv` dump parser and the "connect by address" request. `egress.rs` decides with `would_deny`
and the `off_allow_all` answer.
`openshell_policy.rs` compiles rules into an OpenShell policy; `allow_hosts` adds the destinations a
suspended sandbox may still reach, in audit mode, because OpenShell 0.1.6 has no host wildcard.
`to_yaml` renders a compiled document as deterministic YAML text for the policy preview (B10).
| `privacy.rs` | Detectors, actions, modes, the settings matrix, and which requests are checked |
| `privacy_json.rs` | String values of a JSON document by byte span, so a rewrite touches one value and nothing else |
| `chat_turn.rs` | What one model call says: request, answer, tool calls, tokens, session, provider, agent |
| `privacy_exception.rs` | A finding allowed on purpose, and the specificity rule that picks it |

Control Center (Wave 0; contracts C3-C13 of the plan):

| File | Responsibility |
|---|---|
| `inventory.rs` | `TreeView`, `TreeNode` (extras flattened), `TreeCounts`, `TreeResponse`, the row types (`EnvironmentRow`, `PlacementRow`, `UserRow`, `InstallRow`, `ClusterRow`) and the pure `build_tree` that groups, sorts, rolls up counts and status |
| `model_cluster.rs` | `ModelCluster`, `ClusterMember`, `ClusterStrategy` (`as_str`/`parse`) |
| `search.rs` | `SearchKind`, `SearchHit`, `SearchParams`, `score`, `score_with_id`, `like_pattern`, `console_path` |
| `inventory.rs` | `TreeView`, `TreeNode`, `TreeCounts`, `PlacementRow` and the pure `build_tree` (B01 fills it) |
| `model_cluster.rs` | `ModelCluster`, `ClusterMember` (an install or a provider pair, with `id` and `position`), `ClusterStrategy` (`as_str`/`parse`), `validate_name`, `validate_member_source`, `validate_position`, `healthy_count` |
| `model_directory.rs` | The directory row: `ModelOrigin` (external, local, virtual, catalog), `DirectoryState`, `DirectoryModel`, `GrantUsage`, `DirectoryFilter`/`validate_query`, the access switch (`ModelAccess`, `ModelAccessUpdate`) and the preview (`ModelAccessPreview`, `SandboxModelLoss`) (ADR 0076) |
| `model_grant.rs` | `ModelGrant` (with `auto_assign`, `can_configure`, `upstream_gone_at`), `NewModelGrant`, `ModelGrantUpdate`, `BulkRelease` with their validators, and `effective` (ADR 0056, ADR 0076) |
| `provider_model.rs` | One model id a provider profile reported at its last scan, and `validate_model_id` (ADR 0076) |
| `search.rs` | `SearchKind`, `SearchHit`, `SearchParams` |
| `alerts.rs` | `AlertView` and `alert_id` (stable digest of sandbox, host, port) |
| `search.rs` | `SearchKind`, `SearchHit`, `SearchParams` |
| `alerts.rs` | `AlertView`, `alert_id` (stable digest of sandbox, host, port), `window` (5m, 15m, 1h or 24h) |
| `mounts.rs` | `MountSpec`, `EffectiveMounts` and `validate_mount_path` |
| `mounts.rs` | `MountSpec`, `EffectiveMounts`, `MountDiff`, `diff` and `validate_mount_path` (no trailing slash, not under /proc /sys /dev /run/secrets) |
| `permissions.rs` | `ScopeType` and `PermissionRow` |
| `permissions.rs` | `ScopeType`, `PermissionRow` and `allowed_role_for` (sandbox grants are always member, the organisation tree is read-only) |

`job.rs` gained `ModelBulkInstall`, `NodeDrain` and `NodeQuickDeploy`; `telemetry.rs` gained `LiveEvent::Alert`.


## Files added by the Control Center phase

| File | Purpose |
|---|---|
| `accounting.rs` | Accounting: what a request used, what it cost, and what a window shows; a new row carries the proxy's `detail` identifiers (migration 0087) |
| `cudax.rs` | CUDA-X components and their installation on a node. |
| `deployment_plan.rs` | A deployment plan: the sandbox, binding and error shapes of ADR 0071 and the pure `plan` that refuses `latest`, a missing digest, a port clash and a binding outside the plan, then orders gateways before agents. `pin_digests` fills the digests the service could not resolve: `UNKNOWN_DIGEST` when the node did not answer inside the plan's budget, nothing when it answered and does not hold the image (`is_unknown_digest` is the one test both `run` and the log rely on) |
| `destination.rs` | What a host name or address points at, and the floor that follows from it (ADR 0074): `classify` (public, private, loopback, link-local, a name only the platform resolves, a wildcard wider than one site), `refuse_pattern` for the rule writers (private needs the admin role; loopback, link-local, compose service names and `*.com` need nobody) and `explicit_allow`, the decider's one exception — an enabled allow rule that names the host exactly and covers the request |
| `display.rs` | The display layout of a desktop sandbox: `DisplayLayout`, `Monitor`, `AppliedDisplay`, `bounding_box`, and the `validate` that mirrors `nestbox-display`'s rules and messages one to one (1–8 monitors, 320–7680 per side, positions ≥ 0, no overlap, every monitor touching an edge, box ≤ 16384 × 8640, area ≤ 36 MP) |
| `environment.rs` | Organization, environment, cluster, and node. |
| `mod.rs` | Module root: declares and re-exports the submodules. |
| `provider.rs` | Provider profiles: the shape that makes local and cloud models the same |
| `proxy.rs` | Exit proxies: where traffic leaves the node. |
| `runtime.rs` | Observed state of a sandbox as the runtime adapter reports it, including the running and currently served image ids and whether a restart would update the former; `RootUsageFact` is the bytes `du` counted for one persistent root on its node. `RemoteSshRun` carries a script and its one-time or stored key plus an optional `SshJump` (host, port, login, own key), which is how a node behind its gateway is reached (ADR 0072). |
| `ssh_access.rs` | Extra ways into a sandbox's SSH door: operator keys and temporary passwords. |

## Network gateways and data stores (F0)

| File | Responsibility |
|---|---|
| `network_gateway.rs` | `NetworkGateway`, `ClientPeer`, `NewNetworkGateway` and the pure validation of a gateway name, its `/24` and `.1` address, its WireGuard key, port, endpoint and LAN CIDRs; a client peer is active until it is revoked or expires; `PortMap` is one public gateway port that forwards to a node, with the 23000-23999 range. N4: `validate_endpoint` is a whitelist (letters, digits, dots and hyphens, one DNS label each), and `NewNetworkGateway::hub()` is the row a new data center gets |
| `data_store.rs` | `DataStore`, `DataStoreKind` (`local`), `DataStoreState`, `RootMove`, `RootMoveState` and `NewDataStore`/`NewRootMove`; `validate_store_path` refuses relative paths, `..` and `/`, `/etc`, `/proc`, `/sys`, `/var/run`, `/var/lib/docker` (the runner checks again with the filesystem). N4: `NewDataStore::default_for` is the `default` store a joining node gets |
| `node.rs` | `NodeRole` (`sandbox`, `model`, `gateway`, `all`) and `NodePurpose` with `allows`; `NodeAttachment` (`wireguard`, `lan`), `DialDirection` (`node_dials`, `gateway_dials`) and `SshPath` (`via_gateway`, `direct`). N4: `Node` carries `role`, `attach` and `network_gateway_id` |
| `node_tunnel.rs` | `NodeAccess`/`AccessWay`: the up-to-three ways to reach a node, each carrying literal commands; `InstallPlan` renders `/etc/wireguard/nb0.conf` from role, attach, direction, addresses and endpoint (node-dials writes `Endpoint` and a keepalive, gateway-dials writes `ListenPort`, LAN has none) and picks the compose profiles, around a private-key placeholder the node fills in |
| `job.rs` | `JobKind::RootMove`, whose job id is the `root_moves` row id; `JobKind::NodeGatewayMove` with `NodeMoveState` (staged, applied, committed, rolled back, failed), the payload state of a node moving between gateways |
| `auth.rs` | `NetworkGatewayRead`/`Write` and `DataStoreRead`/`Write` with their role floors and stable codes |
