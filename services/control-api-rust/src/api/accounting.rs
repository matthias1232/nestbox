//! Accounting and the internal ingest the proxy calls.
//!
//! The browser API reads aggregates and rows; the internal routes are called by
//! the accounting proxy with a bearer token, and they are the only writer of
//! `accounting_requests`. Neither returns content: a row is a model, a token
//! count, a cost and a decision.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::api::principal::Auth;
use crate::domain::accounting::{
    AccountingSettings, Direction, NewAccountingRow, Overview, Timeframe, Usage,
};

use crate::error::{ApiError, ErrorCode};
use crate::services::accounting_service::{self, RecordedRequest};
use crate::services::privacy_service::{self, InspectResult};
use crate::state::AppState;

/// The window and the optional sandbox on a read.
#[derive(Debug, Deserialize)]
pub struct ViewQuery {
    #[serde(default)]
    pub timeframe: Option<String>,
    #[serde(default)]
    pub sandbox_id: Option<Uuid>,
    #[serde(default)]
    pub limit: Option<i64>,
}

/// The organisation (or one sandbox) at a glance.
pub async fn overview(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<ViewQuery>,
) -> Result<Json<Overview>, ApiError> {
    let timeframe = parse_timeframe(query.timeframe.as_deref())?;
    Ok(Json(
        accounting_service::overview(
            &state.services,
            &auth.principal,
            timeframe,
            query.sandbox_id,
        )
        .await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct UsageQuery {
    #[serde(default)]
    pub timeframe: Option<String>,
    #[serde(default)]
    pub sandbox_id: Option<Uuid>,
    /// provider, model, sandbox, auth, day, owner, site, organization, agent,
    /// conversation. Default: model.
    #[serde(default)]
    pub group_by: Option<String>,
}

/// Usage by one dimension: tokens, cache split, hit rate, cost and account estimate.
pub async fn usage(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<UsageQuery>,
) -> Result<Json<accounting_service::UsageReport>, ApiError> {
    let timeframe = parse_timeframe(query.timeframe.as_deref())?;
    Ok(Json(
        accounting_service::usage(
            &state.services,
            &auth.principal,
            timeframe,
            query.group_by.as_deref().unwrap_or("model"),
            query.sandbox_id,
        )
        .await?,
    ))
}

/// The price list and the used models that have no price.
pub async fn prices(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<accounting_service::PriceList>, ApiError> {
    Ok(Json(
        accounting_service::prices(&state.services, &auth.principal).await?,
    ))
}

#[derive(Debug, Deserialize)]
pub struct SetPriceRequest {
    pub model: String,
    /// Micros per million tokens.
    pub input_per_mtok: i64,
    pub output_per_mtok: i64,
    #[serde(default)]
    pub cached_per_mtok: Option<i64>,
}

/// Set one model's price for the environment; earlier unpriced calls are priced.
pub async fn put_price(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<SetPriceRequest>,
) -> Result<Json<crate::domain::accounting::Price>, ApiError> {
    let price = crate::domain::accounting::Price {
        input_per_mtok: body.input_per_mtok,
        output_per_mtok: body.output_per_mtok,
        cached_per_mtok: body.cached_per_mtok,
    };
    Ok(Json(
        accounting_service::set_price(&state.services, &auth.principal, &body.model, price).await?,
    ))
}

/// Recent requests, newest first.
pub async fn requests(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<ViewQuery>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let timeframe = parse_timeframe(query.timeframe.as_deref())?;
    let items = accounting_service::requests(
        &state.services,
        &auth.principal,
        timeframe,
        query.sandbox_id,
        query.limit.unwrap_or(100),
    )
    .await?;
    Ok(Json(serde_json::json!({ "items": items })))
}

pub(crate) fn parse_timeframe(raw: Option<&str>) -> Result<Timeframe, ApiError> {
    match raw {
        None => Ok(Timeframe::H24),
        Some(value) => Timeframe::parse(value)
            .ok_or_else(|| ApiError::validation("timeframe must be 5m, 1h, 24h, 7d or 30d.")),
    }
}

/// The retention settings of this environment.
pub async fn get_settings(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<AccountingSettings>, ApiError> {
    Ok(Json(
        accounting_service::settings(&state.services, &auth.principal).await?,
    ))
}

/// A settings save: the whole row, so a partial write cannot clear a field.
#[derive(Debug, Deserialize, ToSchema)]
pub struct SettingsBody {
    pub retention_days: i32,
    #[serde(default = "default_keep_daily")]
    pub keep_daily: bool,
}

fn default_keep_daily() -> bool {
    true
}

pub async fn put_settings(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<SettingsBody>,
) -> Result<Json<AccountingSettings>, ApiError> {
    let update = AccountingSettings {
        retention_days: body.retention_days,
        keep_daily: body.keep_daily,
        updated_by: None,
        updated_at: None,
    };
    Ok(Json(
        accounting_service::set_settings(&state.services, &auth.principal, update).await?,
    ))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct PurgeBody {
    pub days: i32,
}

/// Delete raw rows older than `days`, keeping the daily rollups.
pub async fn purge(
    State(state): State<AppState>,
    auth: Auth,
    Json(body): Json<PurgeBody>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let outcome =
        accounting_service::purge_older_than(&state.services, &auth.principal, body.days).await?;
    Ok(Json(serde_json::json!(outcome)))
}

// --- internal: the proxy ---------------------------------------------------

/// The token the accounting proxy presents.
fn ingest_token() -> Option<String> {
    if let Ok(path) = std::env::var("NESTBOX_ACCOUNTING_TOKEN_FILE")
        && let Ok(value) = std::fs::read_to_string(&path)
    {
        let value = value.trim().to_string();
        if !value.is_empty() {
            return Some(value);
        }
    }
    std::env::var("NESTBOX_ACCOUNTING_TOKEN")
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

pub(crate) fn authorised(headers: &HeaderMap) -> Result<(), ApiError> {
    use sha2::{Digest, Sha256};
    use subtle::ConstantTimeEq;

    let Some(expected) = ingest_token() else {
        return Err(ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            ErrorCode::INTERNAL,
            "The accounting ingest has no token configured.",
        ));
    };
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim();
    let expected_hash = Sha256::digest(expected.as_bytes());
    let presented_hash = Sha256::digest(presented.as_bytes());
    if presented.is_empty() || expected_hash.ct_eq(&presented_hash).unwrap_u8() != 1 {
        return Err(ApiError::unauthenticated(
            "The accounting token is not valid.",
        ));
    }
    Ok(())
}

/// One request as the proxy reports it: metadata and counters only.
#[derive(Debug, Deserialize, ToSchema)]
pub struct RecordBody {
    pub sandbox: String,
    #[serde(default)]
    pub agent_instance: Option<String>,
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub direction: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub status: Option<i32>,
    #[serde(default)]
    pub latency_ms: Option<i32>,
    #[serde(default)]
    pub usage: Option<UsageBody>,
    #[serde(default)]
    pub content_digest: Option<String>,
    #[serde(default)]
    pub privacy_action: Option<String>,
    #[serde(default)]
    pub privacy_detector: Option<String>,
    /// Extra identifiers the proxy attaches to the row, such as the cluster and
    /// the member that answered. Identifiers only: the proxy never sends content.
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
}

/// Read a counter the proxy may send as `null`.
///
/// A provider without cache counters reports `cached_tokens: null`, and
/// `#[serde(default)]` only covers a key that is absent, not one that is null.
/// A null counter is zero, never a rejected request.
fn null_as_zero<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<i64>::deserialize(deserializer)?.unwrap_or(0))
}

#[derive(Debug, Default, Deserialize, ToSchema)]
pub struct UsageBody {
    #[serde(default, deserialize_with = "null_as_zero")]
    pub prompt_tokens: i64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub completion_tokens: i64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub cached_tokens: i64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub reasoning_tokens: i64,
    #[serde(default, deserialize_with = "null_as_zero")]
    pub total_tokens: i64,
}

/// Record one proxied request.
pub async fn ingest(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<RecordBody>,
) -> Result<(StatusCode, Json<RecordedRequest>), ApiError> {
    authorised(&headers)?;
    // The tenant comes from the sandbox the proxy named, not from a guess about
    // how many data centers the appliance holds.
    let environment =
        crate::services::media_service::sandbox_environment(&state.services, &body.sandbox).await?;
    let sandbox_id = sandbox_id_by_name(&state.services, environment, &body.sandbox).await?;
    let usage = body.usage.unwrap_or_default();
    let row = NewAccountingRow {
        environment_id: environment,
        sandbox_id,
        agent_instance: body.agent_instance,
        provider: body.provider,
        model: body.model,
        direction: body
            .direction
            .as_deref()
            .and_then(Direction::parse)
            .unwrap_or(Direction::Out),
        endpoint: body.endpoint,
        status: body.status.unwrap_or(0),
        latency_ms: body.latency_ms.unwrap_or(0),
        usage: Usage::new(
            usage.prompt_tokens,
            usage.completion_tokens,
            usage.cached_tokens,
            usage.reasoning_tokens,
        ),
        content_digest: body.content_digest,
        reported_cost_micros: None,
        privacy_action: body.privacy_action,
        privacy_detector: body.privacy_detector,
        detail: body.detail,
    };
    let recorded = accounting_service::record(&state.services, row).await?;
    Ok((StatusCode::CREATED, Json(recorded)))
}

/// Who may call the inspect endpoint: the appliance, in either of its two
/// shapes.
///
/// The accounting proxy holds the ingest token; the egress broker holds the
/// node's own token, which the control API already verifies for every policy
/// check. Accepting both is not a second trust boundary — both are processes on
/// this appliance, and neither is reachable from a sandbox.
pub(crate) async fn ingest_authorised(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<(), ApiError> {
    if authorised(headers).is_ok() {
        return Ok(());
    }
    let node_id = headers
        .get("x-nestbox-node")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| Uuid::parse_str(value.trim()).ok())
        .ok_or_else(|| ApiError::unauthenticated("The ingest token is not valid."))?;
    let presented = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("")
        .trim();
    if presented.is_empty() {
        return Err(ApiError::unauthenticated("The ingest token is not valid."));
    }
    crate::services::policy_service::authenticate_node(&state.services, node_id, presented).await
}

/// Inspect one body for a proxy.
///
/// Two callers, one endpoint. The accounting proxy knows the sandbox by name,
/// because the agent's SDK names it in its route. The egress broker knows it by
/// id, because Envoy copies the id out of the policy answer into the upstream
/// request. Both are the appliance speaking, and both are authenticated with the
/// ingest token, so the difference is only how the sandbox is found.
#[derive(Debug, Deserialize, ToSchema)]
pub struct InspectBody {
    /// The sandbox's name; used when no id is given.
    #[serde(default)]
    pub sandbox: Option<String>,
    /// The sandbox's id; used by the egress broker.
    #[serde(default)]
    pub sandbox_id: Option<Uuid>,
    #[serde(default)]
    pub direction: Option<String>,
    pub content: String,
    #[serde(default)]
    pub destination: Option<String>,
    /// `egress`, `accounting_proxy`, `mcp` or `test`. Defaults to the accounting
    /// proxy, because that is the caller that predates this field.
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub method: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub mcp_tool: Option<String>,
    #[serde(default)]
    pub conversation_id: Option<String>,
    /// The proxy's `x-request-id` for this request. What joins the finding to
    /// its stored turn and to the live "chat started" event.
    #[serde(default)]
    pub request_ref: Option<String>,
}

/// The privacy decision the proxy acts on.
pub async fn inspect(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<InspectBody>,
) -> Result<Json<InspectResult>, ApiError> {
    use crate::domain::auth::{CredentialSource, Principal, Role};
    use crate::domain::privacy::IncidentSource;

    ingest_authorised(&state, &headers).await?;
    // Which tenant: from the id when the broker sent one, otherwise from the
    // data center the named sandbox lives in — never from a guess about which
    // data center exists.
    let (environment, sandbox_id) = match (body.sandbox_id, body.sandbox.as_deref()) {
        (Some(id), _) => {
            let environment =
                crate::store::postgres::egress::sandbox_environment(&state.services.pool, id)
                    .await
                    .map_err(ApiError::from)?
                    .ok_or_else(|| {
                        ApiError::not_found(
                            ErrorCode::NOT_FOUND,
                            "No such sandbox in this environment.",
                        )
                    })?;
            (environment, id)
        }
        (None, Some(name)) => {
            let environment =
                crate::services::media_service::sandbox_environment(&state.services, name).await?;
            let id = sandbox_id_by_name(&state.services, environment, name).await?;
            (environment, id)
        }
        (None, None) => {
            return Err(ApiError::validation(
                "The inspection names a sandbox by name or by id.",
            ));
        }
    };
    let direction = body
        .direction
        .as_deref()
        .and_then(privacy_service::Direction::parse)
        .unwrap_or(privacy_service::Direction::Inbound);
    let source = body
        .source
        .as_deref()
        .and_then(IncidentSource::parse)
        .unwrap_or(IncidentSource::AccountingProxy);
    // The proxy speaks for the appliance, not for a person: a system principal in
    // the sandbox's own environment, with no user id.
    let system = Principal {
        user_id: Uuid::nil(),
        environment_id: environment,
        role: Role::Admin,
        display_name: "egress proxy".into(),
        via: CredentialSource::Token,
    };
    let context = privacy_service::InspectContext {
        destination: body.destination,
        source,
        method: body.method,
        path: body.path,
        model: body.model,
        mcp_tool: body.mcp_tool,
        conversation_id: body.conversation_id,
        request_ref: body.request_ref,
    };
    Ok(Json(
        privacy_service::inspect_with(
            &state.services,
            &system,
            sandbox_id,
            direction,
            &body.content,
            &context,
        )
        .await?,
    ))
}

/// Resolve a sandbox by name inside one environment.
async fn sandbox_id_by_name(
    ctx: &crate::services::ServiceContext,
    environment: Uuid,
    name: &str,
) -> Result<Uuid, ApiError> {
    let mut scope = crate::store::TenantScope::begin(&ctx.pool, environment)
        .await
        .map_err(ApiError::from)?;
    let id = crate::store::postgres::media::sandbox_id_by_name(&mut scope, name)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    id.ok_or_else(|| {
        ApiError::not_found(ErrorCode::NOT_FOUND, "No such sandbox in this environment.")
    })
}

// --- internal: what the proxy may relay, and the refusal it saw ------------

/// The query of the upstreams call: the mac the sandbox path carries.
#[derive(Debug, Deserialize)]
pub struct UpstreamQuery {
    #[serde(default)]
    pub mac: Option<String>,
}

/// The upstream bases one sandbox may reach, for the accounting proxy.
///
/// The sandbox proves itself in the query: the mac is the value its own model base
/// URLs carry, and a caller without the right one gets `401` before a single base
/// is named (ADR 0073). The proxy caches the answer for 10 s, so this is called at
/// most once per 10 s per sandbox.
pub async fn internal_upstreams(
    State(state): State<AppState>,
    Path(sandbox): Path<String>,
    Query(query): Query<UpstreamQuery>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, ApiError> {
    authorised(&headers)?;
    let answer = crate::services::agent_launch_service::accounting_upstreams(
        &state.services,
        &sandbox,
        query.mac.as_deref(),
    )
    .await?;
    Ok(Json(answer))
}

/// One relay the accounting proxy refused.
#[derive(Debug, Deserialize, ToSchema)]
pub struct DeniedBody {
    /// The sandbox whose request was refused, as the (now proven) path named it.
    pub sandbox: String,
    /// The destination that was asked for and is not allowed.
    pub host: String,
    #[serde(default)]
    pub port: Option<i32>,
    #[serde(default)]
    pub protocol: Option<String>,
}

/// Record one refused relay as a `network` deny event, channel `accounting`.
///
/// A refusal has to leave a trace an operator can answer, so it enters the same
/// telemetry path as a refusal at the egress proxy and reaches `GET /alerts`.
pub async fn internal_denied(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<DeniedBody>,
) -> Result<StatusCode, ApiError> {
    authorised(&headers)?;
    crate::services::agent_launch_service::record_refusal(
        &state.services,
        &body.sandbox,
        &body.host,
        body.port,
        body.protocol.as_deref().unwrap_or("tcp"),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_null_cache_counter_is_zero_not_a_rejected_request() {
        let usage: UsageBody = serde_json::from_value(serde_json::json!({
            "prompt_tokens": 10,
            "completion_tokens": 2,
            "cached_tokens": null,
            "reasoning_tokens": null,
            "total_tokens": 12
        }))
        .expect("a null counter should deserialise");
        assert_eq!(usage.cached_tokens, 0);
        assert_eq!(usage.reasoning_tokens, 0);
        assert_eq!(usage.prompt_tokens, 10);
    }

    #[test]
    fn a_record_body_keeps_the_detail_object() {
        let body: RecordBody = serde_json::from_value(serde_json::json!({
            "sandbox": "sb-1",
            "provider": "anthropic",
            "status": 200,
            "detail": { "cluster_id": "c1", "install_id": "i1" }
        }))
        .expect("the record body should deserialise");
        let detail = body.detail.expect("the detail object should be kept");
        assert_eq!(detail["cluster_id"], "c1");
        assert_eq!(detail["install_id"], "i1");
    }

    #[test]
    fn a_record_body_without_detail_has_none() {
        let body: RecordBody = serde_json::from_value(serde_json::json!({ "sandbox": "sb-1" }))
            .expect("the record body should deserialise");
        assert!(body.detail.is_none());
    }
}
