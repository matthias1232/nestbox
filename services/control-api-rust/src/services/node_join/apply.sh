#!/bin/sh
# Nestbox node apply, the second half of a join. Run as root on a machine that `prepare.sh` has
# prepared, with the facts from the join answer in the environment:
#
#   NB_NODE_NAME=box-1 NB_OVERLAY_IP=10.77.1.2 NB_HUB_PUBLIC_KEY=... sh apply.sh
#
# It brings up the tunnel to the control plane, applies the egress lock, writes the node's
# secrets and its compose file, and starts the runner and the egress proxy. Every fact arrives as
# an `NB_*` variable: nothing is looked up here and nothing is asked, so the same script serves
# the join script the control plane hands out and a "connect by IP" run over SSH. Running it
# again with the same values is safe; it rewrites the files and restarts the containers.
set -eu

DIR=/opt/nestbox-node

step() { printf '\033[1m==> %s\033[0m\n' "$*"; }

[ "$(id -u)" = 0 ] || { echo "Run this as root (sudo)." >&2; exit 1; }

# Every value below is required: a default for any of them would be a guess. A node that came up
# with a wrong registry or overlay address is far harder to debug than a script that refused to
# start.
for name in NB_NODE_NAME NB_OVERLAY_IP NB_HUB_PUBLIC_KEY NB_HUB_IP NB_REGISTRY \
            NB_CONTROL_URL NB_NODE_TOKEN NB_NODE_ID NB_ENVIRONMENT_ID NB_EGRESS_LOCK \
            NB_COMPOSE_B64; do
  eval "value=\${$name-}"
  [ -n "$value" ] || {
    echo "apply.sh: $name is not set. It comes from the join answer of the control plane." >&2
    exit 1
  }
done

# The four fields of ADR 0072. An older control plane does not send them, and the defaults
# below are exactly what a node did before they existed.
ROLE=${NB_ROLE:-sandbox}
ATTACH=${NB_ATTACH:-wireguard}
SSH_PATH=${NB_SSH_PATH:-via_gateway}
GATEWAY_NAME=${NB_GATEWAY_NAME:-hub}
LAN_ADDRESS=${NB_LAN_ADDRESS:-}
GATEWAY_LAN_IP=${NB_GATEWAY_LAN_IP:-}
LISTEN_PORT=${NB_LISTEN_PORT:-}
DIRECTION=${NB_DIAL_DIRECTION:-}
if [ -z "$DIRECTION" ]; then
  # The old way of saying it: a node that listens was dialled by the other side.
  if [ -n "$LISTEN_PORT" ]; then DIRECTION=gateway_dials; else DIRECTION=node_dials; fi
fi
HUB_ENDPOINT=${NB_HUB_ENDPOINT:-}

case "$ROLE" in
  sandbox|model|gateway|all) ;;
  *) echo "apply.sh: NB_ROLE must be 'sandbox', 'model', 'gateway' or 'all', not '$ROLE'." >&2; exit 1 ;;
esac
case "$ATTACH" in
  wireguard|lan) ;;
  *) echo "apply.sh: NB_ATTACH must be 'wireguard' or 'lan', not '$ATTACH'." >&2; exit 1 ;;
esac
case "$DIRECTION" in
  node_dials|gateway_dials) ;;
  *) echo "apply.sh: NB_DIAL_DIRECTION must be 'node_dials' or 'gateway_dials', not '$DIRECTION'." >&2; exit 1 ;;
esac
case "$SSH_PATH" in
  via_gateway|direct) ;;
  *) echo "apply.sh: NB_SSH_PATH must be 'via_gateway' or 'direct', not '$SSH_PATH'." >&2; exit 1 ;;
esac

if [ "$ATTACH" = wireguard ]; then
  if [ "$DIRECTION" = gateway_dials ]; then
    case "$LISTEN_PORT" in
      ''|*[!0-9]*) echo "apply.sh: a gateway-dialled node needs a numeric NB_LISTEN_PORT, not '$LISTEN_PORT'." >&2; exit 1 ;;
    esac
  else
    [ -n "$HUB_ENDPOINT" ] || {
      echo "apply.sh: NB_HUB_ENDPOINT is empty; a node that dials needs the address to dial." >&2
      exit 1
    }
  fi
else
  [ -n "$LAN_ADDRESS" ] || { echo "apply.sh: a LAN-attached node needs NB_LAN_ADDRESS." >&2; exit 1; }
fi

case "$NB_EGRESS_LOCK" in
  strict|exit_local) ;;
  *) echo "apply.sh: NB_EGRESS_LOCK must be 'strict' or 'exit_local', not '$NB_EGRESS_LOCK'." >&2; exit 1 ;;
esac

# The gateway's address in this LAN. The control plane sends it when it knows it. When it does
# not, this machine answers: on a LAN-attached node the default route is the router that also
# reaches the hub — the gateway itself on its own LAN, the appliance on the appliance's LAN.
if [ "$ATTACH" = lan ] && [ -z "$GATEWAY_LAN_IP" ]; then
  GATEWAY_LAN_IP=$(ip route show default 2>/dev/null | awk '$1 == "default" {print $3; exit}')
  [ -n "$GATEWAY_LAN_IP" ] || {
    echo "apply.sh: no gateway LAN address. The control plane named none and this machine has no default route to read one from." >&2
    exit 1
  }
  echo "The control plane did not name the gateway's LAN address; using this machine's default route: $GATEWAY_LAN_IP"
