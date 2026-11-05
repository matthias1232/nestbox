# Persistence

A sandbox is disposable; its folders are not. This page is about the files that
outlive the container, how they are addressed, and what protects them from two
writers and from a careless delete.

## Roots

A **root** is one directory on one node. Its row carries `environment_id`,
`node_id`, `kind`, `owner_user_id`, `slug`, `host_path` and `archived_at`
(`services/control-api-rust/src/domain/persist.rs`). There are two kinds:
`agent_home` (one agent's home) and `project` (a folder a person mounts into one
or more sandboxes).

The host path is **derived, never supplied**:
`<base>/<owner-user-id>/<kind-prefix>--<slug>`, from
`domain::persist::host_path`. The base is `NESTBOX_PERSISTENT_BASE`, falling
back to `/var/lib/nestbox/persistent`; the runner uses the same default and
refuses a path outside it. The owner segment is the user's id, not the display
name, so a rename does not move a directory that already holds data.

A root belongs to exactly one node. That is why a move carries its roots with
the sandbox instead of leaving them behind (ADR 0049, `move_service.rs`).

## Mounts

A **mount** binds a root into one sandbox at an absolute path
(`services/control-api-rust/src/domain/persist.rs`,
`services/control-api-rust/src/services/persist_service.rs`).

Three rules are enforced before the row is written:

- **Same node.** A sandbox on another node cannot mount the root; the bind
  source is a path on the root's node and means something else elsewhere.
- **One read-write mount per root.** A second request that would write the same
  files is refused and names the sandbox that already holds it. A partial unique
  index in the database, not the earlier check, is what makes the rule hold
  under two simultaneous requests. Read-only mounts are unlimited.
- **A bind mount is fixed at container creation.** Adding or removing one takes
  effect with the next recreate; the mount row records what the next container
  gets (`dismount` only marks the row).

A sandbox's *effective* mounts are the roots mounted there, the roots that could
be mounted, and the filesystem paths its policy grants
(`services/mount_service.rs`, `domain/mounts.rs`). When the policy names no
paths, the runner's own read-only and read-write defaults apply; both lists live
in `mount_service.rs` and mirror `FILESYSTEM_POLICY` in
`services/sandbox-runner/app/openshell_backend.py`.

## Archive, do not delete

Deleting a root's record is not deleting its data. `DELETE
/api/v1/persistent-roots/{id}` archives by default: the row is hidden, the
directory and its data stay. `?purge=true` removes the row and says in the
answer that the directory on the node was not touched — the control plane has
no access to that filesystem (`persist_service::removal`).

## Backups and scheduled snapshots

There are two mechanisms, and they answer different questions.

**A manual backup** is a gzip tar of one root, written by the runner, with its
SHA-256 recorded next to it (`services/control-api-rust/src/services/backup_service.rs`,
`store/postgres/backups.rs`). A restore checks that checksum on the node before
it writes anything. A root that a running sandbox has mounted read-write is not
restored into unless the caller passes `force`; `replace` moves the current
content aside instead of deleting it. A backup outlives its root, so an archived
root can still be restored elsewhere. The router sends `backup_create`,
`backup_restore` and `backup_delete` to the local runner, so a manual backup
today targets a root on the control plane's own node; roots elsewhere are
covered by the scheduled snapshots and by moves.

**A scheduled snapshot** is a restic snapshot into the data center's repository
(`rest:http://<hub>:8500/<environment-id>`), taken by the node that owns the
folder (`services/control-api-rust/src/services/snapshot_service.rs`). The
control plane wakes every minute and snapshots each due folder, by default every
15 minutes (`NESTBOX_SNAPSHOT_MINUTES`, `src/main.rs`). Only folders that are
mounted in a running sandbox on an online joined node are candidates
(`nb_snapshot_candidates`, migration 0075). The same snapshots are what a move
sends and what *Recover* restores from when a node is gone.

Pruning runs on the snapshot server, not on a node:
`POST /api/v1/snapshots/prune` keeps the newest N snapshots
(`services/sandbox-runner/app/snapshots.py`, `restic forget --prune`). The
server is append-only from a node's point of view, so no node may delete from it.

## Where this lives in the code

| Concern | File |
|---|---|
| Root and mount types, path derivation | `services/control-api-rust/src/domain/persist.rs` |
| Effective mounts, policy paths | `services/control-api-rust/src/domain/mounts.rs`, `services/mount_service.rs` |
| Roots, mounts, archive and purge | `services/control-api-rust/src/services/persist_service.rs` |
| Manual backup and restore | `services/control-api-rust/src/services/backup_service.rs` |
| Scheduled snapshots and pruning | `services/control-api-rust/src/services/snapshot_service.rs` |
| Move with its folders | `services/control-api-rust/src/services/move_service.rs` |
| Runner side of snapshots and backups | `services/sandbox-runner/app/snapshots.py`, `app/main.py` |
| Console | `services/web-console-solid/src/features/persistent/`, `features/sandboxes/MountsTab.jsx` |
