//! Joining a machine to a data center (ADR 0047).
//!
//! An administrator asks for a join token; the token is a one-line install on the machine. The
//! machine makes its own WireGuard key, trades the token for an identity (its overlay address,
//! its node token, the hub's key) and comes up as a node of one site of one data center.
//!
//! What this file decides: who may join (a one-time, 15-minute token bound to a data center and
//! a site), what a node is given (an address in the site's /24, a token), and what the hub is
//! told (the node's public key and address, as `peers.conf`). What it does not do: reach the
//! node (the router does), or run anything on it.

use std::path::Path;

use base64::Engine;
use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::{access_service, require, secret_service, ServiceContext};
use crate::config::Config;
use crate::domain::auth::{Permission, Principal};
use crate::domain::node::{DialDirection, NodeAttachment, NodeRole, SshPath};
use crate::domain::node_tunnel::{AccessWay, InstallPlan, NodeAccess, DEFAULT_WG_PORT};
use crate::domain::runtime::{ExecResult, RemoteSshRun, SshJump};
use crate::domain::tenancy;
use crate::error::{ApiError, ErrorCode};
use crate::runtime::router::RemoteNode;
use crate::security::{node_token, session};
use crate::store::TenantScope;
use crate::store::postgres::network_gateways::AddressesInUse;

const SCRIPT: &str = include_str!("node_join/join.sh");
const COMPOSE: &str = include_str!("node_join/compose.yml");

/// The version of the settings suffix a join token carries.
const TOKEN_PAYLOAD_VERSION: u8 = 1;

/// What a join token asks for, beyond the site and the name (ADR 0072).
///
/// The settings travel inside the token, after the random part: the token's hash covers the
/// whole string, so an edited suffix is refused by the same lookup that refuses a guessed
/// token. A token issued before this existed carries no suffix and keeps today's behaviour.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinSettings {
    /// The network gateway the node belongs to; `None` is the control plane's hub.
    pub gateway_id: Option<Uuid>,
    pub attach: NodeAttachment,
    pub direction: DialDirection,
    pub ssh_path: SshPath,
    pub role: NodeRole,
    /// The UDP port the node listens on when the gateway dials it.
    pub listen_port: Option<u16>,
    /// The node's address on the gateway LAN, when it is known at token time.
    pub lan_address: Option<String>,
    /// Where the node's traffic leaves: `strict` or `exit_local` (ADR 0057). The choice is made
    /// in the wizard and travels in the token, so the console and the installed machine cannot
    /// disagree; a gateway is always `exit_local` (N1).
    pub lock: String,
}

impl Default for JoinSettings {
    fn default() -> Self {
        Self {
            gateway_id: None,
            attach: NodeAttachment::Wireguard,
            direction: DialDirection::NodeDials,
            ssh_path: SshPath::ViaGateway,
            role: NodeRole::Sandbox,
            listen_port: None,
            lan_address: None,
            // What a script join did before the field existed: a full tunnel.
            lock: "strict".to_string(),
        }
    }
}

impl JoinSettings {
    /// Read the four fields an administrator chose, with the defaults an old client expects.
    ///
    /// One function for the token route and the connect route, so a body and a wizard cannot
    /// disagree about what an omitted field means.
    pub fn from_fields(
        gateway_id: Option<Uuid>,
        attach: Option<&str>,
        direction: Option<&str>,
        ssh_path: Option<&str>,
        role: Option<&str>,
        listen_port: Option<u16>,
        lan_address: Option<&str>,
        lock: Option<&str>,
    ) -> Result<Self, ApiError> {
        let attach = match text(attach) {
            Some(value) => NodeAttachment::parse(value)
                .ok_or_else(|| ApiError::validation("Attach is 'wireguard' or 'lan'."))?,
            None => NodeAttachment::Wireguard,
        };
        let direction = match text(direction) {
            Some(value) => DialDirection::parse(value)
                .ok_or_else(|| ApiError::validation("Direction is 'node_dials' or 'gateway_dials'."))?,
            None => DialDirection::NodeDials,
        };
        let ssh_path = match text(ssh_path) {
            Some(value) => SshPath::parse(value)
                .ok_or_else(|| ApiError::validation("SSH path is 'via_gateway' or 'direct'."))?,
            None => SshPath::ViaGateway,
        };
        let role = match text(role) {
            Some(value) => NodeRole::parse(value)
                .ok_or_else(|| ApiError::validation("Role is 'sandbox', 'model', 'gateway' or 'all'."))?,
            None => NodeRole::Sandbox,
        };
        if role == NodeRole::Gateway && gateway_id.is_none() {
            return Err(ApiError::validation("A gateway node needs the gateway it runs."));
        }
        if let Some(port) = listen_port {
            if port == 0 {
                return Err(ApiError::validation("A WireGuard port is between 1 and 65535."));
            }
        }
        let lan_address = parse_lan_address(lan_address)?;
        let lock = match text(lock) {
            Some("strict") => "strict".to_string(),
            Some("exit_local") => "exit_local".to_string(),
            Some(_) => return Err(ApiError::validation("A lock is 'strict' or 'exit_local'.")),
            None => "strict".to_string(),
        };
        Ok(Self {
            gateway_id,
            attach,
            direction,
            ssh_path,
            role,
            listen_port,
            // An address means two things: where a LAN-attached node lives, and where a gateway
            // stands in the LAN its own nodes live in. A gateway's uplink is a tunnel, so its
            // LAN address must not depend on `attach` (G04).
            lan_address: if attach == NodeAttachment::Lan || role == NodeRole::Gateway {
                lan_address
            } else {
                None
            },
            // A gateway is the place its nodes' traffic leaves by, so it never takes a full
            // tunnel of its own (N1).
            lock: if role == NodeRole::Gateway { "exit_local".to_string() } else { lock },
        })
    }

    /// The lock this node is installed with, as the apply half reads it.
    ///
    /// One accessor so the answer, the machine and the wizard cannot disagree: a gateway is
    /// always `exit_local`, whatever its token says (N1).
    pub fn lock(&self) -> &'static str {
        match (self.role, self.lock.as_str()) {
            (_, "exit_local") => "exit_local",
            _ => "strict",
        }
    }

    /// The settings a token without a suffix has: exactly what joining did before ADR 0072.
    ///
    /// `endpoint_present` is the connect route's way of saying "the hub dials this machine",
    /// which was the old way of choosing the direction.
    pub fn legacy(endpoint_present: bool) -> Self {
        Self {
            direction: if endpoint_present { DialDirection::GatewayDials } else { DialDirection::NodeDials },
            ..Self::default()
        }
    }

    /// The token suffix, appended to the random part by [`token_with_settings`].
    fn payload(&self) -> TokenPayload {
        TokenPayload {
            v: TOKEN_PAYLOAD_VERSION,
            g: self.gateway_id,
            a: self.attach.as_str().to_string(),
            d: self.direction.as_str().to_string(),
            s: self.ssh_path.as_str().to_string(),
            r: self.role.as_str().to_string(),
            p: self.listen_port,
            l: self.lan_address.clone(),
            k: Some(self.lock.clone()),
        }
    }
}

/// The JSON after the dot in a join token. Short keys keep the token, which appears in
/// cloud-init and a shell line, from becoming unwieldy.
#[derive(Debug, Serialize, Deserialize)]
struct TokenPayload {
    v: u8,
    #[serde(default)]
    g: Option<Uuid>,
    a: String,
    d: String,
    s: String,
    r: String,
    #[serde(default)]
    p: Option<u16>,
    #[serde(default)]
    l: Option<String>,
    /// The lock. Absent in a token this control plane made before the field existed, and the
    /// default then is what a script join always did: a full tunnel.
    #[serde(default)]
    k: Option<String>,
}

fn text(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|value| !value.is_empty())
}

fn parse_lan_address(value: Option<&str>) -> Result<Option<String>, ApiError> {
    match text(value) {
        Some(address) if address.parse::<std::net::Ipv4Addr>().is_ok() => Ok(Some(address.to_string())),
        Some(_) => Err(ApiError::validation("A LAN address is an IPv4 address such as 192.168.10.9.")),
        None => Ok(None),
    }
}

/// Put the settings after the random part of a token.
///
/// `base` is what [`session::random_token`] made; the result is hashed and stored, so the
/// suffix is as tamper-evident as the token itself.
pub fn token_with_settings(base: &str, settings: &JoinSettings) -> String {
    let payload = serde_json::to_vec(&settings.payload()).map(|bytes| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
    });
    format!("{base}.{}", payload.unwrap_or_default())
}

/// The settings a token carries, or `None` for a token that predates them.
pub fn settings_from_token(token: &str) -> Option<JoinSettings> {
    let (_, encoded) = token.split_once('.')?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(encoded).ok()?;
    let payload: TokenPayload = serde_json::from_slice(&bytes).ok()?;
    if payload.v != TOKEN_PAYLOAD_VERSION {
        return None;
    }
    let attach = NodeAttachment::parse(&payload.a)?;
    let role = NodeRole::parse(&payload.r)?;
    Some(JoinSettings {
        gateway_id: payload.g,
        attach,
        direction: DialDirection::parse(&payload.d)?,
        ssh_path: SshPath::parse(&payload.s)?,
        role,
        listen_port: payload.p.filter(|port| *port > 0),
        // The same rule as `from_fields`: a gateway carries its LAN address although its uplink
        // is a tunnel.
        lan_address: if attach == NodeAttachment::Lan || role == NodeRole::Gateway {
            payload.l
        } else {
            None
        },
        lock: match payload.k.as_deref() {
            Some("exit_local") => "exit_local".to_string(),
            // A token without the field, and one that names something this version does not
            // know, gets what a script join always did.
            _ => if role == NodeRole::Gateway { "exit_local".to_string() } else { "strict".to_string() },
        },
    })
}

/// The settings a join call works with: the token's, or the old defaults when it has none.
pub fn effective_settings(parsed: Option<JoinSettings>, endpoint_present: bool) -> JoinSettings {
    parsed.unwrap_or_else(|| JoinSettings::legacy(endpoint_present))
}

/// One gateway row as a join needs it (ADR 0072).
struct AttachedGateway {
    id: Uuid,
    name: String,
    overlay_cidr: String,
    overlay_ip: String,
    wg_public_key: Option<String>,
    wg_listen_port: i32,
    public_endpoint: Option<String>,
    node_id: Option<Uuid>,
    /// The LANs behind this gateway, as the gateway package's own firewall needs them (G04).
    lan_cidrs: Vec<String>,
}

/// The first half of an install: packages, Docker and this machine's WireGuard key. Run over SSH
/// on a machine that is not a node yet; it prints `NESTBOX_PUBKEY=<key>` (ADR 0057).
pub const PREPARE_SCRIPT: &str = include_str!("node_join/prepare.sh");

/// The gateway package: a machine that routes its own nodes (ADR 0072), not a runner node.
pub const GATEWAY_PREPARE_SCRIPT: &str = include_str!("node_join/gateway/prepare.sh");

/// The gateway apply half; it starts the overlay hub and the sync timer, never a runner.
pub const GATEWAY_APPLY_SCRIPT: &str = include_str!("node_join/gateway/apply.sh");

/// The compose a gateway runs: one overlay-hub container and nothing else.
pub const GATEWAY_COMPOSE: &str = include_str!("node_join/gateway/compose.yml");

/// The second half of an install: the tunnel, the egress lock and the node package. Run over SSH
/// with the `NB_*` environment an answer from [`join_with_key`] produces (ADR 0057).
pub const APPLY_SCRIPT: &str = include_str!("node_join/apply.sh");

/// The one script that puts a node's admin public key where only a login can read it.
///
/// Two callers, one text: [`script`] appends it to the join script, where the join answer is
/// already in `$ANSWER`; the connect path runs it over the SSH connection it still has, with
/// `NB_ADMIN_PUBKEY` in the environment. The public half is not a secret, and the private half
/// never reaches the machine as a file — the control plane keeps it in its vault.
pub const ADMIN_KEY_SCRIPT: &str = r#"
# The control plane made this node's admin key when it joined (ADR 0072, section 3). Only the
# public half is here: `nestbox-admin` logs in with a key, never a password, and sudo needs none.
set -eu

PUB=${NB_ADMIN_PUBKEY:-}
if [ -z "$PUB" ] && [ -n "${ANSWER:-}" ]; then
  PUB=$(printf '%s' "$ANSWER" | python3 -c 'import json,sys
print(json.load(sys.stdin).get("admin_public_key") or "")')
fi
if [ -z "$PUB" ]; then
  # A control plane from before ADR 0072 sends no key; the account keeps the keys it has.
  exit 0
fi
case "$PUB" in
  ssh-ed25519\ *) ;;
  *) echo "The admin key is not an ssh-ed25519 public key." >&2; exit 1 ;;
esac
id -u nestbox-admin >/dev/null 2>&1 || {
  echo "There is no nestbox-admin account; run prepare.sh first." >&2
  exit 1
}
install -d -m 700 -o nestbox-admin -g nestbox-admin /home/nestbox-admin/.ssh
printf '%s\n' "$PUB" > /home/nestbox-admin/.ssh/authorized_keys
chown nestbox-admin:nestbox-admin /home/nestbox-admin/.ssh/authorized_keys
chmod 600 /home/nestbox-admin/.ssh/authorized_keys
echo "The admin key is in place for nestbox-admin."
"#;

fn db(error: sqlx::Error) -> ApiError {
    ApiError::from(crate::store::map_sqlx_error(error))
}

/// A join token and the line that uses it.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct JoinToken {
    pub token: String,
    pub node_name: String,
    pub expires_at: DateTime<Utc>,
    /// Paste this on the machine, as root.
    pub command: String,
    /// What the token asks for (ADR 0072); the console shows it in the review step.
    pub gateway_id: Option<Uuid>,
    pub attach: String,
    pub dial_direction: String,
    pub ssh_path: String,
    pub role: String,
    /// Where the node's traffic leaves: `strict` or `exit_local`. The console shows it in the
    /// review step; a gateway always reads `exit_local` (N1).
    pub egress_lock: String,
}

