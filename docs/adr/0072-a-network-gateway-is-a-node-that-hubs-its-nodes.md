# ADR 0072 — A network gateway is a node that hubs its nodes

Status: Accepted
Date: 2026-11-06

## Context

"Gateway" already means four unrelated things here: the NVIDIA OpenShell gateway
that runs sandboxes, the control plane's legacy `gateways` table, the egress
proxy, and the overlay hub. That is one word too many for a product whose
operators now want more than one place where nodes come together.

Until today there is exactly one overlay hub, and it is the control plane:
`10.77.0.1:51821`, fixed in `deploy/overlay-hub/entrypoint.sh`. Every joined
node dials it, `node_join_service` hands out an address in its site's `/24`, and
`apply.sh` starts `wg-quick up nb0` on that address. A node behind NAT can be
dialled by the hub (`public_endpoint`), but the direction is a side effect of
the install path rather than a field. There is no second hub, no LAN-only node,
and no node Access tab.

The requirement is the opposite: several sites, a node connected through the
gateway of its choosing, either side may dial, and a gateway may run without
sandboxes of its own.

## Decision

**A network gateway is a node with the `gateway` role plus one
`network_gateways` row; a node names the gateway it belongs to. Nothing is
renamed in the database: the old `gateways` table stays what it is, and the
console calls that page "OpenShell gateway".**

In code and in the console's Setup group the new thing is a **network gateway**
(`network_gateways`, `network_gateway_service`, menu id `gateways`). The Cluster
health page says "OpenShell gateway" wherever it means the old object.

### The shape

```text
Control plane (always a network gateway, row "hub", 10.77.0.1)
 ├─ node (attach=wireguard, gateway=hub)                       today's join, unchanged
 ├─ node (attach=lan, gateway=hub)                             same LAN as the appliance
 └─ gateway node "berlin" (role=gateway, own /24)              joined to the hub by WireGuard
     ├─ node (attach=wireguard, direction=node_dials)          NAT at Hetzner, dials the gateway
     ├─ node (attach=wireguard, direction=gateway_dials)       gateway dials its open UDP port
     └─ node (attach=lan)                                      no tunnel, in the gateway's LAN
```

`nodes.role` is `sandbox | model | gateway | all`. The local node is `all`;
existing joined nodes become `sandbox`; a node with no runner is `gateway`.
`nb_node_usable(node_id, purpose)` answers whether the purpose (`sandbox` or
`model`) may run on it: `all` allows both, `sandbox` and `model` allow their own,
`gateway` allows neither. The two-argument uuid form from ADR 0044 keeps its
meaning (may this data center use this node); the new form is an overload with
`(uuid, text)`.

`network_gateways` carries:

| Column | Meaning |
|---|---|
| `id` | The row. |
| `environment_id` | The data center. Row-level security as on every tenant table. |
| `site_id` | Where the gateway stands; `NULL` for the hub, which is not tied to a site. |
| `node_id` | The node that runs it; `NULL` for the hub. |
| `name` | Unique inside the data center. |
| `overlay_cidr` | One `/24` per gateway, allocated from `overlay_site_seq`. |
| `overlay_ip` | The gateway's address inside that network, `.1`. |
| `wg_public_key` | The gateway's public key; the private key never leaves it. |
| `wg_listen_port` | UDP port, default `51821`. |
| `public_endpoint` | `host` other nodes dial; empty when only reachable inward. |
| `lan_cidrs` | `text[]`, the LANs behind the gateway. |
| `status`, `last_seen_at`, `created_at` | Health and age. |

On `nodes`:

| Column | Meaning |
|---|---|
| `network_gateway_id` | The gateway this node belongs to; `NULL` means the hub. |
| `attach` | `wireguard` or `lan`, default `wireguard`. |
| `dial_direction` | `node_dials` or `gateway_dials`. |
| `ssh_path` | `via_gateway` or `direct`. |
| `lan_address` | The node's address on the gateway's LAN, `inet`, when it has one. |
| `ssh_key_ref` | A vault locator for the node's ed25519 key (ADR 0037), never the key. |

Direction is a field, not a side effect of how the node was installed. Script,
cloud-init, a rented machine and connect-by-IP all render the same fields:
`node_dials` writes `Endpoint` and `PersistentKeepalive` on the node;
`gateway_dials` writes them on the gateway and opens the node's UDP port.

### The migration and the hub row

Migration `0092_network_gateways` creates the table and inserts **one `hub` row
for every data center that has nodes**, from the control plane's `OverlayConfig`
defaults: `10.77.0.0/24`, `10.77.0.1`, port `51821`, no public endpoint known at
migration time, empty LAN list. `0093_node_attachment` adds the node columns,
backfills `dial_direction` from `public_endpoint` being set, and makes the local
node `all` while every existing joined node stays `sandbox`. No existing node
gains a non-`NULL` `network_gateway_id`, so every existing node keeps the hub
it already talks to.

The migration only covered data centers that had nodes. Every path that creates
a data center now writes the same hub row in the same transaction
(`store::postgres::network_gateways::ensure_hub`, from
`NewNetworkGateway::hub`), so a new data center can accept a node at once
instead of failing on a hub that is not there.

### Traffic

Routing, not relaying. Every existing address keeps working and no `socat`
chain is introduced.

* **Addresses.** One `/24` per network gateway from `overlay_site_seq`; the
  gateway is `.1`. Nodes of a gateway get the next free host address. A host is
  free only if no node row, no live client profile and no running move holds it:
  a profile takes an address that `nodes` does not know yet, and a node that is
  moving holds its target address before its row switches. Nodes on the hub keep
  their per-site `/24`.
