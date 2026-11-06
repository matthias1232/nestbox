//! Sandboxes: the workload, its desired state, and its lifecycle.
//!
//! The distinction that matters: `status` is what the control plane believes,
//! `health` is what the runtime last reported, and `spec` is what was asked
//! for. Keeping all three means a migration between gateways has something to
//! carry, and the console can show "asked for X, running Y".

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// Where a sandbox is in its lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SandboxStatus {
    Pending,
    Provisioning,
    Starting,
    Running,
    Stopping,
    Stopped,
    Failed,
    Deleting,
    Deleted,
}

impl SandboxStatus {
    /// The database representation, kept in step with the migration's `CHECK`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Provisioning => "provisioning",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
            Self::Stopped => "stopped",
            Self::Failed => "failed",
            Self::Deleting => "deleting",
            Self::Deleted => "deleted",
        }
    }

    /// Parse the database representation. An unknown value is a data error, not
    /// a default, so it returns `None` and the caller reports it.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "pending" => Self::Pending,
            "provisioning" => Self::Provisioning,
            "starting" => Self::Starting,
            "running" => Self::Running,
            "stopping" => Self::Stopping,
            "stopped" => Self::Stopped,
            "failed" => Self::Failed,
            "deleting" => Self::Deleting,
            "deleted" => Self::Deleted,
            _ => return None,
        })
    }

    /// Whether the sandbox currently consumes capacity on its gateway.
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Provisioning | Self::Starting | Self::Running
        )
    }
}

/// Last reported health, distinct from the lifecycle status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum SandboxHealth {
    Unknown,
    Healthy,
    Degraded,
    Unhealthy,
}

impl SandboxHealth {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Healthy => "healthy",
            Self::Degraded => "degraded",
            Self::Unhealthy => "unhealthy",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "unknown" => Self::Unknown,
            "healthy" => Self::Healthy,
            "degraded" => Self::Degraded,
            "unhealthy" => Self::Unhealthy,
            _ => return None,
        })
    }
}

/// A sandbox as the API returns it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct Sandbox {
    pub id: Uuid,
    pub environment_id: Uuid,
    pub cluster_id: Uuid,
    pub gateway_id: Option<Uuid>,
    pub gateway_name: Option<String>,
    pub supervisor_id: Option<Uuid>,
    pub workspace_id: Option<Uuid>,
    /// The lead of the stack this sandbox belongs to, when it is a member.
    /// A lead and a standalone sandbox both have `None`; the lead is the one
    /// other sandboxes point at.
    #[serde(default)]
    pub parent_id: Option<Uuid>,
    /// The node this sandbox runs on. Every sandbox has one; Phase 1 has one node.
    pub node_id: Uuid,
    /// The node's name, joined for the list view.
    #[serde(default)]
    pub node_name: Option<String>,
    pub name: String,
    pub pack_key: String,
    pub image: String,
    /// The pinned digest. `None` is a configuration error the image policy test
    /// rejects before it can be deployed.
    pub image_digest: Option<String>,
    /// Desired state, kept so a later migration has something to carry.
    pub spec: serde_json::Value,
    pub status: SandboxStatus,
    pub health: SandboxHealth,
    /// Optimistic lock. A write with a stale version is rejected.
    pub version: i64,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// Only present when the caller asked for the detail view; the list omits it
    /// so a page of 50 rows does not ship 50 documents.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spec_detail: Option<serde_json::Value>,
}

impl Sandbox {
    /// Whether this row can accept a lifecycle action.
    ///
    /// A rule, therefore it lives in the domain rather than in the handler: the
    /// API and any future bulk worker must agree on what "running" permits.
    pub fn can_start(&self) -> bool {
        matches!(self.status, SandboxStatus::Stopped | SandboxStatus::Failed)
    }

    pub fn can_stop(&self) -> bool {
        matches!(
            self.status,
            SandboxStatus::Running | SandboxStatus::Starting | SandboxStatus::Provisioning
        )
    }

    pub fn can_delete(&self) -> bool {
        !matches!(self.status, SandboxStatus::Deleting)
    }
}

/// Whether a sandbox's stored image differs from the image its recipe points at now.
///
/// A container keeps the reference it was created with, so the recipe's current
/// `image_ref` is the only honest comparison for a recipe sandbox: asking Docker
/// to resolve the old reference again returns the old image and reports "current"
/// while a newer build exists. `None` means the sandbox has no recipe image, and
/// an update cannot be claimed.
pub fn image_update_available(stored: &str, current: Option<&str>) -> bool {
    match current {
        Some(current) if !current.is_empty() => current != stored,
        _ => false,
    }
}