fi

if [ "$ATTACH" = wireguard ]; then
  [ -s /etc/wireguard/nb0.key ] || {
    echo "apply.sh: /etc/wireguard/nb0.key is missing. Run prepare.sh on this machine first." >&2
    exit 1
  }
fi

step "Connecting this node to its gateway ($GATEWAY_NAME, $ATTACH, $DIRECTION)"
mkdir -p "$DIR/secrets" /etc/wireguard /etc/nestbox
# The lock reads these back: the hub's address for a split tunnel, the attachment and the
# gateway's LAN address for a LAN node, and the WAN interface for the kill switch. The default
# route is still untouched here, so it is the right moment to note where this machine left
# before any lock changed it — `exit_local` restores exactly that line (G09).
printf '%s\n' "$NB_HUB_IP" > /etc/nestbox/hub-ip
printf '%s\n' "$ATTACH" > /etc/nestbox/attach
printf '%s\n' "$GATEWAY_LAN_IP" > /etc/nestbox/gateway-lan-ip
if [ ! -s /etc/nestbox/wan ]; then
  wan="$(ip route show default | awk '$1 == "default" {print $5; exit}')"
  if [ -n "$wan" ]; then printf '%s\n' "$wan" > /etc/nestbox/wan; fi
fi
if [ ! -s /etc/nestbox/default-route ]; then
  ip route show default 2>/dev/null | head -1 > /etc/nestbox/default-route || true
fi

if [ "$ATTACH" = wireguard ]; then
  if [ -n "${NB_WG_CONF_B64:-}" ]; then
    # The control plane rendered this from the same four fields for every install path.
    # The private key is the one thing it never saw: the placeholder is filled in here.
    printf '%s' "$NB_WG_CONF_B64" | base64 -d \
      | sed "s|__NB_PRIVATE_KEY__|$(cat /etc/wireguard/nb0.key)|" > /etc/wireguard/nb0.conf
  else
    # A control plane from before ADR 0072: build the split tunnel it used to build.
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
        # The gateway dials this node, so the peer carries no Endpoint: the address is learned
        # from the first handshake that arrives. That is what makes a machine behind CGNAT or a
        # rented box with no reachable UDP port a node at all.
        printf 'AllowedIPs = %s/32\n' "$NB_HUB_IP"
      else
        printf 'Endpoint = %s\n' "$HUB_ENDPOINT"
        printf 'AllowedIPs = %s/32\n' "$NB_HUB_IP"
        printf 'PersistentKeepalive = 25\n'
      fi
    } > /etc/wireguard/nb0.conf
  fi
  chmod 600 /etc/wireguard/nb0.conf
  # What a split tunnel must route: the gateway and the control plane. Remembered here so the
  # lock can go back from a full tunnel without cutting the gateway out of the path.
  grep '^AllowedIPs = ' /etc/wireguard/nb0.conf | head -1 | sed 's/^AllowedIPs = //' > /etc/nestbox/split-allowed

  if [ "$DIRECTION" = gateway_dials ] && command -v iptables >/dev/null 2>&1; then
    # A closed port is a node its gateway can never dial: open the one port, once, and leave the
    # rest of the firewall to whoever set the machine up.
    iptables -C INPUT -p udp --dport "$LISTEN_PORT" -j ACCEPT 2>/dev/null \
      || iptables -I INPUT -p udp --dport "$LISTEN_PORT" -j ACCEPT
  fi

  systemctl enable wg-quick@nb0 >/dev/null 2>&1 || true
  wg-quick down nb0 >/dev/null 2>&1 || true
  wg-quick up nb0
  # A node that dials is reachable within a second. A dialled node answers only after the other
  # side has tried, so it waits longer.
  WAIT=20
  HINT="Is UDP ${HUB_ENDPOINT##*:} open between this machine and its gateway?"
  if [ "$DIRECTION" = gateway_dials ]; then
    WAIT=60
    HINT="Is UDP $LISTEN_PORT reachable from the gateway, and is the port open on this machine?"
  fi
  for _ in $(seq 1 "$WAIT"); do ping -c1 -W1 "$NB_HUB_IP" >/dev/null 2>&1 && break; sleep 1; done
  ping -c1 -W2 "$NB_HUB_IP" >/dev/null 2>&1 || {
    echo "The tunnel is up but $NB_HUB_IP does not answer. $HINT" >&2
    exit 1
  }
