//! One search across the records the console can open.
//!
//! The handler parses the query and delegates. Which kinds a caller may read,
//! how many rows come back, and what a hit is called live in
//! `services::search_service`; this file does not decide any of it.

use axum::Json;
use axum::extract::{Query, State};
use serde::Deserialize;

use crate::api::principal::Auth;
use crate::error::ApiError;
use crate::services::search_service::{self, SearchRequest, SearchResponse};
use crate::state::AppState;

/// The palette's query: a fragment, an optional kind filter, an optional state.
#[derive(Debug, Deserialize)]
pub struct SearchQuery {
    /// The fragment a person typed. Empty returns nothing.
    pub q: Option<String>,
    /// Comma-separated kinds: `sandbox,node,model,policy`. Empty means all.
    pub types: Option<String>,
    /// An exact state, e.g. `running` or `online`.
    pub status: Option<String>,
    pub limit: Option<usize>,
}

/// Search the records the caller may read.
pub async fn search(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<SearchQuery>,
) -> Result<Json<SearchResponse>, ApiError> {
    let kinds = query
        .types
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .map(str::to_string)
        .collect();

    let request = SearchRequest {
        query: query.q.unwrap_or_default(),
        kinds,
        status: query.status,
        limit: query.limit.unwrap_or(20),
    };

    let response = search_service::search(&state.services, &auth.principal, request).await?;
    Ok(Json(response))
}
