#!/bin/sh
# Nestbox network gateway apply, the second half of a gateway join (ADR 0072). Run as root on a
# machine that `prepare.sh` has prepared, with the facts from the join answer in the environment:
#
#   NB_NODE_NAME=berlin NB_OVERLAY_IP=10.77.7.1 NB_HUB_PUBLIC_KEY=... sh apply.sh
#
# It brings up this machine's own tunnel to the control plane in whichever direction the join
# answer names, starts the overlay hub that its nodes will dial, and starts a sync timer that pulls
# its peer list from the control plane and pushes back what the tunnel really does. It starts no
# sandbox runner and no sandbox: a gateway routes, it does not run workloads.
#
# Every fact arrives as an `NB_*` variable: nothing is looked up here and nothing is asked, so the
# same script serves the join script the control plane hands out and a "connect by IP" run. Running
# it again with the same values is safe; it rewrites the files and restarts the container.
#
# `sh apply.sh --selftest` checks the peer and status format of the sync timer without root, without
# a network and without touching this machine.
set -eu

DIR=/opt/nestbox-gateway

step() { printf '\033[1m==> %s\033[0m\n' "$*"; }

# The sync timer's whole program, written out from one place so that `--selftest` exercises the
# bytes this machine really runs. It pulls the peer list of the gateway's own overlay, pushes the
# dump of the tunnel back, and keeps the overlay container up.
write_sync() {
  target="$1"
  cat > "$target" <<'SYNC'
#!/bin/sh
# nestbox-gateway-sync — bring this network gateway in step with its control plane: pull the peer
# list of its own overlay, push back what the tunnel really does, keep the overlay container up.
# Run by a timer every 15 seconds (ADR 0072); safe to run by hand. `--selftest` checks the peer and
# status formats with a fixture and needs no network; `--status` prints them for this gateway.
set -eu

DIR=/opt/nestbox-gateway

# One line per peer in a peers.conf: name, public key, allowed addresses, TAB separated. A peer
# without a key or without addresses is left out, so a half-written download cannot apply a
# tunnel that points nowhere.
peers_summary() {
  awk -F' = ' '
    /^# / { name = substr($0, 3); next }
    /^\[Peer\]/ { key = ""; next }
    /^PublicKey/ { key = $2; next }
    /^AllowedIPs/ { if (key != "" && $2 != "") printf "%s\t%s\t%s\n", (name == "" ? key : name), key, $2; next }
  ' "$1"
}

# A `wg show <if> dump` joined to the names of its peers: name, public key, the last handshake as a
# unix time (0 = never), bytes received, bytes sent. The control plane re-reads the same dump fields
# itself; this line is what the operator's log and `--status` show.
status_rows() {
  awk -F '\t' '
    FILENAME == ARGV[1] {
      if ($0 ~ /^# /) name = substr($0, 3)
      else if ($0 ~ /^PublicKey = /) key = substr($0, 13)
      else if ($0 ~ /^AllowedIPs = /) { if (key != "") names[key] = name; key = "" }
      next
    }
    FNR == 1 { next }
    NF >= 7 {
      who = ($1 in names) ? names[$1] : $1
      printf "%s\t%s\t%s\t%s\t%s\n", who, $1, $5, $6, $7
    }
  ' "$1" "$2"
}

selftest() {
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  key1="AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA="
  key2="BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB="
  cat > "$tmp/peers.conf" <<PEERS
# Written by the control plane. Do not edit: the next join rewrites it.

# berlin-1
[Peer]
PublicKey = $key1
AllowedIPs = 10.77.7.2/32

# berlin-2
[Peer]
PublicKey = $key2
AllowedIPs = 10.77.7.3/32
Endpoint = 198.51.100.7:51821
PersistentKeepalive = 25
PEERS
  {
    printf 'ccccccccccccccccccccccccccccccccccccccccccc=\tprivate\t51821\toff\n'
    printf '%s\t(none)\t198.51.100.9:51821\t10.77.7.2/32\t1700000000\t120\t340\t25\n' "$key1"
    printf '%s\t(none)\t(none)\t10.77.7.3/32\t0\t0\t0\toff\n' "$key2"
  } > "$tmp/status.tsv"
  want_peers="$(printf 'berlin-1\t%s\t10.77.7.2/32\nberlin-2\t%s\t10.77.7.3/32' "$key1" "$key2")"
  want_status="$(printf 'berlin-1\t%s\t1700000000\t120\t340\nberlin-2\t%s\t0\t0\t0' "$key1" "$key2")"
  got_peers="$(peers_summary "$tmp/peers.conf")"
  got_status="$(status_rows "$tmp/peers.conf" "$tmp/status.tsv")"
  if [ "$got_peers" != "$want_peers" ]; then
    echo "FAIL peers_summary; got:" >&2
    printf '%s\n' "$got_peers" >&2
    exit 1
  fi
  if [ "$got_status" != "$want_status" ]; then
    echo "FAIL status_rows; got:" >&2
    printf '%s\n' "$got_status" >&2
    exit 1
  fi
  echo "ok peers_summary: 2 named peers, the endpoint and keepalive of the second one ignored"
  echo "ok status_rows: 2 rows, a peer that never handshook at 0"
}

if [ "${1:-}" = "--selftest" ]; then
  selftest
  exit 0
fi

cd "$DIR"
# shellcheck source=/dev/null
. ./.env
TOKEN="$(cat secrets/node-token)"
PEERS="$DIR/overlay/peers.conf"
STATUS="$DIR/overlay/status.tsv"

case "${1:-}" in
  --status)
    if [ -s "$PEERS" ] && [ -s "$STATUS" ]; then
      status_rows "$PEERS" "$STATUS" |
        awk -F '\t' -v now="$(date +%s)" '{ age = ($3 > 0) ? now - $3 : -1; printf "%s\t%s\t%s\t%s\n", $1, (age < 0 ? "never" : age "s"), $4, $5 }'
    else
      echo "gateway status: no peer list or no dump yet" >&2
      exit 1
    fi
    exit 0
    ;;
  "") ;;
  *)
    echo "usage: nestbox-gateway-sync [--status|--selftest]" >&2
    exit 2
    ;;