/// The tenant-scoped fields needed to place a new sandbox.
#[derive(Debug, Clone)]
pub struct SandboxPlacementRequest {
    pub environment_id: Uuid,
    pub cluster_id: Uuid,
    pub pack_key: String,
    pub image: String,
    pub image_digest: Option<String>,
    pub spec: serde_json::Value,
}

/// A validated sandbox name.
///
/// The constructor is the only way to build one, so an invalid name cannot
/// reach a query, a log line, or a container label.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SandboxName(String);

impl SandboxName {
    /// Maximum length chosen to keep a Kubernetes-style label usable and a
    /// hostname derivable from it without truncation.
    const MAX_LEN: usize = 63;

    /// Validate and wrap.
    ///
    /// Lowercase alphanumeric and hyphens, must start and end alphanumeric. The
    /// rule is the intersection of DNS labels and container names, so the same
    /// value works as a hostname, a label, and a route.
    pub fn new(raw: &str) -> Result<Self, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err("sandbox name must not be empty".into());
        }
        if trimmed.len() > Self::MAX_LEN {
            return Err(format!(
                "sandbox name must be at most {} characters",
                Self::MAX_LEN
            ));
        }
        let bytes = trimmed.as_bytes();
        let starts_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
        let ends_ok = {
            let last = bytes[bytes.len() - 1];
            last.is_ascii_lowercase() || last.is_ascii_digit()
        };
        if !starts_ok || !ends_ok {
            return Err("sandbox name must start and end with a letter or digit".into());
        }
        if !trimmed
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(
                "sandbox name may contain only lowercase letters, digits and hyphens".into(),
            );
        }
        Ok(Self(trimmed.to_string()))
    }

    /// The validated value.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Display for SandboxName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Which sandbox a new helper joins when its creator named no lead.
///
/// Only a `tool` or `gateway` pack is linked, and only when there is exactly one
/// agent on the node to link it to. With none there is nothing to join; with
/// several, picking one would be a guess that puts the helper under the wrong
/// agent, so it stays standalone and the creator links it. An `agent` pack never
/// joins anything: it is what the others join.
pub fn auto_stack_lead(role: &str, candidates: &[Uuid]) -> Option<Uuid> {
    if role == "agent" {
        return None;
    }
    match candidates {
        [only] => Some(*only),
        _ => None,
    }
}

/// The realm a gateway sandbox's proxy credential is presented for.
///
/// The value is part of the `Proxy-Authenticate` challenge and of the Basic
/// userinfo, so the two cannot drift: a client that answers the challenge builds
/// the same string this module digests (ADR 0075).
pub const PROXY_CREDENTIAL_REALM: &str = "nestbox";

