//! Scheduled snapshots and the usage measure against a real PostgreSQL.
//!
//! Both defects this suite proves were invisible to a superuser: reading `persistent_roots`
//! through the bare pool works for the schema owner and returns nothing for `nestbox_app`,
//! because row-level security filters on `app.environment_id`. The suite therefore seeds with
//! the owner pool and calls the service through a pool that runs as the application role.
//!
//! The suite owns its own database, so it can run next to the other suites:
//!
//!   createdb -h /tmp/opencode/pgtest -p 55432 nestbox_f4_snapshots
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_f4_snapshots?host=/tmp/opencode/pgtest'
//!   cargo test --test snapshots -- --test-threads=1

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use sqlx::postgres::PgConnectOptions;
use sqlx::PgPool;
use tokio::sync::OnceCell;
use uuid::Uuid;

use nestbox_control_api::config::Config;
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::runtime::router::RuntimeRouter;
use nestbox_control_api::services::{secret_service, snapshot_service, ServiceContext};

/// The database this suite owns.
const DATABASE: &str = "nestbox_f4_snapshots";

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

/// The owner pool: migrations, fixtures and assertions that must see every tenant.
async fn pool() -> Option<PgPool> {
    if !ready().await {
        return None;
    }
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?;
    sqlx::PgPool::connect_with(options.database(DATABASE)).await.ok()
}

/// A pool that runs as the application role, so row-level security applies.
async fn app_pool() -> Option<PgPool> {
    if !ready().await {
        return None;
    }
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?.database(DATABASE);
    sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE nestbox_app")
                    .execute(connection)
                    .await?;
                Ok(())
            })
        })
        .connect_with(options)
        .await
        .ok()
}

fn context(pool: &PgPool, runtime: &Arc<FakeRuntime>, secret_dir: PathBuf) -> ServiceContext {
    let router = Arc::new(RuntimeRouter::new(runtime.clone(), None));
    ServiceContext::new(
        pool.clone(),
        runtime.clone(),
        Arc::new(LocalBus::new()),
        secret_dir,
    )
    .with_router(router)
}

/// A directory holding a vault key, so `put_system` can seal a value.
fn secret_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nb-f4-vault-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).expect("dir");
    std::fs::write(dir.join("vault_key"), "ab".repeat(32)).expect("key");
    dir
}

async fn default_environment(pool: &PgPool) -> Uuid {
    sqlx::query_scalar("SELECT id FROM environments WHERE slug = 'default'")
        .fetch_one(pool)
        .await
        .expect("the default environment is seeded")
}

async fn cluster(pool: &PgPool, environment_id: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO clusters (environment_id, name, slug) VALUES ($1, $2, $2) RETURNING id",
    )
    .bind(environment_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("insert cluster")
}

/// A node. `joined` gives it the WireGuard key `nb_snapshot_candidates()` asks for.
async fn node(pool: &PgPool, environment_id: Uuid, name: &str, joined: bool) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO nodes (name, display_name, status, environment_id, wg_public_key)
         VALUES ($1, $1, 'online', $2, $3) RETURNING id",
    )
    .bind(name)
    .bind(environment_id)
    .bind(if joined { Some("f4-test-key") } else { None })
    .fetch_one(pool)
    .await
    .expect("insert node")
}

async fn sandbox(
    pool: &PgPool,
    environment_id: Uuid,
    cluster_id: Uuid,
    node_id: Uuid,
    name: &str,
) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO sandboxes
            (environment_id, cluster_id, node_id, name, pack_key, image, spec, status)
         VALUES ($1, $2, $3, $4, 'ubuntu-dev', 'ghcr.io/nestbox/ubuntu-dev@sha256:abc', '{}', 'running')
         RETURNING id",
    )
    .bind(environment_id)
    .bind(cluster_id)
    .bind(node_id)
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("insert sandbox")
}

async fn root(pool: &PgPool, environment_id: Uuid, node_id: Uuid, slug: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO persistent_roots (environment_id, node_id, kind, slug, host_path)
         VALUES ($1, $2, 'project', $3, $4) RETURNING id",
    )
    .bind(environment_id)
    .bind(node_id)
    .bind(slug)
    .bind(format!(
        "/var/lib/nestbox/persistent/test/project--{slug}"
    ))
    .fetch_one(pool)
    .await
    .expect("insert root")
}

