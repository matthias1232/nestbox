//! The WireGuard tunnel of a joined node as the hub sees it, and the request to
//! connect a machine by its address (ADR 0057).
//!
//! The hub writes `wg show <if> dump` to a file every few seconds; this module
//! turns that text into a state per node. Pure, so the parsing is a unit test.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use super::node::{DialDirection, NodeAttachment, NodeRole};

/// The hub talks to a node whose last handshake is younger than this (seconds).
pub const TUNNEL_UP_SECONDS: i64 = 180;

/// The marker `apply.sh` replaces with the private key the node made itself.
///
/// The control plane never sees that key, so it renders the tunnel around a placeholder
/// instead of a value (ADR 0072, section 3).
pub const PRIVATE_KEY_PLACEHOLDER: &str = "__NB_PRIVATE_KEY__";

/// The UDP port a node listens on when its gateway dials it and nothing else says otherwise.
pub const DEFAULT_WG_PORT: u16 = 51820;

/// Everything a node's tunnel and its package are rendered from (ADR 0072).
///
/// The install path is deliberately absent: script, cloud-init, rented machine and
/// "connect by IP" all build this value from the same fields, so they cannot drift apart.
#[derive(Debug, Clone)]
pub struct InstallPlan<'a> {
    /// What the node is for; decides the compose profiles it starts.
    pub role: NodeRole,
    /// Whether the node has a tunnel at all.
    pub attach: NodeAttachment,
    /// Who opens the WireGuard connection.
    pub direction: DialDirection,
    /// The node's own address in the overlay.
    pub node_overlay_ip: &'a str,
    /// The gateway's address in its own `/24` (the hub is `10.77.0.1`).
    pub gateway_overlay_ip: &'a str,
    /// The control plane's address inside the overlay, reachable through the gateway.
    pub hub_ip: &'a str,
    /// The public half of the gateway's WireGuard key.
    pub gateway_public_key: &'a str,
    /// `host:port` the node dials when it opens the connection.
    pub gateway_endpoint: Option<&'a str>,
    /// The UDP port the node listens on when the gateway dials it.
    pub listen_port: Option<u16>,
    /// The node's address on its gateway's LAN, when it has one.
    pub lan_address: Option<&'a str>,
    /// The gateway's address in the node's LAN: the route to the hub goes through it.
    pub gateway_lan_ip: Option<&'a str>,
}

impl<'a> InstallPlan<'a> {
    /// The node's `/etc/wireguard/nb0.conf`, or nothing for a LAN-attached node.
    ///
    /// `node_dials` writes `Endpoint` and `PersistentKeepalive` here; `gateway_dials`
    /// writes `ListenPort` instead and leaves the endpoint to the gateway's peer list.
    pub fn wireguard_config(&self) -> Option<String> {
        if !self.attach.uses_tunnel() {
            return None;
        }
        let mut out = String::from("[Interface]\n");
        out.push_str(&format!("Address = {}/32\n", self.node_overlay_ip));
        out.push_str(&format!("PrivateKey = {PRIVATE_KEY_PLACEHOLDER}\n"));
        if self.direction == DialDirection::GatewayDials {
            out.push_str(&format!("ListenPort = {}\n", self.listen_port.unwrap_or(DEFAULT_WG_PORT)));
        }
        out.push_str("\n[Peer]\n");
        out.push_str(&format!("PublicKey = {}\n", self.gateway_public_key));
        // A node reaches its gateway, and through it the control plane. The gateway is the
        // first address in its own /24, so for a hub-attached node both are the same /32.
        let mut allowed = vec![format!("{}/32", self.gateway_overlay_ip)];
        if self.gateway_overlay_ip != self.hub_ip {
            allowed.push(format!("{}/32", self.hub_ip));
        }
        out.push_str(&format!("AllowedIPs = {}\n", allowed.join(", ")));
        if self.direction == DialDirection::NodeDials {
            if let Some(endpoint) = self.gateway_endpoint {
                out.push_str(&format!("Endpoint = {endpoint}\n"));
                out.push_str("PersistentKeepalive = 25\n");
            }
        }
        Some(out)
    }