/// What a node is given when it joins. The script reads these fields by name.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct JoinAnswer {
    pub node_id: Uuid,
    pub node_name: String,
    pub environment_id: Uuid,
    pub overlay_ip: String,
    pub hub_public_key: String,
    pub hub_endpoint: String,
    pub hub_ip: String,
    pub registry: String,
    /// The overlay-hub image a joining gateway runs: one explicit reference the control plane
    /// names, so the gateway package carries no floating tag of its own (N1). Ignored by every
    /// role except `gateway`.
    pub hub_image: String,
    pub control_url: String,
    pub node_token: String,
    /// The egress lock the node applies once its tunnel is up: `strict` or `exit_local`.
    pub egress_lock: String,
    /// The gateway the node attached to; `None` is the control plane's hub.
    pub gateway_id: Option<Uuid>,
    /// `hub` or the gateway's name, for the file the node writes.
    pub gateway_name: String,
    /// The public key of the peer the node's tunnel points at.
    pub gateway_public_key: String,
    /// `host:port` the node dials when it opens the tunnel; absent otherwise.
    pub gateway_endpoint: Option<String>,
    /// The peer's address in its own `/24`.
    pub gateway_overlay_ip: String,
    /// `wireguard` or `lan`.
    pub attach: String,
    /// `node_dials` or `gateway_dials`.
    pub dial_direction: String,
    /// `via_gateway` or `direct`.
    pub ssh_path: String,
    /// `sandbox`, `model`, `gateway` or `all`.
    pub role: String,
    /// The node's address on its gateway LAN, when it has one.
    pub lan_address: Option<String>,
    /// The gateway's address in the node's LAN; a LAN node routes the hub through it.
    pub gateway_lan_ip: Option<String>,
    /// The LANs the gateway fronts. A gateway package opens its firewall for them; a node
    /// ignores the field.
    pub gateway_lan_cidrs: Vec<String>,
    /// The UDP port the node listens on when the gateway dials it.
    pub listen_port: Option<u16>,
    /// `/etc/wireguard/nb0.conf` with a placeholder for the key the node made itself.
    /// Absent for a LAN-attached node.
    pub wireguard_config: Option<String>,
    /// The public half of this node's admin key (ADR 0072, section 3). The private half stays in
    /// the control plane's vault, so this is the only half that ever travels.
    pub admin_public_key: String,
}

/// Whether joining is set up on this installation: a hub directory and an endpoint.
pub fn enabled(config: &Config) -> bool {
    !config.overlay.dir.as_os_str().is_empty() && !config.overlay.endpoint.is_empty()
}

/// Where the control plane reaches a node's runner.
///
/// A gateway runs no runner, so it has none. A LAN-attached node has no overlay address to be
/// reached at; the gateway reaches its runner at its LAN address, and that is the URL the
/// control plane stores (ADR 0072, section 3; G04). Every other node keeps the overlay address
/// the hub already routes to.
pub fn runner_url_for(
    role: NodeRole,
    attach: NodeAttachment,
    lan_address: Option<&str>,
    overlay_ip: &str,
) -> String {
    match (role, attach) {
        (NodeRole::Gateway, _) => String::new(),
        (_, NodeAttachment::Lan) => lan_address
            .map(|lan| format!("http://{lan}:9000"))
            .unwrap_or_default(),
        _ => format!("http://{overlay_ip}:9000"),
    }
}

/// The next free host address in a site's /24. `.1` is never handed out; the hub is `10.77.0.1`
/// in a different /24, and a node's own `.1` would only confuse a reader.
pub fn next_free_host(prefix: &str, used: &[String]) -> Option<String> {
    (2..=254u32)
        .map(|n| format!("{prefix}.{n}"))
        .find(|candidate| !used.iter().any(|u| u == candidate))
}

/// The next free host after every row and every running move that already holds an address.
///
/// Allocation must not look at `nodes` alone: a personal profile and a node in the middle of
/// a move both hold addresses that are not in that table yet. Both callers of
/// `next_free_host` go through this function so the rule cannot be stated twice.
pub fn next_free_host_across(prefix: &str, taken: &AddressesInUse) -> Option<String> {
    next_free_host(prefix, &taken.all())
}

/// The `10.77.N` prefix of a site network such as `10.77.3.0/24`.
pub fn prefix_of(cidr: &str) -> Option<String> {
    let base = cidr.split('/').next()?;
    let mut parts = base.split('.');
    let (a, b, c) = (parts.next()?, parts.next()?, parts.next()?);
    if a.parse::<u8>().is_ok() && b.parse::<u8>().is_ok() && c.parse::<u8>().is_ok() {
        Some(format!("{a}.{b}.{c}"))
    } else {
        None
    }
}

/// A WireGuard public key is 32 bytes in standard base64: 44 characters ending in `=`.
pub fn valid_wg_key(key: &str) -> bool {
    key.len() == 44
        && key.ends_with('=')
        && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/' || b == b'=')
}

/// The peers file the hub applies: one `[Peer]` per node, reachable at its address only.
///
/// A node the hub dials (a machine behind NAT, ADR 0057) also carries an `Endpoint`, and then
/// the hub keeps the tunnel alive itself: a node that only listens cannot send a keepalive the
/// hub would need to answer.
pub fn render_peers(nodes: &[(String, String, String, Option<String>)]) -> String {
    let mut out = String::from("# Written by the control plane. Do not edit: the next join rewrites it.\n");
    for (name, key, ip, endpoint) in nodes {
        out.push_str(&format!("\n# {name}\n[Peer]\nPublicKey = {key}\nAllowedIPs = {ip}/32\n"));
        if let Some(endpoint) = endpoint {
            out.push_str(&format!("Endpoint = {endpoint}\nPersistentKeepalive = 25\n"));
        }
    }
    out
}

/// The hub's peer list where each peer already names what it routes: a node its `/32`, a
/// gateway its whole `/24` plus the `/32`s of the nodes that sit on its LAN (ADR 0072).
pub fn render_peers_allowed(nodes: &[(String, String, String, Option<String>)]) -> String {
    let mut out = String::from("# Written by the control plane. Do not edit: the next join rewrites it.\n");
    for (name, key, allowed, endpoint) in nodes {
        out.push_str(&format!("\n# {name}\n[Peer]\nPublicKey = {key}\nAllowedIPs = {allowed}\n"));
        if let Some(endpoint) = endpoint {
            out.push_str(&format!("Endpoint = {endpoint}\nPersistentKeepalive = 25\n"));
        }
    }
    out
}

/// A node name as it is stored, or the one sentence that says why it cannot be.
///
/// One function so the token route and the "connect by address" route cannot drift apart on
/// what a node may be called.
pub fn valid_node_name(raw: &str) -> Result<String, ApiError> {
    let node_name = raw.trim().to_lowercase();
    if tenancy::slugify(&node_name).as_deref() != Some(node_name.as_str()) || node_name.len() > 42 {
        return Err(ApiError::validation(
            "A node name uses lowercase letters, digits and dashes, up to 42 characters.",
        ));
    }
    Ok(node_name)
}

/// The node package exactly as `script()` embeds it, so a base64 copy sent to a machine over SSH
/// and the heredoc in `join.sh` produce the same file.
pub fn compose_text() -> &'static str {
    COMPOSE.trim_end()
}

/// The overlay-hub image a joining gateway runs.
///
/// The control plane names one explicit reference, so the gateway's compose file carries no
/// floating tag of its own and the machine that comes up today is the machine that comes up
/// tomorrow (N1). `NESTBOX_OVERLAY_HUB_IMAGE` pins it by hand — a version tag or a digest, which is
/// what a production installation sets. Without it the reference is the tag
/// `deploy/scripts/publish-node-images.sh` writes into this installation's own registry, because
/// that is the only tag a fresh installation has.
pub fn hub_image(config: &Config) -> String {
    hub_image_for(&config.overlay.registry, config.overlay.hub_image.as_deref())
}

/// The rule of [`hub_image`] without a `Config`, so it can be unit-tested on its own.
fn hub_image_for(registry: &str, configured: Option<&str>) -> String {
    if let Some(image) = configured.map(str::trim).filter(|value| !value.is_empty()) {
        return image.to_string();
    }
    format!(
        "{}/nestbox-overlay-hub:latest",
        registry.trim_end_matches('/')
    )
}

/// A script without its first line (the `#!` shebang).
///
/// `join.sh` is assembled inside a shell that is already running, and a second shebang in the
/// middle of a script is a comment at best and a surprise at worst.
fn without_shebang(script: &str) -> &str {
    match script.split_once('\n') {
        Some((_, rest)) => rest,
        None => script,
    }
}

/// Check a gateway a token names: it belongs to this data center and is not already a node
/// unless the token creates that node.
async fn validate_gateway_choice(
    scope: &mut TenantScope<'_>,
    settings: &JoinSettings,
) -> Result<(), ApiError> {
    let Some(gateway_id) = settings.gateway_id else {
        return Ok(());
    };
    let row: Option<(Option<Uuid>, String)> = sqlx::query_as(
        "SELECT node_id, name FROM network_gateways WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    let Some((node_id, name)) = row else {
        return Err(ApiError::not_found(ErrorCode::GATEWAY_NOT_FOUND, "network gateway"));
    };
    if settings.role == NodeRole::Gateway {
        if name == "hub" {
            return Err(ApiError::validation("The hub is the control plane, not a node you join."));
        }
        if node_id.is_some() {
            return Err(ApiError::conflict(
                ErrorCode::CONFLICT,
                "That gateway already runs on a node. Remove the node first.",
            ));
        }
    }
    Ok(())
}

fn join_token_response(
    token: String,
    node_name: String,
    expires_at: DateTime<Utc>,
    base: &str,
    settings: &JoinSettings,
) -> JoinToken {
    JoinToken {
        command: format!("curl -fsSL \"{base}/api/v1/join/{token}/script\" | sudo bash"),
        token,
        node_name,
        expires_at,
        gateway_id: settings.gateway_id,
        attach: settings.attach.as_str().to_string(),
        dial_direction: settings.direction.as_str().to_string(),
        ssh_path: settings.ssh_path.as_str().to_string(),
        role: settings.role.as_str().to_string(),
        egress_lock: settings.lock().to_string(),
    }
}

/// Ask for a token that lets one machine join one site of this data center.
pub async fn create_token(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_name: &str,
    site_id: Uuid,
) -> Result<JoinToken, ApiError> {
    create_token_with(ctx, config, principal, node_name, site_id, &JoinSettings::default()).await
}

/// Ask for a token with the gateway, attachment, direction, SSH path and role chosen.
pub async fn create_token_with(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_name: &str,
    site_id: Uuid,
    settings: &JoinSettings,
) -> Result<JoinToken, ApiError> {
    require(principal, Permission::EnvironmentManage)?;
    if !enabled(config) {
        return Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "Joining nodes is not set up: NESTBOX_OVERLAY_DIR and NESTBOX_OVERLAY_ENDPOINT are empty.",
        ));
    }
    let node_name = valid_node_name(node_name)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
    let site: Option<Uuid> = sqlx::query_scalar("SELECT id FROM sites WHERE id = $1 AND environment_id = $2")
        .bind(site_id)
        .bind(scope.environment_id())
        .fetch_optional(scope.connection())
        .await
        .map_err(db)?;
    if site.is_none() {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "site"));
    }
    let taken: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM nodes WHERE name = $1)")
        .bind(&node_name)
        .fetch_one(scope.connection())
        .await
        .map_err(db)?;
    if taken {
        return Err(ApiError::conflict(ErrorCode::NODE_NAME_TAKEN, "A node with this name exists on this installation."));
    }
    validate_gateway_choice(&mut scope, settings).await?;
    let token = token_with_settings(&session::random_token(), settings);
    let expires_at = Utc::now() + Duration::minutes(15);
    sqlx::query(
        "INSERT INTO node_join_tokens (token_hash, environment_id, site_id, node_name, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(session::hash_token(&token))
    .bind(scope.environment_id())
    .bind(site_id)
    .bind(&node_name)
    .bind(principal.user_id)
    .bind(expires_at)
    .execute(scope.connection())
    .await
    .map_err(db)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "node.join_token",
            subject_type: Some("site"),
            subject_id: Some(site_id),
            detail: &serde_json::json!({
                "node": node_name,
                "role": settings.role.as_str(),
                "attach": settings.attach.as_str(),
                "dial_direction": settings.direction.as_str(),
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    let base = if config.public_url.is_empty() { config.overlay.control_url.clone() } else { config.public_url.clone() };
    Ok(join_token_response(token, node_name, expires_at, &base, settings))
}

/// A join token made on the control plane's own initiative, for a machine it created itself.
pub async fn issue_token_system(
    ctx: &ServiceContext,
    config: &Config,
    environment_id: Uuid,
    site_id: Uuid,
    node_name: &str,
    created_by: Option<Uuid>,
) -> Result<JoinToken, ApiError> {
    issue_token_system_with(
        ctx,
        config,
        environment_id,
        site_id,
        node_name,
        created_by,
        &JoinSettings::default(),
    )
    .await
}

/// A system token with the fields an install the control plane drives needs (ADR 0072).
#[allow(clippy::too_many_arguments)]
pub async fn issue_token_system_with(
    ctx: &ServiceContext,
    config: &Config,
    environment_id: Uuid,
    site_id: Uuid,
    node_name: &str,
    created_by: Option<Uuid>,
    settings: &JoinSettings,
) -> Result<JoinToken, ApiError> {
    let token = token_with_settings(&session::random_token(), settings);
    let expires_at = Utc::now() + Duration::minutes(15);
    sqlx::query(
        "INSERT INTO node_join_tokens (token_hash, environment_id, site_id, node_name, created_by, expires_at)
         VALUES ($1, $2, $3, $4, $5, $6)",
    )
    .bind(session::hash_token(&token))
    .bind(environment_id)
    .bind(site_id)
    .bind(node_name)
    .bind(created_by)
    .bind(expires_at)
    .execute(&ctx.pool)
    .await
    .map_err(db)?;
    let base = if config.public_url.is_empty() { config.overlay.control_url.clone() } else { config.public_url.clone() };
    Ok(join_token_response(token, node_name.to_string(), expires_at, &base, settings))
}

/// The install script for a token that is still good, with the token and address filled in.
pub async fn script(ctx: &ServiceContext, config: &Config, token: &str) -> Result<String, ApiError> {
    let valid: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM node_join_tokens WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now())",
    )
    .bind(session::hash_token(token))
    .fetch_one(&ctx.pool)
    .await
    .map_err(db)?;
    if !valid {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "join link"));
    }
    let base = if config.public_url.is_empty() { config.overlay.control_url.clone() } else { config.public_url.clone() };
    // A gateway gets the gateway package: its own prepare/apply halves and the compose that runs
    // one overlay hub. Without this the one-liner installs an ordinary node (G12 measured it).
    let role = settings_from_token(token)
        .map(|settings| settings.role)
        .unwrap_or(crate::domain::node::NodeRole::Sandbox);
    let (prepare, apply_script, compose) = package_for(role);
    let compose = if role == crate::domain::node::NodeRole::Gateway { compose } else { compose_text() };
    // The admin key follows the apply half in the same script: by then the join answer exists,
    // and the fragment reads the public half out of it. One text serves both install paths (G05).
    let apply = format!("{}\n{}", without_shebang(apply_script), ADMIN_KEY_SCRIPT);
    // The apply half brings the tunnel up, which changes this machine's default route and ends
    // the SSH session that started it: a line that simply waited on it could not answer
    // (measured 2026-11-06, A12/G12). It runs detached in a session of its own, from a directory
    // of its own — a fixed filename under /tmp is one pre-made symlink away from writing someone
    // else's file — and leaves two things behind: its log, and the status it ended with. The line
    // then reports that status, so a join that failed does not look done (N1).
    let apply = apply_wrapper(&apply);
    Ok(SCRIPT
        .replace("__CONTROL_URL__", &base)
        .replace("__TOKEN__", token)
        .replace("__COMPOSE__", &compose)
        .replace("__PREPARE__", without_shebang(prepare))
        .replace("__APPLY__", &apply))
}

