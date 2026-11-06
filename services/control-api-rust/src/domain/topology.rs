//! The network layer of the topology: gateways, tunnels, LAN attachments and client peers.
//!
//! The static cluster graph answers "what is placed where". This layer answers the
//! question an operator asks when a sandbox cannot be reached: which gateway hubs which
//! node, over which tunnel, with which handshake and how many bytes, and which machines
//! sit on a LAN behind it. It is the picture `wg show` draws on the gateway machines,
//! assembled from the rows the control plane already keeps.
//!
//! Everything here is pure. The service fetches the gateway views and the tunnel rows and
//! hands them over; this module decides cardinality, ordering and what an edge is called,
//! so a unit test can pin the shape without a database.
//!
//! Two properties matter:
//!
//! 1. **Bytes and handshakes come from the tunnel rows, never from the graph.** The same
//!    numbers the nodes page shows are the numbers here; a second derivation would drift.
//! 2. **A machine that runs a gateway is one card.** It appears as its gateway, not again
//!    as a node of its parent, because a card that stands for two things is one thing too
//!    many when an operator clicks it.

use chrono::{DateTime, Utc};
use serde::Serialize;
use uuid::Uuid;

use super::network_gateway::ClientPeer;

/// One node attached to a gateway, as the gateway's view reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedNode {
    /// The node row's id.
    pub id: Uuid,
    /// The machine's own name, the one its tunnel uses.
    pub name: String,
    /// The label an operator gave it; falls back to `name` when empty.
    pub display_name: String,
    /// `sandbox`, `model`, `gateway` or `all`.
    pub role: String,
    /// `wireguard` or `lan`.
    pub attach: String,
    /// `node_dials` or `gateway_dials`.
    pub dial_direction: String,
    /// The node's address in the gateway's overlay.
    pub overlay_ip: Option<String>,
    /// The node's address on the gateway's LAN, when it has one.
    pub lan_address: Option<String>,
    /// The tunnel state as the gateway's view last saw it.
    pub tunnel_state: String,
}

/// One network gateway and the nodes it hubs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GatewayFacts {
    /// The gateway row's id.
    pub id: Uuid,
    /// `hub` for the control plane, the operator's label otherwise.
    pub name: String,
    /// Whether this is the control plane's own hub row.
    pub is_hub: bool,
    /// `online`, `offline`, `degraded` or `unknown`.
    pub status: String,
    /// The site the gateway stands at; `None` for the hub.
    pub site_id: Option<Uuid>,
    /// The `/24` it owns in the overlay.
    pub overlay_cidr: String,
    /// Its own address in that `/24`, `.1`.
    pub overlay_ip: String,
    /// The host other nodes dial, when it is reachable inward.
    pub public_endpoint: Option<String>,
    /// The LANs behind it.
    pub lan_cidrs: Vec<String>,
    /// The node that runs it; `None` for the hub.
    pub node_id: Option<Uuid>,
    /// The gateway's own tunnel to its parent, as the view reports it.
    pub uplink: Option<TunnelFacts>,
    /// The nodes it hubs.
    pub nodes: Vec<AttachedNode>,
}

/// One node's tunnel, as the node's own row reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelFacts {
    /// The node the tunnel belongs to.
    pub node_id: Uuid,
    /// `up`, `stale`, `down` or `unknown`.
    pub state: String,
    /// Seconds since the last handshake, when there was one.
    pub handshake_age_seconds: Option<i64>,
    /// Bytes the hub received from the node.
    pub rx_bytes: i64,
    /// Bytes the hub sent to the node.
    pub tx_bytes: i64,
    /// The address the hub last saw the node at.
    pub endpoint: Option<String>,
    /// The exit address the node reported, when it has one.
    pub exit_ip: Option<String>,
}

/// The name of the layer in the answer.
pub const LAYER: &str = "network";

