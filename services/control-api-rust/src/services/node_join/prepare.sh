#!/bin/sh
# Nestbox node preparation, the first half of a join. Run as root on the machine that should
# become a node:
#   sh prepare.sh            (join.sh runs this part itself)
#
# It installs what a node needs (WireGuard tools, python3, curl, openssl, Docker) and makes this
# machine's WireGuard key if there is none yet, then prints exactly one machine-readable line,
# `NESTBOX_PUBKEY=<key>`, so the caller never has to parse prose. Running it twice is safe: an
# existing key is reused, so a half-installed machine can be finished with `apply.sh` alone.
set -eu

DIR=/opt/nestbox-node

step() { printf '\033[1m==> %s\033[0m\n' "$*"; }

[ "$(id -u)" = 0 ] || { echo "Run this as root (sudo)." >&2; exit 1; }

step "Installing the packages a node needs"
export DEBIAN_FRONTEND=noninteractive
# iproute2 and iptables are what the egress lock and the tunnel readiness check use, and ping is
# not part of a minimal Debian: wireguard-tools alone does not bring them in on every image.
if command -v apt-get >/dev/null 2>&1; then
  apt-get update -qq
  # `passwd` brings useradd, `sudo` the sudoers check: both belong to the admin account below.
  apt-get install -y -qq wireguard-tools iproute2 iptables iputils-ping python3 curl ca-certificates openssl passwd sudo >/dev/null
else
  for tool in wg python3 curl openssl ip ping; do
    command -v "$tool" >/dev/null 2>&1 || { echo "Install '$tool' first; this installer knows apt only." >&2; exit 1; }
  done
fi

step "Installing Docker"
if ! command -v docker >/dev/null 2>&1; then
  curl -fsSL https://get.docker.com | sh >/dev/null
fi
# The kill switch of the egress lock lives in Docker's own DOCKER-USER chain, so the daemon has to
# be running before apply.sh gets to that point.
systemctl enable --now docker >/dev/null 2>&1 || true

step "Making this node's WireGuard key"
# The private half never leaves this machine; only the public half goes to the control plane.
# The umask keeps it 0600 whatever the file mode of the day is.
umask 077
mkdir -p "$DIR/secrets" /etc/wireguard
[ -s /etc/wireguard/nb0.key ] || wg genkey > /etc/wireguard/nb0.key

step "Preparing the nestbox-admin account"
# The one login an administrator (or this control plane) uses on a node: a key, no password, and
# sudo. It is the install and emergency path (ADR 0072, section 3). `authorized_keys` is the only
# credential: the account has a locked password, so a key is the only way in.
if ! id -u nestbox-admin >/dev/null 2>&1; then
  command -v useradd >/dev/null 2>&1 || {
    echo "prepare.sh needs useradd (package 'passwd') to make the nestbox-admin account." >&2
    exit 1
  }
  useradd --create-home --shell /bin/bash --comment "Nestbox admin" nestbox-admin
fi
# A locked password, not a random one: `!` never matches, so only the key gets in.
passwd -l nestbox-admin >/dev/null 2>&1 || usermod -p '!' nestbox-admin

# The key the control plane made when the node joined. At prepare time of a script join there is
# none yet (the token has not been traded), so the file is created empty and the join script fills
# it after the join answer; the connect path runs the same filler over the connection it already
# has. A key that is already there is kept, so running prepare twice does not lock an operator out.
ADMIN_HOME=/home/nestbox-admin
install -d -m 700 -o nestbox-admin -g nestbox-admin "$ADMIN_HOME/.ssh"
if [ ! -e "$ADMIN_HOME/.ssh/authorized_keys" ]; then
  : > "$ADMIN_HOME/.ssh/authorized_keys"
fi
if [ -n "${NESTBOX_ADMIN_PUBKEY:-}" ]; then
  case "$NESTBOX_ADMIN_PUBKEY" in
    ssh-ed25519\ *) ;;
    *) echo "NESTBOX_ADMIN_PUBKEY is not an ssh-ed25519 public key." >&2; exit 1 ;;
  esac
  printf '%s\n' "$NESTBOX_ADMIN_PUBKEY" > "$ADMIN_HOME/.ssh/authorized_keys"
fi
chown -R nestbox-admin:nestbox-admin "$ADMIN_HOME/.ssh"
chmod 600 "$ADMIN_HOME/.ssh/authorized_keys"

# sudo without a password, because the key is the credential: asking for a password the account
# does not have would make the account useless. Checked with visudo before it is trusted, and
# removed again if it does not parse, so a typo cannot leave a machine with a broken sudoers file.
SUDOERS=/etc/sudoers.d/nestbox-admin
printf '%s\n' 'nestbox-admin ALL=(ALL) NOPASSWD:ALL' > "$SUDOERS"
chmod 440 "$SUDOERS"
if command -v visudo >/dev/null 2>&1 && ! visudo -cf "$SUDOERS" >/dev/null 2>&1; then
  rm -f "$SUDOERS"
  echo "The sudoers rule for nestbox-admin did not parse; it was removed." >&2
  exit 1
fi

echo "NESTBOX_PUBKEY=$(wg pubkey < /etc/wireguard/nb0.key)"