/// The line that runs the apply half: detached, from a directory of its own, and it reports the
/// apply's exit status instead of the line's own.
///
/// The apply half brings the tunnel up, which changes this machine's default route and can end
/// the SSH session that started it, so it must not be the foreground's child: `setsid` gives it a
/// session that survives the hang-up. A fixed filename under `/tmp` is one pre-made symlink away
/// from writing someone else's file, hence `mktemp -d`; the directory is removed by the detached
/// shell when the apply returns, not by a trap here, because a trap fires when *this* line dies
/// and would pull the script out from under a child that has not read it yet. The status file is
/// the apply's own `$?`, and the foreground waits for it with a cap, so a failed join is a
/// non-zero join line and not a cheerful zero (N1).
fn apply_wrapper(apply: &str) -> String {
    format!(
        "apply_dir=$(mktemp -d)\n\
         cat > \"$apply_dir/apply.sh\" <<'NESTBOX_APPLY_END'\n{apply}\nNESTBOX_APPLY_END\n\
         chmod 700 \"$apply_dir/apply.sh\"\n\
         rm -f /var/log/nestbox-join.status\n\
         setsid sh -c 'sh \"$1/apply.sh\"; status=$?; rm -rf \"$1\"; echo $status > /var/log/nestbox-join.status' \\\n\
           sh \"$apply_dir\" >/var/log/nestbox-join.log 2>&1 &\n\
         echo \"==> the rest runs in the background; log: /var/log/nestbox-join.log\"\n\
         waited=0\n\
         while [ ! -s /var/log/nestbox-join.status ]; do\n\
           waited=$((waited + 1))\n\
           if [ \"$waited\" -gt 180 ]; then\n\
             echo \"The apply is still running after 15 minutes; log: /var/log/nestbox-join.log\" >&2\n\
             exit 1\n\
           fi\n\
           sleep 5\n\
         done\n\
         status=$(cat /var/log/nestbox-join.status)\n\
         if [ \"$status\" != 0 ]; then\n\
           echo \"The apply failed (status $status); the last lines of /var/log/nestbox-join.log:\" >&2\n\
           tail -n 20 /var/log/nestbox-join.log >&2 || true\n\
           exit \"$status\"\n\
         fi\n\
         echo \"==> the node is installed\"\n"
    )
}

/// The three files a join line carries for a role: prepare half, apply half, compose.
///
/// A gateway runs its own package (ADR 0072); every other role runs the runner node package.
fn package_for(role: crate::domain::node::NodeRole) -> (&'static str, &'static str, &'static str) {
    if role == crate::domain::node::NodeRole::Gateway {
        (GATEWAY_PREPARE_SCRIPT, GATEWAY_APPLY_SCRIPT, GATEWAY_COMPOSE)
    } else {
        (PREPARE_SCRIPT, APPLY_SCRIPT, "")
    }
}

fn nonempty(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        None
    } else {
        Some(value.to_string())
    }
}

/// One gateway row, locked for the join so two nodes do not take the same address.
async fn load_gateway(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    environment_id: Uuid,
    id: Uuid,
) -> Result<Option<AttachedGateway>, ApiError> {
    let row: Option<(
        Uuid,
        String,
        String,
        String,
        Option<String>,
        i32,
        Option<String>,
        Option<Uuid>,
        Vec<String>,
    )> = sqlx::query_as(
        "SELECT id, name, overlay_cidr, overlay_ip, wg_public_key, wg_listen_port,
                public_endpoint, node_id, lan_cidrs
           FROM network_gateways
          WHERE environment_id = $1 AND id = $2
          FOR UPDATE",
    )
    .bind(environment_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db)?;
    Ok(row.map(
        |(
            id,
            name,
            overlay_cidr,
            overlay_ip,
            wg_public_key,
            wg_listen_port,
            public_endpoint,
            node_id,
            lan_cidrs,
        )| AttachedGateway {
            id,
            name,
            overlay_cidr,
            overlay_ip,
            wg_public_key,
            wg_listen_port,
            public_endpoint,
            node_id,
            lan_cidrs,
        },
    ))
}

/// The gateway's address in the node's LAN, when it has one.
///
/// A real gateway publishes it as its own `lan_address` (or its public address); the hub is
/// the appliance, so its local node answers.
async fn gateway_lan_address(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    gateway: Option<&AttachedGateway>,
) -> Result<Option<String>, ApiError> {
    match gateway {
        Some(gateway) => {
            let Some(node_id) = gateway.node_id else { return Ok(None) };
            let address: Option<String> = sqlx::query_scalar(
                "SELECT COALESCE(NULLIF(lan_address::text, ''), public_address)
                   FROM nodes WHERE id = $1",
            )
            .bind(node_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db)?
            .flatten();
            Ok(address.and_then(|value| nonempty(&value)))
        }
        None => {
            let address: Option<Option<String>> = sqlx::query_scalar(
                "SELECT public_address FROM nodes WHERE is_local ORDER BY created_at LIMIT 1",
            )
            .fetch_optional(&mut **tx)
            .await
            .map_err(db)?;
            Ok(address.flatten().and_then(|value| nonempty(&value)))
        }
    }
}

/// Trade a token for an identity. Single-use: the token is spent in the same transaction that
/// makes the node, so two machines racing on one token get one node and one refusal.
///
/// This is the node's own path: the node dials its gateway, so the gateway does not need its
/// address, and it starts under the default egress lock `strict` (ADR 0058). A machine the
/// control plane installs itself goes through [`join_with_key`].
pub async fn join(
    ctx: &ServiceContext,
    config: &Config,
    token: &str,
    public_key: &str,
    hostname: &str,
) -> Result<JoinAnswer, ApiError> {
    join_with_key(ctx, config, token, public_key, hostname, None, "strict").await
}

/// Trade a token for an identity, with the address the gateway dials and the egress lock.
///
/// `endpoint` is the machine's public address when the control plane installs it itself
/// (`connect`): with `gateway_dials` the peer carries it, with `node_dials` it is ignored.
/// The direction itself comes from the token, so the four install paths cannot disagree.
pub async fn join_with_key(
    ctx: &ServiceContext,
    config: &Config,
    token: &str,
    public_key: &str,
    hostname: &str,
    endpoint: Option<(String, u16)>,
    lock: &str,
) -> Result<JoinAnswer, ApiError> {
    join_with_details(ctx, config, token, public_key, hostname, endpoint, lock, None).await
}

