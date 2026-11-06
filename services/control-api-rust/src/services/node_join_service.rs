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

use super::{require, secret_service, ServiceContext};
use crate::config::Config;
use crate::domain::auth::{Permission, Principal};
use crate::domain::node::{DialDirection, NodeAttachment, NodeRole, SshPath};
use crate::domain::node_tunnel::{InstallPlan, DEFAULT_WG_PORT};
use crate::domain::tenancy;
use crate::error::{ApiError, ErrorCode};
use crate::runtime::router::RemoteNode;
use crate::security::{node_token, session};
use crate::store::TenantScope;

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
        Ok(Self {
            gateway_id,
            attach,
            direction,
            ssh_path,
            role,
            listen_port,
            // An address only means something on a LAN-attached node.
            lan_address: if attach == NodeAttachment::Lan { lan_address } else { None },
        })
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
    Some(JoinSettings {
        gateway_id: payload.g,
        attach,
        direction: DialDirection::parse(&payload.d)?,
        ssh_path: SshPath::parse(&payload.s)?,
        role: NodeRole::parse(&payload.r)?,
        listen_port: payload.p.filter(|port| *port > 0),
        lan_address: if attach == NodeAttachment::Lan { payload.l } else { None },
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
    /// The UDP port the node listens on when the gateway dials it.
    pub listen_port: Option<u16>,
    /// `/etc/wireguard/nb0.conf` with a placeholder for the key the node made itself.
    /// Absent for a LAN-attached node.
    pub wireguard_config: Option<String>,
}

/// Whether joining is set up on this installation: a hub directory and an endpoint.
pub fn enabled(config: &Config) -> bool {
    !config.overlay.dir.as_os_str().is_empty() && !config.overlay.endpoint.is_empty()
}

/// The next free host address in a site's /24. `.1` is never handed out; the hub is `10.77.0.1`
/// in a different /24, and a node's own `.1` would only confuse a reader.
pub fn next_free_host(prefix: &str, used: &[String]) -> Option<String> {
    (2..=254u32)
        .map(|n| format!("{prefix}.{n}"))
        .find(|candidate| !used.iter().any(|u| u == candidate))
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
    let (prepare, apply, compose) = package_for(role);
    let compose = if role == crate::domain::node::NodeRole::Gateway { compose } else { compose_text() };
    Ok(SCRIPT
        .replace("__CONTROL_URL__", &base)
        .replace("__TOKEN__", token)
        .replace("__COMPOSE__", &compose)
        .replace("__PREPARE__", without_shebang(prepare))
        .replace("__APPLY__", without_shebang(apply)))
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
    let row: Option<(Uuid, String, String, String, Option<String>, i32, Option<String>, Option<Uuid>)> =
        sqlx::query_as(
            "SELECT id, name, overlay_cidr, overlay_ip, wg_public_key, wg_listen_port,
                    public_endpoint, node_id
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
        |(id, name, overlay_cidr, overlay_ip, wg_public_key, wg_listen_port, public_endpoint, node_id)| {
            AttachedGateway { id, name, overlay_cidr, overlay_ip, wg_public_key, wg_listen_port, public_endpoint, node_id }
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
    let settings = effective_settings(settings_from_token(token), endpoint.is_some());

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
        let used: Vec<String> = sqlx::query_scalar(
            "SELECT overlay_ip FROM nodes WHERE overlay_ip IS NOT NULL AND overlay_ip LIKE $1",
        )
        .bind(format!("{prefix}.%"))
        .fetch_all(&mut *tx)
        .await
        .map_err(db)?;
        let address = next_free_host(&prefix, &used)
            .ok_or_else(|| ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, "This gateway's network is full."))?;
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
        let used: Vec<String> = sqlx::query_scalar("SELECT overlay_ip FROM nodes WHERE overlay_ip LIKE $1")
            .bind(format!("{prefix}.%"))
            .fetch_all(&mut *tx)
            .await
            .map_err(db)?;
        let address = next_free_host(&prefix, &used)
            .ok_or_else(|| ApiError::unavailable(ErrorCode::NODE_RUNTIME_UNAVAILABLE, "This site's network is full."))?;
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
    let lan_address = if settings.attach == NodeAttachment::Lan {
        let detected = parse_lan_address(settings.lan_address.as_deref().or(lan_address))?;
        Some(detected.ok_or_else(|| {
            ApiError::validation("A LAN-attached node needs its LAN address; the join request named none.")
        })?)
    } else {
        None
    };
    let gateway_lan_ip = if settings.attach == NodeAttachment::Lan {
        gateway_lan_address(&mut tx, gateway.as_ref()).await?
    } else {
        None
    };
    if settings.attach == NodeAttachment::Lan && gateway_lan_ip.is_none() {
        return Err(ApiError::unavailable(
            ErrorCode::GATEWAY_NOT_READY,
            "The gateway has no LAN address yet. Give it a public address, then join the node again.",
        ));
    }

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
    let runner_url = if settings.role == NodeRole::Gateway {
        String::new()
    } else {
        format!("http://{overlay_ip}:9000")
    };
    let runner_ref = if settings.role == NodeRole::Gateway {
        None
    } else {
        Some(format!("db://node-{node_name}"))
    };
    let node_id: Uuid = sqlx::query_scalar(
        "INSERT INTO nodes (name, display_name, kind, status, is_local, runner_url, environment_id, site_id,
                            overlay_ip, wg_public_key, runner_token_ref, node_token_ref, joined_at, zone, region, description,
                            role, attach, dial_direction, ssh_path, network_gateway_id, lan_address)
         VALUES ($1, $1, 'vm', 'unknown', false, $2, $3, $4, $5, $6, $7, $8, now(), $9, 'overlay', $10,
                 $11, $12, $13, $14, $15, $16::inet)
         RETURNING id",
    )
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
    .fetch_one(&mut *tx)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE node_join_tokens SET node_id = $2 WHERE id = $1").bind(token_id).bind(node_id).execute(&mut *tx).await.map_err(db)?;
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

    // The vault holds the token the control plane presents to this node's runner. If this
    // fails the node row exists without a way in; the join is reported as failed and the row
    // stays visible as offline for an administrator to remove, rather than being half hidden.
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
        listen_port,
        wireguard_config,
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
        sqlx::query("DELETE FROM stored_secrets WHERE name = $1")
            .bind(format!("node-{name}"))
            .execute(scope.connection())
            .await
            .map_err(db)?;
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
        }
    }

    #[test]
    fn a_token_carries_the_four_fields_and_the_role() {
        let token = token_with_settings("abc123", &settings());
        assert!(token.starts_with("abc123."));
        assert_eq!(settings_from_token(&token), Some(settings()));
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
        assert!(JoinSettings::from_fields(None, Some("lan"), Some("node_dials"), Some("direct"), Some("model"), None, Some("192.168.10.9")).is_ok());
        assert!(JoinSettings::from_fields(None, Some("bridged"), None, None, None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, Some("sideways"), None, None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, Some("elsewhere"), None, None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, None, Some("gpu"), None, None).is_err());
        assert!(JoinSettings::from_fields(None, None, None, None, None, Some(0), None).is_err());
        // A gateway node without the gateway it runs is refused before a token is made.
        assert!(JoinSettings::from_fields(None, None, None, None, Some("gateway"), None, None).is_err());
        // A LAN address on a WireGuard node means nothing and is dropped, not stored.
        let wireguard = JoinSettings::from_fields(None, None, None, None, None, None, Some("192.168.10.9")).expect("settings");
        assert_eq!(wireguard.lan_address, None);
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
}
