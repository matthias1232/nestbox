# services/ — business rules

## Purpose

The rules: what is allowed, what happens next, and in which order. A service takes
a principal, applies the permission check, calls the store, and returns a domain
value.

This layer exists so a rule has exactly one home. In the prototype a rule lived
partly in the handler and partly in the "state" module, and changing it meant
reading both.

## Dependencies

- May use: `domain`, `store` (through `TenantScope`), `runtime`, `events`,
  `security`, `error`
- Must not use: `axum::*`, HTTP extractors, `sqlx::*`

## Security rules

1. **The permission check lives here, not in the router.** A new route that
   forgets the check is the common failure, and a router-level check is the
   second line rather than the first.
2. Every function takes a `&Principal` and derives the environment from it. A
   caller cannot pass a different environment id.
3. A state change that can fail partway is a job, not a synchronous write.
4. Anything written to the audit trail goes through the store's `record`, which
   redacts.

## Conventions

- A function name is a verb phrase: `start_sandbox`, not `sandbox_start`.
- A service returns domain types or `ApiError`. It never returns a row.
- Rules that are pure (may this status transition?) live in `domain` so they can
  be unit-tested without a database. The service orchestrates.

## The egress decider

`policy_service::check` is the one place that answers whether an outbound request
from a sandbox may proceed. The pure rule (`domain::egress::decide`) stays in the
domain; the service loads what it needs and writes what it decided. Four rules
shape it:

1. **The caller is a node, not a user.** `authenticate_node` runs first, and
   `check` is never reachable without it. A node may only ask about a sandbox
   that runs on that node; the sandbox's `node_id` is compared to the asking
   node, and a mismatch is a deny.
2. **The tenant comes from the sandbox.** A node request carries no environment,
   so `store::postgres::egress::sandbox_scope` resolves it before a scope exists.
   That lookup walks the environments table and asks each candidate through a
   scoped transaction — no privileged read, so row-level security stays in force.
3. **One transaction, one truth.** Rules, windows, the compilation record, and
   the evidence row are read and written together. The row an operator sees later
   therefore describes the rule set that was actually applied.
4. **Fail closed, and say why.** A request without a sandbox, for an unknown
   sandbox, or from the wrong node is a deny with `default_deny`, an empty policy
   hash, and a cache TTL of zero; a database failure is a 5xx, which the proxy's
   `ext_authz` filter turns into a refusal on its own.

Opening or closing a window is a control change: `open_window` publishes
`SandboxControlChanged { what: "window" }` and pushes the OpenShell policy in the
background, because an `openshell` window only reaches the supervisor through
that push (ADR 0053).

## Files

