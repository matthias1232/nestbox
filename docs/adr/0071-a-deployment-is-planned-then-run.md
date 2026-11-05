# ADR 0071 — A deployment is planned, then run

Status: Accepted
Date: 2026-11-05

## Context

Phase 1 shipped a create as one request: the console sends `POST /sandboxes`, the
control plane validates and writes, and the operator first sees what was asked for
in the sandbox drawer afterwards. Requirement 2 of the reference environment asks
for the opposite: the console shows the validated plan — images, digests, tools,
ports, bindings, order — before anything exists. Row 2 of
`docs/architecture/phase1-review.md` records the gap.

There is a second reason. The deployment that matters has more than one sandbox:
a gateway first, then the agent that talks through it. The two cannot be created
in one write, because the agent's binding needs the gateway's address. A plan is
the object that names both, the order, and the dependency. Without it the
orchestrating job would invent its own order and its own validation.

## Decision

**A deployment is one validated plan and one job that executes that plan.**

The plan is produced by a pure function from resolved input; it writes nothing.
Executing it is a separate job (package R2-11, D3b) that reads exactly the shape
below. The plan is therefore the contract between the console, the API and the
job, and its data shapes are fixed here.

### The request

`POST /api/v1/deployments/plan` takes the same values a create would take, plus
the bindings that only make sense across sandboxes:

```json
{
  "sandboxes": [
    {
      "name": "gateway-01",
      "role": "gateway",
      "pack_key": "openclaw",
      "image": "",
      "image_digest": null,
      "baseline_key": null,
      "tools": [],
      "ports": [],
      "memory_limit": "2Gi",
      "cpu_limit": 1.0,
      "pids_limit": 512,
      "gpu_count": 0,
      "node": null,
      "login": "gateway",
      "egress_mode": "forward_proxy"
    }
  ],
  "bindings": [
    {
      "from": "agent-01",
      "to": "gateway-01",
      "kind": "gateway",
      "env": "OPENAI_BASE_URL",
      "value": null
    }
  ]
}
```

* `role` is `gateway` or `agent`. One gateway at most; a plan with two is refused.
* `image` empty means the pack's `default_image`. `image_digest` may pin it; an
  `@sha256:` in `image` does the same. `tools` empty means the baseline's
  `default_tools` when `baseline_key` is given, otherwise none.
* `ports` empty means the pack's container ports, with no host port fixed.
  A port is `{ "container": 8080, "host": null, "protocol": "tcp", "label": null }`.
  `host: null` means the node's pool assigns the published port at create.
* `login` is `gateway` or `own_account`; `egress_mode` is the policy module's
  four names. Both are carried through unchanged.

### The answer

A plan that passes is `200` with:

```json
{
  "valid": true,
  "errors": [],
  "sandboxes": [
    {
      "order": 1,
      "role": "gateway",
      "name": "gateway-01",
      "pack_key": "openclaw",
      "image": "ghcr.io/nestbox/openclaw",
      "digest": "sha256:6f1c…",
      "image_ref": "ghcr.io/nestbox/openclaw@sha256:6f1c…",
      "tools": ["git", "ripgrep"],
      "ports": [
        { "container": 18789, "host": null, "protocol": "tcp", "label": "gateway" }
      ],
      "bindings": [],
      "after": null,
      "spec": {
        "memory_limit": "2Gi",
        "cpu_limit": 1.0,
        "pids_limit": 512,
        "gpu_count": 0,
        "node": null,
        "login": "gateway",
        "egress_mode": "forward_proxy"
      }
    }
  ]
}
```

* `order` is 1-based. Gateways come before agents; within a role the request
  order is kept.
* `image`, `digest` and `image_ref` are the resolved image. `image_ref` is what
  the runtime pulls and what the review shows. `digest` is always `sha256:` plus
  64 hex characters.
* `bindings` on a sandbox are the bindings that leave it (`from` equals its
  name), in request order.
* `after` names the sandbox that must be healthy first. It is the plan's gateway
  for every agent, and `null` for the gateway and for a plan without one.
* `spec` repeats the create parameters so the job does not have to re-read the
  request.

A plan that fails is `200` with `valid: false`, `sandboxes: []`, and every
problem found:

```json
{
  "valid": false,
  "errors": [
    {
      "code": "image_not_pinned",
      "message": "Sandbox 'agent-01' has no digest; pin one with @sha256:… or image_digest.",
      "sandbox": "agent-01"
    }
  ],
  "sandboxes": []
}
```

`200` is deliberate: a refused plan is an answer the wizard renders, not a
server fault. An unknown pack stays the existing `404 pack.not_found`, because
that is a missing catalogue row rather than a plan defect.

### What the pure function checks

`domain::deployment_plan::plan` receives only resolved values and refuses, with
one `PlanError` each:

| Code | Refused |
|---|---|
| `empty_plan` | no sandbox at all |
| `missing_name` | a sandbox without a name |
| `duplicate_name` | two sandboxes with one name |
| `multiple_gateways` | more than one `gateway` |
| `image_latest` | a reference that ends in `:latest` |
| `image_not_pinned` | no `sha256:` digest, or one that is not 64 hex characters |
| `missing_image` | no image reference at all |
| `port_clash` | two sandboxes fixing the same host port, or one sandbox listing a container port twice |
| `unknown_binding_target` | a binding whose `from` or `to` is not in the plan |

The function collects all errors rather than stopping at the first, so the
wizard shows the complete list. It returns `Result<DeploymentPlan, Vec<PlanError>>`;
the service turns `Err` into the `valid: false` answer and `Ok` into
`valid: true`.

### The job R2-11 implements (D3b)

`POST /deployments` takes the plan the console holds — the answer of
`POST /deployments/plan`, sent back unchanged — plus the health wait
(`health_timeout_seconds`, default 120, and `health_interval_seconds`, default
3). It validates the plan again on the server, because a body that travelled
through a browser is not the same as the answer the server wrote: the wire shape
is turned back into the input the pure function takes, and a swapped digest, a
moved binding or a reordered gateway is refused with the plan's own messages. A
valid plan is queued as **one job** of kind `deployment`, one target per step,
and the endpoint answers `202` with the job id.

The job then reads the plan and does exactly this, in this order:

1. Create the sandbox with `order = 1`. When it is the gateway, poll its health
   until it is ready, bounded by the timeout and interval in the job: ready means
   the runtime reports it running and not `unhealthy` (a container without a
   probe reports `unknown`, and running is then the only evidence there is);
   `unhealthy`, `exited`, `dead` or the timeout fail the wait at once.
2. Create each remaining sandbox in ascending `order`. An agent is created only
   after the sandbox named by its `after` is healthy.
3. Apply each sandbox's `bindings` in request order. A binding with a `value`
   writes it; a binding without one takes the target's address from its plan
   entry (`http://<name>:<first tcp container port>`). The binding is written
   into the `from` sandbox's stored spec under `bindings`, which is the same
   desired-state document that carries its resources and sign-in mode: a
   container's environment is fixed when it is created, so the job records what
   the agent was told instead of pretending it changed a running container.
4. Write one log line per step, plus a result line the console's target table
   reads; finish the job with the created sandboxes in its result.

**A failure keeps what was created.** The failing step's target is marked
failed with a sentence naming the sandbox, the steps after it are marked
skipped, and the error names what stays in place — the gateway, when the health
wait failed. There is no automatic rollback: a half-built deployment (a gateway
with no agent) is a state an operator can look at, finish or delete deliberately,
while a silent rollback removes the evidence of why the run stopped and can fail
half-way itself.

The job is in `INTERRUPTED_KINDS`: a restart in the middle of it leaves a job
nothing will finish, so the boot settle marks it failed instead of running
forever. The job never re-plans beyond the validation at the endpoint and never
reserves anything: the plan is not a reservation, and a name taken between plan
and run fails that step like any other create.

### The console

The wizard's last step calls `POST /deployments/plan` whenever the review is
shown. It renders the answer as a review table with one row per sandbox: order,
name, `image_ref`, tools, ports, bindings. "Create" stays disabled while the
answer is missing, still loading, or `valid: false`; the errors are listed above
the table. "Create" then sends the reviewed plan to `POST /deployments`, which
answers `202` and the job id. The dock shows the job while it runs; the wizard
waits for it to settle and then runs the grant, policy and mount follow-ups,
which need the sandbox id the job only produces when it is done. A recipe create
is unchanged: a recipe builds its own image and is not a plan.

## Consequences

* One place decides what a deployment contains and in which order; the console
  and the job cannot drift.
* A plan costs one read-only request and no writes. The `tests/deployment_plan`
  suite proves that a plan leaves `sandboxes` unchanged.
* The plan can refuse a deployment before an operator waits for a pull. That is
  the point, and it makes a digest mandatory where the create path still accepts
  a locally built `:local` tag. The service resolves a local tag through the
  runtime's image list, so the plan shows the image id as the digest.
* A deployment is one job, so a gateway that never comes up stops the run before
  the agent exists and leaves one named sandbox instead of two half-configured
  ones. `tests/deployment_run` proves the order and the stop.
* A binding is a desired-state record in the sandbox spec, not a live container
  change. Applying it to a running agent's environment is the agent-config path's
  job; the job records what the agent was told and where the gateway answers.
* A plan is still not a reservation, and a run is not retryable from the console:
  a failed job is history, and the operator either finishes the deployment by
  hand or deletes it.

## Alternatives considered

* **Plan inside `POST /sandboxes` as a dry-run flag.** Rejected: it hides a
  second shape in a create endpoint and still cannot name two sandboxes and a
  binding between them.
* **Let the UI build the plan.** Rejected: the console would become the
  authority on digests, order and port clashes, and a different client would
  disagree.
* **A plan that writes reservations.** Rejected for now: a reserved name or
  port that a failed plan leaks is worse than re-checking at create.