esac

TMP="$PEERS.download"
if curl -fsS -m 20 -H "Authorization: Bearer $TOKEN" -H "x-nestbox-node: $NODE_ID" \
     "$CONTROL_OVERLAY/api/v1/gateway/peers" -o "$TMP" && [ -s "$TMP" ]; then
  if ! cmp -s "$TMP" "$PEERS"; then
    # Renamed inside the same directory: the hub never reads half a peer list.
    mv "$TMP" "$PEERS"
    chmod 644 "$PEERS"
    echo "gateway peers: $(peers_summary "$PEERS" | awk 'END { print NR }') peer(s) applied"
  fi
  rm -f "$TMP"
else
  # A gateway that cannot reach the control plane keeps the peer list it has: that is the safe
  # direction, because the nodes behind it stay reachable.
  rm -f "$TMP"
  echo "gateway peers: the control plane did not answer; keeping the list we have" >&2
fi

if [ -s "$STATUS" ]; then
  # The public half of this gateway's own overlay key travels with the dump: it is how the control
  # plane learns the key it has to hand to the nodes that dial this gateway. The private half never
  # leaves the machine.
  KEY="$(cat "$DIR/overlay/hub.pub" 2>/dev/null || true)"
  # `x-nestbox-lan-address` is this gateway's address in the LAN it fronts, so the control plane
  # can join a LAN-attached node without an operator typing it. Empty on a tunnel-only gateway.
  if ! curl -fsS -m 20 -X POST -H "Authorization: Bearer $TOKEN" -H "x-nestbox-node: $NODE_ID" \
       -H 'content-type: text/plain' -H "x-nestbox-wg-public-key: ${KEY}" \
       -H "x-nestbox-lan-address: ${GATEWAY_LAN_ADDRESS:-}" \
       --data-binary "@$STATUS" -o /dev/null "$CONTROL_OVERLAY/api/v1/gateway/status"; then
    echo "gateway status: the control plane did not take the dump" >&2
  fi
fi

if [ -f docker-compose.yml ]; then
  docker compose --env-file .env up -d
fi
SYNC
  chmod 0755 "$target"
}

if [ "${1:-}" = "--selftest" ]; then
  tmp="$(mktemp -d)"
  trap 'rm -rf "$tmp"' EXIT
  write_sync "$tmp/nestbox-gateway-sync"
  sh "$tmp/nestbox-gateway-sync" --selftest
  exit 0
fi

[ "$(id -u)" = 0 ] || { echo "Run this as root (sudo)." >&2; exit 1; }