/// A fresh token for one gateway sandbox's proxy credential.
///
/// 32 random bytes, lowercase hex. The token is the secret; the header that
/// carries it is built by [`proxy_authorization_header`] and only its digest is
/// ever stored.
pub fn mint_proxy_token() -> String {
    use rand::RngCore;
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// The exact `Proxy-Authorization` value for a token.
///
/// `Basic base64("nestbox:<token>")`. Basic because that is what a proxy, curl
/// and Chrome's challenge/response speak; the realm prefix keeps a bare base64
/// blob from being read as a credential by accident.
pub fn proxy_authorization_header(token: &str) -> String {
    use base64::Engine;
    let userinfo = format!("{PROXY_CREDENTIAL_REALM}:{token}");
    format!(
        "Basic {}",
        base64::engine::general_purpose::STANDARD.encode(userinfo)
    )
}

/// The digest a presented `Proxy-Authorization` value is looked up by.
///
/// `None` means the header cannot be a credential at all (wrong scheme, bad
/// base64, wrong realm, empty token). The caller must treat that as a *presented*
/// credential that failed, never as "no credential": falling back to the source
/// address on a malformed credential would let a request choose its identity
/// (ADR 0075).
pub fn proxy_credential_digest(presented: &str) -> Option<String> {
    use base64::Engine;

    let presented = presented.trim();
    let (scheme, encoded) = presented.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("basic") {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded.trim())
        .ok()?;
    let userinfo = String::from_utf8(decoded).ok()?;
    let (realm, token) = userinfo.split_once(':')?;
    if realm != PROXY_CREDENTIAL_REALM || token.is_empty() {
        return None;
    }
    Some(digest_of(&userinfo))
}

/// The stored form of a credential: lowercase hex SHA-256 of the userinfo.
fn digest_of(userinfo: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(userinfo.as_bytes());
    digest.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What an egress decision attributes a request to.
///
/// The order is the decision (ADR 0075): a presented credential is the identity,
/// and a credential that does not verify is a refusal, never a fallback. Only a
/// request that presented no credential at all may be attributed by the source
/// address, which is `None` for a gateway sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyAttribution {
    /// The credential verified and belongs to this sandbox.
    Credential(Uuid),
    /// A credential was presented and did not verify: answer 407.
    Refused,
    /// No credential was presented; use the address, if the runner knows one.
    SourceAddress(Option<Uuid>),
}

/// Decide what a request may be attributed to.
///
/// `verified` is the sandbox the presented credential resolved to on the asking
/// node, or `None` when the digest is unknown or belongs elsewhere. `source` is
/// only consulted when `presented` is `None`, so a wrong credential can never be
/// downgraded to an address-based guess.
pub fn attribute_egress(
    presented: Option<&str>,
    verified: Option<Uuid>,
    source: Option<Uuid>,
) -> ProxyAttribution {
    match (presented, verified) {
        (Some(_), Some(sandbox_id)) => ProxyAttribution::Credential(sandbox_id),
        (Some(_), None) => ProxyAttribution::Refused,
        (None, _) => ProxyAttribution::SourceAddress(source),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_joins_the_only_agent_on_its_node() {
        let lead = Uuid::new_v4();
        assert_eq!(auto_stack_lead("tool", &[lead]), Some(lead));
        assert_eq!(auto_stack_lead("gateway", &[lead]), Some(lead));
    }

    #[test]
    fn a_helper_is_not_linked_by_guessing() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(auto_stack_lead("tool", &[]), None);
        assert_eq!(auto_stack_lead("tool", &[a, b]), None);
    }

    #[test]
    fn an_agent_never_joins_a_stack_on_its_own() {
        assert_eq!(auto_stack_lead("agent", &[Uuid::new_v4()]), None);
    }

    #[test]
    fn a_stored_image_is_updated_only_when_the_recipe_moved() {
        assert!(image_update_available(
            "nestbox-recipe/dev:old",
            Some("nestbox-recipe/dev:new")
        ));
        assert!(!image_update_available(
            "nestbox-recipe/dev:new",
            Some("nestbox-recipe/dev:new")
        ));
        assert!(!image_update_available("ubuntu:24.04", None));
    }

    #[test]
    fn accepts_a_normal_name() {
        assert!(SandboxName::new("hermes-01").is_ok());
        assert!(SandboxName::new("dev").is_ok());
        assert!(SandboxName::new("a1-b2").is_ok());
    }

    #[test]
    fn rejects_names_that_would_break_a_hostname_or_label() {
        assert!(SandboxName::new("").is_err());
        assert!(SandboxName::new("-leading").is_err());
        assert!(SandboxName::new("trailing-").is_err());
        assert!(SandboxName::new("Upper").is_err());
        assert!(SandboxName::new("with space").is_err());
        assert!(SandboxName::new("with_underscore").is_err());
        assert!(SandboxName::new(&"a".repeat(64)).is_err());
    }

    #[test]
    fn rejects_injection_shaped_input_as_a_name() {
        // The value is data, never SQL. This asserts it does not even survive
        // validation, which removes a whole class of downstream doubt.
        assert!(SandboxName::new("'; DROP TABLE sandboxes; --").is_err());
        assert!(SandboxName::new("x\0y").is_err());
    }

    #[test]
    fn lifecycle_rules_are_explicit() {
        let mut sb = Sandbox {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            cluster_id: Uuid::nil(),
            node_id: Uuid::nil(),
            node_name: None,
            gateway_id: None,
            gateway_name: None,
            supervisor_id: None,
            workspace_id: None,
            parent_id: None,
            name: "x".into(),
            pack_key: "ubuntu-dev".into(),
            image: "img@sha256:abc".into(),
            image_digest: Some("sha256:abc".into()),
            spec: serde_json::json!({}),
            status: SandboxStatus::Running,
            health: SandboxHealth::Healthy,
            version: 1,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            spec_detail: None,
        };
        assert!(sb.can_stop());
        assert!(!sb.can_start());
        sb.status = SandboxStatus::Stopped;
        assert!(sb.can_start());
        assert!(!sb.can_stop());
    }

    #[test]
    fn a_credential_digest_matches_only_its_own_header() {
        let one = proxy_authorization_header(&mint_proxy_token());
        let two = proxy_authorization_header(&mint_proxy_token());
        assert!(proxy_credential_digest(&one).is_some());
        assert_ne!(proxy_credential_digest(&one), proxy_credential_digest(&two));
        let payload = one.split_once(' ').map(|(_, payload)| payload).unwrap_or("");
        assert_eq!(
            proxy_credential_digest(&one),
            proxy_credential_digest(&format!("bAsIc {payload}")),
            "the scheme is case-insensitive, so the same credential hashes the same"
        );
    }

    #[test]
    fn a_malformed_header_is_a_failed_credential_not_an_absent_one() {
        use base64::Engine as _;
        assert_eq!(proxy_credential_digest("Bearer abc"), None);
        assert_eq!(proxy_credential_digest("Basic !!!"), None);
        let wrong_realm =
            base64::engine::general_purpose::STANDARD.encode("someone-else:abc");
        assert_eq!(
            proxy_credential_digest(&format!("Basic {wrong_realm}")),
            None,
            "a different realm is not this credential"
        );
    }

    #[test]
    fn another_sandboxes_credential_is_refused_and_never_attributed_by_address() {
        let address_of_some_sandbox = Some(Uuid::new_v4());
        let other = proxy_authorization_header(&mint_proxy_token());
        assert_eq!(
            attribute_egress(Some(&other), None, address_of_some_sandbox),
            ProxyAttribution::Refused,
            "a credential that does not verify must be a 407, not a guess from the address"
        );
    }

    #[test]
    fn a_missing_credential_attributes_to_nobody() {
        assert_eq!(
            attribute_egress(None, None, None),
            ProxyAttribution::SourceAddress(None)
        );
    }

    #[test]
    fn a_verified_credential_beats_the_address() {
        let (credential_sandbox, address_sandbox) = (Uuid::new_v4(), Uuid::new_v4());
        assert_eq!(
            attribute_egress(
                Some("Basic x"),
                Some(credential_sandbox),
                Some(address_sandbox)
            ),
            ProxyAttribution::Credential(credential_sandbox)
        );
    }
}

/// A sandbox plus what the runtime reports about it.
///
/// Kept separate from [`Sandbox`] because the two answer different questions:
/// the stored row is the *desired* state the control plane maintains, and the
/// runtime facts are what is actually happening. Merging them into one type
/// would make it possible to persist a fact as if it were an intention.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SandboxDetail {
    #[serde(flatten)]
    pub sandbox: Sandbox,
    /// Absent when the runtime is unreachable. The console shows the stored
    /// state and marks the live data as unavailable rather than showing zeros.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runtime: Option<crate::domain::runtime::RuntimeFacts>,
}

