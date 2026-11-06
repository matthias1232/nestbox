//! A rule that expires is deleted once, and its end is audited (ADR 0074).
//!
//! Two defects met here. A quick allow wrote the rule first and its `expires_at`
//! afterwards, so a process that stopped in between left a permanent rule behind.
//! And the expiry audit named the nil user, which is not a row in `users`, so the
//! foreign key failed, the rule was deleted anyway, and `rule.expired` was never
//! written (A15).
//!
//! Written by R2-F3, run against a real PostgreSQL:
//!
//!   export TEST_DATABASE_URL='postgres://core@127.0.0.1:55432/postgres'
//!   cargo test --test rule_expiry -- --test-threads=1

use std::str::FromStr;
use std::sync::Arc;

use chrono::{Duration, Utc};
use sqlx::postgres::PgConnectOptions;
use sqlx::{PgPool, Row};
use tokio::sync::OnceCell;
use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::domain::policy::{
    Enforcement, Matcher, MatcherKind, NetworkRule, RuleAction, RuleProtocol,
};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::services::policy_service;
use nestbox_control_api::services::quick_allow;
use nestbox_control_api::services::ServiceContext;

/// The database this suite owns.
const DATABASE: &str = "nestbox_r2f3_expiry";

static READY: OnceCell<bool> = OnceCell::const_new();

