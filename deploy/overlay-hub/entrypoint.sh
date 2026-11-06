#!/bin/sh
# The WireGuard hub of an overlay (ADR 0047, ADR 0072). Files in the overlay directory:
#   hub.key    the private key, made once, 0600
#   hub.pub    its public key, read by the control plane and given to joining nodes
#   peers.conf the nodes, written by the control plane or by a gateway's sync timer; applied here
#              within a few seconds
#   status.tsv `wg show <if> dump`, rewritten every 3 s for the control plane
#
# The same image serves two roles. `role=hub` (the default, the appliance) is the overlay every
# joined node dials. `role=gateway` is a network gateway's own hub for its nodes: it routes their
# traffic up to the control plane instead of relaying it through socat, and it does not run the
# appliance's shared services. Nothing is different for the appliance unless a caller sets one of
# the `NESTBOX_*` variables below.
#
# Every iptables call passes `-w 5`: with host networking the container shares /run/xtables.lock
# with the host's own firewall and with Docker, so a busy moment waits instead of stopping the hub.
set -eu

ROLE="${NESTBOX_OVERLAY_ROLE:-hub}"
DIR="${NESTBOX_WG_DIR:-/overlay}"
IFACE="${NESTBOX_WG_IF:-nb-hub}"
HUB_IP="${NESTBOX_OVERLAY_HUB_IP:-10.77.0.1}"
PORT="${NESTBOX_OVERLAY_PORT:-51821}"
API_UID="${NESTBOX_API_UID:-10001}"
PEERS="${NESTBOX_WG_PEERS:-$DIR/peers.conf}"
STATUS="${NESTBOX_WG_STATUS:-$DIR/status.tsv}"
# Personal WireGuard profiles and the rules they need. On the hub the control plane writes
# this next to its node peers; a gateway gets the same lines inside the peer list it pulls.
CLIENTS="${NESTBOX_WG_CLIENTS:-$DIR/clients.conf}"
# The interface the overlay's own packets leave by: the appliance's default route, and on a
# network gateway the WireGuard tunnel to the control plane.
UPLINK="${NESTBOX_WG_UPLINK:-nb0}"
# The address the nodes use for the control plane's shared services, and the ports they may open
# on it (ADR 0072, section 3).
SERVICES_IP="${NESTBOX_WG_SERVICES_IP:-10.77.0.1}"
ALLOW_PORTS="${NESTBOX_WG_ALLOW_PORTS:-8000,5000,8500,18087,18088,18089,18099}"
# The LANs a network gateway fronts. Empty on the hub, where the appliance's own LAN is not
# behind the overlay.
LAN_CIDRS="${NESTBOX_WG_LAN_CIDRS:-}"
LAN_IF="${NESTBOX_WG_LAN_IF:-}"
# A one-line HTTP health answer, off unless a caller wants it (the gateway package turns it on).
HEALTH_PORT="${NESTBOX_WG_HEALTH_PORT:-}"

case "$ROLE" in
  hub|gateway) ;;
  *) echo "overlay-hub: NESTBOX_OVERLAY_ROLE must be 'hub' or 'gateway', not '$ROLE'." >&2; exit 1 ;;
esac
case "$IFACE" in
  ''|*[!a-zA-Z0-9_.-]*) echo "overlay-hub: NESTBOX_WG_IF '$IFACE' is not an interface name." >&2; exit 1 ;;
esac

# The interface's prefix length, given either as `24` or as `10.77.7.0/24`.
case "${NESTBOX_WG_CIDR:-16}" in
  */*) PREFIX="${NESTBOX_WG_CIDR##*/}" ;;
  *) PREFIX="${NESTBOX_WG_CIDR:-16}" ;;
esac
case "$PREFIX" in
  8|16|24) ;;
  *) echo "overlay-hub: NESTBOX_WG_CIDR must be 8, 16 or 24, not '$PREFIX'." >&2; exit 1 ;;
esac