* **Hub to gateway.** One peer per gateway with
  `AllowedIPs = <gateway /24>, <each LAN node's /32>`. The control API reaches a
  runner at `http://<overlay_ip>:9000` as today; the hub's route already covers
  `10.77.0.0/16`. `Overlay→overlay DROP` stays, so two gateways never see each
  other.
* **Gateway to node.** The gateway pulls its peers with its node token
  (`GET /api/v1/gateway/peers`, every 15 s, the hub's `peers.conf` format) and
  pushes `status.tsv` back (`POST /api/v1/gateway/status`).
  `deploy/overlay-hub/entrypoint.sh` is parameterised (`WG_IF`, `HUB_IP`,
  `WG_PORT`, `CIDR`, peer source) and reused. Its FORWARD rules allow: hub to
  its nodes, its nodes to `10.77.0.1` on the hub's allow-list ports (8000, 5000,
  8500, 18087, 18088, 18089, 18099), its strict nodes to the internet by NAT.
  Nothing else; node to node stays dropped.
* **Node to shared services.** A node keeps `control_url http://10.77.0.1:8000`.
  Its `AllowedIPs` is `<gateway ip>/32, 10.77.0.1/32`, or `0.0.0.0/0` when
  `egress_lock=strict`. The gateway forwards; the existing kill switch applies
  unchanged.
* **LAN attach.** No WireGuard on the node. `apply.sh` adds
  `ip route 10.77.0.1/32 via <gateway LAN ip>`, binds the runner and the port
  range to `lan_address`, and allows port 9000 only from the gateway's LAN
  address. `runner_url = http://<lan_address>:9000`. When the gateway is the
  hub, the packet arrives on the appliance's LAN interface for the local
  `10.77.0.1`, so the existing services answer and the hub's INPUT rules gain
  that source. Otherwise the gateway masquerades towards the LAN and through its
  tunnel upwards. The runner speaks plain HTTP with a bearer token on that LAN
  segment; the operator calls that LAN trusted, and the wizard says so in one
  sentence. TLS is a later ADR.
* **SSH.** Every node gets an ed25519 key at join: private half in the vault
  (`db://node-ssh-<id>`), public half in `authorized_keys` of a `nestbox-admin`
  user created by `prepare.sh`. It is the install and emergency path and what
  the Access tab's admin line uses. Data does not move over SSH: snapshots and
  images keep going through restic and the registry over the overlay, because
  those are incremental, encrypted and proven (ADR 0049).
* **Access.** `GET /nodes/{id}/access` answers up to three ways, each with
  literal commands: `via_gateway`
  (`ssh -J nestbox-admin@<gateway endpoint> nestbox-admin@<overlay ip>`, or a
  port mapped on the gateway from `gateway_port_maps`), `overlay` (the address
  plus a personal WireGuard client profile) and `lan` (address and ports, when
  the node has one). Sandbox forwards bind to the node's overlay or LAN address;
  the sandbox Access tab shows the same ways. Provisioning a gateway port is
  `POST /nodes/{id}/access` with `{"map":"ssh"}` or
  `{"map":"forward","forward":"<id>"}`: it is a write, so it is a `POST` and
  carries the session's CSRF token. It began as `?map=` on the read, which let a
  `GET` open a public port (N4).
* **Client profiles.** `client_peers(id, environment_id, network_gateway_id,
  user_id, name, wg_public_key, overlay_ip, expires_at, revoked_at)`. The
  private key exists once in the download answer (pattern of ADR 0024) and is
  never stored. The gateway opens FORWARD from that client only to the nodes the
  user may administer. Default expiry is 30 days. The hub's profiles reach its
  interface through `<overlay dir>/clients.conf`, which the control plane
  writes; that file belongs to the installation, while a hub row exists per data
  center, so it is rendered from every data center in one pass. Writing only the
  caller's data center erased the others' profiles. For the same reason a hub
  profile's address is allocated against every data center's rows, not only its
  own: the hub's `/24` is one network, so one address must not be handed out
  twice.
* **Moving a node to another gateway** is a job: new key material for the
  tunnel, the node's sync timer applies it, the control API waits for the
  handshake, then removes the old peer. A handshake that does not arrive within
  two minutes rolls back. Running sandboxes keep running; their overlay address
  changes, so forwards are re-applied.

### Rejected

* **A new top-level object for gateways without a node.** The package, the
  token, the sync timer and the lifecycle are the node's already; a second
  object would duplicate all four.
* **A full mesh.** Breaks tenant separation.
* **rsync over SSH for data.** No dedupe, and it needs node-to-node reach.
* **One shared overlay across customers.** CIDR collisions; the CIDR belongs to
  the gateway.

## Consequences

* The old `gateways` table and its page keep their meaning and name; the new
  object is unambiguous in code, API and menu.
* Existing nodes keep their addresses, peers and behaviour after the migration;
  the hub row is the one they already talk to.
* An installation with no node still gets no hub row, so the console's empty
  state is honest rather than showing a gateway that does not exist.
* `nb_node_usable(uuid, text)` becomes the one placement gate for roles;
  `sandbox_service`, `move_service` and `model_service` read it rather than
  re-implementing the role table.
* A node's `network_gateway_id` is `NULL` for the hub exactly like "no choice
  made". That is deliberate: the hub is the default, and a new column default
  cannot become stale when a gateway is deleted.

## Invalidation

Revisit when a tenant needs node-to-node bandwidth the hub path cannot carry,
or when OpenShell passes `CONNECT` through to a configured proxy.