    /// The compose profiles the node package starts for this role.
    ///
    /// A gateway runs no runner, so it has no profile: only the always-on forwarder to the
    /// control plane comes up (the gateway package of G01 adds its own services later).
    pub fn compose_profiles(&self) -> &'static str {
        match self.role {
            NodeRole::Gateway => "",
            NodeRole::Model => "model",
            NodeRole::Sandbox | NodeRole::All => "sandbox",
        }
    }

    /// The address the runner binds to: the overlay, or the LAN address of a LAN node.
    pub fn bind_address(&self) -> Option<&'a str> {
        if self.attach.uses_tunnel() {
            Some(self.node_overlay_ip)
        } else {
            self.lan_address
        }
    }

    /// The route a LAN-attached node adds towards the control plane, when it has one.
    pub fn lan_route(&self) -> Option<String> {
        if self.attach.uses_tunnel() {
            return None;
        }
        self.gateway_lan_ip
            .map(|gateway| format!("{} via {}", self.hub_ip, gateway))
    }
}


/// The hub thinks a node is still reachable for this long (seconds).
pub const TUNNEL_STALE_SECONDS: i64 = 600;

/// The tunnel of one node.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct TunnelStatus {
    /// The node.
    pub node_id: Uuid,
    /// The node's name.
    pub node_name: String,
    /// `up`, `stale`, `down` or `unknown`.
    pub state: String,
    /// Seconds since the last handshake, when there was one.
    pub handshake_age_seconds: Option<i64>,
    /// Bytes received by the hub from the node.
    pub rx_bytes: i64,
    /// Bytes sent by the hub to the node.
    pub tx_bytes: i64,
    /// The node's address as the hub sees it.
    pub endpoint: Option<String>,
    /// The exit address the node measured and reported, when it has one. The node measures it,
    /// never the browser: only the machine knows where its own traffic leaves (G09).
    pub exit_ip: Option<String>,
    /// Seconds since the node measured `exit_ip`.
    pub exit_ip_age_seconds: Option<i64>,
}

/// One peer line of `wg show <if> dump`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WgPeer {
    /// The peer's public key (base64).
    pub public_key: String,
    /// The endpoint the hub last saw, when it saw one.
    pub endpoint: Option<String>,
    /// Unix time of the last handshake (`0` = never).
    pub latest_handshake: i64,
    /// Bytes the hub received from the peer.
    pub rx_bytes: i64,
    /// Bytes the hub sent to the peer.
    pub tx_bytes: i64,
}

/// The user the node's SSH key logs in as (ADR 0072).
///
/// It is not the sandbox user: a node is administered as `nestbox-admin`, which has sudo
/// and only an `authorized_keys` file, never a password.
pub const NODE_ADMIN_USER: &str = "nestbox-admin";

/// How a caller can reach one node (ADR 0072, section 3).
///
/// The access answer names up to three ways, and every way carries literal commands an
/// operator can paste: the API does not describe how to build a command, it writes it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct NodeAccess {
    pub node_id: Uuid,
    pub node_name: String,
    /// The user every command logs in as.
    pub ssh_user: String,
    /// The gateway the node belongs to; `None` when the installation has no hub row yet.
    pub gateway: Option<AccessGateway>,
    /// Ordered `via_gateway`, `overlay`, `lan`; a node without a way has an empty list.
    pub ways: Vec<AccessWay>,
    /// Ports a gateway forwards to this node, when any were asked for.
    pub port_maps: Vec<AccessPortMap>,
}