else
  # LAN attach: no WireGuard on this node. The hub is reached through the gateway's LAN
  # address, and the runner is reachable on this LAN only from the gateway.
  ip route replace "$NB_HUB_IP/32" via "$GATEWAY_LAN_IP"
  if command -v iptables >/dev/null 2>&1; then
    # One chain, rebuilt on every run, so a changed gateway address cannot leave an old
    # ACCEPT behind. Port 9000 is the runner: only the gateway may open it, and the chain
    # makes that a rule instead of a hope about where the runner binds.
    LAN_CHAIN=NB-LAN-IN
    iptables -N "$LAN_CHAIN" 2>/dev/null || true
    iptables -F "$LAN_CHAIN"
    iptables -C INPUT -j "$LAN_CHAIN" 2>/dev/null || iptables -I INPUT 1 -j "$LAN_CHAIN"
    iptables -A "$LAN_CHAIN" -p tcp --dport 9000 -s "$GATEWAY_LAN_IP" -j ACCEPT
    iptables -A "$LAN_CHAIN" -p tcp --dport 9000 -j DROP
  fi
  for _ in $(seq 1 20); do ping -c1 -W1 "$NB_HUB_IP" >/dev/null 2>&1 && break; sleep 1; done
  ping -c1 -W2 "$NB_HUB_IP" >/dev/null 2>&1 || {
    echo "The route to $NB_HUB_IP via $GATEWAY_LAN_IP does not work; is the gateway in this LAN?" >&2
    exit 1
  }
fi

step "Letting Docker pull from the control plane's registry ($NB_REGISTRY)"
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

step "Writing the node's files"
printf '%s' "$NB_NODE_TOKEN" > "$DIR/secrets/node-token"
chmod 644 "$DIR/secrets/node-token"
mkdir -p "$DIR/secrets/proxy" "$DIR/state" /var/lib/nestbox/persistent /var/lib/nestbox/backups /var/lib/nestbox/egress
if [ ! -s "$DIR/secrets/proxy/egress-ca.key" ]; then
  openssl req -x509 -newkey rsa:2048 -nodes -days 3650 -subj "/CN=Nestbox node CA ($NB_NODE_NAME)" \
    -keyout "$DIR/secrets/proxy/egress-ca.key" -out "$DIR/secrets/proxy/egress-ca.crt" >/dev/null 2>&1
fi
cp "$DIR/secrets/node-token" "$DIR/secrets/proxy/node-token"
chmod 644 "$DIR/secrets/proxy/"*
# The proxy and the runner run as their own users; they must be able to walk to these files.
# (The umask of prepare.sh keeps the WireGuard key private, which is the one file that must stay so.)
chmod 755 "$DIR" "$DIR/secrets" "$DIR/secrets/proxy"
# What the role starts: a gateway has no runner, a model node has no egress proxy (ADR 0072).
case "$ROLE" in
  gateway) PROFILES="" ;;
  model) PROFILES="model" ;;
  *) PROFILES="sandbox" ;;
esac
# The runner, the forward range and the published sandbox ports bind to this address: the
# overlay, or the LAN address on a node that has no tunnel.
if [ "$ATTACH" = lan ]; then BIND_ADDRESS=$LAN_ADDRESS; else BIND_ADDRESS=$NB_OVERLAY_IP; fi
printf '%s\n' "$SSH_PATH" > /etc/nestbox/ssh-path
printf '%s\n' "$GATEWAY_NAME" > /etc/nestbox/gateway-name
cat > "$DIR/.env" <<ENV
REGISTRY=$NB_REGISTRY
OVERLAY_IP=$BIND_ADDRESS
LAN_ADDRESS=$LAN_ADDRESS
GATEWAY_LAN_IP=$GATEWAY_LAN_IP
GATEWAY_NAME=$GATEWAY_NAME
NODE_ROLE=$ROLE
NODE_ATTACH=$ATTACH
NODE_DIAL_DIRECTION=$DIRECTION
COMPOSE_PROFILES=$PROFILES
HUB_IP=$NB_HUB_IP
CONTROL_OVERLAY=$NB_CONTROL_URL
CONTROL_HOST=$(python3 -c 'import sys,urllib.parse as u; p=u.urlparse(sys.argv[1]); print(p.hostname)' "$NB_CONTROL_URL")
CONTROL_PORT=$(python3 -c 'import sys,urllib.parse as u; p=u.urlparse(sys.argv[1]); print(p.port or 80)' "$NB_CONTROL_URL")
NODE_ID=$NB_NODE_ID
NODE_NAME=$NB_NODE_NAME
ENVIRONMENT_ID=$NB_ENVIRONMENT_ID
NODE_DIR=$DIR
ENV
printf '%s' "$NB_COMPOSE_B64" | base64 -d > "$DIR/docker-compose.yml"

step "Installing the egress lock"
cat > /usr/local/bin/nestbox-node-lock <<'LOCK'
#!/bin/sh
# nestbox-node-lock — set where this node's traffic leaves and what a sandbox can reach.
#
#   strict      everything leaves through *this node's gateway*, not necessarily the control
#               plane: the tunnel's peer is the gateway, and a gateway may itself exit locally or
#               through the hub. On a tunnel node that is a full WireGuard tunnel (AllowedIPs
#               0.0.0.0/0) plus a kill switch that stops a container from bypassing it on the
#               WAN interface. On a LAN-attached node there is no tunnel to switch: the default
#               route goes via the gateway's LAN address, and that route is the only way out.
#   exit_local  the split tunnel of today: only the gateway and the control plane go through the
#               tunnel, the internet is reached from this machine. On a LAN node the default
#               route is put back exactly as it was before a lock changed it.
#
# Written by the node's apply script; the sync timer runs it when the control plane asks for a
# different value. It is a script and not a long-running service because it changes one file, one
# route or one iptables rule — and a half-applied lock is worse than a visible failure.
#
# No lock cuts the way back into the machine: a connection that was opened from outside is
# marked on the WAN and its replies are routed through the table that still knows the WAN. A
# `strict` install therefore does not lose the SSH session that is installing it (N1).
set -eu