# Every value below is required: a default for any of them would be a guess. A gateway that came up
# with a wrong overlay address or hub address is far harder to debug than a script that refused to
# start.
for name in NB_NODE_NAME NB_OVERLAY_IP NB_HUB_PUBLIC_KEY NB_HUB_IP NB_REGISTRY \
            NB_CONTROL_URL NB_NODE_TOKEN NB_NODE_ID NB_ENVIRONMENT_ID NB_COMPOSE_B64 \
            NB_HUB_IMAGE; do
  eval "value=\${$name-}"
  [ -n "$value" ] || {
    echo "apply.sh: $name is not set. It comes from the join answer of the control plane." >&2
    exit 1
  }
done

# The image this gateway's overlay hub runs. The control plane names one explicit reference
# (tag or digest), so this package carries no floating tag of its own: the same gateway comes up
# on the same image tomorrow (N1).
HUB_IMAGE=$NB_HUB_IMAGE

# Which side dials decides the shape of this gateway's own tunnel to the control plane, exactly as
# it does for every other node.
LISTEN_PORT=${NB_LISTEN_PORT:-}
HUB_ENDPOINT=${NB_HUB_ENDPOINT:-}
if [ -n "$LISTEN_PORT" ]; then
  case "$LISTEN_PORT" in
    *[!0-9]*) echo "apply.sh: NB_LISTEN_PORT must be a number, not '$LISTEN_PORT'." >&2; exit 1 ;;
  esac
else
  [ -n "$HUB_ENDPOINT" ] || {
    echo "apply.sh: NB_HUB_ENDPOINT is empty and NB_LISTEN_PORT is not set; one of the two decides which side dials." >&2
    exit 1
  }
fi

# The egress lock of the gateway itself. A gateway always joins `exit_local` (N1). It is the
# meeting point its nodes leave through, so a full tunnel on the gateway would send every one of
# them through the control plane, and it would move the default route out from under the nodes'
# own return path. A token that asks for anything else is refused here instead of being
# installed and discovered on the first packet.
EGRESS_LOCK=exit_local
if [ "${NB_EGRESS_LOCK:-exit_local}" != exit_local ]; then
  echo "apply.sh: a gateway always joins 'exit_local', not '${NB_EGRESS_LOCK}'. A full tunnel on a gateway would send every node behind it through the control plane." >&2
  exit 1
fi

# The overlay this gateway hubs. The join answer carries the gateway's own address in it; the /24
# follows from that address unless the control plane names one.
GATEWAY_CIDR=${NB_GATEWAY_CIDR:-}
if [ -z "$GATEWAY_CIDR" ]; then
  case "$NB_OVERLAY_IP" in
    *.*.*.*) GATEWAY_CIDR="${NB_OVERLAY_IP%.*}.0/24" ;;
    *) echo "apply.sh: NB_OVERLAY_IP '$NB_OVERLAY_IP' is not an address; pass NB_GATEWAY_CIDR too." >&2; exit 1 ;;
  esac