/// The gateway a node's ways run through, in the shape the Access tab reads.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AccessGateway {
    pub id: Uuid,
    pub name: String,
    pub is_hub: bool,
    /// `host` an operator dials, without a port; `None` when the gateway is only inward.
    pub endpoint: Option<String>,
    pub overlay_ip: String,
    /// The `/24` the gateway owns; the hub's row names `10.77.0.0/24`.
    pub overlay_cidr: String,
}

/// One gateway port that leads to this node.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AccessPortMap {
    pub public_port: i32,
    /// The port on the node's own address.
    pub target_port: i32,
    pub protocol: String,
    pub purpose: String,
    pub label: Option<String>,
    /// `host:port` on the gateway, when it has a public endpoint.
    pub dial: Option<String>,
}

/// One way to reach a node.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct AccessWay {
    /// `via_gateway`, `overlay` or `lan`.
    pub kind: String,
    /// The address the way uses, when there is one.
    pub address: Option<String>,
    /// Commands to run verbatim, in order.
    pub commands: Vec<String>,
    /// One sentence explaining what this way needs.
    pub note: Option<String>,
}

impl NodeAccess {
    /// A node with no reachable way (every tunnel down and no LAN address).
    pub fn none(node_id: Uuid, node_name: impl Into<String>) -> Self {
        Self {
            node_id,
            node_name: node_name.into(),
            ssh_user: NODE_ADMIN_USER.to_string(),
            gateway: None,
            ways: Vec::new(),
            port_maps: Vec::new(),
        }
    }

    /// Whether the answer gives the operator at least one command to run.
    pub fn has_commands(&self) -> bool {
        self.ways.iter().any(|way| !way.commands.is_empty())
    }
}


/// Connect an existing machine by address and SSH credentials. Never stored.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct ConnectNodeRequest {
    /// The node name to create.
    pub node_name: String,
    /// The site the node belongs to.
    pub site_id: Uuid,
    /// Public IP or host name of the machine.
    pub host: String,
    /// SSH port.
    #[serde(default = "default_ssh_port")]
    pub ssh_port: u16,
    /// SSH user.
    #[serde(default = "default_ssh_user")]
    pub ssh_user: String,
    /// One-time password.
    #[serde(default)]
    pub password: Option<String>,
    /// One-time private key text (PEM or OpenSSH).
    #[serde(default)]
    pub private_key: Option<String>,
    /// UDP port the node's WireGuard listens on.
    #[serde(default = "default_wg_port")]
    pub wg_listen_port: u16,
    /// `strict` (everything through the hub) or `exit_local`.
    #[serde(default = "default_lock")]
    pub egress_lock: String,
    /// The network gateway to attach to; absent means the hub, today's behaviour.
    #[serde(default)]
    pub gateway_id: Option<Uuid>,
    /// `wireguard` or `lan`; absent means `wireguard`.
    #[serde(default)]
    pub attach: Option<String>,
    /// `node_dials` or `gateway_dials`; absent keeps the direction the install path had.
    #[serde(default)]
    pub dial_direction: Option<String>,
    /// `via_gateway` or `direct`; absent means `via_gateway`.
    #[serde(default)]
    pub ssh_path: Option<String>,
    /// `sandbox`, `model`, `gateway` or `all`; absent means `sandbox`.
    #[serde(default)]
    pub role: Option<String>,
    /// The machine's address on the gateway LAN, for `attach = lan`.
    #[serde(default)]
    pub lan_address: Option<String>,
}

fn default_ssh_port() -> u16 {
    22
}

fn default_ssh_user() -> String {
    "root".to_string()
}

fn default_wg_port() -> u16 {
    51820
}

fn default_lock() -> String {
    "strict".to_string()
}

