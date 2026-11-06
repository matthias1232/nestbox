//! Network gateways: the row, its lifecycle and the node-token side (ADR 0072).
//!
//! Three questions live here, and they are deliberately apart:
//!
//! * **Who may manage a gateway** — create, edit, delete: an operator with
//!   `NetworkGatewayWrite`, inside a tenant scope, exactly like every other object.
//! * **What the gateway machine is told** — `GET /gateway/peers`, authenticated by the
//!   gateway's own node token and scoped to the gateway that token runs.
//! * **What the gateway machine reports** — `POST /gateway/status`, a raw
//!   `wg show <if> dump` that the refresh loop applies to the nodes behind it.
//!
//! The hub row is the control plane itself: it has no node, no `/24` of its own beyond
//! `10.77.0.0/24`, and it cannot be deleted. A gateway that has not been joined yet also has
//! no node, so `name = 'hub'` — not `node_id IS NULL` — is what tells the two apart, here and
//! in every index and check in the schema.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use chrono::{DateTime, Duration, Utc};
use curve25519_dalek::montgomery::MontgomeryPoint;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{access_service, node_join_service, require, ServiceContext};
use crate::config::Config;
use crate::domain::auth::{CredentialSource, Permission, Principal, Role};
use crate::domain::job::{Job, JobKind, NodeMoveState, TargetState};
use crate::domain::network_gateway::{
    self, ClientPeer, NetworkGateway, NetworkGatewayStatus, NewNetworkGateway, PortMap,
    PORT_MAP_FIRST, PORT_MAP_LAST,
};
use crate::domain::node_tunnel::{parse_wg_dump, state_of, WgPeer};
use crate::domain::telemetry::LiveEvent;
use crate::error::{ApiError, ErrorCode, StoreError};
use crate::security::node_token;
use crate::store::TenantScope;
use crate::store::postgres::jobs as job_store;
use crate::store::postgres::network_gateways as store;
use crate::store::postgres::sandboxes as sandbox_store;

/// How long a gateway's last status push counts as online, and how long as degraded.
const ONLINE_SECONDS: i64 = 60;
const DEGRADED_SECONDS: i64 = 600;

/// The largest `wg show dump` a gateway may push: a /24 has at most 254 peers.
const STATUS_LIMIT_BYTES: usize = 256 * 1024;

/// How long the control plane waits for the node to pick a staged move up.
///
/// The node's sync timer runs every five minutes, so a move that starts while the machine is
/// asleep must still have a chance to happen. Twenty minutes covers three ticks.
const MOVE_STAGING_SECONDS: i64 = 20 * 60;

/// How long the new tunnel has to produce a handshake once the node has made its key.
const MOVE_HANDSHAKE_SECONDS: i64 = 120;

/// How often the move job looks at the target gateway's latest handshake.
const MOVE_POLL: std::time::Duration = std::time::Duration::from_secs(3);

/// What an operator asks for when creating a gateway.
///
/// The `/24` and the gateway's `.1` are not part of the request: the service allocates both,
/// so two gateways cannot pick the same network.
#[derive(Debug, Clone)]
pub struct NewGateway {
    pub name: String,
    pub site_id: Option<Uuid>,
    pub wg_listen_port: i32,
    pub public_endpoint: Option<String>,
    pub lan_cidrs: Vec<String>,
}

/// Every network gateway of the caller's data center, hub first, with the numbers a row shows.
pub async fn list(ctx: &ServiceContext, principal: &Principal) -> Result<Vec<Value>, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateways = store::list(&mut scope).await.map_err(ApiError::from)?;
    let mut views = Vec::with_capacity(gateways.len());
    for gateway in &gateways {
        views.push(view(&mut scope, gateway).await?);
    }
    scope.commit().await.map_err(ApiError::from)?;
    Ok(views)
}

/// One network gateway, or a 404 naming the id. Another tenant's gateway is such a miss.
pub async fn get(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
) -> Result<Value, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, id)
        .await
        .map_err(|error| not_found(error, id))?;
    let answer = view(&mut scope, &gateway).await?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(answer)
}

/// Create a gateway: one `/24` from the site sequence, the gateway's `.1`, and a one-time join
/// token for the machine that will run it.
///
/// The token is issued after the row is committed, because it names the row; if it cannot be
/// issued the row is removed again, so a create that answered an error leaves nothing behind.
pub async fn create(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    request: NewGateway,
) -> Result<Value, ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    validate_new(&request)?;
    let site_id = request
        .site_id
        .ok_or_else(|| ApiError::validation("A gateway stands at a site; name one."))?;

    // The address is allocated and the row written in one transaction, so the sequence number
    // and the row cannot disagree about which network was taken.
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    if !crate::store::postgres::node_gateway::site_in_environment(&mut scope, site_id)
        .await
        .map_err(ApiError::from)?
    {
        return Err(ApiError::not_found(ErrorCode::SITE_NOT_FOUND, "site"));
    }
    let number = store::next_overlay_number(&mut scope)
        .await
        .map_err(ApiError::from)?;
    let (overlay_cidr, overlay_ip) = network_from_number(number)?;
    let domain_request = NewNetworkGateway {
        name: request.name.clone(),
        site_id: Some(site_id),
        overlay_cidr,
        overlay_ip,
        wg_public_key: None,
        wg_listen_port: request.wg_listen_port,
        public_endpoint: request.public_endpoint.clone(),
        lan_cidrs: request.lan_cidrs.clone(),
    };
    let gateway = store::create(&mut scope, &domain_request, None)
        .await
        .map_err(ApiError::from)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.create",
            subject_type: Some("network_gateway"),
            subject_id: Some(gateway.id),
            detail: &json!({
                "name": gateway.name,
                "overlay_cidr": gateway.overlay_cidr,
                "endpoint": gateway.public_endpoint,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    let mut answer = view(&mut scope, &gateway).await?;
    scope.commit().await.map_err(ApiError::from)?;

    // The gateway's own machine joins like every other machine, with the role that says it
    // runs no sandboxes. Its token is bound to the gateway it will run, so the join takes the
    // gateway's `.1` and claims the row.
    let settings = node_join_service::JoinSettings {
        gateway_id: Some(gateway.id),
        attach: crate::domain::node::NodeAttachment::Wireguard,
        direction: crate::domain::node::DialDirection::NodeDials,
        // The gateway itself is the jump host; there is nothing to jump through.
        ssh_path: crate::domain::node::SshPath::Direct,
        role: crate::domain::node::NodeRole::Gateway,
        listen_port: None,
        lan_address: None,
        // A gateway is the place its nodes leave by; a full tunnel on it would carry every one
        // of them through the control plane (N1).
        lock: "exit_local".to_string(),
    };
    let token = match node_join_service::create_token_with(
        ctx,
        config,
        principal,
        &gateway.name,
        site_id,
        &settings,
    )
    .await
    {
        Ok(token) => token,
        Err(error) => {
            // Nothing half exists: a gateway without a way to join it is a row an operator
            // would have to delete by hand.
            if let Ok(mut cleanup) = TenantScope::begin_for(&ctx.pool, principal).await {
                let _ = store::delete(&mut cleanup, gateway.id).await;
                let _ = cleanup.commit().await;
            }
            return Err(error);
        }
    };
    insert_join_fields(&mut answer, &token);
    Ok(answer)
}

/// Edit the fields an operator owns: the public endpoint, the UDP port and the LAN list.
///
/// The `/24` is never edited. A gateway's network is where its nodes already stand; changing
/// it would silently move every one of them.
pub async fn update(
    ctx: &ServiceContext,
    principal: &Principal,
    id: Uuid,
    public_endpoint: Option<String>,
    wg_listen_port: i32,
    lan_cidrs: Vec<String>,
) -> Result<Value, ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    if !(1..=65535).contains(&wg_listen_port) {
        return Err(ApiError::validation("wg_listen_port must be between 1 and 65535."));
    }
    let public_endpoint = public_endpoint.as_deref().map(str::trim).filter(|value| !value.is_empty());
    if let Some(endpoint) = public_endpoint {
        network_gateway::validate_endpoint(endpoint)
            .map_err(|error| ApiError::validation(error))?;
    }
    for cidr in &lan_cidrs {
        network_gateway::validate_ipv4_cidr(cidr)
            .map_err(|error| ApiError::validation(format!("{error} ('{cidr}')")))?;
    }
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::update_endpoint(&mut scope, id, public_endpoint, wg_listen_port, &lan_cidrs)
        .await
        .map_err(|error| not_found(error, id))?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.update",
            subject_type: Some("network_gateway"),
            subject_id: Some(gateway.id),
            detail: &json!({
                "endpoint": gateway.public_endpoint,
                "wg_listen_port": gateway.wg_listen_port,
                "lan_cidrs": gateway.lan_cidrs,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    let answer = view(&mut scope, &gateway).await?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(answer)
}

/// Delete a gateway. Refused while nodes still hang on it — attached nodes, or the gateway's
/// own node, which would be left running a row that no longer exists.
pub async fn delete(ctx: &ServiceContext, principal: &Principal, id: Uuid) -> Result<(), ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, id)
        .await
        .map_err(|error| not_found(error, id))?;
    if gateway.name == "hub" {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "The hub is the control plane itself and cannot be removed.",
        ));
    }
    let attached = store::node_count(&mut scope, id)
        .await
        .map_err(ApiError::from)?;
    if attached > 0 {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            format!(
                "{} node{} still {} this gateway. Move {} to another gateway first.",
                attached,
                if attached == 1 { "" } else { "s" },
                if attached == 1 { "belongs to" } else { "belong to" },
                if attached == 1 { "it" } else { "them" },
            ),
        ));
    }
    if let Some(node_id) = gateway.node_id {
        let name = store::node_name(&mut scope, node_id)
            .await
            .map_err(ApiError::from)?
            .unwrap_or_else(|| node_id.to_string());
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            format!(
                "This gateway runs on node '{name}'. Remove that node first; the gateway row only goes once nothing is left on the machine."
            ),
        ));
    }
    store::delete(&mut scope, id)
        .await
        .map_err(|error| not_found(error, id))?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.delete",
            subject_type: Some("network_gateway"),
            subject_id: Some(id),
            detail: &json!({ "name": gateway.name }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(())
}

/// The durable state of one node move, kept in the job's payload.
///
/// The private half of the new tunnel key never appears here: the node makes it and only the
/// public half travels back. The record is what lets a restarted control plane, the node's
/// sync timer and the operator's job view agree about where the move stands.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct MoveRecord {
    node_id: Uuid,
    node_name: String,
    from_gateway_id: Option<Uuid>,
    from_gateway_name: String,
    from_overlay_ip: String,
    from_public_key: String,
    to_gateway_id: Option<Uuid>,
    to_gateway_name: String,
    to_overlay_ip: String,
    #[serde(default)]
    to_public_key: Option<String>,
    dial_direction: String,
    #[serde(default)]
    node_public_endpoint: Option<String>,
    #[serde(default)]
    node_listen_port: Option<i32>,
    state: NodeMoveState,
    started_at: DateTime<Utc>,
    deadline: DateTime<Utc>,
    #[serde(default)]
    last_error: Option<String>,
}

/// The node columns a move reads before it stages anything.
struct MoveNode {
    id: Uuid,
    name: String,
    display_name: String,
    site_id: Option<Uuid>,
    role: String,
    attach: String,
    dial_direction: String,
    overlay_ip: Option<String>,
    wg_public_key: Option<String>,
    public_endpoint: Option<String>,
    wg_listen_port: Option<i32>,
    network_gateway_id: Option<Uuid>,
    is_local: bool,
}

/// What a node's sync timer reports about a staged move.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachmentReport {
    /// The job whose move this report is about.
    pub move_id: Uuid,
    /// `key` (the node made one), `applied` (the tunnel answers) or `failed`.
    pub state: String,
    /// The public half of the key the node just made; required for `key` and `applied`.
    #[serde(default)]
    pub public_key: Option<String>,
    /// Why the node could not apply it; shown in the job log.
    #[serde(default)]
    pub reason: Option<String>,
}

/// What the control plane decided to do with one move on this tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MoveStep {
    Wait,
    Commit,
    Rollback,
}

