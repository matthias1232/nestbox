#!/bin/sh
# The gateway's packet path, proved with packets (review R2, package N2).
#
# One gateway, three peers behind it and the two networks it faces:
#
#   nb-n2-a 10.77.7.11 ---\                      /--- 10.78.0.2 nb-n2-hub   10.77.0.1:8000/9999
#   nb-n2-b 10.77.7.12 ----+--- nb-hub (wg) ---+
#   nb-n2-client 10.77.9.5-/   gateway 10.77.7.1 +--- lan0 --- 192.168.77.2 nb-n2-lan   runner :9000
#                                                \--- wan0 --- 203.0.113.2 nb-n2-pub   internet, map
#
# The entrypoint runs unmodified in the gateway namespace with a real WireGuard interface, so every
# assertion is a real packet that a rule admitted or dropped. The listeners mirror what the nodes
# themselves enforce: the runner on 9000 answers the gateway address alone.
#
#   sudo deploy/overlay-hub/tests/forwarding.sh
#
# Needs root (network namespaces), iproute2, iptables, wireguard-tools and python3. It creates its
# own namespaces and links and deletes them on exit; it never touches the host's own interfaces.
set -eu

HERE=$(cd -- "$(dirname -- "$0")" && pwd)
ENTRYPOINT="$HERE/../entrypoint.sh"
WORK=$(mktemp -d /tmp/nb-fwd.XXXXXX)

GW=nb-n2-gw-$$
HUB=nb-n2-hub-$$
A=nb-n2-a-$$
B=nb-n2-b-$$
LAN=nb-n2-lan-$$
PUB=nb-n2-pub-$$
CLIENT=nb-n2-client-$$
SPACES="$GW $HUB $A $B $LAN $PUB $CLIENT"
export GW

PASSED=0
FAILED=0
ENTRY_PID=""
LISTENER_PIDS=""

say() { printf '%s\n' "$*"; }
ok() { PASSED=$((PASSED + 1)); say "ok   $*"; }
no() { FAILED=$((FAILED + 1)); say "FAIL $*"; }

cleanup() {
  for pid in $LISTENER_PIDS $ENTRY_PID; do
    kill "$pid" 2>/dev/null || true
  done
  for space in $SPACES; do
    ip netns del "$space" 2>/dev/null || true
  done
  rm -rf "$WORK"
}
trap cleanup EXIT INT TERM

[ "$(id -u)" = 0 ] || { say "forwarding.sh needs root: sudo $0"; exit 2; }
for tool in ip iptables wg python3; do
  command -v "$tool" >/dev/null 2>&1 || { say "forwarding.sh needs $tool"; exit 2; }
done

start_listener() { # namespace address port require record
  ip netns exec "$1" python3 "$HERE/listen.py" "$2" "$3" "$4" "$5" "$5.ready" \
    >>"$WORK/listeners.log" 2>&1 &
  LISTENER_PIDS="$LISTENER_PIDS $!"
}

wait_for() { # what seconds command...
  what="$1"
  seconds="$2"
  shift 2
  tries=$((seconds * 10))
  while [ "$tries" -gt 0 ]; do
    if "$@" >/dev/null 2>&1; then
      return 0
    fi
    tries=$((tries - 1))
    sleep 0.1
  done
  say "gave up waiting for $what"
  return 1
}

probe() { # namespace host port
  ip netns exec "$1" python3 "$HERE/probe.py" "$2" "$3" 3
}

expect_reach() { # name namespace host port
  if out=$(probe "$2" "$3" "$4"); then ok "$1"; else no "$1 (${out:-no answer})"; fi
}

expect_blocked() { # name namespace host port
  if out=$(probe "$2" "$3" "$4"); then no "$1 (answered: $out)"; else ok "$1"; fi
}

expect_source() { # name record expected
  if [ -s "$2" ] && [ "$(tail -n 1 "$2")" = "$3" ]; then
    ok "$1 (source $3)"
  else
    no "$1 (expected source $3, saw: $(tr '\n' ' ' <"$2" 2>/dev/null)) "
  fi
}

expect_silent() { # name record
  if [ -s "$2" ]; then
    no "$1 (listener saw: $(tr '\n' ' ' <"$2"))"
  else
    ok "$1"
  fi
}

# ---------------------------------------------------------------- the network
for space in $SPACES; do ip netns add "$space"; done
for space in $SPACES; do ip -n "$space" link set lo up; done

link() { # namespace interface peer-namespace peer-interface
  ip -n "$1" link add "$2" type veth peer name "$4" netns "$3"
}

link "$GW" uplink0 "$HUB" eth0
link "$GW" lan0 "$LAN" eth0
link "$GW" wan0 "$PUB" eth0
link "$GW" gw-a "$A" eth0
link "$GW" gw-b "$B" eth0
link "$GW" gw-c "$CLIENT" eth0

