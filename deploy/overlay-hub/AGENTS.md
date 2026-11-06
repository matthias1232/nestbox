# deploy/overlay-hub — the WireGuard hub of an overlay

## Purpose

One small container on the host network that owns one WireGuard interface, applies the peer list
it is given, keeps nodes of different tenants apart, and forwards only what the design allows
(ADR 0047, ADR 0072). The same image runs in two roles: the appliance's hub, which every joined
node dials and which hands the appliance's shared services to the overlay; and a network gateway's
own hub, which routes its nodes' traffic up to the control plane and relays nothing.

## Files

| File | What it does |
|---|---|
| `Dockerfile` | Debian slim with `wireguard-tools`, `iproute2`, `iptables`, `socat` and `mawk`. Debian because the host's Docker uses the nftables iptables front end. |
| `entrypoint.sh` | Makes the key, brings the interface up, installs the INPUT/FORWARD/NAT rules of the role, starts the socat relays (hub only) and the optional health listener, and applies `peers.conf` within three seconds. In the gateway role the one decision chain is jumped for the LAN interface as well: a LAN-attached node's packets go to the control plane or the internet without ever touching the overlay interface (G04). |

## Environment

| Variable | Default | Meaning |
|---|---|---|
| `NESTBOX_OVERLAY_ROLE` | `hub` | `hub` (appliance) or `gateway` (a network gateway's own overlay). |
| `NESTBOX_WG_DIR` | `/overlay` | Where `hub.key`, `hub.pub`, the peer list and the status dump live. |
| `NESTBOX_WG_IF` | `nb-hub` | The WireGuard interface the container owns. |
| `NESTBOX_OVERLAY_HUB_IP` | `10.77.0.1` | This interface's address. On a gateway it is the gateway's `.1`. |
| `NESTBOX_OVERLAY_PORT` | `51821` | UDP port the nodes dial. |
| `NESTBOX_WG_CIDR` | `16` | Prefix length, or a full CIDR. The hub uses 16, a gateway 24. |
| `NESTBOX_WG_PEERS`, `NESTBOX_WG_STATUS` | `$NESTBOX_WG_DIR/peers.conf`, `.../status.tsv` | The peer source and the dump target. |
| `NESTBOX_WG_UPLINK` | `nb0` | The interface a gateway's traffic leaves by towards the control plane. |
| `NESTBOX_WG_SERVICES_IP` | `10.77.0.1` | Where a gateway's nodes reach the control plane's shared services. |
| `NESTBOX_WG_ALLOW_PORTS` | `8000,5000,8500,18087,18088,18089,18099` | The only TCP ports a node may open there. |
| `NESTBOX_WG_LAN_CIDRS`, `NESTBOX_WG_LAN_IF` | empty | The LANs a gateway fronts, and their interface. No LAN rules without both. On the hub role the same pair is the appliance's own LAN, whose nodes reach `10.77.0.1` through the LAN interface; the allow-list INPUT rule then accepts that source too. |
| `NESTBOX_WG_EXIT_IF` | empty | A gateway's exit interface; empty reads the default route. |
| `NESTBOX_WG_HEALTH_PORT` | empty | A one-line HTTP health answer on `<HUB_IP>:<port>`; off unless set. |
| `NESTBOX_API_UID` | `10001` | Owner of the peer list, so the control plane can write it. A gateway passes 0. |

With none of these set, the appliance starts exactly as it always has: the same commands, the same
order, the same rules.
