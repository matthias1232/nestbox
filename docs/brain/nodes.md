# Nodes

A node is a machine that runs sandboxes and models. It is not the control
plane: the control plane coordinates nodes, it is not one of them. A node keeps
its own runner, storage and hardware, joins through a one-time token or an SSH
connection, and is reached over a WireGuard overlay without an open port
(ADR 0047). A single-machine install starts with the local node; a second
machine joins the same data model as a row plus an adapter.

## What a node is, and is not

- It **is** an execution host: its own runner, its own storage, its own hardware.
- It is **not** a tenant. A node belongs to one environment and one site:
  `nodes.environment_id` and `nodes.site_id` were added in migration 0061, and
  every read filters by them. The table has no row-level security policy, so
  that filter is in the store rather than in the database. What runs on a node
  — sandboxes, model installs, hardware profiles, recipes, roots — carries its
  own `environment_id` and its own row-level policy.
- It is **not** a capacity figure. Capacity is a measurement of the node minus
  what its installs reserved. There is no `capacity` column to drift.

## The one number that matters

`GET /nodes` answers each node with a `budget`:

| Field | Meaning |
|---|---|
| `ram_total_bytes`, `vram_total_bytes` | From the latest `hardware_profiles` row for that node |
| `ram_reserved_bytes`, `vram_reserved_bytes` | Sum over the node's model installs |
| `ram_free_bytes`, `vram_free_bytes` | Total minus reserved, clamped at zero |
| `cpu_cores`, `gpu_count` | From the same measurement |
| `installs`, `sandboxes` | How many contributed, how many run here |

`hardware_known: false` means the node has never been measured. The budget is
then zeros and the console says "not measured yet" — a zero that reads as a
measurement would make an empty machine look full and a real one look empty.

## Where the numbers come from

`GET /v1/hardware` on the node's runner returns the host's raw
`/proc/cpuinfo`, `/proc/meminfo`, and `nvidia-smi` output, plus whether the Docker
daemon has an NVIDIA runtime. The control plane parses it (ADR 0018): the
parsers are tested Rust, and a second implementation in Python would be a second
opinion. The probe also marks the node `online` and records `container_gpu`.

A node whose runner does not answer is marked `offline` (unreachable) or
`unknown` (it answered with an error), no profile is written, and the previous
measurement — if any — is returned unchanged. Without one, the answer is
`503 node.runtime_unavailable`: there is nothing honest to report.

`container_gpu: false` makes every GPU model `no_gpu` on that node, whatever the
host's `nvidia-smi` shows. A container with no NVIDIA runtime cannot have the
GPU, and pretending otherwise produces a sandbox that starts and cannot use it.

## Endpoints

| Method | Path | What it does |
|---|---|---|
| GET | `/nodes` | Every node with budget and sandbox count (`{"items": [...]}`) |
| GET | `/nodes/{id}` | One node with its budget |
| GET | `/nodes/{id}/sandboxes` | This environment's sandboxes there |
| PUT | `/nodes/{id}/display` | Rename or describe — admin |
| POST | `/nodes/{id}/probe` | Measure now through the runner — operator |
| GET | `/models/hardware?node=` | The same profile through the model API |
| GET | `/sandboxes?node=` | The sandbox list filtered (404 on an unknown node) |

## Creating and removing nodes

A node is not inserted as a row: a machine joins. `POST /node-join-tokens`
issues a one-time token for one site of the caller's data center; the machine
runs the script from `GET /join/{token}/script` and exchanges the token at
`POST /join/{token}` for its overlay address, its node token and the hub's key
(`services/control-api-rust/src/services/node_join_service.rs`). The other
sources are an SSH login (`POST /nodes/connect`,
`services/node_connect_service.rs`) and a provider driver (`POST /hosts` with a
Hetzner, DigitalOcean, Vultr or Proxmox account, ADR 0050). `POST /nodes/quick`
chains provision, join, probe and an optional model install into one job
(`services/node_ops_service.rs`).

Removal is refused while anything still lives there. `nb_node_is_empty`
(migration 0070) counts sandboxes whose status is not `deleted`, model installs
and non-archived persistent roots; `DELETE /nodes/{id}` answers `409` with that
reason instead of orphaning them. Only a joined node can be deleted — the local
node has no overlay key and no row to remove. A rented machine is deleted by
the reaper only once it is empty (`remove_if_empty` in the same service).