async fn mount(pool: &PgPool, root_id: Uuid, sandbox_id: Uuid, path: &str) {
    sqlx::query("INSERT INTO mounts (root_id, sandbox_id, mount_path) VALUES ($1, $2, $3)")
        .bind(root_id)
        .bind(sandbox_id)
        .bind(path)
        .execute(pool)
        .await
        .expect("insert mount");
}

#[tokio::test]
async fn measure_writes_measured_at_for_a_root() {
    let (Some(owner), Some(app)) = (pool().await, app_pool().await) else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let environment_id = default_environment(&owner).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(&app, &runtime, secret_dir());

    let node_id = node(&owner, environment_id, "measure-node", false).await;
    let root_id = root(&owner, environment_id, node_id, "measure-me").await;

    // Without a scope the application role sees no root at all. That is what made the old
    // unscoped pass a silent no-op, and it is why this suite must not run as an owner.
    let visible: i64 = sqlx::query_scalar("SELECT count(*) FROM persistent_roots")
        .fetch_one(&app)
        .await
        .expect("count");
    assert_eq!(visible, 0, "row-level security hides the root without a scope");

    // The application role is what the service runs as: without a tenant scope per
    // environment the pass used to see no rows at all and wrote nothing.
    let measured = snapshot_service::measure(&ctx, 15)
        .await
        .expect("the measure pass runs");
    assert!(
        measured >= 1,
        "the pass finds the root through the tenant scope, not {measured}"
    );

    let at: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar("SELECT measured_at FROM persistent_roots WHERE id = $1")
            .bind(root_id)
            .fetch_one(&owner)
            .await
            .expect("the root row");
    assert!(at.is_some(), "measured_at is written");
}

#[tokio::test]
async fn a_scheduled_pass_creates_the_credential_it_needs() {
    let (Some(owner), Some(app)) = (pool().await, app_pool().await) else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let environment_id = default_environment(&owner).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(&app, &runtime, secret_dir());

    // A joined node with a running sandbox that mounts the folder: exactly what
    // `nb_snapshot_candidates()` lists.
    let node_id = node(&owner, environment_id, "snapshot-node", true).await;
    let cluster_id = cluster(&owner, environment_id, "snapshot-cluster").await;
    let root_id = root(&owner, environment_id, node_id, "snapshot-me").await;
    let sandbox_id = sandbox(&owner, environment_id, cluster_id, node_id, "snapshot-box").await;
    mount(&owner, root_id, sandbox_id, "/work").await;

    // The repository password exists from an earlier A20 setup; the *access* credential
    // (`restic-access`) does not, and the pass has to make it without a user to name.
    secret_service::put_system(
        &ctx,
        environment_id,
        None,
        "restic-repository",
        "password",
        "repository-password-1",
    )
    .await
    .expect("the repository password");

    // SAFETY: the test sets the variables before it starts any thread that reads them, and
    // only this test builds a `Config`.
    unsafe {
        std::env::set_var("DATABASE_URL", "postgres://unused");
        std::env::set_var(
            "NESTBOX_RESTIC_HTPASSWD",
            std::env::temp_dir().join(format!("nb-f4-htpasswd-{}", Uuid::new_v4())),
        );
    }
    let config = Config::from_env().expect("a config");

    // The fake runtime cannot take a snapshot, so nothing is stored; the credential the pass
    // needs before it can even ask is the subject here.
    let taken = snapshot_service::tick(&ctx, &config, 15)
        .await
        .expect("the snapshot pass runs");
    assert_eq!(taken, 0, "the fake runtime takes no snapshot");

    let created_by: Option<Uuid> = sqlx::query_scalar(
        "SELECT created_by FROM stored_secrets
          WHERE environment_id = $1 AND name = 'restic-access'",
    )
    .bind(environment_id)
    .fetch_one(&owner)
    .await
    .expect("restic-access exists");
    assert_eq!(
        created_by, None,
        "the control plane made it, so no user is named"
    );
}
