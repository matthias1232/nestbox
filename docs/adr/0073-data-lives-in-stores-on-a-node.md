# ADR 0073 — Data lives in stores on a node, and moving it is a job

Status: Accepted
Date: 2026-11-06

## Context

Today one base directory per installation (`NESTBOX_PERSISTENT_BASE`) is
hard-checked three times in the runner (`main.py:184`, `snapshots.py:37`,
`backups.py:41`), and `persistent_roots.host_path` points under it. A node with
a second disk cannot use it, a root cannot leave its node without a snapshot and
restore, and the console has no answer to "how much room is left".

Adding a bind mount per store to the runner's compose file would work once and
then recreate the runner on every new store, cutting every terminal and build.
Docker named volumes would remove the operator's choice of path and disk.

## Decision

**A node has one or more `data_stores`; every persistent root names the store it
lives in; a move between stores is one job kind, `root_move`.**

### The shape

`data_stores`:

| Column | Meaning |
|---|---|
| `id` | The row. |
| `environment_id` | The data center. Row-level security as on every tenant table. |
| `node_id` | The node whose filesystem holds it. |
| `name` | Unique per node (`default`, `scratch`, `nvme0`). |
| `kind` | `local` today; a closed set so a new kind is a migration. |
| `path` | An absolute host path. |
| `is_default` | At most one per node, enforced by a partial unique index. |
| `capacity_bytes`, `free_bytes`, `measured_at` | What the last probe saw. |
| `state` | `ready`, `unreachable`, `draining`. |
| `created_at` | The row's age. |

Unique `(node_id, name)` and `(node_id, path)`.

Migration `0095_data_stores` creates one `default` store per node with today's
base, `/var/lib/nestbox/persistent`, and backfills
`persistent_roots.data_store_id` from it. A node that joins after that migration
gets the same row in the transaction that creates it (`NewDataStore::default_for`
with the runner's `NESTBOX_PERSISTENT_BASE`), so no node exists without a store.
`host_path` stays as the resolved
path: it is `<store.path>/<owner>/<kind>--<slug>`. The column is kept nullable
for a node that joins between the store backfill and the root create, but every
root written from now on names a store.

`root_moves`:

| Column | Meaning |
|---|---|
| `id` | The row, and the id of the job that runs it. |
| `environment_id` | The data center, for row-level security. |
| `root_id` | The `persistent_roots` row being moved. |
| `from_store`, `to_store` | Different stores, enforced by a check. |
| `state` | `pending`, `running`, `succeeded`, `failed`, `cancelled`. |
| `step` | A short machine word for the phase (`copy`, `verify`, `switch`, …). |
| `bytes_total`, `bytes_done` | Progress, written every five seconds. |
| `started_by` | The person who asked. |
| `error` | The sentence a failed move leaves. |
| `created_at`, `started_at`, `finished_at` | Timing. |

### No compose change per store

A new store must not recreate the runner, because that cuts every terminal and
build. The runner already has the Docker socket, so filesystem work on a store
runs in a short-lived helper container with the store's path bind-mounted
(`mkdir`, `du`, `df`, copy, checksum, restic). The runner receives the allowed
store paths in each request from the control API and refuses a path outside
them, keeping the existing traversal checks.

A path must be absolute, outside `/`, `/etc`, `/proc`, `/sys`, `/var/run` and
`/var/lib/docker`, and must exist on the host. The runner never creates a
top-level mount point; the operator mounts the disk.

### Moving data

`root_move` is one job kind with one `root_moves` row whose id is the job id.
The steps:

1. Same node: stop attached sandboxes, or refuse when the caller did not agree
   to stop them. Refusing is a valid answer: a shared root moves only with all
   its sandboxes stopped.
2. Copy with `rsync -aHAX` in a helper container.
3. Verify a checksum manifest.
4. Switch `data_store_id` and `host_path` in one transaction.
5. Recreate attached sandboxes with the new path, and keep the old folder as
   `.replaced-<time>` until it is pruned.

Other node: restic snapshot, stop, delta, restore on the target store, then the
same switch; the lease moves with it.

A failure before the switch restarts on the source; after the switch the switch
is undone. Interrupted jobs settle as failed at start through `job_service`,
like every other kind.

Sandbox moves (`move_service`) gain `target_store` per root, defaulting to the
target node's default store, and report checksum, throughput, ETA and downtime
in their `log`. Deleting a node with data drains and moves unmounted roots, or
names them. Deleting a store that still has roots is refused.

### Rejected

* **A bind mount per store in compose.** It restarts the runner on every store
  change, which cuts terminals and builds.
* **Docker named volumes.** No control over the path, no choice of disk, and the
  operator cannot inspect the data without Docker.

## Consequences

* A node can use every disk it has, and the console can show each store's free
  space instead of one number for the machine.
* The runner's single-base check becomes "under a path the request names and the
  API vouched for". The existing traversal checks and the forbidden prefixes
  stay, so the request cannot become arbitrary host access.
* A move is visible in the dock and in `GET /jobs`, and a restart settles it as
  failed instead of leaving it running forever.
* The default store keeps today's path, so an upgrade changes no existing
  `host_path` and no data moves on migration.

## Invalidation

Revisit when a store must be shared by several nodes (a network filesystem) or
when the runner gets a stable host mount that makes a compose change harmless.