| File | Responsibility |
|---|---|
| `auth_service.rs` | Login, logout, session validation, principal building |
| `access_control.rs` | Permission evaluation and the refusal message |
| `sandbox_service.rs` | Lifecycle, placement, bulk actions, and the proxy environment every sandbox receives (`proxy_relay_environment` points a gateway sandbox at its loopback relay, and `rotate_proxy_credential`/`ensure_proxy_credential` mint and read the per-sandbox credential, digest and vault locator only, ADR 0075); the list and detail compare a recipe sandbox's stored image with the recipe's current reference and report `image_update_available`, and `update_image` stores that reference and recreates the container in place. `act_with_reason`, `recreate_with_reason` and `delete_with_reason` record the operator's optional reason in the audit (`sandbox.start|stop|restart`, `sandbox.recreate`, `sandbox.delete`). Delete takes `keep_data`: true keeps the files; false removes the directories this sandbox alone uses on their own node through the runner (`root_purge`), needs `PersistWrite` as well as `SandboxWrite`, writes one `root.purge` event per root, and orders container → files → rows so a failure keeps the record for a retry; a pack whose install is a recipe build (`desktop`) is refused with a 422 naming the recipe route instead of writing a sandbox that crash-loops; `write_agent_files` returns a launcher install error instead of logging it, and `reconcile_all` runs `agent_launch_service::backfill_launchers` every pass |
| `provider_service.rs` | Provider profiles with their probe status, the pending profile an install creates (by container name locally, by overlay address on a joined node), the in-use check on delete, and the reachable-only inference environment a sandbox receives. A profile that a cluster routes through refuses deletion while it carries releases (`model_grant.in_use`, ADR 0076); any other profile still takes its grants with it |
| `agent_service.rs` | Agents inside a sandbox: which packs may join, homes and their persistence, the supervisor command |
| `policy_service.rs` | Validation, diff, scope rules, global override, and the egress decider (`check`: windows, rules, one evidence row; `authenticate_node`; `deployment`); `relay_proxy_hop` keeps the gateway's proxy hop a blind relay rather than an inspected endpoint; `ensure_proxy_hop` adds that entry when no rule supplied it |
| `telemetry_service.rs` | Ingest (one event, and the proxy's access-log batch with bodies and MCP calls, including the `would_deny` verdict), live publish, history queries; `pull_openshell_events` keeps a consecutive-failure counter, debug for three tries then one warning (reset on success); honours `sandboxes.telemetry_mute_until` / `telemetry_mute_bodies_until` (B11), and a full mute still stores a denied network or DNS event without its bodies (P09, ADR 0066 addendum) |
| `policy_service.rs` | Validation, diff, scope rules, global override, and the egress decider (`check`: windows, rules, one evidence row; `authenticate_node`; `deployment`); `relay_proxy_hop` keeps the gateway's proxy hop a blind relay rather than an inspected endpoint |
| `telemetry_service.rs` | Ingest (one event, and the proxy's access-log batch with bodies and MCP calls, including the `would_deny` verdict), live publish, history queries; `pull_openshell_events` keeps a consecutive-failure counter, debug for three tries then one warning (reset on success); honours `sandboxes.telemetry_mute_until` / `telemetry_mute_bodies_until` (B11), and a full mute still stores a denied network or DNS event without its bodies (P09, ADR 0066 addendum); a batch may only name sandboxes of its tenant *and* on the node that sent it, and a node bound to one data center may not send a batch for another — even one that names no sandbox (OP A13) |
| `traffic_service.rs` | Traffic rows with window counts, per sandbox and for the whole environment (the Live traffic page), the map, one body, MCP calls, effective rules with the deployment comparison, live edges for the cluster graph (`feat/live-traffic`) |
| `geography_service.rs` | RDAP lookup per destination host, cached; runs after a traffic read and never blocks it |
| `model_service.rs` | Hardware probing through a node's runner (CPU, RAM, GPU, unified pool), fit against a node's free budget, facets, catalog filters, installs and their reservations (fetched and served on the install's own node, profile corrected to the published address), editing an install (reserved RAM, on/off; off frees the memory), uninstall (the server stops on the row's node; `delete_artifact` also removes the file there and never the catalogue row) |
| `node_service.rs` | The nodes list, one node with its budget and the GPU list of its last measurement, a node's sandboxes, name-or-id resolution, display rename. N4: `validate_display_name` refuses control characters, because the name is free text while a peer label is applied as root; the node row now carries `role`, `attach` and `network_gateway_id` so a list row says what a node may run and where it hangs |
| `pack_service.rs` | Baselines, agent packs, and tool catalog as data; pack defaults by row, baseline compatibility, package-name resolution |
| `builder_service.rs` | Recipes: validation against the catalogs, the Dockerfile generator, content hash, build job, package verification, instantiate with MCP attachments, and `recreate_in_place` for an existing recipe sandbox (a move) |
| `catalogue_service.rs` | The live package catalogue: permission, baseline resolution, fragment validation, delegation to the runtime |
| `template_service.rs` | Image templates: sharing and default rules, validation, apply-to-recipe |
| `selection.rs` | The one validation for package names, repository URLs/keys and template names |
| `gateway_service.rs` | Registry, settings, drift, sync |
| `job_service.rs` | Job creation and progress; `settle_interrupted` closes the Control Center jobs (bulk action, bulk model install, drain, quick deploy, deployment, move) a restart left `pending`/`running`, so the dock stops naming one that can never move; `interrupted_move_message` names whether a move fell back to its source or was already on its target |
| `catalog_sync/` | The model catalogue is rebuilt from Hugging Face, Ollama, NGC, and NIM, never over a curated row |
| `schedule_service.rs` | Schedule evaluation and runs |
| `metrics_service.rs` | Sample ingest, ranged query, rollup, partition maintenance, the two metrics jobs; `desktop_target` decides the desktop permission (drive needs `SandboxExec`, view only needs `SandboxRead`) and whether the stream really is view-only |
| `inventory_service.rs` | Snapshot storage and age, the allow-list that keeps a value out, never an environment value |
| `access_service.rs` | SSH key pair as a file with a locator, port pool, sessions; pushes the port set and key to the runner and records what it opened. The PuTTY download derives a v3 `.ppk` from the same PEM on the way out (`putty_key_file`, no storage), and `SshAccessView.host_key_fingerprint` comes from the SSH forward's live state so the panel can show the first-connect prompt. G05: `generate_pair` is the one Ed25519 pair generator, shared with a joined node's admin key, so there is a single OpenSSH rendering |
| `access_service.rs` | SSH key pair as a file with a locator, port pool, sessions; pushes the port set and key to the runner and records what it opened. The PuTTY download derives a v3 `.ppk` from the same PEM on the way out (`putty_key_file`, no storage), and `SshAccessView.host_key_fingerprint` comes from the SSH forward's live state so the panel can show the first-connect prompt. `node_access`/`build_node_access` assemble the node's three ways from its facts, its gateway and its port maps; the command strings are built and unit tested here, never in the console |
| `stack_topology_service.rs` | Reads the facts for the stack diagram (timeouts, degrade to unknown) and the appliance components |
| `mcp_service.rs` | Registry validation, attachments, discovery from inside the sandbox, and the agent-config rewrite an attach/detach triggers |
| `media_service.rs` | Media settings, the effective model per sandbox, the provider call, renders and their assets; `sandbox_environment` answers the data center a named sandbox lives in (one → use it, two → 409, none → 404, function missing → the single-data-center fallback), which is the tenant for every appliance-side caller that has no principal |
| `persist_service.rs` | Persistent roots: derived host paths, mounts, the one-read-write rule, honest usage; the archived list and `restore_archived` (un-hide, data untouched) |
| `snapshot_service.rs` | Scheduled restic snapshots, the fifteen-minute `measure` pass that asks each root's own node for `du` after opening one tenant scope per data center (row-level security hides it otherwise), and `restore_into_new_root`; pruning stays on the runner that holds the repository |
| `backup_service.rs` | Backup, restore and delete of a root's archive; every call names the root's or backup's node, never "the local runner" (A14) |
| `node_join_service.rs` | Join tokens, the join script, overlay addresses, the hub's peer list, the sync loop; a node delete is refused while a folder on it changed after its last snapshot. G03: the token carries gateway, attach, direction, SSH path and role as a suffix whose hash is the stored credential; `InstallPlan` renders the tunnel once for script, cloud-init, rented and connect, and an old token keeps today's direction; the hub's peer list routes a gateway's `/24` and its LAN nodes' `/32`s |
| `node_ops_service.rs` | `summary` (node + load + installs + images + tunnel with the exit IP the node measured + its roots), `drain` (move or stop every sandbox and optionally archive the folders no sandbox mounts, job `NodeDrain`) and `quick`; `drain` and `quick` also take `&Config` (B07); `quick` takes the five join fields at the top of its body and hands them to the script token or the connect request |
| `terminal_service.rs` | The browser terminal: permission, the four-per-sandbox and twenty-per-user limits, the idle clock, the session row and its two audit events, and the stored tab list a reload reopens (`feat/terminal`) |
| `display_service.rs` | The monitor layout of a desktop sandbox: `get` reads it with `nestbox-display get`, `set` validates it, applies it with `nestbox-display set` (the actor travels as `NESTBOX_DISPLAY_ACTOR`), audits `sandbox.display`, publishes `SandboxControlChanged { what: "display" }`, and refuses a stale `expected_applied_at` with `409 display.changed`; a sandbox without the tool is `409 sandbox.no_desktop` |
| `session_service.rs` | The login overview of running sandboxes: the in-sandbox probe, the assessed login, and per agent the chosen mode with `signed_in`. The probe asks each agent's own status command (`claude auth status` with the launcher's `CLAUDE_CONFIG_DIR`, `codex login status`, `opencode auth list`) without the gateway keys, and takes its word; only when no command can answer does it fall back to the files, and then only a refresh token or an unexpired `expiresAt` counts, so a leftover `accessToken` is not a login (R2-F6) |

## Probing a node

The hardware probe runs on the node, through its runner: `ctx.runtime.hardware()`
returns raw `/proc` and `nvidia-smi` text, and the parsers in `model_service.rs`
turn it into a `HardwareProfile` for that node's id. Measuring from the control
plane would describe the control plane's container and call it the machine.

Three rules follow from that, and all are in `model_service.rs`:

1. **A failed probe invents nothing.** No profile is written, the node is marked
   offline (runner unreachable) or unknown (runner answered with an error), and
   the previous measurement, if any, is returned unchanged. With no earlier
   measurement the answer is `503 node.runtime_unavailable`.
2. **A card is not capacity until a container can have it.** `container_gpu` is
   measured by the runner, stored on the node, and `usable_hardware` clears the
   GPU fields for the fit when it is false.
3. **The runner call happens with no transaction open.** `resolve_node_for` and
   `load_hardware` each open a short scope, so a runner that never answers cannot
   hold a transaction for its timeout. The scope that reads installs and the
   catalog begins afterwards.

Phase 1 has one runtime adapter, so only the local node is measured this way. A
remote node without an adapter gets `unmeasured_hardware` — zeroes and a note,
never a guess about a machine the control plane cannot see.

## The proxy environment

A sandbox has no route out: the runtime network is `internal`, so it has a route
to its own subnet and nothing else, not even a DNS answer for a public name. The
one address it can use is the node's egress proxy, so `create` writes that
address into the sandbox environment (`egress_environment`) and records it in the
sandbox spec, which is what makes "what was this sandbox told" answerable later.

Four decisions worth keeping:

1. **`HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` are set in both spellings.** curl
   and wget read the lowercase ones, Go, Rust and npm read the uppercase ones.
   One spelling is the classic "works in the terminal, not in the agent" bug,
   and the failure looks like a network fault rather than a missing variable.
2. **`NO_PROXY` names the proxy itself**, otherwise a proxy-aware tool sends the
   request for the proxy to the proxy.
3. **The environment is a convenience, not a permission.** A request still needs
   a `network_rules` match; the control API decides per request (ADR 0013). A
   sandbox that ignores the variables is not less governed, it is simply unable
   to reach anything.
4. **The URL a *running* sandbox gets comes from its own runtime**, through
   `sandbox_proxy_url(mode, exit)`: a container names the compose service, a
   gateway sandbox names the host. The deploy-wide value (`egress_proxy_url()`,
   `NESTBOX_EGRESS_PROXY_URL`, default `http://egress-proxy:3128`) is only for the
   paths that build a *new* container and choose its runtime in the same step. An
   architecture test (`tests/architecture.rs`) fails if `write_agent_files` names
   the default again — that mistake leaves a container with an unresolvable proxy
   and no egress at all, silently (ADR 0069).
5. **The URL comes from `NESTBOX_EGRESS_PROXY_URL`, defaulting to
   `http://egress-proxy:3128`.** `nodes.egress_proxy_url` exists in the schema
   (migration 0022) but not yet on the `Node` domain type; one value a deploy can
   set beats a second source of truth, and when the field reaches the domain type
   only `egress_proxy_url()` changes. The default has to match the runner's
   `NESTBOX_EGRESS_PROXY_HOST`, because the runner is what attaches the proxy to
   the sandbox network under that alias.
6. **The gateway policy hop names the gateway address and is a relay.**
   `openshell_proxy_endpoint()` parses `openshell_proxy_url()`, never
   `egress_proxy_url()`: the latter follows the deploy-wide default runtime, so a
   mixed box would grant a hop no gateway sandbox uses. `policy_service`'s
   `relay_proxy_hop` writes every compiled entry for that hop as `tls: skip`
   without a request protocol; with a protocol OpenShell reads the proxy's
   absolute-form target and `CONNECT` as a request to itself and answers
   `request_authority_mismatch`, so nothing reaches Envoy (ADR 0069).
   `ensure_proxy_hop` adds the relay entry when no rule produced one, because
   OpenShell's policy DNS only answers names the applied policy names: without
   the entry `host.openshell.internal` fails in DNS before Envoy (ADR 0069,
   amendment 2026-11-05).

`builder_service::instantiate` calls the same two functions. A recipe sandbox is
created through a different path, and a path that forgot the proxy would be a
sandbox that is isolated and therefore useless, with nothing in the UI saying
why.

## Alerts exclude a sandbox's own proxy

`alert_service` and the tree badge (`store/postgres/inventory.rs`) skip a refused
connection whose host is one of the sandbox's own proxy hosts
(`sandbox_service::own_proxy_hosts`). A gateway sandbox that cannot forward `CONNECT`
refuses its own proxy thousands of times a day; as an alert it buries every real refusal
and invites a release that cannot work (ADR 0069).

## Trust files, agent files, and where a sign-in mode acts

The container is built once and never gains a mount, so everything a later mode
switch could need is present from the start:

1. **Both CA files, mounted by the runner, referenced by `create`/`recreate`.**
   `EGRESS_CA_IN_SANDBOX` is the CA alone and is what `NODE_EXTRA_CA_CERTS` gets;
   `CA_BUNDLE_IN_SANDBOX` is the public roots plus that CA and is what the clients
   which *replace* their store get (`SSL_CERT_FILE`, `REQUESTS_CA_BUNDLE`,
   `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO`, `AWS_CA_BUNDLE`). `egress_environment_for`
   adds the trust variables for every mode with `uses_proxy()`, not only for the
   modes that read TLS today, so switching to `transparent` needs no recreate.
2. **The container keeps the gateway keys.** A sign-in mode is a launcher's
   decision (ADR 0054): `write_agent_files` strips the gateway settings from the
   map that feeds the *config files*, and the launcher strips the variables for a
   `subscription` agent. `apply_login_choice` is for config files only.
3. **`sandbox_service::write_agent_files` is the one place that writes agent
   files**, for create, recreate, `reconfigure_pack` and a mode switch. It reads
   the sandbox, its egress mode and every pack it holds (the pack's own plus one
   per recipe agent), builds the environment from `provider_service`, strips by
   mode, adds the proxy variables, writes each pack's files with the MCP servers,
   and installs the launcher. It returns `Ok(0)` for a sandbox that is not
   running: the files are written the next time it runs.
   `agent_proxy_environment` builds the map `env.sh` is rendered from: it adds the
   same bypasses the create path puts in the container's `NO_PROXY` (control
   plane, model endpoint), because every agent program is started by a wrapper
   that sources `env.sh` and that file's list replaces the container's.
