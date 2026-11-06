//! Model clusters: installs of one model behind one provider profile (contract C7).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

/// How the accounting proxy picks a member per request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClusterStrategy {
    /// Weighted rotation.
    RoundRobin,
    /// Fewest in-flight requests.
    LeastLoaded,
    /// First healthy member in order.
    Failover,
}

impl ClusterStrategy {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::RoundRobin => "round_robin",
            Self::LeastLoaded => "least_loaded",
            Self::Failover => "failover",
        }
    }

    /// Parse the stored spelling.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "round_robin" => Self::RoundRobin,
            "least_loaded" => Self::LeastLoaded,
            "failover" => Self::Failover,
            _ => return None,
        })
    }
}

/// Check a cluster name: 2 to 64 characters, lowercase letters, digits and hyphens.
///
/// The name becomes the provider profile name and part of what an operator types
/// into a model picker, so it stays short and plain.
pub fn validate_name(name: &str) -> Result<(), String> {
    let length = name.chars().count();
    if !(2..=64).contains(&length) {
        return Err("A cluster name must be between 2 and 64 characters.".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err("A cluster name may only contain a-z, 0-9 and hyphens.".into());
    }
    Ok(())
}

/// Count the members the proxy would send traffic to.
///
/// Healthy means the member serves (`installed`, or `external` for a provider
/// pair) and its provider profile answered the last probe; the same rule the
/// proxy view applies.
pub fn healthy_count(members: &[ClusterMember]) -> i32 {
    members
        .iter()
        .filter(|m| {
            (m.state == "installed" || m.state == "external")
                && m.provider_status == "reachable"
        })
        .count() as i32
}

/// One member of a cluster: a local install or a provider pair.
///
/// The two sources are exclusive (the database says so too): an install names
/// its node and its own profile, a provider pair names the profile and the model
/// id at that provider. A virtual model may mix them, and external members may
/// name different models (ME3).
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ClusterMember {
    /// The member row, so a reorder or a drain names one member rather than an
    /// install that may appear in two virtual models.
    pub id: Uuid,
    /// The local install, when this member is one.
    pub install_id: Option<Uuid>,
    /// The provider profile of an external member.
    pub provider_profile_id: Option<Uuid>,
    /// The model id at that provider.
    pub upstream_model: Option<String>,
    /// The node that serves a local member.
    pub node_id: Option<Uuid>,
    /// The node name, or the provider name for an external member.
    pub node: Option<String>,
    /// The install state, or `external` for a provider member.
    pub state: String,
    /// The provider profile's last probe.
    pub provider_status: String,
    /// Where a request to this member goes.
    pub endpoint: String,
    /// Weight in round robin and least loaded.
    pub weight: i32,
    /// Order in failover: lowest first.
    pub position: i32,
}

/// Refuse a member that does not name exactly one source.
///
/// The same rule is a `CHECK` in migration 0100. This copy exists so the service
/// can answer with a sentence instead of a database error.
pub fn validate_member_source(
    install_id: Option<Uuid>,
    provider_profile_id: Option<Uuid>,
    upstream_model: Option<&str>,
) -> Result<(), String> {
    match (install_id, provider_profile_id, upstream_model) {
        (Some(_), None, None) => Ok(()),
        (None, Some(_), Some(model)) if !model.trim().is_empty() => Ok(()),
        (None, Some(_), _) => Err(
            "An external member needs a provider profile and the model id at that provider."
                .into(),
        ),
        (Some(_), _, _) => Err(
            "A member is either an install or a provider pair, not both.".into(),
        ),
        (None, None, _) => Err(
            "A member needs an install or a provider profile.".into(),
        ),
    }
}

/// Refuse a member position outside the order failover can walk.
pub fn validate_position(position: i32) -> Result<(), String> {
    if position < 0 {
        return Err("A member position must not be negative.".into());
    }
    Ok(())
}

/// A cluster as the API returns it.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelCluster {
    pub id: Uuid,
    pub name: String,
    /// The catalogue key the members are installs of; empty for a virtual model
    /// that routes to providers or mixes models (ME3).
    pub model_key: Option<String>,
    pub strategy: ClusterStrategy,
    pub provider_profile_id: Option<Uuid>,
    pub endpoint: String,
    pub healthy_members: i32,
    pub members: Vec<ClusterMember>,
    pub created_at: DateTime<Utc>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strategy_round_trips_through_its_string() {
        for strategy in [
            ClusterStrategy::RoundRobin,
            ClusterStrategy::LeastLoaded,
            ClusterStrategy::Failover,
        ] {
            assert_eq!(ClusterStrategy::parse(strategy.as_str()), Some(strategy));
        }
        assert_eq!(ClusterStrategy::parse("random"), None);
    }

    #[test]
    fn names_are_short_lowercase_labels() {
        assert!(validate_name("deepseek-x4").is_ok());
        assert!(validate_name("a").is_err());
        assert!(validate_name("Upper").is_err());
        assert!(validate_name("has space").is_err());
        assert!(validate_name(&"a".repeat(65)).is_err());
        assert!(validate_name(&"a".repeat(64)).is_ok());
    }

    #[test]
    fn only_installed_and_reachable_members_are_healthy() {
        let member = |state: &str, status: &str| ClusterMember {
            id: Uuid::nil(),
            install_id: Some(Uuid::nil()),
            provider_profile_id: None,
            upstream_model: None,
            node_id: Some(Uuid::nil()),
            node: Some("n".into()),
            state: state.into(),
            provider_status: status.into(),
            endpoint: String::new(),
            weight: 1,
            position: 0,
        };
        let members = vec![
            member("installed", "reachable"),
            member("installed", "pending"),
            member("failed", "reachable"),
        ];
        assert_eq!(healthy_count(&members), 1);
    }

    #[test]
    fn a_member_names_exactly_one_source() {
        assert!(validate_member_source(Some(Uuid::nil()), None, None).is_ok());
        assert!(validate_member_source(None, Some(Uuid::nil()), Some("llama-3.3-70b")).is_ok());
        assert!(validate_member_source(Some(Uuid::nil()), Some(Uuid::nil()), None).is_err());
        assert!(validate_member_source(None, Some(Uuid::nil()), None).is_err());
        assert!(validate_member_source(None, Some(Uuid::nil()), Some("  ")).is_err());
        assert!(validate_member_source(None, None, None).is_err());
    }

    #[test]
    fn member_positions_are_not_negative() {
        assert!(validate_position(0).is_ok());
        assert!(validate_position(7).is_ok());
        assert!(validate_position(-1).is_err());
    }
}
