#!/bin/sh
# Nestbox network gateway preparation, the first half of a gateway join (ADR 0072). Run as root on
# the machine that should become a gateway:
#   sh prepare.sh            (the join script runs this part itself)
#
# It is the node preparation plus what a machine that routes for other nodes needs: forwarding on
# the host, and a directory of its own for the overlay it will hub. What it does not install is a
# sandbox runner: a gateway runs no sandboxes at all.
#
# It prints exactly one machine-readable line, `NESTBOX_PUBKEY=<key>`, so the caller never has to
# parse prose. Running it twice is safe: an existing key is reused, so a half-installed machine can
# be finished with `apply.sh` alone.
set -eu

DIR=/opt/nestbox-gateway

step() { printf '\033[1m==> %s\033[0m\n' "$*"; }

[ "$(id -u)" = 0 ] || { echo "Run this as root (sudo)." >&2; exit 1; }

step "Installing the packages a gateway needs"
export DEBIAN_FRONTEND=noninteractive
# iproute2 and iptables are what the tunnel, the forwarding rules and the gateway's own overlay use,
# and ping is not part of a minimal Debian: wireguard-tools alone does not bring them in on every
# image. python3 edits `/etc/docker/daemon.json` for the registry, exactly as the node preparation
# does, because a hand-written merge of that file is a way to lose somebody else's setting.
# `passwd` brings useradd and `sudo` the sudoers check: the admin account below needs both.
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq
  apt-get install -y -qq wireguard-tools iproute2 iptables iputils-ping python3 curl ca-certificates passwd sudo >/dev/null
else
  for tool in wg ip iptables ping python3 curl; do
    command -v "$tool" >/dev/null 2>&1 || { echo "Install '$tool' first; this installer knows apt only." >&2; exit 1; }
  done
fi

step "Installing Docker"
if ! command -v docker >/dev/null 2>&1; then
  curl -fsSL https://get.docker.com | sh >/dev/null
fi
systemctl enable --now docker >/dev/null 2>&1 || true

step "Turning on forwarding"
# A gateway is the router of its own overlay. The overlay-hub container warns when the host has this
# off and cannot change it from inside; here it can, and it survives a reboot.
if [ -w /proc/sys/net/ipv4/ip_forward ] && [ "$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null || echo 0)" != "1" ]; then
  sysctl -w net.ipv4.ip_forward=1 >/dev/null 2>&1 || true
fi
if [ "$(cat /proc/sys/net/ipv4/ip_forward 2>/dev/null || echo 1)" != "1" ]; then
  printf 'net.ipv4.ip_forward=1\n' > /etc/sysctl.d/99-nestbox-gateway.conf
  echo "prepare.sh: forwarding is off; wrote /etc/sysctl.d/99-nestbox-gateway.conf. Apply it and reboot or run: sysctl -w net.ipv4.ip_forward=1" >&2
fi

step "Making this gateway's WireGuard key"
# The key of the tunnel to the control plane. The key of the overlay this gateway hubs is made by
# the overlay-hub container itself, in the directory below, and never leaves the machine either.
# The umask keeps both 0600 whatever the file mode of the day is.
umask 077
mkdir -p "$DIR/secrets" "$DIR/overlay" /etc/wireguard
[ -s /etc/wireguard/nb0.key ] || wg genkey > /etc/wireguard/nb0.key

step "Preparing the nestbox-admin account"
# The same account a node gets, for the same reason: it is how an administrator — and this control
# plane, when it jumps through the gateway to reach a node behind it — logs in. It is a key and no
# password. Without it the join's key step fails on a gateway that everything else installed (N1).
if ! id -u nestbox-admin >/dev/null 2>&1; then
  command -v useradd >/dev/null 2>&1 || {
    echo "prepare.sh needs useradd (package 'passwd') to make the nestbox-admin account." >&2
    exit 1
  }
  useradd --create-home --shell /bin/bash --comment "Nestbox admin" nestbox-admin
fi
# A locked password, not a random one: `!` never matches, so only the key gets in.
passwd -l nestbox-admin >/dev/null 2>&1 || usermod -p '!' nestbox-admin
ADMIN_HOME=/home/nestbox-admin
install -d -m 700 -o nestbox-admin -g nestbox-admin "$ADMIN_HOME/.ssh"
if [ ! -e "$ADMIN_HOME/.ssh/authorized_keys" ]; then
  : > "$ADMIN_HOME/.ssh/authorized_keys"
fi
chown -R nestbox-admin:nestbox-admin "$ADMIN_HOME/.ssh"
chmod 600 "$ADMIN_HOME/.ssh/authorized_keys"
# The one rule an operator needs when the control plane is unreachable: sudo without a password,
# checked with visudo before it is trusted, and removed again if it does not parse.
SUDOERS=/etc/sudoers.d/nestbox-admin
printf '%s\n' 'nestbox-admin ALL=(ALL) NOPASSWD:ALL' > "$SUDOERS"
chmod 440 "$SUDOERS"
if command -v visudo >/dev/null 2>&1 && ! visudo -cf "$SUDOERS" >/dev/null 2>&1; then
  rm -f "$SUDOERS"
  echo "The sudoers rule for nestbox-admin did not parse; it was removed." >&2
  exit 1
fi

echo "NESTBOX_PUBKEY=$(wg pubkey < /etc/wireguard/nb0.key)"
