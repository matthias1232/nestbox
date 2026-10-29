#!/bin/bash
# Nestbox first boot.
#
# Runs once, after the unattended install: installs the runtime packages with retries, applies the
# network configuration, starts the stack and writes a self-check report the UI can show.
set -euo pipefail

RECIPE=/etc/nestbox/recipe.json
STATE=/var/lib/nestbox
LOG=/var/log/nestbox/firstboot.log
mkdir -p "$STATE" "$(dirname "$LOG")"
exec > >(tee -a "$LOG") 2>&1

echo "[nestbox] first boot starting"
test -f "$RECIPE" || { echo "[nestbox] no recipe, nothing to do"; exit 0; }

json() { python3 -c "import json;d=json.load(open('$RECIPE'));print($1)"; }

retry() {
  local n=0
  until "$@"; do
    n=$((n + 1))
    [ "$n" -ge 5 ] && { echo "[nestbox] giving up after $n attempts: $*"; return 1; }
    echo "[nestbox] retry $n: $*"
    sleep $((n * 5))
  done
}

MODE=$(json "d.get('network',{}).get('mode','dhcp')")
echo "[nestbox] network mode: $MODE"

if [ "$MODE" = "dhcp" ]; then
  cat > /etc/netplan/10-nestbox.yaml <<'YAML'
network:
  version: 2
  ethernets:
    all-en:
      match: {name: "en*"}
      dhcp4: true
YAML
else
  ADDRESS=$(json "d.get('network',{}).get('address','')")
  GATEWAY=$(json "d.get('network',{}).get('gateway','')")
  DNS=$(json "' '.join(d.get('network',{}).get('dns') or ['1.1.1.1'])")
  cat > /etc/netplan/10-nestbox.yaml <<YAML
network:
  version: 2
  ethernets:
    all-en:
      match: {name: "en*"}
      dhcp4: false
      addresses: ["$ADDRESS"]
      routes: [{to: "default", via: "$GATEWAY"}]
      nameservers:
        addresses: [$DNS]
YAML
fi
chmod 600 /etc/netplan/10-nestbox.yaml
netplan apply || echo "[nestbox] netplan apply failed; review /etc/netplan/10-nestbox.yaml"

echo "[nestbox] installing runtime packages"
export DEBIAN_FRONTEND=noninteractive
retry apt-get update -qq || true
retry apt-get install -y -qq ca-certificates curl jq git chrony openssl docker.io docker-compose-v2 || \
  echo "[nestbox] package installation incomplete; the controller may not start"

# Repositories are registered before optional post-image tools.  Repository keys are written only
# to root-readable keyrings; credentials embedded in a repository URL are supported for private
# registries but never copied to the public build manifest.
DISTRO=$(json "d.get('distribution',{}).get('name','ubuntu')")
REPOSITORIES=$(json "json.dumps(d.get('repositories',[]))")
POST_INSTALL=$(json "json.dumps(d.get('post_install_packages',[]))")
install_build_repositories() {
  python3 - "$DISTRO" "$REPOSITORIES" <<'PY'
import json, pathlib, sys
distro, raw = sys.argv[1:]
try:
    repositories = json.loads(raw)
except json.JSONDecodeError:
    raise SystemExit("invalid repository configuration")
for repo in repositories:
    if not isinstance(repo, dict) or repo.get("enabled", True) is False:
        continue
    name = "".join(c for c in str(repo.get("name", "custom")) if c.isalnum() or c in "._-") or "custom"
    url, key = str(repo.get("url", "")), str(repo.get("key", ""))
    if not url.startswith(("https://", "http://")):
        raise SystemExit(f"unsafe repository URL for {name}")
    if distro in {"ubuntu", "debian"}:
        if key:
            key_path = pathlib.Path("/etc/apt/keyrings") / f"nestbox-{name}.asc"
            key_path.parent.mkdir(parents=True, exist_ok=True)
            key_path.write_text(key, encoding="utf-8")
            key_path.chmod(0o644)
            option = f"signed-by={key_path} "
        else:
            option = ""
        suite = str(repo.get("suite") or "")
        components = str(repo.get("components") or "")
        if suite:
            pathlib.Path("/etc/apt/sources.list.d", f"nestbox-{name}.list").write_text(
                f"deb [{option}] {url} {suite} {components}\n", encoding="utf-8"
            )
        else:
            pathlib.Path("/etc/apt/sources.list.d", f"nestbox-{name}.list").write_text(
                f"deb [{option}] {url}\n", encoding="utf-8"
            )
    elif distro in {"fedora", "rhel"}:
        lines = ["[nestbox-" + name + "]", "name=Nestbox " + name, "baseurl=" + url, "enabled=1", "gpgcheck=" + ("1" if key else "0")]
        if key:
            key_path = pathlib.Path("/etc/pki/rpm-gpg") / f"RPM-GPG-KEY-nestbox-{name}"
            key_path.parent.mkdir(parents=True, exist_ok=True)
            key_path.write_text(key, encoding="utf-8")
            key_path.chmod(0o644)
            lines.append("gpgkey=file://" + str(key_path))
        pathlib.Path("/etc/yum.repos.d", f"nestbox-{name}.repo").write_text("\n".join(lines) + "\n", encoding="utf-8")
    elif distro == "alpine":
        with pathlib.Path("/etc/apk/repositories").open("a", encoding="utf-8") as handle:
            handle.write(url + "\n")
PY
}