/// Parse `wg show <interface> dump` into peers.
///
/// The first line describes the interface and is skipped; every further line is
/// one peer with TAB-separated fields: public key, preshared key, endpoint,
/// allowed IPs, latest handshake, rx, tx, keepalive.
pub fn parse_wg_dump(text: &str) -> Vec<WgPeer> {
    let mut peers = Vec::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 7 {
            continue;
        }
        let endpoint = match fields[2] {
            "(none)" | "" => None,
            value => Some(value.to_string()),
        };
        peers.push(WgPeer {
            public_key: fields[0].to_string(),
            endpoint,
            latest_handshake: fields[4].parse().unwrap_or(0),
            rx_bytes: fields[5].parse().unwrap_or(0),
            tx_bytes: fields[6].parse().unwrap_or(0),
        });
    }
    peers
}

/// The state of one peer at `now` (unix seconds).
pub fn state_of(peer: &WgPeer, now: i64) -> (&'static str, Option<i64>) {
    if peer.latest_handshake == 0 {
        return ("down", None);
    }
    let age = (now - peer.latest_handshake).max(0);
    let state = if age < TUNNEL_UP_SECONDS {
        "up"
    } else if age < TUNNEL_STALE_SECONDS {
        "stale"
    } else {
        "down"
    };
    (state, Some(age))
}

#[cfg(test)]
mod tests {
    use super::*;

    const DUMP: &str = "abcdef\tprivate\t51820\toff\n\
key-one\t(none)\t1.2.3.4:51820\t10.77.1.2/32\t1700000000\t120\t340\t25\n\
key-two\t(none)\t(none)\t10.77.2.2/32\t0\t0\t0\toff\n";

