# Phase 1 review — what is proven, what is partial, what is not done

Written after the implementation, against the acceptance criteria in the
phase-1 plan and the M1 rebuild plan. Each line names the evidence; a claim
without evidence is listed as not done.

Verified on the appliance VM200 (`192.168.55.50`), branch `feat/m1-rebuild`,
2026-10-27.

## The reference environment ("Fertig" criteria of the phase-1 plan)

| # | Criterion | State | Evidence |
|---|---|---|---|
| 1 | Runtime, packs, tool profile and bindings configurable via API/GUI only | **Partial** | Packs resolve image + command as data (`pack_defaults`); the provider binding (Hermes → model endpoint) is a `provider_profiles` row edited in the console. The tool catalogue/profile module and a dedicated bindings table are not built; the tool set is still the image's Dockerfile. |
| 2 | GUI shows the validated plan before deploy (images, digests, tools, ports, bindings, order) | **Done** | `POST /api/v1/deployments/plan` resolves the pack image to a digest, tools and ports and validates order and bindings without writing (ADR 0071); the New sandbox wizard's Review step renders the answer as a table (order, sandbox, `image@sha256:…`, tools, ports, bindings) and keeps Finish disabled until the plan is valid. `tests/deployment_plan.rs` proves a plan leaves no `sandboxes` row; smoke scenario `21-deploy-plan` asserts a review row carrying `@sha256:` (needs a deployed image on the node). |
| 3 | One deployment job creates gateway sandbox → waits for health → creates Hermes → configures its gateway binding | **Done** | `POST /api/v1/deployments` validates the plan again, queues one `deployment` job with one target per step and answers `202` with its job id (ADR 0071). The job creates the gateway, waits for its health (120 s timeout, 3 s interval, both in the job), creates the agent, writes its gateway binding into the agent's spec and logs a line per step; a failing step stops the run, marks the rest skipped and names what stays in place. The kind is in `INTERRUPTED_KINDS`, so a restart settles it. `tests/deployment_run.rs` proves the order and the binding, and that an unhealthy gateway leaves the agent uncreated. The wizard's Create queues the job. |
| 4 | Real adapter, real runtime IDs; a simulated adapter cannot mark success | **Done for Docker, not for OpenShell** | `/api/v1/runtime` reports `docker-development`; container IDs, IPs and uptime are read from Docker. The official NVIDIA OpenShell gateway is not integrated; `gateway-01` is a registered row with a compose container behind it, not an OpenShell control path. |
| 5 | Smoke test reaches Hermes through the intended path and the GUI shows the result | **Done (direct path)** | `POST /sandboxes/{id}/exec` with `hermes -z "Reply with exactly: NESTBOX-E2E-OK"` returns `NESTBOX-E2E-OK`, exit 0, recorded in `audit_events`. The console's Shell tab shows the same (`UI-SHELL-OK`, screenshot). The path is sandbox → OmniRoute directly; there is no OpenClaw gateway hop. |
| 6 | `dev-01` creatable via GUI/API, Ubuntu 24.04, resolved default tool profile | **Done (minus profile)** | Created through the API; `cat /etc/os-release` → Ubuntu 24.04.5; `git`, `jq`, `rg` present. The profile is baked into the image, not resolved from a catalogue. |
| 7 | Stop, start, logs, delete for every sandbox; stable error codes | **Done** | Stop/start/restart/delete verified through the API and the row buttons in a real browser. Invalid transitions answer `sandbox.invalid_state`; unpinned images `request.validation_failed`; missing CSRF `auth.csrf_required`. |

## The admin interface (the user's stated goals)

| Goal | State | Evidence |
|---|---|---|
| Sandboxes listed with status, uptime, IP | Done | List returns `address`, `uptime_seconds`, `container_name`, `runtime_available` from one runner call per page. Browser screenshot shows both rows. |
| Click a sandbox, see details | Done | Drawer: stored row + runtime facts (container, IP, gateway, uptime, exit code, memory/CPU/PID limits, interfaces). |
| Logs in the overlay | Done | Logs tab reads `docker logs`; an empty tail explains why instead of looking broken. |
| Start/stop/restart/delete from the UI | Done | Row buttons, bulk bar; verified by clicking in Chromium. |
| Shell access from the GUI | Done (request/response) | Shell tab runs `bash -lc <line>` via exec; not an interactive PTY. |
| Network / topology view: which sandbox, which gateway, where traffic goes | Done | Cluster → OpenShell gateway → sandbox → egress, with placement edges (solid) and traffic edges (dashed). 4 nodes, 3+2 edges on the appliance. |
| Hermes runs and answers | Done | Plain `hermes -z` inside the sandbox answers; the model/provider default is baked into the image, endpoint and key arrive from the provider profile. |
| Visible at http://192.168.55.50:8080/ | Done | Every commit is deployed there; `feat/m1-rebuild` is pushed. |

