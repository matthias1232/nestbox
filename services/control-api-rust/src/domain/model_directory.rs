//! The model directory: one row per way a model reaches an agent (ADR 0076).
//!
//! The catalogue answers "what could be installed". The directory answers "what
//! can an agent use here, where does it come from, and who holds it": a provider
//! reported it (external), an install on a node serves it (local), a cluster
//! spreads it (virtual), or it exists only as a catalogue entry. The same model
//! may appear under more than one origin, because those are different facts.
//!
//! The access switch (ME1) belongs here too: whether a sandbox without a grant
//! still sees every gateway model is a property of the data center, not of one
//! grant.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::domain::model_cluster::ClusterStrategy;

/// Where a directory row comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModelOrigin {
    /// A provider profile reported the model; no node serves it here.
    External,
    /// At least one install on a node serves it.
    Local,
    /// A cluster routes it under one name.
    Virtual,
    /// Known to the catalogue, not installed and not reported.
    Catalog,
}

impl ModelOrigin {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::External => "external",
            Self::Local => "local",
            Self::Virtual => "virtual",
            Self::Catalog => "catalog",
        }
    }

    /// Parse a query value.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "external" => Self::External,
            "local" => Self::Local,
            "virtual" => Self::Virtual,
            "catalog" => Self::Catalog,
            _ => return None,
        })
    }
}

/// What an operator needs to see at a glance.
///
/// `usable` is a verdict, `state` says why: a local row can be installed but not
/// serving, an external row can be listed but no longer offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum DirectoryState {
    /// An agent can reach it now.
    Usable,
    /// Known here, but nothing serves it right now: an install that is not
    /// running, or a provider profile whose last probe failed.
    NotServing,
    /// Catalogue only: no install, no provider.
    NotInstalled,
    /// A grant names it, but the upstream no longer reports it.
    UpstreamGone,
}

impl DirectoryState {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Usable => "usable",
            Self::NotServing => "not_serving",
            Self::NotInstalled => "not_installed",
            Self::UpstreamGone => "upstream_gone",
        }
    }
}

/// Who holds a model: the environment, how many users, how many sandboxes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct GrantUsage {
    /// Released to the whole data center.
    pub environment: bool,
    /// Released to this many users.
    pub users: i64,
    /// Placed in this many sandboxes.
    pub sandboxes: i64,
}

/// One row of the directory.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct DirectoryModel {
    /// The name an agent types; the catalogue key, the provider id or the cluster name.
    pub model_id: String,
    /// What the console shows.
    pub display_name: String,
    /// Where the row comes from.
    pub origin: ModelOrigin,
    /// The profile that serves an external row.
    pub provider: Option<String>,
    /// The same profile, as an id.
    pub provider_profile_id: Option<Uuid>,
    /// The id at the provider when it differs from `model_id`.
    pub upstream_model: Option<String>,
    /// The nodes that serve a local row, in name order.
    pub nodes: Vec<String>,
    /// The cluster of a virtual row.
    pub cluster_id: Option<Uuid>,
    /// How that cluster spreads requests.
    pub strategy: Option<ClusterStrategy>,
    /// Why the row is in this state.
    pub state: DirectoryState,
    /// Whether an agent can reach it now; the sort key.
    pub usable: bool,
    /// Who holds it.
    pub grants: GrantUsage,
    /// The last time a provider reported an external row.
    pub last_seen_at: Option<DateTime<Utc>>,
}

/// The filters of `GET /models/directory`.
#[derive(Debug, Clone, Default)]
pub struct DirectoryFilter {
    /// Only this origin.
    pub origin: Option<ModelOrigin>,
    /// Drop rows that are not usable (the "Not installed" chip).
    pub usable_only: bool,
    /// Case-insensitive substring of the model id or display name.
    pub query: Option<String>,
}

/// Check and normalise a directory search term.
///
/// An empty term is no filter. A very long one is a client mistake, not a
/// query: naming the limit is more useful than running it.
pub fn validate_query(query: &str) -> Result<Option<String>, String> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > 120 {
        return Err("A model search is at most 120 characters.".into());
    }
    Ok(Some(trimmed.to_lowercase()))
}

impl DirectoryFilter {
    /// Whether one row survives this filter.
    pub fn matches(&self, row: &DirectoryModel) -> bool {
        if self.origin.is_some_and(|origin| origin != row.origin) {
            return false;
        }
        if self.usable_only && !row.usable {
            return false;
        }
        match &self.query {
            Some(needle) => {
                row.model_id.to_lowercase().contains(needle)
                    || row.display_name.to_lowercase().contains(needle)
            }
            None => true,
        }
    }
}

/// Whether a sandbox without a grant still gets every gateway model (ME1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelAccess {
    /// Today: the gateway key is handed out, so every gateway model is reachable.
    #[default]
    Open,
    /// Grants are a boundary: a sandbox sees only what it was released.
    Released,
}

impl ModelAccess {
    /// The stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Released => "released",
        }
    }

    /// Parse a stored value or a request body.
    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "open" => Self::Open,
            "released" => Self::Released,
            _ => return None,
        })
    }

    /// The value a switch would move to.
    pub fn toggled(self) -> Self {
        match self {
            Self::Open => Self::Released,
            Self::Released => Self::Open,
        }
    }
}