fi
case "$GATEWAY_CIDR" in
  */*) ;;
  *) echo "apply.sh: NB_GATEWAY_CIDR must carry a prefix length, e.g. 10.77.7.0/24, not '$GATEWAY_CIDR'." >&2; exit 1 ;;
esac

GATEWAY_WG_PORT=${NB_GATEWAY_PORT:-51821}
case "$GATEWAY_WG_PORT" in
  *[!0-9]*) echo "apply.sh: NB_GATEWAY_PORT must be a number, not '$GATEWAY_WG_PORT'." >&2; exit 1 ;;
esac
GATEWAY_HEALTH_PORT=${NB_GATEWAY_HEALTH_PORT:-9190}
case "$GATEWAY_HEALTH_PORT" in
  *[!0-9]*) echo "apply.sh: NB_GATEWAY_HEALTH_PORT must be a number, not '$GATEWAY_HEALTH_PORT'." >&2; exit 1 ;;
esac
# Both sockets are on this host, in the same network namespace: the tunnel up and the overlay down.
# WireGuard binds its port on every address, so the two numbers must differ.
if [ -n "$LISTEN_PORT" ] && [ "$LISTEN_PORT" = "$GATEWAY_WG_PORT" ]; then
  echo "apply.sh: NB_LISTEN_PORT and NB_GATEWAY_PORT are both $LISTEN_PORT; this gateway would bind one UDP port twice. Give the control plane's tunnel or the overlay a different port." >&2
  exit 1
fi

# The LANs behind the gateway, space or comma separated. Empty is the normal case for a gateway
# that only hubs WireGuard nodes.
GATEWAY_LAN_CIDRS=$(printf '%s' "${NB_GATEWAY_LAN_CIDRS:-}" | tr ',' ' ')
GATEWAY_LAN_IF=${NB_GATEWAY_LAN_IF:-}
if [ -z "$GATEWAY_LAN_IF" ] && [ -n "$GATEWAY_LAN_CIDRS" ]; then
  # shellcheck disable=SC2086 # a space-separated list is the join answer's shape
  for cidr in $GATEWAY_LAN_CIDRS; do
    net="${cidr%/*}"
    case "$net" in
      *.*.*.*) prefix="${net%.*}." ;;
      *) continue ;;
    esac
    # The interface that carries a directly connected route for that LAN.
    GATEWAY_LAN_IF=$(ip -o -4 route show | awk -v p="$prefix" 'index($1, p) == 1 && $2 == "dev" { print $3; exit }')
    [ -n "$GATEWAY_LAN_IF" ] && break
  done
  if [ -z "$GATEWAY_LAN_IF" ]; then
    echo "apply.sh: none of the LANs ($GATEWAY_LAN_CIDRS) is directly attached here; the gateway will route into the tunnels only. Pass NB_GATEWAY_LAN_IF to name the interface." >&2
  fi
fi
# This gateway's own address in that LAN: the address a LAN-attached node routes 10.77.0.1
# through and the only source its runner accepts on port 9000. The control plane learns it from
# the status push, so an operator does not have to type a value the machine already knows.
GATEWAY_LAN_ADDRESS=${NB_LAN_ADDRESS:-}
if [ -z "$GATEWAY_LAN_ADDRESS" ] && [ -n "$GATEWAY_LAN_IF" ]; then
  GATEWAY_LAN_ADDRESS=$(ip -o -4 addr show dev "$GATEWAY_LAN_IF" 2>/dev/null \
    | awk 'NR == 1 { sub(/\/.*/, "", $4); print $4 }')
fi

[ -s /etc/wireguard/nb0.key ] || {
  echo "apply.sh: /etc/wireguard/nb0.key is missing. Run prepare.sh on this machine first." >&2
  exit 1
}

step "Bringing up this gateway's tunnel to the control plane"
mkdir -p "$DIR/secrets" "$DIR/overlay" /etc/wireguard /etc/nestbox
printf '%s\n' "$NB_HUB_IP" > /etc/nestbox/hub-ip

{
  printf '[Interface]\n'
  printf 'Address = %s/32\n' "$NB_OVERLAY_IP"
  printf 'PrivateKey = %s\n' "$(cat /etc/wireguard/nb0.key)"
  if [ -n "$LISTEN_PORT" ]; then
    printf 'ListenPort = %s\n' "$LISTEN_PORT"
  fi
  printf '\n[Peer]\n'
  printf 'PublicKey = %s\n' "$NB_HUB_PUBLIC_KEY"
  if [ -n "$LISTEN_PORT" ]; then
    # The control plane dials this gateway, so the peer carries no Endpoint: the address is learned
    # from the first handshake that arrives.
    printf 'AllowedIPs = %s/32\n' "$NB_HUB_IP"
  else
    printf 'Endpoint = %s\n' "$HUB_ENDPOINT"
    printf 'AllowedIPs = %s/32\n' "$NB_HUB_IP"
    printf 'PersistentKeepalive = 25\n'
  fi
} > /etc/wireguard/nb0.conf
chmod 600 /etc/wireguard/nb0.conf

if [ -n "$LISTEN_PORT" ] && command -v iptables >/dev/null 2>&1; then
  # A closed port is a gateway the control plane can never dial: open the one port, once, and leave
  # the rest of the firewall to whoever set the machine up.
  iptables -C INPUT -p udp --dport "$LISTEN_PORT" -j ACCEPT 2>/dev/null \
    || iptables -I INPUT 1 -p udp --dport "$LISTEN_PORT" -j ACCEPT
fi

systemctl enable wg-quick@nb0 >/dev/null 2>&1 || true
wg-quick down nb0 >/dev/null 2>&1 || true
wg-quick up nb0
WAIT=20
HINT="Is UDP ${HUB_ENDPOINT##*:} open between this machine and the control plane?"
if [ -n "$LISTEN_PORT" ]; then
  WAIT=60
  HINT="Is UDP $LISTEN_PORT reachable from the control plane, and is the port open on this machine?"
