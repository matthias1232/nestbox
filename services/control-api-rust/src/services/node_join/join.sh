#!/usr/bin/env bash
# Nestbox node join. Run as root on the machine that should become a node:
#   curl -fsSL "__CONTROL_URL__/api/v1/join/__TOKEN__/script" | sudo bash
#
# What it does, in order: prepares the machine (packages, Docker, this machine's WireGuard key),
# trades the one-time token for an identity, brings up the tunnel to the control plane, applies
# the egress lock, and starts the node's runner and egress proxy from images the control plane
# serves. It is safe to run again: the token is single-use, so a second run stops with a clear
# message instead of making a second node.
#
# It is three pieces in one file. The control plane pastes the prepare half in place of the
# prepare marker and the apply half in place of the apply marker; the middleware below turns the
# join answer into the NB_* variables the apply half reads, so the same apply half runs a join
# and a "connect by IP" over SSH. Keep the two markers on their own line.
#
# Never write the marker tokens themselves in a comment: the control plane replaces every
# occurrence, and a replaced marker inside a comment splices a whole script into it, leaving the
# rest of the line as code (`and: command not found`, measured 2026-11-06).
#
# The NB_* variables below are read by the apply half, which is spliced into this file after
# the join answer; shellcheck cannot see across that seam, so the unused-variable check is off
# for the whole file.
# shellcheck disable=SC2034
set -euo pipefail

CONTROL="__CONTROL_URL__"
TOKEN="__TOKEN__"

say() { printf '\033[1m==> %s\033[0m\n' "$*"; }
need_root() { [ "$(id -u)" = 0 ] || { echo "Run this as root (sudo bash)." >&2; exit 1; }; }
need_root

__PREPARE__

PUB=$(wg pubkey < /etc/wireguard/nb0.key)

say "Joining the control plane"
# A LAN-attached node has no tunnel: the control plane stores this address so the route to
# the hub can be made. The first address of the default interface is the best guess; an
# operator can correct it in the console.
LAN_ADDRESS=$(hostname -I 2>/dev/null | tr ' ' '\n' | awk '/^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$/ { print; exit }')
REQUEST=$(python3 - "$PUB" "$(hostname)" "$LAN_ADDRESS" <<'PY'
import json, sys
print(json.dumps({"public_key": sys.argv[1], "hostname": sys.argv[2], "lan_address": sys.argv[3] or None}))
PY
)
ANSWER=$(curl -fsS -X POST -H 'content-type: application/json' -d "$REQUEST" "$CONTROL/api/v1/join/$TOKEN") || {
  echo "The control plane refused the join. The link is single-use and expires; ask for a new one." >&2
  exit 1
}
field() { python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$1" <<<"$ANSWER"; }
# A field an older control plane does not answer reads as empty, and the apply half keeps
# today's behaviour for it.
opt() { python3 -c 'import json,sys
value = json.load(sys.stdin).get(sys.argv[1])
print("" if value is None else value)' "$1" <<<"$ANSWER"; }

# The join answer, in the names the apply half reads. Nothing is parsed twice: a field that is
# missing here is a control plane that does not answer the shape this script was built for.
# Exported: the apply half runs detached (`setsid`), so it only sees the exported
# environment. An unexported NB_NODE_NAME made the first detached run fail with
# "NB_NODE_NAME is not set" (measured 2026-11-06).
set -a
NB_NODE_NAME=$(field node_name)
NB_OVERLAY_IP=$(field overlay_ip)
NB_HUB_PUBLIC_KEY=$(field hub_public_key)
NB_HUB_ENDPOINT=$(field hub_endpoint)
NB_HUB_IP=$(field hub_ip)
NB_REGISTRY=$(field registry)
NB_CONTROL_URL=$(field control_url)
NB_NODE_TOKEN=$(field node_token)
NB_NODE_ID=$(field node_id)
NB_ENVIRONMENT_ID=$(field environment_id)
# The four fields of ADR 0072. Each falls back to what a node did before they existed, so an
# older control plane, or a token issued before the upgrade, installs exactly as it used to.
NB_ROLE=$(opt role);                    NB_ROLE=${NB_ROLE:-sandbox}
NB_ATTACH=$(opt attach);                NB_ATTACH=${NB_ATTACH:-wireguard}
NB_DIAL_DIRECTION=$(opt dial_direction); NB_DIAL_DIRECTION=${NB_DIAL_DIRECTION:-node_dials}
NB_SSH_PATH=$(opt ssh_path);            NB_SSH_PATH=${NB_SSH_PATH:-via_gateway}
NB_GATEWAY_NAME=$(opt gateway_name);    NB_GATEWAY_NAME=${NB_GATEWAY_NAME:-hub}
# Where this node's traffic leaves. The choice travels in the token, so the wizard and the
# installed node cannot disagree. A control plane that has never heard of the field answers
# nothing; a node that is not told otherwise keeps the split tunnel it always had, so an old
# control plane still works. A gateway is not a preference: its own uplink is where the nodes
# behind it leave, so a full tunnel on it would send every one of them through the control
# plane (ADR 0072; N1). The role is therefore read before the lock.
if [ "$NB_ROLE" = gateway ]; then
  NB_EGRESS_LOCK=exit_local
else
  NB_EGRESS_LOCK=$(python3 -c 'import json,sys
lock = json.load(sys.stdin).get("egress_lock") or "exit_local"
print(lock if lock in ("strict", "exit_local") else "exit_local")' <<<"$ANSWER")
fi
# The public half of this node's admin key. Exported like everything else, because the apply
# half runs detached: the key step reads it from the environment and, without this line, it
# found nothing and exited 0 doing nothing (regression since 7f12af7; N1).
NB_ADMIN_PUBKEY=$(opt admin_public_key)
# The overlay-hub image a gateway runs. The control plane names one reference, so the gateway
# package carries no floating tag of its own; the gateway apply half refuses to run without it.
NB_HUB_IMAGE=$(opt hub_image)
NB_GATEWAY_LAN_IP=$(opt gateway_lan_ip)
# The LANs the gateway fronts, comma separated for the gateway package's own rules. A node
# ignores it; an older control plane answers nothing and the gateway keeps its tunnel-only case.
NB_GATEWAY_LAN_CIDRS=$(python3 -c 'import json,sys
value = json.load(sys.stdin).get("gateway_lan_cidrs") or []
print(",".join(value) if isinstance(value, list) else value)' <<<"$ANSWER")
NB_LAN_ADDRESS=$(opt lan_address);      NB_LAN_ADDRESS=${NB_LAN_ADDRESS:-$LAN_ADDRESS}
NB_LISTEN_PORT=$(opt listen_port)
# The tunnel is rendered by the control plane, with a placeholder where the private key goes:
# one renderer for the join script, cloud-init, a rented machine and connect-by-IP.
NB_WG_CONF=$(opt wireguard_config)
NB_WG_CONF_B64=$(printf '%s' "$NB_WG_CONF" | base64 | tr -d '\n')
COMPOSE_TEXT=$(cat <<'COMPOSE'
__COMPOSE__
COMPOSE
)
NB_COMPOSE_B64=$(printf '%s' "$COMPOSE_TEXT" | base64 | tr -d '\n')
set +a

__APPLY__
