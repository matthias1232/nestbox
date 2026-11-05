//! Alerts: refused destinations awaiting an answer (package B08).

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use uuid::Uuid;

use super::{ServiceContext, require};
use crate::domain::alerts::AlertView;
use crate::domain::auth::{Permission, Principal};
use crate::domain::telemetry::{Decision, LiveEvent, TelemetryEvent};
use crate::error::ApiError;
use crate::store::TenantScope;
use crate::store::postgres::alerts as alert_store;
use crate::store::postgres::sandboxes as sandbox_store;

/// Open alerts in the last `window_minutes`, optionally for one sandbox.
///
/// Row-level security on `sandboxes` already limits a member to their own sandboxes.
pub async fn list(
    ctx: &ServiceContext,
    principal: &Principal,
    window_minutes: i64,
    sandbox: Option<Uuid>,
) -> Result<Vec<AlertView>, ApiError> {
    require(principal, Permission::TelemetryRead)?;
    let since = Utc::now() - chrono::Duration::minutes(window_minutes);
    let mut scope = TenantScope::begin_for(&ctx.pool, principal)
        .await
        .map_err(ApiError::from)?;
    let own = crate::services::sandbox_service::own_proxy_hosts();
    let items = alert_store::refused_grouped(&mut scope, since, sandbox, &own)
        .await
        .map_err(ApiError::from)?;
    scope.commit().await.map_err(ApiError::from)?;
    Ok(items)
}

/// Publish an `alert` live event for every refused network or DNS event just stored.
///
/// The sandbox's name is read once per sandbox in the batch and remembered for a minute
/// (`sandbox_label`): the live card has to say which sandbox was refused, and a UUID is not
/// a name an operator can look for. A failed read leaves the id in place, so an ingest never
/// fails because a label could not be loaded; the console refreshes the list anyway.
/// `count` is 1 per event.
pub async fn publish_if_refused(
    ctx: &ServiceContext,
    environment_id: Uuid,
    events: &[TelemetryEvent],
) {
    let own = crate::services::sandbox_service::own_proxy_hosts();
    // One lookup per sandbox, not per event: a storm of refusals of one destination is one name.
    let mut labels: HashMap<Uuid, String> = HashMap::new();
    for event in events {
        let Some(mut alert) = alert_of(event, &own) else {
            continue;
        };
        let label = match labels.get(&alert.sandbox_id) {
            Some(label) => label.clone(),
            None => {
                let label = sandbox_label(ctx, environment_id, alert.sandbox_id).await;
                labels.insert(alert.sandbox_id, label.clone());
                label
            }
        };
        alert.sandbox_name = label;
        let value = match serde_json::to_value(&alert) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "cannot serialise an alert");
                continue;
            }
        };
        ctx.bus.publish(LiveEvent::Alert {
            environment_id,
            sandbox_id: Some(alert.sandbox_id),
            alert: value,
        });
    }
}

/// How long one sandbox name is remembered for the live alert, in seconds.
///
/// A short life is enough: the console replaces the live card with the grouped list on its
/// next poll, and a rename shows up within a minute.
const NAME_TTL: Duration = Duration::from_secs(60);

/// The name cache of the publish path.
fn name_cache() -> &'static Mutex<HashMap<Uuid, (String, Instant)>> {
    static NAMES: OnceLock<Mutex<HashMap<Uuid, (String, Instant)>>> = OnceLock::new();
    NAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A cached name, when it is still fresh.
fn cached_name(sandbox_id: Uuid, now: Instant) -> Option<String> {
    let cache = name_cache().lock().ok()?;
    let (name, at) = cache.get(&sandbox_id)?;
    (now.duration_since(*at) < NAME_TTL).then(|| name.clone())
}