/// A sandbox row plus the few runtime facts the list needs.
///
/// The list would otherwise have to either omit the address and uptime or call
/// the runtime once per row. Both are wrong: the first hides the thing an
/// operator scans for, the second makes a page of 50 rows 50 round trips. The
/// service calls the runtime once and fans the result out here.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SandboxSummary {
    #[serde(flatten)]
    pub sandbox: Sandbox,
    /// Present only when the runtime answered.
    pub address: Option<String>,
    pub uptime_seconds: Option<u64>,
    pub container_name: Option<String>,
    /// True when the running container's image id differs from the id this node
    /// serves for the same reference, so the list can say "restart to update".
    /// Absent when the runtime did not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_update_available: Option<bool>,
    /// False when the runtime could not be reached, so the console can label the
    /// row as "stored state only" instead of showing blanks as zeros.
    pub runtime_available: bool,
    /// Who owns it: the user who created it. Absent for a shared sandbox.
    #[serde(default)]
    pub owner_user_id: Option<Uuid>,
    #[serde(default)]
    pub owner_name: Option<String>,
    /// The cluster this sandbox belongs to, by name.
    #[serde(default)]
    pub cluster_name: Option<String>,
    /// The supervisor that watches it, by name, and what it last reported.
    #[serde(default)]
    pub supervisor_name: Option<String>,
    #[serde(default)]
    pub supervisor_status: Option<String>,
    /// Which runtime enforces it: `openshell` or `docker`.
    #[serde(default)]
    pub runtime_kind: Option<String>,
}