install_post_image_packages() {
  python3 - "$POST_INSTALL" <<'PY' > /run/nestbox-post-install-packages
import json, sys
for package in json.loads(sys.argv[1]):
    if isinstance(package, str) and package and all(c.isalnum() or c in ".+_:@/-=" for c in package):
        print(package)
PY
  [ -s /run/nestbox-post-install-packages ] || return 0
  case "$DISTRO" in
    ubuntu|debian) retry apt-get update -qq && retry xargs -r apt-get install -y -qq < /run/nestbox-post-install-packages ;;
    fedora|rhel) retry xargs -r dnf install -y < /run/nestbox-post-install-packages ;;
    alpine) retry apk update && retry xargs -r apk add < /run/nestbox-post-install-packages ;;
  esac
}

verify_post_image_packages() {
  [ -s /run/nestbox-post-install-packages ] || return 0
  case "$DISTRO" in
    ubuntu|debian) xargs -r -n1 dpkg-query -W -f='${binary:Package}\n' < /run/nestbox-post-install-packages ;;
    fedora|rhel) xargs -r -n1 rpm -q < /run/nestbox-post-install-packages ;;
    alpine) xargs -r -n1 apk info -e < /run/nestbox-post-install-packages ;;
  esac
}

echo "[nestbox] registering selected $DISTRO repositories and post-image tools"
if install_build_repositories && install_post_image_packages && verify_post_image_packages > /run/nestbox-post-install-verified; then
  echo "[nestbox] post-image tools verified by native package manager:"
  cat /run/nestbox-post-install-verified
else
  echo "[nestbox] repository or post-image tool installation failed; see earlier log lines"
fi

systemctl enable --now chrony || true
systemctl enable --now docker || true

# Install only the guest integration that matches the hardware we actually
# booted on.  This keeps physical appliances free of hypervisor daemons while
# making the image immediately manageable in Proxmox/KVM and VMware.
VIRTUALIZATION=$(systemd-detect-virt 2>/dev/null || true)
case "$VIRTUALIZATION" in
  kvm|qemu)
    echo "[nestbox] detected $VIRTUALIZATION; installing QEMU guest agent"
    retry apt-get install -y -qq qemu-guest-agent || \
      echo "[nestbox] QEMU guest agent installation failed"
    systemctl enable --now qemu-guest-agent.service 2>/dev/null || true
    ;;
  vmware)
    echo "[nestbox] detected VMware; installing Open VM Tools"
    retry apt-get install -y -qq open-vm-tools || \
      echo "[nestbox] Open VM Tools installation failed"
    systemctl enable --now open-vm-tools.service 2>/dev/null || true
    ;;
  microsoft|hyperv)
    # Ubuntu ships Hyper-V integration daemons with this virtual package.
    echo "[nestbox] detected Hyper-V; installing guest integration tools"
    retry apt-get install -y -qq linux-tools-virtual || \
      echo "[nestbox] Hyper-V guest tools installation failed"
    ;;
  none|"" )
    echo "[nestbox] physical hardware detected; no guest agent installed"
    ;;
  *)
    echo "[nestbox] virtualization '$VIRTUALIZATION' detected; no dedicated guest agent required"
    ;;
