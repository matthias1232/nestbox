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

use std::path::Path;

use chrono::{DateTime, Utc};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{node_join_service, require, ServiceContext};
use crate::config::Config;
use crate::domain::auth::{Permission, Principal};
use crate::domain::network_gateway::{
    self, ClientPeer, NetworkGateway, NetworkGatewayStatus, NewNetworkGateway,
};
use crate::domain::node_tunnel::{parse_wg_dump, state_of};
use crate::domain::telemetry::LiveEvent;
use crate::error::{ApiError, ErrorCode, StoreError};
use crate::security::node_token;
use crate::store::TenantScope;
use crate::store::postgres::network_gateways as store;

/// How long a gateway's last status push counts as online, and how long as degraded.
const ONLINE_SECONDS: i64 = 60;
const DEGRADED_SECONDS: i64 = 600;

/// The largest `wg show dump` a gateway may push: a /24 has at most 254 peers.
const STATUS_LIMIT_BYTES: usize = 256 * 1024;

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
    scope.commit().await.map_err(ApiError::from)?;
    Ok(node_join_service::render_peers(&peer_rows(&nodes)))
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
    if let Some(object) = value.as_object_mut() {
        object.insert("kind".into(), json!(if is_hub { "hub" } else { "gateway" }));
        object.insert("is_hub".into(), json!(is_hub));
        object.insert("status".into(), json!(effective_status(gateway, now)));
        object.insert("node_count".into(), json!(nodes.len()));
        object.insert("nodes".into(), Value::Array(node_rows));
        object.insert("peers".into(), Value::Array(peer_values));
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
            Some((node.display_name.clone(), key, ip, endpoint))
        })
        .collect()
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

/// The personal WireGuard profiles of one gateway.
pub async fn client_peers(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
) -> Result<Vec<ClientPeer>, ApiError> {
    Err(ApiError::not_implemented("Client WireGuard profiles"))
}

/// Issue a one-time profile download. G08 owns the key material and the FORWARD rule.
pub async fn create_client_peer(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
    _name: String,
) -> Result<serde_json::Value, ApiError> {
    Err(ApiError::not_implemented("Creating a client WireGuard profile"))
}

/// Revoke a profile; the gateway removes the peer on its next sync.
pub async fn revoke_client_peer(
    _ctx: &ServiceContext,
    _principal: &Principal,
    _gateway_id: Uuid,
    _peer_id: Uuid,
) -> Result<(), ApiError> {
    Err(ApiError::not_implemented("Revoking a client WireGuard profile"))
}

/// Map a store miss to a 404. Another data center's gateway is such a miss, which is the point:
/// the caller must not learn that it exists.
fn not_found(error: StoreError, id: Uuid) -> ApiError {
    match error {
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
}