4. **The spec, not the request, is what a recreate reproduces.** `command`,
   `gpu_count`, `memory_reservation` and `cpu_shares` are stored at create and
   read back in `recreate`. A GPU request on a node with `container_gpu == false`
   is a 409 before a row exists.
5. **Sign-in rules come from one place.** `create` calls
   `agent_auth_service::sync_login_rules` after the commit instead of inserting
   `Sign-in: <host>` rules itself, so a mode switch and a create cannot disagree.
6. **Model readiness is spawned, not awaited**, after create, recreate and a
   successful start.

## Persistence rules

1. A mount source is never taken from a request. `persist_service` derives the
   host path from a validated slug plus the caller's user id, and that derived
   path is the only source the runtime ever receives.
2. `sandbox_service::create` reads a sandbox's mounts from the database, inside
   the transaction that inserted the sandbox row, and passes them to the runtime.
3. A bind mount is fixed when the container is created. A mount or dismount
   changes the row, and therefore what the *next* container for that sandbox
   receives; it does not rewire a running container.
4. Archive, never delete, by default. Purging removes the record only: the
   directory lives on the node, which the control plane cannot reach.

## The proxy's telemetry batch

`telemetry_service::ingest_batch` is the one write path that takes a tenant from
the request body instead of from a principal, because the caller is a node, not a
user. That inversion is why the checks around it are explicit:

1. **The node token is resolved, not compared to a constant.** The node row's
   `node_token_ref` is a locator; `security::secrets::resolve` reads it and the
   comparison is constant-time over SHA-256 hashes. No header, unknown node, no
   locator, unreadable or permissive file, and a mismatch are all the same 401 —
   a probe learns nothing from the difference.
2. **The environment is validated, and every named sandbox must be in it and on
   the node that sent the batch.** A batch that names another tenant's sandbox,
   or a sandbox on another machine, is refused whole; a partial write would put
   one tenant's traffic in another tenant's timeline, or one machine's evidence
   in another machine's (`store::egress::sandbox_scope`, OP A13).
3. **Limits are rules, not conventions.** 500 events per batch, 64 KiB per body
   side (cut and flagged `truncated`), 4 MiB of body text per batch. An oversized
   batch is refused before the first row.
4. **Redaction is in the store.** Events, bodies, MCP arguments, and MCP results
   all pass `security::redaction` on the way to the database, so a new caller
   cannot store a body verbatim by forgetting a call.
5. **Ids are derived from the request id.** A retried batch collides on
   `(id, ts)` and is skipped, so a timeout does not double a timeline.

## The builder

`builder_service.rs` deserves a note because its decisions are not obvious from
the signatures.

- **The Dockerfile is generated, never stored.** The recipe holds the choices;
  the catalogs hold what those choices mean; the generator is the only place the
  two meet. A corrected pack row changes the next build with no migration.
- **A build is a job that runs detached.** The endpoint records a `recipe_build`
  job, marks the recipe `building`, and returns. The task is spawned in process
  because there is no queue worker yet; a restart during a build leaves the row
  `building`, and a PATCH recovers it. The job body is `builder_service::run_build`,
  public so a test can run it without a detached task.
- **A running build says so.** `run_build` waits on
  `build_with_progress`, which writes a `still building, <n> min` job-log line
  every minute in its own short scope: the runner answers only when the daemon is
  done, so without the heartbeat a 23-minute build looks like a hang. The period
  is a parameter so a test can watch two ticks without waiting two minutes.
- **`instantiate` writes the sandbox row itself** rather than calling
  `sandbox_service::create`, because a recipe carries an agent set and a
  content-addressed image tag that `CreateSandbox` cannot express, and its
  mounts have to be in the spec the container is created with. It reuses the
  same pieces (`SandboxName`, the placement rules, `pack_needs_inference`, the
  status settlement), so the two paths send the same shape to the runtime. Once
  `CreateSandbox` can carry agents and a recipe image, this should collapse into
  a call to it.
- **The catalogs are read through the store, not `pack_service`.** Both read the
  same rows; going through `pack_service` is the cleaner layering and changes
  nothing about the recipes.

## The MCP layer

`mcp_service.rs` keeps three decisions that look small and are not.

1. **Discovery runs inside the sandbox.** `tools/list` is an outbound request,
   so it is made by a probe executed through `ctx.runtime.exec`, not by the
   control plane. The control plane is on the host network: a request from here
   would bypass the sandbox's proxy, its rules, and the identity the policy is
   written against. A discovery path that skipped the rule check would be an
   egress hole with a friendly name (ADR 0026).
2. **A failed discovery is an attachment state, not a 5xx.** The row becomes
   `status=error` with `last_error`, and the response is the row. Request errors
   stay request errors: unknown sandbox 404, stopped sandbox 409, `stdio` server
   422. Returning 5xx would leave the row claiming the previous, optimistic
   state, which is the failure mode the column exists to prevent.
3. **Transport is validated as a pair with endpoint/command.** A `stdio` server
   with an endpoint, an `http` server without one, or a stdio server claiming
   `oauth` is a 422 naming the combination. The database CHECK constraints agree,
   but they cannot produce a sentence a user can act on.

A credential never enters this layer: `env_slots` holds variable **names**, the
probe reads the value inside the container, and `mcp_tool_calls` arguments and
results are redacted in the store on the way in.

The probe speaks the `2025-06-18` handshake (`initialize`, then `tools/list`).
A server that only offers the stateless `2026-07-28` discovery is recorded as an
error naming its refusal; it is not silently retried with a second protocol,
because two handshakes would make "discovery failed" ambiguous. Extend the probe
when there is a server that needs it, not before.

## The catalogue and templates

`catalogue_service.rs` asks the runtime, which asks a container of the baseline
image. It keeps no cache: the runner's ten-minute cache is next to the index it
talked to, and a second cache would be a second staleness to reason about.

`template_service.rs` keeps the rule that a template carries choices, never an
image. Applying one copies fields onto a recipe, moves the revision and clears
`image_ref`, because the previous image does not contain the new selection.

## Extending this module

Add the rule here first, as a pure function in `domain` if possible, and only
then wire it to the store. If the rule needs a permission, add the permission to
`domain::auth` before writing the check, so the check cannot reference a
permission that does not exist.

## The terminal

`terminal_service.rs` splits a session in two on purpose: `open` authorises and
reserves a row, `attach` runs the PTY. The split is what lets a refusal be an
HTTP status code — a WebSocket that upgrades and then closes explains nothing —
and it is why the transport is two small ports (`ClientSocket` for the browser,
`runtime::TerminalSocket` for the PTY) instead of an axum type in this layer.

The idle clock measures input, not output (ADR 0023). The limits are counted
from the open rows, so they survive a restart; the advisory lock in
`terminal_sessions::lock_user` makes the count and the insert one decision.
Nothing in this file may write a keystroke or a line of output anywhere.

The audit detail names the session `terminal_id`, not `session_id`: the central
redactor masks every key containing "session" (so a session cookie can never
leak), and a masked reference reads like a redacted secret instead of a pointer.
The row itself is in `sandbox_sessions`; `terminal_id` is the join key a reviewer
uses to find it.