want="${1-}"
conf=/etc/wireguard/nb0.conf

case "$want" in
  strict|exit_local) ;;
  *) echo "usage: nestbox-node-lock strict|exit_local" >&2; exit 2 ;;
esac

mkdir -p /etc/nestbox
attach="$(cat /etc/nestbox/attach 2>/dev/null || echo wireguard)"

# --- The WAN interface and the way back for connections opened from outside -------------------
# The WAN interface the lock covers. Once a full tunnel is up the default route is the tunnel
# itself, so the first non-tunnel answer is remembered and reused from then on.
wan="$(ip route show default | awk '$1 == "default" && $5 != "nb0" {print $5; exit}')"
if [ -n "$wan" ]; then
  printf '%s\n' "$wan" > /etc/nestbox/wan
else
  wan="$(cat /etc/nestbox/wan 2>/dev/null || true)"
fi

# A full tunnel moves the default route into nb0, and the reply to a session that was opened
# from outside (the SSH login that installs this node, an operator's shell) would follow it into
# the tunnel and never reach the client. That is how a `strict` join used to strand the machine
# it was installing (N1). So the connection is marked when it arrives on the WAN, the mark is
# put back on every packet of it, and one routing rule sends marked packets through the table
# that still knows the WAN. wg-quick's own rules sit further down the list, so they never see
# these packets, and the tunnel's transport keeps its own mark.
MARK=0x4e42
MARK_RULE=100
INBOUND_CHAIN=NB-INBOUND
REPLY_CHAIN=NB-REPLY

mark_inbound() {
  [ -n "$wan" ] || return 0
  command -v iptables >/dev/null 2>&1 || return 0
  # Rebuilt every time: a changed WAN interface must not leave a rule that marks the wrong one.
  iptables -t mangle -N "$INBOUND_CHAIN" 2>/dev/null || true
  iptables -t mangle -F "$INBOUND_CHAIN"
  iptables -t mangle -A "$INBOUND_CHAIN" -i "$wan" -m conntrack --ctstate NEW \
    -j CONNMARK --set-mark "$MARK"
  iptables -t mangle -A "$INBOUND_CHAIN" -i "$wan" -m connmark --mark "$MARK" \
    -j CONNMARK --restore-mark
  iptables -t mangle -N "$REPLY_CHAIN" 2>/dev/null || true
  iptables -t mangle -F "$REPLY_CHAIN"
  iptables -t mangle -A "$REPLY_CHAIN" -m connmark --mark "$MARK" -j CONNMARK --restore-mark
  iptables -t mangle -C PREROUTING -j "$INBOUND_CHAIN" 2>/dev/null \
    || iptables -t mangle -I PREROUTING 1 -j "$INBOUND_CHAIN"
  # A reply is generated on this machine, not forwarded, so its mark is put back in OUTPUT: the
  # kernel re-routes a packet whose mark changed, and the rule below then reads the WAN's table.
  iptables -t mangle -C OUTPUT -j "$REPLY_CHAIN" 2>/dev/null \
    || iptables -t mangle -I OUTPUT 1 -j "$REPLY_CHAIN"
  ip rule show 2>/dev/null | grep -q "fwmark $MARK lookup main" \
    || ip rule add fwmark "$MARK" lookup main priority "$MARK_RULE"
}

unmark_inbound() {
  command -v iptables >/dev/null 2>&1 || return 0
  iptables -t mangle -D PREROUTING -j "$INBOUND_CHAIN" 2>/dev/null || true
  iptables -t mangle -D OUTPUT -j "$REPLY_CHAIN" 2>/dev/null || true
  iptables -t mangle -F "$INBOUND_CHAIN" 2>/dev/null || true
  iptables -t mangle -X "$INBOUND_CHAIN" 2>/dev/null || true
  iptables -t mangle -F "$REPLY_CHAIN" 2>/dev/null || true
  iptables -t mangle -X "$REPLY_CHAIN" 2>/dev/null || true
  while ip rule del fwmark "$MARK" lookup main priority "$MARK_RULE" 2>/dev/null; do :; done
}

