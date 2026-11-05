# Gateways and supervisors

## What each layer does

| Layer | Responsibility |
|---|---|
| **Gateway** | Provisions sandboxes, stores provider credentials, delivers policy, resolves providers, provides the SSH tunnel, relays between peers |
| **Supervisor** | Runs inside the sandbox boundary, applies the delivered configuration, enforces policy |
| **Sandbox** | The workload and its own policy document |

The gateway is the control plane for OpenShell. All control traffic between a
client and a running sandbox flows through it.

## Why configuration is not policy

They have different lifecycles, so they are different objects (ADR 0012).

A sandbox policy change is a hot reload. A gateway configuration change — the
compute driver, peer routing, interceptors, middleware registration — is static
and often needs a restart that affects every sandbox on that gateway.

Merging them would make the safe operation wait for the dangerous one.

## Drift and sync

Each gateway carries two versions:

- `settings_version` — what the control plane wants
- `settings_applied_version` — what the gateway runs

When they differ, the gateway is **drifted**. The console shows a badge, a diff,
and a "Sync now" button.

The scheduled `gateway-config-sync` job does the same thing every 20 minutes for
any drifted gateway, so a drift that nobody noticed still converges. Every sync
is a job with a log and an audit record, so "did it land" is a fact.

A drifted or unhealthy gateway is not a placement target. Placing a sandbox on a
misconfigured gateway is worse than waiting for the sync.

## Supervisors are observed, not configured

Nestbox reports what a supervisor is doing: health, configuration dirtiness, and
the result of the last policy apply.

The supervisor is a process in the sandbox, not a row that a UI pretends is one.
Every recipe-built image carries `/usr/local/bin/nestbox-agent-supervisor` beside
the agent, and every sandbox carries a per-sandbox token whose hash is in
`supervisors.token_hash`. The process posts to
`/internal/supervisors/{id}/report` every 15 seconds with what it *measured*:
model reachability, proxy variables, the recipe's tools, the agent process, free
memory, and policy drift. `last_seen`, `status` and the checks come from that
report, never from a request that says "running".

Two operator settings are authored, and only two things are executed:

- `PUT /sandboxes/{id}/settings` stores the document and writes it into the
  sandbox at `/home/agents/supervisor/.nestbox-supervisor/settings.json`.
- `POST /sandboxes/{id}/supervisor/actions` queues one of `apply_policy`,
  `restart_agent`, `run_check` into `commands/`. The supervisor answers in
  `results/` and the newest outcome comes back in `facts.last_action`.

There is no "supervisor policy", because the runtime has no such object. The
whitelist is the boundary: a command that is not one of the three is rejected by
the supervisor itself, so a compromised control plane cannot turn it into a
generic executor. `restart_agent` additionally needs `self_healing` on and a
`restart_command` in the settings; there is no default command.

## Multiple gateways

The schema is multi-gateway from the start, even though M1 runs one.

- A cluster contains gateways; a gateway belongs to a node.
- Each gateway has its own public address and overlay address.
- Gateways relay to each other through peer routing.
- Sandbox placement chooses a gateway by capacity, zone, and drift.

The operations that matter with several gateways are the repair paths, and they
are modelled now: restart, re-sync, drain, migrate a sandbox off, and re-register
a gateway that lost its credentials.

## What the console shows

| Screen | Content |
|---|---|
| Gateways | List with status, version, drift, capacity, last sync |
| Gateway detail | Settings editor, diff against applied, sync button, logs, metrics |
| Supervisors | List with health, config dirtiness, last policy apply |
| Cluster | Topology graph: node → gateway → supervisor → sandbox |

Live logs come from the gateway's OCSF JSONL output and its metrics endpoint,
not from a log file on disk. That is what makes them work for a remote gateway
as well as a local one.

## What a sandbox image must satisfy

The workload runs as **uid 10001**, and the gateway rejects an image whose working
directory belongs to another user. The message is `OCI WorkingDir is not usable by
the sandbox identity` (driver log); the create only says "sandbox boundary
received SIGTERM before supervisor confirmation", after the boundary has restarted
a few times, and the boundary log shows repeated `Applying Landlock filesystem
sandbox` lines and no `PROC:LAUNCH`. Nothing in that output names the image, so
the rule is checked at build time: `services/tool-images/test_sandbox_identity.py`
fails when an image creates its sandbox account with a uid other than 10001.

A second trap is the account created twice: an early `useradd` (the installs run
as that user) followed by `id -u nestbox >/dev/null || useradd -u 10001`, which
skips and leaves the early uid in place. Create the account once, with
`--uid 10001 --gid 10001`, and *check* the uid afterwards.

## Where this lives in the code

| Concern | File |
|---|---|
| Types | `services/control-api-rust/src/domain/gateway.rs` |
| Registry, settings, drift, sync and supervisor reports | `services/control-api-rust/src/services/gateway_service.rs` |
| Store | `services/control-api-rust/src/store/postgres/gateways.rs` |
| Images a workload may start from | `services/tool-images/`, checked by `test_sandbox_identity.py` |
| Console | `services/web-console-solid/src/features/system/SystemPage.jsx`, `services/web-console-solid/src/features/sandboxes/SupervisorTab.jsx` |