/// One card of the network layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkNode {
    /// Layer-wide unique id: `gw:<uuid>`, `node:<uuid>` or `client:<uuid>`.
    pub id: String,
    /// `hub`, `gateway`, `node` or `client`.
    pub kind: &'static str,
    /// The stored name (the machine name for a node).
    pub name: String,
    /// The label a card shows.
    pub display_name: String,
    /// `sandbox`, `model`, `gateway` or `all` for a node; the card's own kind otherwise.
    pub role: String,
    /// `online`, `up`, `stale`, `down`, `unknown`, `active`, `revoked` or `expired`.
    pub status: String,
    /// `wireguard` or `lan` for a node, absent for a gateway card.
    pub attach: Option<String>,
    /// The overlay address, when the row has one.
    pub overlay_ip: Option<String>,
    /// The address on the gateway's LAN, when the node has one.
    pub lan_address: Option<String>,
    /// The gateway's `/24`; absent for node and client cards.
    pub overlay_cidr: Option<String>,
    /// The site a gateway stands at.
    pub site_id: Option<String>,
    /// The gateway a node or client belongs to.
    pub gateway_id: Option<String>,
    /// The address the node's traffic leaves through, when it measured one.
    pub exit_ip: Option<String>,
    /// The address the hub last saw the node at.
    pub endpoint: Option<String>,
}

/// One connection of the network layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkEdge {
    /// Stable id, `kind:from>to`.
    pub id: String,
    /// `tunnel`, `lan` or `peer`.
    pub kind: &'static str,
    /// The gateway card the edge starts at.
    pub from: String,
    /// The card it ends at.
    pub to: String,
    /// The tunnel state; absent on a LAN or peer edge.
    pub state: Option<String>,
    /// `node_dials` or `gateway_dials`, when the attachment has a tunnel.
    pub direction: Option<String>,
    /// Seconds since the last handshake.
    pub handshake_age_seconds: Option<i64>,
    /// Bytes received by the gateway from the node.
    pub rx_bytes: Option<i64>,
    /// Bytes sent by the gateway to the node.
    pub tx_bytes: Option<i64>,
    /// The address the gateway last saw the node at.
    pub endpoint: Option<String>,
    /// The node's address on the gateway's LAN.
    pub lan_address: Option<String>,
}

/// One client peer of the network layer, as its own row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ClientPeerRow {
    /// The peer row's id.
    pub id: String,
    /// The gateway the profile belongs to.
    pub gateway_id: String,
    /// The person the profile is for.
    pub name: String,
    /// The address the profile gets in the overlay.
    pub overlay_ip: String,
    /// `active`, `revoked` or `expired`.
    pub state: String,
    /// When the profile stops working.
    pub expires_at: DateTime<Utc>,
}

/// The counts a header row shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct NetworkSummary {
    /// Every gateway, the hub included.
    pub gateways: usize,
    /// The hubs (today exactly one).
    pub hubs: usize,
    /// Every attached machine, the machines that run gateways excluded.
    pub nodes: usize,
    /// Nodes without a tunnel, in a gateway's LAN.
    pub lan_nodes: usize,
    /// Every client profile, revoked and expired ones included.
    pub client_peers: usize,
    /// Profiles that may still be used.
    pub active_client_peers: usize,
    /// Tunnel edges whose last handshake is young.
    pub tunnels_up: usize,
    /// Tunnel edges whose last handshake is old but not gone.
    pub tunnels_stale: usize,
    /// Tunnel edges that are down.
    pub tunnels_down: usize,
    /// Tunnel edges whose state nobody reported yet.
    pub tunnels_unknown: usize,
}

/// The network layer: cards, edges, client peers and the counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetworkLayer {
    /// Always `network`; the console switches on it.
    pub layer: &'static str,
    /// When the answer was assembled.
    pub generated_at: DateTime<Utc>,
    /// The cards.
    pub nodes: Vec<NetworkNode>,
    /// The connections.
    pub edges: Vec<NetworkEdge>,
    /// The personal profiles, greyed out when revoked or expired.
    pub client_peers: Vec<ClientPeerRow>,
    /// The counts.
    pub summary: NetworkSummary,
}

/// The layer-wide id of a gateway card.
pub fn gateway_key(id: Uuid) -> String {
    format!("gw:{id}")
}

/// The layer-wide id of a node card.
pub fn node_key(id: Uuid) -> String {
    format!("node:{id}")
}

