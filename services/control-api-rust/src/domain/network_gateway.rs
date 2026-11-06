//! A network gateway: a node that hubs its own nodes over its own overlay (ADR 0072).
//!
//! The old `gateways` table is the NVIDIA OpenShell gateway and is a different thing.
//! Everything in this module answers the new question: where do a node's tunnel, its
//! LAN and its peers come together.
//!
//! Validation lives here rather than in the handler so a bad CIDR or a port of `0` is
//! refused by a pure function that a unit test can reach without a database.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// The health of a network gateway, as the last refresh saw it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum NetworkGatewayStatus {
    Online,
    Offline,
    Degraded,
    Unknown,
}

impl NetworkGatewayStatus {
    /// The wire spelling stored in `network_gateways.status`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Offline => "offline",
            Self::Degraded => "degraded",
            Self::Unknown => "unknown",
        }
    }

    /// Parse the stored spelling; an unknown value reads as `unknown`.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "online" => Self::Online,
            "offline" => Self::Offline,
            "degraded" => Self::Degraded,
            "unknown" => Self::Unknown,
            _ => return None,
        })
    }
}

/// A network gateway as stored and returned.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct NetworkGateway {
    pub id: Uuid,
    pub environment_id: Uuid,
    /// Where the gateway stands; `None` for the hub, which is not tied to a site.
    pub site_id: Option<Uuid>,
    /// The node that runs it; `None` for the hub, whose runner is the control plane.
    pub node_id: Option<Uuid>,
    pub name: String,
    /// One `/24`, allocated from `overlay_site_seq`.
    pub overlay_cidr: String,
    /// The gateway's address inside `overlay_cidr`, `.1`.
    pub overlay_ip: String,
    /// Public half of the WireGuard key. The private half never leaves the gateway.
    pub wg_public_key: Option<String>,
    pub wg_listen_port: i32,
    /// Host other nodes dial; empty when the gateway is only reachable inward.
    pub public_endpoint: Option<String>,
    /// LANs behind the gateway, in CIDR notation.
    pub lan_cidrs: Vec<String>,
    pub status: NetworkGatewayStatus,
    pub last_seen_at: Option<DateTime<Utc>>,
    pub created_at: DateTime<Utc>,
}

impl NetworkGateway {
    /// Whether this is the control plane's hub row.
    pub fn is_hub(&self) -> bool {
        self.node_id.is_none()
    }
}

/// One person's WireGuard client profile for one gateway.
///
/// The private key exists once in the download answer and is never stored (ADR 0024).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ClientPeer {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub network_gateway_id: Uuid,
    pub user_id: Uuid,
    pub name: String,
    pub wg_public_key: String,
    pub overlay_ip: String,
    pub expires_at: DateTime<Utc>,
    pub revoked_at: Option<DateTime<Utc>>,
}

impl ClientPeer {
    /// Whether the peer may still be used at `now`: not revoked and not expired.
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at > now
    }
}

/// The first and last public port a gateway hands out for its port maps (ADR 0072).
///
/// The range is separate from a node's sandbox pool (22000-22999), so a map can never be
/// confused with a port the node itself publishes.
pub const PORT_MAP_FIRST: i32 = 23000;
/// See [`PORT_MAP_FIRST`].
pub const PORT_MAP_LAST: i32 = 23999;

/// A public port on a gateway that forwards to one node or sandbox behind it.
///
/// The gateway renders its DNAT and FORWARD rules from these rows; nothing is published on
/// the node, which has no public address of its own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct PortMap {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub network_gateway_id: Uuid,
    pub node_id: Uuid,
    /// Set for a sandbox port, `None` for the node's own SSH port.
    pub sandbox_id: Option<Uuid>,
    pub public_port: i32,
    pub target_port: i32,
    /// `tcp` or `udp`.
    pub protocol: String,
    /// `ssh`, `sandbox` or `custom`.
    pub purpose: String,
    pub label: Option<String>,
    pub created_at: DateTime<Utc>,
}

impl PortMap {
    /// The `host:port` an operator dials when the gateway has a public endpoint.
    pub fn dial(&self, gateway_endpoint: Option<&str>) -> Option<String> {
        gateway_endpoint
            .map(|host| format!("{host}:{}", self.public_port))
    }
}

/// What a caller may ask a gateway to map.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortMapPurpose {
    Ssh,
    Sandbox,
    Custom,
}

impl PortMapPurpose {
    /// The wire spelling stored in `gateway_port_maps.purpose`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ssh => "ssh",
            Self::Sandbox => "sandbox",
            Self::Custom => "custom",
        }
    }

    /// Parse the stored spelling.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "ssh" => Self::Ssh,
            "sandbox" => Self::Sandbox,
            "custom" => Self::Custom,
            _ => return None,
        })
    }
}

/// What a caller asks for when creating a gateway. The service allocates the CIDR and
/// address; a request that names its own is still validated so a mismatch is caught early.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct NewNetworkGateway {
    pub name: String,
    pub site_id: Option<Uuid>,
    pub overlay_cidr: String,
    pub overlay_ip: String,
    #[serde(default)]
    pub wg_public_key: Option<String>,
    #[serde(default = "default_wg_port")]
    pub wg_listen_port: i32,
    #[serde(default)]
    pub public_endpoint: Option<String>,
    #[serde(default)]
    pub lan_cidrs: Vec<String>,
}