## Multi-tenant and multi-node services (ADR 0044-0050)

| File | Responsibility |
|---|---|
| `tenancy_service.rs` | Customers, data centers, sites, sandbox grants, invitations. N4: `onboard` and `create_data_center` write the new data center's hub row in the same transaction (`ensure_hub`), so it can accept a node immediately |
| `oidc_service.rs` | Sign-in through an identity provider: PKCE flow, profile parsing, who a stranger is |
| `node_join_service.rs` | Join tokens, the join script, overlay addresses, the hub's peer list, the sync loop; a script join starts under the default `strict` egress lock (ADR 0058), and `remove` needs `NodeManage` (ADR 0064) |
| `node_join/` | The scripts and the compose file a joined node runs (embedded with `include_str!`): `prepare.sh` installs and makes the key, `apply.sh` brings up the tunnel, the egress lock and the node package, `join.sh` is both with the join request in the middle. `node_join/gateway/` is the same three pieces for a **network gateway** (ADR 0072): a tunnel to the control plane, an overlay hub for its own nodes, a 15-second sync timer that pulls its peers and pushes the tunnel status, no runner and no sandboxes |
| `node_join_service.rs` | Join tokens, the join script, overlay addresses, the hub's peer list, the sync loop; `join_with_key` also stores the endpoint the hub dials; `join` uses `strict`, `remove` needs `NodeManage` |
| `node_join/` | The three scripts (`join.sh`, `prepare.sh`, `apply.sh`) and the compose file a joined node runs (embedded with `include_str!`) |
| `node_join/` | The scripts and the compose file a joined node runs (embedded with `include_str!`): `prepare.sh` installs and makes the key, `apply.sh` brings up the tunnel, the egress lock and the node package, `join.sh` is both with the join request in the middle |
| `node_join_service.rs` | Join tokens, the join script, overlay addresses, the hub's peer list, the sync loop; `join_with_key` also stores the endpoint the gateway dials; `join` uses `strict`, `remove` needs `NodeManage`; the token suffix (ADR 0072) names gateway, attach, direction, SSH path and role, and `join_with_details` fills a LAN node's own address. G05: the join makes the node's ed25519 admin key, keeps the private half in the vault under `node-ssh-<id>` and only the locator in `nodes.ssh_key_ref`; `ADMIN_KEY_SCRIPT` installs the public half in `nestbox-admin`'s `authorized_keys`; `access`/`access_ways` build the literal ways (`via_gateway`, `overlay`, `lan`) and `ssh_target` picks the jump host from `nodes.ssh_path`; `ssh_key`, the admin-only one-time `download_ssh_key` (410 afterwards, audited) and `rotate_ssh_key` (installs the new half first, then the vault) are the key's whole lifecycle. G04: `runner_url_for` reaches a LAN node's runner at its LAN address and gives a gateway none; a gateway keeps its own `lan_address` although its uplink is a tunnel (migration 0099), and the join answer carries the gateway's `lan_cidrs` so its package can open the right LAN rules. G09: `apply.sh`'s lock makes strict a full tunnel to the node's own gateway and, on a LAN node, the default route via the gateway; `nestbox-node-exit-ip` measures the exit on the node and reports it to `POST /api/v1/node/exit-ip`. N4: the join writes the node's default `data_stores` row in the same transaction (a node that joins after migration 0095 is not left without one), and the overlay address comes from `next_free_host_across`, which counts node rows, client profiles and running moves |
| `node_join/` | The three scripts (`join.sh`, `prepare.sh`, `apply.sh`) and the compose file a joined node runs (embedded with `include_str!`); the compose file carries profiles per role (`sandbox`, `model`, none for `gateway`), and `apply.sh` skips WireGuard and routes through the gateway on a LAN attach |
| `node_join_service.rs` | Join tokens, the join script, overlay addresses, the hub's peer list, the sync loop; `join_with_key` also stores the endpoint the gateway dials; `join` uses `strict`, `remove` needs `NodeManage`; the token suffix (ADR 0072) names gateway, attach, direction, SSH path and role, and `join_with_details` fills a LAN node's own address. G05: the join makes the node's ed25519 admin key, keeps the private half in the vault under `node-ssh-<id>` and only the locator in `nodes.ssh_key_ref`; `ADMIN_KEY_SCRIPT` installs the public half in `nestbox-admin`'s `authorized_keys`; `access`/`access_ways` build the literal ways (`via_gateway`, `overlay`, `lan`) and `ssh_target` picks the jump host from `nodes.ssh_path`; `ssh_key`, the admin-only one-time `download_ssh_key` (410 afterwards, audited) and `rotate_ssh_key` (installs the new half first, then the vault) are the key's whole lifecycle |
| `node_join/` | The three scripts (`join.sh`, `prepare.sh`, `apply.sh`) and the compose file a joined node runs (embedded with `include_str!`); the compose file carries profiles per role (`sandbox`, `model`, none for `gateway`), and `apply.sh` skips WireGuard and routes through the gateway on a LAN attach. G11: the `nestbox-node-sync` timer fetches `/node/attachment`, makes a new tunnel key on the machine, applies the staged gateway and reports `key`/`applied`/`failed`; a handshake that does not arrive restores the saved `nb0.conf`, `.env` and lock files |
| `node_join_service.rs` | N1: the join token carries the egress lock (`strict`/`exit_local`) as well, so the wizard's choice reaches the machine; a gateway reads `exit_local` whatever its token says; the answer names the gateway's overlay-hub image (`NESTBOX_OVERLAY_HUB_IMAGE`, else the tag the publisher writes) so the gateway compose has no floating tag; a move commits on the node's own `applied` report, never on a handshake the control plane may not be able to see; the join line runs the apply detached from a `mktemp -d` directory and exits with the apply's status, not 0 |
| `node_join/` | N1: the egress lock answers connections that came in from outside — a connmark on the WAN, restored in mangle OUTPUT, an `ip rule fwmark … lookup main`, and a `DOCKER-USER` RETURN above the kill switch — so a `strict` join no longer strands the SSH session installing it; `join.sh` exports `NB_ADMIN_PUBKEY` inside `set -a` (the key step of the detached apply was a no-op without it) and `NB_HUB_IMAGE`; the gateway package always joins `exit_local`, keeps its node token 0600, and its `prepare.sh` makes the `nestbox-admin` account the key step installs into |
| `image_sync_service.rs` | Image assignments, the images x nodes matrix, the pull loop |
| `move_service.rs` | Moving a sandbox and its folders to another node with restic snapshots; the preflight that says whether it can work (including a missing image and insufficient RAM on the target), the `sandbox_move` job that wraps the move, the rollback after a failed cutover, and the model warm-up on the target |
| `move_service.rs` | Moving a sandbox and its folders to another node with restic snapshots; the preflight that says whether it can work, the rollback after a failed cutover, and the model warm-up on the target. `repository_access` reads (or makes) the data center's credential in the vault and writes its line into the snapshot server's htpasswd file; the URL handed to the runner carries it, and nothing else does. The snapshot step waits out a 401 for up to 35 s, because the server re-reads that file late (ADR 0049 amendment) |
| `provision_service.rs` | Provider accounts, renting machines, the budget, the reaper |

