//! The layers of the topology graph.
//!
//! `GET /topology` without a layer answers the static cluster graph (`gateway_service`).
//! `?layer=network` answers the network layer: which gateway hubs which node, over which
//! tunnel, with which handshake and how many bytes, which machines sit in a gateway's LAN,
//! and which personal profiles exist.
//!
//! There is no second truth here. The gateways and their attached nodes are
//! `network_gateway_service::list`, the tunnel numbers are `node_connect_service::tunnels`
//! — the same rows the nodes page shows — and the client profiles are the `client_peers`
//! rows the gateway page reads. This module only joins them; `domain::topology` decides
//! the shape.
//!
//! The profiles are read from the store rather than through
//! `network_gateway_service::client_peers`, because that call rewrites the hub's
//! `clients.conf` for the hub gateway: a read that the console polls must not write to
//! the gateway's configuration directory.

use chrono::Utc;
use serde_json::Value;
use uuid::Uuid;

use super::{network_gateway_service, node_connect_service, require, ServiceContext};
use crate::domain::auth::{Permission, Principal};
use crate::domain::network_gateway::ClientPeer;
use crate::domain::node_tunnel::TunnelStatus;
use crate::domain::topology::{self, AttachedNode, GatewayFacts, TunnelFacts};
use crate::error::ApiError;
use crate::store::TenantScope;
use crate::store::postgres::network_gateways as gateway_store;

/// The network layer of the topology, ready to render.
///
/// A caller needs `network_gateway.read`; the tunnel rows additionally insist on
/// `node.read`, which `node_connect_service::tunnels` checks itself.
pub async fn network_layer(
    ctx: &ServiceContext,
    principal: &Principal,
) -> Result<Value, ApiError> {
    require(principal, Permission::NetworkGatewayRead)?;

    let views = network_gateway_service::list(ctx, principal).await?;
    let mut gateways = Vec::with_capacity(views.len());
    for view in &views {
        gateways.push(gateway_facts(view)?);
    }
    let tunnels = node_connect_service::tunnels(ctx, principal).await?;
    let tunnels: Vec<TunnelFacts> = tunnels.iter().map(tunnel_facts).collect();
    let peers = client_peers(ctx, principal, &gateways).await?;

    let layer = topology::network_layer(&gateways, &tunnels, &peers, Utc::now());
    serde_json::to_value(layer).map_err(|error| {
        ApiError::internal(format!("The network layer cannot be rendered: {error}"))
    })
}

/// Every client profile of every gateway in the caller's data center.
///
/// Revoked and expired rows are included on purpose: the layer greys them out, and a
/// profile that disappears looks like one that was never issued.
async fn client_peers(
    ctx: &ServiceContext,
    principal: &Principal,
    gateways: &[GatewayFacts],
) -> Result<Vec<ClientPeer>, ApiError> {
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let mut peers = Vec::new();
    for gateway in gateways {
        let mut rows = gateway_store::client_peers(&mut scope, gateway.id)
            .await
            .map_err(ApiError::from)?;
        peers.append(&mut rows);
    }
    scope.commit().await.map_err(ApiError::from)?;
    Ok(peers)
}

/// One gateway view as the layer needs it.
///
/// Only the id is required: a view row without one cannot be placed, and silently
/// dropping it would draw a picture that is missing a gateway. Every other field has a
/// meaningful empty value, so a view that gains or loses a column cannot break the page.
fn gateway_facts(view: &Value) -> Result<GatewayFacts, ApiError> {
    let id = view
        .get("id")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<Uuid>().ok())
        .ok_or_else(|| ApiError::internal("A network gateway view has no id."))?;
    let node_id = view
        .get("node_id")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<Uuid>().ok());
    let mut nodes = Vec::new();
    for node in view
        .get("nodes")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        if let Some(node) = attached_node(node) {
            nodes.push(node);
        }
    }
    Ok(GatewayFacts {
        id,
        name: text(view, "name"),
        is_hub: view.get("is_hub").and_then(Value::as_bool).unwrap_or(false),
        status: text(view, "status"),
        site_id: view
            .get("site_id")
            .and_then(Value::as_str)
            .and_then(|value| value.parse::<Uuid>().ok()),
        overlay_cidr: text(view, "overlay_cidr"),
        overlay_ip: text(view, "overlay_ip"),
        public_endpoint: optional_text(view, "public_endpoint"),
        lan_cidrs: view
            .get("lan_cidrs")
            .and_then(Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default(),
        node_id,
        uplink: uplink_facts(view.get("tunnel"), node_id),
        nodes,
    })
}

/// One node of a gateway's view.
fn attached_node(node: &Value) -> Option<AttachedNode> {
    let id = node
        .get("id")
        .and_then(Value::as_str)
        .and_then(|value| value.parse::<Uuid>().ok())?;
    Some(AttachedNode {
        id,
        name: text(node, "name"),
        display_name: text(node, "display_name"),
        role: text(node, "role"),
        attach: text(node, "attach"),
        dial_direction: text(node, "dial_direction"),
        overlay_ip: optional_text(node, "overlay_ip"),
        lan_address: optional_text(node, "lan_address"),
        tunnel_state: text(node, "tunnel_state"),
    })
}