/// The one join implementation; `lan_address` is what a node's join script detected.
#[allow(clippy::too_many_arguments)]
pub async fn join_with_details(
    ctx: &ServiceContext,
    config: &Config,
    token: &str,
    public_key: &str,
    hostname: &str,
    endpoint: Option<(String, u16)>,
    lock: &str,
    lan_address: Option<&str>,
) -> Result<JoinAnswer, ApiError> {
    if !enabled(config) {
        return Err(ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, "Joining nodes is not set up."));
    }
    if !valid_wg_key(public_key.trim()) {
        return Err(ApiError::validation("That is not a WireGuard public key."));
    }
    if !matches!(lock, "strict" | "exit_local") {
        return Err(ApiError::validation("A lock is 'strict' or 'exit_local'."));
    }
    let hub_public_key = std::fs::read_to_string(config.overlay.dir.join("hub.pub"))
        .map(|k| k.trim().to_string())
        .map_err(|_| ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, "The overlay hub has not started yet."))?;
    let endpoint = endpoint.filter(|(host, _port)| !host.trim().is_empty());
    let token_settings = settings_from_token(token);
    let settings = effective_settings(token_settings.clone(), endpoint.is_some());
    // The lock travels in the token since N1, so the wizard's choice, the console's review and
    // the installed machine are one fact. A token from before the field (or from an older
    // control plane) leaves it to the caller, which is what the connect path passes in. A
    // gateway is always `exit_local`, whatever either says.
    let lock = if token_settings.is_some() { settings.lock() } else { lock };

    let mut tx = ctx.pool.begin().await.map_err(db)?;
    let row: Option<(Uuid, Uuid, Uuid, String, Option<Uuid>)> = sqlx::query_as(
        "UPDATE node_join_tokens SET used_at = now()
          WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now()
          RETURNING id, environment_id, site_id, node_name, created_by",
    )
    .bind(session::hash_token(token))
    .fetch_optional(&mut *tx)
    .await
    .map_err(db)?;
    let Some((token_id, environment_id, site_id, node_name, created_by)) = row else {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "join link"));
    };
    sqlx::query("SELECT set_config('app.environment_id', $1, true)")
        .bind(environment_id.to_string())
        .execute(&mut *tx)
        .await
        .map_err(db)?;

    // The gateway row this token names. A named hub row is the same as naming none: `nodes`
    // says "hub" by leaving `network_gateway_id` NULL.
    let loaded = match settings.gateway_id {
        Some(id) => Some(
            load_gateway(&mut tx, environment_id, id)
                .await?
                .ok_or_else(|| ApiError::not_found(ErrorCode::GATEWAY_NOT_FOUND, "network gateway"))?,
        ),
        None => None,
    };
    let gateway = loaded.filter(|row| !(row.node_id.is_none() && row.name == "hub"));
    if settings.role == NodeRole::Gateway && gateway.is_none() {
        return Err(ApiError::validation("A gateway node needs the gateway it runs."));
    }

    // The node's own address: the gateway's `.1` for the gateway node, the next free host in
    // the gateway's /24 for its nodes, and today's per-site /24 for a node on the hub.
    let (overlay_ip, node_cidr) = if settings.role == NodeRole::Gateway {
        let gateway = gateway.as_ref().ok_or_else(|| ApiError::validation("A gateway node needs the gateway it runs."))?;
        (gateway.overlay_ip.clone(), gateway.overlay_cidr.clone())
    } else if let Some(gateway) = &gateway {
        let prefix = prefix_of(&gateway.overlay_cidr)
            .ok_or_else(|| ApiError::internal("a gateway network is malformed"))?;
        let taken = crate::store::postgres::network_gateways::addresses_in_use(
            &mut *tx,
            environment_id,
            &prefix,
        )
        .await
        .map_err(ApiError::from)?;
        let address = next_free_host_across(&prefix, &taken).ok_or_else(|| {
            ApiError::unavailable(
                ErrorCode::NODE_RUNTIME_UNAVAILABLE,
                "This gateway's network is full.",
            )
        })?;
        (address, gateway.overlay_cidr.clone())
    } else {
        // The site's network, made on first use. Locked so two joins do not both make one.
        let (cidr,): (Option<String>,) = sqlx::query_as("SELECT overlay_cidr FROM sites WHERE id = $1 FOR UPDATE")
            .bind(site_id)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
        let cidr = match cidr {
            Some(cidr) => cidr,
            None => {
                let n: i64 = sqlx::query_scalar("SELECT nextval('overlay_site_seq')").fetch_one(&mut *tx).await.map_err(db)?;
                if n > 254 {
                    return Err(ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, "This installation has used all its site networks."));
                }
                let cidr = format!("10.77.{n}.0/24");
                sqlx::query("UPDATE sites SET overlay_cidr = $2 WHERE id = $1").bind(site_id).bind(&cidr).execute(&mut *tx).await.map_err(db)?;
                cidr
            }
        };
        let prefix = prefix_of(&cidr).ok_or_else(|| ApiError::internal("a site network is malformed"))?;
        let taken = crate::store::postgres::network_gateways::addresses_in_use(
            &mut *tx,
            environment_id,
            &prefix,
        )
        .await
        .map_err(ApiError::from)?;
        let address = next_free_host_across(&prefix, &taken).ok_or_else(|| {
            ApiError::unavailable(
                ErrorCode::NODE_RUNTIME_UNAVAILABLE,
                "This site's network is full.",
            )
        })?;
        (address, cidr)
    };

    // The peer the node's tunnel points at. A gateway node peers with the hub; every other
    // node peers with its gateway, which for `None` is the control plane.
    let hub_endpoint = nonempty(&config.overlay.endpoint);
    let (peer_key, peer_ip, peer_endpoint) = if settings.role == NodeRole::Gateway {
        (hub_public_key.clone(), config.overlay.hub_ip.clone(), hub_endpoint.clone())
    } else if let Some(gateway) = &gateway {
        let endpoint = gateway
            .public_endpoint
            .as_deref()
            .and_then(nonempty)
            .map(|host| format!("{host}:{}", gateway.wg_listen_port));
        (gateway.wg_public_key.clone().unwrap_or_default(), gateway.overlay_ip.clone(), endpoint)
    } else {
        (hub_public_key.clone(), config.overlay.hub_ip.clone(), hub_endpoint.clone())
    };
    if settings.attach.uses_tunnel() && !valid_wg_key(peer_key.trim()) {
        return Err(ApiError::unavailable(
            ErrorCode::GATEWAY_NOT_READY,
            "The gateway has no WireGuard key yet. Join the gateway first, then its nodes.",
        ));
    }
    if settings.attach.uses_tunnel() && settings.direction == DialDirection::NodeDials && peer_endpoint.is_none() {
        return Err(ApiError::unavailable(
            ErrorCode::GATEWAY_NOT_READY,
            "The gateway has no public endpoint for a node to dial. Set one, or let the gateway dial the node.",
        ));
    }
    let listen_port = if settings.attach.uses_tunnel() && settings.direction == DialDirection::GatewayDials {
        Some(settings.listen_port.or(endpoint.as_ref().map(|(_host, port)| *port)).unwrap_or(DEFAULT_WG_PORT))
    } else {
        None
    };
    // A LAN node's own address is required; a gateway's is optional, because a gateway is a
    // machine in a LAN of its own whose uplink is a tunnel (G04). The gateway's address in a
    // LAN node's segment is best effort: when the control plane does not know it, `apply.sh`
    // reads it from the node's default route, which is the gateway in either arrangement.
    let lan_address = if settings.attach == NodeAttachment::Lan {
        let detected = parse_lan_address(settings.lan_address.as_deref().or(lan_address))?;
        Some(detected.ok_or_else(|| {
            ApiError::validation("A LAN-attached node needs its LAN address; the join request named none.")
        })?)
    } else {
        parse_lan_address(settings.lan_address.as_deref())?
    };
    let gateway_lan_ip = if settings.attach == NodeAttachment::Lan {
        gateway_lan_address(&mut tx, gateway.as_ref()).await?
    } else {
        None
    };
    let gateway_lan_cidrs = gateway
        .as_ref()
        .map(|gateway| gateway.lan_cidrs.clone())
        .unwrap_or_default();

    let plan = InstallPlan {
        role: settings.role,
        attach: settings.attach,
        direction: settings.direction,
        node_overlay_ip: &overlay_ip,
        gateway_overlay_ip: &peer_ip,
        hub_ip: &config.overlay.hub_ip,
        gateway_public_key: &peer_key,
        gateway_endpoint: peer_endpoint.as_deref(),
        listen_port,
        lan_address: lan_address.as_deref(),
        gateway_lan_ip: gateway_lan_ip.as_deref(),
    };
    let wireguard_config = plan.wireguard_config();

    let node_token = session::random_token();
    let runner_url = runner_url_for(
        settings.role,
        settings.attach,
        lan_address.as_deref(),
        &overlay_ip,
    );
    let runner_ref = if settings.role == NodeRole::Gateway {
        None
    } else {
        Some(format!("db://node-{node_name}"))
    };
    // The admin key is made here, once per node, before the row exists so the locator can be
    // written with it. Only the public half leaves the control plane (ADR 0072, section 3); the
    // private half goes into the vault below and its locator is all the database keeps.
    let node_id = Uuid::new_v4();
    let ssh_key_name = ssh_key_name(node_id);
    let (admin_public_key, admin_private_key, _admin_fingerprint) =
        access_service::generate_pair(&format!("nestbox:{node_name}"))?;
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url, environment_id, site_id,
                            overlay_ip, wg_public_key, runner_token_ref, node_token_ref, joined_at, zone, region, description,
                            role, attach, dial_direction, ssh_path, network_gateway_id, lan_address, ssh_key_ref)
         VALUES ($1, $2, $2, 'vm', 'unknown', false, $3, $4, $5, $6, $7, $8, $9, now(), $10, 'overlay', $11,
                 $12, $13, $14, $15, $16, $17::inet, $18)",
    )
    .bind(node_id)
    .bind(&node_name)
    .bind(&runner_url)
    .bind(environment_id)
    .bind(site_id)
    .bind(&overlay_ip)
    .bind(public_key.trim())
    .bind(runner_ref.as_deref())
    .bind(node_token::hash_locator(&node_token))
    .bind(&node_cidr)
    .bind(format!("Joined from {}", hostname.chars().take(60).collect::<String>()))
    .bind(settings.role.as_str())
    .bind(settings.attach.as_str())
    .bind(settings.direction.as_str())
    .bind(settings.ssh_path.as_str())
    .bind(gateway.as_ref().map(|row| row.id))
    .bind(lan_address.as_deref())
    .bind(ssh_key_locator(node_id))
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE node_join_tokens SET node_id = $2 WHERE id = $1").bind(token_id).bind(node_id).execute(&mut *tx).await.map_err(db)?;
    // Every node has a default data store from the moment it exists (ADR 0073). Migration
    // 0095 wrote one for the nodes that existed then; a node that joins later gets the same
    // row here, before anything can point a persistent root at a store that is not there.
    let default_store = crate::domain::data_store::NewDataStore::default_for(
        &super::persist_service::persistent_base(),
    );
    sqlx::query(
        "INSERT INTO data_stores (environment_id, node_id, name, kind, path, is_default, state)
         VALUES ($1, $2, $3, 'local', $4, true, 'ready')",
    )
    .bind(environment_id)
    .bind(node_id)
    .bind(&default_store.name)
    .bind(&default_store.path)
    .execute(&mut *tx)
    .await
    .map_err(db)?;
    // How the gateway reaches this node and how the node should leave: written in the same
    // transaction as the row, so a node never exists half described.
    let dialled = if settings.direction == DialDirection::GatewayDials { endpoint.as_ref() } else { None };
    crate::store::postgres::node_gateway::store_gateway(
        &mut tx,
        node_id,
        dialled.map(|(host, _port)| host.as_str()),
        dialled.map(|(_host, port)| i32::from(*port)),
        lock,
    )
    .await
    .map_err(ApiError::from)?;
    if settings.role == NodeRole::Gateway {
        let gateway = gateway.as_ref().ok_or_else(|| ApiError::validation("A gateway node needs the gateway it runs."))?;
        let affected = sqlx::query(
            "UPDATE network_gateways
                SET node_id = $2, wg_public_key = $3, status = 'unknown', last_seen_at = now()
              WHERE environment_id = $1 AND id = $4 AND node_id IS NULL",
        )
        .bind(environment_id)
        .bind(node_id)
        .bind(public_key.trim())
        .bind(gateway.id)
        .execute(&mut *tx)
        .await
        .map_err(db)?
        .rows_affected();
        if affected == 0 {
            return Err(ApiError::conflict(
                ErrorCode::CONFLICT,
                "That gateway was claimed by another machine at the same moment.",
            ));
        }
    }
    tx.commit().await.map_err(db)?;

    // The vault holds the token the control plane presents to this node's runner and the private
    // half of its admin key. If this fails the node row exists without a way in; the join is
    // reported as failed and the row stays visible as offline for an administrator to remove,
    // rather than being half hidden.
    secret_service::put_system(ctx, environment_id, created_by, &ssh_key_name, "token", &admin_private_key).await?;
    secret_service::put_system(ctx, environment_id, created_by, &format!("node-{node_name}"), "token", &node_token).await?;
    write_peers(&ctx.pool, &config.overlay.dir).await?;
    if let Some(router) = &ctx.router {
        let _ = sync(ctx, router).await;
    }
    Ok(JoinAnswer {
        node_id,
        node_name,
        environment_id,
        overlay_ip,
        hub_public_key,
        hub_endpoint: config.overlay.endpoint.clone(),
        hub_ip: config.overlay.hub_ip.clone(),
        registry: config.overlay.registry.clone(),
        hub_image: hub_image(config),
        control_url: config.overlay.control_url.clone(),
        node_token,
        egress_lock: lock.to_string(),
        gateway_id: gateway.as_ref().map(|row| row.id),
        gateway_name: gateway.as_ref().map(|row| row.name.clone()).unwrap_or_else(|| "hub".to_string()),
        gateway_public_key: peer_key,
        gateway_endpoint: peer_endpoint,
        gateway_overlay_ip: peer_ip,
        attach: settings.attach.as_str().to_string(),
        dial_direction: settings.direction.as_str().to_string(),
        ssh_path: settings.ssh_path.as_str().to_string(),
        role: settings.role.as_str().to_string(),
        lan_address,
        gateway_lan_ip,
        gateway_lan_cidrs,
        listen_port,
        wireguard_config,
        admin_public_key,
    })
}

/// The current node package, for a node that asks with its own token. This is how a node
/// follows the control plane's version: its sync timer fetches this, and if it differs from
/// what the node runs, pulls and recreates. Authenticated like every node call (ADR 0034).
pub async fn compose_for(ctx: &ServiceContext, node_id: Uuid, presented: &str) -> Result<String, ApiError> {
    let locator: Option<String> = sqlx::query_scalar("SELECT node_token_ref FROM nodes WHERE id = $1 AND wg_public_key IS NOT NULL")
        .bind(node_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(db)?
        .flatten();
    let Some(locator) = locator else {
        return Err(node_token::NodeTokenError::NotConfigured.to_api());
    };
    node_token::verify(&locator, &ctx.secret_dir, presented).map_err(|e| e.to_api())?;
    Ok(format!("{}\n", COMPOSE.trim_end()))
}

/// The login a node's admin key opens (ADR 0072, section 3). Never root, never a password.
pub const NODE_ADMIN_USER: &str = "nestbox-admin";

/// The vault name of a node's admin key: `node-ssh-<id>`.
///
/// One function for the join and the delete, so the name a node's key is stored under can never
/// drift away from the name the delete looks for.
pub fn ssh_key_name(node_id: Uuid) -> String {
    format!("node-ssh-{node_id}")
}

/// The locator written to `nodes.ssh_key_ref`: a pointer, never the key (ADR 0037).
pub fn ssh_key_locator(node_id: Uuid) -> String {
    format!("db://{}", ssh_key_name(node_id))
}

/// One node as the SSH and access work needs it: the addresses, the path and where its key is.
struct SshNode {
    id: Uuid,
    name: String,
    overlay_ip: Option<String>,
    lan_address: Option<String>,
    attach: String,
    ssh_path: String,
    is_local: bool,
    network_gateway_id: Option<Uuid>,
    ssh_key_ref: Option<String>,
    environment_id: Uuid,
}

/// The gateway a node belongs to, and what is known about reaching it.
struct GatewayJump {
    name: String,
    /// The address `ssh -J` jumps through, when the gateway publishes one.
    address: Option<String>,
    /// The gateway's own node, when it runs on one: its key opens the jump.
    node_id: Option<Uuid>,
}

/// Where an SSH login to one node lands, and through which host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SshTarget {
    /// The node's own address: its LAN address on a LAN-attached node, its overlay address
    /// otherwise.
    pub host: String,
    /// The jump host, only when the node's path says `via_gateway` and the gateway has one.
    pub jump: Option<String>,
    /// The only login a node's admin key opens.
    pub user: String,
}

/// A node's admin key, read once: the vault name, the material for this call, and what the
/// database and the console may see.
struct NodeKey {
    /// The vault name behind the `db://` locator.
    name: String,
    material: String,
    public_key: String,
    fingerprint: String,
    /// When the key was made or last rotated; this is what "already downloaded" is measured
    /// against.
    updated_at: Option<DateTime<Utc>>,
}

/// A node's admin key as the console shows it: the public half, never the material.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NodeSshKey {
    pub node_id: Uuid,
    pub node_name: String,
    /// `nestbox-admin`.
    pub username: String,
    /// The public half; a public key is not a secret.
    pub public_key: String,
    /// `SHA256:...`, the identifier the audit trail uses.
    pub fingerprint: String,
    /// Whether the single download is still available for this key.
    pub downloadable: bool,
    /// When the key was made or last rotated.
    pub issued_at: Option<DateTime<Utc>>,
}

/// The one-time private-key download for a node (ADR 0024's pattern, applied to this key).
///
/// Separate from [`NodeSshKey`] so no list or detail answer can serialise the material by
/// accident. Only an admin may ask for it, and only once per key.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct NodeSshKeyDownload {
    pub node_id: Uuid,
    pub node_name: String,
    pub username: String,
    pub fingerprint: String,
    /// The OpenSSH private key, ready to be saved as a 0600 file.
    pub private_key_pem: String,
    /// The name to save it under.
    pub filename: String,
    /// The address the key logs in at.
    pub host: String,
    /// The jump host an `ssh -J` needs, when the node's path says `via_gateway`.
    pub jump: Option<String>,
}

/// The host part of `host:port`, `[v6]:port` or a bare host.
///
/// The hub's endpoint is a WireGuard address with a UDP port; an SSH jump host takes the host
/// alone. A gateway's `public_endpoint` may carry a port, so a plain host is left as it is.
fn host_only(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() {
        return None;
    }
    if let Some(rest) = value.strip_prefix('[') {
        return rest
            .split_once(']')
            .map(|(host, _rest)| host.to_string())
            .filter(|host| !host.is_empty());
    }
    match value.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !host.contains(':') && port.parse::<u16>().is_ok() => {
            Some(host.to_string())
        }
        _ => Some(value.to_string()),
    }
}