# The network the interface covers, from the hub address and the prefix length.
subnet_of() {
  addr="$1"
  bits="$2"
  a="${addr%%.*}"
  rest="${addr#*.}"
  b="${rest%%.*}"
  rest="${rest#*.}"
  c="${rest%%.*}"
  case "$bits" in
    8) printf '%s.0.0.0/8\n' "$a" ;;
    16) printf '%s.%s.0.0/16\n' "$a" "$b" ;;
    24) printf '%s.%s.%s.0/24\n' "$a" "$b" "$c" ;;
  esac
}

SUBNET="$(subnet_of "$HUB_IP" "$PREFIX")"

mkdir -p "$DIR"
umask 077
[ -s "$DIR/hub.key" ] || wg genkey > "$DIR/hub.key"
wg pubkey < "$DIR/hub.key" > "$DIR/hub.pub.new"
chmod 644 "$DIR/hub.pub.new"
mv "$DIR/hub.pub.new" "$DIR/hub.pub"
# The control plane writes peers.conf here as its own user; the key stays root-only. A gateway's
# sync timer writes it as root, so that caller passes 0.
chown "$API_UID:$API_UID" "$DIR"
chmod 755 "$DIR"
[ -f "$PEERS" ] || { : > "$PEERS"; chown "$API_UID:$API_UID" "$PEERS"; chmod 644 "$PEERS"; }

ip link del "$IFACE" 2>/dev/null || true
ip link add "$IFACE" type wireguard
ip addr add "$HUB_IP/$PREFIX" dev "$IFACE"
wg set "$IFACE" listen-port "$PORT" private-key "$DIR/hub.key"
ip link set "$IFACE" up

# Forwarding is the host's setting, not this container's: Docker mounts /proc/sys read-only even
# with NET_ADMIN, so `sysctl -w` answers "permission denied" and `set -e` stopped the hub in a
# restart loop. The rules below are installed either way; when the host has forwarding off, a node
# with the strict egress lock reaches the hub and nothing beyond it, which is worth one clear line.
if [ "$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null || echo 0)" != "1" ]; then
  sysctl -w net.ipv4.ip_forward=1 >/dev/null 2>&1 || true
  if [ "$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null || echo 0)" != "1" ]; then
    echo "overlay-hub: net.ipv4.ip_forward is off on the host and this container cannot set it; a node with the strict egress lock will not reach anything beyond the hub. Set it on the host: sysctl -w net.ipv4.ip_forward=1" >&2
  fi
fi

# Allow the overlay's UDP port in, in case the host filters it.
open_listen_port() {
  iptables -w 5 -C INPUT -p udp --dport "$PORT" -j ACCEPT 2>/dev/null || iptables -w 5 -I INPUT 1 -p udp --dport "$PORT" -j ACCEPT
}

