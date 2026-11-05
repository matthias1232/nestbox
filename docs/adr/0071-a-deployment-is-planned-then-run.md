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

The job reads the plan and does exactly this, in this order:

1. Create the sandbox with `order = 1`. When it is the gateway, wait until its
   health is `healthy` (bounded retry; a failure fails the job and leaves the
   gateway for inspection, never a second one).
2. Create each remaining sandbox in ascending `order`. An agent is created only
   after the sandbox named by its `after` is healthy.
3. Apply each sandbox's `bindings` in request order. A binding writes `value`
   into the environment slot `env` of the `from` sandbox through the existing
   sandbox configuration path; a binding with no `value` takes the target's
   resolved address from the plan.
4. Record the job in `jobs` with the plan itself in the job's detail, so a
   partial run is attributable.

The job never re-plans and never re-validates: it executes the plan it was
given. A plan is not a reservation — a name taken between plan and run fails
that step like any other create.

### The console

The wizard's last step calls `POST /deployments/plan` whenever the review is
shown. It renders the answer as a review table with one row per sandbox: order,
name, `image_ref`, tools, ports, bindings. "Create" stays disabled while the
answer is missing, still loading, or `valid: false`; the errors are listed above
the table. The wizard still sends `POST /sandboxes` for a single sandbox today;
D3b replaces that with the job call.

## Consequences

* One place decides what a deployment contains and in which order; the console
  and the job cannot drift.
* A plan costs one read-only request and no writes. The `tests/deployment_plan`
  suite proves that a plan leaves `sandboxes` unchanged.
* The plan can refuse a deployment before an operator waits for a pull. That is
  the point, and it makes a digest mandatory where the create path still accepts
  a locally built `:local` tag. The service resolves a local tag through the
  runtime's image list, so the plan shows the image id as the digest.
* The wizard's current create is still one request; D3b is a separate job and
  is not pretended to exist before it does.

## Alternatives considered

* **Plan inside `POST /sandboxes` as a dry-run flag.** Rejected: it hides a
  second shape in a create endpoint and still cannot name two sandboxes and a
  binding between them.
* **Let the UI build the plan.** Rejected: the console would become the
  authority on digests, order and port clashes, and a different client would
  disagree.
* **A plan that writes reservations.** Rejected for now: a reserved name or
  port that a failed plan leaks is worse than re-checking at create.