    #[test]
    fn the_interface_line_is_skipped() {
        let peers = parse_wg_dump(DUMP);
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[0].public_key, "key-one");
    }

    #[test]
    fn an_empty_endpoint_is_no_endpoint() {
        let peers = parse_wg_dump(DUMP);
        assert_eq!(peers[0].endpoint.as_deref(), Some("1.2.3.4:51820"));
        // A peer that never answered has no endpoint, written as `(none)` by `wg`.
        assert_eq!(peers[1].endpoint, None);
        assert_eq!(peers[0].rx_bytes, 120);
        assert_eq!(peers[1].tx_bytes, 0);
    }

    #[test]
    fn handshake_age_decides_the_state() {
        let peer = parse_wg_dump(DUMP).remove(0);
        assert_eq!(state_of(&peer, 1_700_000_060).0, "up");
        assert_eq!(state_of(&peer, 1_700_000_400).0, "stale");
        assert_eq!(state_of(&peer, 1_700_001_000).0, "down");
        let never = parse_wg_dump(DUMP).remove(1);
        assert_eq!(state_of(&never, 1_700_000_000), ("down", None));
    }

    fn plan<'a>(
        role: NodeRole,
        attach: NodeAttachment,
        direction: DialDirection,
        gateway_overlay_ip: &'a str,
        gateway_endpoint: Option<&'a str>,
    ) -> InstallPlan<'a> {
        InstallPlan {
            role,
            attach,
            direction,
            node_overlay_ip: "10.77.7.9",
            gateway_overlay_ip,
            hub_ip: "10.77.0.1",
            gateway_public_key: "GATEWAYKEY=",
            gateway_endpoint,
            listen_port: Some(51820),
            lan_address: Some("192.168.10.9"),
            gateway_lan_ip: Some("192.168.10.1"),
        }
    }

    #[test]
    fn the_direction_decides_which_side_writes_the_endpoint() {
        let node_dials = plan(NodeRole::Sandbox, NodeAttachment::Wireguard, DialDirection::NodeDials, "10.77.7.1", Some("203.0.113.7:51821"));
        let text = node_dials.wireguard_config().expect("a tunnel");
        assert!(text.contains("Endpoint = 203.0.113.7:51821"));
        assert!(text.contains("PersistentKeepalive = 25"));
        assert!(!text.contains("ListenPort"));

        let gateway_dials = plan(NodeRole::Sandbox, NodeAttachment::Wireguard, DialDirection::GatewayDials, "10.77.7.1", Some("203.0.113.7:51821"));
        let text = gateway_dials.wireguard_config().expect("a tunnel");
        assert!(text.contains("ListenPort = 51820"));
        assert!(!text.contains("Endpoint"));
        assert!(!text.contains("PersistentKeepalive"));
    }

    #[test]
    fn a_gateway_node_reaches_its_own_slash_24_and_the_hub() {
        let attached = plan(NodeRole::Sandbox, NodeAttachment::Wireguard, DialDirection::NodeDials, "10.77.7.1", Some("gw:51821"));
        assert!(attached.wireguard_config().expect("a tunnel").contains("AllowedIPs = 10.77.7.1/32, 10.77.0.1/32"));
        // A node on the hub needs one /32: its gateway is the control plane.
        let on_hub = plan(NodeRole::Sandbox, NodeAttachment::Wireguard, DialDirection::NodeDials, "10.77.0.1", Some("hub:51821"));
        assert!(on_hub.wireguard_config().expect("a tunnel").contains("AllowedIPs = 10.77.0.1/32\n"));
    }

    #[test]
    fn a_lan_node_has_no_tunnel_and_routes_the_hub_through_its_gateway() {
        let lan = plan(NodeRole::Sandbox, NodeAttachment::Lan, DialDirection::NodeDials, "10.77.7.1", None);
        assert_eq!(lan.wireguard_config(), None);
        assert_eq!(lan.bind_address(), Some("192.168.10.9"));
        assert_eq!(lan.lan_route().as_deref(), Some("10.77.0.1 via 192.168.10.1"));
        // A LAN node without an address cannot bind its runner, and says so by answering nothing.
        let mut without = lan.clone();
        without.lan_address = None;
        assert_eq!(without.bind_address(), None);
    }

    #[test]
    fn the_role_decides_what_the_package_starts() {
        let cases = [
            (NodeRole::Sandbox, "sandbox"),
            (NodeRole::Model, "model"),
            (NodeRole::Gateway, ""),
            (NodeRole::All, "sandbox"),
        ];
        for (role, expected) in cases {
            for path in ["script", "connect"] {
                let mut p = plan(role, NodeAttachment::Wireguard, DialDirection::NodeDials, "10.77.0.1", Some("hub:51821"));
                // The install path is not an input: both paths hand the same plan over.
                if path == "connect" {
                    p.node_overlay_ip = "10.77.0.1";
                }
                assert_eq!(p.compose_profiles(), expected, "{role:?} via {path}");
            }
        }
    }

    #[test]
    fn every_combination_renders_something_the_node_can_apply() {
        for role in [NodeRole::Sandbox, NodeRole::Model, NodeRole::Gateway, NodeRole::All] {
            for attach in [NodeAttachment::Wireguard, NodeAttachment::Lan] {
                for direction in [DialDirection::NodeDials, DialDirection::GatewayDials] {
                    for gateway in ["10.77.0.1", "10.77.7.1"] {
                        for path in ["script", "connect", "cloud-init", "rented"] {
                            let endpoint = if direction == DialDirection::NodeDials { Some("gw.example.com:51821") } else { None };
                            let p = plan(role, attach, direction, gateway, endpoint);
                            match p.wireguard_config() {
                                Some(text) => {
                                    assert!(text.contains("PrivateKey = __NB_PRIVATE_KEY__"), "{role:?} {attach:?} {direction:?} {gateway} {path}");
                                    assert!(text.contains(&format!("Address = {}/32", p.node_overlay_ip)));
                                }
                                None => assert_eq!(attach, NodeAttachment::Lan),
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn an_access_answer_without_a_way_has_no_command() {
        let access = NodeAccess::none(Uuid::nil(), "gpu-07");
        assert!(!access.has_commands());
        let mut with_one = access.clone();
        with_one.ways.push(AccessWay {
            kind: "via_gateway".into(),
            address: Some("10.77.7.9".into()),
            commands: vec!["ssh -J admin@gw admin@10.77.7.9".into()],
            note: None,
        });
        assert!(with_one.has_commands());
    }
}