/// The gateway's own tunnel as its view reports it; the node id makes it joinable.
fn uplink_facts(tunnel: Option<&Value>, node_id: Option<Uuid>) -> Option<TunnelFacts> {
    let tunnel = tunnel?;
    let node_id = node_id?;
    Some(TunnelFacts {
        node_id,
        state: text(tunnel, "state"),
        handshake_age_seconds: tunnel.get("handshake_age_seconds").and_then(Value::as_i64),
        rx_bytes: tunnel.get("rx_bytes").and_then(Value::as_i64).unwrap_or(0),
        tx_bytes: tunnel.get("tx_bytes").and_then(Value::as_i64).unwrap_or(0),
        endpoint: optional_text(tunnel, "endpoint"),
        exit_ip: optional_text(tunnel, "exit_ip"),
    })
}

/// One node's tunnel row as the layer needs it.
fn tunnel_facts(tunnel: &TunnelStatus) -> TunnelFacts {
    TunnelFacts {
        node_id: tunnel.node_id,
        state: tunnel.state.clone(),
        handshake_age_seconds: tunnel.handshake_age_seconds,
        rx_bytes: tunnel.rx_bytes,
        tx_bytes: tunnel.tx_bytes,
        endpoint: tunnel.endpoint.clone(),
        exit_ip: tunnel.exit_ip.clone(),
    }
}

/// A required string field, empty when the view did not send it.
fn text(value: &Value, key: &str) -> String {
    value
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// An optional string field; `null` and a missing key both read as `None`.
fn optional_text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn view() -> Value {
        json!({
            "id": "11111111-1111-4111-8111-111111111111",
            "name": "hub",
            "is_hub": true,
            "status": "online",
            "site_id": null,
            "overlay_cidr": "10.77.0.0/24",
            "overlay_ip": "10.77.0.1",
            "public_endpoint": null,
            "node_id": null,
            "lan_cidrs": ["192.168.55.0/24"],
            "tunnel": null,
            "nodes": [
                {
                    "id": "22222222-2222-4222-8222-222222222222",
                    "name": "nbt-a",
                    "display_name": "Build box",
                    "role": "sandbox",
                    "attach": "wireguard",
                    "dial_direction": "node_dials",
                    "overlay_ip": "10.77.0.11",
                    "lan_address": null,
                    "tunnel_state": "up",
                }
            ],
        })
    }

    #[test]
    fn a_view_becomes_gateway_facts() {
        let facts = gateway_facts(&view()).expect("facts");
        assert!(facts.is_hub);
        assert_eq!(facts.name, "hub");
        assert_eq!(facts.lan_cidrs, vec!["192.168.55.0/24".to_string()]);
        assert_eq!(facts.nodes.len(), 1);
        assert_eq!(facts.nodes[0].display_name, "Build box");
        assert_eq!(facts.nodes[0].attach, "wireguard");
        assert_eq!(facts.uplink, None);
    }

    #[test]
    fn a_gateway_view_without_an_id_is_an_error_not_a_gap() {
        let mut broken = view();
        broken["id"] = json!(null);
        assert!(gateway_facts(&broken).is_err());
    }

    #[test]
    fn a_missing_optional_field_does_not_break_the_page() {
        let mut sparse = view();
        sparse["nodes"][0]["lan_address"] = json!(null);
        sparse["nodes"][0].as_object_mut().expect("an object").remove("role");
        let facts = gateway_facts(&sparse).expect("facts");
        assert_eq!(facts.nodes[0].lan_address, None);
        assert_eq!(facts.nodes[0].role, "");
    }

    #[test]
    fn a_gateway_tunnel_joins_its_node() {
        let mut with_tunnel = view();
        with_tunnel["node_id"] = json!("33333333-3333-4333-8333-333333333333");
        with_tunnel["tunnel"] = json!({
            "state": "up",
            "handshake_age_seconds": 12,
            "rx_bytes": 100,
            "tx_bytes": 200,
            "endpoint": "198.51.100.7:51820",
        });
        let facts = gateway_facts(&with_tunnel).expect("facts");
        let uplink = facts.uplink.expect("an uplink");
        assert_eq!(uplink.state, "up");
        assert_eq!(uplink.rx_bytes, 100);
        assert_eq!(uplink.node_id, facts.node_id.expect("a machine"));
    }

    #[test]
    fn a_tunnel_row_carries_its_numbers() {
        let status = TunnelStatus {
            node_id: Uuid::new_v4(),
            node_name: "nbt-a".into(),
            state: "stale".into(),
            handshake_age_seconds: Some(900),
            rx_bytes: 5,
            tx_bytes: 6,
            endpoint: None,
            exit_ip: Some("203.0.113.9".into()),
            exit_ip_age_seconds: Some(10),
        };
        let facts = tunnel_facts(&status);
        assert_eq!(facts.state, "stale");
        assert_eq!(facts.handshake_age_seconds, Some(900));
        assert_eq!(facts.exit_ip.as_deref(), Some("203.0.113.9"));
    }
}