fi
for _ in $(seq 1 "$WAIT"); do ping -c1 -W1 "$NB_HUB_IP" >/dev/null 2>&1 && break; sleep 1; done
ping -c1 -W2 "$NB_HUB_IP" >/dev/null 2>&1 || {
  echo "The tunnel is up but $NB_HUB_IP does not answer. $HINT" >&2
  exit 1
}

step "Letting Docker pull the overlay hub image from the registry ($NB_REGISTRY)"
CHANGED=$(python3 - "$NB_REGISTRY" <<'PY'
import json, os, sys
path = "/etc/docker/daemon.json"
conf = json.load(open(path)) if os.path.exists(path) and os.path.getsize(path) else {}
reg = conf.setdefault("insecure-registries", [])
if sys.argv[1] in reg:
    print("same")
else:
    reg.append(sys.argv[1])
    os.makedirs("/etc/docker", exist_ok=True)
    json.dump(conf, open(path, "w"), indent=2)
    print("changed")
PY
)
if [ "$CHANGED" = changed ]; then systemctl restart docker; sleep 3; fi

step "Writing this gateway's files"
printf '%s' "$NB_NODE_TOKEN" > "$DIR/secrets/node-token"
# Root only: nothing in the gateway package reads this file but the host's own sync timer, which
# runs as root. A gateway that could be read by another local account is a credential copied.
chmod 600 "$DIR/secrets/node-token"
chmod 755 "$DIR" "$DIR/secrets" "$DIR/overlay"
{
  printf 'REGISTRY=%s\n' "$NB_REGISTRY"
  printf 'HUB_IMAGE=%s\n' "$HUB_IMAGE"
  printf 'GATEWAY_DIR=%s\n' "$DIR"
  printf 'GATEWAY_OVERLAY_IP=%s\n' "$NB_OVERLAY_IP"
  printf 'GATEWAY_CIDR=%s\n' "$GATEWAY_CIDR"
  printf 'GATEWAY_WG_PORT=%s\n' "$GATEWAY_WG_PORT"
  printf 'GATEWAY_WG_IF=nb-hub\n'
  printf 'GATEWAY_UPLINK_IF=nb0\n'
  printf 'GATEWAY_HEALTH_PORT=%s\n' "$GATEWAY_HEALTH_PORT"
  # Empty on purpose: the overlay hub reads the default route itself, so a later change of the
  # gateway's own exit does not leave a stale interface name behind.
  printf 'GATEWAY_EXIT_IF=%s\n' "${NB_GATEWAY_EXIT_IF:-}"
  printf 'GATEWAY_LAN_CIDRS="%s"\n' "$GATEWAY_LAN_CIDRS"
  printf 'GATEWAY_LAN_IF=%s\n' "$GATEWAY_LAN_IF"
  printf 'GATEWAY_LAN_ADDRESS=%s\n' "$GATEWAY_LAN_ADDRESS"
  printf 'HUB_IP=%s\n' "$NB_HUB_IP"
  printf 'CONTROL_OVERLAY=%s\n' "$NB_CONTROL_URL"
  printf 'CONTROL_HOST=%s\n' "$(python3 -c 'import sys,urllib.parse as u; p=u.urlparse(sys.argv[1]); print(p.hostname)' "$NB_CONTROL_URL")"
  printf 'CONTROL_PORT=%s\n' "$(python3 -c 'import sys,urllib.parse as u; p=u.urlparse(sys.argv[1]); print(p.port or 80)' "$NB_CONTROL_URL")"
  printf 'NODE_ID=%s\n' "$NB_NODE_ID"
  printf 'NODE_NAME=%s\n' "$NB_NODE_NAME"
  printf 'ENVIRONMENT_ID=%s\n' "$NB_ENVIRONMENT_ID"
} > "$DIR/.env"
printf '%s' "$NB_COMPOSE_B64" | base64 -d > "$DIR/docker-compose.yml"