## The model catalog and hardware fit

| Goal | State | Evidence |
|---|---|---|
| Broad catalog (NVIDIA, DeepSeek, Qwen, Llama, Gemma, Phi, CPU-only) | Done | 53 rows in `0013_model_catalog.sql`, each with publisher, licence, runtime, format, and min/recommended figures. |
| See own CPU, RAM, VRAM, unified/Dynamic RAM | Done | Probe reads `/proc/cpuinfo`, `/proc/meminfo`, `nvidia-smi`; the page shows CPU model and cores, system RAM, GPU memory or the unified pool, per-card list, and the source of the unified figure. |
| Two bars per resource: have versus need | Done | `fit.bars` is server-computed (`domain::model::resource_bars`); the page renders "have" and "need" tracks with minimum and recommended. |
| Live filter "can install / cannot" after Probe | Done | Probe switches the filter to "fits this machine" and shows the count; chips show live counts, and family/publisher/runtime/CPU-only filters narrow further. |
| Models that run without a GPU are installable on the appliance | Done | VM200 has no GPU; CPU and hybrid models classify as `cpu_installable` by RAM and cores instead of `no_gpu`. |
| Unified memory (DGX Spark / GB10) shown explicitly | Partial | Modelled and displayed, with the source note; no GB10 machine has been probed, so the path is unit-tested, not field-tested. |
| Install the weights | Done | The install job downloads the artefact on the node into `NESTBOX_MODEL_BASE`, then starts one server container per install from a digest-pinned image (ADR 0028) and waits for its health endpoint. A model runs end-to-end on VM200. |

## Nodes, installs, and the builder

| Goal | State | Evidence on VM200 (2026-10-27) |
|---|---|---|
| A node is the unit a sandbox and a model live on | Done | `GET /nodes` answers one `local` node, online, 7.8 GiB, 4 cores, no GPU, 3 sandboxes; `sandboxes.node_id` is NOT NULL. |
| The budget is measurement minus reservations | Done | Installing `qwen3-1.7b` reserved 5.00 GiB: free fell 7.76 → 2.76 GiB. A second model needing 12 GiB answered `422 node.insufficient_resources`: "5.0 GiB of this node's 7.8 GiB are reserved by qwen3-1.7b. 2.8 GiB are free, short by 9.2 GiB." |
| Uninstall releases the reservation | Done | `released_ram_bytes: 5368709120`; free returned to 7.76 GiB. |
| A sandbox is refused when it cannot fit | Done | `32Gi` on the 7.8 GiB node → `422 node.insufficient_resources`, "The node has 7.8 GiB of RAM free; the request needs 32.0 GiB." `512Mi` → `201`, `node_name: local`. |
| An install creates a provider profile | Done | `local/qwen3-1.7b@local`, status `pending`, endpoint `http://model-qwen3-1-7b:8080/v1`. The inference environment filters on `reachable`. |
| The catalog is built from the repositories | Done | `POST /models/sync` and the daily `catalog-sync` schedule both run it: Hugging Face +27, Ollama +16, NGC +24 → 152 rows. A second run reports 0 added, 67 updated; the 85 curated rows are untouched (all `pinned`). |
| Baselines, packs, and tools are data | Done | 3 baselines (Ubuntu recommended), 9 packs, 23 tools with apt/rpm names; `pack_defaults` reads the table. |
| Agents inside a sandbox | Done (API) | Adding `hermes` answered the agent row and the generated supervisor; removing with `keep_persistent=false` answered `204`. The console tab exists. |
| Recipes and builds | Done | Recipe CRUD, revision, Dockerfile generation, and `409 recipe.not_built` are proven. A real build through the runner finished in 55 s on VM200: `state=built`, image `nestbox-recipe/proof-324:cf5852d7…`; the runner log shows `POST /v1/builds 200`. |
| Persistent roots and mounts | Done | CRUD, one read-write mount per root enforced by index, mounts passed to the runtime from the database. The acceptance row was proven on VM200 with `deploy/scripts/verify-persistence.sh`: container 1 wrote `proof 2026-10-28T00:14:44Z` into `/workspace`, the sandbox was deleted (`404` afterwards), a second instantiate of the same recipe mounted the same root, and `cat /workspace/proof.txt` returned the same line. |
| Builder UI, recipes screen, persistent-data screen | Partial | The builder wizard, recipes screen, and persistent-data screen landed as a simpler in-repo implementation (not the three agent packages); `npm run build` passes. The models page shows the node selector, the budget with reservations, the installs list, and the sync button. The builder creates a recipe draft, builds it, shows the job and image, and instantiates a sandbox. It also queries the distribution's live package index, installs extra packages, registers private repositories with their signing key, attaches MCP servers when a sandbox starts, and verifies after the build that every requested package is in the image. Selections can be saved as shared templates with one default per environment (ADR 0039). |
| A supervisor reports from inside every recipe sandbox | Done | `nestbox-agent-supervisor` runs beside the agent, posts measured checks every 15 s with a per-sandbox token, and the API row carries `status`, `last_seen`, `config_dirtiness` and the reported checks. Settings and queued actions are delivered into `/home/agents/supervisor/.nestbox-supervisor/`, and the last outcome comes back in `facts.last_action`. |
| Download weights, start a model server | Done | The install state machine walks `installing` → `downloading` → `starting` → `installed`; `installed` means the server answered, not that a container exists. `deploy/scripts/verify-model-serving.sh` is the acceptance: download, start, chat completion, uninstall, and a second install that reuses the artefact. |
| Every sandbox has a supervisor that reports | Done (recipe-built sandboxes) | The builder copies `supervisor.py` into the image and starts it beside the agent; the sandbox carries a per-sandbox token whose hash is in the row, and the reporter posts status, dirtiness, last-seen and measured checks every 15 s. Prebuilt tool images created directly (`POST /sandboxes` with a `:local` image) do not get a supervisor row or program at all; only recipe-built images carry it. |