# --- LAN attach: the gateway is the way out, so its address is the lock -----------------------
if [ "$attach" = lan ]; then
  # No tunnel here, so no reply can be pulled into one. A node that changed its attachment
  # keeps none of the marks a tunnel needed.
  unmark_inbound
  gateway="$(cat /etc/nestbox/gateway-lan-ip 2>/dev/null || true)"
  [ -n "$gateway" ] || {
    echo "nestbox-node-lock: no gateway LAN address is known; cannot set the route." >&2
    exit 1
  }
  case "$want" in
    strict)
      # One default route, and it points at the gateway. A LAN node has no tunnel whose loss
      # could be detected, so the route itself is the promise: every packet, container or not,
      # leaves through the gateway or does not leave at all. That is the kill switch here.
      ip route replace default via "$gateway"
      echo "egress lock: strict (default route via $gateway, the gateway's LAN address)"
      ;;
    exit_local)
      # The route this machine had before Nestbox touched it. `via`, `dev` and `metric` are the
      # attributes `ip route replace` takes back; a DHCP `expires` in the saved line is not.
      saved="$(head -1 /etc/nestbox/default-route 2>/dev/null || true)"
      set -- $saved
      restore=""
      while [ $# -gt 0 ]; do
        case "$1" in
          via|dev|metric)
            if [ $# -ge 2 ]; then restore="$restore $1 $2"; shift 2; else shift; fi
            ;;
          *) shift ;;
        esac
      done
      if [ -n "$restore" ]; then
        # shellcheck disable=SC2086 # the attributes are the point of the loop above
        ip route replace default $restore
      else
        ip route del default via "$gateway" 2>/dev/null || true
      fi
      echo "egress lock: exit_local (this machine's own route)"
      ;;
  esac
  echo "$want" > /etc/nestbox/egress-lock
  exit 0
fi

# --- WireGuard attach: one tunnel to the gateway, and a kill switch for what it must carry -----
# The gateway's overlay address, remembered by the apply script; 10.77.0.1 is the hub's default.
hub_ip="$(cat /etc/nestbox/hub-ip 2>/dev/null || echo 10.77.0.1)"
# The addresses a split tunnel routes. On a gateway-attached node this is the gateway and the
# control plane, not the control plane alone.
split_allowed="$(cat /etc/nestbox/split-allowed 2>/dev/null || echo "${hub_ip}/32")"

case "$want" in
  strict)
    # Full tunnel: everything leaves through the gateway. wg-quick installs the fwmark rules, so
    # its own packets to the gateway still go out of the WAN instead of back into the tunnel.
    # The way back for connections opened from outside goes in first, so the very session that
    # runs this keeps its answers while the default route moves (N1).
    mark_inbound
    sed -i 's|^AllowedIPs = .*|AllowedIPs = 0.0.0.0/0|' "$conf"
    grep -q '^DNS' "$conf" || sed -i '/^\[Interface\]/a DNS = 1.1.1.1' "$conf"
    wg-quick down nb0 2>/dev/null || true; wg-quick up nb0
    # Kill switch for containers: nothing forwarded out of the WAN interface. Host processes
    # (image pulls, model downloads) follow the default route, which is now the tunnel. The
    # WireGuard transport itself is host traffic and keeps its way out of the WAN.
    if [ -n "$wan" ]; then
      if ! iptables -C DOCKER-USER -o "$wan" -j REJECT 2>/dev/null; then
        iptables -I DOCKER-USER -o "$wan" -j REJECT || {
          echo "nestbox-node-lock: cannot add the kill switch; is Docker running?" >&2
          exit 1
        }
      fi
      # A connection that came in from the WAN is answered, not killed: the mark it carries is
      # the one thing this switch lets back out. Inserted above the REJECT on the first run.
      iptables -C DOCKER-USER -m connmark --mark "$MARK" -j RETURN 2>/dev/null \
        || iptables -I DOCKER-USER 1 -m connmark --mark "$MARK" -j RETURN
    else
      echo "nestbox-node-lock: no WAN interface found; the container kill switch is not in place" >&2
    fi
    ;;
  exit_local)
    unmark_inbound
    sed -i "s|^AllowedIPs = .*|AllowedIPs = ${split_allowed}|" "$conf"
    sed -i '/^DNS = /d' "$conf"
    wg-quick down nb0 2>/dev/null || true; wg-quick up nb0
    if [ -n "$wan" ]; then
      iptables -D DOCKER-USER -o "$wan" -j REJECT 2>/dev/null || true
      iptables -D DOCKER-USER -m connmark --mark "$MARK" -j RETURN 2>/dev/null || true
    fi
    ;;
esac

echo "$want" > /etc/nestbox/egress-lock
echo "egress lock: $want (gateway ${hub_ip}, wan ${wan:-unknown})"
LOCK
chmod 755 /usr/local/bin/nestbox-node-lock

step "Installing the exit-address reporter"
cat > /usr/local/bin/nestbox-node-exit-ip <<'EXITIP'
#!/bin/sh
# nestbox-node-exit-ip — the address this node's traffic has on the outside, measured here and
# reported to the control plane (G09).
#
# It is measured by the machine, not by the console: the browser's address is the browser's, and
# the control plane's is the control plane's. A strict node therefore reports its gateway's exit,
# a LAN-attached node the exit its gateway's LAN uses, and an `exit_local` node its own.
#
# The answer must be an IP literal. A captive portal that answers a request with a login page must
# not become "this node's address"; the last good value is kept instead. A failure is not an
# error: the timer runs again in five minutes, and the page shows the last measurement with its age.
set -eu
DIR=/opt/nestbox-node
cd "$DIR"
# shellcheck source=/dev/null
. ./.env
URL=${EXIT_IP_URL:-https://api.ipify.org}
ip="$(curl -fsS -m 10 "$URL" 2>/dev/null | tr -d '\r\n' | cut -c1-64 || true)"
case "$ip" in
  ''|*[!0-9a-fA-F:.]*)
    echo "exit ip: no usable answer from $URL; keeping the last value" >&2
    exit 0
    ;;
