//! A deployment plan is answered without creating anything (ADR 0071).
//!
//! What a pure function cannot prove: that the service reads the pack, resolves
//! the image and leaves no row behind. This suite asks for a plan and then
//! counts the environment's sandboxes.
//!
//!   createdb -h /tmp/opencode/pgtest -p 55432 nestbox_deploy
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_deploy?host=/tmp/opencode/pgtest'
//!   cargo test --test deployment_plan -- --test-threads=1
//!
//! Skips cleanly without `TEST_DATABASE_URL`.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::services::ServiceContext;
use nestbox_control_api::services::deployment_service::{self, PlanRequest, PlanSandboxRequest};

const ENVIRONMENT: &str = "00000000-0000-0000-0000-000000000002";

fn uuid(value: &str) -> Uuid {
    Uuid::from_str(value).unwrap_or_else(|_| Uuid::nil())
}

async fn connect() -> Option<sqlx::PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = sqlx::PgPool::connect(&url).await.ok()?;
    let _ = sqlx::query("DROP SCHEMA IF EXISTS public CASCADE")
        .execute(&pool)
        .await;
    let _ = sqlx::query("CREATE SCHEMA public").execute(&pool).await;
    let _ = sqlx::query(
        "DO $$BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'nestbox_app') THEN
                CREATE ROLE nestbox_app LOGIN;
            END IF;
        END$$",
    )
    .execute(&pool)
    .await;
    let _ = sqlx::query("GRANT USAGE, CREATE ON SCHEMA public TO nestbox_app")
        .execute(&pool)
        .await;
    sqlx::migrate!("./migrations").run(&pool).await.ok()?;
    Some(pool)
}

fn context(pool: &sqlx::PgPool) -> ServiceContext {
    ServiceContext::new(
        pool.clone(),
        Arc::new(FakeRuntime::new()),
        Arc::new(LocalBus::new()),
        PathBuf::from(std::env::temp_dir()),
    )
}

/// A signed-in administrator of the seeded default data center.
async fn principal(pool: &sqlx::PgPool) -> Principal {
    let user_id: Uuid = sqlx::query_scalar(
        "INSERT INTO users (organization_id, email, display_name, password_hash, role)
         VALUES ('00000000-0000-0000-0000-000000000001', $1, 'Test', 'x', 'admin')
         RETURNING id",
    )
    .bind(format!("plan-{}@example.test", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .expect("insert user");
    Principal {
        user_id,
        environment_id: uuid(ENVIRONMENT),
        role: Role::Admin,
        display_name: "test".into(),
        via: CredentialSource::Token,
    }
}

fn entry(name: &str, digest: Option<String>) -> PlanSandboxRequest {
    PlanSandboxRequest {
        name: name.into(),
        role: "agent".into(),
        pack_key: "hermes".into(),
        image: "ghcr.io/nestbox/hermes".into(),
        image_digest: digest,
        baseline_key: None,
        tools: Vec::new(),
        ports: Vec::new(),
        memory_limit: "2Gi".into(),
        cpu_limit: 1.0,
        pids_limit: 512,
        gpu_count: 0,
        node: None,
        login: "gateway".into(),
        egress_mode: "forward_proxy".into(),
    }
}

async fn count(pool: &sqlx::PgPool, name: &str) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM sandboxes WHERE environment_id = $1 AND name = $2")
        .bind(uuid(ENVIRONMENT))
        .bind(name)
        .fetch_one(pool)
        .await
        .unwrap_or(-1)
}

#[tokio::test]
async fn a_plan_is_valid_and_leaves_no_sandbox_row() {
    let Some(pool) = connect().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);
    let principal = principal(&pool).await;
    let name = format!("plan-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let digest = format!("sha256:{}", "a".repeat(64));

    let plan = deployment_service::plan(
        &ctx,
        &principal,
        PlanRequest {
            sandboxes: vec![entry(&name, Some(digest.clone()))],
            bindings: Vec::new(),
        },
    )
    .await
    .expect("plan");

    assert!(plan.valid, "errors: {:?}", plan.errors);
    assert_eq!(plan.sandboxes.len(), 1);
    assert_eq!(plan.sandboxes[0].name, name);
    assert_eq!(plan.sandboxes[0].digest, digest);
    assert!(plan.sandboxes[0].image_ref.contains("@sha256:"));
    assert!(
        !plan.sandboxes[0].ports.is_empty(),
        "the pack's port is carried"
    );
    assert_eq!(count(&pool, &name).await, 0, "a plan created a row");
}

#[tokio::test]
async fn a_refused_plan_lists_its_errors_and_also_creates_nothing() {
    let Some(pool) = connect().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);
    let principal = principal(&pool).await;
    let name = format!("bad-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let mut request = entry(&name, None);
    request.image = "ghcr.io/nestbox/hermes:latest".into();

    let plan = deployment_service::plan(
        &ctx,
        &principal,
        PlanRequest {
            sandboxes: vec![request],
            bindings: Vec::new(),
        },
    )
    .await
    .expect("a refused plan is an answer, not a server fault");

    assert!(!plan.valid);
    assert!(plan.sandboxes.is_empty());
    assert!(plan.errors.iter().any(|error| error.code == "image_latest"));
    assert!(
        plan.errors
            .iter()
            .any(|error| error.code == "image_not_pinned")
    );
    assert_eq!(count(&pool, &name).await, 0);
}