ip -n "$GW" addr add 10.78.0.1/24 dev uplink0
ip -n "$HUB" addr add 10.78.0.2/24 dev eth0
ip -n "$HUB" addr add 10.77.0.1/32 dev lo
ip -n "$GW" addr add 192.168.77.1/24 dev lan0
ip -n "$LAN" addr add 192.168.77.2/24 dev eth0
ip -n "$GW" addr add 203.0.113.1/24 dev wan0
ip -n "$PUB" addr add 203.0.113.2/24 dev eth0
ip -n "$GW" addr add 192.0.2.1/30 dev gw-a
ip -n "$A" addr add 192.0.2.2/30 dev eth0
ip -n "$GW" addr add 198.51.100.1/30 dev gw-b
ip -n "$B" addr add 198.51.100.2/30 dev eth0
ip -n "$GW" addr add 10.99.0.1/30 dev gw-c
ip -n "$CLIENT" addr add 10.99.0.2/30 dev eth0
for pair in uplink0 lan0 wan0 gw-a gw-b gw-c; do
  ip -n "$GW" link set "$pair" up
done
ip -n "$HUB" link set eth0 up
ip -n "$LAN" link set eth0 up
ip -n "$PUB" link set eth0 up
ip -n "$A" link set eth0 up
ip -n "$B" link set eth0 up
ip -n "$CLIENT" link set eth0 up
ip netns exec "$GW" sysctl -w net.ipv4.ip_forward=1 >/dev/null 2>&1 || true

ip -n "$GW" route add 10.77.0.1/32 via 10.78.0.2
ip -n "$GW" route add default via 203.0.113.2
ip -n "$HUB" route add 10.77.7.0/24 via 10.78.0.1
ip -n "$HUB" route add 10.77.9.5/32 via 10.78.0.1
ip -n "$LAN" route add 10.77.0.0/16 via 192.168.77.1
ip -n "$PUB" route add default via 203.0.113.1

# ---------------------------------------------------------------- the gateway
# The three callers that answer the gateway on their own ports.
start_listener "$HUB" 10.77.0.1 8000 "" "$WORK/hub8000"
start_listener "$HUB" 10.77.0.1 9999 "" "$WORK/hub9999"
start_listener "$LAN" 192.168.77.2 9000 192.168.77.1 "$WORK/lan9000"
start_listener "$PUB" 203.0.113.2 8081 203.0.113.1 "$WORK/pub8081"

DIR="$WORK/overlay"
mkdir -p "$DIR"
: >"$DIR/peers.conf"
: >"$DIR/clients.conf"

ip netns exec "$GW" env \
  NESTBOX_OVERLAY_ROLE=gateway \
  NESTBOX_WG_DIR="$DIR" \
  NESTBOX_WG_IF=nb-hub \
  NESTBOX_OVERLAY_HUB_IP=10.77.7.1 \
  NESTBOX_OVERLAY_PORT=51821 \
  NESTBOX_WG_CIDR=24 \
  NESTBOX_WG_UPLINK=uplink0 \
  NESTBOX_WG_LAN_IF=lan0 \
  NESTBOX_WG_LAN_CIDRS=192.168.77.0/24 \
  NESTBOX_WG_EXIT_IF=wan0 \
  NESTBOX_WG_SERVICES_IP=10.77.0.1 \
  sh "$ENTRYPOINT" >"$WORK/entrypoint.log" 2>&1 &
ENTRY_PID=$!

wait_for "the gateway's rules" 20 ip netns exec "$GW" iptables -w 5 -S NB-GW-FWD || {
  sed 's/^/entrypoint: /' "$WORK/entrypoint.log"
  exit 1
}
wait_for "the overlay interface" 20 ip netns exec "$GW" ip link show nb-hub || exit 1
HUB_PUB=$(cat "$DIR/hub.pub")

# ---------------------------------------------------------------- the three peers
key() { # namespace file
  if [ ! -s "$2" ]; then
    ip netns exec "$1" wg genkey >"$2"
    chmod 600 "$2"
  fi
}
peer() { # namespace private-key-file address gateway-address
  key "$1" "$2"
  ip -n "$1" link add wg0 type wireguard
  ip netns exec "$1" wg set wg0 private-key "$2" listen-port 51822 \
    peer "$HUB_PUB" allowed-ips 0.0.0.0/0 endpoint "$4:51821" persistent-keepalive 5
  ip -n "$1" addr add "$3" dev wg0
  ip -n "$1" link set wg0 up
  ip -n "$1" route add default dev wg0
}
peer "$A" "$WORK/a.key" 10.77.7.11/24 192.0.2.1
peer "$B" "$WORK/b.key" 10.77.7.12/24 198.51.100.1
peer "$CLIENT" "$WORK/client.key" 10.77.9.5/32 10.99.0.1

A_PUB=$(ip netns exec "$A" wg show wg0 public-key)
B_PUB=$(ip netns exec "$B" wg show wg0 public-key)
CLIENT_PUB=$(ip netns exec "$CLIENT" wg show wg0 public-key)

