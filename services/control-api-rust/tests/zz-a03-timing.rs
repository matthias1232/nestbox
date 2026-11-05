//! TEMPORARY harness (A03): time `deployments/plan` for two sandboxes with a
//! node that never answers. Deleted before the commit.

use std::str::FromStr;
use std::sync::Arc;

use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::RuntimeAdapter;
use nestbox_control_api::runtime::http_runner::HttpRunner;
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

fn entry(name: &str) -> PlanSandboxRequest {
    PlanSandboxRequest {
        name: name.into(),
        role: "agent".into(),
        pack_key: "hermes".into(),
        image: "nestbox-hermes:local".into(),
        image_digest: None,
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

#[tokio::test]
async fn plan_with_two_sandboxes_answers_inside_two_seconds() {
    let Some(pool) = connect().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    // A port that accepts the connection and never answers: the runner under
    // load the plan must not wait for.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
    let address = listener.local_addr().expect("the bound port");
    let runtime: Arc<dyn RuntimeAdapter> =
        Arc::new(HttpRunner::new(format!("http://{address}"), "test-network"));
    let ctx = ServiceContext::new(
        pool.clone(),
        runtime,
        Arc::new(LocalBus::new()),
        std::env::temp_dir(),
    );
    let principal = principal(&pool).await;
    let first = format!("plan-{}", &Uuid::new_v4().simple().to_string()[..8]);
    let second = format!("plan-{}", &Uuid::new_v4().simple().to_string()[..8]);

    let started = std::time::Instant::now();
    let plan = deployment_service::plan(
        &ctx,
        &principal,
        PlanRequest {
            sandboxes: vec![entry(&first), entry(&second)],
            bindings: Vec::new(),
        },
    )
    .await
    .expect("plan");
    let elapsed = started.elapsed();
    println!(
        "PLAN-ELAPSED {elapsed:?} valid={} sandboxes={}",
        plan.valid,
        plan.sandboxes.len()
    );
    assert!(plan.valid, "errors: {:?}", plan.errors);
    assert_eq!(plan.sandboxes.len(), 2);
    assert!(
        elapsed < std::time::Duration::from_secs(2),
        "the plan outlived two seconds: {elapsed:?}"
    );
    drop(listener);
}