esac
if curl -fsS -m 20 -X POST -H "Authorization: Bearer $(cat secrets/node-token)" \
     -H "x-nestbox-node: $NODE_ID" -H 'content-type: text/plain' \
     --data-binary "$ip" -o /dev/null "$CONTROL_OVERLAY/api/v1/node/exit-ip"; then
  echo "exit ip: $ip"
else
  echo "exit ip: the control plane did not take it" >&2
fi
EXITIP
chmod 755 /usr/local/bin/nestbox-node-exit-ip

step "Installing the sync timer (the node follows the control plane's version and its lock)"
cat > /usr/local/bin/nestbox-node-sync <<'SYNC'
#!/bin/sh
# nestbox-node-sync — bring this node in step with its control plane: the compose file, the
# images, and the egress lock the control plane wants. Run by a timer; safe to run by hand.
set -eu
DIR=/opt/nestbox-node
cd "$DIR"
. ./.env

# A node installed before the roles existed has no COMPOSE_PROFILES in its .env. Without this
# default its runner would stop the first time this script applies the profile-aware package,
# which is the opposite of what an upgrade should do.
if [ -z "${COMPOSE_PROFILES+x}" ]; then
  case "${NODE_ROLE:-sandbox}" in
    gateway) COMPOSE_PROFILES="" ;;
    model) COMPOSE_PROFILES=model ;;
    *) COMPOSE_PROFILES=sandbox ;;
  esac
fi
export COMPOSE_PROFILES

TMP=$(mktemp)
if curl -fsS -m 20 -H "Authorization: Bearer $(cat secrets/node-token)" -H "x-nestbox-node: $NODE_ID" \
     "$CONTROL_OVERLAY/api/v1/node/compose" -o "$TMP" && [ -s "$TMP" ]; then
  if ! cmp -s "$TMP" docker-compose.yml; then cp "$TMP" docker-compose.yml; echo "node package updated"; fi
fi
rm -f "$TMP"

# The lock the control plane wants, applied only when it differs from what is on this machine.
# A node that cannot reach the control plane keeps the lock it has, which is the safe direction.
LOCK_JSON=$(curl -fsS -m 20 -H "Authorization: Bearer $(cat secrets/node-token)" -H "x-nestbox-node: $NODE_ID" \
  "$CONTROL_OVERLAY/api/v1/node/egress-lock" 2>/dev/null || true)