if [ "$ROLE" = hub ]; then
  # A person's WireGuard profile is a peer like a node, but it is neither a node nor allowed
  # to reach another: this chain allows exactly the destinations the control plane wrote for
  # it and drops everything else from that address. It is jumped from FORWARD before the
  # overlay-to-overlay rule, and an empty list leaves it as a plain RETURN.
  CLIENT_CHAIN=NB-HUB-CLIENT
  MAP_CHAIN=NB-HUB-MAP
  iptables -w 5 -N "$CLIENT_CHAIN" 2>/dev/null || true
  iptables -w 5 -F "$CLIENT_CHAIN"
  iptables -w 5 -C FORWARD -i "$IFACE" -j "$CLIENT_CHAIN" 2>/dev/null \
    || iptables -w 5 -I FORWARD 1 -i "$IFACE" -j "$CLIENT_CHAIN"
  # Nodes of different tenants share this interface and must not reach each other: nothing is
  # forwarded from the overlay back into the overlay.
  iptables -w 5 -C FORWARD -i "$IFACE" -o "$IFACE" -j DROP 2>/dev/null || iptables -w 5 -I FORWARD 2 -i "$IFACE" -o "$IFACE" -j DROP
  # A mapped port arrives from outside and is translated to a node: the reverse translation is
  # done by conntrack, the forward hop is this line.
  iptables -w 5 -C FORWARD -o "$IFACE" -m conntrack --ctstate DNAT -j ACCEPT 2>/dev/null \
    || iptables -w 5 -I FORWARD 2 -o "$IFACE" -m conntrack --ctstate DNAT -j ACCEPT
  # The control plane's containers reach a node through the host. Masquerade gives their packets
  # the hub's address, which is the only address a node accepts.
  iptables -w 5 -t nat -C POSTROUTING -o "$IFACE" -j MASQUERADE 2>/dev/null || iptables -w 5 -t nat -A POSTROUTING -o "$IFACE" -j MASQUERADE
  # A node with the strict egress lock keeps its local exit shut and sends everything into the
  # overlay, so the hub is the only way to the internet. The overlay-to-overlay DROP above stays
  # rule #1: forwarding is allowed only between the overlay and whatever the hub itself uses.
  iptables -w 5 -C FORWARD -i "$IFACE" ! -o "$IFACE" -j ACCEPT 2>/dev/null || iptables -w 5 -I FORWARD 2 -i "$IFACE" ! -o "$IFACE" -j ACCEPT
  iptables -w 5 -C FORWARD -o "$IFACE" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT 2>/dev/null || iptables -w 5 -I FORWARD 2 -o "$IFACE" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  iptables -w 5 -t nat -C POSTROUTING -s "$SUBNET" ! -o "$IFACE" -j MASQUERADE 2>/dev/null || iptables -w 5 -t nat -A POSTROUTING -s "$SUBNET" ! -o "$IFACE" -j MASQUERADE
  open_listen_port
  # A node reaches the control API (8000), the registry (5000), the snapshot server (8500) and the
  # appliance's shared services (egress proxy 18087, MCP hub 18088, media renderer 18089, accounting
  # proxy 18099) at the hub address only. Port 8000 is the API itself, not the console's nginx: the
  # egress proxy asks it about CONNECT requests, which nginx refuses.
  iptables -w 5 -C INPUT -i "$IFACE" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT 2>/dev/null \
    || iptables -w 5 -I INPUT 1 -i "$IFACE" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT
  # A LAN-attached node lives in the appliance's own LAN and reaches 10.77.0.1 through the
  # appliance's LAN interface. The services answer without a new listener, so the same allow-list
  # has to accept that source as well (ADR 0072, section 3; G04). Empty by default: the appliance
  # behaves exactly as before unless an operator names its LAN.
  if [ -n "$LAN_CIDRS" ] && [ -n "$LAN_IF" ]; then
    # shellcheck disable=SC2086 # a space-separated list is the interface's contract
    for cidr in $LAN_CIDRS; do
      iptables -w 5 -C INPUT -s "$cidr" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT 2>/dev/null \
        || iptables -w 5 -A INPUT -s "$cidr" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT
    done
  fi

  # The registry listens on the host's loopback (Docker treats that as insecure-allowed, so the
  # host can push without a daemon change); nodes pull it at the hub address.
  socat "TCP-LISTEN:5000,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:5000 &
  socat "TCP-LISTEN:8000,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:18000 &
  # The shared services of the appliance keep their loopback ports and are handed to joined nodes
  # under the same numbers, so a node uses the addresses a sandbox uses on this machine (ADR 0057):
  # egress proxy, MCP hub, media renderer and accounting proxy.
  socat "TCP-LISTEN:18087,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:18087 &
  socat "TCP-LISTEN:18088,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:18088 &
  socat "TCP-LISTEN:18089,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:18089 &
  socat "TCP-LISTEN:18099,bind=$HUB_IP,fork,reuseaddr" TCP:127.0.0.1:18099 &