/// The layer-wide id of a client card.
pub fn client_key(id: Uuid) -> String {
    format!("client:{id}")
}

/// The rank a card kind sorts by, so the hub is always first and a client always last.
fn kind_rank(kind: &str) -> u8 {
    match kind {
        "hub" => 0,
        "gateway" => 1,
        "node" => 2,
        _ => 3,
    }
}

/// The label a card shows: the operator's label, else the machine name, else the id.
fn label(display_name: &str, name: &str) -> String {
    let display = display_name.trim();
    if !display.is_empty() {
        return display.to_string();
    }
    let name = name.trim();
    if !name.is_empty() {
        return name.to_string();
    }
    "unnamed".to_string()
}

/// The gateway a gateway's own machine belongs to.
///
/// The parent is the gateway whose attached nodes contain the machine. When no gateway
/// claims it — a row that was moved mid-flight — the hub is the answer, because every
/// non-hub tunnel ends there. A hub has no parent.
fn parent_of(gateway: &GatewayFacts, gateways: &[GatewayFacts], hub: Option<Uuid>) -> Option<Uuid> {
    let node_id = gateway.node_id?;
    if gateway.is_hub {
        return None;
    }
    gateways
        .iter()
        .find(|other| other.id != gateway.id && other.nodes.iter().any(|node| node.id == node_id))
        .map(|other| other.id)
        .or_else(|| hub.filter(|id| *id != gateway.id))
}

/// The node row of a gateway's machine in its parent's list, for direction and LAN address.
fn uplink_row<'a>(parent: &'a GatewayFacts, node_id: Uuid) -> Option<&'a AttachedNode> {
    parent.nodes.iter().find(|node| node.id == node_id)
}

/// The tunnel facts of one node, preferring the node's own row over the view's copy.
fn tunnel_of<'a>(
    tunnels: &'a [TunnelFacts],
    node_id: Uuid,
    uplink: Option<&'a TunnelFacts>,
) -> Option<&'a TunnelFacts> {
    tunnels
        .iter()
        .find(|tunnel| tunnel.node_id == node_id)
        .or(uplink)
}