/// Choose the SSH target a node's row names.
///
/// `via_gateway` jumps through the gateway's endpoint; `direct` does not. A LAN-attached node is
/// reached at its LAN address, because it has no tunnel to reach the overlay through
/// (ADR 0072, section 3).
pub fn ssh_target(
    ssh_path: &str,
    attach: &str,
    overlay_ip: Option<&str>,
    lan_address: Option<&str>,
    gateway_jump: Option<&str>,
) -> Option<SshTarget> {
    let clean = |value: Option<&str>| {
        value
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    let host = if attach == NodeAttachment::Lan.as_str() {
        clean(lan_address)?
    } else {
        clean(overlay_ip).or_else(|| clean(lan_address))?
    };
    let jump = if ssh_path == SshPath::ViaGateway.as_str() {
        clean(gateway_jump)
    } else {
        None
    };
    Some(SshTarget {
        host,
        jump,
        user: NODE_ADMIN_USER.to_string(),
    })
}

/// Build the ways an operator reaches one node, each with a literal command.
///
/// Only ways that exist are named: a node without a tunnel has no overlay way, and a node whose
/// path is `direct` has no gateway way. The commands are what the Access tab shows and what an
/// acceptance run types.
pub fn access_ways(
    attach: &str,
    ssh_path: &str,
    overlay_ip: Option<&str>,
    lan_address: Option<&str>,
    gateway_name: &str,
    gateway_jump: Option<&str>,
) -> Vec<AccessWay> {
    let mut ways = Vec::new();
    let Some(target) = ssh_target(ssh_path, attach, overlay_ip, lan_address, gateway_jump) else {
        return ways;
    };
    if let Some(jump) = &target.jump {
        ways.push(AccessWay {
            kind: "via_gateway".to_string(),
            address: Some(target.host.clone()),
            commands: vec![format!(
                "ssh -J {}@{} {}@{}",
                target.user, jump, target.user, target.host
            )],
            note: Some(format!(
                "Jumps through {gateway_name}. Use this node's admin key for the node, and a key the gateway accepts for the jump."
            )),
        });
    }
    if attach != NodeAttachment::Lan.as_str() {
        if let Some(address) = overlay_ip.map(str::trim).filter(|value| !value.is_empty()) {
            ways.push(AccessWay {
                kind: "overlay".to_string(),
                address: Some(address.to_string()),
                commands: vec![format!("ssh {}@{address}", target.user)],
                note: Some(format!(
                    "Needs a route into the overlay; a client profile on {gateway_name} provides one."
                )),
            });
        }
    }
    if let Some(address) = lan_address.map(str::trim).filter(|value| !value.is_empty()) {
        ways.push(AccessWay {
            kind: "lan".to_string(),
            address: Some(address.to_string()),
            commands: vec![format!("ssh {}@{address}", target.user)],
            note: Some(format!("Only from the {gateway_name} LAN.")),
        });
    }
    ways
}

/// Load one node of the caller's data center, or say that it does not exist.
async fn load_ssh_node(
    ctx: &ServiceContext,
    principal: &Principal,
    node_id: Uuid,
) -> Result<SshNode, ApiError> {
    let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
    let row: Option<(
        Uuid,
        String,
        Option<String>,
        Option<String>,
        String,
        String,
        bool,
        Option<Uuid>,
        Option<String>,
        Uuid,
    )> = sqlx::query_as(
        "SELECT id, name, overlay_ip, lan_address::text, attach, ssh_path, is_local,
                network_gateway_id, ssh_key_ref, environment_id
           FROM nodes
          WHERE id = $1 AND environment_id = $2",
    )
    .bind(node_id)
    .bind(scope.environment_id())
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    scope.commit().await.map_err(ApiError::from)?;
    let Some((
        id,
        name,
        overlay_ip,
        lan_address,
        attach,
        ssh_path,
        is_local,
        network_gateway_id,
        ssh_key_ref,
        environment_id,
    )) = row
    else {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "node"));
    };
    Ok(SshNode {
        id,
        name,
        overlay_ip,
        lan_address,
        attach,
        ssh_path,
        is_local,
        network_gateway_id,
        ssh_key_ref,
        environment_id,
    })
}

/// The gateway a node belongs to and what is known about jumping through it.
///
/// A node without a gateway sits on the hub, which is the control plane itself: its public
/// endpoint is the address an operator would jump through.
async fn jump_for(
    ctx: &ServiceContext,
    principal: &Principal,
    node: &SshNode,
    config: &Config,
) -> Result<GatewayJump, ApiError> {
    if let Some(gateway_id) = node.network_gateway_id {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
        let row: Option<(String, Option<String>, Option<Uuid>)> = sqlx::query_as(
            "SELECT name, public_endpoint, node_id
               FROM network_gateways
              WHERE id = $1 AND environment_id = $2",
        )
        .bind(gateway_id)
        .bind(scope.environment_id())
        .fetch_optional(scope.connection())
        .await
        .map_err(db)?;
        scope.commit().await.map_err(ApiError::from)?;
        let Some((name, endpoint, node_id)) = row else {
            return Err(ApiError::not_found(ErrorCode::GATEWAY_NOT_FOUND, "network gateway"));
        };
        return Ok(GatewayJump {
            name,
            address: endpoint.as_deref().and_then(host_only),
            node_id,
        });
    }
    Ok(GatewayJump {
        name: "hub".to_string(),
        address: host_only(&config.overlay.endpoint),
        node_id: None,
    })
}

/// How to reach a node: up to three ways, each with literal commands.
pub async fn access(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    id: Uuid,
) -> Result<NodeAccess, ApiError> {
    // One implementation of the three ways: `access_service` builds the literal commands
    // (G08). This wrapper keeps the name the older callers used.
    crate::services::access_service::node_access(ctx, config, principal, id).await
}

/// The public half and fingerprint of an OpenSSH private key.
///
/// Pure, so the one place that turns stored material into something displayable can be tested
/// without a vault, and so no caller invents a second fingerprint format.
fn key_facts(material: &str) -> Result<(String, String), ApiError> {
    let key = ssh_key::PrivateKey::from_openssh(material).map_err(|_| {
        ApiError::unprocessable(
            ErrorCode::SSH_KEY_UNREADABLE,
            "The node's admin key could not be read.",
        )
    })?;
    let public = key.public_key().to_openssh().map_err(|error| {
        ApiError::internal("The node's admin key could not be encoded.")
            .with_internal(error.to_string())
    })?;
    let fingerprint = key
        .public_key()
        .fingerprint(ssh_key::HashAlg::Sha256)
        .to_string();
    Ok((public, fingerprint))
}

/// Read a node's admin key: the vault name behind its locator, the material for this call, and
/// the facts that may be shown.
async fn load_node_key(
    ctx: &ServiceContext,
    environment_id: Uuid,
    locator: Option<&str>,
) -> Result<NodeKey, ApiError> {
    let locator = locator.ok_or_else(|| {
        ApiError::not_found(
            ErrorCode::SSH_KEY_NOT_FOUND,
            "This node has no admin key. Join it again to give it one.",
        )
    })?;
    let name = locator
        .strip_prefix("db://")
        .ok_or_else(|| ApiError::internal("a node's SSH key locator is not a db:// locator"))?
        .to_string();
    let material = secret_service::reveal(ctx, environment_id, &name).await?;
    let (public_key, fingerprint) = key_facts(&material)?;
    let mut scope = TenantScope::begin(&ctx.pool, environment_id).await.map_err(ApiError::from)?;
    let updated_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(
            "SELECT updated_at FROM stored_secrets WHERE name = $1 AND environment_id = $2",
        )
        .bind(&name)
        .bind(environment_id)
        .fetch_optional(scope.connection())
        .await
        .map_err(db)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(NodeKey {
        name,
        material,
        public_key,
        fingerprint,
        updated_at,
    })
}

/// Whether the single download was already spent for the key as it stands now.
///
/// The key's `updated_at` is the start of a key's life: a download before it belonged to the
/// previous key, and rotation is therefore also the way to get a new download. The audit trail
/// is the record of the download, so no second column has to be kept in step with it.
async fn download_exists(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
    since: DateTime<Utc>,
) -> Result<bool, ApiError> {
    let spent: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT 1 FROM audit_events
             WHERE environment_id = $1
               AND kind = 'node.ssh_key_downloaded'
               AND subject_id = $2
               AND created_at >= $3
         )",
    )
    .bind(scope.environment_id())
    .bind(node_id)
    .bind(since)
    .fetch_one(scope.connection())
    .await
    .map_err(db)?;
    Ok(spent)
}

/// A node's admin key as the Access tab shows it, including whether it can still be downloaded.
pub async fn ssh_key(
    ctx: &ServiceContext,
    principal: &Principal,
    node_id: Uuid,
) -> Result<NodeSshKey, ApiError> {
    require(principal, Permission::NodeRead)?;
    let node = load_ssh_node(ctx, principal, node_id).await?;
    let key = load_node_key(ctx, node.environment_id, node.ssh_key_ref.as_deref()).await?;
    let downloadable = principal.can(Permission::EnvironmentManage)
        && match key.updated_at {
            Some(since) => {
                let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
                let spent = download_exists(&mut scope, node.id, since).await?;
                scope.commit().await.map_err(ApiError::from)?;
                !spent
            }
            None => false,
        };
    Ok(NodeSshKey {
        node_id: node.id,
        node_name: node.name,
        username: NODE_ADMIN_USER.to_string(),
        public_key: key.public_key,
        fingerprint: key.fingerprint,
        downloadable,
        issued_at: key.updated_at,
    })
}