else
  # A network gateway routes, it does not relay: no socat listener and no shared service of its
  # own. One chain holds every decision, rebuilt on each start, so the order is explicit instead of
  # depending on how often `iptables -I` ran. It is jumped from FORWARD for packets that touch the
  # overlay interface; everything else is the host's business.
  CHAIN=NB-GW-FWD
  CLIENT_CHAIN=NB-GW-CLIENT
  MAP_CHAIN=NB-GW-MAP
  iptables -w 5 -N "$CHAIN" 2>/dev/null || true
  iptables -w 5 -F "$CHAIN"
  iptables -w 5 -C FORWARD -i "$IFACE" -j "$CHAIN" 2>/dev/null || iptables -w 5 -I FORWARD 1 -i "$IFACE" -j "$CHAIN"
  iptables -w 5 -C FORWARD -o "$IFACE" -j "$CHAIN" 2>/dev/null || iptables -w 5 -I FORWARD 1 -o "$IFACE" -j "$CHAIN"
  # A LAN-attached node's packets do not touch the overlay interface when they go to the control
  # plane or to the internet: they arrive and leave on the LAN interface. The chain is jumped for
  # those too, or its LAN rules would never see a packet (measured in G04).
  if [ -n "$LAN_CIDRS" ] && [ -n "$LAN_IF" ]; then
    iptables -w 5 -C FORWARD -i "$LAN_IF" -j "$CHAIN" 2>/dev/null || iptables -w 5 -I FORWARD 1 -i "$LAN_IF" -j "$CHAIN"
    iptables -w 5 -C FORWARD -o "$LAN_IF" -j "$CHAIN" 2>/dev/null || iptables -w 5 -I FORWARD 1 -o "$LAN_IF" -j "$CHAIN"
  fi
  iptables -w 5 -N "$CLIENT_CHAIN" 2>/dev/null || true
  iptables -w 5 -F "$CLIENT_CHAIN"

  # 0. A person's WireGuard profile gets exactly the destinations its row lists and nothing
  #    else, before the node-to-node DROP below would catch it. An empty list is a RETURN.
  iptables -w 5 -A "$CHAIN" -i "$IFACE" -j "$CLIENT_CHAIN"
  # 0b. Answers to flows the rules below admitted. A node behind a gateway gets the control plane's
  #     connection through the tunnel and answers on the same path; without this line the SYN-ACK
  #     leaves towards the uplink and meets the DROP at the end of this chain, so the runner stays
  #     unreachable (review R2). It cannot open a path of its own: a client profile is stopped by
  #     its chain above (its last rule per source is DROP), and node to node never reaches
  #     ESTABLISHED because rule 1 drops the first packet of such a flow.
  iptables -w 5 -A "$CHAIN" -i "$IFACE" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  # 1. Node to node stays dropped. Two nodes of this gateway are still different workloads; the
  #    control plane's own rule on the hub is the pattern, and a gateway is no exception.
  iptables -w 5 -A "$CHAIN" -i "$IFACE" -o "$IFACE" -j DROP
  # 2. Its nodes reach the control plane's shared services at 10.77.0.1, on the allow-list ports
  #    only. Everything else at that address is refused.
  iptables -w 5 -A "$CHAIN" -i "$IFACE" -o "$UPLINK" -d "$SERVICES_IP" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT
  # 3. A LAN-attached node reaches the control plane's shared services through this gateway, and
  #    nothing else on this side. It is one-way by design: a LAN node's runner accepts port 9000
  #    from the gateway's LAN address alone (G04), so no tunnel node may reach the LAN at all --
  #    not the whole LAN, and not the LAN node's runner (review R2). The reverse direction has no
  #    rule either: a LAN host reaches no tunnel node, which rule 9 drops.
  if [ -n "$LAN_CIDRS" ] && [ -n "$LAN_IF" ]; then
    # shellcheck disable=SC2086 # a space-separated list is the interface's contract
    for cidr in $LAN_CIDRS; do
      iptables -w 5 -A "$CHAIN" -i "$LAN_IF" -o "$UPLINK" -s "$cidr" -d "$SERVICES_IP" -p tcp -m multiport --dports "$ALLOW_PORTS" -j ACCEPT
    done
    LAN_SUBNETS="$LAN_CIDRS"
  else
    LAN_SUBNETS=""
  fi
  # 4. A node with the strict egress lock sends everything here, so the gateway is its exit: the
  #    packets leave by whatever the gateway's own default route is (its WAN, or the tunnel to the
  #    control plane when the gateway itself runs strict) and are masqueraded below. Both paths are
  #    allowed because the container may start before the tunnel is up and the default route then
  #    still points at the WAN; the overlay's own network is excluded, so this never becomes a way
  #    from one node to another. Only the allow-list rule above reaches a control-plane service.
  EXIT_IF="${NESTBOX_WG_EXIT_IF:-}"
  [ -n "$EXIT_IF" ] || EXIT_IF="$(ip route show default 2>/dev/null | awk '$1 == "default" {print $5; exit}')"
  HUB_NET="$(subnet_of "$SERVICES_IP" 16)"
  if [ -n "$EXIT_IF" ] && [ "$EXIT_IF" != "$IFACE" ]; then
    iptables -w 5 -A "$CHAIN" -i "$IFACE" -o "$EXIT_IF" ! -d "$HUB_NET" -j ACCEPT
  else
    echo "overlay-hub: no exit interface found; a node with the strict egress lock will reach the control plane and nothing beyond it" >&2
  fi
  if [ "$UPLINK" != "$IFACE" ] && [ "$UPLINK" != "$EXIT_IF" ]; then
    iptables -w 5 -A "$CHAIN" -i "$IFACE" -o "$UPLINK" ! -d "$HUB_NET" -j ACCEPT
  fi
  # 5. The hub reaches its nodes. The gateway's LAN does not: no LAN host may open a connection to
  #    every tunnel node. What crosses from the LAN is what a LAN node asked for, answered by rule
  #    7, and the named control-plane targets of rule 3 (review R2).
  iptables -w 5 -A "$CHAIN" -i "$UPLINK" -o "$IFACE" -j ACCEPT
  # 6. A mapped port arrives from outside and is translated to a node: conntrack reverses the
  #    translation, this line lets the forward hop through. A LAN node is the other interface.
  iptables -w 5 -A "$CHAIN" -o "$IFACE" -m conntrack --ctstate DNAT -j ACCEPT
  if [ -n "$LAN_CIDRS" ] && [ -n "$LAN_IF" ]; then
    iptables -w 5 -A "$CHAIN" -o "$LAN_IF" -m conntrack --ctstate DNAT -j ACCEPT
  fi
  # 7. Answers to anything allowed above, and then nothing else in either direction.
  iptables -w 5 -A "$CHAIN" -o "$IFACE" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  if [ -n "$LAN_CIDRS" ] && [ -n "$LAN_IF" ]; then
    # The answer to a LAN node's request for a shared service comes back through the tunnel.
    iptables -w 5 -A "$CHAIN" -i "$UPLINK" -o "$LAN_IF" -m conntrack --ctstate ESTABLISHED,RELATED -j ACCEPT
  fi
  iptables -w 5 -A "$CHAIN" -i "$IFACE" -j DROP
  iptables -w 5 -A "$CHAIN" -o "$IFACE" -j DROP

  # Masquerade every packet that leaves the overlay network towards one of the two exits this
  # gateway has: the WAN for a strict node, up the tunnel to the control plane for its nodes'
  # shared services. The LAN is deliberately not an exit: a tunnel node that carried the gateway's
  # LAN address would present exactly the source a LAN node's runner accepts on port 9000 (G04),
  # which is the path the rules above refuse (review R2).
  for out in "$UPLINK" "$EXIT_IF"; do
    [ -n "$out" ] || continue
    case "$out" in "$IFACE") continue ;; esac
    iptables -w 5 -t nat -C POSTROUTING -s "$SUBNET" -o "$out" -j MASQUERADE 2>/dev/null \
      || iptables -w 5 -t nat -A POSTROUTING -s "$SUBNET" -o "$out" -j MASQUERADE
  done
  # Into the tunnels the gateway is the source, because a node answers the gateway address alone.
  # Three callers arrive without it: the control plane through the uplink, a person's profile and a
  # mapped port from outside. All of them leave by the overlay interface, so one rule covers all
  # three (review R2).
  iptables -w 5 -t nat -C POSTROUTING -o "$IFACE" -j MASQUERADE 2>/dev/null \
    || iptables -w 5 -t nat -A POSTROUTING -o "$IFACE" -j MASQUERADE
  # shellcheck disable=SC2086 # a space-separated list is the interface's contract
  for cidr in $LAN_SUBNETS; do
    # A LAN node reaches the shared services and the internet with the gateway's LAN address as
    # its source, which is the only address the uplink holds for that host.
    iptables -w 5 -t nat -C POSTROUTING -s "$cidr" ! -o "$IFACE" -j MASQUERADE 2>/dev/null \
      || iptables -w 5 -t nat -A POSTROUTING -s "$cidr" ! -o "$IFACE" -j MASQUERADE
  done

  open_listen_port
