# node_join/gateway — the network gateway package

## Purpose

The files a machine runs when it becomes a **network gateway** instead of a sandbox node
(ADR 0072): one overlay hub for its own nodes, one WireGuard tunnel up to the control plane, and a
sync timer. Nothing here runs a sandbox, so there is no runner and no egress proxy — a gateway
routes the traffic of the nodes behind it.

The three files are embedded into the control API with `include_str!` by `node_join_service` and
served from the same join path as the node package; the role of a join decides which one runs.
Keep them free of `__PLACEHOLDER__` markers unless the service fills them.

## Files

| File | What it does |
|---|---|
| `prepare.sh` | Packages, Docker, forwarding on the host, this gateway's WireGuard key and the `nestbox-admin` account (the join's key step installs into it, and the control plane jumps through a gateway as that account). Prints `NESTBOX_PUBKEY=<key>` and nothing else a caller has to parse. |
| `apply.sh` | Brings up the tunnel to the control plane in the direction the join answer names, writes `/opt/nestbox-gateway/{.env,docker-compose.yml,secrets}` (node token 0600), installs the gateway's egress lock — always `exit_local` — and the 15-second sync timer, starts the overlay hub and waits for its health answer. `--selftest` checks the peer and status format of the sync timer without root or a network. |
| `compose.yml` | One service, `overlay-hub`, in the `gateway` role: one WireGuard interface for this gateway's nodes, the FORWARD and NAT rules of design 3, and the health endpoint. Host network and `NET_ADMIN`, like the appliance's hub. Its image is `${HUB_IMAGE}`, one reference the join answer names (a tag or a digest); the file carries no floating tag of its own (N1). |

## Contracts the control plane must keep

- `GET {control}/api/v1/gateway/peers` with `Authorization: Bearer <node token>` and
  `x-nestbox-node: <node id>` answers the peer list in the hub's `peers.conf` format.
- `POST {control}/api/v1/gateway/status` takes the raw `wg show <if> dump` as `text/plain` and the
  gateway's own overlay public key in `x-nestbox-wg-public-key`.
- The join answer passes `NB_OVERLAY_IP` (this gateway's `.1` in its own `/24`), `NB_HUB_IMAGE` (the
  overlay-hub image, one explicit reference), and optionally `NB_GATEWAY_CIDR`, `NB_GATEWAY_PORT`,
  `NB_GATEWAY_HEALTH_PORT`, `NB_GATEWAY_LAN_CIDRS`, `NB_GATEWAY_LAN_IF`, `NB_GATEWAY_EXIT_IF`.
  Everything else is the node package's `NB_*` set. `NB_HUB_IMAGE` is required: a join that does not
  name the image fails on the machine instead of pulling a moving tag (N1).
- `POST /gateway/status` also accepts `x-nestbox-lan-address`, the gateway's own address in the LAN
  it fronts. `apply.sh` detects it on the LAN interface and reports it, so a LAN-attached node can
  join without an operator typing it (G04).

## Rules

- A gateway's own key and its nodes' keys never leave the machine: only `hub.pub` is pushed.
- The peer list is written beside its target and renamed, so the hub never reads half a file.
- No `socat` listener here: the gateway routes, it does not relay (design 3).
