# tests/ — architecture and integration checks

## Purpose

Two different jobs:

- `architecture.rs` enforces the layer boundaries by reading the source tree.
  A violation fails the build, which is the only way the rule survives.
- The integration suites in the API exercise real behaviour against a real
  PostgreSQL, because the migration path, row-level security, and cursor paging
  are exactly the things an in-memory fake would not test.

## Rules

- An architecture test asserts a property that a reviewer would otherwise have
  to remember.
- An integration test names the behaviour, not the function: "a viewer cannot
  delete a sandbox" rather than "test_delete_403".
- A test that needs a database skips cleanly when `TEST_DATABASE_URL` is unset,
  so `cargo test` works on a laptop without one.
- A suite that needs a *migrated* database creates its own database from
  `TEST_DATABASE_URL` rather than dropping `public` in the shared one, so two
  suites can run in the same `cargo test` without deleting each other's schema.
  `recipes.rs` is the pattern.
- `policy_preview.rs` previews a policy against database `nestbox_cc_b10` (B10).
- `policy_bulk.rs`, `tenancy.rs`, `backups.rs`, `stack_topology.rs` and
  `multitenant.rs` each build a `CreateSandbox`; a field added there is one line
  in every one of those helpers (the compiler names them).

## Files

| File | Responsibility |
|---|---|
| `architecture.rs` | Layer boundaries, `AGENTS.md` presence, doc comments, that `write_agent_files` takes the proxy from the sandbox runtime (ADR 0069), and that no deploy script carries a literal `PASSWORD=` value (Z4) |
| `database.rs` | Schema, row-level security, seed, and the constraints the services rely on (skips without `TEST_DATABASE_URL`) |
| `recipes.rs` | The builder against a database: drafts, revisions, build outcome, instantiate, capacity |
| `rule_expiry.rs` | A rule with an `expires_at` is written with it in one insert, deleted by `quick_allow::expire_due` when its time is up, and audited exactly once with `actor_id = NULL` (ADR 0074) |
| `policy_decider.rs` | The egress check end to end: allow/deny/audit, windows, the compiled hash, the deployment comparison, the node token, the scoped lookup under the application role, and the destination floor of ADR 0074 (a wildcard rule cannot reach `postgres`; an exact host rule reaches one LAN address and not its neighbour) (skips without `TEST_DATABASE_URL`) |
| `metrics.rs` | Sample ingest, the hour/day/week reads, rollup idempotency, partition retention, the process table and the inventory snapshot against a database |
| `telemetry_ingest.rs` | The internal ingest the proxy and broker call against a database: node token fail-closed, network/dns rows, redacted bodies, MCP calls, the batch cap, tenant scope, a batch that names a sandbox on another node, a bound node's batch that names no sandbox in another data center, and a node's refusal and live chat report for a sandbox it does not host (OP A13) (`feat/proxy-telemetry`) |
| `traffic.rs` | The traffic log: rows, aggregates, the map, and the scoped reads |
| `node_ops.rs` | Node summary and drain against a database (B07; written, run by the coordinator) |
| `permissions.rs` | Roles per scope: a viewer added to the data center is listed as direct, the last admin cannot be removed (B12) |
| `bulk.rs` | A bulk stop runs as one job with one result per target (B03; needs PostgreSQL) |
| `agent_auth.rs` | Agent sign-in modes against a database: the default from the old `login` choice, a switch stored as waiting, a restart that keeps the mode, and the sign-in rules appearing and disappearing with the mode |
| `quick.rs` | Recording off stores no telemetry event and recording full stores it again (B11) |
| `model_grants.rs` | Model grants against a database: an environment grant reaching a sandbox, a member refused the environment scope, the narrower sandbox grant winning, the accounting router payload, and the router's data center coming from the sandbox name — one data center → routed, two → 409, none → 404 |
| `quick.rs` | Recording off stores no telemetry event but still stores a refused network or DNS event without its body rows, and recording full stores it again (B11; ADR 0066 addendum) |
| `model_grants.rs` | Model grants against a database: an environment grant reaching a sandbox, a member refused the environment scope, the narrower sandbox grant winning, and the accounting router payload |
| `moves_preflight.rs` | The move preflight against a database: the sandbox's own node, an unknown node, a target with too little measured RAM, and what the answer says it carries |
| `deployment_plan.rs` | A deployment plan is answered and validated without creating a sandbox: a valid plan leaves no `sandboxes` row, and a refused plan lists `image_latest`/`image_not_pinned` and also writes nothing (ADR 0071; skips without `TEST_DATABASE_URL`) |
| `deployment_run.rs` | A queued plan becomes one job: it creates the gateway before the agent and writes the agent's gateway binding with the gateway's address, and an unhealthy gateway stops the run with the agent never created and the gateway named in the failed target (ADR 0071; skips without `TEST_DATABASE_URL`) |
| `mounts.rs` | B09: mount, change, remove and wrong-node refusal (needs TEST_DATABASE_URL; db `nestbox_cc_b09`) |
| `model_bulk.rs` | The bulk model install against a database (`nestbox_cc_b04`): two nodes give two targets and a job whose total is the non-skipped count; a request without exactly one selector is refused |
| `model_clusters.rs` | Cluster create with two installs, provider profile with the cluster endpoint, proxy view, wrong-model refusal, delete removes the profile, and a granted cluster refused with `model_grant.in_use` then deleted after the revoke (DB `nestbox_cc_b05`; compiled only here) |
| `control_center.rs` | B13: tree, search, bulk, cluster, node summary, alerts (a bounded window and an unlimited one each answer an alert, in the list and the tree), mounts, preview, quick recording and permissions together, including a restart settle across two data centers (db `nestbox_cc_all`; needs TEST_DATABASE_URL) |
| `multitenant.rs` | The tenant tree and the member role against a database as the application role: a member works in the sandboxes they own or were granted and in nothing else — also not in the unowned rows a removed user leaves behind (`a_member_sees_only_the_sandboxes_they_own_or_were_granted`, migration 0090), while an admin and an operator still see those — plus the provider tree, sandbox grants, invitations and sign-in through an identity provider |
| `sandbox_delete.rs` | R2-F5: `keep_data=false` removes the container, then the files on the root's node, then the rows; asserts that order with the fake runtime, the `root.purge` audit event, the 403 naming `persist.write`, and that a failed file removal keeps the sandbox and the root row so the delete can be retried (db `nestbox_sandbox_delete_test`) |
| `sandbox_image_update.rs` | R2-01: a recipe rebuild moves the recipe's reference, the list and detail report `image_update_available` from the stored row, `update_image` recreates the container on the new image and audits it, a second call is refused, and a pack sandbox has no recipe image to move to (db `nestbox_image_update_test`) |
| `snapshots.rs` | R2-F4: the scheduled snapshot and usage passes against a database **as `nestbox_app`**, because a superuser hides both defects: `measure` writes `measured_at` through one tenant scope per data center, and a pass without `restic-access` creates it with `created_by = NULL` instead of failing on the foreign key (db `nestbox_f4_snapshots`) |