fi

# Rebuild the per-client rules from the peer files. Called at start and whenever a file
# changes, so a profile created, expired or revoked in the console takes effect without a
# container restart. The rendering side writes one `# NB-CLIENT <source> <destination>
# <expires-unix>` line per allowed destination; a source with no unexpired line falls through
# to the per-client DROP and reaches nothing.
apply_client_rules() {
  iptables -w 5 -N "$CLIENT_CHAIN" 2>/dev/null || true
  iptables -w 5 -F "$CLIENT_CHAIN"
  list="$(mktemp)"
  for file in "$PEERS" "$CLIENTS"; do
    [ -f "$file" ] || continue
    awk '$1 == "#" && $2 == "NB-CLIENT" { print $3, $4, $5 }' "$file" >> "$list"
  done
  now="$(date +%s)"
  last=""
  while read -r source destination expires; do
    if [ "$source" != "$last" ]; then
      if [ -n "$last" ]; then
        iptables -w 5 -A "$CLIENT_CHAIN" -s "$last" -j DROP
      fi
      last="$source"
    fi
    case "${expires:-x}" in
      *[!0-9]*) continue ;;
    esac
    if [ "$expires" -gt "$now" ]; then
      iptables -w 5 -A "$CLIENT_CHAIN" -s "$source" -d "$destination" -j ACCEPT
    fi
  done < "$list"
  if [ -n "$last" ]; then
    iptables -w 5 -A "$CLIENT_CHAIN" -s "$last" -j DROP
  fi
  rm -f "$list"
}