esac

PROFILE=$(json "d.get('profile','slim')")
UI_PORT=$(json "d.get('ports',{}).get('ui',443)")
TLS_MODE=$(json "d.get('tls',{}).get('mode','self_signed')")
TLS_DOMAIN=$(json "d.get('tls',{}).get('domain','') or ''")
TLS_DIR=/etc/nestbox/tls
ENV_FILE=/etc/nestbox/nestbox.env
mkdir -p "$TLS_DIR" /etc/nestbox

echo "[nestbox] preparing the controller environment"
if [ ! -f "$ENV_FILE" ]; then
  ADMIN_EMAIL="admin@${TLS_DOMAIN:-nestbox.local}"
  ADMIN_PASSWORD=$(head -c 18 /dev/urandom | base64 | tr -d '=+/')
  cat > "$ENV_FILE" <<ENV
NESTBOX_SECRET_KEY=$(head -c 48 /dev/urandom | base64 | tr -d '=+/')
NESTBOX_DB_PASSWORD=$(head -c 24 /dev/urandom | base64 | tr -d '=+/')
NESTBOX_ALLOWED_HOSTS=*
NESTBOX_UI_PORT=$UI_PORT
NESTBOX_MODULES=all
NESTBOX_BOOTSTRAP_ADMIN_EMAIL=$ADMIN_EMAIL
NESTBOX_BOOTSTRAP_ADMIN_PASSWORD=$ADMIN_PASSWORD
ENV
  chmod 600 "$ENV_FILE"
  printf '%s\n' "$ADMIN_PASSWORD" > "$STATE/admin-password.txt"
  chmod 600 "$STATE/admin-password.txt"
  NEW_ADMIN=1
fi

# The installer writes the recipe as 0600 root; the controller reads it as uid 10001 to seed
# the nests the image was built for.
if [ -f /etc/nestbox/recipe.json ]; then
  chown 10001:10001 /etc/nestbox/recipe.json 2>/dev/null || true
  chmod 640 /etc/nestbox/recipe.json 2>/dev/null || true
fi

# Make the selected agent capabilities available to the controller and any preseeded agent.
# These are declarative assignments: individual packs decide how to consume compatible entries.
python3 - <<'PY'
import json
from pathlib import Path
recipe = json.loads(Path('/etc/nestbox/recipe.json').read_text(encoding='utf-8'))
agent = recipe.get('agent', {})
Path('/etc/nestbox/agent-capabilities.json').write_text(json.dumps({
    'tools': agent.get('tools', []), 'mcp_servers': agent.get('mcp_servers', [])
}, indent=2), encoding='utf-8')
Path('/etc/nestbox/agent-capabilities.json').chmod(0o640)
PY

# The controller talks to the host daemon over the mounted socket, so it needs the
# socket's group id. It changes with the host, hence a refresh on every boot.
DOCKER_GID=$(stat -c '%g' /var/run/docker.sock 2>/dev/null || echo 999)
if grep -q '^NESTBOX_DOCKER_GID=' "$ENV_FILE" 2>/dev/null; then
  sed -i "s/^NESTBOX_DOCKER_GID=.*/NESTBOX_DOCKER_GID=$DOCKER_GID/" "$ENV_FILE"
else
  printf 'NESTBOX_DOCKER_GID=%s\n' "$DOCKER_GID" >> "$ENV_FILE"
fi