/// Move a joined node to another gateway, or back to the hub (`target` is `None`).
///
/// Staging writes nothing on the node: it records where the node is going, allocates the new
/// address in the target's `/24` and leaves a job whose payload the node's sync timer reads.
/// The old gateway keeps its peer until the new one reports the handshake, so a move that
/// fails never takes the node off the network it had.
pub async fn start_move(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_id: Uuid,
    target: Option<Uuid>,
) -> Result<Value, ApiError> {
    require(principal, Permission::NodeManage)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    // One move at a time per node: the row lock makes two operators who click at the same
    // moment take turns instead of staging two moves the node would apply one after the other.
    sqlx::query_scalar::<_, Uuid>(
        "SELECT id FROM nodes WHERE environment_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(scope.environment_id())
    .bind(node_id)
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    let node = load_move_node(&mut scope, node_id).await?;
    if node.is_local {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "The control plane's own machine is not a node that is attached to a gateway.",
        ));
    }
    if node.role == "gateway" {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "A gateway's own machine cannot move: its network belongs to the gateway. Move its nodes instead.",
        ));
    }
    if node.attach != "wireguard" {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node is attached to its LAN, not by a tunnel, so there is no tunnel to move. Join it to the new gateway instead.",
        ));
    }
    if node.network_gateway_id == target {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node already belongs to that gateway.",
        ));
    }
    let Some(from_overlay_ip) = node.overlay_ip.clone() else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node has no overlay address yet, so there is nothing to move.",
        ));
    };
    let Some(from_public_key) = node.wg_public_key.clone() else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node has not reported a WireGuard key yet, so its tunnel cannot be moved.",
        ));
    };
    if live_move_for_node(&mut scope, node_id).await?.is_some() {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "A move of this node is already running. Wait for it to finish or roll back.",
        ));
    }

    let target_gateway = match target {
        Some(id) => store::get(&mut scope, id)
            .await
            .map_err(|error| not_found(error, id))?,
        None => store::hub(&mut scope).await.map_err(|error| match error {
            StoreError::NotFound => ApiError::conflict(
                ErrorCode::CONFLICT,
                "This installation has no hub row yet, so a node cannot move back to it.",
            ),
            other => ApiError::from(other),
        })?,
    };
    let is_hub = target_gateway.name == "hub";
    let target_id = (!is_hub).then_some(target_gateway.id);
    let Some(_target_key) = gateway_public_key(config, &target_gateway) else {        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "The target gateway has not reported its WireGuard key yet. Wait for its first status push.",
        ));
    };
    let target_endpoint = client_endpoint(config, &target_gateway);
    if node.dial_direction == "node_dials" && target_endpoint.is_none() {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "The target gateway has no public endpoint for a node to dial. Set one, or join the node with the gateway dialling it.",
        ));
    }
    if node.dial_direction == "gateway_dials"
        && (node.public_endpoint.is_none() || node.wg_listen_port.is_none())
    {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node is dialled by its gateway but has no public endpoint or UDP port, so another gateway could not dial it.",
        ));
    }
    let to_overlay_ip = match target_id {
        Some(_) => next_address_in(&mut scope, &target_gateway.overlay_cidr).await?,
        None => next_hub_address(&mut scope, node.site_id).await?,
    };

    let now = Utc::now();
    let record = MoveRecord {
        node_id: node.id,
        node_name: node.name.clone(),
        from_gateway_id: node.network_gateway_id,
        from_gateway_name: from_name(&mut scope, node.network_gateway_id).await?,
        from_overlay_ip,
        from_public_key,
        to_gateway_id: target_id,
        to_gateway_name: target_gateway.name.clone(),
        to_overlay_ip: to_overlay_ip.clone(),
        to_public_key: None,
        dial_direction: node.dial_direction.clone(),
        node_public_endpoint: node.public_endpoint.clone(),
        node_listen_port: node.wg_listen_port,
        state: NodeMoveState::Staged,
        started_at: now,
        deadline: now + Duration::seconds(MOVE_STAGING_SECONDS),
        last_error: None,
    };
    let payload = serde_json::to_value(&record)
        .map_err(|error| ApiError::internal(format!("a node move cannot be stored: {error}")))?;
    let job = job_store::create(
        &mut scope,
        JobKind::NodeGatewayMove,
        &[node.id],
        &payload,
        None,
        Some(principal.user_id),
    )
    .await
    .map_err(ApiError::from)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "node.gateway_move_started",
            subject_type: Some("node"),
            subject_id: Some(node.id),
            detail: &json!({
                "job_id": job.id,
                "from": record.from_gateway_name,
                "to": record.to_gateway_name,
                "to_overlay_ip": record.to_overlay_ip,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    let environment_id = scope.environment_id();
    scope.commit().await.map_err(ApiError::from)?;

    let task_ctx = ctx.clone();
    let task_config = config.clone();
    let job_id = job.id;
    tokio::spawn(async move {
        run_move(task_ctx, task_config, environment_id, job_id, node.id).await;
    });
    Ok(json!({
        "job_id": job.id,
        "node_id": node.id,
        "node_name": node.name,
        "from_gateway": record.from_gateway_name,
        "to_gateway": record.to_gateway_name,
        "to_overlay_ip": to_overlay_ip,
        "state": NodeMoveState::Staged.as_str(),
        "deadline": record.deadline,
    }))
}

/// What a node's sync timer needs: its current gateway and, if one is staged, the move.
///
/// A node proves itself with its token; the answer is scoped to that node and names no
/// machine but itself. It is the only place the new gateway's key and the new address travel,
/// because the node makes the private half of the key itself.
pub async fn attachment_for_node(
    ctx: &ServiceContext,
    config: &Config,
    node_id: Uuid,
    presented: &str,
) -> Result<Value, ApiError> {
    let environment_id = authenticate_node(ctx, node_id, presented).await?;
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    let node = load_move_node(&mut scope, node_id).await?;
    let current = match node.network_gateway_id {
        Some(id) => store::get(&mut scope, id)
            .await
            .map_err(|error| not_found(error, id))?,
        None => store::hub(&mut scope).await.map_err(|error| match error {
            StoreError::NotFound => ApiError::conflict(
                ErrorCode::CONFLICT,
                "This installation has no hub row yet.",
            ),
            other => ApiError::from(other),
        })?,
    };
    let live = live_move_for_node(&mut scope, node_id).await?;
    let latest = latest_move_for_node(&mut scope, node_id).await?;
    let move_block = match &live {
        Some((job, record)) => match target_gateway(&mut scope, record.to_gateway_id).await {
            Ok(target) => Some(json!({
                "id": job.id,
                "state": record.state.as_str(),
                "expired": Utc::now() > record.deadline,
                "deadline": record.deadline,
                "overlay_ip": record.to_overlay_ip,
                "dial_direction": record.dial_direction,
                "listen_port": record.node_listen_port,
                "gateway": gateway_block(config, &target),
            })),
            // A target that has been deleted while the move was staged is a move that cannot
            // happen; the node is told so and restores what it had.
            Err(_) => Some(json!({
                "id": job.id,
                "state": "failed",
                "expired": true,
                "reason": "the target gateway no longer exists",
            })),
        },
        None => None,
    };
    let last_block = latest.as_ref().map(|(job, record)| {
        json!({ "id": job.id, "state": record.state.as_str() })
    });
    let answer = json!({
        "node_id": node.id,
        "node_name": node.name,
        "display_name": node.display_name,
        "role": node.role,
        "attach": node.attach,
        "dial_direction": node.dial_direction,
        "overlay_ip": node.overlay_ip,
        "gateway": gateway_block(config, &current),
        "control_ip": config.overlay.hub_ip,
        "move": move_block,
        "last_move": last_block,
    });
    scope.commit().await.map_err(ApiError::from)?;
    Ok(answer)
}

/// Take what a node's sync timer did with a staged move.
///
/// `key` comes before the tunnel goes up, so the target gateway can add the peer; `applied`
/// follows a successful handshake, and `failed` brings the move to its rollback. The call is
/// idempotent: a retried sync reports the same state again without changing anything.
pub async fn report_attachment(
    ctx: &ServiceContext,
    config: &Config,
    node_id: Uuid,
    presented: &str,
    report: AttachmentReport,
) -> Result<Value, ApiError> {
    let environment_id = authenticate_node(ctx, node_id, presented).await?;
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    let job = job_store::get(&mut scope, report.move_id)
        .await
        .map_err(|error| match error {
            StoreError::NotFound => ApiError::not_found(
                ErrorCode::JOB_NOT_FOUND,
                "No such move for this node.",
            ),
            other => ApiError::from(other),
        })?;
    let current: MoveRecord = serde_json::from_value(job.payload.clone())
        .map_err(|error| ApiError::internal(format!("a node move job is unreadable: {error}")))?;
    if current.node_id != node_id {
        return Err(ApiError::not_found(
            ErrorCode::JOB_NOT_FOUND,
            "No such move for this node.",
        ));
    }
    let mut record = current;
    let mut apply_to_hub = false;
    let mut node_failed: Option<String> = None;
    match report.state.as_str() {
        "key" | "applied" => {
            let key = report
                .public_key
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .ok_or_else(|| ApiError::validation("A move report carries the new public key."))?;
            if !node_join_service::valid_wg_key(key) {
                return Err(ApiError::validation("That is not a WireGuard public key."));
            }
            if record.state.is_terminal() {
                return Err(ApiError::conflict(
                    ErrorCode::CONFLICT,
                    "This move has already been settled.",
                ));
            }
            // The first key report starts the two-minute clock: until then the node has not
            // touched its tunnel, and a machine that is asleep must not burn the deadline.
            if record.to_public_key.is_none() {
                record.deadline = Utc::now() + Duration::seconds(MOVE_HANDSHAKE_SECONDS);
            }
            record.to_public_key = Some(key.to_string());
            if report.state == "applied" {
                record.state = NodeMoveState::Applied;
            }
            apply_to_hub = record.to_gateway_id.is_none();
        }
        "failed" => {
            if record.state == NodeMoveState::Committed {
                return Err(ApiError::conflict(
                    ErrorCode::CONFLICT,
                    "This move has already committed.",
                ));
            }
            record.state = NodeMoveState::Failed;
            record.last_error = report
                .reason
                .as_deref()
                .map(|value| crate::security::redaction::redact(value))
                .map(|value| value.chars().take(400).collect());
            node_failed = Some(
                record
                    .last_error
                    .clone()
                    .unwrap_or_else(|| "the node could not apply the move".to_string()),
            );
        }
        other => {
            return Err(ApiError::validation(format!(
                "A move report is 'key', 'applied' or 'failed', not '{other}'."
            )));
        }
    }
    save_move(&mut scope, job.id, &record).await?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: None,
            actor_label: &record.node_name,
            kind: "node.gateway_move_reported",
            subject_type: Some("node"),
            subject_id: Some(node_id),
            detail: &json!({ "job_id": job.id, "state": report.state }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    if apply_to_hub {
        refresh_hub_clients(ctx, config).await;
    }
    // A node that says it failed settles the move itself: the detached job may be gone after a
    // restart, and an operator should not see a failed move still running.
    if let Some(reason) = node_failed {
        rollback_move(ctx, config, environment_id, job.id, node_id, &reason).await;
    }
    Ok(json!({
        "move_id": job.id,
        "state": record.state.as_str(),
        "deadline": record.deadline,
    }))
}

/// The detached move job: wait for the target gateway to see the handshake, then commit.
///
/// Nothing here changes the node row before the handshake, which is exactly why a move that
/// does not answer leaves the old peer in place. A failure or a deadline settles the job and
/// tells the node, through `last_move`, to restore the configuration it had.
async fn run_move(
    ctx: ServiceContext,
    config: Config,
    environment_id: Uuid,
    job_id: Uuid,
    node_id: Uuid,
) {
    if let Err(error) = begin_move(&ctx, environment_id, job_id, node_id).await {
        tracing::warn!(job = %job_id, code = error.code.0, "a node move could not be started");
        return;
    }
    loop {
        let Some((record, state)) = load_move_any(&ctx, environment_id, job_id).await else {
            return;
        };
        if !state.is_terminal() {
            let target_missing = match record.to_gateway_id {
                Some(id) => target_gateway_missing(&ctx, environment_id, id).await,
                None => false,
            };
            let handshake = !target_missing && handshake_seen(&config, &record);
            let expired = Utc::now() > record.deadline;
            // A target that is gone is undone at once. Otherwise the node's own report decides:
            // `applied` commits, and a staged move that runs out of time is undone. The handshake
            // above is written to the log and never the condition, because the control plane
            // cannot see one at all when it cannot read the target gateway's dump (N1).
            let step = if target_missing { MoveStep::Rollback } else { move_step(record.state, expired) };
            match step {
                MoveStep::Commit => {
                    tracing::info!(
                        job = %job_id,
                        handshake,
                        "the node reports the move applied; committing"
                    );
                    commit_move(&ctx, &config, environment_id, job_id, node_id).await;
                    return;
                }
                MoveStep::Rollback => {
                    let reason = rollback_reason(target_missing, record.state, expired);
                    rollback_move(&ctx, &config, environment_id, job_id, node_id, reason).await;
                    return;
                }
                MoveStep::Wait => {}
            }
        } else if matches!(record.state, NodeMoveState::Failed | NodeMoveState::RolledBack) {
            rollback_move(
                &ctx,
                &config,
                environment_id,
                job_id,
                node_id,
                record.last_error.as_deref().unwrap_or("the move was undone"),
            )
            .await;
            return;
        } else {
            return;
        }
        tokio::time::sleep(MOVE_POLL).await;
    }
}

/// Which step a move is at, as a pure function so the order is testable without a database.
///
/// The node's own report decides: `applied` is its account of a tunnel that came up and of a new
/// gateway that answered its ping, and it is the only thing that commits. A handshake is the
/// control plane's guess — it is not visible at all when the control plane cannot read the
/// target's dump — so it is recorded, not relied on (G11; N1).
fn move_step(state: NodeMoveState, expired: bool) -> MoveStep {
    match state {
        NodeMoveState::Committed | NodeMoveState::RolledBack => MoveStep::Wait,
        NodeMoveState::Failed => MoveStep::Rollback,
        NodeMoveState::Applied => MoveStep::Commit,
        NodeMoveState::Staged if expired => MoveStep::Rollback,
        NodeMoveState::Staged => MoveStep::Wait,
    }
}

/// The sentence a rollback is logged with, naming the fact that stopped the move.
fn rollback_reason(target_missing: bool, state: NodeMoveState, expired: bool) -> &'static str {
    if target_missing {
        return "the target gateway no longer exists";
    }
    if state == NodeMoveState::Failed {
        return "the node could not apply the move";
    }
    if state == NodeMoveState::Staged && expired {
        return "the node did not pick the move up before the staging deadline";
    }
    "the move was undone"
}

/// Where the node belongs while a move stands: the target only once it is committed.
fn node_gateway_after(state: NodeMoveState, from: Option<Uuid>, to: Option<Uuid>) -> Option<Uuid> {
    if state == NodeMoveState::Committed {
        to
    } else {
        from
    }
}

/// The peer a target gateway adds for a node that is still moving to it.
///
/// It is not a node of that gateway yet, so it cannot come from `nodes_of`; the job payload is
/// the second source, and only for a live move whose key has arrived. Once the move is settled
/// the node row is the one source again, which is what removes the duplicate.
fn staging_peer(record: &MoveRecord) -> Option<(String, String, String, Option<String>)> {
    if !record.state.is_live() {
        return None;
    }
    let key = record.to_public_key.as_ref()?;
    let endpoint = if record.dial_direction == "gateway_dials" {
        match (record.node_public_endpoint.as_ref(), record.node_listen_port) {
            (Some(host), Some(port)) => Some(format!("{host}:{port}")),
            _ => None,
        }
    } else {
        None
    };
    Some((
        // Same rule as `peer_rows`: a name the schema validated, never free text.
        record.node_name.clone(),
        key.clone(),
        record.to_overlay_ip.clone(),
        endpoint,
    ))
}

/// Whether the target's latest dump names the new key with a handshake after the move started.
fn handshake_seen(config: &Config, record: &MoveRecord) -> bool {
    let Some(key) = record.to_public_key.as_deref() else {
        return false;
    };
    let Some(path) = target_dump_path(config, record) else {
        return false;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return false;
    };
    handshake_since(&text, key, record.started_at.timestamp() - 5)
}

/// Whether one dump carries a handshake for `key` no older than `since` (unix seconds).
fn handshake_since(dump: &str, key: &str, since: i64) -> bool {
    parse_wg_dump(dump)
        .iter()
        .any(|peer: &WgPeer| {
            peer.public_key == key && peer.latest_handshake > 0 && peer.latest_handshake >= since
        })
}

/// The file a target writes its `wg show` dump to: the hub's own, or one gateway's pushed copy.
fn target_dump_path(config: &Config, record: &MoveRecord) -> Option<PathBuf> {
    if config.overlay.dir.as_os_str().is_empty() {
        return None;
    }
    match record.to_gateway_id {
        Some(id) => Some(config.overlay.dir.join("gateways").join(format!("{id}.tsv"))),
        None => Some(config.overlay.dir.join("status.tsv")),
    }
}

/// The JSON one gateway is described with inside an attachment answer.
fn gateway_block(config: &Config, gateway: &NetworkGateway) -> Value {
    json!({
        "id": (gateway.name != "hub").then_some(gateway.id),
        "name": gateway.name,
        "overlay_ip": gateway.overlay_ip,
        "public_key": gateway_public_key(config, gateway),
        "endpoint": client_endpoint(config, gateway),
    })
}

/// Load one node's move-relevant columns inside a tenant scope.
async fn load_move_node(scope: &mut TenantScope<'_>, node_id: Uuid) -> Result<MoveNode, ApiError> {
    let row: Option<(
        Uuid,
        String,
        String,
        Option<Uuid>,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<Uuid>,
        bool,
    )> = sqlx::query_as(
        "SELECT id, name, display_name, site_id, role, attach, dial_direction, overlay_ip,
                wg_public_key, public_endpoint, wg_listen_port, network_gateway_id, is_local
           FROM nodes
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(node_id)
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    let Some((
        id,
        name,
        display_name,
        site_id,
        role,
        attach,
        dial_direction,
        overlay_ip,
        wg_public_key,
        public_endpoint,
        wg_listen_port,
        network_gateway_id,
        is_local,
    )) = row
    else {
        return Err(ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "No such node."));
    };
    Ok(MoveNode {
        id,
        name,
        display_name,
        site_id,
        role,
        attach,
        dial_direction,
        overlay_ip,
        wg_public_key,
        public_endpoint,
        wg_listen_port,
        network_gateway_id,
        is_local,
    })
}

/// The name of a gateway by id inside a scope, for the sentence a job shows.
async fn from_name(scope: &mut TenantScope<'_>, id: Option<Uuid>) -> Result<String, ApiError> {
    match id {
        None => Ok("hub".to_string()),
        Some(id) => store::get(scope, id).await.map(|gateway| gateway.name).map_err(|error| {
            if matches!(error, StoreError::NotFound) {
                ApiError::internal("the node's gateway row disappeared during a move")
            } else {
                ApiError::from(error)
            }
        }),
    }
}

/// The next free host address in a gateway's `/24`.
async fn next_address_in(scope: &mut TenantScope<'_>, cidr: &str) -> Result<String, ApiError> {
    let prefix = node_join_service::prefix_of(cidr)
        .ok_or_else(|| ApiError::internal("a gateway network is malformed"))?;
    let environment_id = scope.environment_id();
    // Every claimant, not just the node rows: a profile and a running move hold addresses
    // too, and handing one out again gives two peers the same `/32`.
    let taken = store::addresses_in_use(scope.connection(), environment_id, &prefix)
        .await
        .map_err(ApiError::from)?;
    node_join_service::next_free_host_across(&prefix, &taken).ok_or_else(|| {
        ApiError::conflict(
            ErrorCode::CONFLICT,
            "The target gateway has no free address left.",
        )
    })
}

/// The next free host address in the node's site network, for a move back to the hub.
///
/// A gateway network is not a site network, so a node coming back cannot keep its address; a
/// site that has never had a node gets its `/24` made here, exactly as a join would.
async fn next_hub_address(scope: &mut TenantScope<'_>, site_id: Option<Uuid>) -> Result<String, ApiError> {
    let Some(site_id) = site_id else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This node has no site, so it has no hub network to return to.",
        ));
    };
    let cidr: Option<String> = sqlx::query_scalar(
        "SELECT overlay_cidr FROM sites WHERE environment_id = $1 AND id = $2 FOR UPDATE",
    )
    .bind(scope.environment_id())
    .bind(site_id)
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    let cidr = match cidr {
        Some(cidr) => cidr,
        None => {
            let number: i64 = sqlx::query_scalar("SELECT nextval('overlay_site_seq')")
                .fetch_one(scope.connection())
                .await
                .map_err(db)?;
            if !(1..=254).contains(&number) {
                return Err(ApiError::unavailable(
                    ErrorCode::NODE_RUNTIME_UNAVAILABLE,
                    "This installation has used all its site networks.",
                ));
            }
            let cidr = format!("10.77.{number}.0/24");
            sqlx::query("UPDATE sites SET overlay_cidr = $3 WHERE environment_id = $1 AND id = $2")
                .bind(scope.environment_id())
                .bind(site_id)
                .bind(&cidr)
                .execute(scope.connection())
                .await
                .map_err(db)?;
            cidr
        }
    };
    next_address_in(scope, &cidr).await
}

