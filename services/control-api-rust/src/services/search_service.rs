//! One search across the records an operator can open.
//!
//! The console's palette used to filter only the menu and the guides it already
//! held. A person looking for a sandbox then had to know which screen it lived
//! on. This service answers "where is it?" without teaching the client the
//! shape of four lists.
//!
//! It is a fan-out, not a new index: each kind is read through the service that
//! already enforces its permission and its tenant scope. A kind the caller may
//! not read is skipped, so a member searches their sandboxes and nothing else.
//! The result is bounded and carries a route the console can open without
//! guessing.

use std::collections::BTreeMap;

use serde::Serialize;
use utoipa::ToSchema;

use crate::domain::auth::Permission;
use crate::domain::pagination::ListParams;
use crate::error::ApiError;
use crate::services::ServiceContext;

use super::{model_service, node_service, policy_service, sandbox_service};

/// The kinds a request may ask for. An empty list means all of them.
pub const KINDS: [&str; 4] = ["sandbox", "node", "model", "policy"];

/// The largest answer, so a one-letter query cannot return the environment.
pub const MAX_LIMIT: usize = 50;

/// What a caller asks for.
#[derive(Debug, Clone)]
pub struct SearchRequest {
    pub query: String,
    /// An empty list means every kind the caller may read.
    pub kinds: Vec<String>,
    /// `running`, `stopped`, `online`, `installed`, … Applied to the kinds that
    /// have a state; a kind without one is left out when this is set.
    pub status: Option<String>,
    pub limit: usize,
}

/// One record the palette can open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SearchHit {
    /// `sandbox`, `node`, `model`, or `policy`.
    pub kind: String,
    /// The id the route needs: a UUID, or a model key.
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub status: Option<String>,
    /// A console path, ready to hand to `routing.js`.
    pub route: String,
}

/// The hits, plus how many each kind contributed before the limit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct SearchResponse {
    pub items: Vec<SearchHit>,
    pub counts: BTreeMap<String, usize>,
}

impl SearchResponse {
    fn empty() -> Self {
        Self { items: Vec::new(), counts: BTreeMap::new() }
    }
}

fn wanted(request: &SearchRequest, kind: &str) -> bool {
    request.kinds.is_empty() || request.kinds.iter().any(|entry| entry == kind)
}

fn matches(text: &str, needle: &str) -> bool {
    text.to_lowercase().contains(needle)
}

fn status_matches(status: Option<&str>, wanted: Option<&str>) -> bool {
    match wanted {
        None | Some("") => true,
        Some(value) => status == Some(value),
    }
}