step "Installing the gateway's own egress lock"
cat > /usr/local/bin/nestbox-gateway-lock <<'LOCK'
#!/bin/sh
# nestbox-gateway-lock — where this gateway's own traffic leaves.
#
#   strict      the gateway is itself a full tunnel: everything it sends exits through the control
#               plane, and the nodes behind it therefore leave there too.
#   exit_local  the split tunnel: only the overlay goes through the control plane, everything else
#               leaves at this machine. This is what a gateway always joins with: its own uplink is
#               where the nodes behind it leave, so a full tunnel here would carry every one of
#               them through the control plane (N1). The script still knows `strict` because an
#               operator may set it by hand; the join never asks for it.
#
# There is no DOCKER-USER rule here, unlike on a node: a gateway runs no sandboxes, so there is no
# container whose traffic could bypass the tunnel.
set -eu

want="${1-}"
conf=/etc/wireguard/nb0.conf

case "$want" in
  strict|exit_local) ;;
  *) echo "usage: nestbox-gateway-lock strict|exit_local" >&2; exit 2 ;;
esac

hub_ip="$(cat /etc/nestbox/hub-ip 2>/dev/null || echo 10.77.0.1)"

case "$want" in
  strict)
    sed -i 's|^AllowedIPs = .*|AllowedIPs = 0.0.0.0/0|' "$conf"
    grep -q '^DNS' "$conf" || sed -i '/^\[Interface\]/a DNS = 1.1.1.1' "$conf"
    ;;
  exit_local)
    sed -i "s|^AllowedIPs = .*|AllowedIPs = ${hub_ip}/32|" "$conf"
    sed -i '/^DNS = /d' "$conf"
    ;;
esac
wg-quick down nb0 2>/dev/null || true
wg-quick up nb0
echo "$want" > /etc/nestbox/egress-lock
# Where the nodes behind this gateway leave, in one line an operator can read back: a strict
# gateway sends them up its own tunnel to the control plane, an `exit_local` gateway out of its
# own WAN. The node page of a strict node shows that exit as measured by the node itself (G09).
case "$want" in
  strict) echo "egress lock: strict (its nodes exit through the control plane)" ;;
  *) echo "egress lock: exit_local (its nodes exit at this gateway's own uplink)" ;;
esac

# The overlay hub decides from the default route where a strict node's traffic leaves, so it has to
# look again after the route changed.
if [ -f /opt/nestbox-gateway/docker-compose.yml ]; then
  ( cd /opt/nestbox-gateway && docker compose --env-file .env restart overlay-hub >/dev/null 2>&1 ) || true
fi
LOCK
chmod 755 /usr/local/bin/nestbox-gateway-lock

step "Installing the sync timer (peers in, tunnel status out, every 15 s)"
write_sync /usr/local/bin/nestbox-gateway-sync
cat > /etc/systemd/system/nestbox-gateway-sync.service <<'UNIT'
[Unit]
Description=Bring this Nestbox network gateway in step with its control plane
After=network-online.target docker.service wg-quick@nb0.service
[Service]
Type=oneshot
ExecStart=/usr/local/bin/nestbox-gateway-sync
UNIT
cat > /etc/systemd/system/nestbox-gateway-sync.timer <<'UNIT'
[Unit]
Description=Nestbox network gateway sync every 15 seconds
[Timer]
OnBootSec=30s
OnUnitActiveSec=15s
AccuracySec=1s
[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload

step "Applying the gateway's egress lock ($EGRESS_LOCK)"
nestbox-gateway-lock "$EGRESS_LOCK"

step "Pulling the overlay hub image and starting the overlay"
cd "$DIR"
docker compose --env-file .env pull
docker compose --env-file .env up -d
for _ in $(seq 1 30); do
  curl -fsS "http://$NB_OVERLAY_IP:$GATEWAY_HEALTH_PORT/healthz" >/dev/null 2>&1 && break
  sleep 2
done
curl -fsS "http://$NB_OVERLAY_IP:$GATEWAY_HEALTH_PORT/healthz" || {
  echo "The gateway's overlay did not come up; see: docker compose -f $DIR/docker-compose.yml logs" >&2
  exit 1
}

step "Handing the peer list over and telling the control plane this gateway's key"
nestbox-gateway-sync || echo "the first sync did not finish; the timer repeats it in 15 seconds" >&2
systemctl enable --now nestbox-gateway-sync.timer >/dev/null 2>&1 || true

step "Done. This machine is network gateway '$NB_NODE_NAME'."
echo "NESTBOX_GATEWAY_PUBLIC_KEY=$(cat "$DIR/overlay/hub.pub" 2>/dev/null || true)"