/// The gateway a move targets, or the hub when the record names none.
async fn target_gateway(
    scope: &mut TenantScope<'_>,
    id: Option<Uuid>,
) -> Result<NetworkGateway, ApiError> {
    match id {
        Some(id) => store::get(scope, id).await.map_err(|error| not_found(error, id)),
        None => store::hub(scope).await.map_err(ApiError::from),
    }
}

/// The live move of one node, if one exists.
async fn live_move_for_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Option<(Job, MoveRecord)>, ApiError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM jobs
          WHERE environment_id = $1 AND kind = 'node_gateway_move'
            AND status IN ('pending', 'running')
            AND payload->>'node_id' = $2
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(scope.environment_id())
    .bind(node_id.to_string())
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    match id {
        Some(id) => load_move(scope, id).await.map(Some),
        None => Ok(None),
    }
}

/// The newest move of one node in any state, so the node can learn how the last one ended.
async fn latest_move_for_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Option<(Job, MoveRecord)>, ApiError> {
    let id: Option<Uuid> = sqlx::query_scalar(
        "SELECT id FROM jobs
          WHERE environment_id = $1 AND kind = 'node_gateway_move'
            AND payload->>'node_id' = $2
          ORDER BY created_at DESC LIMIT 1",
    )
    .bind(scope.environment_id())
    .bind(node_id.to_string())
    .fetch_optional(scope.connection())
    .await
    .map_err(db)?;
    match id {
        Some(id) => load_move(scope, id).await.map(Some),
        None => Ok(None),
    }
}

/// The peers a gateway must add for nodes that are still moving to it.
async fn pending_gateway_peers(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
) -> Result<Vec<(String, String, String, Option<String>)>, ApiError> {
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, payload FROM jobs
          WHERE environment_id = $1 AND kind = 'node_gateway_move'
            AND status IN ('pending', 'running')
            AND payload->>'to_gateway_id' = $2",
    )
    .bind(scope.environment_id())
    .bind(gateway_id.to_string())
    .fetch_all(scope.connection())
    .await
    .map_err(db)?;
    let mut out = Vec::new();
    for (_id, payload) in rows {
        if let Ok(record) = serde_json::from_value::<MoveRecord>(payload) {
            if let Some(peer) = staging_peer(&record) {
                out.push(peer);
            }
        }
    }
    Ok(out)
}

/// The peers the hub must add for nodes that are still moving back to it.
async fn pending_hub_peers(
    scope: &mut TenantScope<'_>,
) -> Result<Vec<(String, String, String, Option<String>)>, ApiError> {
    let rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT id, payload FROM jobs
          WHERE environment_id = $1 AND kind = 'node_gateway_move'
            AND status IN ('pending', 'running')
            AND payload->>'to_gateway_id' IS NULL",
    )
    .bind(scope.environment_id())
    .fetch_all(scope.connection())
    .await
    .map_err(db)?;
    let mut out = Vec::new();
    for (_id, payload) in rows {
        if let Ok(record) = serde_json::from_value::<MoveRecord>(payload) {
            if let Some(peer) = staging_peer(&record) {
                out.push(peer);
            }
        }
    }
    Ok(out)
}

/// Read one move job and its record inside a scope.
async fn load_move(scope: &mut TenantScope<'_>, job_id: Uuid) -> Result<(Job, MoveRecord), ApiError> {
    let job = job_store::get(scope, job_id).await.map_err(ApiError::from)?;
    let record: MoveRecord = serde_json::from_value(job.payload.clone())
        .map_err(|error| ApiError::internal(format!("a node move job is unreadable: {error}")))?;
    Ok((job, record))
}

/// Read a move job without a tenant scope, for the detached job.
async fn load_move_any(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
) -> Option<(MoveRecord, NodeMoveState)> {
    let mut scope = TenantScope::begin(&ctx.pool, environment_id).await.ok()?;
    let (job, record) = load_move(&mut scope, job_id).await.ok()?;
    let _ = scope.commit().await;
    let state = record.state;
    let _ = job;
    Some((record, state))
}

/// Store a move record in its job.
async fn save_move(
    scope: &mut TenantScope<'_>,
    job_id: Uuid,
    record: &MoveRecord,
) -> Result<(), ApiError> {
    let payload = serde_json::to_value(record)
        .map_err(|error| ApiError::internal(format!("a node move cannot be stored: {error}")))?;
    sqlx::query("UPDATE jobs SET payload = $3, updated_at = now() WHERE environment_id = $1 AND id = $2")
        .bind(scope.environment_id())
        .bind(job_id)
        .bind(payload)
        .execute(scope.connection())
        .await
        .map_err(db)?;
    Ok(())
}

/// Mark the job running and its only target in flight.
async fn begin_move(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    node_id: Uuid,
) -> Result<(), ApiError> {
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    job_store::start(&mut scope, job_id).await.map_err(ApiError::from)?;
    job_store::record_target(&mut scope, job_id, node_id, TargetState::Running, None)
        .await
        .map_err(ApiError::from)?;
    job_store::log(&mut scope, job_id, "info", "waiting for the node's sync timer")
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(())
}

/// Whether the gateway a move names has been deleted while the move was staged.
async fn target_gateway_missing(ctx: &ServiceContext, environment_id: Uuid, gateway_id: Uuid) -> bool {
    let Ok(mut scope) = TenantScope::begin(&ctx.pool, environment_id).await else {
        return false;
    };
    let missing = matches!(store::get(&mut scope, gateway_id).await, Err(StoreError::NotFound));
    let _ = scope.commit().await;
    missing
}

/// What a commit does with the job when its guarded `UPDATE` did not hit exactly one row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CommitOutcome {
    /// The row is the one the move staged: record the commit and settle the job.
    Commit,
    /// Someone else changed the node: fail the job instead of leaving it in flight.
    Conflict,
}

/// The one rule that keeps a lost race from becoming a job that never ends.
fn commit_outcome(rows_affected: Option<u64>) -> CommitOutcome {
    match rows_affected {
        Some(1) => CommitOutcome::Commit,
        _ => CommitOutcome::Conflict,
    }
}