/// Search the records this principal may read.
///
/// An empty query returns an empty answer rather than the whole environment: a
/// palette that opens on a full dump is a list, not a search.
pub async fn search(
    ctx: &ServiceContext,
    principal: &crate::domain::auth::Principal,
    request: SearchRequest,
) -> Result<SearchResponse, ApiError> {
    let needle = request.query.trim().to_lowercase();
    if needle.is_empty() {
        return Ok(SearchResponse::empty());
    }

    let limit = request.limit.clamp(1, MAX_LIMIT);
    let status = request.status.as_deref().filter(|value| !value.is_empty());
    let mut counts = BTreeMap::new();
    let mut items = Vec::new();

    if wanted(&request, "sandbox") && principal.can(Permission::SandboxRead) {
        let params = ListParams {
            limit: MAX_LIMIT as i64,
            search: Some(needle.clone()),
            ..ListParams::default()
        };
        let page = sandbox_service::list(ctx, principal, &params).await?;
        let mut found = 0;
        for summary in page.items {
            let sandbox = summary.sandbox;
            let state = sandbox.status.as_str();
            if !status_matches(Some(state), status) {
                continue;
            }
            found += 1;
            items.push(SearchHit {
                kind: "sandbox".into(),
                id: sandbox.id.to_string(),
                title: sandbox.name,
                subtitle: sandbox.node_name,
                status: Some(state.into()),
                route: format!("/sandboxes/{}", sandbox.id),
            });
        }
        counts.insert("sandbox".into(), found);
    }

    if wanted(&request, "node") && principal.can(Permission::NodeRead) {
        let nodes = node_service::list(ctx, principal).await?;
        let mut found = 0;
        for view in nodes {
            let node = view.node;
            let state = node.status.as_str();
            if !status_matches(Some(state), status) {
                continue;
            }
            if !matches(&node.name, &needle)
                && !matches(&node.display_name, &needle)
                && !matches(&node.zone, &needle)
            {
                continue;
            }
            found += 1;
            items.push(SearchHit {
                kind: "node".into(),
                id: node.id.to_string(),
                title: node.display_name.clone(),
                subtitle: Some(format!("{} · {}", node.name, node.kind.as_str())),
                status: Some(state.into()),
                route: format!("/node/{}", node.id),
            });
        }
        counts.insert("node".into(), found);
    }

    if wanted(&request, "model") && principal.can(Permission::ModelRead) {
        let installs = model_service::installs(ctx, principal, None).await?;
        // One hit per model, not one per node: the console opens the model's
        // page, and the same page listed three times is three identical rows.
        // The subtitle keeps the node count, which is what the duplicate rows
        // were actually saying.
        let mut by_model: BTreeMap<String, (String, usize, String)> = BTreeMap::new();
        for install in installs {
            let state = install.state.as_str();
            if !status_matches(Some(state), status) {
                continue;
            }
            if !matches(&install.model_name, &needle) && !matches(&install.model_key, &needle) {
                continue;
            }
            let entry = by_model
                .entry(install.model_key)
                .or_insert_with(|| (install.model_name, 0, state.to_string()));
            entry.1 += 1;
        }
        let mut found = 0;
        for (key, (name, nodes, state)) in by_model {
            found += 1;
            items.push(SearchHit {
                kind: "model".into(),
                subtitle: Some(format!("{key} · {nodes} node(s)")),
                id: key.clone(),
                title: name,
                status: Some(state),
                route: format!("/models/{}", urlencoding(&key)),
            });
        }
        counts.insert("model".into(), found);
    }

    if wanted(&request, "policy") && principal.can(Permission::PolicyRead) && status.is_none() {
        let policies = policy_service::list(ctx, principal).await?;
        let mut found = 0;
        for policy in policies {
            if !matches(&policy.name, &needle) {
                continue;
            }
            found += 1;
            items.push(SearchHit {
                kind: "policy".into(),
                id: policy.id.to_string(),
                title: policy.name,
                subtitle: Some(format!("version {}", policy.version)),
                status: None,
                route: "/policies".into(),
            });
        }
        counts.insert("policy".into(), found);
    }

    items.truncate(limit);
    Ok(SearchResponse { items, counts })
}

/// Percent-encode one path segment. A model key contains a slash, which must not
/// become a second segment in the console's route.
fn urlencoding(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            other => format!("%{other:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_query_is_an_empty_answer() {
        let response = SearchResponse::empty();
        assert!(response.items.is_empty());
        assert!(response.counts.is_empty());
    }

    #[test]
    fn a_status_filter_is_case_sensitive_and_exact() {
        assert!(status_matches(Some("running"), None));
        assert!(status_matches(Some("running"), Some("")));
        assert!(status_matches(Some("running"), Some("running")));
        assert!(!status_matches(Some("running"), Some("Running")));
        assert!(!status_matches(Some("stopped"), Some("running")));
    }

    #[test]
    fn the_needle_is_a_substring_case_insensitively() {
        assert!(matches("DeepSeek Lab", "deepseek"));
        assert!(matches("/models/DeepSeek", "models/"));
        assert!(!matches("pve01", "pve02"));
    }

    #[test]
    fn a_model_key_stays_one_segment() {
        assert_eq!(urlencoding("deepseek-ai/DeepSeek-V3"), "deepseek-ai%2FDeepSeek-V3");
        assert_eq!(urlencoding("plain-key_1.2~3"), "plain-key_1.2~3");
    }

    #[test]
    fn kinds_are_selected_by_an_empty_or_explicit_list() {
        let all = SearchRequest { query: "x".into(), kinds: vec![], status: None, limit: 10 };
        assert!(wanted(&all, "sandbox"));
        assert!(wanted(&all, "policy"));
        let only = SearchRequest {
            query: "x".into(),
            kinds: vec!["node".into()],
            status: None,
            limit: 10,
        };
        assert!(wanted(&only, "node"));
        assert!(!wanted(&only, "sandbox"));
    }
}