/// The one-time private half of a node's admin key. Admin only, once per key, audited.
///
/// The material is read before the download is claimed, so an unreadable key does not burn the
/// single chance. The claim itself is a `FOR UPDATE` on the key's vault row plus the audit
/// insert in one transaction: two clicks race on that lock, and the loser gets 410.
pub async fn download_ssh_key(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_id: Uuid,
) -> Result<NodeSshKeyDownload, ApiError> {
    // A shell on a node is the same privilege class as an environment-wide setting.
    require(principal, Permission::EnvironmentManage)?;
    let node = load_ssh_node(ctx, principal, node_id).await?;
    let key = load_node_key(ctx, node.environment_id, node.ssh_key_ref.as_deref()).await?;
    let gateway = jump_for(ctx, principal, &node, config).await?;
    let target = ssh_target(
        &node.ssh_path,
        &node.attach,
        node.overlay_ip.as_deref(),
        node.lan_address.as_deref(),
        gateway.address.as_deref(),
    )
    .ok_or_else(|| {
        ApiError::conflict(
            ErrorCode::GATEWAY_NOT_READY,
            "This node has no address to log in at yet.",
        )
    })?;

    let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
    let since: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT updated_at FROM stored_secrets WHERE name = $1 AND environment_id = $2 FOR UPDATE",
    )
    .bind(&key.name)
    .bind(scope.environment_id())
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    let since = since.ok_or_else(|| {
        ApiError::not_found(
            ErrorCode::SSH_KEY_NOT_FOUND,
            "The node's admin key is not in the vault. Rotate it to make a new one.",
        )
    })?;
    if download_exists(&mut scope, node.id, since).await? {
        return Err(ApiError::gone(
            ErrorCode::SSH_KEY_ALREADY_DOWNLOADED,
            "This key was already downloaded. Rotate it to get a new one.",
        ));
    }
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "node.ssh_key_downloaded",
            subject_type: Some("node"),
            subject_id: Some(node.id),
            // The fingerprint identifies the key without being the key.
            detail: &serde_json::json!({
                "fingerprint": &key.fingerprint,
                "username": NODE_ADMIN_USER,
                "host": &target.host,
                "jump": &target.jump,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;

    Ok(NodeSshKeyDownload {
        node_id: node.id,
        node_name: node.name.clone(),
        username: NODE_ADMIN_USER.to_string(),
        fingerprint: key.fingerprint,
        private_key_pem: key.material,
        filename: format!("nestbox-{}-admin.key", node.name),
        host: target.host,
        jump: target.jump,
    })
}

/// Install a new admin public key on a node, using the key that still works.
///
/// The new half is pushed with the old credential before the vault changes, so a node that
/// cannot be reached keeps a working key instead of a vault entry that no machine accepts.
async fn install_admin_key(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node: &SshNode,
    private_key: &str,
    admin_public_key: &str,
) -> Result<(), ApiError> {
    let gateway = jump_for(ctx, principal, node, config).await?;
    let target = ssh_target(
        &node.ssh_path,
        &node.attach,
        node.overlay_ip.as_deref(),
        node.lan_address.as_deref(),
        gateway.address.as_deref(),
    )
    .ok_or_else(|| {
        ApiError::conflict(
            ErrorCode::GATEWAY_NOT_READY,
            "This node has no address to log in at yet.",
        )
    })?;

    // The jump itself is a login on the gateway, so it needs the gateway's own admin key rather
    // than this node's. Only a gateway that runs on a node has one; the hub is the control plane
    // itself, and the control plane reaches the overlay directly, so it does not jump through
    // its own public address.
    let mut jump = None;
    if let (Some(address), Some(gateway_node)) = (target.jump.as_ref(), gateway.node_id) {
        let mut scope = TenantScope::begin(&ctx.pool, node.environment_id).await.map_err(ApiError::from)?;
        let locator: Option<String> = sqlx::query_scalar(
            "SELECT ssh_key_ref FROM nodes WHERE id = $1 AND environment_id = $2",
        )
        .bind(gateway_node)
        .bind(scope.environment_id())
        .fetch_optional(scope.connection())
        .await
        .map_err(db)?
        .flatten();
        scope.commit().await.map_err(ApiError::from)?;
        if let Some(name) = locator.as_deref().and_then(|locator| locator.strip_prefix("db://")) {
            // A gateway without a readable key is not a reason to fail the rotation: the direct
            // path from the hub still reaches the node.
            if let Ok(material) = secret_service::reveal(ctx, node.environment_id, name).await {
                jump = Some(SshJump {
                    host: address.clone(),
                    port: 22,
                    user: NODE_ADMIN_USER.to_string(),
                    private_key: Some(material),
                });
            }
        }
    }

    let request = RemoteSshRun {
        host: target.host,
        port: 22,
        user: target.user,
        password: None,
        private_key: Some(private_key.to_string()),
        script: ADMIN_KEY_SCRIPT.to_string(),
        env: std::collections::BTreeMap::from([(
            "NB_ADMIN_PUBKEY".to_string(),
            admin_public_key.to_string(),
        )]),
        timeout_seconds: 120,
        jump,
    };
    let result: ExecResult = ctx.runtime.remote_ssh_run(request).await.map_err(|error| {
        ApiError::unavailable(
            ErrorCode::GATEWAY_NOT_READY,
            format!("The node could not be reached over SSH: {error}"),
        )
    })?;
    if result.exit_code != Some(0) {
        return Err(ApiError::unavailable(
            ErrorCode::GATEWAY_NOT_READY,
            format!(
                "The node refused the new admin key: {}",
                result.output.chars().take(300).collect::<String>()
            ),
        ));
    }
    Ok(())
}

/// Replace a node's admin key: push a new public half, then put the new private half in the
/// vault. The old key keeps working until the node has accepted the new one.
pub async fn rotate_ssh_key(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_id: Uuid,
) -> Result<NodeSshKey, ApiError> {
    require(principal, Permission::EnvironmentManage)?;
    let node = load_ssh_node(ctx, principal, node_id).await?;
    let current = load_node_key(ctx, node.environment_id, node.ssh_key_ref.as_deref()).await?;
    let (public_key, private_key, fingerprint) =
        access_service::generate_pair(&format!("nestbox:{}", node.name))?;
    install_admin_key(ctx, config, principal, &node, &current.material, &public_key).await?;

    secret_service::put_system(
        ctx,
        node.environment_id,
        Some(principal.user_id),
        &current.name,
        "token",
        &private_key,
    )
    .await?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
    let issued_at: Option<DateTime<Utc>> = sqlx::query_scalar(
        "SELECT updated_at FROM stored_secrets WHERE name = $1 AND environment_id = $2",
    )
    .bind(&current.name)
    .bind(scope.environment_id())
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "node.ssh_key_rotated",
            subject_type: Some("node"),
            subject_id: Some(node.id),
            detail: &serde_json::json!({ "fingerprint": fingerprint }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(NodeSshKey {
        node_id: node.id,
        node_name: node.name,
        username: NODE_ADMIN_USER.to_string(),
        public_key,
        fingerprint,
        // A rotated key has not been downloaded yet.
        downloadable: true,
        issued_at,
    })
}

/// Rewrite the hub's peer list from the nodes table. Atomic: written beside and renamed, so the
/// hub never reads half a file.
pub async fn write_peers(pool: &sqlx::PgPool, dir: &Path) -> Result<(), ApiError> {
    // A node on a gateway is not the hub's peer: the hub routes its /24 through the gateway.
    // A LAN node behind the gateway gets a /32 in that gateway's `AllowedIPs` instead.
    //
    // This reads `nodes` only, not `network_gateways`: the peer list is written for the whole
    // installation and therefore cannot carry a tenant scope, and `network_gateways` is
    // row-level secured. Both facts a gateway row would add follow from its node instead:
    // its `.1` address names its `/24`, and every node of a gateway — the gateway's own
    // machine gets its `.1` — stands in that same network, so a LAN node of a gateway is
    // the LAN node whose address starts with the gateway's prefix. Matching on
    // `network_gateway_id` would be wrong here: that column of a gateway *node* names the
    // gateway above it, which is the hub.
    let rows: Vec<(String, String, String, Option<String>)> = sqlx::query_as(
        "SELECT n.name, n.wg_public_key,
                CASE WHEN n.role = 'gateway'
                     THEN regexp_replace(n.overlay_ip, '\\.[0-9]+$', '.0/24') || COALESCE(
                          (SELECT string_agg(', ' || lan.overlay_ip || '/32', '' ORDER BY lan.overlay_ip)
                             FROM nodes lan
                            WHERE lan.network_gateway_id IS NOT NULL
                              AND lan.role <> 'gateway'
                              AND lan.attach = 'lan'
                              AND lan.overlay_ip IS NOT NULL
                              AND lan.overlay_ip LIKE regexp_replace(n.overlay_ip, '\\.[0-9]+$', '') || '.%'), '')
                     ELSE n.overlay_ip || '/32' END,
                CASE WHEN n.public_endpoint IS NOT NULL
                     THEN n.public_endpoint || ':' || n.wg_listen_port END
           FROM nodes n
          WHERE n.wg_public_key IS NOT NULL AND n.overlay_ip IS NOT NULL
            AND (n.network_gateway_id IS NULL OR n.role = 'gateway')
          ORDER BY n.overlay_ip",
    )
    .fetch_all(pool)
    .await
    .map_err(db)?;
    let text = render_peers_allowed(&rows);
    // Unchanged is not rewritten: the hub applies a changed file, and the loop calls this often.
    if std::fs::read_to_string(dir.join("peers.conf")).is_ok_and(|current| current == text) {
        return Ok(());
    }
    let temp = dir.join("peers.conf.tmp");
    std::fs::write(&temp, text).map_err(|e| ApiError::internal(format!("cannot write the peer list: {e}")))?;
    std::fs::rename(&temp, dir.join("peers.conf")).map_err(|e| ApiError::internal(format!("cannot replace the peer list: {e}")))?;
    Ok(())
}

/// Load the joined nodes into the router, and look at each one.
///
/// A node that answers is online; one that does not is offline, and the previous measurement
/// stays. A node never measured is measured once it answers, so its budget appears without a
/// click.
pub async fn sync(ctx: &ServiceContext, router: &crate::runtime::router::RuntimeRouter) -> Result<(), ApiError> {
    let rows: Vec<(Uuid, Uuid, String, Option<String>, String)> = sqlx::query_as(
        "SELECT id, environment_id, runner_url, runner_token_ref, status FROM nodes
          WHERE NOT is_local AND runner_url <> '' AND environment_id IS NOT NULL",
    )
    .fetch_all(&ctx.pool)
    .await
    .map_err(db)?;
    let mut remotes = Vec::new();
    let mut environments = std::collections::HashMap::new();
    for (id, environment_id, runner_url, token_ref, _status) in &rows {
        let Some(token_ref) = token_ref else { continue };
        let Ok(token) = secret_service::credential(ctx, *environment_id, token_ref).await else {
            tracing::warn!(node = %id, "a joined node's token cannot be read from the vault");
            continue;
        };
        environments.insert(*id, *environment_id);
        remotes.push(RemoteNode { id: *id, runner_url: runner_url.clone(), token });
    }
    router.set_remotes(remotes);

    for (id, environment_id, _url, _ref, status) in rows {
        if !environments.contains_key(&id) {
            continue;
        }
        let adapter = router.for_node(Some(id));
        let answered = tokio::time::timeout(std::time::Duration::from_secs(4), adapter.health())
            .await
            .map(|r| r.is_ok())
            .unwrap_or(false);
        if answered {
            let measured: bool = sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM hardware_profiles WHERE node_id = $1)")
                .bind(id)
                .fetch_one(&ctx.pool)
                .await
                .unwrap_or(true);
            if status != "online" || !measured {
                if let Err(error) = super::model_service::measure_node(ctx, environment_id, id).await {
                    tracing::warn!(node = %id, code = error.code.0, "a joined node answered but could not be measured");
                }
            } else {
                sqlx::query("UPDATE nodes SET last_seen = now() WHERE id = $1").bind(id).execute(&ctx.pool).await.map_err(db)?;
            }
        } else if status != "offline" {
            sqlx::query("UPDATE nodes SET status = 'offline', updated_at = now() WHERE id = $1")
                .bind(id)
                .execute(&ctx.pool)
                .await
                .map_err(db)?;
        }
    }
    Ok(())
}

/// Whether anything still lives on a node: sandboxes, models or persistent folders.
pub async fn node_is_empty(pool: &sqlx::PgPool, node_id: Uuid) -> Result<bool, ApiError> {
    sqlx::query_scalar("SELECT nb_node_is_empty($1)")
        .bind(node_id)
        .fetch_one(pool)
        .await
        .map_err(db)
}

/// Delete an empty joined node on the control plane's own initiative (the reaper of rented
/// machines). Returns false, touching nothing, if anything still lives there.
pub async fn remove_if_empty(ctx: &ServiceContext, config: &Config, environment_id: Uuid, node_id: Uuid) -> Result<bool, ApiError> {
    if !node_is_empty(&ctx.pool, node_id).await? {
        return Ok(false);
    }
    let name: Option<String> = sqlx::query_scalar("DELETE FROM nodes WHERE id = $1 AND environment_id = $2 AND wg_public_key IS NOT NULL RETURNING name")
        .bind(node_id)
        .bind(environment_id)
        .fetch_optional(&ctx.pool)
        .await
        .map_err(db)?;
    // The peer list first: a node that is gone from the table must be gone from the hub even if
    // the clean-up below fails.
    if enabled(config) {
        write_peers(&ctx.pool, &config.overlay.dir).await?;
    }
    if let Some(name) = name {
        // `stored_secrets` is row-level secured: delete inside the data center's scope.
        let mut scope = TenantScope::begin(&ctx.pool, environment_id).await.map_err(ApiError::from)?;
        for secret in [format!("node-{name}"), ssh_key_name(node_id)] {
            sqlx::query("DELETE FROM stored_secrets WHERE name = $1")
                .bind(secret)
                .execute(scope.connection())
                .await
                .map_err(db)?;
        }
        scope.commit().await.map_err(ApiError::from)?;
    }
    if let Some(router) = &ctx.router {
        let _ = sync(ctx, router).await;
    }
    Ok(true)
}

/// The folders on a node that changed after their last snapshot.
///
/// A node delete may only go ahead when the work on it has a copy somewhere. The check asks
/// the node itself, because only the node can see file times; an unreachable node answers
/// nothing and is left to the operator's judgement (A14, MT).
async fn roots_changed_since_last_snapshot(
    ctx: &ServiceContext,
    principal: &Principal,
    node_id: Uuid,
) -> Result<Vec<String>, ApiError> {
    let rows: Vec<(String, String, DateTime<Utc>, Option<DateTime<Utc>>)> = {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
        let rows = sqlx::query_as(
            "SELECT r.slug, r.host_path, r.created_at,
                    (SELECT max(s.taken_at) FROM root_snapshots s WHERE s.root_id = r.id) AS last_snapshot
               FROM persistent_roots r
              WHERE r.environment_id = $1 AND r.node_id = $2
              ORDER BY r.slug",
        )
        .bind(scope.environment_id())
        .bind(node_id)
        .fetch_all(scope.connection())
        .await
        .map_err(db)?;
        scope.commit().await.map_err(ApiError::from)?;
        rows
    };
    let mut changed = Vec::new();
    for (slug, host_path, created_at, last_snapshot) in rows {
        let since = last_snapshot.unwrap_or(created_at);
        if let Ok(true) = ctx
            .runtime_for(node_id)
            .root_changed_since(&host_path, since)
            .await
        {
            changed.push(slug);
        }
    }
    Ok(changed)
}

/// Remove a joined node: its row, its token and its place on the hub. Refused while sandboxes
/// or installs still live there, because deleting the row would orphan them. An archived folder
/// does not block the delete, but one that changed after its last snapshot does: that work would
/// have no copy.
/// Remove a joined node: its row, its token and its place on the hub. `NodeManage`, because
/// taking a machine out is the same operator work as draining it; only a machine with no
/// sandboxes, installs or persistent folders can go. Refused while data still lives there,
/// because deleting the row would orphan it.
pub async fn remove(ctx: &ServiceContext, config: &Config, principal: &Principal, node_id: Uuid) -> Result<(), ApiError> {
    require(principal, Permission::NodeManage)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal).await.map_err(ApiError::from)?;
    let (name, joined, env): (String, bool, Option<Uuid>) =
        sqlx::query_as("SELECT name, wg_public_key IS NOT NULL, environment_id FROM nodes WHERE id = $1")
            .bind(node_id)
            .fetch_optional(scope.connection())
            .await
            .map_err(db)?
            .ok_or_else(|| ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "node"))?;
    if !joined || env != Some(principal.environment_id) {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "node"));
    }
    let changed = roots_changed_since_last_snapshot(ctx, principal, node_id).await?;
    if !changed.is_empty() {
        return Err(ApiError::conflict(
            ErrorCode::ROOT_IN_USE,
            format!(
                "These folders changed since their last snapshot: {}. Snapshot or archive them first; deleting the node would lose that work.",
                changed.join(", ")
            ),
        ));
    }
    let busy: i64 = sqlx::query_scalar(
        "SELECT (SELECT count(*) FROM sandboxes WHERE node_id = $1 AND status <> 'deleted')
              + (SELECT count(*) FROM model_installs WHERE node_id = $1)
              + (SELECT count(*) FROM persistent_roots WHERE node_id = $1 AND archived_at IS NULL)",
    )
    .bind(node_id)
    .fetch_one(scope.connection())
    .await
    .map_err(db)?;
    if busy > 0 {
        return Err(ApiError::conflict(ErrorCode::SANDBOX_INVALID_STATE, "Sandboxes, models or persistent folders still live on this node. Move them to another node first: a machine is only deleted once its data has a home."));
    }
    sqlx::query("DELETE FROM nodes WHERE id = $1").bind(node_id).execute(scope.connection()).await.map_err(db)?;
    sqlx::query("DELETE FROM stored_secrets WHERE name = $1 AND environment_id = $2")
        .bind(format!("node-{name}"))
        .bind(scope.environment_id())
        .execute(scope.connection())
        .await
        .map_err(db)?;
    // The admin key belongs to the machine that is gone: leaving it in the vault would leave a
    // shell credential for a node that no longer exists.
    sqlx::query("DELETE FROM stored_secrets WHERE name = $1 AND environment_id = $2")
        .bind(ssh_key_name(node_id))
        .bind(scope.environment_id())
        .execute(scope.connection())
        .await
        .map_err(db)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "node.remove",
            subject_type: Some("node"),
            subject_id: Some(node_id),
            detail: &serde_json::json!({ "node": name }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    if enabled(config) {
        write_peers(&ctx.pool, &config.overlay.dir).await?;
    }
    if let Some(router) = &ctx.router {
        let _ = sync(ctx, router).await;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_node_gets_the_first_free_address_and_never_dot_one() {
        assert_eq!(next_free_host("10.77.3", &[]), Some("10.77.3.2".into()));
        assert_eq!(next_free_host("10.77.3", &["10.77.3.2".into(), "10.77.3.3".into()]), Some("10.77.3.4".into()));
        let full: Vec<String> = (2..=254).map(|n| format!("10.77.3.{n}")).collect();
        assert_eq!(next_free_host("10.77.3", &full), None);
    }

    #[test]
    fn an_address_held_by_a_profile_or_a_running_move_is_not_handed_out() {
        // The union is the point: a row that only `nodes` knows about would hand out the
        // address of a client profile or of a node whose move has not committed yet.
        let taken = AddressesInUse {
            nodes: vec!["10.77.3.2".into()],
            clients: vec!["10.77.3.3".into()],
            moves: vec!["10.77.3.4".into()],
        };
        assert_eq!(
            next_free_host_across("10.77.3", &taken),
            Some("10.77.3.5".into())
        );
        // One source alone still reserves its address.
        let profiles_only = AddressesInUse {
            clients: vec!["10.77.3.2".into()],
            ..AddressesInUse::default()
        };
        assert_eq!(
            next_free_host_across("10.77.3", &profiles_only),
            Some("10.77.3.3".into())
        );
        let moves_only = AddressesInUse {
            moves: vec!["10.77.3.2".into()],
            ..AddressesInUse::default()
        };
        assert_eq!(
            next_free_host_across("10.77.3", &moves_only),
            Some("10.77.3.3".into())
        );
    }

    #[test]
    fn the_prefix_of_a_site_network_is_read_from_its_cidr() {
        assert_eq!(prefix_of("10.77.12.0/24"), Some("10.77.12".into()));
        assert_eq!(prefix_of("nonsense"), None);
    }

    #[test]
    fn only_a_wireguard_key_shaped_value_is_accepted() {
        assert!(valid_wg_key("8GVx1N0wZ2tJ5p3m8cEoQ0Yg3ZtWk1bq6sT9eXr+pQk="));
        assert!(!valid_wg_key("short"));
        assert!(!valid_wg_key(&"a".repeat(44)));
        assert!(!valid_wg_key("8GVx1N0wZ2tJ5p3m8cEoQ0Yg3ZtWk1bq6sT9eXr+p;k="));
    }

    #[test]
    fn the_peer_file_names_each_node_at_its_own_address_only() {
        let text = render_peers(&[("gpu-1".into(), "KEY1=".into(), "10.77.1.2".into(), None)]);
        assert!(text.contains("[Peer]\nPublicKey = KEY1=\nAllowedIPs = 10.77.1.2/32"));
        assert!(!text.contains("0.0.0.0"));
        // A node the hub does not dial carries no endpoint: its tunnel is the node's business.
        assert!(!text.contains("Endpoint"));
    }

    #[test]
    fn a_hub_dialled_node_carries_its_endpoint_and_a_keepalive() {
        let text = render_peers(&[(
            "far-1".into(),
            "KEY2=".into(),
            "10.77.1.3".into(),
            Some("1.2.3.4:51820".into()),
        )]);
        assert!(text.contains("Endpoint = 1.2.3.4:51820"));
        assert!(text.contains("PersistentKeepalive = 25"));
    }

    #[test]
    fn a_shebang_is_dropped_from_an_inlined_script() {
        assert_eq!(without_shebang("#!/bin/sh\nset -eu\necho hi\n"), "set -eu\necho hi\n");
        assert_eq!(without_shebang("no newline"), "no newline");
    }

    #[test]
    fn the_script_and_the_compose_file_have_the_placeholders_the_service_fills() {
        assert!(SCRIPT.contains("__CONTROL_URL__") && SCRIPT.contains("__TOKEN__") && SCRIPT.contains("__COMPOSE__"));
        assert!(!COMPOSE.contains("__"));
        // The join script must not learn the private key's value into the request it sends.
        assert!(SCRIPT.contains("\"public_key\""));
        assert!(!SCRIPT.contains("private_key"));
    }

    #[test]
    fn a_gateway_token_carries_the_gateway_package() {
        use crate::domain::node::NodeRole;
        let (prepare, apply, compose) = package_for(NodeRole::Gateway);
        assert!(prepare.contains("gateway"));
        assert!(!apply.contains("sandbox-runner"));
        assert!(compose.contains("overlay-hub"));
        let (prepare, apply, _) = package_for(NodeRole::Sandbox);
        assert!(prepare.contains("Installing Docker"));
        assert!(apply.contains("COMPOSE_PROFILES"));
    }

    fn settings() -> JoinSettings {
        JoinSettings {
            gateway_id: Some(Uuid::from_u128(7)),
            attach: NodeAttachment::Lan,
            direction: DialDirection::GatewayDials,
            ssh_path: SshPath::Direct,
            role: NodeRole::Model,
            listen_port: Some(51822),
            lan_address: Some("192.168.10.9".into()),
            lock: "exit_local".into(),
        }
    }

    #[test]
    fn a_token_carries_the_four_fields_the_role_and_the_lock() {
        let token = token_with_settings("abc123", &settings());
        assert!(token.starts_with("abc123."));
        assert_eq!(settings_from_token(&token), Some(settings()));
        // With only the token in hand, the answer's lock is still the wizard's choice (N1).
        let parsed = settings_from_token(&token).expect("a token with a suffix");
        assert_eq!(parsed.lock(), "exit_local");
    }

    #[test]
    fn a_token_from_before_the_fields_keeps_the_old_behaviour() {
        // No dot: a token as the old control plane made it.
        assert_eq!(settings_from_token("abc123"), None);
        // The old script dialled; the old connect route was dialled by the hub.
        assert_eq!(effective_settings(None, false), JoinSettings::default());
        assert_eq!(effective_settings(None, true).direction, DialDirection::GatewayDials);
        // The defaults are exactly what a joined node did before ADR 0072.
        let legacy = JoinSettings::default();
        assert_eq!(legacy.attach, NodeAttachment::Wireguard);
        assert_eq!(legacy.ssh_path, SshPath::ViaGateway);
        assert_eq!(legacy.role, NodeRole::Sandbox);
        assert_eq!(legacy.gateway_id, None);
    }

    #[test]
    fn a_token_that_names_its_fields_renders_the_same_for_script_and_connect() {
        let parsed = settings_from_token(&token_with_settings("abc123", &settings()));
        // The install path is not an input any more: the token says direction and attachment.
        let script = effective_settings(parsed.clone(), false);
        let connect = effective_settings(parsed, true);
        assert_eq!(script, connect);
        assert_eq!(script, settings());
    }

    #[test]
    fn an_edited_token_payload_is_not_a_token() {
        // The hash covers the whole string, so a changed suffix stops matching; the parser
        // itself must also refuse nonsense rather than guess a role.
        let mut token = token_with_settings("abc123", &settings());
        token.push('x');
        assert_eq!(settings_from_token(&token), None);
    }

    #[test]
    fn the_four_fields_are_validated_with_one_sentence_each() {
        assert!(JoinSettings::from_fields(None, Some("lan"), Some("node_dials"), Some("direct"), Some("model"), None, Some("192.168.10.9"), None).is_ok());
        assert!(JoinSettings::from_fields(None, Some("bridged"), None, None, None, None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, Some("sideways"), None, None, None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, Some("elsewhere"), None, None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, None, Some("gpu"), None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, None, None, Some(0), None, None).is_err());
        // A gateway node without the gateway it runs is refused before a token is made.
        assert!(JoinSettings::from_fields(None, None, None, None, Some("gateway"), None, None, None).is_err());
        // A LAN address on a WireGuard node means nothing and is dropped, not stored.
        let wireguard = JoinSettings::from_fields(None, None, None, None, None, None, Some("192.168.10.9"), None).expect("settings");
        assert_eq!(wireguard.lan_address, None);
    }

    #[test]
    fn a_gateway_keeps_its_lan_address_although_its_uplink_is_a_tunnel() {
        // A gateway is dialled over WireGuard like any node, and is at the same time the router
        // of a LAN of its own. Its address there is not about its uplink (G04).
        let gateway = JoinSettings::from_fields(
            Some(Uuid::from_u128(7)),
            Some("wireguard"),
            Some("node_dials"),
            Some("via_gateway"),
            Some("gateway"),
            None,
            Some("192.168.10.1"),
            None,
        )
        .expect("settings");
        assert_eq!(gateway.attach, NodeAttachment::Wireguard);
        assert_eq!(gateway.lan_address.as_deref(), Some("192.168.10.1"));
        // A gateway never takes a full tunnel of its own (N1).
        assert_eq!(gateway.lock(), "exit_local");
        // The token carries it to the machine that runs the gateway's package.
        assert_eq!(
            settings_from_token(&token_with_settings("abc123", &gateway)),
            Some(gateway)
        );
    }

    #[test]
    fn a_runner_is_reached_at_the_lan_address_of_a_lan_node_and_nowhere_on_a_gateway() {
        assert_eq!(
            runner_url_for(NodeRole::Sandbox, NodeAttachment::Wireguard, None, "10.77.7.2"),
            "http://10.77.7.2:9000"
        );
        assert_eq!(
            runner_url_for(NodeRole::Sandbox, NodeAttachment::Lan, Some("192.168.10.9"), "10.77.7.2"),
            "http://192.168.10.9:9000"
        );
        // A gateway runs no runner at all, whatever its attach says.
        assert_eq!(
            runner_url_for(NodeRole::Gateway, NodeAttachment::Wireguard, Some("192.168.10.1"), "10.77.7.1"),
            ""
        );
    }

    #[test]
    fn strict_is_a_full_tunnel_to_the_gateway_and_exit_local_keeps_the_local_line() {
        // Strict: every address through the peer, which is the node's gateway, plus the kill
        // switch that stops a container from using the WAN instead.
        assert!(APPLY_SCRIPT.contains("AllowedIPs = 0.0.0.0/0"));
        assert!(APPLY_SCRIPT.contains("DOCKER-USER -o \"$wan\" -j REJECT"));
        // On a LAN node the same mode is the default route via the gateway's LAN address; there
        // is no tunnel to take down, so the route is the lock (G09).
        assert!(APPLY_SCRIPT.contains("ip route replace default via \"$gateway\""));
        // Exit local: the split list the control plane rendered (gateway and hub), and the
        // default route this machine had before a lock moved it.
        assert!(APPLY_SCRIPT.contains("AllowedIPs = ${split_allowed}"));
        assert!(APPLY_SCRIPT.contains("ip route replace default $restore"));
        assert!(APPLY_SCRIPT.contains("/etc/nestbox/default-route"));
    }

    #[test]
    fn the_node_reports_the_exit_address_it_measured_itself() {
        // Measured on the node, not in the console, and never taken from a captive portal.
        assert!(APPLY_SCRIPT.contains("nestbox-node-exit-ip"));
        assert!(APPLY_SCRIPT.contains("/api/v1/node/exit-ip"));
        assert!(APPLY_SCRIPT.contains("api.ipify.org"));
        assert!(APPLY_SCRIPT.contains("*[!0-9a-fA-F:.]*)"));
    }

    #[test]
    fn the_lan_apply_half_routes_through_the_gateway_and_opens_9000_to_it_only() {
        // The rendered script, not a re-description of it: these are the lines that make a LAN
        // attach work, and the tunnel is not begun at all on that path.
        assert!(APPLY_SCRIPT.contains("ip route replace \"$NB_HUB_IP/32\" via \"$GATEWAY_LAN_IP\""));
        assert!(APPLY_SCRIPT.contains("NB-LAN-IN"));
        assert!(APPLY_SCRIPT.contains("--dport 9000 -s \"$GATEWAY_LAN_IP\" -j ACCEPT"));
        assert!(APPLY_SCRIPT.contains("--dport 9000 -j DROP"));
        assert!(APPLY_SCRIPT.contains("wg-quick up nb0"));
        // The runner and the forward range are told the same address the gateway reaches.
        assert!(COMPOSE.contains("NESTBOX_FORWARD_BIND: ${OVERLAY_IP}"));
    }

    #[test]
    fn a_gateway_peer_routes_its_network_and_its_lan_nodes() {
        let text = render_peers_allowed(&[(
            "berlin".into(),
            "KEY=".into(),
            "10.77.7.0/24, 10.77.7.9/32".into(),
            None,
        )]);
        assert!(text.contains("AllowedIPs = 10.77.7.0/24, 10.77.7.9/32"));
        // A gateway the hub dials carries its endpoint, exactly like a node.
        let dialled = render_peers_allowed(&[("berlin".into(), "KEY=".into(), "10.77.7.0/24".into(), Some("gw:51821".into()))]);
        assert!(dialled.contains("Endpoint = gw:51821"));
    }

    #[test]
    fn the_node_package_starts_by_role_through_profiles() {
        // The compose file itself is static; the role picks its profiles in `.env`.
        assert!(COMPOSE.contains("profiles:"));
        assert!(APPLY_SCRIPT.contains("COMPOSE_PROFILES"));
        assert!(COMPOSE.contains("nestbox-sandbox-runner"));
    }

    fn sample_answer(admin_public_key: String) -> JoinAnswer {
        JoinAnswer {
            node_id: Uuid::nil(),
            node_name: "gpu-1".into(),
            environment_id: Uuid::nil(),
            overlay_ip: "10.77.9.2".into(),
            hub_public_key: "HUB=".into(),
            hub_endpoint: "hub.example.net:51821".into(),
            hub_ip: "10.77.0.1".into(),
            registry: "registry.example.net:5000".into(),
            hub_image: "registry.example.net:5000/nestbox-overlay-hub:latest".into(),
            control_url: "http://10.77.0.1:8000".into(),
            node_token: "token".into(),
            egress_lock: "strict".into(),
            gateway_id: None,
            gateway_name: "hub".into(),
            gateway_public_key: "GW=".into(),
            gateway_endpoint: Some("hub.example.net:51821".into()),
            gateway_overlay_ip: "10.77.0.1".into(),
            attach: "wireguard".into(),
            dial_direction: "node_dials".into(),
            ssh_path: "via_gateway".into(),
            role: "sandbox".into(),
            lan_address: None,
            gateway_lan_ip: None,
            gateway_lan_cidrs: Vec::new(),
            listen_port: None,
            wireguard_config: None,
            admin_public_key,
        }
    }

    #[test]
    fn the_join_answer_carries_the_public_half_and_nothing_else() {
        let (public, private, _fingerprint) =
            access_service::generate_pair("nestbox:unit").expect("a pair");
        let text = serde_json::to_string(&sample_answer(public.clone())).expect("json");
        assert!(text.contains(&public));
        // The whole point of ADR 0072's key paragraph: the private half stays in the vault.
        assert!(!text.contains("PRIVATE KEY"));
        assert!(!text.contains(&private));
    }

    #[test]
    fn a_node_key_is_a_vault_locator_and_never_the_key() {
        let id = Uuid::parse_str("6f9619ff-8b86-d011-b42d-00c04fc964ff").expect("uuid");
        assert_eq!(ssh_key_name(id), "node-ssh-6f9619ff-8b86-d011-b42d-00c04fc964ff");
        assert_eq!(ssh_key_locator(id), "db://node-ssh-6f9619ff-8b86-d011-b42d-00c04fc964ff");
        assert!(!ssh_key_locator(id).contains("PRIVATE KEY"));
    }

    #[test]
    fn the_stored_private_half_yields_the_public_half_and_its_fingerprint() {
        let (public, private, fingerprint) =
            access_service::generate_pair("nestbox:unit").expect("a pair");
        let (read_public, read_fingerprint) = key_facts(&private).expect("facts");
        assert_eq!(read_public, public);
        assert_eq!(read_fingerprint, fingerprint);
        assert!(read_fingerprint.starts_with("SHA256:"));
    }

    #[test]
    fn the_ssh_path_decides_whether_a_jump_is_used() {
        let via = ssh_target(
            "via_gateway",
            "wireguard",
            Some("10.77.9.2"),
            None,
            Some("gw.example.net"),
        )
        .expect("target");
        assert_eq!(via.host, "10.77.9.2");
        assert_eq!(via.jump.as_deref(), Some("gw.example.net"));
        assert_eq!(via.user, NODE_ADMIN_USER);

        let direct = ssh_target(
            "direct",
            "wireguard",
            Some("10.77.9.2"),
            None,
            Some("gw.example.net"),
        )
        .expect("target");
        assert_eq!(direct.jump, None, "a direct node takes no jump, whatever the gateway says");

        // A gateway with no published endpoint still leaves the overlay as a way.
        let no_endpoint =
            ssh_target("via_gateway", "wireguard", Some("10.77.9.2"), None, None).expect("target");
        assert_eq!(no_endpoint.jump, None);
        // Nothing reachable at all is no target, not an empty command.
        assert_eq!(ssh_target("direct", "wireguard", None, None, None), None);
    }

    #[test]
    fn a_lan_node_is_reached_at_its_lan_address_not_its_overlay_address() {
        let target = ssh_target(
            "via_gateway",
            "lan",
            Some("10.77.9.2"),
            Some("192.168.10.9"),
            Some("192.168.10.1"),
        )
        .expect("target");
        assert_eq!(target.host, "192.168.10.9");
        assert_eq!(target.jump.as_deref(), Some("192.168.10.1"));
    }

    #[test]
    fn the_gateway_way_is_the_literal_command_the_design_prints() {
        let ways = access_ways(
            "wireguard",
            "via_gateway",
            Some("10.77.9.2"),
            None,
            "berlin",
            Some("gw.example.net"),
        );
        let gateway = ways.iter().find(|way| way.kind == "via_gateway").expect("gateway way");
        assert_eq!(
            gateway.commands[0],
            "ssh -J nestbox-admin@gw.example.net nestbox-admin@10.77.9.2"
        );
        assert!(ways.iter().any(|way| way.kind == "overlay"));
        assert!(!ways.iter().any(|way| way.kind == "lan"));

        let direct = access_ways("wireguard", "direct", Some("10.77.9.2"), None, "hub", None);
        assert!(!direct.iter().any(|way| way.kind == "via_gateway"));
        let lan = access_ways("lan", "via_gateway", None, Some("192.168.10.9"), "berlin", Some("192.168.10.1"));
        assert!(lan.iter().any(|way| way.kind == "lan"));
        assert!(
            !lan.iter().any(|way| way.kind == "overlay"),
            "a LAN node has no overlay route to offer"
        );
    }

    #[test]
    fn the_admin_key_script_writes_only_the_authorized_keys_file() {
        assert!(ADMIN_KEY_SCRIPT.contains("/home/nestbox-admin/.ssh/authorized_keys"));
        assert!(ADMIN_KEY_SCRIPT.contains("chmod 600"));
        assert!(ADMIN_KEY_SCRIPT.contains("NB_ADMIN_PUBKEY"));
        // It is told the public half only; it never names a private key file.
        assert!(!ADMIN_KEY_SCRIPT.contains("PRIVATE KEY"));
    }

    #[test]
    fn the_join_exports_the_admin_key_so_the_detached_apply_can_use_it() {
        // The key step runs inside the detached apply, which sees only the exported environment.
        // Without this line it found no key and exited 0 doing nothing (N1).
        let line = "NB_ADMIN_PUBKEY=$(opt admin_public_key)";
        assert!(SCRIPT.contains(line));
        let exports = SCRIPT
            .split_once("set -a\n")
            .and_then(|(_, rest)| rest.split_once("set +a"))
            .map(|(block, _)| block)
            .expect("the exported block");
        assert!(exports.contains("NB_ADMIN_PUBKEY"), "it must be inside set -a");
        assert!(exports.contains("NB_HUB_IMAGE"), "and the hub image with it");
    }

    #[test]
    fn a_token_from_before_the_lock_field_keeps_the_full_tunnel() {
        // A v1 payload exactly as the previous version wrote it: there is no `k`.
        let payload = r#"{"v":1,"g":null,"a":"wireguard","d":"node_dials","s":"via_gateway","r":"sandbox","p":null,"l":null}"#;
        let token = format!(
            "abc123.{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload)
        );
        let parsed = settings_from_token(&token).expect("a v1 payload");
        assert_eq!(parsed.lock(), "strict", "a script join was a full tunnel before N1");
    }

    #[test]
    fn a_wizard_lock_reaches_the_token_and_an_unknown_one_is_refused() {
        let strict = JoinSettings::from_fields(None, None, None, None, None, None, None, Some("strict"))
            .expect("a known lock");
        assert_eq!(strict.lock(), "strict");
        let local = JoinSettings::from_fields(None, None, None, None, None, None, None, Some("exit_local"))
            .expect("a known lock");
        assert_eq!(local.lock(), "exit_local");
        assert!(
            JoinSettings::from_fields(None, None, None, None, None, None, None, Some("nowhere")).is_err()
        );
    }

    #[test]
    fn a_gateway_never_takes_a_full_tunnel_of_its_own() {
        // Whatever the wizard or a token says, a gateway is the place its nodes leave by (N1).
        let gateway = JoinSettings::from_fields(
            Some(Uuid::from_u128(7)),
            None,
            None,
            None,
            Some("gateway"),
            None,
            None,
            Some("strict"),
        )
        .expect("a gateway token");
        assert_eq!(gateway.lock(), "exit_local");
        assert_eq!(gateway.lock, "exit_local", "the token carries it too");
    }

    #[test]
    fn the_gateway_package_names_one_hub_image() {
        // The compose file itself carries no tag: the reference comes from the control plane,
        // and an operator can pin a version or a digest (N1).
        assert!(GATEWAY_COMPOSE.contains("${HUB_IMAGE:?"));
        assert!(!GATEWAY_COMPOSE.contains(":latest"));
        assert_eq!(
            hub_image_for("10.77.0.1:5000", None),
            "10.77.0.1:5000/nestbox-overlay-hub:latest"
        );
        assert_eq!(
            hub_image_for("10.77.0.1:5000", Some(" ghcr.io/m/nestbox-overlay-hub:v1.2.3 ")),
            "ghcr.io/m/nestbox-overlay-hub:v1.2.3"
        );
    }

    #[test]
    fn the_join_line_reports_the_apply_status_instead_of_zero() {
        let text = apply_wrapper("echo apply");
        assert!(text.contains("mktemp -d"), "a fixed /tmp name is a symlink target");
        assert!(!text.contains("/tmp/nestbox-apply.sh"));
        assert!(text.contains("/var/log/nestbox-join.status"));
        assert!(text.contains("exit \"$status\""), "the apply's status, not the line's");
        assert!(text.contains("tail -n 20 /var/log/nestbox-join.log"));
    }

    #[test]
    fn the_lock_keeps_the_way_back_into_the_machine() {
        // The lock script as written to /usr/local/bin/nestbox-node-lock.
        let (_, rest) = APPLY_SCRIPT
            .split_once("cat > /usr/local/bin/nestbox-node-lock <<'LOCK'")
            .expect("the lock script");
        let (lock, _) = rest.split_once("\nLOCK\n").expect("the heredoc ends");
        assert!(lock.contains("CONNMARK --set-mark"), "the connection is marked");
        assert!(lock.contains("--restore-mark"), "and the mark is put back");
        assert!(
            lock.contains("ip rule add fwmark \"$MARK\" lookup main priority \"$MARK_RULE\""),
            "and one rule reads the table with the WAN route"
        );
        // The kill switch must not kill the answer to a connection that came in from outside.
        assert!(lock.contains("DOCKER-USER -m connmark --mark \"$MARK\" -j RETURN"));
        // `strict` marks before the default route moves into the tunnel; `exit_local` takes it away.
        let strict = lock.split_once("\n  strict)\n").expect("the strict branch").1;
        let full = strict
            .find("AllowedIPs = 0.0.0.0/0")
            .expect("the full tunnel");
        let mark = strict.find("mark_inbound").expect("the mark goes in");
        assert!(mark < full, "the session must survive the moment the route moves");
        let local = lock.split_once("\n  exit_local)\n").expect("the exit_local branch").1;
        assert!(local.contains("unmark_inbound"));
    }

    #[test]
    fn the_gateway_apply_always_sets_exit_local_and_keeps_its_token_private() {
        assert!(GATEWAY_APPLY_SCRIPT.contains("EGRESS_LOCK=exit_local"));
        assert!(!GATEWAY_APPLY_SCRIPT.contains("EGRESS_LOCK=${NB_EGRESS_LOCK:-strict}"));
        assert!(GATEWAY_APPLY_SCRIPT.contains("chmod 600 \"$DIR/secrets/node-token\""));
        assert!(GATEWAY_APPLY_SCRIPT.contains("HUB_IMAGE"));
    }

    /// The move program inside `apply.sh`, byte for byte: what is between its heredoc markers.
    fn move_python() -> String {
        let anchor = "python3 - \"$ATTACH\" \"$DIR\" \"$CONTROL_OVERLAY\" \"$NODE_ID\" <<'PY'\n";
        let (_, rest) = APPLY_SCRIPT.split_once(anchor).expect("the move program is a heredoc");
        let (body, _) = rest.split_once("\nPY\n").expect("the heredoc ends");
        body.to_string()
    }

    /// A local endpoint that answers `200` to anything and keeps the request bodies.
    ///
    /// The move program reports with `urllib`, so a test that runs it needs a server rather than a
    /// stub: this one records what the node said and never decides anything itself.
    fn recording_server() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("a free port");
        let port = listener.local_addr().expect("an address").port();
        let bodies = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = bodies.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let mut raw = Vec::new();
                let mut buffer = [0u8; 4096];
                // Headers first; the body length is what the headers say.
                let header_end = loop {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break None;
                    }
                    raw.extend_from_slice(&buffer[..read]);
                    if let Some(at) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
                        break Some(at + 4);
                    }
                };
                let Some(header_end) = header_end else { continue };
                let head = String::from_utf8_lossy(&raw[..header_end]).to_string();
                let length = head
                    .lines()
                    .find_map(|line| {
                        let (name, value) = line.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().ok())?
                    })
                    .unwrap_or(0);
                let mut body = raw[header_end..].to_vec();
                while body.len() < length {
                    let read = stream.read(&mut buffer).unwrap_or(0);
                    if read == 0 {
                        break;
                    }
                    body.extend_from_slice(&buffer[..read]);
                }
                seen.lock()
                    .expect("the recording lock")
                    .push(String::from_utf8_lossy(&body).to_string());
                let _ = stream.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });
        (port, bodies)
    }

    #[test]
    fn the_move_program_runs_and_reports_applied() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!("nestbox-n1-move-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for inside in ["etc/wireguard", "etc/nestbox", "state", "bin"] {
            std::fs::create_dir_all(root.join(inside)).expect("a directory");
        }
        std::fs::write(root.join("etc/wireguard/nb0.key"), "OLDKEY\n").expect("key");
        std::fs::write(root.join("etc/wireguard/nb0.conf"), "[Interface]\n").expect("conf");
        std::fs::write(root.join("etc/nestbox/hub-ip"), "10.77.1.1\n").expect("hub ip");
        std::fs::write(root.join("etc/nestbox/split-allowed"), "10.77.1.1/32\n").expect("split");
        std::fs::write(root.join("etc/nestbox/egress-lock"), "strict\n").expect("lock");
        std::fs::write(root.join("state/.env"), "HUB_IP=10.77.1.1\n").expect("env");

        // The four commands the move program runs, as scripts that say what happened where a test
        // can read it. `nestbox-node-lock` is the one G11 died on.
        let stub = |name: &str, body: &str| {
            let path = root.join("bin").join(name);
            std::fs::write(&path, body).expect("a stub");
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("mode");
        };
        stub("wg", "#!/bin/sh\ncase \"$1\" in pubkey) cat >/dev/null; echo NEWPUB ;; *) echo NEWKEY ;; esac\n");
        stub("wg-quick", "#!/bin/sh\nexit 0\n");
        stub("ping", "#!/bin/sh\nexit 0\n");
        stub(
            "nestbox-node-lock",
            "#!/bin/sh\nprintf '%s' \"$1\" > \"$(dirname \"$0\")/lock-called\"\n",
        );

        let attachment = serde_json::json!({
            "move": {
                "id": "11111111-1111-1111-1111-111111111111",
                "state": "staged",
                "expired": false,
                "overlay_ip": "10.77.7.9",
                "dial_direction": "node_dials",
                "control_ip": "10.77.0.1",
                "gateway": {
                    "name": "berlin",
                    "public_key": "GWPUB",
                    "overlay_ip": "10.77.7.1",
                    "endpoint": "203.0.113.5:51821"
                }
            },
            "last_move": {},
            "gateway": {}
        });
        let attachment_path = root.join("attachment.json");
        std::fs::write(&attachment_path, attachment.to_string()).expect("attachment");

        let (port, bodies) = recording_server();
        // The stubs first, then the machine's own path so `python3` itself is found.
        let search_path = format!(
            "{}:{}",
            root.join("bin").display(),
            std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".to_string())
        );
        let output = std::process::Command::new("python3")
            .arg("-")
            .arg(&attachment_path)
            .arg(root.join("state"))
            .arg(format!("http://127.0.0.1:{port}"))
            .arg("11111111-1111-1111-1111-111111111111")
            .env("NB_MOVE_STATE_ROOT", &root)
            .env("PATH", search_path)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .and_then(|mut child| {
                use std::io::Write;
                child
                    .stdin
                    .as_mut()
                    .expect("a stdin")
                    .write_all(move_python().as_bytes())?;
                child.wait_with_output()
            })
            .expect("the move program ran");

        let log = format!(
            "stdout: {}\nstderr: {}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.status.success(), "the move program failed\n{log}");
        // The lock was run with one argument, not with a list: that is the G11 fix.
        assert_eq!(
            std::fs::read_to_string(root.join("bin/lock-called")).expect("the lock ran"),
            "strict"
        );
        let conf = std::fs::read_to_string(root.join("etc/wireguard/nb0.conf")).expect("conf");
        assert!(conf.contains("Endpoint = 203.0.113.5:51821"), "{conf}");
        assert!(conf.contains("AllowedIPs = 10.77.7.1/32"), "{conf}");
        let said = bodies.lock().expect("the recording lock").join("\n");
        assert!(said.contains("\"state\": \"applied\""), "no applied report: {said}");
        assert!(said.contains("NEWPUB"), "the new key did not travel: {said}");
        let _ = std::fs::remove_dir_all(&root);
    }
}
