//! A deployment plan becomes one job that creates the sandboxes in order (ADR 0071, D3b).
//!
//! What the plan suite cannot prove: that a queued plan really creates the gateway
//! first, waits for it, then creates the agent and writes its binding — and that a
//! gateway that never becomes healthy stops the sequence before the agent exists.
//!
//!   createdb -h /tmp/opencode/pgtest -p 55432 nestbox_deploy_run
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_deploy_run?host=/tmp/opencode/pgtest'
//!   cargo test --test deployment_run -- --test-threads=1
//!
//! Skips cleanly without `TEST_DATABASE_URL`.

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::domain::deployment_plan::{PlanBinding, PlanPort};
use nestbox_control_api::domain::metrics::{InventoryProbe, ProcessTable};
use nestbox_control_api::domain::runtime::{
    BuildRequest, BuildResult, CatalogueAnswer, CatalogueRequest, ExecResult, HardwareReport,
    ImageVerification, ModelDownload, ModelDownloadResult, ModelServe, ModelServeResult,
    RuntimeFacts, SandboxSpec, VerificationAnswer,
};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::runtime::{BoxTerminal, RuntimeAdapter, RuntimeError};
use nestbox_control_api::services::ServiceContext;
use nestbox_control_api::services::deployment_service::{
    self, PlanRequest, PlanSandboxRequest, RunRequest,
};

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

