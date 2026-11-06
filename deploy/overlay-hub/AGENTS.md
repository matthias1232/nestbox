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
| `entrypoint.sh` | Makes the key, brings the interface up, installs the INPUT/FORWARD/NAT rules of the role, starts the socat relays (hub only) and the optional health listener, and applies `peers.conf` within three seconds. Every iptables call waits up to 5 s on `/run/xtables.lock`, which it shares with the host under host networking. In the gateway role one ordered chain, `NB-GW-FWD`, holds every forwarding decision (the table below); it is jumped for the overlay interface and, when a LAN is named, for the LAN interface too, because a LAN-attached node's packets never touch the overlay interface (G04). |
| `tests/forwarding.sh` | The gateway's packet path as a test: seven network namespaces, a real WireGuard interface and three peers, 21 allowed and refused flows, printed with the rules in order. Needs root; never touches the host's interfaces. |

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

## Forwarding in the gateway role

`NB-GW-FWD` is rebuilt on every start and jumped from FORWARD for every packet that touches the
overlay interface, and for the LAN interface when one is named. The order is the decision, so this
table is the whole policy (ADR 0072, section 3; review R2). Refused flows are rows too: what no
rule accepts ends at rule 8 or 9.

| # | Source | Destination | Port | Why |
|---|---|---|---|---|
| 0 | a person's profile | the destinations of its `# NB-CLIENT` line | any | `NB-GW-CLIENT` ends in a DROP per source, so a profile reaches nothing else, and no node |
| 0b | a node behind this gateway | anywhere a rule below admitted | any | answers only: the control plane's connection to a runner arrives through the uplink, and its SYN-ACK has to leave again (review R2). A node-to-node flow never reaches this state because rule 1 drops its first packet, and a profile never reaches it because rule 0 stops it. |
| 1 | a node | another node | any | dropped: two workloads of one gateway stay apart, as on the hub |
| 2 | a node | `10.77.0.1` | TCP 8000, 5000, 8500, 18087, 18088, 18089, 18099 | the control API, the registry, the snapshot server and the shared services; nothing else at that address |
| 3 | a LAN-attached node | `10.77.0.1` | the same list | a LAN node reaches the shared services through the gateway; this is the only LAN-to-overlay path |
| 4 | a node | the exit interface (the default route) | any except `10.77.0.0/16` | a strict node's internet exit, masqueraded |
| 4b | a node | the uplink | any except `10.77.0.0/16` | the second exit, for when the gateway itself runs strict |
| 5 | the uplink (the hub, the control plane) | a node | any | reaching a runner at `http://<overlay_ip>:9000`; the only source that may open a connection to every node |
| 6 | a mapped port (DNAT) | a node | the map's target port | the forward hop of an `# NB-MAP` line |
| 6b | a mapped port (DNAT) | a LAN node | the map's target port | the same, when the map targets a LAN node |
| 7 | any admitted flow | a node | any | the answers, ESTABLISHED and RELATED only |
| 7b | the uplink | a LAN node | any | the answer to a LAN node's request for a shared service |
| 8 | a node | anything no rule above accepted | any | DROP: this is why a tunnel node reaches no LAN host, and no LAN node's runner |
| 9 | anything | a node | any | DROP: this is why a LAN host opens no connection to every tunnel node |

What is refused, and by which rule:

| Flow | Where it stops |
|---|---|
| node to node | rule 1 |
| a node to any LAN host, the LAN node's runner on 9000 included | no rule accepts it, so rule 8 drops it; the LAN's address never becomes its source, because the NAT rules below leave the LAN out |
| a LAN host to a tunnel node | only ESTABLISHED and RELATED pass (rule 7); a new connection ends at rule 9 |
| a node to a shared service on a port outside the list | rule 2 names the ports, rule 4 excludes `10.77.0.0/16`, rule 8 drops it |
| a profile to anything its row does not name | the last rule of `NB-GW-CLIENT` |
| a node to a mapped public port | `NB-GW-MAP` returns early for the overlay and uplink interfaces, so a map is no way from inside into the LAN |

## NAT in the gateway role

| Rule | Why |
|---|---|
| `-s <overlay /24> -o <uplink>` and `-o <exit interface>` MASQUERADE | a strict node's internet traffic and its services traffic leave with the gateway's own address |
| `-o <overlay interface>` MASQUERADE | everything that enters a tunnel carries the gateway's overlay address: the control plane through the uplink, a person's profile, a mapped port. A node answers that address alone. |
| `-s <LAN CIDR> ! -o <overlay interface>` MASQUERADE | a LAN node's services and internet traffic carry the gateway's LAN address, the only address the uplink holds for that host |
| `-o <LAN interface> -m conntrack --ctstate DNAT` MASQUERADE | a mapped port whose target is a LAN node is answered by the gateway, not by the internet client |
| `NB-GW-MAP` `-i <overlay interface>` and `-i <uplink>` RETURN | a mapped port belongs to the public side; a node must not reach a LAN node through any external address on the mapped port |

## Tests

`tests/forwarding.sh` proves the table with packets, not with a rule dump: seven network
namespaces, a real WireGuard interface with three peers (two tunnel nodes and a LAN-attached node)
and a person's profile, the hub on one side and the public internet on the other. It runs this
entrypoint unmodified in the gateway role, asserts 21 allowed and refused flows over real TCP, and
prints the rules in order. "Node to node stays dropped" is one of them.

```bash
sudo deploy/overlay-hub/tests/forwarding.sh
```

It needs root, `iproute2`, `iptables`, `wireguard-tools` and `python3`; it creates its own
namespaces and deletes them, and it never touches the host's own interfaces. `tests/listen.py` is
the listener that answers one source address only, as a node's runner does; `tests/probe.py` is
one connection attempt.