WANT=$(printf '%s' "$LOCK_JSON" | python3 -c 'import json,sys
text = sys.stdin.read().strip()
print((json.loads(text).get("lock") or "") if text else "")' 2>/dev/null || true)
CURRENT=$(cat /etc/nestbox/egress-lock 2>/dev/null || true)
if [ -n "$WANT" ] && [ "$WANT" != "$CURRENT" ]; then
  nestbox-node-lock "$WANT" || echo "egress lock '$WANT' could not be applied" >&2
fi

# A staged move to another gateway (ADR 0072, section 3). The control plane hands out the
# new gateway and the new address; this machine makes the new tunnel key, applies it and
# reports what happened. A handshake that does not arrive restores the configuration this
# node had, so a failed move never leaves it between two gateways.
ATTACH=$(mktemp)
if curl -fsS -m 20 -H "Authorization: Bearer $(cat secrets/node-token)" -H "x-nestbox-node: $NODE_ID" \
     "$CONTROL_OVERLAY/api/v1/node/attachment" -o "$ATTACH" 2>/dev/null && [ -s "$ATTACH" ]; then
  if ! python3 - "$ATTACH" "$DIR" "$CONTROL_OVERLAY" "$NODE_ID" <<'PY'
import json
import os
import shutil
import subprocess
import sys
import time
import urllib.request

attachment_path, directory, control, node_id = sys.argv[1:5]
# `/etc` on a node. `NB_MOVE_STATE_ROOT` moves that root into a throw-away directory: the test
# in `node_join_service.rs` runs this very program without root and without touching a machine
# (N1). On a node the variable is unset and every path below is what it always was.
root = os.environ.get("NB_MOVE_STATE_ROOT", "")
conf = root + "/etc/wireguard/nb0.conf"
keyfile = root + "/etc/wireguard/nb0.key"
env_path = os.path.join(directory, ".env")
hub_file = root + "/etc/nestbox/hub-ip"
split_file = root + "/etc/nestbox/split-allowed"
marker = root + "/etc/nestbox/move-id"
failed_marker = root + "/etc/nestbox/move-failed"
backup_dir = root + "/etc/nestbox/move-backup"
files = {
    "nb0.conf": conf,
    "nb0.key": keyfile,
    "env": env_path,
    "hub-ip": hub_file,
    "split-allowed": split_file,
}


def log(message):
    print("gateway move: " + message)


def read(path):
    try:
        with open(path) as handle:
            return handle.read().strip()
    except OSError:
        return ""


def run(*command, **kwargs):
    result = subprocess.run(command, capture_output=True, text=True, **kwargs)
    if result.returncode != 0:
        raise RuntimeError((result.stderr or result.stdout).strip() or " ".join(command))
    return result.stdout.strip()


def try_run(*command):
    # One argument per word, like `run`: a caller that passed a list here made subprocess raise
    # `TypeError`, which is not an `OSError`, so it escaped the guard and killed the rest of the
    # move — no `applied` and no `failed` report ever reached the control plane (G11, N1).
    try:
        return subprocess.run(command, capture_output=True)
    except OSError:
        return None


def env_value(name):
    for line in read(env_path).splitlines():
        if line.startswith(name + "="):
            return line.split("=", 1)[1]
    return ""


def write_env(values):
    lines = []
    seen = set()
    for line in read(env_path).splitlines():
        key = line.split("=", 1)[0] if "=" in line else ""
        if key in values:
            lines.append(key + "=" + values[key])
            seen.add(key)
        else:
            lines.append(line)
    for key, value in values.items():
        if key not in seen:
            lines.append(key + "=" + value)
    temp = env_path + ".move.tmp"
    with open(temp, "w") as handle:
        handle.write("\n".join(lines) + "\n")
    os.replace(temp, env_path)


def report(move_id, state, public_key=None, reason=None):
    body = {"move_id": move_id, "state": state}
    if public_key:
        body["public_key"] = public_key
    if reason:
        body["reason"] = reason[:300]
    token = read(os.path.join(directory, "secrets", "node-token"))
    request = urllib.request.Request(
        control + "/api/v1/node/attachment",
        data=json.dumps(body).encode(),
        headers={
            "Content-Type": "application/json",
            "Authorization": "Bearer " + token,
            "x-nestbox-node": node_id,
        },
        method="POST",
    )
    try:
        with urllib.request.urlopen(request, timeout=15) as response:
            response.read()
        return True
    except Exception as error:
        print("gateway move: the report did not reach the control plane: %s" % error, file=sys.stderr)
        return False


def backup():
    if os.path.isdir(backup_dir):
        return
    os.makedirs(backup_dir, mode=0o700, exist_ok=True)
    for name, source in files.items():
        if os.path.exists(source):
            shutil.copy2(source, os.path.join(backup_dir, name))


def restore():
    if not os.path.isdir(backup_dir):
        return False
    for name, target in files.items():
        saved = os.path.join(backup_dir, name)
        if os.path.exists(saved):
            shutil.copy2(saved, target)
    subprocess.run(["wg-quick", "down", "nb0"], capture_output=True)
    if os.path.exists(conf):
        subprocess.run(["wg-quick", "up", "nb0"], capture_output=True)
    try_run("nestbox-node-lock", read(root + "/etc/nestbox/egress-lock") or "strict")
    shutil.rmtree(backup_dir, ignore_errors=True)
    for path in (marker, failed_marker):
        if os.path.exists(path):
            os.remove(path)
    return True


def apply(move, move_id):
    gateway = move.get("gateway") or {}
    if not gateway.get("public_key"):
        raise RuntimeError("the new gateway has no WireGuard key yet")
    if move.get("dial_direction") == "node_dials" and not gateway.get("endpoint"):
        raise RuntimeError("the new gateway has no endpoint to dial")
    backup()
    private = run("wg", "genkey")
    public = run("wg", "pubkey", input=private + "\n")
    with open(keyfile, "w") as handle:
        handle.write(private + "\n")
    os.chmod(keyfile, 0o600)
    lines = [
        "[Interface]",
        "Address = %s/32" % move["overlay_ip"],
        "PrivateKey = %s" % private,
    ]
    if move.get("listen_port"):
        lines.append("ListenPort = %s" % move["listen_port"])
    lines += ["", "[Peer]", "PublicKey = %s" % gateway["public_key"]]
    if move.get("dial_direction") == "gateway_dials":
        lines.append("AllowedIPs = %s/32" % gateway["overlay_ip"])
    else:
        lines += [
            "Endpoint = %s" % gateway["endpoint"],
            "AllowedIPs = %s/32" % gateway["overlay_ip"],
            "PersistentKeepalive = 25",
        ]
    with open(conf, "w") as handle:
        handle.write("\n".join(lines) + "\n")
    os.chmod(conf, 0o600)
    write_env({
        "OVERLAY_IP": move["overlay_ip"],
        "HUB_IP": gateway["overlay_ip"],
        "GATEWAY_NAME": gateway["name"],
        "GATEWAY_LAN_IP": "",
        "NODE_ATTACH": "wireguard",
        "NODE_DIAL_DIRECTION": move.get("dial_direction") or "node_dials",
    })
    with open(hub_file, "w") as handle:
        handle.write(gateway["overlay_ip"] + "\n")
    split = "%s/32, %s/32" % (gateway["overlay_ip"], answer.get("control_ip") or "10.77.0.1")
    with open(split_file, "w") as handle:
        handle.write(split + "\n")
    # The target gateway can only add the peer after this report, so it goes before the
    # tunnel changes: a node that cannot report its key must not cut the tunnel it has.
    if not report(move_id, "key", public_key=public):
        raise RuntimeError("the new key did not reach the control plane")
    subprocess.run(["wg-quick", "down", "nb0"], capture_output=True)
    run("wg-quick", "up", "nb0")
    reachable = False
    for _ in range(60):
        if subprocess.run(["ping", "-c1", "-W1", gateway["overlay_ip"]], capture_output=True).returncode == 0:
            reachable = True
            break
        time.sleep(1)
    if not reachable:
        restore()
        report(move_id, "failed", reason="the new gateway did not answer within 60 seconds")
        with open(failed_marker, "w") as handle:
            handle.write(move_id + "\n")
        log("the new gateway did not answer; restored the previous configuration")
        return
    with open(marker, "w") as handle:
        handle.write(move_id + "\n")
    try_run("nestbox-node-lock", read(root + "/etc/nestbox/egress-lock") or "strict")
    report(move_id, "applied", public_key=public)
    log("tunnel is up on '%s'; waiting for the control plane to commit" % gateway.get("name"))


with open(attachment_path) as handle:
    answer = json.load(handle)

marker_id = read(marker)
failed_id = read(failed_marker)
move = answer.get("move")
last = answer.get("last_move") or {}
current = answer.get("gateway") or {}

if isinstance(move, dict) and move.get("id"):
    move_id = str(move["id"])
    state = move.get("state")
    if state in ("staged", "applied"):
        if move.get("expired"):
            if restore():
                log("the move deadline passed; restored the previous gateway")
            report(move_id, "failed", reason="the move deadline passed")
        elif failed_id == move_id:
            report(move_id, "failed", reason="this node could not reach the new gateway")
        elif marker_id == move_id:
            pass
        else:
            try:
                apply(move, move_id)
            except Exception as error:
                if os.path.isdir(backup_dir):
                    restore()
                if os.path.exists(marker):
                    os.remove(marker)
                with open(failed_marker, "w") as handle:
                    handle.write(move_id + "\n")
                report(move_id, "failed", reason=str(error)[:200])
                print("gateway move: %s" % error, file=sys.stderr)
    elif state in ("rolled_back", "failed"):
        if restore():
            log("the move was undone; restored the previous gateway")
        elif failed_id == move_id and os.path.exists(failed_marker):
            os.remove(failed_marker)
    elif state == "committed":
        shutil.rmtree(backup_dir, ignore_errors=True)
        for path in (marker, failed_marker):
            if os.path.exists(path):
                os.remove(path)
else:
    if marker_id:
        if last.get("id") == marker_id and last.get("state") == "committed":
            shutil.rmtree(backup_dir, ignore_errors=True)
            if os.path.exists(marker):
                os.remove(marker)
        elif last.get("id") == marker_id and last.get("state") in ("rolled_back", "failed"):
            restore()
        elif current.get("overlay_ip") and current.get("overlay_ip") == env_value("HUB_IP"):
            # The control plane names the gateway this node already runs: the move committed
            # and only the marker is stale.
            shutil.rmtree(backup_dir, ignore_errors=True)
            if os.path.exists(marker):
                os.remove(marker)
        else:
            restore()
PY
  then echo "the gateway move could not be applied; keeping this node where it was" >&2
  fi
fi
rm -f "$ATTACH"
# Where this node leaves, after the lock has settled. Best effort: a node without internet keeps
# the last value the control plane has.
nestbox-node-exit-ip 2>/dev/null || true

docker compose --env-file .env pull -q
docker compose --env-file .env up -d
SYNC
chmod 755 /usr/local/bin/nestbox-node-sync
cat > /etc/systemd/system/nestbox-node-sync.service <<'UNIT'
[Unit]
Description=Bring this Nestbox node in step with its control plane
After=network-online.target docker.service wg-quick@nb0.service
[Service]
Type=oneshot
ExecStart=/usr/local/bin/nestbox-node-sync
UNIT
cat > /etc/systemd/system/nestbox-node-sync.timer <<'UNIT'
[Unit]
Description=Nestbox node sync every five minutes
[Timer]
OnBootSec=2min
OnUnitActiveSec=5min
[Install]
WantedBy=timers.target
UNIT
systemctl daemon-reload
systemctl enable --now nestbox-node-sync.timer >/dev/null 2>&1 || true

step "Applying the egress lock ($NB_EGRESS_LOCK)"
# The same command on both attachments: on a tunnel node it brings the full or split tunnel up,
# on a LAN node it moves (strict) or restores (exit_local) the default route through the gateway.
# Docker has to be running for the DOCKER-USER chain the kill switch lives in, and prepare.sh
# started it. This runs before the first pull on purpose: the images then come through the lock's
# path instead of around it.
nestbox-node-lock "$NB_EGRESS_LOCK"

step "Pulling and starting the $ROLE package"
cd "$DIR"
docker compose --env-file .env pull
docker compose --env-file .env up -d
if [ "$ROLE" != gateway ]; then
  for _ in $(seq 1 30); do curl -fsS "http://$BIND_ADDRESS:9000/healthz" >/dev/null 2>&1 && break; sleep 2; done
  curl -fsS "http://$BIND_ADDRESS:9000/healthz" >/dev/null 2>&1 || {
    echo "The runner did not come up; see: docker compose -f $DIR/docker-compose.yml logs" >&2
    exit 1
  }
fi
# Measure where this node leaves now that everything is up, so the node page has a value from
# the first minute instead of after the first timer run.
nestbox-node-exit-ip || true
step "Done. This machine is node '$NB_NODE_NAME' ($ROLE). It shows up online in the console within a minute."