fn default_wg_port() -> i32 {
    51821
}

/// The control plane's own overlay. It is the same network in every data center, so the hub's
/// `/24` repeats by design (migration 0092).
pub const HUB_OVERLAY_CIDR: &str = "10.77.0.0/24";
/// The hub's address inside that overlay.
pub const HUB_OVERLAY_IP: &str = "10.77.0.1";
/// The UDP port the hub's WireGuard listens on.
pub const HUB_WG_PORT: i32 = 51821;

impl NewNetworkGateway {
    /// The row a new data center gets, so that it has a hub to put nodes in.
    ///
    /// A data center without this row cannot accept a node, cannot map a port and cannot
    /// answer an access question, so every path that creates one writes it in the same
    /// transaction.
    pub fn hub() -> Self {
        Self {
            name: "hub".into(),
            site_id: None,
            overlay_cidr: HUB_OVERLAY_CIDR.into(),
            overlay_ip: HUB_OVERLAY_IP.into(),
            wg_public_key: None,
            wg_listen_port: HUB_WG_PORT,
            public_endpoint: None,
            lan_cidrs: Vec::new(),
        }
    }

    /// Refuse a gateway that could not work, with a sentence naming the field.
    pub fn validate(&self) -> Result<(), String> {
        validate_name(&self.name)?;
        validate_overlay(&self.overlay_cidr, &self.overlay_ip)?;
        if let Some(key) = &self.wg_public_key {
            validate_wg_key(key)?;
        }
        if !(1..=65535).contains(&self.wg_listen_port) {
            return Err("wg_listen_port must be between 1 and 65535.".into());
        }
        if let Some(endpoint) = &self.public_endpoint {
            validate_endpoint(endpoint)?;
        }
        for cidr in &self.lan_cidrs {
            validate_ipv4_cidr(cidr)?;
        }
        Ok(())
    }
}

/// The name rules shared by the gateway and its client profiles.
pub fn validate_name(name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("A name is required.".into());
    }
    if name.len() > 63 {
        return Err("A name is at most 63 characters.".into());
    }
    let valid = name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .last()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
    if !valid {
        return Err("A name is lowercase letters, digits and hyphens, and starts and ends with a letter or digit.".into());
    }
    Ok(())
}

/// Validate a gateway's `/24` and its `.1` address.
pub fn validate_overlay(cidr: &str, ip: &str) -> Result<(), String> {
    let (network, prefix) = parse_ipv4_cidr(cidr)?;
    if prefix != 24 {
        return Err("A gateway owns exactly one /24.".into());
    }
    if network.octets()[3] != 0 {
        return Err("A gateway network must start at .0.".into());
    }
    let address: std::net::Ipv4Addr = ip
        .trim()
        .parse()
        .map_err(|_| "overlay_ip is not an IPv4 address.".to_string())?;
    if address.octets()[..3] != network.octets()[..3] {
        return Err("overlay_ip is outside overlay_cidr.".into());
    }
    if address.octets()[3] != 1 {
        return Err("The gateway is .1 in its own network.".into());
    }
    Ok(())
}

/// Validate a CIDR that is not necessarily a `/24` (a gateway LAN, for example).
pub fn validate_ipv4_cidr(value: &str) -> Result<(), String> {
    parse_ipv4_cidr(value).map(|_| ())
}

fn parse_ipv4_cidr(value: &str) -> Result<(std::net::Ipv4Addr, u8), String> {
    let (address, prefix) = value
        .trim()
        .split_once('/')
        .ok_or_else(|| "A CIDR is written as address/prefix.".to_string())?;
    let address: std::net::Ipv4Addr = address
        .parse()
        .map_err(|_| "That is not an IPv4 address.".to_string())?;
    let prefix: u8 = prefix
        .parse()
        .map_err(|_| "That is not a prefix length.".to_string())?;
    if prefix > 32 {
        return Err("An IPv4 prefix is at most 32.".into());
    }
    Ok((address, prefix))
}

/// A WireGuard public key is 32 bytes in base64: 44 characters ending in `=`.
pub fn validate_wg_key(key: &str) -> Result<(), String> {
    let key = key.trim();
    if key.len() != 44 || !key.ends_with('=') {
        return Err("That is not a WireGuard public key.".into());
    }
    let body = &key[..43];
    if !body
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/')
    {
        return Err("That is not a WireGuard public key.".into());
    }
    Ok(())
}

/// A public endpoint is a bare host name or IPv4 address: letters, digits, dots and hyphens.
///
/// The value is written verbatim into a peer file that a gateway applies as root, so this is
/// a whitelist rather than a list of refused substrings: nothing that could start a new line,
/// a comment or a shell word ever passes. A URL, a port and an IPv6 literal all fail, because
/// the port lives in `wg_listen_port`.
pub fn validate_endpoint(endpoint: &str) -> Result<(), String> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() {
        return Err("A public endpoint cannot be empty; omit it instead.".into());
    }
    if endpoint.len() > 255 {
        return Err("A public endpoint is at most 255 characters.".into());
    }
    if !endpoint.split('.').all(host_label) {
        return Err(
            "A public endpoint is a host name or IPv4 address: letters, digits, dots and hyphens \
             only."
                .into(),
        );
    }
    Ok(())
}