/// The name of one sandbox for the live alert: the cache first, then one scoped read.
///
/// The publish path is hot, so a name read is amortised over a minute; an unreadable row
/// falls back to the id, because a label must never turn a stored refusal into a failed
/// ingest.
async fn sandbox_label(ctx: &ServiceContext, environment_id: Uuid, sandbox_id: Uuid) -> String {
    if let Some(name) = cached_name(sandbox_id, Instant::now()) {
        return name;
    }
    let read = async {
        let mut scope = TenantScope::begin(&ctx.pool, environment_id).await.ok()?;
        let sandbox = sandbox_store::get(&mut scope, sandbox_id).await.ok()?;
        scope.commit().await.ok()?;
        Some(sandbox.name)
    }
    .await;
    let Some(name) = read else {
        return sandbox_id.to_string();
    };
    if let Ok(mut cache) = name_cache().lock() {
        // Bounded: names live a minute, and the map is dropped with the process.
        if cache.len() > 4096 {
            cache.clear();
        }
        cache.insert(sandbox_id, (name.clone(), Instant::now()));
    }
    name
}

/// The alert a refused network or DNS event stands for; `None` for anything else.
///
/// `own_proxies` are the sandbox's own proxy hosts: a refusal of one of them is the
/// sandbox failing to reach its way out, not a destination awaiting an answer.
fn alert_of(event: &TelemetryEvent, own_proxies: &[String]) -> Option<AlertView> {
    let is_own = |host: &str| own_proxies.iter().any(|own| own.eq_ignore_ascii_case(host));
    match event {
        TelemetryEvent::Network(e) if e.decision == Decision::Deny => {
            let sandbox_id = e.sandbox_id?;
            if is_own(&e.destination) {
                return None;
            }
            let port = e.port.unwrap_or(0);
            Some(view(
                sandbox_id,
                &e.destination,
                port,
                &e.protocol,
                e.channel.as_deref().unwrap_or("proxy"),
                e.ts,
            ))
        }
        TelemetryEvent::Dns(e) if e.decision == Decision::Deny => {
            let sandbox_id = e.sandbox_id?;
            if is_own(&e.hostname) {
                return None;
            }
            Some(view(sandbox_id, &e.hostname, 0, "dns", "dns", e.ts))
        }
        _ => None,
    }
}

/// One single-event alert.
fn view(
    sandbox_id: Uuid,
    host: &str,
    port: i32,
    protocol: &str,
    channel: &str,
    ts: DateTime<Utc>,
) -> AlertView {
    AlertView {
        id: crate::domain::alerts::alert_id(sandbox_id, host, port),
        sandbox_id,
        // The publish path replaces this with the sandbox's name (`sandbox_label`); the id
        // stands in until then, so a card is never blank.
        sandbox_name: sandbox_id.to_string(),
        host: host.to_ascii_lowercase(),
        port,
        protocol: protocol.to_string(),
        channel: channel.to_string(),
        count: 1,
        first_at: ts,
        last_at: ts,
        decision: "blocked".to_string(),
        reason: "no_rule".to_string(),
        would_deny: false,
        owner: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::telemetry::DnsEvent;

    fn dns(decision: Decision) -> TelemetryEvent {
        TelemetryEvent::Dns(DnsEvent {
            id: Uuid::nil(),
            environment_id: Uuid::nil(),
            sandbox_id: Some(Uuid::nil()),
            ts: Utc::now(),
            hostname: "Bad.Example.net".to_string(),
            resolver: None,
            decision,
            binary: None,
            correlation_id: None,
        })
    }

    #[test]
    fn a_cached_name_lives_for_a_minute() {
        let id = Uuid::new_v4();
        let at = Instant::now();
        name_cache()
            .lock()
            .expect("cache")
            .insert(id, ("desktop-01".into(), at));
        assert_eq!(
            cached_name(id, at + Duration::from_secs(59)).as_deref(),
            Some("desktop-01")
        );
        assert_eq!(cached_name(id, at + NAME_TTL), None);
        assert_eq!(cached_name(Uuid::new_v4(), at), None);
    }

    #[test]
    fn a_refused_lookup_becomes_an_alert() {
        let alert = alert_of(&dns(Decision::Deny), &[]);
        assert_eq!(
            alert.map(|a| (a.host, a.channel, a.count)),
            Some(("bad.example.net".into(), "dns".into(), 1))
        );
    }

    #[test]
    fn an_allowed_lookup_is_no_alert() {
        assert!(alert_of(&dns(Decision::Allow), &[]).is_none());
    }
}
