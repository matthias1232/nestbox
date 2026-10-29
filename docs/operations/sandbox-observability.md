# Sandbox observability and cluster operations

Nestbox records an attributed connection path for each sandbox event. A record always carries the
feature that made or observed the decision (`openshell`, `dns`, `egress_firewall`, `gateway`,
`policy`, `supervisor` or `runtime`), the active feature mode and, when applicable, the policy,
version and rule id.

## Enforcement modes

- **Strict** blocks unmatched traffic. The event outcome is `deny` or `default_deny`.
- **Review** permits the traffic but keeps the strict outcome as `would_block`; use this to collect
  evidence and prepare narrow rules before turning strict enforcement on.
- **Observe** permits the traffic and records `observed` together with the original strict result.

Feature-specific controls override the sandbox mode. Every control change needs a reason and is
recorded as both an operation and an audit event.

## Resolving a blocked request

1. Open the sandbox topology or telemetry event and identify the red hop.
2. Check the feature, mode, policy and rule/default-deny reason.
3. Create a least-privilege access draft from the event. It contains only the observed host, port
   and protocol and defaults to the current sandbox scope.
4. Review and approve it. Approval creates the linked structured network rule.
5. Revoke the request to remove that generated rule and republish the policy.

The policy assistant groups recorded blocks into suggestions but never applies a rule without an
explicit operator request. Assistant-created rules are tagged and individually reversible.

## Remote nodes

Create an enrollment from the Master, then use the generated setup material on an existing VM.
The Node Agent has no web UI; it enrolls and sends outbound authenticated heartbeats. Its token is
returned once on enrollment and stored only as a digest by the Master.

Master Gateway mode is the default. Direct Node access is intentionally opt-in: a validated node
needs a direct address, published ports and a source CIDR allowlist before Nestbox displays it as a
direct route.

## Snapshot/restore migration

A migration is intentionally ordered: `planned` → `snapshotted` → `validated` → `cutover`.
Cutover cannot happen before validation. After cutover the original placement remains available
for the recorded rollback window (currently 24 hours); a rollback switches placement back and
marks the runtime as requiring a fresh target probe.

## Model catalogs

Provider model scans preserve `(provider, model id, version)` rows. A newer provider model does
not replace a deployed older version. Provider catalog credentials are encrypted at rest and never
returned by read APIs. CUDA and VRAM requirements are stored as catalog metadata and compared by
the scheduler/Node Agent before a workload is placed.

## Placement safeguards

Sandbox creation validates the requested worker before calling the runtime: it must be online and
advertise sandbox placement capability. A selected model endpoint must be healthy and belong to a
node with model-worker capability. This prevents a sandbox from being created against an offline
GPU worker or a failed endpoint. When assigned, the Sandbox topology includes the internal
Sandbox → Model Endpoint route.

## Node command channel

The Master can queue only `health_probe`, `hardware_probe` and `runtime_sync` commands. Node
Agents claim them using their outbound credential and return structured results. There is no API
field for arbitrary shell execution; terminal access remains a separately authorised operator
feature.

## Runtime reconciliation

Run `python manage.py reconcile_sandboxes` periodically (and at controller start). It compares
controller records with the configured runtime adapter. A previously probed sandbox that is no
longer reported by the runtime becomes `degraded / runtime_not_reported`; it is not silently left
green. Simulated sandboxes are deliberately excluded from this missing-runtime conclusion.

## Persistent browser terminals

The Sandbox detail page has a **Terminal sessions** section. `New terminal` creates a server-side
session record and a named `tmux` session inside the running sandbox. A page reload only reconnects
to that record; it does not close the shell. Multiple sessions can coexist (up to four active
sessions per sandbox/user), and a terminal remains active until the operator selects **Close
session**. Input and output are relayed through authenticated API requests so the page still works
when a WebSocket proxy is unavailable; the runtime terminal itself remains persistent in `tmux`.
