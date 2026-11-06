//! The answer a delete gives about the files, against a real database.
//!
//! `keep_data=false` must not be an audit note: the container goes, then the root
//! directories on the node that holds them, then the rows. A failed file removal must
//! leave the rows alone so the operator can retry, and removing files needs the persist
//! permission that the root page already demands.
//!
//! They run only when `TEST_DATABASE_URL` is set and own a database of their own, so they
//! can run in parallel with the other suites:
//!
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_test?host=/tmp/opencode/pgtest'
//!   cargo test --test sandbox_delete

use std::str::FromStr;
use std::sync::Arc;

use axum::http::StatusCode;
use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;
use tokio::sync::OnceCell;
use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::domain::persist::PersistentRoot;
use nestbox_control_api::domain::sandbox::Sandbox;
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::services::persist_service::{self, MountRequest};
use nestbox_control_api::services::sandbox_service::{self, CreateSandbox};
use nestbox_control_api::services::ServiceContext;

/// The database this suite owns. Fixed so a previous failed run is replaced rather than
/// accumulated.
const DATABASE: &str = "nestbox_sandbox_delete_test";

/// The seeded administrator. The audit trail has a foreign key to `users`.
const ADMIN: &str = "00000000-0000-0000-0000-000000000005";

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
            let Ok(maintenance) =
                sqlx::PgPool::connect_with(options.clone().database("postgres")).await
            else {
                return false;
            };
            let setup = async {
                sqlx::query(
                    "DO $$BEGIN
                        IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'nestbox_app') THEN
                            CREATE ROLE nestbox_app LOGIN;
                        END IF;
                    END$$",
                )
                .execute(&maintenance)
                .await?;
                sqlx::query(&format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"))
                    .execute(&maintenance)
                    .await?;
                sqlx::query(&format!("CREATE DATABASE {DATABASE}"))
                    .execute(&maintenance)
                    .await?;
                let pool = sqlx::PgPool::connect_with(options.database(DATABASE)).await?;
                sqlx::query("GRANT USAGE, CREATE ON SCHEMA public TO nestbox_app")
                    .execute(&pool)
                    .await?;
                sqlx::migrate!("./migrations").run(&pool).await?;
                Ok::<(), sqlx::Error>(())
            }
            .await;
            setup.is_ok()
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
    sqlx::PgPool::connect_with(options.database(DATABASE)).await.ok()
}

async fn environment_id(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM environments WHERE slug = 'default'")
        .fetch_one(pool)
        .await
        .expect("the default environment is seeded")
}

fn principal(environment_id: Uuid) -> Principal {
    Principal {
        user_id: Uuid::parse_str(ADMIN).expect("a uuid"),
        environment_id,
        role: Role::Admin,
        display_name: "Test administrator".into(),
        via: CredentialSource::Token,
    }
}

/// A context with a database and the in-memory runtime: no Docker involved.
fn context(pool: &PgPool, runtime: &Arc<FakeRuntime>) -> ServiceContext {
    ServiceContext::new(
        pool.clone(),
        runtime.clone(),
        Arc::new(LocalBus::new()),
        std::path::PathBuf::from("/tmp/opencode"),
    )
}

/// A name unique to this test, so tests can share one database.
fn unique(prefix: &str) -> String {
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &suffix[..8])
}

fn sandbox_request(name: &str) -> CreateSandbox {
    CreateSandbox {
        name: name.to_string(),
        pack_key: "ubuntu-dev".to_string(),
        image: String::new(),
        image_digest: None,
        command: Vec::new(),
        memory_limit: "512Mi".to_string(),
        cpu_limit: 0.5,
        pids_limit: 256,
        gpu_count: None,
        node: None,
        parent_id: None,
        login: None,
        egress_mode: None,
    }
}

async fn sandbox(ctx: &ServiceContext, who: &Principal) -> Sandbox {
    sandbox_service::create(ctx, who, sandbox_request(&unique("delete-me")))
        .await
        .expect("sandbox")
}

/// A project root on the local node, mounted read-write into `sandbox`.
async fn mounted_root(ctx: &ServiceContext, who: &Principal, sandbox: &Sandbox) -> PersistentRoot {
    let root = persist_service::create(
        ctx,
        who,
        persist_service::NewRoot {
            kind: "project".into(),
            slug: unique("purge"),
            node: None,
        },
    )
    .await
    .expect("root");
    persist_service::mount(
        ctx,
        who,
        root.id,
        MountRequest {
            sandbox_id: sandbox.id,
            mount_path: "/workspace".into(),
            read_only: false,
        },
    )
    .await
    .expect("mount");
    root
}