if [ "$TLS_MODE" != "none" ] && [ ! -s "$TLS_DIR/cert.pem" ]; then
  echo "[nestbox] creating a self-signed certificate for ${TLS_DOMAIN:-$(hostname)}"
  CERT_IP=$(hostname -I | awk '{print $1}')
  openssl req -x509 -nodes -newkey ec -pkeyopt ec_paramgen_curve:prime256v1 -days 825 \
    -subj "/CN=${TLS_DOMAIN:-$(hostname)}" \
    -addext "subjectAltName=DNS:${TLS_DOMAIN:-$(hostname)},DNS:$(hostname),DNS:$(hostname).local,IP:$CERT_IP" \
    -keyout "$TLS_DIR/key.pem" -out "$TLS_DIR/cert.pem" 2>/dev/null || \
    echo "[nestbox] certificate creation failed; the UI stays on http"
  if [ -s "$TLS_DIR/key.pem" ]; then chmod 600 "$TLS_DIR/key.pem"; fi
fi

# The controller runs as uid 10001 inside its container; the mounted pair has to be
# readable for that user, and only for that user.
if [ -s "$TLS_DIR/key.pem" ]; then
  chown 10001:10001 "$TLS_DIR/key.pem" "$TLS_DIR/cert.pem" 2>/dev/null || true
  chmod 600 "$TLS_DIR/key.pem"
  chmod 644 "$TLS_DIR/cert.pem"
fi

SCHEME=http
if [ -s "$TLS_DIR/cert.pem" ]; then SCHEME=https; fi

echo "[nestbox] starting the appliance stack (profile $PROFILE, port $UI_PORT)"
if [ -f /opt/nestbox/compose/docker-compose.yml ]; then
  # The gateway and its OpenShell state initialiser are intentionally in the
  # runtime profile so developer-only controller starts remain lightweight.
  # A booted appliance, however, must always bring up the complete local
  # runtime: the guided first-run experience assumes OpenShell is available.
  retry docker compose --env-file "$ENV_FILE" -f /opt/nestbox/compose/docker-compose.yml \
    --profile runtime up -d --build
else
  echo "[nestbox] compose file missing at /opt/nestbox/compose/docker-compose.yml"
fi

UI_HOST=$(hostname -I | awk '{print $1}')
CONTROLLER_STATE=$(docker inspect --format '{{.State.Status}}' nestbox-controller-1 2>/dev/null || echo unavailable)
GATEWAY_STATE=$(docker inspect --format '{{.State.Status}}' nestbox-gateway-1 2>/dev/null || echo unavailable)

{
  echo "# Nestbox self-check"
  echo
  echo "- profile: $PROFILE"
  echo "- network: $MODE"
  echo "- hostname: $(hostname)"
  echo "- addresses: $(hostname -I)"
  echo "- ui: $SCHEME://$UI_HOST:$UI_PORT/"
  echo "- controller: $CONTROLLER_STATE"
  echo "- openshell gateway: $GATEWAY_STATE"
  echo "- generated: $(date -u +%FT%TZ)"
  echo "- containers: $(docker ps -q 2>/dev/null | wc -l)"
  echo "- post-image package checks: $(test -s /run/nestbox-post-install-verified && wc -l < /run/nestbox-post-install-verified || echo 0) verified"
} > "$STATE/self-check.md"

touch "$STATE/.firstboot-done"
echo "[nestbox] first boot complete"
echo "[nestbox] web UI: $SCHEME://$UI_HOST:$UI_PORT/"
echo "[nestbox] controller: $CONTROLLER_STATE; OpenShell gateway: $GATEWAY_STATE"

BANNER=$(mktemp)
{
  echo
  echo "Nestbox is ready."
  echo "  web UI: $SCHEME://$UI_HOST:$UI_PORT/"
  echo "  OpenShell gateway: $GATEWAY_STATE"
  if [ "${NEW_ADMIN:-0}" = "1" ]; then
    echo "  admin:    $ADMIN_EMAIL"
    echo "  password: $ADMIN_PASSWORD"
    echo "  password file: $STATE/admin-password.txt"
  fi
  echo
} > "$BANNER"

# The unit logs to the journal; the summary also goes to the console so whoever sits in
# front of the machine or its Proxmox console sees the URL and the first password.
cat "$BANNER" >> /var/log/nestbox/firstboot.log || true
cat "$BANNER" > /dev/console 2>/dev/null || true
cat "$BANNER" > /dev/tty1 2>/dev/null || true
rm -f "$BANNER"