/// Build the network layer from the gateway views, the tunnel rows and the client peers.
///
/// `now` decides whether a profile is still valid; it is a parameter so a test can pin it.
pub fn network_layer(
    gateways: &[GatewayFacts],
    tunnels: &[TunnelFacts],
    peers: &[ClientPeer],
    now: DateTime<Utc>,
) -> NetworkLayer {
    let hub = gateways.iter().find(|gateway| gateway.is_hub).map(|gateway| gateway.id);
    // A machine that runs a gateway is drawn as that gateway, once.
    let gateway_machine: std::collections::HashMap<Uuid, Uuid> = gateways
        .iter()
        .filter_map(|gateway| gateway.node_id.map(|node_id| (node_id, gateway.id)))
        .collect();

    let mut nodes: Vec<NetworkNode> = Vec::new();
    let mut edges: Vec<NetworkEdge> = Vec::new();

    for gateway in gateways {
        let key = gateway_key(gateway.id);
        let uplink = gateway.node_id.and_then(|node_id| {
            tunnel_of(tunnels, node_id, gateway.uplink.as_ref()).cloned()
        });
        nodes.push(NetworkNode {
            id: key.clone(),
            kind: if gateway.is_hub { "hub" } else { "gateway" },
            name: gateway.name.clone(),
            display_name: label(&gateway.name, &gateway.name),
            role: if gateway.is_hub { "hub".into() } else { "gateway".into() },
            status: gateway.status.clone(),
            attach: None,
            overlay_ip: Some(gateway.overlay_ip.clone()),
            lan_address: None,
            overlay_cidr: Some(gateway.overlay_cidr.clone()),
            site_id: gateway.site_id.map(|id| id.to_string()),
            gateway_id: Some(key.clone()),
            exit_ip: uplink.as_ref().and_then(|facts| facts.exit_ip.clone()),
            endpoint: gateway.public_endpoint.clone(),
        });

        // The gateway's own tunnel to its parent. A LAN-attached gateway has none: it is
        // reached through the parent's LAN, which is a different edge with its own address.
        if let Some(parent_id) = parent_of(gateway, gateways, hub) {
            let row = uplink_row(
                gateways
                    .iter()
                    .find(|other| other.id == parent_id)
                    .unwrap_or(gateway),
                gateway.node_id.unwrap_or(gateway.id),
            );
            let kind = match row.map(|row| row.attach.as_str()) {
                Some("lan") => "lan",
                _ => "tunnel",
            };
            let state = uplink
                .as_ref()
                .map(|facts| facts.state.clone())
                .or_else(|| row.map(|row| row.tunnel_state.clone()));
            edges.push(NetworkEdge {
                id: format!("{kind}:{}>{}", gateway_key(parent_id), key),
                kind,
                from: gateway_key(parent_id),
                to: key.clone(),
                state,
                direction: row.map(|row| row.dial_direction.clone()),
                handshake_age_seconds: uplink
                    .as_ref()
                    .and_then(|facts| facts.handshake_age_seconds),
                rx_bytes: Some(uplink.as_ref().map(|facts| facts.rx_bytes).unwrap_or(0)),
                tx_bytes: Some(uplink.as_ref().map(|facts| facts.tx_bytes).unwrap_or(0)),
                endpoint: uplink.as_ref().and_then(|facts| facts.endpoint.clone()),
                lan_address: row.and_then(|row| row.lan_address.clone()),
            });
        }

        for node in &gateway.nodes {
            if gateway_machine.contains_key(&node.id) {
                continue;
            }
            let key = node_key(node.id);
            let facts = tunnel_of(tunnels, node.id, None);
            let kind = if node.attach == "lan" { "lan" } else { "tunnel" };
            let state = facts
                .map(|facts| facts.state.clone())
                .unwrap_or_else(|| node.tunnel_state.clone());
            nodes.push(NetworkNode {
                id: key.clone(),
                kind: "node",
                name: node.name.clone(),
                display_name: label(&node.display_name, &node.name),
                role: if node.role.is_empty() { "sandbox".into() } else { node.role.clone() },
                status: if kind == "lan" { "lan".into() } else { state.clone() },
                attach: Some(node.attach.clone()),
                overlay_ip: node.overlay_ip.clone(),
                lan_address: node.lan_address.clone(),
                overlay_cidr: None,
                site_id: None,
                gateway_id: Some(gateway_key(gateway.id)),
                exit_ip: facts.and_then(|facts| facts.exit_ip.clone()),
                endpoint: facts.and_then(|facts| facts.endpoint.clone()),
            });
            edges.push(NetworkEdge {
                id: format!("{kind}:{}>{}", gateway_key(gateway.id), key),
                kind,
                from: gateway_key(gateway.id),
                to: key,
                state: (kind == "tunnel").then(|| state.clone()),
                direction: (kind == "tunnel").then(|| node.dial_direction.clone()),
                handshake_age_seconds: facts.and_then(|facts| facts.handshake_age_seconds),
                rx_bytes: (kind == "tunnel").then(|| facts.map(|f| f.rx_bytes).unwrap_or(0)),
                tx_bytes: (kind == "tunnel").then(|| facts.map(|f| f.tx_bytes).unwrap_or(0)),
                endpoint: facts.and_then(|facts| facts.endpoint.clone()),
                lan_address: node.lan_address.clone(),
            });
        }
    }

    let mut peer_rows: Vec<ClientPeerRow> = Vec::new();
    for peer in peers {
        let active = peer.is_active(now);
        let state = if active {
            "active"
        } else if peer.revoked_at.is_some() {
            "revoked"
        } else {
            "expired"
        };
        let key = client_key(peer.id);
        let gateway_id = gateway_key(peer.network_gateway_id);
        nodes.push(NetworkNode {
            id: key.clone(),
            kind: "client",
            name: peer.name.clone(),
            display_name: label(&peer.name, &peer.name),
            role: "client".into(),
            status: state.into(),
            attach: None,
            overlay_ip: Some(peer.overlay_ip.clone()),
            lan_address: None,
            overlay_cidr: None,
            site_id: None,
            gateway_id: Some(gateway_id.clone()),
            exit_ip: None,
            endpoint: None,
        });
        edges.push(NetworkEdge {
            id: format!("peer:{gateway_id}>{key}"),
            kind: "peer",
            from: gateway_id.clone(),
            to: key,
            state: Some(state.into()),
            direction: None,
            handshake_age_seconds: None,
            rx_bytes: None,
            tx_bytes: None,
            endpoint: None,
            lan_address: None,
        });
        peer_rows.push(ClientPeerRow {
            id: peer.id.to_string(),
            gateway_id: gateway_id.clone(),
            name: peer.name.clone(),
            overlay_ip: peer.overlay_ip.clone(),
            state: state.into(),
            expires_at: peer.expires_at,
        });
    }

    // A stable order: the hub first, then by kind, then by label, then by id. Two answers
    // over the same rows are identical, which is what makes a render diff readable.
    nodes.sort_by(|a, b| {
        kind_rank(a.kind)
            .cmp(&kind_rank(b.kind))
            .then_with(|| {
                a.display_name
                    .to_lowercase()
                    .cmp(&b.display_name.to_lowercase())
            })
            .then_with(|| a.id.cmp(&b.id))
    });
    edges.sort_by(|a, b| {
        a.from
            .cmp(&b.from)
            .then_with(|| a.to.cmp(&b.to))
            .then_with(|| a.kind.cmp(b.kind))
    });
    peer_rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });

    let tunnel_edges: Vec<&NetworkEdge> = edges
        .iter()
        .filter(|edge| edge.kind == "tunnel")
        .collect();
    let count_state = |wanted: &str| {
        tunnel_edges
            .iter()
            .filter(|edge| edge.state.as_deref() == Some(wanted))
            .count()
    };
    let summary = NetworkSummary {
        gateways: gateways.len(),
        hubs: gateways.iter().filter(|gateway| gateway.is_hub).count(),
        nodes: nodes.iter().filter(|node| node.kind == "node").count(),
        lan_nodes: nodes
            .iter()
            .filter(|node| node.attach.as_deref() == Some("lan"))
            .count(),
        client_peers: peer_rows.len(),
        active_client_peers: peer_rows.iter().filter(|peer| peer.state == "active").count(),
        tunnels_up: count_state("up"),
        tunnels_stale: count_state("stale"),
        tunnels_down: count_state("down"),
        tunnels_unknown: tunnel_edges.len()
            - count_state("up")
            - count_state("stale")
            - count_state("down"),
    };

    NetworkLayer {
        layer: LAYER,
        generated_at: now,
        nodes,
        edges,
        client_peers: peer_rows,
        summary,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: Uuid, name: &str, attach: &str, state: &str) -> AttachedNode {
        AttachedNode {
            id,
            name: name.into(),
            display_name: name.into(),
            role: "sandbox".into(),
            attach: attach.into(),
            dial_direction: "node_dials".into(),
            overlay_ip: Some(format!("10.77.1.{}", 10 + id.as_u128() % 200)),
            lan_address: (attach == "lan").then(|| "192.168.55.50".to_string()),
            tunnel_state: state.into(),
        }
    }

    fn gateway(id: Uuid, name: &str, is_hub: bool, nodes: Vec<AttachedNode>) -> GatewayFacts {
        GatewayFacts {
            id,
            name: name.into(),
            is_hub,
            status: "online".into(),
            site_id: None,
            overlay_cidr: "10.77.0.0/24".into(),
            overlay_ip: "10.77.0.1".into(),
            public_endpoint: (name != "hub").then(|| "gw.example:51820".to_string()),
            lan_cidrs: vec![],
            node_id: (!is_hub).then(Uuid::new_v4),
            uplink: None,
            nodes,
        }
    }

    fn tunnel(node_id: Uuid, state: &str) -> TunnelFacts {
        TunnelFacts {
            node_id,
            state: state.into(),
            handshake_age_seconds: Some(42),
            rx_bytes: 1200,
            tx_bytes: 3400,
            endpoint: Some("198.51.100.7:51820".into()),
            exit_ip: None,
        }
    }

    fn now() -> DateTime<Utc> {
        DateTime::parse_from_rfc3339("2026-11-06T12:00:00Z")
            .expect("a valid timestamp")
            .with_timezone(&Utc)
    }

    fn peer(id: Uuid, gateway_id: Uuid, name: &str, revoked: bool) -> ClientPeer {
        ClientPeer {
            id,
            environment_id: Uuid::new_v4(),
            network_gateway_id: gateway_id,
            user_id: Uuid::new_v4(),
            name: name.into(),
            wg_public_key: "key".into(),
            overlay_ip: "10.77.0.42".into(),
            expires_at: now() + chrono::Duration::days(30),
            revoked_at: revoked.then(now),
        }
    }

    #[test]
    fn a_hub_and_one_tunnel_node_make_two_cards_and_one_edge() {
        let hub_id = Uuid::new_v4();
        let node_id = Uuid::new_v4();
        let layer = network_layer(
            &[gateway(hub_id, "hub", true, vec![node(node_id, "nbt-a", "wireguard", "up")])],
            &[tunnel(node_id, "up")],
            &[],
            now(),
        );
        assert_eq!(layer.layer, "network");
        assert_eq!(layer.nodes.len(), 2);
        assert_eq!(layer.edges.len(), 1);
        let edge = &layer.edges[0];
        assert_eq!(edge.kind, "tunnel");
        assert_eq!(edge.from, gateway_key(hub_id));
        assert_eq!(edge.to, node_key(node_id));
        assert_eq!(edge.state.as_deref(), Some("up"));
        assert_eq!(edge.handshake_age_seconds, Some(42));
        assert_eq!(edge.rx_bytes, Some(1200));
        assert_eq!(edge.tx_bytes, Some(3400));
        assert_eq!(edge.direction.as_deref(), Some("node_dials"));
        assert_eq!(layer.summary.tunnels_up, 1);
        assert_eq!(layer.summary.hubs, 1);
    }

    #[test]
    fn a_lan_node_has_a_lan_edge_and_no_bytes() {
        let hub_id = Uuid::new_v4();
        let node_id = Uuid::new_v4();
        let layer = network_layer(
            &[gateway(hub_id, "hub", true, vec![node(node_id, "desk", "lan", "unknown")])],
            &[tunnel(node_id, "unknown")],
            &[],
            now(),
        );
        assert_eq!(layer.edges.len(), 1);
        let edge = &layer.edges[0];
        assert_eq!(edge.kind, "lan");
        assert_eq!(edge.state, None);
        assert_eq!(edge.rx_bytes, None);
        assert_eq!(edge.tx_bytes, None);
        assert_eq!(edge.lan_address.as_deref(), Some("192.168.55.50"));
        assert_eq!(layer.summary.lan_nodes, 1);
        assert_eq!(layer.summary.tunnels_unknown, 0);
    }

    #[test]
    fn a_gateway_behind_the_hub_is_one_card_with_an_uplink_tunnel() {
        let hub_id = Uuid::new_v4();
        let gateway_id = Uuid::new_v4();
        let behind = gateway(
            gateway_id,
            "nbt-gw",
            false,
            vec![node(Uuid::new_v4(), "nbt-node-lan", "lan", "unknown")],
        );
        let machine = behind.node_id.expect("a gateway machine");
        let hub = gateway(
            hub_id,
            "hub",
            true,
            vec![node(machine, "nbt-gw-machine", "wireguard", "up")],
        );
        let layer = network_layer(&[hub, behind], &[tunnel(machine, "up")], &[], now());

        // Hub, gateway and the gateway's LAN node; the gateway's machine is not a fourth card.
        assert_eq!(layer.nodes.iter().filter(|node| node.kind == "node").count(), 1);
        assert_eq!(layer.nodes.iter().filter(|node| node.kind == "gateway").count(), 1);
        let uplink = layer
            .edges
            .iter()
            .find(|edge| edge.to == gateway_key(gateway_id))
            .expect("an uplink edge");
        assert_eq!(uplink.from, gateway_key(hub_id));
        assert_eq!(uplink.kind, "tunnel");
        assert_eq!(uplink.rx_bytes, Some(1200));
        assert_eq!(layer.summary.tunnels_up, 1);
    }

    #[test]
    fn a_gateway_that_is_itself_in_the_lan_gets_a_lan_uplink() {
        let hub_id = Uuid::new_v4();
        let gateway_id = Uuid::new_v4();
        let machine_gateway = gateway(gateway_id, "nbt-gw-lan", false, vec![]);
        let machine = machine_gateway.node_id.expect("a gateway machine");
        let hub = gateway(hub_id, "hub", true, vec![node(machine, "nbt-gw-lan", "lan", "unknown")]);
        let layer = network_layer(&[hub, machine_gateway], &[], &[], now());
        let uplink = layer
            .edges
            .iter()
            .find(|edge| edge.to == gateway_key(gateway_id))
            .expect("an uplink edge");
        assert_eq!(uplink.kind, "lan");
        assert_eq!(uplink.lan_address.as_deref(), Some("192.168.55.50"));
    }

    #[test]
    fn a_client_profile_is_a_card_and_a_peer_edge() {
        let hub_id = Uuid::new_v4();
        let active = peer(Uuid::new_v4(), hub_id, "mat", false);
        let revoked = peer(Uuid::new_v4(), hub_id, "old", true);
        let layer = network_layer(
            &[gateway(hub_id, "hub", true, vec![])],
            &[],
            &[active, revoked],
            now(),
        );
        assert_eq!(layer.client_peers.len(), 2);
        assert_eq!(layer.summary.active_client_peers, 1);
        assert_eq!(layer.summary.client_peers, 2);
        let states: Vec<&str> = layer
            .client_peers
            .iter()
            .map(|row| row.state.as_str())
            .collect();
        assert_eq!(states, vec!["active", "revoked"]);
        assert_eq!(layer.edges.iter().filter(|edge| edge.kind == "peer").count(), 2);
        assert_eq!(layer.nodes.iter().filter(|node| node.kind == "client").count(), 2);
    }

    #[test]
    fn an_expired_profile_is_not_active() {
        let hub_id = Uuid::new_v4();
        let mut profile = peer(Uuid::new_v4(), hub_id, "expired", false);
        profile.expires_at = now() - chrono::Duration::days(1);
        let layer = network_layer(&[gateway(hub_id, "hub", true, vec![])], &[], &[profile], now());
        assert_eq!(layer.client_peers[0].state, "expired");
        assert_eq!(layer.summary.active_client_peers, 0);
    }

    #[test]
    fn the_order_is_the_same_whatever_the_row_order() {
        let hub_id = Uuid::new_v4();
        let a = Uuid::new_v4();
        let b = Uuid::new_v4();
        let nodes = vec![node(a, "zulu", "wireguard", "up"), node(b, "alpha", "wireguard", "down")];
        let first = network_layer(
            &[gateway(hub_id, "hub", true, nodes.clone())],
            &[tunnel(a, "up"), tunnel(b, "down")],
            &[],
            now(),
        );
        let second = network_layer(
            &[gateway(hub_id, "hub", true, nodes.into_iter().rev().collect())],
            &[tunnel(b, "down"), tunnel(a, "up")],
            &[],
            now(),
        );
        assert_eq!(first.nodes, second.nodes);
        assert_eq!(first.edges, second.edges);
        let labels: Vec<&str> = first.nodes.iter().map(|node| node.display_name.as_str()).collect();
        assert_eq!(labels, vec!["hub", "alpha", "zulu"]);
        assert_eq!(first.summary.tunnels_down, 1);
    }

    #[test]
    fn an_empty_installation_is_an_empty_layer() {
        let layer = network_layer(&[], &[], &[], now());
        assert!(layer.nodes.is_empty());
        assert!(layer.edges.is_empty());
        assert!(layer.client_peers.is_empty());
        assert_eq!(layer.summary.gateways, 0);
        assert_eq!(layer.summary.tunnels_up, 0);
    }

    #[test]
    fn a_gateway_without_a_parent_draws_no_uplink_edge() {
        let orphan = gateway(Uuid::new_v4(), "lonely", false, vec![]);
        let layer = network_layer(&[orphan], &[], &[], now());
        assert_eq!(layer.nodes.len(), 1);
        assert!(layer.edges.is_empty());
        assert_eq!(layer.nodes[0].kind, "gateway");
    }
}