/// Settle a move as failed after its commit lost the race for the node row.
///
/// Best effort and in its own scope: the commit's transaction may already be aborted, and the
/// job must not stay in flight because of that. A failure to write the failure is logged, not
/// raised, since nobody is waiting on this function's return value.
async fn fail_move_after_conflict(
    ctx: &ServiceContext,
    environment_id: Uuid,
    job_id: Uuid,
    node_id: Uuid,
    reason: &str,
) {
    let Ok(mut scope) = TenantScope::begin(&ctx.pool, environment_id).await else {
        return;
    };
    let _ = job_store::record_target(
        &mut scope,
        job_id,
        node_id,
        TargetState::Failed,
        Some(reason),
    )
    .await;
    let _ = job_store::log(&mut scope, job_id, "warn", reason).await;
    let _ = job_store::finish(&mut scope, job_id, None).await;
    let _ = scope.commit().await;
}

/// Commit a move whose new tunnel has answered: the node row becomes the target's, and only now.
async fn commit_move(
    ctx: &ServiceContext,
    config: &Config,
    environment_id: Uuid,
    job_id: Uuid,
    node_id: Uuid,
) {
    let Some(mut scope) = TenantScope::begin(&ctx.pool, environment_id).await.ok() else {
        return;
    };
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM jobs
          WHERE environment_id = $1 AND id = $2 AND status IN ('pending', 'running')
          FOR UPDATE",
    )
    .bind(environment_id)
    .bind(job_id)
    .fetch_optional(scope.connection())
    .await
    .ok()
    .flatten();
    let Some(payload) = payload else {
        let _ = scope.commit().await;
        return;
    };
    let Ok(mut record) = serde_json::from_value::<MoveRecord>(payload) else {
        let _ = scope.commit().await;
        return;
    };
    if !record.state.is_live() {
        let _ = scope.commit().await;
        return;
    }
    let Some(key) = record.to_public_key.clone() else {
        let _ = scope.commit().await;
        return;
    };
    let runner_url = format!("http://{}:9000", record.to_overlay_ip);
    // The row names the target only now; while the move was live it still named the source,
    // which is what kept the old gateway's peer in place.
    let new_gateway = node_gateway_after(NodeMoveState::Committed, record.from_gateway_id, record.to_gateway_id);
    let updated = sqlx::query(
        "UPDATE nodes
            SET network_gateway_id = $3, overlay_ip = $4, wg_public_key = $5,
                runner_url = $6, tunnel_state = 'unknown', tunnel_handshake_at = NULL,
                tunnel_rx_bytes = 0, tunnel_tx_bytes = 0, updated_at = now()
          WHERE environment_id = $1 AND id = $2
            AND network_gateway_id IS NOT DISTINCT FROM $7
            AND wg_public_key = $8",
    )
    .bind(environment_id)
    .bind(node_id)
    .bind(new_gateway)
    .bind(&record.to_overlay_ip)
    .bind(&key)
    .bind(&runner_url)
    .bind(record.from_gateway_id)
    .bind(&record.from_public_key)
    .execute(scope.connection())
    .await;
    let rows_affected = match &updated {
        Ok(result) => Some(result.rows_affected()),
        // A failed UPDATE and a zero-row UPDATE are the same outcome for the job: the node
        // row is not what the move staged any more.
        Err(_) => None,
    };
    if commit_outcome(rows_affected) == CommitOutcome::Conflict {
        // The row moved under the job (another move or a delete won). Returning here used to
        // leave the job running forever, so it is finished as a failure with a reason the
        // operator can read. It is settled in a fresh scope: a failed UPDATE has aborted the
        // transaction the commit was using, so nothing written there would ever land.
        tracing::warn!(job = %job_id, "a move's node row changed under it; failing the move");
        drop(scope);
        fail_move_after_conflict(
            ctx,
            environment_id,
            job_id,
            node_id,
            "the node changed while the move was committing; nothing was changed",
        )
        .await;
        return;
    }
    // The row and the record settle together: a gateway that pulls between the two would
    // otherwise see the new key twice, once from the row and once from the staging peer.
    record.state = NodeMoveState::Committed;
    if let Err(error) = save_move(&mut scope, job_id, &record).await {
        tracing::warn!(job = %job_id, code = error.code.0, "a move could not record its commit");
        return;
    }
    let _ = job_store::record_target(&mut scope, job_id, node_id, TargetState::Succeeded, None).await;
    let result = json!({
        "from_gateway": record.from_gateway_name,
        "to_gateway": record.to_gateway_name,
        "to_overlay_ip": record.to_overlay_ip,
        // What the control plane acted on: the node's own `applied` report, not a handshake it
        // may not have been able to see (N1).
        "applied": true,
    });
    let _ = job_store::finish(&mut scope, job_id, Some(&result)).await;
    let _ = job_store::log(
        &mut scope,
        job_id,
        "info",
        &format!(
            "the node reported the move applied; it now belongs to '{}' at {}",
            record.to_gateway_name, record.to_overlay_ip
        ),
    )
    .await;
    let _ = crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: None,
            actor_label: &record.node_name,
            kind: "node.gateway_moved",
            subject_type: Some("node"),
            subject_id: Some(node_id),
            detail: &json!({
                "job_id": job_id,
                "from": record.from_gateway_name,
                "to": record.to_gateway_name,
                "overlay_ip": record.to_overlay_ip,
            }),
            request_id: None,
        },
    )
    .await;
    if scope.commit().await.is_err() {
        return;
    }

    // The hub's peer list is written from the node row; a gateway pulls its own on its next
    // tick, which is where the old peer disappears now that the row no longer names it.
    if let Err(error) = node_join_service::write_peers(&ctx.pool, &config.overlay.dir).await {
        tracing::warn!(code = error.code.0, "the hub peer list could not be rewritten after a move");
    }
    refresh_hub_clients(ctx, config).await;
    if let Some(router) = &ctx.router {
        if let Err(error) = node_join_service::sync(ctx, router).await {
            tracing::warn!(code = error.code.0, "the router could not be reloaded after a move");
        }
    }
    // Running sandboxes did not stop, but their address did: their published ports are bound
    // to the node's address, so they are handed to the runner again.
    reapply_forwards(ctx, environment_id, node_id).await;
    ctx.bus.publish(LiveEvent::NodeTunnelChanged {
        node_id,
        environment_id,
        state: "unknown".to_string(),
    });
}

/// Undo a move: the node row is untouched, so the old gateway keeps its peer untouched too.
async fn rollback_move(
    ctx: &ServiceContext,
    config: &Config,
    environment_id: Uuid,
    job_id: Uuid,
    node_id: Uuid,
    reason: &str,
) {
    let Some(mut scope) = TenantScope::begin(&ctx.pool, environment_id).await.ok() else {
        return;
    };
    let payload: Option<Value> = sqlx::query_scalar(
        "SELECT payload FROM jobs
          WHERE environment_id = $1 AND id = $2 AND status IN ('pending', 'running')
          FOR UPDATE",
    )
    .bind(environment_id)
    .bind(job_id)
    .fetch_optional(scope.connection())
    .await
    .ok()
    .flatten();
    let Some(payload) = payload else {
        let _ = scope.commit().await;
        return;
    };
    let Ok(mut record) = serde_json::from_value::<MoveRecord>(payload) else {
        let _ = scope.commit().await;
        return;
    };
    if record.state == NodeMoveState::Committed {
        let _ = scope.commit().await;
        return;
    }
    record.state = NodeMoveState::RolledBack;
    record.last_error = Some(reason.to_string());
    let _ = save_move(&mut scope, job_id, &record).await;
    let _ = job_store::record_target(&mut scope, job_id, node_id, TargetState::Failed, Some(reason)).await;
    let _ = job_store::finish(&mut scope, job_id, Some(&json!({
        "rolled_back": true,
        "from_gateway": record.from_gateway_name,
        "reason": reason,
    }))).await;
    let _ = job_store::log(&mut scope, job_id, "warn", reason).await;
    let _ = crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: None,
            actor_label: &record.node_name,
            kind: "node.gateway_move_rolled_back",
            subject_type: Some("node"),
            subject_id: Some(node_id),
            detail: &json!({ "job_id": job_id, "reason": reason }),
            request_id: None,
        },
    )
    .await;
    if scope.commit().await.is_err() {
        return;
    }
    if record.to_gateway_id.is_none() {
        refresh_hub_clients(ctx, config).await;
    }
    ctx.bus.publish(LiveEvent::NodeTunnelChanged {
        node_id,
        environment_id,
        state: "unknown".to_string(),
    });
}

/// Rewrite the hub's client/peer file after a move touched what the hub should apply.
async fn refresh_hub_clients(ctx: &ServiceContext, config: &Config) {
    if config.overlay.dir.as_os_str().is_empty() {
        return;
    }
    if let Err(error) = write_hub_clients(ctx, config).await {
        tracing::warn!(
            code = error.code.0,
            "the hub's client file could not be refreshed after a move"
        );
    }
}

/// Hand a node's running sandboxes' published ports to the runner again, on the new address.
///
/// Best effort: a sandbox that keeps running but whose forward is not re-bound is still better
/// than a move that reports failure after it committed. The next Access read pushes them again.
async fn reapply_forwards(ctx: &ServiceContext, environment_id: Uuid, node_id: Uuid) {
    let ids: Vec<Uuid> = match sqlx::query_scalar(
        "SELECT id FROM sandboxes
          WHERE environment_id = $1 AND node_id = $2 AND status = 'running'",
    )
    .bind(environment_id)
    .bind(node_id)
    .fetch_all(&ctx.pool)
    .await
    {
        Ok(ids) => ids,
        Err(_) => return,
    };
    let system = Principal {
        user_id: Uuid::nil(),
        environment_id,
        role: Role::Admin,
        display_name: "node gateway move".to_string(),
        via: CredentialSource::Token,
    };
    for sandbox_id in ids {
        let Ok(mut scope) = TenantScope::begin(&ctx.pool, environment_id).await else {
            continue;
        };
        let Ok(sandbox) = sandbox_store::get(&mut scope, sandbox_id).await else {
            let _ = scope.commit().await;
            continue;
        };
        let _ = scope.commit().await;
        access_service::push_forwards_logged(ctx, &system, &sandbox).await;
    }
}

/// The peer list of the gateway this node runs, in the hub's `peers.conf` format.
///
/// The node proves itself with its token; the answer carries only the nodes behind *that*
/// gateway, so a compromised gateway cannot learn the peers of another one. A LAN-attached
/// node has no WireGuard key and is not a peer: the gateway routes to it directly.
pub async fn peers_for_node(
    ctx: &ServiceContext,
    node_id: Uuid,
    presented: &str,
) -> Result<String, ApiError> {
    let environment_id = authenticate_node(ctx, node_id, presented).await?;
    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    let gateway = gateway_of_node(&mut scope, node_id).await?;
    let nodes = store::nodes_of(&mut scope, Some(gateway.id))
        .await
        .map_err(ApiError::from)?;
    let clients = live_profiles(
        &store::active_client_peers(&mut scope, gateway.id)
            .await
            .map_err(ApiError::from)?,
        Utc::now(),
    );
    let maps = store::port_maps(&mut scope, gateway.id)
        .await
        .map_err(ApiError::from)?;
    // A node that is still moving here is not one of this gateway's nodes yet, but the peer
    // must be here before the node's new tunnel can answer. The job payload is that second
    // source, and it disappears from this list the moment the move is settled.
    let pending = pending_gateway_peers(&mut scope, gateway.id).await?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(render_gateway_peers(&nodes, &pending, &clients, &maps))
}

/// Take one `wg show <if> dump` from a gateway, store it and apply it to the nodes behind it.
///
/// The dump is the gateway's own overlay interface: the peers in it are its nodes, in both
/// directions. It replaces the previous file atomically, so a reader never sees half a dump.
pub async fn record_status(
    ctx: &ServiceContext,
    config: &Config,
    node_id: Uuid,
    presented: &str,
    public_key: Option<&str>,
    lan_address: Option<&str>,
    dump: &str,
) -> Result<(), ApiError> {
    if config.overlay.dir.as_os_str().is_empty() {
        return Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "This installation has no overlay directory to keep a gateway status in.",
        ));
    }
    let environment_id = authenticate_node(ctx, node_id, presented).await?;
    let public_key = public_key.map(str::trim).filter(|value| !value.is_empty());
    if let Some(key) = public_key {
        if !node_join_service::valid_wg_key(key) {
            return Err(ApiError::validation("x-nestbox-wg-public-key is not a WireGuard public key."));
        }
    }
    // The gateway reports the address it stands on in its own LAN. A LAN-attached node routes
    // `10.77.0.1/32` through it, so the control plane keeps it as the gateway node's LAN address
    // instead of asking an operator to type a value the machine already knows (G04).
    let lan_address = lan_address.map(str::trim).filter(|value| !value.is_empty());
    if let Some(address) = lan_address {
        if address.parse::<std::net::Ipv4Addr>().is_err() {
            return Err(ApiError::validation("x-nestbox-lan-address is not an IPv4 address."));
        }
    }
    if dump.len() > STATUS_LIMIT_BYTES {
        return Err(ApiError::validation("That status dump is larger than a gateway can produce."));
    }
    if !looks_like_dump(dump) {
        return Err(ApiError::validation(
            "That is not the output of `wg show <if> dump`: the first line names the interface and its key.",
        ));
    }

    let mut scope = TenantScope::begin(&ctx.pool, environment_id)
        .await
        .map_err(ApiError::from)?;
    let gateway = gateway_of_node(&mut scope, node_id).await?;
    write_dump(&config.overlay.dir, gateway.id, dump)?;
    store::set_status(&mut scope, gateway.id, NetworkGatewayStatus::Online, public_key)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    // A gateway has no runner, so its own status push is the only thing that says it is alive.
    store::mark_node_online(&ctx.pool, node_id)
        .await
        .map_err(ApiError::from)?;
    if let Some(address) = lan_address {
        store::record_node_lan_address(&ctx.pool, node_id, address)
            .await
            .map_err(ApiError::from)?;
    }
    apply_dump(ctx, gateway.id, dump).await
}