## Workbox control (ADR 0052-0057)

| Service | Question it answers |
|---|---|
| `agent_auth_service` | which agent signs in how, how a change reaches a running agent, the sign-in rules that follow the mode, and the restart that waits for an idle agent; `set` answers 503 with "the mode is saved, but the sandbox could not be updated" when the launcher install fails, so a switch cannot report a mode it did not apply (R04) |
| `agent_launch_service` | the launcher, agentctl and env.sh written into a sandbox; `install` also puts the launcher first in an already-running tmux server, and `backfill_launchers` repairs a running sandbox that missed it (R04) |
| `agent_activity_service` | which tmux panes run an agent, and whether one is busy |
| `egress_live_service` | switching a sandbox's proxy mode without a new container, the revert timer that switches it back (`revert_plan`, `revert_due`), and the `direct` exception that still rebuilds |
| `agent_activity_service` | which tmux panes run an agent, whether one is busy, restarting a pane or a supervised agent, recent model traffic |
| `egress_live_service` | switching a sandbox's proxy mode without a new container |
| `presence_service` | who is connected to a sandbox now |
| `model_grant_service` | which models a sandbox may use, and where they are served; `provider_service::environment_for_sandbox` then points the agent at the accounting router (`NESTBOX_MODEL_*`, `…/s/<sandbox>/r`) |
| `model_readiness_service` | starting and warming those models before they are used |
| `node_connect_service` | joining a machine by address (prepare, join, apply over SSH, credentials never stored), tunnels from the hub's `status.tsv`, the egress lock |
| `rule_bulk_service` | turning observation into rule drafts |
| `node_connect_service` | joining a machine by address, tunnels, the egress lock |
| `rule_bulk_service` | turning observation into rule drafts (one allow draft per denied or would-deny destination) |
| `control_service` | the one summary the workbox and the admin list read; its `recording` reads both mute columns and derives `full` / `flows` / `off` with the end of the decisive mute (X14) |

`agent_launch_service` installs the launcher with one `sh -c` per sandbox: the scripts arrive
base64-encoded, so no shell quoting of the payload is needed, and every file is written beside its
target and moved into place, so a shell never sources half a script. A mode change does not
reinstall anything: the launcher reads `.nestbox/mode/<agent>` at start, and `write_mode` writes
that one line. `launcher_with_origin` puts the model base URLs' origin on `accounting-proxy:8099`
in the launcher's gateway branch when the egress proxy shows this sandbox runs on Docker: the
deploy-wide accounting address names the gateway and does not resolve in a container, so only the
origin changes and the `/s/<sandbox>/…` path stays (ADR 0069). It is written into the launcher and
never into `env.sh`: the launcher is selected per mode, while `env.sh` is sourced by every login
shell and holds only what is true in both modes — PATH, the proxy, the trust bundle (ADR 0055).
`policy_service::sync_openshell_policies` pushes each sandbox's compiled policy and, while the rules
are suspended (`off_allow_all`, or an open `all`/`openshell` window), the destinations it has been
seen reaching, in audit mode: OpenShell logs them instead of blocking.
| `chat_service.rs` | Chat turns: storing, querying, grouping, and who may read the text |
| `chat_live.rs` | The live report of a running model request; nothing stored |
| `privacy_exceptions.rs` | DLP exceptions: create, list, delete, and the check the filter asks |
| `policy_service.rs` | The destination floor (ADR 0074): `validate_rule` refuses an allow rule that names an internal destination (private only with the admin role; loopback, link-local, a platform name and `*.com` for nobody) and `check` refuses a request whose host is internal unless an exact-host allow rule covers it, after `allow_everything`; `create_rule_expiring` writes the rule and its `expires_at` in one insert |
| `quick_allow.rs` | Allow one destination for a while, from the live view: a normal allow rule with `expires_at` written in the same insert (`create`, `list`), and `expire_due` for the reconcile loop, which deletes the rules whose time is up and records `rule.expired` without an `actor_id` (A15, ADR 0074); the destination passes the floor of `domain::destination` |
| `quick_allow.rs` | The quick allow passes the same destination floor as a stored rule (ADR 0074): a member cannot release `postgres`, `localhost`, loopback, link-local or `*.com`, and a private address needs the admin role |
| `preference_service.rs` | `get`/`put`: the caller's own UI preferences (`alertPopups`: `on`, `off`, or a timed mute), one `user_preferences` row per person, not tenant data (A15) |

Control Center services (Wave 0 stubs returning `ApiError::internal("not built: <package>")`; a package replaces the body in place):