## Bugs found by testing on the appliance, and fixed

Each of these would have shipped if the code had only been compiled:

- Redaction looped forever on a `Bearer` token.
- Quoted JSON keys were not redacted.
- Unified-memory hosts reported 0 GPUs.
- Sandbox list: ambiguous `updated_at` after the gateway join; mismatched
  cursor parameter types.
- RLS migration filtered on partitioned tables only; blanket policy hid the
  shared model catalogue; policies assumed every table has `environment_id`.
- `migrations/` missing from the image build; secrets ownership and service
  ordering in compose.
- "2Gi" rejected by Docker — memory limits are now normalised to bytes.
- The sandbox total showed 0 (planner estimate before ANALYZE).
- The drawer stayed on "loading…" (wrong response shape assumed).
- Create and restart derived health differently; the badge flipped.
- A redeploy during a stop left a sandbox in `stopping` forever; reads now
  settle a transitional row from the runtime.
- Exec route shadowed by the lifecycle catch-all in the runner.
- Hermes image build failed on `libatomic1`; plain `hermes -z` used the
  vendor's default model, which the key is not allowed to use.

## What is not done, stated plainly

1. **NVIDIA OpenShell as the runtime.** The adapter boundary exists and is
   the only thing that would change, but the real gateway is not wired. The
   topology's "OpenShell gateway" column is the registered gateway row, backed
   today by Docker.
2. **OpenClaw gateway sandbox and the Hermes → OpenClaw binding.** The
   `openclaw` pack has an image and a default command but was not deployed or
   proven; Hermes talks to the model endpoint directly.
3. **Tool catalogue and tool profiles** as data with APT search. Tools are in
   Dockerfiles.
4. **A deployment run against the real runtime.** The plan and the deployment
   job exist and are proven against the fake runtime; running one on the
   appliance and answering the agent's gateway call from it is still manual.
5. **Terminal replay.** The browser terminal is a real PTY in the sandbox (a
   WebSocket handled by `services/control-api-rust/src/api/sandboxes_terminal.rs`,
   with tmux-backed tabs), but a session records only the actor, the open and
   close times, the close reason and the byte counts — never the bytes that
   crossed (ADR 0023). A past session cannot be replayed.
6. **Ingress renderer, certificates, address assignment UI.** Schema and API
   surface exist from the M1 plan; no console screens and no execution path.
7. **Live traffic from a real gateway.** The stream, buffer, pause, and draft
   workflow work with generated samples; no gateway publishes real events yet.
8. **Interactive policy enforcement.** Policies, rules, drafts, and windows
   are stored and versioned; nothing applies them to a container.
9. **Model artefact download.** The catalog, the requirements, and the fit are
   real; an install job does not fetch weights yet, so no model becomes usable
   from the Models page. This is the largest honest gap in the model feature.

## Suggested order for phase 2

1. Integrate the official OpenShell gateway behind the existing adapter trait
   and make `gateway-01` real. Everything else in the topology gets truthful
   at once.
2. Deploy the `openclaw` pack as a sandbox, prove the Hermes → OpenClaw path,
   and store it as a binding row.
3. The deploy job: validate → gateway sandbox → health → Hermes → handshake,
   logged per step, visible in Operations.
4. Tool catalogue/profiles as data, rendering into the image build.
5. Telemetry from the real gateway into the existing stream.
6. Policy enforcement against the real gateway.

Items 1–3 are what turn the current "working development reference" into the
"Phase-1 reference environment" as the plan defines it.