fn context(pool: &sqlx::PgPool, runtime: Arc<dyn RuntimeAdapter>) -> ServiceContext {
    ServiceContext::new(
        pool.clone(),
        runtime,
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
    .bind(format!("run-{}@example.test", Uuid::new_v4()))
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

/// A pinned entry, so the plan has a digest without asking the runtime for images.
fn entry(name: &str, role: &str, pack: &str, image: &str, port: Option<i32>) -> PlanSandboxRequest {
    PlanSandboxRequest {
        name: name.into(),
        role: role.into(),
        pack_key: pack.into(),
        image: image.into(),
        image_digest: Some(format!("sha256:{}", "a".repeat(64))),
        baseline_key: None,
        tools: Vec::new(),
        ports: port
            .map(|container| {
                vec![PlanPort {
                    container,
                    host: None,
                    protocol: "tcp".into(),
                    label: Some("gateway".into()),
                }]
            })
            .unwrap_or_default(),
        memory_limit: "2Gi".into(),
        cpu_limit: 1.0,
        pids_limit: 512,
        gpu_count: 0,
        node: None,
        login: "gateway".into(),
        egress_mode: "forward_proxy".into(),
    }
}

/// The plan a console would send: a gateway first, then the agent that uses it.
fn request() -> PlanRequest {
    PlanRequest {
        sandboxes: vec![
            entry(
                "gateway-01",
                "gateway",
                "openclaw",
                "ghcr.io/nestbox/openclaw",
                Some(18789),
            ),
            entry(
                "hermes-01",
                "agent",
                "hermes",
                "ghcr.io/nestbox/hermes",
                None,
            ),
        ],
        bindings: vec![PlanBinding {
            from: "hermes-01".into(),
            to: "gateway-01".into(),
            kind: "gateway".into(),
            env: Some("OPENAI_BASE_URL".into()),
            value: None,
        }],
    }
}

/// Queue the plan and wait until the job stops moving.
async fn run_plan(
    ctx: &ServiceContext,
    principal: &Principal,
    pool: &sqlx::PgPool,
    health_timeout_seconds: u64,
) -> (Uuid, String) {
    let plan = deployment_service::plan(ctx, principal, request())
        .await
        .expect("the plan answers");
    assert!(plan.valid, "the plan is valid: {:?}", plan.errors);
    let queued = deployment_service::run(
        ctx,
        principal,
        RunRequest {
            plan,
            health_timeout_seconds: Some(health_timeout_seconds),
            health_interval_seconds: Some(1),
        },
    )
    .await
    .expect("the deployment is queued");
    let job_id = Uuid::from_str(
        queued
            .get("job_id")
            .and_then(|value| value.as_str())
            .expect("a job id"),
    )
    .expect("a uuid");

    for _ in 0..200 {
        let status: String = sqlx::query_scalar("SELECT status FROM jobs WHERE id = $1")
            .bind(job_id)
            .fetch_one(pool)
            .await
            .expect("the job row");
        if matches!(
            status.as_str(),
            "succeeded" | "failed" | "partial" | "cancelled"
        ) {
            return (job_id, status);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the deployment job never finished");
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
async fn a_plan_creates_the_gateway_then_the_agent_and_writes_the_binding() {
    let Some(pool) = connect().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(&pool, runtime.clone());
    let principal = principal(&pool).await;

    let (job_id, status) = run_plan(&ctx, &principal, &pool, 2).await;
    assert_eq!(status, "succeeded");

    // The order the job created them in, from the runtime that was asked.
    let names: Vec<String> = runtime
        .created_specs()
        .into_iter()
        .map(|spec| spec.name)
        .collect();
    assert_eq!(
        names,
        vec!["gateway-01".to_string(), "hermes-01".to_string()]
    );

    // Every target succeeded, one per step of the plan.
    let targets: Vec<String> =
        sqlx::query_scalar("SELECT state FROM job_targets WHERE job_id = $1 ORDER BY updated_at")
            .bind(job_id)
            .fetch_all(&pool)
            .await
            .expect("targets");
    assert_eq!(targets.len(), 2);
    assert!(targets.iter().all(|state| state == "succeeded"));

    // The agent was told which gateway to use, and where it answers.
    let spec: serde_json::Value = sqlx::query_scalar(
        "SELECT spec FROM sandboxes WHERE environment_id = $1 AND name = 'hermes-01'",
    )
    .bind(uuid(ENVIRONMENT))
    .fetch_one(&pool)
    .await
    .expect("the agent row");
    let bindings = spec
        .get("bindings")
        .and_then(|value| value.as_array())
        .expect("the agent has a binding");
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["from"], "hermes-01");
    assert_eq!(bindings[0]["to"], "gateway-01");
    assert_eq!(bindings[0]["kind"], "gateway");
    assert_eq!(bindings[0]["env"], "OPENAI_BASE_URL");
    assert_eq!(bindings[0]["value"], "http://gateway-01:18789");

    // The job log says it, so the dock shows it without reading the spec.
    let log: Vec<String> = sqlx::query_scalar("SELECT message FROM job_logs WHERE job_id = $1")
        .bind(job_id)
        .fetch_all(&pool)
        .await
        .expect("log lines");
    assert!(
        log.iter()
            .any(|line| line.contains("gateway-01") && line.contains("healthy"))
    );
    assert!(
        log.iter()
            .any(|line| line.contains("bound hermes-01 to gateway-01"))
    );
}

#[tokio::test]
async fn an_unhealthy_gateway_stops_the_run_before_the_agent_exists() {
    let Some(pool) = connect().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool, Arc::new(UnhealthyGateway::default()));
    let principal = principal(&pool).await;

    let (job_id, status) = run_plan(&ctx, &principal, &pool, 2).await;
    assert_eq!(status, "failed");

    // The agent was never created, and what was created stays.
    assert_eq!(count(&pool, "hermes-01").await, 0);
    assert_eq!(count(&pool, "gateway-01").await, 1);

    // The error names the gateway, so an operator knows what to look at: on the
    // job itself, on the failed target, and in the log.
    let job_error: Option<String> = sqlx::query_scalar("SELECT error FROM jobs WHERE id = $1")
        .bind(job_id)
        .fetch_one(&pool)
        .await
        .expect("the job row");
    let job_error = job_error.expect("a job error");
    assert!(job_error.contains("gateway-01"), "{job_error}");

    let error: String =
        sqlx::query_scalar("SELECT error FROM job_targets WHERE job_id = $1 AND state = 'failed'")
            .bind(job_id)
            .fetch_one(&pool)
            .await
            .expect("a failed target");
    assert!(error.contains("gateway-01"), "{error}");

    let log: Vec<String> =
        sqlx::query_scalar("SELECT message FROM job_logs WHERE job_id = $1 AND level = 'error'")
            .bind(job_id)
            .fetch_all(&pool)
            .await
            .expect("log lines");
    assert!(
        log.iter()
            .any(|line| line.contains("gateway-01") && line.contains("Left in place"))
    );
}

/// A runtime that creates sandboxes and then reports the gateway as unhealthy.
///
/// `FakeRuntime` is always healthy enough to poll, so the failing wait needs its
/// own answer. Everything but `create` and `inspect` is unused: the job creates
/// two sandboxes and polls the first.
#[derive(Default)]
struct UnhealthyGateway;

const GATEWAY: &str = "gateway-01";

#[async_trait]
impl RuntimeAdapter for UnhealthyGateway {
    fn name(&self) -> &'static str {
        "unhealthy-gateway"
    }

    fn network(&self) -> &str {
        "nestbox-test"
    }

    async fn health(&self) -> Result<(), RuntimeError> {
        Ok(())
    }

    async fn create(&self, spec: SandboxSpec) -> Result<RuntimeFacts, RuntimeError> {
        Ok(RuntimeFacts {
            id: format!("fake-{}", spec.name),
            name: spec.name,
            status: "running".into(),
            health: "unknown".into(),
            ..RuntimeFacts::default()
        })
    }

    async fn inspect(&self, name: &str) -> Result<RuntimeFacts, RuntimeError> {
        Ok(RuntimeFacts {
            id: format!("fake-{name}"),
            name: name.to_string(),
            status: "running".into(),
            health: if name == GATEWAY {
                "unhealthy".into()
            } else {
                "unknown".into()
            },
            ..RuntimeFacts::default()
        })
    }

    async fn list(&self) -> Result<Vec<RuntimeFacts>, RuntimeError> {
        Ok(Vec::new())
    }

    async fn start(&self, name: &str) -> Result<RuntimeFacts, RuntimeError> {
        self.inspect(name).await
    }

    async fn stop(&self, name: &str) -> Result<RuntimeFacts, RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn restart(&self, name: &str) -> Result<RuntimeFacts, RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn remove(&self, _name: &str) -> Result<(), RuntimeError> {
        Ok(())
    }

    async fn logs(&self, _name: &str, _tail: u32) -> Result<String, RuntimeError> {
        Ok(String::new())
    }

    async fn exec(
        &self,
        name: &str,
        _command: &[String],
        _timeout_seconds: u32,
    ) -> Result<ExecResult, RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn hardware(&self) -> Result<HardwareReport, RuntimeError> {
        Ok(HardwareReport::default())
    }

    async fn build(&self, _request: BuildRequest) -> Result<BuildResult, RuntimeError> {
        Err(RuntimeError::Rejected("not used in this suite".into()))
    }

    async fn processes(&self, name: &str) -> Result<ProcessTable, RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn inventory(&self, name: &str) -> Result<InventoryProbe, RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn download_model(
        &self,
        _request: ModelDownload,
    ) -> Result<ModelDownloadResult, RuntimeError> {
        Err(RuntimeError::Rejected("not used in this suite".into()))
    }

    async fn serve_model(&self, _request: ModelServe) -> Result<ModelServeResult, RuntimeError> {
        Err(RuntimeError::Rejected("not used in this suite".into()))
    }

    async fn stop_model(&self, _model_key: &str) -> Result<(), RuntimeError> {
        Ok(())
    }

    async fn process_action(
        &self,
        name: &str,
        _pid: i64,
        _action: &str,
        _nice: Option<i8>,
    ) -> Result<(), RuntimeError> {
        Err(RuntimeError::NotFound(name.to_string()))
    }

    async fn catalogue(&self, _request: CatalogueRequest) -> Result<CatalogueAnswer, RuntimeError> {
        Ok(CatalogueAnswer::default())
    }

    async fn verify_image(
        &self,
        _request: ImageVerification,
    ) -> Result<VerificationAnswer, RuntimeError> {
        Ok(VerificationAnswer::default())
    }

    async fn open_terminal(
        &self,
        _name: &str,
        _tab_id: &str,
        _who: &str,
    ) -> Result<BoxTerminal, RuntimeError> {
        Err(RuntimeError::Rejected("not used in this suite".into()))
    }
}