/// Read every pushed gateway status and update the nodes behind each gateway.
///
/// The loop calls this beside the hub's own `status.tsv` refresh: the hub sees the gateways'
/// uplinks, and each gateway sees its own nodes. A missing directory is not an error — an
/// installation without gateways simply has none.
pub async fn refresh_pushed_tunnels(ctx: &ServiceContext, config: &Config) -> Result<(), ApiError> {
    if config.overlay.dir.as_os_str().is_empty() {
        return Ok(());
    }
    let dir = config.overlay.dir.join("gateways");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|value| value.to_str()) != Some("tsv") {
            continue;
        }
        let Some(gateway_id) = path
            .file_stem()
            .and_then(|value| value.to_str())
            .and_then(|value| Uuid::parse_str(value).ok())
        else {
            continue;
        };
        let Ok(dump) = std::fs::read_to_string(&path) else {
            continue;
        };
        apply_dump(ctx, gateway_id, &dump).await?;
    }
    Ok(())
}

/// The JSON one gateway and its surroundings are rendered as.
///
/// The row itself plus the five things the console reads beside it: `is_hub`/`kind` (a gateway
/// that is not joined yet has no node either), `node_count`, `nodes`, `peers` and `tunnel`.
async fn view(scope: &mut TenantScope<'_>, gateway: &NetworkGateway) -> Result<Value, ApiError> {
    let is_hub = gateway.name == "hub";
    // `None` is the hub: a node whose `network_gateway_id` is NULL belongs to it. Every other
    // gateway is named by its row id, whether or not its machine has joined yet.
    let nodes = store::nodes_of(scope, if is_hub { None } else { Some(gateway.id) })
        .await
        .map_err(ApiError::from)?;
    let uplink = match gateway.node_id {
        Some(node_id) => store::tunnel_of(scope, node_id)
            .await
            .map_err(ApiError::from)?,
        None => None,
    };
    let now = Utc::now();
    let node_rows: Vec<Value> = nodes
        .iter()
        .map(|node| {
            json!({
                "id": node.id,
                "name": node.name,
                "display_name": node.display_name,
                "role": node.role,
                "attach": node.attach,
                "dial_direction": node.dial_direction,
                "overlay_ip": node.overlay_ip,
                "lan_address": node.lan_address,
                "tunnel_state": node.tunnel_state,
            })
        })
        .collect();
    let peer_values: Vec<Value> = nodes
        .iter()
        .filter(|node| node.attach == "wireguard" && node.wg_public_key.is_some())
        .map(|node| {
            json!({
                "id": node.id,
                "name": node.display_name,
                "kind": "node",
                "endpoint": node.public_endpoint,
                "allowed_ips": node.overlay_ip.as_ref().map(|ip| format!("{ip}/32")),
                "state": node.tunnel_state,
                "handshake_age_seconds": node
                    .tunnel_handshake_at
                    .map(|at| (now - at).num_seconds().max(0)),
                "rx_bytes": node.tunnel_rx_bytes,
                "tx_bytes": node.tunnel_tx_bytes,
            })
        })
        .collect();
    let tunnel = uplink.map(|uplink| {
        json!({
            "state": uplink.state,
            "handshake_age_seconds": uplink
                .handshake_at
                .map(|at| (now - at).num_seconds().max(0)),
            "rx_bytes": uplink.rx_bytes,
            "tx_bytes": uplink.tx_bytes,
            "endpoint": uplink.endpoint,
        })
    });
    let mut value = serde_json::to_value(gateway)
        .map_err(|error| ApiError::internal(format!("a gateway cannot be rendered: {error}")))?;
    let maps = store::port_maps(scope, gateway.id)
        .await
        .map_err(ApiError::from)?;
    let map_rows: Vec<Value> = maps
        .iter()
        .map(|map| {
            let node_name = nodes
                .iter()
                .find(|node| node.id == map.node_id)
                .map(|node| node.display_name.clone());
            json!({
                "id": map.id,
                "public_port": map.public_port,
                "target_port": map.target_port,
                "protocol": map.protocol,
                "purpose": map.purpose,
                "label": map.label,
                "node_id": map.node_id,
                "node_name": node_name.clone(),
                "target": node_name,
                "dial": map.dial(gateway.public_endpoint.as_deref()),
            })
        })
        .collect();
    if let Some(object) = value.as_object_mut() {
        object.insert("kind".into(), json!(if is_hub { "hub" } else { "gateway" }));
        object.insert("is_hub".into(), json!(is_hub));
        object.insert("status".into(), json!(effective_status(gateway, now)));
        object.insert("node_count".into(), json!(nodes.len()));
        object.insert("nodes".into(), Value::Array(node_rows));
        object.insert("peers".into(), Value::Array(peer_values));
        object.insert("port_maps".into(), Value::Array(map_rows));
        object.insert("tunnel".into(), tunnel.unwrap_or(Value::Null));
    }
    Ok(value)
}

/// The peers a gateway's own `peers.conf` lists: its WireGuard nodes, each at its `/32`.
///
/// A node the gateway dials carries its endpoint and a keepalive; a node that dials the
/// gateway carries neither, because the address is learned from the handshake that arrives.
fn peer_rows(nodes: &[store::GatewayNode]) -> Vec<(String, String, String, Option<String>)> {
    nodes
        .iter()
        .filter(|node| node.attach == "wireguard")
        .filter_map(|node| {
            let key = node.wg_public_key.clone()?;
            let ip = node.overlay_ip.clone()?;
            let endpoint = if node.dial_direction == "gateway_dials" {
                node.public_endpoint.as_ref().map(|host| {
                    format!("{host}:{}", node.wg_listen_port.unwrap_or(51820))
                })
            } else {
                None
            };
            // The node's *name*, not its display name: the name is a lowercase slug the
            // schema validates, and this line is applied by a gateway as root.
            Some((node.name.clone(), key, ip, endpoint))
        })
        .collect()
}

/// The `nodes_of` selector a gateway's destinations come from: `None` is the hub.
fn gateway_target(gateway: &NetworkGateway) -> Option<Uuid> {
    (gateway.name != "hub").then_some(gateway.id)
}

/// The peer list a gateway applies, and the two kinds of rule it needs beyond WireGuard:
/// one person's client profile, and a port that leads to one node.
///
/// The rules travel as comment lines inside the same file the gateway already pulls. `wg`
/// ignores a `#` line, the gateway's entrypoint reads it, so there is no second pull and no
/// second format to keep in step.
fn render_gateway_peers(
    nodes: &[store::GatewayNode],
    pending: &[(String, String, String, Option<String>)],
    clients: &[ClientPeer],
    maps: &[PortMap],
) -> String {
    let mut rows = peer_rows(nodes);
    rows.extend_from_slice(pending);
    let mut out = node_join_service::render_peers(&rows);
    push_client_rules(&mut out, nodes, clients);
    push_map_rules(&mut out, nodes, maps);
    out
}

/// The profiles a gateway may still apply at `now`.
///
/// The store already filters revoked and expired rows, so this is the second half of one rule
/// stated in two places: a profile that is not live must not be rendered into a peer file, and
/// the service-level test proves the sentence rather than the SQL.
pub fn live_profiles(peers: &[ClientPeer], now: DateTime<Utc>) -> Vec<ClientPeer> {
    peers
        .iter()
        .filter(|peer| peer.is_active(now))
        .cloned()
        .collect()
}

/// One `[Peer]` and one allow-line per destination, for every profile still valid.
fn push_client_rules(out: &mut String, nodes: &[store::GatewayNode], clients: &[ClientPeer]) {
    let destinations = destination_addresses(nodes);
    for client in clients {
        if destinations.is_empty() {
            // A gateway with no nodes yet: the profile is still a peer, and the per-client
            // DROP must exist so the client cannot use another node's LAN rule.
            out.push_str(&format!(
                "# NB-CLIENT {} 0.0.0.0/32 {}\n",
                client.overlay_ip,
                client.expires_at.timestamp()
            ));
        } else {
            for destination in &destinations {
                out.push_str(&format!(
                    "# NB-CLIENT {} {} {}\n",
                    client.overlay_ip,
                    destination,
                    client.expires_at.timestamp()
                ));
            }
        }
        out.push_str(&format!(
            "\n# client {}\n[Peer]\nPublicKey = {}\nAllowedIPs = {}/32\n",
            client.name, client.wg_public_key, client.overlay_ip
        ));
    }
}

/// One `# NB-MAP` line per gateway port, naming the node address it forwards to.
fn push_map_rules(out: &mut String, nodes: &[store::GatewayNode], maps: &[PortMap]) {
    let by_id: std::collections::HashMap<Uuid, &store::GatewayNode> =
        nodes.iter().map(|node| (node.id, node)).collect();
    for map in maps {
        let Some(node) = by_id.get(&map.node_id) else {
            continue;
        };
        let Some(destination) = map_destination(node) else {
            continue;
        };
        out.push_str(&format!(
            "# NB-MAP {} {} {} {}\n",
            map.protocol, map.public_port, destination, map.target_port
        ));
    }
}

/// The `/32`s a client profile may reach through its gateway.
///
/// A LAN node is named by its LAN address, a tunnel node by its overlay address, and the
/// gateway's own node is not a destination: a client administers nodes, not the gateway.
fn destination_addresses(nodes: &[store::GatewayNode]) -> Vec<String> {
    nodes.iter().filter_map(map_destination).collect()
}

/// The address a forward to this node has to name, as a `/32`.
fn map_destination(node: &store::GatewayNode) -> Option<String> {
    if node.role == "gateway" {
        return None;
    }
    if node.attach == "lan" {
        node.lan_address.as_ref().map(|ip| format!("{ip}/32"))
    } else {
        node.overlay_ip.as_ref().map(|ip| format!("{ip}/32"))
    }
}

/// What a create answer's private key section is: one clamp, one base multiplication.
fn wireguard_keypair() -> (String, String) {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    let private = curve25519_dalek::scalar::clamp_integer(bytes);
    let public = MontgomeryPoint::mul_base_clamped(private).to_bytes();
    let engine = base64::engine::general_purpose::STANDARD;
    (engine.encode(private), engine.encode(public))
}

/// The `host:port` a client dials. A gateway has its own fields; the hub uses the
/// installation's overlay endpoint, which is the same address its nodes dial.
fn client_endpoint(config: &Config, gateway: &NetworkGateway) -> Option<String> {
    if gateway.name == "hub" {
        let value = config.overlay.endpoint.trim();
        return (!value.is_empty()).then(|| value.to_string());
    }
    gateway
        .public_endpoint
        .as_deref()
        .map(|host| format!("{host}:{}", gateway.wg_listen_port))
}

/// The public half of the gateway's key, from its row or, for the hub, from `hub.pub`.
fn gateway_public_key(config: &Config, gateway: &NetworkGateway) -> Option<String> {
    if let Some(key) = gateway.wg_public_key.as_deref().map(str::trim).filter(|key| !key.is_empty()) {
        return Some(key.to_string());
    }
    if gateway.name != "hub" || config.overlay.dir.as_os_str().is_empty() {
        return None;
    }
    std::fs::read_to_string(config.overlay.dir.join("hub.pub"))
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
}

/// The first host address of a gateway's `/24` that is not its own, a node's or a peer's.
fn next_client_address(gateway: &NetworkGateway, used: &[String]) -> Result<String, ApiError> {
    // `prefix_of` rather than `trim_end_matches`: stripping ".0" from "10.77.0.0/24" removes
    // both zeroes and hands out addresses outside the gateway's `/24`.
    let prefix = node_join_service::prefix_of(&gateway.overlay_cidr)
        .ok_or_else(|| ApiError::internal("a gateway network is malformed"))?;
    let used: std::collections::HashSet<&str> = used.iter().map(String::as_str).collect();
    for host in 2..=254u8 {
        let candidate = format!("{prefix}.{host}");
        if !used.contains(candidate.as_str()) {
            return Ok(candidate);
        }
    }
    Err(ApiError::conflict(
        ErrorCode::CONFLICT,
        "This gateway has no free address for another client profile.",
    ))
}

/// Every address a hub's `/24` holds, across every data center.
///
/// The hub is one physical overlay shared by all data centers, and `clients.conf` is one file
/// for all of them; an address handed out in one data center must not be handed out again in
/// another, or two profiles would claim the same `/32`. A gateway's own `/24` stays inside its
/// data center.
async fn hub_addresses_in_use(
    ctx: &ServiceContext,
    current: &mut TenantScope<'_>,
    prefix: &str,
) -> Result<Vec<String>, ApiError> {
    let environment_id = current.environment_id();
    let mut taken = store::addresses_in_use(current.connection(), environment_id, prefix)
        .await
        .map_err(ApiError::from)?;
    let environments: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM environments ORDER BY created_at, id")
            .fetch_all(&ctx.pool)
            .await
            .map_err(db)?;
    for other_id in environments {
        if other_id == environment_id {
            continue;
        }
        let mut other = TenantScope::begin(&ctx.pool, other_id)
            .await
            .map_err(ApiError::from)?;
        let more = store::addresses_in_use(other.connection(), other_id, prefix)
            .await
            .map_err(ApiError::from)?;
        other.commit().await.map_err(ApiError::from)?;
        taken.nodes.extend(more.nodes);
        taken.clients.extend(more.clients);
        taken.moves.extend(more.moves);
    }
    Ok(taken.all())
}

