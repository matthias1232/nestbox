# ADR 0076 — The model list is a directory with origins, and a virtual model may mix them

Status: Accepted
Date: 2026-11-06

## Context

The console's Models page shows the seeded catalogue and nothing else. What an
agent can actually reach comes from three other places: a provider profile that
reports models at `/models`, an install that runs one model on one node, and a
cluster that spreads one name over several members. The catalogue cannot hold
those facts. Its `key` is globally unique (ADR 0019), so a provider id the
catalogue does not know has no row, and a provider that stops offering a model
must not delete a catalogue entry that an operator may still install.

The result today is a page that cannot answer the operator's first question
("which models can an agent use here, and where do they come from"), a `Cloud`
badge that never appears, and a cluster that is defined as "installs of one
model" even though the useful virtual model is "local first, otherwise the
gateway".

## Decision

**One directory, four origins; the scanned provider models live in their own
table; a virtual model may name installs, provider pairs, or both.**

### The directory row

| Field | Meaning |
|---|---|
| `model_id` | What the agent types: the catalogue key, the provider id or the cluster name. |
| `display_name` | What the console prints. |
| `origin` | `external`, `local`, `virtual` or `catalog`. |
| `provider`, `provider_profile_id`, `upstream_model` | The profile and the id at it, for an external row. |
| `nodes` | The nodes that serve a local row. |
| `cluster_id`, `strategy` | The virtual model behind the row. |
| `state`, `usable` | `usable`, `not_serving`, `not_installed` or `upstream_gone`; usable rows sort first. |
| `grants` | Whether the environment holds it, and how many users and sandboxes do. |
| `last_seen_at` | The last scan that reported an external row. |

The same model may appear under two origins, because "the gateway offers it" and
"a node serves it" are different answers. A catalogue-only row is suppressed
when a local or external row already names the same id, so "Not installed" is
never shown next to a usable row of the same model (ME2).

### Scanned models

`provider_models` holds one row per profile and model id, with
`first_seen_at`/`last_seen_at`. A scan **replaces** that profile's rows: an id
the latest answer does not name disappears. The catalogue is never touched.

`provider_profiles.models_scanned_at` and `models_scan_error` say when the
profile was last read and why the last attempt failed; a failure keeps the last
successful list visible. The scan runs on a button and hourly
(`NESTBOX_PROVIDER_SCAN_MINUTES`, `0` turns it off) — ME5.

### A virtual model may mix sources

`model_clusters.model_key` becomes nullable. A cluster with a key is still
"installs of that model"; a cluster without one routes to whatever its members
name. `model_cluster_members` gains an `id`, a `position`, and two exclusive
sources, enforced by a check:

- `install_id` — a local install, which brings its node and its own profile;
- `provider_profile_id` + `upstream_model` — a provider pair, external or local.

The same cluster may hold both, and two external members may name different
models (ME3). `position` is the failover order. It is materialised from the old
`added_at, node name` order here, so an existing cluster keeps the order it had.

Rejected: a `virtual_models` table beside `model_clusters`. The cluster already
owns a provider profile, a name, a strategy and the grants; a second table would
duplicate all four and leave two delete paths.

### Releases carry their decisions

`model_grants.auto_assign` says whether a release also places the model in the
sandboxes of its scope; old rows keep `true` (what they did), a release from the
console sends `false`. `can_configure` says whether the holder may point it at
another profile. `upstream_gone_at` is the scan's verdict that the upstream no
longer offers the model, so the console can mark a release that will fail
without deleting it.

### Assignment stays on the accounting proxy (ME4)

Nothing here introduces an OpenShell provider. A release is a row in
`model_grants`, the sandbox receives the router environment, and the accounting
proxy forwards to the profile — the same path that carries the request and its
accounting row. An OpenShell provider would bypass both the grant check and the
accounting, so it is not an option this schema prepares for.

### The access switch

`environments.model_access` is `open` (today: a sandbox without a grant gets the
gateway key, so every gateway model) or `released` (grants are the boundary) —
ME1. The default stays `open`, because switching would take the model away from
running agents. `GET /environment/model-access/preview` names every sandbox that
would lose models, what it keeps and what it loses, before anyone switches.
`PUT` is registered but answers `not_implemented` until the console's
confirmation flow lands with it.

### A granted cluster is not deleted silently

The old foreign key deleted a grant whenever its provider profile was deleted,
and deleting a cluster deletes its profile. The key is now `ON DELETE RESTRICT`.
The cluster path refuses with `model_grant.in_use` and names the releases; the
ordinary provider path still removes its grants explicitly, which is the
behaviour it had before. That second path is the same silent loss and is
reported for MP: a plain provider profile with releases still loses them
without a word.

## Consequences

- A scan is cheap to add and cannot damage the catalogue. Two profiles may offer
  the same id; the directory shows both with their provider.
- `model_clusters.model_key` is now `Option<String>` in the API; a client that
  always sends it keeps working.
- Existing clusters keep their order and their members; `acceptance-model-cluster.py`
  plants installs and must keep passing unchanged.
- The caller's shelf (`GET /users/me/models`) is the same narrowing rule a
  sandbox applies, so the console cannot promise a model the sandbox would not
  get.
- `upstream_gone_at` is the only stamp a read needs; the directory does not
  compare timestamps in the browser.

## Invalidation conditions

- A provider needs a model id the catalogue must know for licensing or
  placement, not only for display: the id then belongs in `models` too.
- Grant scopes grow beyond environment/user/sandbox: the shelf query in
  `model_directory_service` has to change with them.
- A virtual model needs weight per member and per route beyond `weight` and
  `position`: that is a column on `model_cluster_members`, not a new table.