/// The body of `PUT /environment/model-access`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelAccessUpdate {
    /// `open` or `released`.
    pub model_access: String,
}

impl ModelAccessUpdate {
    /// Parse the requested value, naming both allowed spellings on failure.
    pub fn parse(&self) -> Result<ModelAccess, String> {
        ModelAccess::parse(&self.model_access).ok_or_else(|| {
            "The model access must be open or released.".to_string()
        })
    }
}

/// One sandbox that would lose models if the switch moved to `released`.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct SandboxModelLoss {
    /// The sandbox.
    pub sandbox_id: Uuid,
    /// Its name, so an operator recognises it.
    pub name: String,
    /// Its owner's display name, when it has one.
    pub owner: Option<String>,
    /// What the sandbox may still use after the switch.
    pub kept: Vec<String>,
    /// The gateway models it would lose.
    pub lost: Vec<String>,
}

/// What `PUT /environment/model-access` would change.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct ModelAccessPreview {
    /// The value in force now.
    pub current: ModelAccess,
    /// The value the preview is about.
    pub target: ModelAccess,
    /// Awaiting a switch to `released`: the sandboxes that would lose models,
    /// each with what it keeps and what it loses. Awaiting `open`: empty.
    pub sandboxes_losing: Vec<SandboxModelLoss>,
}

impl ModelAccessPreview {
    /// How many sandboxes would lose at least one model.
    pub fn affected(&self) -> usize {
        self.sandboxes_losing.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(origin: ModelOrigin, model_id: &str, usable: bool) -> DirectoryModel {
        DirectoryModel {
            model_id: model_id.into(),
            display_name: model_id.into(),
            origin,
            provider: None,
            provider_profile_id: None,
            upstream_model: None,
            nodes: Vec::new(),
            cluster_id: None,
            strategy: None,
            state: DirectoryState::NotInstalled,
            usable,
            grants: GrantUsage::default(),
            last_seen_at: None,
        }
    }

    #[test]
    fn origins_and_access_round_trip_through_their_strings() {
        for origin in [
            ModelOrigin::External,
            ModelOrigin::Local,
            ModelOrigin::Virtual,
            ModelOrigin::Catalog,
        ] {
            assert_eq!(ModelOrigin::parse(origin.as_str()), Some(origin));
        }
        assert_eq!(ModelOrigin::parse("remote"), None);

        for access in [ModelAccess::Open, ModelAccess::Released] {
            assert_eq!(ModelAccess::parse(access.as_str()), Some(access));
        }
        assert_eq!(ModelAccess::parse("closed"), None);
        assert_eq!(ModelAccess::default(), ModelAccess::Open);
        assert_eq!(ModelAccess::Open.toggled(), ModelAccess::Released);
        assert_eq!(ModelAccess::Released.toggled(), ModelAccess::Open);
    }

    #[test]
    fn an_unknown_access_value_is_refused_with_both_spellings() {
        let refused = ModelAccessUpdate {
            model_access: "shut".into(),
        }
        .parse()
        .unwrap_err();
        assert!(refused.contains("open"));
        assert!(refused.contains("released"));
        assert_eq!(
            ModelAccessUpdate {
                model_access: "released".into()
            }
            .parse(),
            Ok(ModelAccess::Released)
        );
    }

    #[test]
    fn the_filter_narrows_by_origin_usability_and_text() {
        let external = row(ModelOrigin::External, "llama-3.3-70b", true);
        let catalog = row(ModelOrigin::Catalog, "Qwen2.5-32B", false);

        let origin_filter = DirectoryFilter {
            origin: Some(ModelOrigin::External),
            ..Default::default()
        };
        assert!(origin_filter.matches(&external));
        assert!(!origin_filter.matches(&catalog));

        let usable_filter = DirectoryFilter {
            usable_only: true,
            ..Default::default()
        };
        assert!(usable_filter.matches(&external));
        assert!(!usable_filter.matches(&catalog));

        let text_filter = DirectoryFilter {
            query: validate_query("QWEN").unwrap(),
            ..Default::default()
        };
        assert!(text_filter.matches(&catalog));
        assert!(!text_filter.matches(&external));
    }

    #[test]
    fn a_search_term_is_trimmed_and_bounded() {
        assert_eq!(validate_query("   ").unwrap(), None);
        assert_eq!(validate_query(" Llama ").unwrap(), Some("llama".into()));
        assert!(validate_query(&"x".repeat(121)).is_err());
    }

    #[test]
    fn only_a_switch_to_released_can_lose_models() {
        let preview = ModelAccessPreview {
            current: ModelAccess::Open,
            target: ModelAccess::Released,
            sandboxes_losing: vec![SandboxModelLoss {
                sandbox_id: Uuid::nil(),
                name: "box".into(),
                owner: None,
                kept: vec![],
                lost: vec!["llama".into()],
            }],
        };
        assert_eq!(preview.affected(), 1);
    }
}