# Rebuild the DNAT rules from the same files. One `# NB-MAP <protocol> <public-port>
# <destination> <target-port>` line per map; the gateway is the only machine with a public
# address, so the node is reached through it.
apply_port_maps() {
  iptables -w 5 -t nat -N "$MAP_CHAIN" 2>/dev/null || true
  iptables -w 5 -t nat -F "$MAP_CHAIN"
  iptables -w 5 -t nat -C PREROUTING -j "$MAP_CHAIN" 2>/dev/null \
    || iptables -w 5 -t nat -I PREROUTING 1 -j "$MAP_CHAIN"
  list="$(mktemp)"
  for file in "$PEERS" "$CLIENTS"; do
    [ -f "$file" ] || continue
    awk '$1 == "#" && $2 == "NB-MAP" { print $3, $4, $5, $6 }' "$file" >> "$list"
  done
  # A mapped port belongs to the public side. Traffic that arrives from the gateway's own nodes,
  # profiles or the control plane is not a public client and is not rewritten: without this a node
  # could reach a LAN node's runner through any external address on the mapped port, which is the
  # LAN path the forwarding rules refuse (review R2).
  for inside in "$IFACE" "$UPLINK"; do
    [ -n "$inside" ] || continue
    iptables -w 5 -t nat -C "$MAP_CHAIN" -i "$inside" -j RETURN 2>/dev/null \
      || iptables -w 5 -t nat -I "$MAP_CHAIN" 1 -i "$inside" -j RETURN
  done
  while read -r protocol public destination target; do
    case "$protocol" in tcp|udp) ;; *) continue ;; esac
    case "$public$target" in *[!0-9]*) continue ;; esac
    case "$destination" in *[!0-9.]*|'') continue ;; esac
    iptables -w 5 -t nat -A "$MAP_CHAIN" -p "$protocol" --dport "$public" \
      -j DNAT --to-destination "$destination:$target"
  done < "$list"
  rm -f "$list"
  # A LAN node does not route back to the internet client; the gateway answers as itself. A map
  # whose target is a tunnel node needs no line of its own: the gateway's NAT block masquerades
  # everything that leaves by the overlay interface, so the node answers the gateway there too.
  if [ -n "${LAN_IF:-}" ]; then
    iptables -w 5 -t nat -C POSTROUTING -o "$LAN_IF" -m conntrack --ctstate DNAT -j MASQUERADE 2>/dev/null \
      || iptables -w 5 -t nat -A POSTROUTING -o "$LAN_IF" -m conntrack --ctstate DNAT -j MASQUERADE
  fi
}