/// The `wg-quick` file one person imports. The private key is written here and nowhere else.
fn client_config(
    private_key: &str,
    address: &str,
    gateway_key: &str,
    endpoint: &str,
    destinations: &[String],
) -> String {
    let allowed = if destinations.is_empty() {
        // A gateway with no nodes yet still gets a usable profile for the gateway itself.
        "10.77.0.0/16".to_string()
    } else {
        destinations.join(", ")
    };
    format!(
        "[Interface]\nPrivateKey = {private_key}\nAddress = {address}/32\n\n\
         [Peer]\nPublicKey = {gateway_key}\nAllowedIPs = {allowed}\nEndpoint = {endpoint}\n\
         PersistentKeepalive = 25\n"
    )
}

/// The rows one data center contributes to the hub's client file.
struct HubClientRows {
    nodes: Vec<store::GatewayNode>,
    pending: Vec<(String, String, String, Option<String>)>,
    clients: Vec<ClientPeer>,
    maps: Vec<PortMap>,
}

/// The `[Peer]` file the hub reads beside its node peers, with the same rule comments.
///
/// The overlay directory — and therefore this file — belongs to the installation, not to one
/// data center. A hub row exists per data center (migration 0092), but every one of them is
/// this same control plane, so the file is rendered from every hub in one pass. Rendering only
/// the caller's data center used to drop every other data center's profiles on the next write.
fn render_client_file(groups: &[HubClientRows]) -> String {
    let mut out = String::from(
        "# Written by the control plane. Personal profiles and their rules; do not edit.\n",
    );
    for group in groups {
        push_client_rules(&mut out, &group.nodes, &group.clients);
        push_map_rules(&mut out, &group.nodes, &group.maps);
        // A node moving back to the hub is not a node of the hub yet; its peer lives here
        // until the move commits, because `peers.conf` is written from the node rows alone.
        for (name, key, ip, endpoint) in &group.pending {
            out.push_str(&format!(
                "\n# {name} (moving)\n[Peer]\nPublicKey = {key}\nAllowedIPs = {ip}/32\n"
            ));
            if let Some(endpoint) = endpoint {
                out.push_str(&format!("Endpoint = {endpoint}\nPersistentKeepalive = 25\n"));
            }
        }
    }
    out
}

/// Write `clients.conf` from every data center at once.
///
/// The hub does not pull a peer list: the control plane writes both files in its overlay
/// directory, and the hub container applies them on its next tick.
async fn write_hub_clients(ctx: &ServiceContext, config: &Config) -> Result<(), ApiError> {
    if config.overlay.dir.as_os_str().is_empty() {
        return Ok(());
    }
    let environments: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM environments ORDER BY created_at, id")
            .fetch_all(&ctx.pool)
            .await
            .map_err(db)?;
    let mut groups = Vec::with_capacity(environments.len());
    for environment_id in environments {
        let mut scope = TenantScope::begin(&ctx.pool, environment_id)
            .await
            .map_err(ApiError::from)?;
        let hub = match store::hub(&mut scope).await {
            Ok(hub) => hub,
            // A data center with no hub row has no profiles to contribute. Migration 0092
            // made the row for every data center that has nodes; an empty one is skipped
            // rather than failing the write for every other data center.
            Err(StoreError::NotFound) => {
                scope.commit().await.map_err(ApiError::from)?;
                continue;
            }
            Err(error) => return Err(ApiError::from(error)),
        };
        let clients = store::active_client_peers(&mut scope, hub.id)
            .await
            .map_err(ApiError::from)?;
        let nodes = store::nodes_of(&mut scope, None)
            .await
            .map_err(ApiError::from)?;
        let maps = store::port_maps(&mut scope, hub.id)
            .await
            .map_err(ApiError::from)?;
        let pending = pending_hub_peers(&mut scope).await?;
        scope.commit().await.map_err(ApiError::from)?;
        groups.push(HubClientRows {
            nodes,
            pending,
            clients,
            maps,
        });
    }
    let text = render_client_file(&groups);
    let dir = &config.overlay.dir;
    let temp = dir.join("clients.conf.tmp");
    std::fs::write(&temp, text).map_err(|error| {
        ApiError::internal(format!("cannot write the client peer list: {error}"))
    })?;
    std::fs::rename(&temp, dir.join("clients.conf")).map_err(|error| {
        ApiError::internal(format!("cannot replace the client peer list: {error}"))
    })?;
    Ok(())
}

/// A profile name is what a person recognises, not a slug: letters, digits, spaces and a few
/// punctuation marks, one to 120 characters.
fn clean_peer_name(raw: &str) -> Result<String, ApiError> {
    let name = raw.trim();
    if name.is_empty() || name.chars().count() > 120 {
        return Err(ApiError::validation(
            "Give the profile a name of one to 120 characters.",
        ));
    }
    if name.chars().any(|c| c.is_control()) {
        return Err(ApiError::validation("A profile name has no control characters."));
    }
    Ok(name.to_string())
}


/// A gateway is online while its pushes are fresh, degraded while they are late and offline
/// once they stop. The hub is always what it says it is: it is this process.
fn effective_status(gateway: &NetworkGateway, now: DateTime<Utc>) -> NetworkGatewayStatus {
    if gateway.name == "hub" {
        return gateway.status;
    }
    let Some(seen) = gateway.last_seen_at else {
        return NetworkGatewayStatus::Unknown;
    };
    let age = (now - seen).num_seconds();
    if age <= ONLINE_SECONDS {
        NetworkGatewayStatus::Online
    } else if age <= DEGRADED_SECONDS {
        NetworkGatewayStatus::Degraded
    } else {
        NetworkGatewayStatus::Offline
    }
}

/// Works out the network and address of the `number`-th gateway: `10.77.<n>.0/24` and `.1`.
///
/// The sequence is shared with site networks, so 254 is the last usable number; beyond that an
/// installation has no overlay left to hand out.
fn network_from_number(number: i64) -> Result<(String, String), ApiError> {
    if !(1..=254).contains(&number) {
        return Err(ApiError::unavailable(
            ErrorCode::NODE_RUNTIME_UNAVAILABLE,
            "This installation has used all its overlay networks.",
        ));
    }
    Ok((format!("10.77.{number}.0/24"), format!("10.77.{number}.1")))
}

/// Whether a body could be the first line of `wg show <if> dump`: key, port, and the rest tab
/// separated. A JSON body or an error page is refused before it replaces a good dump.
fn looks_like_dump(text: &str) -> bool {
    let first = text.lines().next().unwrap_or_default();
    first.split('\t').count() >= 4 && !first.trim().is_empty()
}

/// Write the dump beside its target and rename it into place, so a reader never sees half.
fn write_dump(dir: &Path, gateway_id: Uuid, dump: &str) -> Result<(), ApiError> {
    let folder = dir.join("gateways");
    std::fs::create_dir_all(&folder)
        .map_err(|error| ApiError::internal(format!("cannot create the gateway status folder: {error}")))?;
    let path = folder.join(format!("{gateway_id}.tsv"));
    let temp = folder.join(format!("{gateway_id}.tsv.tmp"));
    std::fs::write(&temp, dump)
        .map_err(|error| ApiError::internal(format!("cannot write a gateway status: {error}")))?;
    std::fs::rename(&temp, &path)
        .map_err(|error| ApiError::internal(format!("cannot replace a gateway status: {error}")))?;
    Ok(())
}

/// Apply one gateway's dump to the nodes that sit behind it.
///
/// Only nodes of that gateway are touched, which is what keeps a gateway from reporting about
/// somebody else's machines. A peer the control plane does not know is skipped.
async fn apply_dump(ctx: &ServiceContext, gateway_id: Uuid, dump: &str) -> Result<(), ApiError> {
    let peers = parse_wg_dump(dump);
    if peers.is_empty() {
        return Ok(());
    }
    let nodes = store::nodes_for_gateway_refresh(&ctx.pool, gateway_id)
        .await
        .map_err(ApiError::from)?;
    let by_key: std::collections::HashMap<&str, &crate::store::postgres::node_gateway::TunnelNode> =
        nodes.iter().map(|node| (node.wg_public_key.as_str(), node)).collect();
    let now = Utc::now().timestamp();
    for peer in &peers {
        let Some(node) = by_key.get(peer.public_key.as_str()) else {
            continue;
        };
        let Some(environment_id) = node.environment_id else {
            continue;
        };
        let (state, _age) = state_of(peer, now);
        let handshake_at = if peer.latest_handshake == 0 {
            None
        } else {
            DateTime::from_timestamp(peer.latest_handshake, 0)
        };
        crate::store::postgres::node_gateway::record_tunnel_system(
            &ctx.pool,
            node.id,
            state,
            handshake_at,
            peer.rx_bytes,
            peer.tx_bytes,
        )
        .await
        .map_err(ApiError::from)?;
        // Only a change is an event: a tunnel that stays up would repaint the console once per
        // push, every 15 seconds.
        if state != node.tunnel_state {
            ctx.bus.publish(LiveEvent::NodeTunnelChanged {
                node_id: node.id,
                environment_id,
                state: state.to_string(),
            });
        }
    }
    Ok(())
}

/// The gateway a node runs, or the sentence a caller sees when it runs none.
///
/// A token proves which machine is asking; this answers which gateway that machine *is*, which
/// is what makes both node-token routes scoped to one gateway.
async fn gateway_of_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<NetworkGateway, ApiError> {
    store::for_node(scope, node_id).await.map_err(|error| {
        if matches!(error, StoreError::NotFound) {
            ApiError::not_found(
                ErrorCode::GATEWAY_NOT_FOUND,
                "This node does not run a network gateway.",
            )
        } else {
            ApiError::from(error)
        }
    })
}

/// Check the node token a gateway presents and answer the data center it belongs to.
///
/// The data center is what opens the tenant scope the caller's answer is built in, so it
/// comes from the node row and never from the request.
async fn authenticate_node(
    ctx: &ServiceContext,
    node_id: Uuid,
    presented: &str,
) -> Result<Uuid, ApiError> {
    let Some((environment_id, locator)) = store::node_credentials(&ctx.pool, node_id)
        .await
        .map_err(ApiError::from)?
    else {
        return Err(node_token::NodeTokenError::NotConfigured.to_api());
    };
    let Some(locator) = locator else {
        return Err(node_token::NodeTokenError::NotConfigured.to_api());
    };
    node_token::verify(&locator, &ctx.secret_dir, presented).map_err(|error| error.to_api())?;
    environment_id.ok_or_else(|| ApiError::unauthenticated("The node token was refused."))
}

/// The validation a create performs before anything is allocated.
fn validate_new(request: &NewGateway) -> Result<(), ApiError> {
    network_gateway::validate_name(&request.name).map_err(|error| ApiError::validation(error))?;
    if !(1..=65535).contains(&request.wg_listen_port) {
        return Err(ApiError::validation("wg_listen_port must be between 1 and 65535."));
    }
    if let Some(endpoint) = request.public_endpoint.as_deref().map(str::trim).filter(|value| !value.is_empty()) {
        network_gateway::validate_endpoint(endpoint)
            .map_err(|error| ApiError::validation(error))?;
    }
    for cidr in &request.lan_cidrs {
        network_gateway::validate_ipv4_cidr(cidr)
            .map_err(|error| ApiError::validation(format!("{error} ('{cidr}')")))?;
    }
    Ok(())
}

/// Add the one-time join facts to a create answer, in the shape the console's wizard reads.
fn insert_join_fields(answer: &mut Value, token: &node_join_service::JoinToken) {
    if let Some(object) = answer.as_object_mut() {
        object.insert("join_token".into(), json!(token.token));
        object.insert("join_command".into(), json!(token.command));
        object.insert("join_expires_at".into(), json!(token.expires_at));
    }
}

/// The personal WireGuard profiles of one gateway, revoked and expired ones included so the
/// console can show them greyed out.
pub async fn client_peers(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    gateway_id: Uuid,
) -> Result<Vec<ClientPeer>, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, gateway_id)
        .await
        .map_err(|error| not_found(error, gateway_id))?;
    let peers = store::client_peers(&mut scope, gateway_id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    if gateway.name == "hub" {
        // The hub does not pull a peer list: the control plane writes one beside the node
        // peers, so a profile reaches the running interface on the next hub tick.
        let _ = write_hub_clients(ctx, config).await;
    }
    Ok(peers)
}

/// What a create answers: the row, the config to save, and the private key exactly once.
///
/// The key is not stored anywhere (ADR 0024's pattern). `filename` is the name the access
/// answer's commands use, so a saved file works without renaming.
pub struct IssuedProfile {
    pub peer: ClientPeer,
    pub private_key: String,
    pub config: String,
    pub filename: String,
}

