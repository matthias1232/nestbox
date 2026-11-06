//! Allow one destination for a while, from the live view.
//!
//! A quick allow is a normal allow rule with an end: it is created by the same
//! service that creates every rule (so validation, cache invalidation and the
//! gateway policy push are the same), and the reconcile pass deletes it when its
//! time is up.

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::domain::auth::{CredentialSource, Permission, Principal, Role};
use crate::domain::policy::{
    Enforcement, Matcher, MatcherKind, NetworkRule, RuleAction, RuleProtocol,
};
use crate::error::{ApiError, ErrorCode};
use crate::services::access_control::require;
use crate::services::{policy_service, ServiceContext};
use crate::store::postgres::audit::{self, NewAuditEvent};
use crate::store::postgres::policies as store;
use crate::store::TenantScope;

/// Body of `POST /sandboxes/{id}/quick-allow`.
#[derive(Debug, Clone, Deserialize, ToSchema)]
pub struct QuickAllowRequest {
    pub host: String,
    pub port: Option<i32>,
    /// 15, 60, 1440, or `None` for a permanent rule.
    pub minutes: Option<i64>,
}

/// One expiring allow rule.
#[derive(Debug, Clone, serde::Serialize, ToSchema)]
pub struct QuickAllowRule {
    pub rule_id: Uuid,
    pub host: String,
    pub port: Option<i32>,
    pub expires_at: Option<DateTime<Utc>>,
}

/// The durations a quick allow offers, in minutes.
///
/// A closed list rather than a free number: the point of the button is one
/// decision with an obvious end, and an arbitrary duration would let a mistyped
/// value turn a "for now" into something nobody notices.
const ALLOWED_MINUTES: [i64; 3] = [15, 60, 1440];

/// Check the body without touching a database.
///
/// Kept separate from [`create`] so the rules can be tested as rules: the four
/// durations, a host that is a plain DNS name (or a `*.` wildcard), a port in
/// range, and a destination that is not inside the platform (ADR 0074). Anything
/// else is a validation error, never a silently repaired rule, because a quick
/// allow that matches more than the operator saw is a hole.
///
/// The floor is the one in [`crate::domain::destination`], the same one a stored
/// rule passes: on the appliance a sandbox shares the `control` network with
/// `postgres`, `control-api` and `egress-proxy`, so `postgres:5432` from a
/// member's quick allow is not a website, it is the database. A private address
/// (RFC 1918) stays available to an administrator, because a LAN model endpoint
/// is a destination the operator has to release.
pub fn validate_quick_allow(request: &QuickAllowRequest, role: Role) -> Result<(), ApiError> {
    if let Some(minutes) = request.minutes {
        if !ALLOWED_MINUTES.contains(&minutes) {
            return Err(ApiError::validation(
                "A quick allow lasts 15 minutes, 1 hour, 24 hours, or until it is removed.",
            ));
        }
    }

    let host = request.host.trim();
    if host.is_empty() || host.chars().count() > 253 {
        return Err(ApiError::validation(
            "A destination needs a host name of 1 to 253 characters.",
        ));
    }
    // A leading `*.` is the one wildcard this endpoint accepts; the rest of the
    // name is one plain DNS name. Rejecting uppercase here is deliberate: the
    // stored rule is compared verbatim by the decider, so two spellings of the
    // same name would otherwise be two different rules.
    let name = host.strip_prefix("*.").unwrap_or(host);
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
    {
        return Err(ApiError::validation(
            "A destination is a lowercase host name: a-z, 0-9, '.', '-', optionally starting with '*.'.",
        ));
    }

    if let Some(port) = request.port {
        if !(1..=65535).contains(&port) {
            return Err(ApiError::validation("A port is between 1 and 65535."));
        }
    }

    if let Some(message) = crate::domain::destination::refuse_pattern(host, role == Role::Admin) {
        return Err(ApiError::validation(message));
    }
    Ok(())
}