| File | Responsibility |
|---|---|
| `inventory_tree_service.rs` | `tree` (B01) |
| `search_service.rs` | `search`: walks reachable data centers, one RLS scope each, scores and sorts hits; users for admins only |
| `inventory_tree_service.rs` | `tree`: one scope per reachable data center with the caller's role there, flat rows, then `build_tree`; node budgets only for operators and above, no runner probe |
| `search_service.rs` | `search` (B02) |
| `bulk_service.rs` | `sandboxes` (B03) |
| `model_bulk_service.rs` | `install_bulk` (B04): plans targets with the catalog verdict, creates one `ModelBulkInstall` job, installs up to 4 nodes in parallel via `model_service::install`, waits for each, optionally makes a cluster |
| `bulk_service.rs` | `sandboxes` (B03): validates, checks the permission the action needs before a job row exists (a viewer cannot fill the Tasks list with failed jobs), creates the job, runs one action per sandbox with the caller's principal, one log line and one `JobProgress` per target; `params.source` is copied into the job payload so the console can leave a caller's own test job out of the Tasks list |
| `model_bulk_service.rs` | `install_bulk` (B04) |
| `model_cluster_service.rs` | `list get create update delete add_member remove_member proxy_view` (B05) |
| `node_ops_service.rs` | `summary` (node + load + installs + images + tunnel; VRAM and the card list in `load`/`hardware` come from the node's last hardware profile, never from the runner's host-load answer), `drain` (move or stop every sandbox, job `NodeDrain`) and `quick` (rent/connect/script, probe, install a model, job `NodeQuickDeploy`); `drain` and `quick` also take `&Config` (B07) |
| `model_bulk_service.rs` | `install_bulk` (B04) |
| `model_cluster_service.rs` | `list get create update delete add_member remove_member proxy_view` (B05): a cluster plus its `local_openai_compatible` provider profile in one transaction; the profile endpoint is the proxy's `/c/<id>` on port 8099; `proxy_view` takes the data center from the cluster row through `nb_cluster_environment` (migration 0087), so it works with several data centers, and 404s an unknown cluster; each member names its node as well as its install, because the proxy writes the node into the accounting row; the media bridge is the fallback only when the function itself is missing (SQLSTATE 42883), because any other store error must surface instead of becoming a validation error; `model_key` is optional (ADR 0076), so a virtual model may mix models or route to providers (ME3) |
| `model_directory_service.rs` | `directory` merges catalogue, installs, scanned provider models and clusters into one list with an origin, usable first (ME2); `my_models` is the caller's shelf with the same narrowing rule a sandbox applies; `model_access_preview` names the sandboxes a switch to `released` would cost (ME1). `scan_providers`, `update_grant`, `bulk_release` and `set_model_access` are registered and answer `not_implemented` until MS1, MP1 and MP2 fill them (ADR 0076) |
| `node_ops_service.rs` | `summary drain quick` (B07) |
| `alert_service.rs` | `list`, `publish_if_refused` (B08; the latter is a no-op until then) |
| `node_ops_service.rs` | `summary drain quick` (B07); `quick` needs `EnvironmentManage` (admin) because the join, SSH-connect and rent services it chains require it, and refuses an unknown site (`site.not_found`), an unknown model (`model.not_found`) and a taken node name (`node.name_taken`) each with its own code and sentence; `drain` needs `NodeManage`; the `connect` source passes `ssh_port` and `wg_port` (the connect body's `wg_listen_port`) through to `node_connect_service::connect` and leaves both to that request's defaults when absent; the top-level join fields (gateway, attach, direction, SSH path, role) go to the script token or the connect request, and the `rent` source uses the token's defaults until provisioning takes them |
| `alert_service.rs` | `list` (open alerts), `publish_if_refused` (live `alert` event per refused network or DNS event; the sandbox name comes from a one-minute cache, one scoped read per sandbox in a batch, so the card names the sandbox and not its id — A15) (B08) |
| `mount_service.rs` | `effective set` (B09) |
| `mount_service.rs` | `effective set`: C10 mount view; `set` diffs, calls `persist_service` mount/dismount, audits `sandbox.mounts_changed`, recreates on `apply=now` (B09) |
| `policy_preview_service.rs` | `preview compiled` (B10) |
| `policy_preview_service.rs` | `preview compiled` — validate, compile, hot/cold split and diff for a spec or a stored policy (B10) |
| `quick_control_service.rs` | `set` (B11) |
| `quick_control_service.rs` | `set`: allow all, egress mode, DNS/internet/MCP windows, recording mute (B11); `recording=off` mutes flows and bodies, but a refusal is still stored as metadata (ADR 0066 addendum) |
| `permission_service.rs` | `list set remove` (B12) |
| `permission_service.rs` | `list set remove`: roles per data center (`user_scopes`), sandbox (via `tenancy_service::grant/revoke`) and organisation (read-only); refuses removing the last direct admin (`permission.last_admin`, 409) |
| `tour_service.rs` | `mark_seen` (F18) |
| `tour_service.rs` | `mark_seen` (validated name), `seen` (the caller's finished tours) |


## Files added by the Control Center phase

| File | Purpose |
|---|---|
| `accounting_service.rs` | Request accounting: what a request used, what it cost, and what a window |
| `agent_activity_service.rs` | What the agents in a sandbox are doing right now: their tmux panes, whether a |
| `agent_auth_service.rs` | Switching an agent between the user's own subscription and the gateway; `run_pending_restarts` retries a waiting restart, warns at most once per 10 minutes per sandbox and agent, and clears the flag after 12 attempts with `node.runtime_unavailable`; `set` returns 503 when `write_agent_files` cannot install the launcher, because the saved mode would otherwise be a silent lie (R04); `list` reports `signed_in` as a fact from the agent's own status command, and `None` only when the probe could not ask (R2-F6) |
| `agent_launch_service.rs` | The launcher inside a sandbox that starts each agent in its chosen sign-in; `INSTALL` updates an already-running tmux server's PATH, and `backfill_launchers` walks every data center's running sandboxes at most every 10 minutes and reinstalls a missing launcher (R04); on a gateway sandbox it also writes `nestbox-proxy-relay`, the credential file (0600) and the upstream address, and starts the relay that adds the credential to every request (ADR 0075) |
| `audit_service.rs` | Reading the audit trail. |
| `backup_service.rs` | Backup and restore of persistent roots. |
| `cudax_service.rs` | CUDA-X catalogue and per-node installation. |
| `deployment_service.rs` | Planning a deployment before anything is created (ADR 0071): resolves the pack image to a digest through the runtime, fills tools and ports, then hands the resolved values to the pure `domain::deployment_plan::plan`; reads only. The digest lookup runs beside the per-sandbox reads and under `DIGEST_BUDGET` (1.5 s of the plan's two), so an image the node has not named by then is planned as `unknown` instead of waited for (`named_images`). `run` validates the answered plan again (an `unknown` digest is no pin, so create pins nothing), queues one `deployment` job (one target per step) and answers its id; `execute` then creates the gateway, polls its health, creates the agent, writes its gateway binding into the agent's spec and logs a line per step, stopping at the first failure and leaving what was created in place |
| `egress_live_service.rs` | Switching a sandbox's egress mode while it runs (ADR 0052). |
| `environment_service.rs` | Environment membership and summary. |
| `mod.rs` | Module root: declares and re-exports the submodules. |
| `model_grant_service.rs` | Which models a sandbox may use, and what it sees of them (ADR 0056). `routes_for_accounting` takes the data center from the sandbox name (`media_service::sandbox_environment`, migration 0088), never from the environment count; a route whose profile endpoint is the proxy's `/c/<id>` carries `cluster_id` too (`cluster_of_endpoint`), so the proxy serves it in process instead of calling its own address. |
| `model_readiness_service.rs` | Making the models a sandbox was granted ready before it is used (ADR 0057). |
| `node_connect_service.rs` | Connecting a machine by its address and SSH credentials, and the state of its tunnel; the request's gateway, attach, direction, SSH path and role are validated once and travel in the join token, and `nb_env` hands the rendered tunnel config to the same `apply.sh` the script path uses. G09: `record_exit_ip_for_node` proves the node token with the same `verified_lock` every node-token read uses, accepts only an IP literal, and stores what the node measured for itself |
| `presence_service.rs` | Who is connected to a sandbox right now (ADR 0055). |
| `privacy_service.rs` | Content privacy (DLP) for sandbox chat content. |
| `proxy_service.rs` | The exit proxy catalogue, and choosing one. |
| `rule_bulk_service.rs` | Turning a period of observation into rule drafts in one step (ADR 0053). |
| `secret_service.rs` | The secret store: keys typed into the console, kept encrypted, never shown again. `put_system` stores a value the control plane makes on its own initiative, with `created_by: None` when no user asked for it (a data center's repository credential, a node's token, a gateway sandbox's proxy credential); the `proxy-` name prefix is reserved for the last of those (ADR 0075) |
| `snapshot_service.rs` | Snapshots on a timer, and clearing out old ones (ADR 0049). `measure` walks the data centers and opens one tenant scope per environment, because row-level security hides every folder outside a scope; a skipped root logs one `warn` per hour. Each pass builds the repository URL from the data center's vault credential, so a rotated value is used by the next snapshot, and makes the credential when the data center has none |
| `user_service.rs` | Users: who may sign in, with what role, in this environment. |

## The display of a desktop sandbox

`display_service.rs` is deliberately thin, because the sandbox owns its screen.
`nestbox-display` inside the desktop pack is the only code that talks to RandR;
this service decides who may ask, refuses an invalid layout early with the same
sentences the tool would print, and records the result.

1. **Reading needs `SandboxRead`, writing needs `SandboxExec`.** A viewer may
   already watch the same screen through the view-only desktop stream, so the
   geometry is not a secret; changing it is the same power as typing into the
   desktop, so it needs the same permission as the VNC input path.
2. **Nothing is cached.** Every `get` executes the tool, so a layout an agent
   changed through the desktop-control MCP server is what the console sees on
   its next poll or its `control` event.
3. **A write carries `expected_applied_at`.** `nestbox-display set` returns the
   layout it read back from X, whose `applied_at` is the new stamp. A mismatch
   means somebody else (an agent, another operator) changed the screen in
   between; overwriting that silently would undo their work, so the answer is
   `409 display.changed` with the layout that is really there in `details`.
4. **A missing tool is a 409, not a 500.** Exit code 127 means the image has no
   desktop pack; the caller's next step is another sandbox, so
   `409 sandbox.no_desktop` says so. Any other refusal from the tool is a 422
   carrying its own sentence, which was written for a person.
5. **One audit line and one event per apply.** `sandbox.display` holds the mode
   and the monitors; `SandboxControlChanged { what: "display" }` is what makes an
   open console redraw its tabs.

## Network gateways and data stores (F0)

| File | Responsibility |
|---|---|
| `network_gateway_service.rs` | The network gateway's whole control-plane side (ADR 0072): list and get with `NetworkGatewayRead`, create (one `/24` from `overlay_site_seq`, the gateway's `.1`, and a one-time join token for role `gateway`), edit (endpoint, UDP port, LANs — never the `/24`), delete (refused while nodes hang on it, never the hub), and the two node-token routes: `peers_for_node` answers that gateway's own `peers.conf`, `record_status` takes its `wg show dump` and applies it to the nodes behind it (`refresh_pushed_tunnels` re-reads the files). Client profiles are issued here (a fresh X25519 pair, the public half stored, the private key only in the answer, 30-day default expiry), listed and revoked; `peers_for_node` renders active profiles and `# NB-CLIENT`/`# NB-MAP` rule lines into the peer file the gateway pulls, and `write_hub_clients` writes the hub's own `clients.conf`. `ensure_port_map` allocates 23000-23999 for an SSH or sandbox port. G04: `record_status` also takes the address the gateway reports in `x-nestbox-lan-address`, keeps it as its node's LAN address, and validates it as IPv4. N4: `write_hub_clients` renders `clients.conf` from every data center, because that file is one per installation, and a hub profile is allocated against every data center's rows; address allocation reads `AddressesInUse`, which unions node rows, client profiles and running moves; a move whose guarded row update loses the race fails its job instead of staying in flight; a peer label is the node's slug, never its display name |
| `network_gateway_service.rs` | The network gateway's whole control-plane side (ADR 0072): list and get with `NetworkGatewayRead`, create (one `/24` from `overlay_site_seq`, the gateway's `.1`, and a one-time join token for role `gateway`), edit (endpoint, UDP port, LANs — never the `/24`), delete (refused while nodes hang on it, never the hub), and the two node-token routes: `peers_for_node` answers that gateway's own `peers.conf`, `record_status` takes its `wg show dump` and applies it to the nodes behind it (`refresh_pushed_tunnels` re-reads the files). Client profiles are issued here (a fresh X25519 pair, the public half stored, the private key only in the answer, 30-day default expiry), listed and revoked; `peers_for_node` renders active profiles and `# NB-CLIENT`/`# NB-MAP` rule lines into the peer file the gateway pulls, and `write_hub_clients` writes the hub's own `clients.conf`. `ensure_port_map` allocates 23000-23999 for an SSH or sandbox port. G11: `start_move` stages a move in a `node_gateway_move` job (new address in the target's `/24`, no node-row change), `attachment_for_node`/`report_attachment` are the node-token side of the sync timer, and the detached `run_move` commits only when the target's dump carries the new key's handshake; otherwise it rolls back at the deadline. A target gateway's peer list and the hub's `clients.conf` carry the staging peer while the move is live |
| `data_store_service.rs` | List and get of `data-stores` with `DataStoreRead`; create, edit, default, state and delete answer `not_implemented` until D01 lands the runner probe |
| `root_move_service.rs` | The `root_move` contract (list, get, start with `DataStoreWrite`); every body is `not_implemented` until D03/D04 |

## Topology layers (N5)

| File | Responsibility |
|---|---|
| `topology_service.rs` | `GET /topology?layer=network` (G10): joins `network_gateway_service::list` (gateways with their attached nodes, roles, attach and overlay addresses) with `node_connect_service::tunnels` (state, handshake age, rx/tx, endpoint, exit ip) and the `client_peers` rows, and hands the facts to `domain::topology::network_layer`. Profiles are read from the store instead of `network_gateway_service::client_peers`, which rewrites the hub's `clients.conf`: a polled read must not write gateway configuration. `gateway_facts`/`attached_node` map the gateway view's JSON, and a view without an id is an internal error rather than a silently missing card |

