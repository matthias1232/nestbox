#!/usr/bin/env bash
# Install the intentionally headless Nestbox Node Agent on an existing Ubuntu worker.
# The Master endpoint is supplied by NESTBOX_MASTER_URL so this script never guesses a route.
set -euo pipefail

ROLE=""
TOKEN=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    --role) ROLE="${2:?missing role}"; shift 2 ;;
    --enrollment-token) TOKEN="${2:?missing enrollment token}"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

[ -n "$ROLE" ] || { echo "--role is required" >&2; exit 2; }
[ -n "$TOKEN" ] || { echo "--enrollment-token is required" >&2; exit 2; }
[ -n "${NESTBOX_MASTER_URL:-}" ] || {
  echo "Set NESTBOX_MASTER_URL to the Nestbox Master URL before installing the node agent." >&2
  exit 2
}

install -d -m 0750 /etc/nestbox
cat >/etc/nestbox/node-agent.env <<EOF
NESTBOX_MASTER_URL=${NESTBOX_MASTER_URL}
NESTBOX_NODE_ROLE=${ROLE}
NESTBOX_ENROLLMENT_TOKEN=${TOKEN}
EOF
chmod 0600 /etc/nestbox/node-agent.env

install -m 0750 scripts/node-agent.py /usr/local/bin/nestbox-node-agent
install -m 0750 scripts/privacy-egress-hook.py /usr/local/bin/nestbox-privacy-egress-hook

cat >/etc/systemd/system/nestbox-node-agent.service <<'EOF'
[Unit]
Description=Nestbox headless node agent
After=network-online.target docker.service
Wants=network-online.target

[Service]
Type=simple
EnvironmentFile=/etc/nestbox/node-agent.env
ExecStart=/usr/bin/python3 /usr/local/bin/nestbox-node-agent
Restart=always
RestartSec=5

[Install]
WantedBy=multi-user.target
EOF
systemctl daemon-reload
systemctl enable --now nestbox-node-agent.service