apply_client_rules
apply_port_maps

# A health answer an operator or the control plane can read: is the interface there, how many
# peers does it have, how many handshook within three minutes. `socat EXEC` gives it one process
# per connection; the script writes a complete (small) HTTP answer and exits. Off unless a caller
# names a port; the gateway package turns it on.
if [ -n "$HEALTH_PORT" ]; then
  iptables -w 5 -C INPUT -p tcp --dport "$HEALTH_PORT" -j ACCEPT 2>/dev/null \
    || iptables -w 5 -I INPUT 1 -p tcp --dport "$HEALTH_PORT" -j ACCEPT
  cat > /usr/local/bin/nestbox-overlay-health <<'HEALTH'
#!/bin/sh
# Written by the overlay hub's entrypoint. One line of HTTP about the overlay interface.
set -eu
iface="${NESTBOX_WG_IF:-nb-hub}"
status="${NESTBOX_WG_STATUS:-/overlay/status.tsv}"
if ! wg show "$iface" >/dev/null 2>&1; then
  body="fail $iface: no interface"
else
  now="$(date +%s)"
  counts="$(awk -F '\t' -v now="$now" 'NR > 1 && NF >= 7 { peers++; if ($5 > 0 && now - $5 < 180) up++ } END { printf "%d %d", peers + 0, up + 0 }' "$status" 2>/dev/null || printf '0 0')"
  body="ok $iface peers=${counts%% *} up=${counts##* }"
fi
printf 'HTTP/1.1 200 OK\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: %s\r\nConnection: close\r\n\r\n%s\n' "${#body}" "$body"
HEALTH
  chmod 0755 /usr/local/bin/nestbox-overlay-health
  export NESTBOX_WG_IF="$IFACE" NESTBOX_WG_STATUS="$STATUS"
  socat "TCP-LISTEN:$HEALTH_PORT,bind=$HUB_IP,fork,reuseaddr" EXEC:/usr/local/bin/nestbox-overlay-health &
fi

last=""
while true; do
  if [ -f "$PEERS" ] || [ -f "$CLIENTS" ]; then
    sum=$( { cat "$PEERS" 2>/dev/null || true; cat "$CLIENTS" 2>/dev/null || true; } | md5sum)
    if [ "$sum" != "$last" ]; then
      {
        printf '[Interface]\nPrivateKey = %s\nListenPort = %s\n' "$(cat "$DIR/hub.key")" "$PORT"
        cat "$PEERS" 2>/dev/null || true
        if [ -f "$CLIENTS" ]; then cat "$CLIENTS"; fi
      } > /tmp/wg.conf
      if wg syncconf "$IFACE" /tmp/wg.conf; then
        last="$sum"
        apply_client_rules
        apply_port_maps
        nodes="$(awk '/^\[Peer\]/{n++} END {print n+0}' "$PEERS" 2>/dev/null || printf 0)"
        if [ -f "$CLIENTS" ]; then
          clients="$(awk '$1 == "#" && $2 == "NB-CLIENT"{n++} END {print n+0}' "$CLIENTS")"
        else
          clients=0
        fi
        echo "applied $nodes node peer(s), $clients client line(s)"
      fi
    fi
  fi
  # The control API reads this dump to report each tunnel's handshake age and byte counters
  # without asking the hub. The write goes through a temporary file so a reader never sees half
  # a line; the file is world-readable because the API runs as its own user (ADR 0057).
  wg show "$IFACE" dump > "$STATUS.tmp" 2>/dev/null && chmod 644 "$STATUS.tmp" && mv "$STATUS.tmp" "$STATUS"
  sleep 3
done