# The peer list the control plane would write, and the two profile lines a gateway pulls.
cat >"$DIR/peers.conf" <<PEERS
[Peer]
PublicKey = $A_PUB
AllowedIPs = 10.77.7.11/32

[Peer]
PublicKey = $B_PUB
AllowedIPs = 10.77.7.12/32
PEERS
cat >"$DIR/clients.conf" <<CLIENTS
# NB-CLIENT 10.77.9.5 10.77.7.12 4102444800
# NB-MAP tcp 9080 10.77.7.11 9000
# NB-MAP tcp 9081 192.168.77.2 9000

[Peer]
PublicKey = $CLIENT_PUB
AllowedIPs = 10.77.9.5/32
CLIENTS
ip -n "$GW" route add 10.77.9.5/32 dev nb-hub

wait_for "the peers on the gateway" 20 sh -c \
  '[ "$(ip netns exec "$GW" wg show nb-hub peers | wc -l)" = 3 ]' || {
  sed 's/^/entrypoint: /' "$WORK/entrypoint.log"
  exit 1
}
wait_for "the client rules" 20 sh -c \
  'ip netns exec "$GW" iptables -w 5 -S NB-GW-CLIENT | grep -q "10.77.9.5"' || exit 1
wait_for "the port maps" 20 sh -c \
  '[ "$(ip netns exec "$GW" iptables -w 5 -t nat -S NB-GW-MAP | grep -c DNAT)" = 2 ]' || exit 1

# The runners on the two tunnel nodes; they answer the gateway alone, as the node package does.
start_listener "$A" 10.77.7.11 9000 10.77.7.1 "$WORK/a9000"
start_listener "$B" 10.77.7.12 9000 10.77.7.1 "$WORK/b9000"
for ready in hub8000 hub9999 lan9000 pub8081 a9000 b9000; do
  wait_for "listener $ready" 20 test -s "$WORK/$ready.ready" || exit 1
done

# ---------------------------------------------------------------- the assertions
say ""
say "== what must not pass =="
expect_blocked "node to node stays dropped" "$A" 10.77.7.12 9000
expect_silent "node to node: the other runner saw nothing" "$WORK/b9000"
expect_blocked "a tunnel node reaches no LAN host" "$A" 192.168.77.2 9000
expect_silent "tunnel to LAN: the LAN runner saw nothing" "$WORK/lan9000"
expect_blocked "no LAN host reaches a tunnel node" "$LAN" 10.77.7.11 9000
expect_blocked "a node reaches no other service port" "$A" 10.77.0.1 9999
expect_blocked "a profile reaches only its named node" "$CLIENT" 10.77.7.11 9000
expect_silent "profile to another node: that runner saw nothing" "$WORK/a9000"
expect_blocked "a node cannot enter the LAN through a mapped port" "$A" 203.0.113.1 9081
expect_silent "mapped port from a node: the LAN runner saw nothing" "$WORK/lan9000"

say ""
say "== what must pass =="
expect_reach "a node reaches the shared services" "$A" 10.77.0.1 8000
expect_reach "a node reaches the internet through the gateway" "$A" 203.0.113.2 8081
expect_source "the internet sees the gateway address" "$WORK/pub8081" 203.0.113.1
expect_reach "the hub reaches a runner (the SYN-ACK path)" "$HUB" 10.77.7.11 9000
expect_source "the runner answers the gateway address" "$WORK/a9000" 10.77.7.1
expect_reach "a profile reaches its named node" "$CLIENT" 10.77.7.12 9000
expect_source "a profile arrives as the gateway" "$WORK/b9000" 10.77.7.1
expect_reach "a mapped port reaches a tunnel node" "$PUB" 203.0.113.1 9080
expect_reach "a mapped port reaches a LAN node" "$PUB" 203.0.113.1 9081
expect_source "the LAN node answers the gateway's LAN address" "$WORK/lan9000" 192.168.77.1
expect_reach "a LAN node reaches the shared services" "$LAN" 10.77.0.1 8000

say ""
say "== the gateway's rules, in order =="
say "-- FORWARD"
ip netns exec "$GW" iptables -w 5 -S FORWARD
say "-- NB-GW-FWD"
ip netns exec "$GW" iptables -w 5 -S NB-GW-FWD
say "-- NB-GW-CLIENT"
ip netns exec "$GW" iptables -w 5 -S NB-GW-CLIENT
say "-- nat PREROUTING"
ip netns exec "$GW" iptables -w 5 -t nat -S PREROUTING
say "-- nat NB-GW-MAP"
ip netns exec "$GW" iptables -w 5 -t nat -S NB-GW-MAP
say "-- nat POSTROUTING"
ip netns exec "$GW" iptables -w 5 -t nat -S POSTROUTING

say ""
say "$PASSED passed, $FAILED failed"
[ "$FAILED" = 0 ]