/// Create the suite's database once per process, then migrate it.
async fn ready() -> bool {
    *READY
        .get_or_init(|| async {
            let Ok(url) = std::env::var("TEST_DATABASE_URL") else {
                return false;
            };
            let Ok(options) = PgConnectOptions::from_str(&url) else {
                return false;
            };
            let Ok(admin) = PgPool::connect_with(options.clone().database("postgres")).await else {
                return false;
            };
            let _ = sqlx::query(&format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"))
                .execute(&admin)
                .await;
            if sqlx::query(&format!("CREATE DATABASE {DATABASE}"))
                .execute(&admin)
                .await
                .is_err()
            {
                return false;
            }
            let Ok(pool) = PgPool::connect_with(options.database(DATABASE)).await else {
                return false;
            };
            sqlx::migrate!("./migrations").run(&pool).await.is_ok()
        })
        .await
}

/// A pool for one test.
async fn pool() -> Option<PgPool> {
    if !ready().await {
        return None;
    }
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?;
    PgPool::connect_with(options.database(DATABASE)).await.ok()
}

/// The environment, one sandbox on the local node, and a context to write through.
struct Fixture {
    pool: PgPool,
    ctx: ServiceContext,
    principal: Principal,
    environment_id: Uuid,
    sandbox_id: Uuid,
}

async fn fixture() -> Option<Fixture> {
    let pool = pool().await?;
    let environment_id: Uuid =
        sqlx::query_scalar("SELECT id FROM environments WHERE slug = 'default'")
            .fetch_one(&pool)
            .await
            .ok()?;
    let cluster_id: Uuid =
        sqlx::query_scalar("SELECT id FROM clusters WHERE environment_id = $1 ORDER BY id LIMIT 1")
            .bind(environment_id)
            .fetch_one(&pool)
            .await
            .ok()?;
    let node_id: Uuid =
        sqlx::query_scalar("SELECT id FROM nodes WHERE is_local ORDER BY id LIMIT 1")
            .fetch_one(&pool)
            .await
            .ok()?;
    let sandbox_id: Uuid = sqlx::query_scalar(
        "INSERT INTO sandboxes (environment_id, cluster_id, node_id, name, image)
         VALUES ($1, $2, $3, $4, 'ubuntu:24.04') RETURNING id",
    )
    .bind(environment_id)
    .bind(cluster_id)
    .bind(node_id)
    .bind(format!("expiry-{}", &Uuid::new_v4().simple().to_string()[..8]))
    .fetch_one(&pool)
    .await
    .ok()?;

    let dir = tempfile::tempdir().ok()?;
    let ctx = ServiceContext::new(
        pool.clone(),
        Arc::new(FakeRuntime::new()),
        Arc::new(LocalBus::new()),
        dir.path().to_path_buf(),
    );
    // The directory has to outlive the context, so it is leaked into the test
    // process; every test in this file is short-lived.
    std::mem::forget(dir);

    let principal = Principal {
        user_id: Uuid::nil(),
        environment_id,
        role: Role::Admin,
        display_name: "rule expiry test".into(),
        via: CredentialSource::Token,
    };

    Some(Fixture {
        pool,
        ctx,
        principal,
        environment_id,
        sandbox_id,
    })
}

/// One allow rule for a sandbox, as the quick allow writes it.
fn rule(environment_id: Uuid, sandbox_id: Uuid, host: &str) -> NetworkRule {
    NetworkRule {
        id: Uuid::nil(),
        environment_id,
        policy_id: None,
        sandbox_id: Some(sandbox_id),
        name: format!("quick allow {host}"),
        action: RuleAction::Allow,
        host: host.to_string(),
        port: Some(443),
        protocol: RuleProtocol::Rest,
        methods: vec![],
        binaries: vec![],
        matchers: vec![
            Matcher {
                kind: MatcherKind::Host,
                value: Some(host.to_string()),
            },
            Matcher {
                kind: MatcherKind::Port,
                value: Some("443".to_string()),
            },
        ],
        enforcement: Enforcement::Enforced,
        priority: 100,
        enabled: true,
        version: 1,
    }
}

/// The one test of this package that needs a database: a rule with an end is
/// written with that end in the same insert, deleted when its time is up, and
/// audited exactly once without naming a user.
#[tokio::test]
async fn an_expired_rule_is_deleted_and_audited_once_without_a_user() {
    let Some(fx) = fixture().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };

    // A rule whose end is already past, one with a future end, and a permanent
    // rule: only the first is due.
    let past = Utc::now() - Duration::minutes(5);
    let due = policy_service::create_rule_expiring(
        &fx.ctx,
        &fx.principal,
        rule(fx.environment_id, fx.sandbox_id, "past.example.net"),
        Some(past),
    )
    .await
    .expect("create a rule that is already due");

    let stored: Option<chrono::DateTime<Utc>> =
        sqlx::query_scalar("SELECT expires_at FROM network_rules WHERE id = $1")
            .bind(due.id)
            .fetch_one(&fx.pool)
            .await
            .expect("read the deadline");
    assert!(
        stored.is_some(),
        "the deadline must arrive with the insert, not in a second statement"
    );

    let future = policy_service::create_rule_expiring(
        &fx.ctx,
        &fx.principal,
        rule(fx.environment_id, fx.sandbox_id, "future.example.net"),
        Some(Utc::now() + Duration::hours(1)),
    )
    .await
    .expect("create a rule with a future end");
    let permanent = policy_service::create_rule_expiring(
        &fx.ctx,
        &fx.principal,
        rule(fx.environment_id, fx.sandbox_id, "permanent.example.net"),
        None,
    )
    .await
    .expect("create a permanent rule");

    let deleted = quick_allow::expire_due(&fx.ctx)
        .await
        .expect("the reconcile pass runs");
    assert!(deleted >= 1, "the due rule is deleted");

    let gone: i64 = sqlx::query_scalar("SELECT count(*) FROM network_rules WHERE id = $1")
        .bind(due.id)
        .fetch_one(&fx.pool)
        .await
        .expect("count the due rule");
    assert_eq!(gone, 0, "a rule past its end is deleted");

    for kept in [future.id, permanent.id] {
        let present: i64 = sqlx::query_scalar("SELECT count(*) FROM network_rules WHERE id = $1")
            .bind(kept)
            .fetch_one(&fx.pool)
            .await
            .expect("count a rule that is not due");
        assert_eq!(present, 1, "a rule that has not expired stays");
    }

    let rows = sqlx::query(
        "SELECT actor_id, actor_label, detail
           FROM audit_events
          WHERE kind = 'rule.expired' AND subject_id = $1",
    )
    .bind(due.id)
    .fetch_all(&fx.pool)
    .await
    .expect("read the expiry audit");

    assert_eq!(rows.len(), 1, "one expiry is one audit row");
    let row = &rows[0];
    let actor_id: Option<Uuid> = row.get("actor_id");
    assert_eq!(
        actor_id, None,
        "nobody did this, and the nil id is not a user row"
    );
    assert_eq!(row.get::<String, _>("actor_label"), "rule expiry");
    let detail: serde_json::Value = row.get("detail");
    assert_eq!(
        detail.get("sandbox_id").and_then(|value| value.as_str()),
        Some(fx.sandbox_id.to_string().as_str()),
        "the audit row names the sandbox whose rule ended"
    );
}