/// Issue a one-time client profile for one person and gateway.
///
/// The gateway is a WireGuard peer for the client, and the client is a peer for the gateway:
/// its public key goes into the gateway's peer list on the next sync, together with a FORWARD
/// rule that reaches only the nodes of that gateway. Nothing is stored but the public half.
pub async fn create_client_peer(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    gateway_id: Uuid,
    name: String,
    days: Option<i64>,
) -> Result<Value, ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    let name = clean_peer_name(&name)?;
    let days = days.unwrap_or(30);
    if !(1..=365).contains(&days) {
        return Err(ApiError::validation(
            "A profile lasts between 1 and 365 days.",
        ));
    }

    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, gateway_id)
        .await
        .map_err(|error| not_found(error, gateway_id))?;
    let Some(endpoint) = client_endpoint(config, &gateway) else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This gateway has no public endpoint yet, so a client cannot dial it. Set the endpoint first.",
        ));
    };
    let Some(gateway_key) = gateway_public_key(config, &gateway) else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "The gateway has not reported its WireGuard key yet. Wait for its first status push.",
        ));
    };
    let prefix = node_join_service::prefix_of(&gateway.overlay_cidr)
        .ok_or_else(|| ApiError::internal("a gateway network is malformed"))?;
    let environment_id = scope.environment_id();
    let used = if gateway.name == "hub" {
        // The hub is the same overlay in every data center and its `clients.conf` is one file
        // for all of them, so an address used in another data center is used here too.
        hub_addresses_in_use(ctx, &mut scope, &prefix).await?
    } else {
        let taken = store::addresses_in_use(scope.connection(), environment_id, &prefix)
            .await
            .map_err(ApiError::from)?;
        taken.all()
    };
    let overlay_ip = next_client_address(&gateway, &used)?;
    let (private_key, public_key) = wireguard_keypair();
    let expires_at = Utc::now() + Duration::days(days);
    let peer = store::insert_client_peer(
        &mut scope,
        gateway.id,
        principal.user_id,
        &name,
        &public_key,
        &overlay_ip,
        expires_at,
    )
    .await
    .map_err(ApiError::from)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.client_profile_issued",
            subject_type: Some("network_gateway"),
            subject_id: Some(gateway.id),
            detail: &json!({
                "peer_id": peer.id,
                "name": peer.name,
                "overlay_ip": peer.overlay_ip,
                "expires_at": peer.expires_at,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    let nodes = store::nodes_of(&mut scope, gateway_target(&gateway))
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;

    let allowed = destination_addresses(&nodes);
    let config_text = client_config(
        &private_key,
        &peer.overlay_ip,
        &gateway_key,
        &endpoint,
        &allowed,
    );
    if gateway.name == "hub" {
        let _ = write_hub_clients(ctx, config).await;
    }
    let filename = format!("nestbox-{}.conf", gateway.name);
    let issued = IssuedProfile {
        peer,
        private_key,
        config: config_text,
        filename,
    };
    // The config is what a phone scans; the private key is included in it once.
    Ok(json!({
        "peer": issued.peer,
        "private_key": issued.private_key,
        "config": issued.config,
        "filename": issued.filename,
        "expires_at": issued.peer.expires_at,
    }))
}

/// Revoke a profile. The next gateway sync (15 s) removes the peer and its FORWARD rule.
pub async fn revoke_client_peer(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    gateway_id: Uuid,
    peer_id: Uuid,
) -> Result<(), ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let gateway = store::get(&mut scope, gateway_id)
        .await
        .map_err(|error| not_found(error, gateway_id))?;
    store::revoke_client_peer(&mut scope, gateway_id, peer_id)
        .await
        .map_err(|error| match error {
            StoreError::NotFound => ApiError::not_found(
                ErrorCode::GATEWAY_NOT_FOUND,
                "No such profile on this gateway.",
            ),
            other => ApiError::from(other),
        })?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.client_profile_revoked",
            subject_type: Some("network_gateway"),
            subject_id: Some(gateway_id),
            detail: &json!({ "peer_id": peer_id }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    if gateway.name == "hub" {
        let _ = write_hub_clients(ctx, config).await;
    }
    Ok(())
}

/// Ask a gateway for a port that leads to one node: its SSH port, or one sandbox port.
///
/// Idempotent: asking twice returns the map that already exists. The public port is allocated
/// from `23000-23999`, which is separate from a node's sandbox pool.
pub async fn ensure_port_map(
    ctx: &ServiceContext,
    config: &Config,
    principal: &Principal,
    node_id: Uuid,
    forward_id: Option<Uuid>,
) -> Result<PortMap, ApiError> {
    require(principal, Permission::NetworkGatewayWrite)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let facts = store::node_access_facts(&mut scope, node_id)
        .await
        .map_err(|error| match error {
            StoreError::NotFound => ApiError::not_found(ErrorCode::NODE_NOT_FOUND, "No such node."),
            other => ApiError::from(other),
        })?;
    let gateway = match facts.network_gateway_id {
        Some(id) => store::get(&mut scope, id)
            .await
            .map_err(|error| not_found(error, id))?,
        None => store::hub(&mut scope).await.map_err(|error| match error {
            StoreError::NotFound => ApiError::conflict(
                ErrorCode::CONFLICT,
                "This installation has no hub row yet, so it cannot map a port.",
            ),
            other => ApiError::from(other),
        })?,
    };
    // A sandbox port names the forward it mirrors, so the gateway's rule targets the port the
    // node already publishes for that sandbox.
    let target = match forward_id {
        None => None,
        Some(forward) => {
            let row = store::forward_target(&mut scope, node_id, forward)
                .await
                .map_err(ApiError::from)?;
            let Some((sandbox_id, port, label)) = row else {
                return Err(ApiError::not_found(
                    ErrorCode::FORWARD_NOT_FOUND,
                    "No such published port on this node.",
                ));
            };
            Some((sandbox_id, port, label))
        }
    };
    let existing = store::port_maps_for_node(&mut scope, node_id)
        .await
        .map_err(ApiError::from)?;
    if let Some(map) = match &target {
        None => existing.iter().find(|map| map.purpose == "ssh").cloned(),
        Some((sandbox_id, port, _)) => existing
            .iter()
            .find(|map| {
                map.sandbox_id == Some(*sandbox_id)
                    && map.purpose == "sandbox"
                    && map.target_port == *port
            })
            .cloned(),
    } {
        scope.commit().await.map_err(ApiError::from)?;
        return Ok(map);
    }

    let (target_port, sandbox_id, purpose, label) = match target {
        None => (22, None, "ssh", Some(format!("SSH on {}", facts.display_name))),
        Some((sandbox_id, port, label)) => (port, Some(sandbox_id), "sandbox", Some(label)),
    };
    let Some(public_port) = store::next_public_port(
        &mut scope,
        gateway.id,
        "tcp",
        PORT_MAP_FIRST,
        PORT_MAP_LAST,
    )
    .await
    .map_err(ApiError::from)?
    else {
        return Err(ApiError::conflict(
            ErrorCode::CONFLICT,
            "This gateway has used all its mapped ports (23000-23999).",
        ));
    };
    let map = store::insert_port_map(
        &mut scope,
        gateway.id,
        node_id,
        sandbox_id,
        public_port,
        target_port,
        "tcp",
        purpose,
        label.as_deref(),
        Some(principal.user_id),
    )
    .await
    .map_err(ApiError::from)?;
    crate::store::postgres::audit::record(
        &mut scope,
        crate::store::postgres::audit::NewAuditEvent {
            actor_id: Some(principal.user_id),
            actor_label: &principal.display_name,
            kind: "network_gateway.port_mapped",
            subject_type: Some("network_gateway"),
            subject_id: Some(gateway.id),
            detail: &json!({
                "map_id": map.id,
                "node_id": node_id,
                "public_port": map.public_port,
                "target_port": map.target_port,
                "purpose": map.purpose,
            }),
            request_id: None,
        },
    )
    .await
    .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    if gateway.name == "hub" {
        let _ = write_hub_clients(ctx, config).await;
    }
    Ok(map)
}

/// Map a raw SQLx failure the way the store layer does, for the few queries this service runs
/// itself: a node's move has no store module of its own, because its state is the job payload.
fn db(error: sqlx::Error) -> ApiError {
    ApiError::from(crate::store::map_sqlx_error(error))
}

/// Map a store miss to a 404. Another data center's gateway is such a miss, which is the point:
/// the caller must not learn that it exists.
fn not_found(error: StoreError, id: Uuid) -> ApiError {    match error {
        StoreError::NotFound => ApiError::not_found(
            ErrorCode::GATEWAY_NOT_FOUND,
            format!("No network gateway {id} in this data center."),
        ),
        other => ApiError::from(other),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gateway(name: &str, last_seen_at: Option<DateTime<Utc>>) -> NetworkGateway {
        NetworkGateway {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            site_id: None,
            node_id: Some(Uuid::nil()),
            name: name.into(),
            overlay_cidr: "10.77.7.0/24".into(),
            overlay_ip: "10.77.7.1".into(),
            wg_public_key: None,
            wg_listen_port: 51821,
            public_endpoint: None,
            lan_cidrs: Vec::new(),
            status: NetworkGatewayStatus::Online,
            last_seen_at,
            created_at: Utc::now(),
        }
    }

    fn node(name: &str, direction: &str, endpoint: Option<&str>) -> store::GatewayNode {
        store::GatewayNode {
            id: Uuid::nil(),
            name: name.into(),
            display_name: name.into(),
            role: "sandbox".into(),
            attach: "wireguard".into(),
            dial_direction: direction.into(),
            overlay_ip: Some("10.77.7.2".into()),
            lan_address: None,
            wg_public_key: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into()),
            public_endpoint: endpoint.map(str::to_string),
            wg_listen_port: Some(51820),
            tunnel_state: "unknown".into(),
            tunnel_handshake_at: None,
            tunnel_rx_bytes: 0,
            tunnel_tx_bytes: 0,
        }
    }

    #[test]
    fn a_gateway_gets_one_slash_24_and_dot_one() {
        assert_eq!(
            network_from_number(7).expect("network"),
            ("10.77.7.0/24".to_string(), "10.77.7.1".to_string())
        );
        assert!(network_from_number(0).is_err(), "there is no network 0");
        assert!(network_from_number(255).is_err(), "the last usable number is 254");
    }

    #[test]
    fn a_status_is_fresh_online_then_degraded_then_gone() {
        let now = Utc::now();
        assert_eq!(
            effective_status(&gateway("berlin", Some(now - chrono::Duration::seconds(5))), now),
            NetworkGatewayStatus::Online
        );
        assert_eq!(
            effective_status(&gateway("berlin", Some(now - chrono::Duration::minutes(5))), now),
            NetworkGatewayStatus::Degraded
        );
        assert_eq!(
            effective_status(&gateway("berlin", Some(now - chrono::Duration::hours(1))), now),
            NetworkGatewayStatus::Offline
        );
        assert_eq!(
            effective_status(&gateway("berlin", None), now),
            NetworkGatewayStatus::Unknown,
            "a gateway that has never pushed says nothing, not offline"
        );
        // The hub is this process: it is online whatever its row says.
        let mut hub = gateway("hub", None);
        hub.status = NetworkGatewayStatus::Online;
        assert_eq!(effective_status(&hub, now), NetworkGatewayStatus::Online);
    }

    #[test]
    fn a_gateway_dialled_node_carries_an_endpoint_and_a_dialling_one_does_not() {
        let rows = peer_rows(&[
            node("far", "gateway_dials", Some("203.0.113.9")),
            node("near", "node_dials", Some("198.51.100.4")),
        ]);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].3.as_deref(), Some("203.0.113.9:51820"));
        assert_eq!(
            rows[1].3, None,
            "a node that dials the gateway is not dialled back"
        );
    }

    #[test]
    fn a_lan_node_is_not_a_wireguard_peer() {
        let mut lan = node("on-the-lan", "node_dials", None);
        lan.attach = "lan".into();
        lan.wg_public_key = None;
        assert!(peer_rows(&[lan]).is_empty());
    }

    #[test]
    fn a_dump_is_only_a_dump_when_the_first_line_is_the_interface() {
        assert!(looks_like_dump(
            "abcdef\tprivate\t51820\toff\nkey-one\t(none)\t(none)\t10.77.7.2/32\t0\t0\t0\toff\n"
        ));
        assert!(!looks_like_dump("{\"error\":\"nope\"}"));
        assert!(!looks_like_dump(""));
    }

    fn client(name: &str, address: &str, expires_in_days: i64) -> ClientPeer {
        ClientPeer {
            id: Uuid::new_v4(),
            environment_id: Uuid::nil(),
            network_gateway_id: Uuid::nil(),
            user_id: Uuid::nil(),
            name: name.into(),
            wg_public_key: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
            overlay_ip: address.into(),
            expires_at: Utc::now() + chrono::Duration::days(expires_in_days),
            revoked_at: None,
        }
    }

    #[test]
    fn a_live_client_gets_the_peer_entry_the_forward_rule_and_the_map() {
        let nodes = vec![node("a", "node_dials", None)];
        let profiles = vec![client("laptop", "10.77.7.9", 30)];
        let map = PortMap {
            id: Uuid::new_v4(),
            environment_id: Uuid::nil(),
            network_gateway_id: Uuid::nil(),
            node_id: nodes[0].id,
            sandbox_id: None,
            public_port: 23000,
            target_port: 22,
            protocol: "tcp".into(),
            purpose: "ssh".into(),
            label: None,
            created_at: Utc::now(),
        };
        let text = render_gateway_peers(&nodes, &[], &profiles, std::slice::from_ref(&map));
        assert!(text.contains("AllowedIPs = 10.77.7.9/32"), "{text}");
        let prefix = "# NB-CLIENT 10.77.7.9 10.77.7.2/32 ";
        assert!(
            text.lines().any(|line| line.starts_with(prefix) && line.ends_with(&format!(" {}", profiles[0].expires_at.timestamp()))),
            "{text}"
        );
        assert!(text.contains("# NB-MAP tcp 23000 10.77.7.2/32 22"), "{text}");
    }

    #[test]
    fn a_revoked_or_expired_profile_is_no_longer_rendered() {
        let nodes = vec![node("a", "node_dials", None)];
        let now = Utc::now();
        let live = client("live", "10.77.7.9", 30);
        let expired = client("old", "10.77.7.10", -1);
        let revoked = ClientPeer {
            revoked_at: Some(now),
            ..client("gone", "10.77.7.11", 30)
        };
        let applied = live_profiles(&[live, expired, revoked], now);
        assert_eq!(applied.len(), 1);
        assert_eq!(applied[0].name, "live");
        let text = render_gateway_peers(&nodes, &[], &applied, &[]);
        assert!(text.contains("10.77.7.9/32"), "{text}");
        assert!(!text.contains("10.77.7.10"), "{text}");
        assert!(!text.contains("10.77.7.11"), "{text}");
    }

    #[test]
    fn the_hub_client_file_carries_no_node_peer_sections() {
        let nodes = vec![node("a", "node_dials", None)];
        let text = render_client_file(&[HubClientRows {
            nodes,
            pending: Vec::new(),
            clients: vec![client("laptop", "10.77.7.9", 30)],
            maps: Vec::new(),
        }]);
        assert!(text.contains("[Peer]"));
        assert!(text.contains("10.77.7.9/32"));
        assert!(
            !text.contains("10.77.7.2/32\n\n"),
            "the hub's peers.conf already has the node peers: {text}"
        );
    }

    #[test]
    fn a_second_data_center_keeps_the_first_ones_client_rows() {
        // `clients.conf` is one file per installation while a hub row exists per data center.
        // Writing the file for one data center used to replace the other's rows with nothing.
        let text = render_client_file(&[
            HubClientRows {
                nodes: vec![node("a", "node_dials", None)],
                pending: Vec::new(),
                clients: vec![client("berlin-laptop", "10.77.1.9", 30)],
                maps: Vec::new(),
            },
            HubClientRows {
                nodes: vec![node("b", "node_dials", None)],
                pending: Vec::new(),
                clients: vec![client("zurich-laptop", "10.77.2.9", 30)],
                maps: Vec::new(),
            },
        ]);
        assert!(
            text.contains("berlin-laptop"),
            "first data center dropped: {text}"
        );
        assert!(
            text.contains("10.77.1.9/32"),
            "first data center's profile dropped: {text}"
        );
        assert!(
            text.contains("zurich-laptop"),
            "second data center missing: {text}"
        );
        assert!(
            text.contains("10.77.2.9/32"),
            "second data center's profile missing: {text}"
        );
    }

    #[test]
    fn a_client_keypair_is_two_44_character_wireguard_keys() {
        let (private, public) = wireguard_keypair();
        assert_eq!(private.len(), 44);
        assert_eq!(public.len(), 44);
        assert!(private.ends_with('=') && public.ends_with('='));
        assert_ne!(private, public);
        let (other, _) = wireguard_keypair();
        assert_ne!(private, other);
    }

    #[test]
    fn a_client_address_skips_the_gateway_and_taken_hosts() {
        let gateway = gateway("berlin", None);
        let used = vec![
            "10.77.7.1".to_string(),
            "10.77.7.2".to_string(),
            "10.77.7.3".to_string(),
        ];
        assert_eq!(next_client_address(&gateway, &used).expect("free"), "10.77.7.4");
    }

    #[test]
    fn a_hub_profile_skips_an_address_another_data_center_already_holds() {
        // The hub is one overlay for every data center, so the used list is the union over
        // them; this pins the allocator's side of that rule.
        let hub = NetworkGateway {
            name: "hub".into(),
            overlay_cidr: "10.77.0.0/24".into(),
            overlay_ip: "10.77.0.1".into(),
            ..gateway("hub", None)
        };
        let used = vec!["10.77.0.2".to_string()];
        assert_eq!(next_client_address(&hub, &used).expect("free"), "10.77.0.3");
    }

    #[test]
    fn a_client_address_stays_inside_its_own_slash_24() {
        // A prefix that ends in ".10.0" used to lose both trailing zeroes with
        // `trim_end_matches(".0")`, handing out 10.77.1.x from a 10.77.10.0/24.
        let gateway = NetworkGateway {
            overlay_cidr: "10.77.10.0/24".into(),
            overlay_ip: "10.77.10.1".into(),
            ..gateway("berlin", None)
        };
        assert_eq!(
            next_client_address(&gateway, &[]).expect("free"),
            "10.77.10.2"
        );
    }

    #[test]
    fn a_client_config_routes_only_the_written_destinations() {
        let text = client_config(
            "PRIVATE=",
            "10.77.7.9",
            "GATEWAY=",
            "gw.example.com:51821",
            &["10.77.7.2/32".into(), "10.77.7.3/32".into()],
        );
        assert!(text.contains("Address = 10.77.7.9/32"));
        assert!(text.contains("AllowedIPs = 10.77.7.2/32, 10.77.7.3/32"));
        assert!(text.contains("Endpoint = gw.example.com:51821"));
        assert!(text.contains("PersistentKeepalive = 25"));
        assert!(!text.contains("0.0.0.0/0"), "a profile is not a full tunnel");
    }

    fn move_record(state: NodeMoveState) -> MoveRecord {
        let now = Utc::now();
        MoveRecord {
            node_id: Uuid::nil(),
            node_name: "box".into(),
            from_gateway_id: None,
            from_gateway_name: "hub".into(),
            from_overlay_ip: "10.77.1.2".into(),
            from_public_key: "OLDKEY".into(),
            to_gateway_id: Some(Uuid::new_v4()),
            to_gateway_name: "berlin".into(),
            to_overlay_ip: "10.77.7.2".into(),
            to_public_key: Some("NEWKEY".into()),
            dial_direction: "node_dials".into(),
            node_public_endpoint: None,
            node_listen_port: None,
            state,
            started_at: now,
            deadline: now + Duration::seconds(MOVE_HANDSHAKE_SECONDS),
            last_error: None,
        }
    }

    #[test]
    fn a_move_keeps_the_old_gateway_until_the_new_one_answers() {
        let from = Some(Uuid::nil());
        let to = Some(Uuid::new_v4());
        assert_eq!(node_gateway_after(NodeMoveState::Staged, from, to), from);
        assert_eq!(node_gateway_after(NodeMoveState::Applied, from, to), from);
        assert_eq!(
            node_gateway_after(NodeMoveState::RolledBack, from, to),
            from,
            "a rollback leaves the node where it was"
        );
        assert_eq!(
            node_gateway_after(NodeMoveState::Committed, from, to),
            to,
            "the node row changes only at commit"
        );
    }

    #[test]
    fn only_the_nodes_own_applied_report_commits_a_move() {
        // A staged move waits; `applied` commits; the deadline undoes a move the node never
        // picked up. No handshake is in the signature: the control plane's own view is not the
        // proof any more (N1).
        assert_eq!(move_step(NodeMoveState::Staged, false), MoveStep::Wait);
        assert_eq!(
            move_step(NodeMoveState::Applied, false),
            MoveStep::Commit,
            "the node applied the move: that is the report the control plane acts on"
        );
        assert_eq!(
            move_step(NodeMoveState::Applied, true),
            MoveStep::Commit,
            "a report that arrives before the deadline is not undone by it"
        );
        assert_eq!(
            move_step(NodeMoveState::Staged, true),
            MoveStep::Rollback,
            "a node that never picked the move up rolls back"
        );
        assert_eq!(move_step(NodeMoveState::Failed, false), MoveStep::Rollback);
        assert_eq!(move_step(NodeMoveState::Committed, true), MoveStep::Wait);
        assert_eq!(move_step(NodeMoveState::RolledBack, true), MoveStep::Wait);
    }

    #[test]
    fn the_recorded_handshake_is_the_new_keys_and_not_the_old_one() {
        let dump = "iface\tprivate\t51820\toff\n\
                    NEWKEY\t(none)\t10.77.7.2:51820\t10.77.7.2/32\t1700000200\t10\t20\toff\n\
                    OLDKEY\t(none)\t(none)\t10.77.1.2/32\t1700000100\t1\t2\toff\n";
        assert!(handshake_since(dump, "NEWKEY", 1_700_000_000));
        assert!(
            !handshake_since(dump, "OLDKEY", 1_700_000_150),
            "the old peer's older handshake must not commit the move"
        );
        assert!(!handshake_since(dump, "MISSING", 0));
        let down = "iface\tprivate\t51820\toff\nNEWKEY\t(none)\t(none)\t10.77.7.2/32\t0\t0\t0\toff\n";
        assert!(!handshake_since(down, "NEWKEY", 0), "a peer that never handshook is not up");
    }

    #[test]
    fn the_target_lists_the_moving_node_only_while_the_move_is_live() {
        let peer = staging_peer(&move_record(NodeMoveState::Applied)).expect("a live move has a peer");
        assert_eq!(peer.0, "box");
        assert_eq!(peer.1, "NEWKEY");
        assert_eq!(peer.2, "10.77.7.2");
        assert_eq!(peer.3, None, "a node that dials is not dialled back");
        for state in [
            NodeMoveState::Committed,
            NodeMoveState::RolledBack,
            NodeMoveState::Failed,
        ] {
            assert!(
                staging_peer(&move_record(state)).is_none(),
                "{state:?} must not leave a duplicate peer beside the node row"
            );
        }
        let mut no_key = move_record(NodeMoveState::Staged);
        no_key.to_public_key = None;
        assert!(staging_peer(&no_key).is_none(), "nothing is added before the node's key arrives");
    }

    #[test]
    fn a_gateway_dialled_moving_node_carries_its_endpoint() {
        let mut record = move_record(NodeMoveState::Applied);
        record.dial_direction = "gateway_dials".into();
        record.node_public_endpoint = Some("203.0.113.9".into());
        record.node_listen_port = Some(51820);
        let peer = staging_peer(&record).expect("peer");
        assert_eq!(peer.3.as_deref(), Some("203.0.113.9:51820"));
    }

    #[test]
    fn a_peer_is_labelled_with_the_nodes_name_not_its_display_name() {
        // `display_name` is free text a person edits; the peer comment is applied as root.
        // The label is the validated slug, so no display name can start a new section.
        let mut boxed = node("box-07", "node_dials", None);
        boxed.display_name = "Box 07\nAddress = 0.0.0.0/0".into();
        let text = render_gateway_peers(&[boxed], &[], &[], &[]);
        assert!(text.contains("# box-07\n"), "{text}");
        assert!(
            !text.contains("Address = 0.0.0.0/0"),
            "the display name reached the peer file: {text}"
        );
    }

    #[test]
    fn the_target_peer_list_carries_the_moving_node_and_nothing_after_commit() {
        let nodes = vec![node("a", "node_dials", None)];
        let live = staging_peer(&move_record(NodeMoveState::Applied)).expect("peer");
        let text = render_gateway_peers(&nodes, std::slice::from_ref(&live), &[], &[]);
        assert!(text.contains("NEWKEY"), "{text}");
        assert!(text.contains("10.77.7.2/32"), "{text}");
        assert!(text.contains("# box\n"), "the staging peer uses the node's name: {text}");
        let committed = render_gateway_peers(&nodes, &[], &[], &[]);
        assert!(!committed.contains("NEWKEY"), "{committed}");
    }

    #[test]
    fn the_hub_client_file_carries_a_node_moving_back_to_it() {
        let live = staging_peer(&move_record(NodeMoveState::Staged)).expect("peer");
        let text = render_client_file(&[HubClientRows {
            nodes: Vec::new(),
            pending: vec![live],
            clients: Vec::new(),
            maps: Vec::new(),
        }]);
        assert!(text.contains("PublicKey = NEWKEY"), "{text}");
        assert!(text.contains("AllowedIPs = 10.77.7.2/32"), "{text}");
    }

    #[test]
    fn a_move_record_round_trips_without_a_private_key() {
        let record = move_record(NodeMoveState::Applied);
        let value = serde_json::to_value(&record).expect("json");
        let text = value.to_string();
        assert!(!text.to_lowercase().contains("private"), "{text}");
        let back: MoveRecord = serde_json::from_value(value).expect("back");
        assert_eq!(back.state, record.state);
        assert_eq!(back.to_public_key, record.to_public_key);
        assert_eq!(back.to_overlay_ip, record.to_overlay_ip);
    }

    #[test]
    fn a_commit_whose_node_row_changed_fails_the_job_instead_of_hanging() {
        assert_eq!(commit_outcome(Some(1)), CommitOutcome::Commit);
        assert_eq!(commit_outcome(Some(0)), CommitOutcome::Conflict);
        assert_eq!(commit_outcome(None), CommitOutcome::Conflict);
    }

    #[test]
    fn a_rollback_says_which_fact_stopped_the_move() {
        assert_eq!(
            rollback_reason(true, NodeMoveState::Staged, false),
            "the target gateway no longer exists"
        );
        assert_eq!(
            rollback_reason(false, NodeMoveState::Failed, false),
            "the node could not apply the move"
        );
        assert_eq!(
            rollback_reason(false, NodeMoveState::Staged, true),
            "the node did not pick the move up before the staging deadline"
        );
    }
}