/// The sandbox's owner, and the 404 when the caller may not speak for it.
///
/// A sandbox that is not the caller's is reported as absent rather than as
/// forbidden: whether somebody else's sandbox exists is itself something a
/// member may not learn. Row-level security already hides the row for a
/// non-admin, so the explicit owner comparison repeats the same answer instead
/// of relying on only one of the two controls.
async fn require_owned_sandbox(
    scope: &mut TenantScope<'_>,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<(), ApiError> {
    let owner: Option<Option<Uuid>> = sqlx::query_scalar(
        "SELECT owner_user_id FROM sandboxes WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(sandbox_id)
    .fetch_optional(scope.connection())
    .await
    .map_err(|error| ApiError::from(crate::store::map_sqlx_error(error)))?;

    let not_found =
        || ApiError::not_found(ErrorCode::NOT_FOUND, "No such sandbox in this environment.");
    let Some(owner) = owner else {
        return Err(not_found());
    };
    if principal.role != Role::Admin && owner != Some(principal.user_id) {
        return Err(not_found());
    }
    Ok(())
}

/// The rule a quick allow should create: an ordinary allow, for one sandbox.
fn rule_for(principal: &Principal, sandbox_id: Uuid, host: &str, port: Option<i32>) -> NetworkRule {
    let mut matchers = vec![Matcher {
        kind: MatcherKind::Host,
        value: Some(host.to_string()),
    }];
    if let Some(port) = port {
        matchers.push(Matcher {
            kind: MatcherKind::Port,
            value: Some(port.to_string()),
        });
    }
    NetworkRule {
        // The database assigns the id; `create_rule` treats a supplied one as
        // the caller guessing, which would let this overwrite a row.
        id: Uuid::nil(),
        environment_id: principal.environment_id,
        policy_id: None,
        sandbox_id: Some(sandbox_id),
        name: format!("quick allow {host}"),
        action: RuleAction::Allow,
        host: host.to_string(),
        port,
        // The endpoint allows a destination, not one wire protocol of it; the
        // decider reads `rest` as "any HTTP-shaped request".
        protocol: RuleProtocol::Rest,
        methods: Vec::new(),
        binaries: Vec::new(),
        matchers,
        enforcement: Enforcement::Enforced,
        priority: 100,
        enabled: true,
        version: 1,
    }
}

/// Create the rule.
pub async fn create(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
    request: QuickAllowRequest,
) -> Result<QuickAllowRule, ApiError> {
    require(principal, Permission::SandboxPolicy)?;
    validate_quick_allow(&request, principal.role)?;
    let host = request.host.trim().to_string();
    let expires_at = request
        .minutes
        .map(|minutes| Utc::now() + Duration::minutes(minutes));

    {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal)
            .await
            .map_err(ApiError::from)?;
        require_owned_sandbox(&mut scope, principal, sandbox_id).await?;
        scope.commit().await.map_err(ApiError::from)?;
    }

    // `create_rule_expiring` validates, writes the rule and its deadline in one
    // insert, invalidates the cache and pushes the gateway policy, which is
    // exactly why a quick allow goes through it rather than inserting a row of
    // its own. The deadline is part of the insert because a rule written first
    // and given its end afterwards is a permanent rule if the process stops in
    // between — the one outcome a time-limited release must never have.
    let created = policy_service::create_rule_expiring(
        ctx,
        principal,
        rule_for(principal, sandbox_id, &host, request.port),
        expires_at,
    )
    .await?;

    // The audit is the only remaining second transaction. It can no longer leave
    // a permanent rule behind, but an unrecorded release is still worse than a
    // retried one, so a failed audit removes the rule again.
    let outcome = async {
        let mut scope = TenantScope::begin_for(&ctx.pool, principal)
            .await
            .map_err(ApiError::from)?;
        let detail = serde_json::json!({
            "host": created.host,
            "port": created.port,
            "minutes": request.minutes,
            "sandbox_id": sandbox_id,
            "expires_at": expires_at,
        });
        audit::record(
            &mut scope,
            NewAuditEvent {
                actor_id: Some(principal.user_id),
                actor_label: &principal.display_name,
                kind: "rule.quick_allow",
                subject_type: Some("network_rule"),
                subject_id: Some(created.id),
                detail: &detail,
                request_id: None,
            },
        )
        .await
        .map_err(ApiError::from)?;
        scope.commit().await.map_err(ApiError::from)
    }
    .await;

    if let Err(error) = outcome {
        if let Err(cleanup) = policy_service::delete_rule(ctx, principal, created.id).await {
            tracing::warn!(
                rule_id = %created.id,
                code = cleanup.code.0,
                "could not remove a quick allow whose audit row was not written"
            );
        }
        return Err(error);
    }

    Ok(QuickAllowRule {
        rule_id: created.id,
        host: created.host,
        port: created.port,
        expires_at,
    })
}