/// One DNS label: not empty, at most 63 characters, no leading or trailing hyphen.
fn host_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && !label.starts_with('-')
        && !label.ends_with('-')
        && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gateway() -> NewNetworkGateway {
        NewNetworkGateway {
            name: "berlin".into(),
            site_id: None,
            overlay_cidr: "10.77.7.0/24".into(),
            overlay_ip: "10.77.7.1".into(),
            wg_public_key: None,
            wg_listen_port: 51821,
            public_endpoint: Some("gw.example.com".into()),
            lan_cidrs: vec!["192.168.10.0/24".into()],
        }
    }

    #[test]
    fn a_valid_gateway_passes() {
        assert!(gateway().validate().is_ok());
    }

    #[test]
    fn the_address_must_be_the_first_host_of_its_own_slash_24() {
        let mut g = gateway();
        g.overlay_ip = "10.77.7.2".into();
        assert!(g.validate().is_err());
        g.overlay_ip = "10.77.8.1".into();
        assert!(g.validate().is_err());
        g.overlay_cidr = "10.77.8.0/16".into();
        g.overlay_ip = "10.77.0.1".into();
        assert!(g.validate().is_err());
    }

    #[test]
    fn a_name_is_a_lowercase_slug() {
        for good in ["hub", "berlin", "gw-1"] {
            assert!(validate_name(good).is_ok(), "{good}");
        }
        for bad in ["", "Berlin", "-gw", "gw-", "gw_1", "a b"] {
            assert!(validate_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_wireguard_key_is_checked_before_it_is_stored() {
        // 32 zero bytes in base64, the shape a real key has.
        assert!(validate_wg_key("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=").is_ok());
        assert!(validate_wg_key("not-a-key").is_err());
        assert!(validate_wg_key("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA").is_err());
    }

    #[test]
    fn an_endpoint_is_a_host_not_a_url() {
        assert!(validate_endpoint("203.0.113.7").is_ok());
        assert!(validate_endpoint("gw.example.com").is_ok());
        assert!(validate_endpoint("https://gw.example.com").is_err());
        assert!(validate_endpoint("gw.example.com:51821").is_err());
    }

    #[test]
    fn an_endpoint_only_takes_host_characters() {
        // A value that reaches a peer file a gateway applies as root must not be able to
        // start a second line, a comment or a shell word.
        for refused in [
            "gw.example.com\nAddress = 0.0.0.0/0",
            "gw.example.com\n\n[Peer]\n",
            "gw example.com",
            "gw;rm -rf /",
            "gw#comment",
            "gw.example.com/admin",
            "http://gw.example.com",
            "[::1]",
            "gw_1.example.com",
            "-gw.example.com",
            "gw-.example.com",
            "gw..example.com",
        ] {
            assert!(validate_endpoint(refused).is_err(), "accepted {refused:?}");
        }
        assert!(validate_endpoint("10.77.7.9").is_ok());
        assert!(validate_endpoint("gw-01.example.com").is_ok());
    }

    #[test]
    fn a_new_data_centers_hub_row_is_the_control_planes_own_network() {
        let hub = NewNetworkGateway::hub();
        assert_eq!(hub.name, "hub");
        assert_eq!(hub.overlay_cidr, HUB_OVERLAY_CIDR);
        assert_eq!(hub.overlay_ip, HUB_OVERLAY_IP);
        assert_eq!(hub.wg_listen_port, HUB_WG_PORT);
        assert!(hub.site_id.is_none(), "the hub is not tied to a site");
        assert!(hub.public_endpoint.is_none(), "the hub learns its endpoint");
        assert!(hub.validate().is_ok(), "{:?}", hub.validate());
    }

    #[test]
    fn status_round_trips() {
        for status in [
            NetworkGatewayStatus::Online,
            NetworkGatewayStatus::Offline,
            NetworkGatewayStatus::Degraded,
            NetworkGatewayStatus::Unknown,
        ] {
            assert_eq!(NetworkGatewayStatus::parse(status.as_str()), Some(status));
        }
        assert_eq!(NetworkGatewayStatus::parse("elsewhere"), None);
    }

    #[test]
    fn a_peer_is_active_until_it_is_revoked_or_expires() {
        let now = Utc::now();
        let mut peer = ClientPeer {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            network_gateway_id: Uuid::nil(),
            user_id: Uuid::nil(),
            name: "Laptop".into(),
            wg_public_key: String::new(),
            overlay_ip: "10.77.7.9".into(),
            expires_at: now + chrono::Duration::days(1),
            revoked_at: None,
        };
        assert!(peer.is_active(now));
        peer.revoked_at = Some(now);
        assert!(!peer.is_active(now));
        peer.revoked_at = None;
        peer.expires_at = now - chrono::Duration::seconds(1);
        assert!(!peer.is_active(now));
    }
}