async fn row_count(pool: &PgPool, table: &str, id: Uuid) -> i64 {
    sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE id = $1"))
        .bind(id)
        .fetch_one(pool)
        .await
        .expect("count")
}

#[tokio::test]
async fn deleting_without_keep_data_removes_the_container_the_files_and_then_the_row() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let pool = &pool;
    let environment = environment_id(pool).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(pool, &runtime);
    let who = principal(environment);

    let victim = sandbox(&ctx, &who).await;
    let root = mounted_root(&ctx, &who, &victim).await;

    sandbox_service::delete_with_reason(&ctx, &who, victim.id, Some("finished"), false)
        .await
        .expect("delete");

    // Container first, then the directory on the node. The row is deleted after both, in
    // the same transaction that writes the audit events.
    let calls = runtime.call_log();
    let removed = calls
        .iter()
        .position(|call| call == &format!("remove {}", victim.name))
        .unwrap_or_else(|| panic!("the container is removed: {calls:?}"));
    let purged = calls
        .iter()
        .position(|call| call == &format!("purge {}", root.host_path))
        .unwrap_or_else(|| panic!("the files are removed: {calls:?}"));
    assert!(removed < purged, "container before files: {calls:?}");

    // Nothing points at a directory any more, because the directory is gone too.
    assert_eq!(row_count(pool, "persistent_roots", root.id).await, 0);
    assert_eq!(row_count(pool, "sandboxes", victim.id).await, 0);

    // One `root.purge` event per root, the same kind the root page writes.
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE kind = 'root.purge' AND subject_id = $1",
    )
    .bind(root.id)
    .fetch_one(pool)
    .await
    .expect("audit rows");
    assert_eq!(events, 1, "the purge is audited once");
    let detail: serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM audit_events WHERE kind = 'root.purge' AND subject_id = $1",
    )
    .bind(root.id)
    .fetch_one(pool)
    .await
    .expect("audit detail");
    assert_eq!(detail["slug"], root.slug);
    assert_eq!(detail["sandbox_id"], victim.id.to_string());
}

#[tokio::test]
async fn deleting_without_keep_data_is_refused_without_the_persist_permission() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let pool = &pool;
    let environment = environment_id(pool).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(pool, &runtime);
    let who = principal(environment);

    let victim = sandbox(&ctx, &who).await;
    let root = mounted_root(&ctx, &who, &victim).await;

    // A viewer holds neither permission; the refusal must name the persist one, because
    // that is the act this request asked for.
    let mut viewer = who.clone();
    viewer.role = Role::Viewer;
    let error = sandbox_service::delete_with_reason(&ctx, &viewer, victim.id, None, false)
        .await
        .expect_err("a viewer cannot remove the files");
    assert_eq!(error.status, StatusCode::FORBIDDEN);
    assert_eq!(error.details["required_permission"], "persist.write");

    // Nothing was removed: container, directory and both rows are still there.
    assert!(!runtime.call_log().iter().any(|call| call.starts_with("remove ")));
    assert!(!runtime.call_log().iter().any(|call| call.starts_with("purge ")));
    assert_eq!(row_count(pool, "sandboxes", victim.id).await, 1);
    assert_eq!(row_count(pool, "persistent_roots", root.id).await, 1);
}

#[tokio::test]
async fn a_failed_root_removal_keeps_the_sandbox_and_the_root_row() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let pool = &pool;
    let environment = environment_id(pool).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(pool, &runtime);
    let who = principal(environment);

    let victim = sandbox(&ctx, &who).await;
    let root = mounted_root(&ctx, &who, &victim).await;
    runtime.fail_root_purges("the node did not answer");

    let error = sandbox_service::delete_with_reason(&ctx, &who, victim.id, None, false)
        .await
        .expect_err("the file removal failed");
    assert_eq!(error.status, StatusCode::SERVICE_UNAVAILABLE);
    assert!(error.message.contains(&root.slug), "{}", error.message);

    // The container went first, the files were attempted, and the rows stayed: the record
    // still points at the directory, so the operator can retry.
    assert!(runtime
        .call_log()
        .iter()
        .any(|call| call == &format!("remove {}", victim.name)));
    assert_eq!(row_count(pool, "sandboxes", victim.id).await, 1);
    assert_eq!(row_count(pool, "persistent_roots", root.id).await, 1);
    let events: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE kind = 'root.purge' AND subject_id = $1",
    )
    .bind(root.id)
    .fetch_one(pool)
    .await
    .expect("audit rows");
    assert_eq!(events, 0, "a failed removal is not audited as a purge");
}