/// The expiring rules of one sandbox.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
    sandbox_id: Uuid,
) -> Result<Vec<QuickAllowRule>, ApiError> {
    require(principal, Permission::SandboxPolicy)?;
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    require_owned_sandbox(&mut scope, principal, sandbox_id).await?;
    let rows = store::expiring_for_sandbox(&mut scope, sandbox_id)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(rows
        .into_iter()
        .map(|(rule_id, host, port, expires_at)| QuickAllowRule {
            rule_id,
            host,
            port,
            expires_at,
        })
        .collect())
}

/// Delete the rules whose time is up. Returns how many.
///
/// Runs from the reconcile loop, which has no request and therefore no tenant.
/// Each rule is deleted through `delete_rule` with a system principal of its own
/// environment, so cache invalidation and the gateway push happen exactly as
/// they do for a manual delete. One failing rule is logged and skipped: a single
/// bad row must not stop the rest from expiring.
pub async fn expire_due(ctx: &ServiceContext) -> Result<u64, ApiError> {
    let due = store::due_rules(&ctx.pool).await.map_err(ApiError::from)?;
    let mut deleted = 0u64;
    for (environment_id, rule_id, sandbox_id) in due {
        let system = Principal {
            // The appliance is acting, not a person: the nil id is the same
            // convention the ingest endpoints use for their system principal.
            user_id: Uuid::nil(),
            environment_id,
            role: Role::Admin,
            display_name: "rule expiry".into(),
            via: CredentialSource::Token,
        };
        if let Err(error) = policy_service::delete_rule(ctx, &system, rule_id).await {
            tracing::warn!(
                rule_id = %rule_id,
                code = error.code.0,
                message = %error.message,
                "could not expire a rule"
            );
            continue;
        }
        deleted += 1;

        let detail = serde_json::json!({ "sandbox_id": sandbox_id });
        let audit = async {
            let mut scope = TenantScope::begin_for(&ctx.pool, &system)
                .await
                .map_err(ApiError::from)?;
            audit::record(
                &mut scope,
                NewAuditEvent {
                    // No user did this: the reconcile pass did. `actor_id` is a
                    // foreign key to `users`, and the nil id is not a row there,
                    // so naming one made the insert fail and the expiry of a
                    // rule went unrecorded (ADR 0074). `actor_label` carries who
                    // acted when there is no user to name.
                    actor_id: None,
                    actor_label: "rule expiry",
                    kind: "rule.expired",
                    subject_type: Some("network_rule"),
                    subject_id: Some(rule_id),
                    detail: &detail,
                    request_id: None,
                },
            )
            .await
            .map_err(ApiError::from)?;
            scope.commit().await.map_err(ApiError::from)
        }
        .await;
        if let Err(error) = audit {
            tracing::warn!(
                rule_id = %rule_id,
                code = error.code.0,
                "could not record the expiry of a rule"
            );
        }
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(host: &str, port: Option<i32>, minutes: Option<i64>) -> QuickAllowRequest {
        QuickAllowRequest {
            host: host.to_string(),
            port,
            minutes,
        }
    }

    #[test]
    fn accepted_durations_are_the_three_offered_and_permanent() {
        for minutes in [None, Some(15), Some(60), Some(1440)] {
            assert!(
                validate_quick_allow(&request("example.com", None, minutes), Role::Member).is_ok()
            );
        }
    }

    #[test]
    fn any_other_duration_is_rejected() {
        for minutes in [Some(0), Some(1), Some(14), Some(16), Some(90), Some(1441), Some(-15)] {
            assert!(
                validate_quick_allow(&request("example.com", None, minutes), Role::Member).is_err(),
                "{minutes:?} must not be accepted"
            );
        }
    }

    #[test]
    fn a_plain_host_is_accepted() {
        for host in ["example.com", "api.example.com", "9.9.9.9"] {
            assert!(
                validate_quick_allow(&request(host, Some(443), Some(15)), Role::Member).is_ok()
            );
        }
    }

    #[test]
    fn a_leading_wildcard_is_accepted() {
        assert!(
            validate_quick_allow(&request("*.example.com", None, Some(60)), Role::Member).is_ok()
        );
    }

    /// The floor of ADR 0074. On the appliance a sandbox shares its network with
    /// the control plane and its database, so these names are not websites.
    #[test]
    fn a_member_cannot_allow_an_internal_destination() {
        for host in [
            "postgres",
            "control-api",
            "egress-proxy",
            "localhost",
            "127.0.0.1",
            "169.254.169.254",
            "*.com",
            "10.0.0.5",
            "10.90.92.30",
        ] {
            assert!(
                validate_quick_allow(&request(host, Some(443), Some(15)), Role::Member).is_err(),
                "{host:?} must not be quick-allowed by a member"
            );
        }
    }

    #[test]
    fn an_administrator_may_allow_a_private_address_but_not_the_platform() {
        assert!(
            validate_quick_allow(&request("10.90.92.30", Some(20128), Some(15)), Role::Admin)
                .is_ok(),
            "a LAN model endpoint is a legitimate destination"
        );
        for host in [
            "postgres",
            "control-api",
            "localhost",
            "127.0.0.1",
            "169.254.169.254",
            "*.com",
        ] {
            assert!(
                validate_quick_allow(&request(host, Some(443), Some(15)), Role::Admin).is_err(),
                "{host:?} must stay refused for an administrator"
            );
        }
    }

    #[test]
    fn a_bad_host_is_rejected() {
        for host in [
            "",
            " ",
            "*.", // the wildcard alone names nothing
            "exa mple.com",
            "https://example.com",
            "example.com/path",
            "Example.com",
            "example.com:443",
            "exämple.com",
            "*example.com",
        ] {
            assert!(
                validate_quick_allow(&request(host, None, None), Role::Member).is_err(),
                "{host:?} must not be accepted"
            );
        }
    }

    #[test]
    fn a_host_longer_than_253_characters_is_rejected() {
        // A dotted name, because a single label is refused by the destination
        // floor before its length is even the question (ADR 0074).
        let long = format!("{}.example.com", "a".repeat(242));
        assert_eq!(long.chars().count(), 254);
        assert!(validate_quick_allow(&request(&long, None, None), Role::Member).is_err());
        let longest = format!("{}.example.com", "a".repeat(241));
        assert_eq!(longest.chars().count(), 253);
        assert!(validate_quick_allow(&request(&longest, None, None), Role::Member).is_ok());
    }

    #[test]
    fn a_port_outside_the_range_is_rejected() {
        for port in [Some(0), Some(-1), Some(65536)] {
            assert!(
                validate_quick_allow(&request("example.com", port, None), Role::Member).is_err()
            );
        }
        for port in [Some(1), Some(443), Some(65535)] {
            assert!(
                validate_quick_allow(&request("example.com", port, None), Role::Member).is_ok()
            );
        }
    }

    #[test]
    fn the_rule_is_an_allow_for_the_sandbox_with_a_host_matcher() {
        let principal = Principal {
            user_id: Uuid::nil(),
            environment_id: Uuid::nil(),
            role: Role::Admin,
            display_name: "test".into(),
            via: CredentialSource::Token,
        };
        let sandbox = Uuid::nil();
        let rule = rule_for(&principal, sandbox, "example.com", Some(443));
        assert_eq!(rule.action, RuleAction::Allow);
        assert_eq!(rule.sandbox_id, Some(sandbox));
        assert_eq!(rule.name, "quick allow example.com");
        assert!(rule.enabled);
        assert_eq!(rule.matchers.len(), 2);
    }
}
