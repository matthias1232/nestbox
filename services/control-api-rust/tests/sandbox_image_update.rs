//! Moving a recipe sandbox to the image its recipe built.
//!
//! The two traps this suite pins down: a container keeps the image reference it
//! was created with, so a plain restart can never pick up a newer build; and the
//! stored row must be compared with the recipe's current `image_ref`, not with
//! the old reference resolving to itself.
//!
//! Runs against a database of its own when `TEST_DATABASE_URL` is set:
//!
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_test?host=/tmp/opencode/pgtest'
//!   cargo test --test sandbox_image_update

use std::str::FromStr;
use std::sync::Arc;

use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;
use tokio::sync::OnceCell;
use uuid::Uuid;

use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::domain::builder::{AgentSpec, HomeMode, Persistence, ResourceLimits};
use nestbox_control_api::domain::pagination::ListParams;
use nestbox_control_api::error::ErrorCode;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::services::ServiceContext;
use nestbox_control_api::services::builder_service::{self, RecipeInput};
use nestbox_control_api::services::sandbox_service;
use nestbox_control_api::store::TenantScope;
use nestbox_control_api::store::postgres::recipes as recipe_store;
use nestbox_control_api::store::postgres::sandboxes as sandbox_store;

/// The database this suite owns.
const DATABASE: &str = "nestbox_image_update_test";

/// The seeded administrator; the audit trail has a foreign key to `users`.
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
    sqlx::PgPool::connect_with(options.database(DATABASE))
        .await
        .ok()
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
        Arc::new(nestbox_control_api::events::bus::LocalBus::new()),
        std::path::PathBuf::from("/tmp/opencode"),
    )
}

/// A name unique to this test, so tests can share one database.
fn unique(prefix: &str) -> String {
    let suffix = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &suffix[..8])
}

/// A plain Ubuntu shell recipe: one agent, no tools, one GiB of RAM.
fn shell_recipe(name: &str) -> RecipeInput {
    RecipeInput {
        name: name.to_string(),
        baseline_key: "ubuntu-24.04".into(),
        tools: vec!["git".into()],
        extra_packages: vec![],
        repositories: vec![],
        mcp_server_keys: vec![],
        agents: vec![AgentSpec {
            pack_key: "hermes".into(),
            instance: "hermes".into(),
            home_mode: HomeMode::Shared,
            persistence: Persistence::Persistent,
            home_paths: vec![],
            port: None,
        }],
        resources: ResourceLimits {
            memory_limit: "1Gi".into(),
            cpu_limit: 1.0,
            gpu_count: 0,
            pids_limit: 256,
        },
        project_mounts: vec![],
        node: None,
    }
}

/// Mark a recipe built at a given content hash and return the tag that names it.
async fn build_at(
    pool: &PgPool,
    environment: Uuid,
    recipe_id: Uuid,
    name: &str,
    hash: &str,
) -> String {
    let tag = builder_service::image_tag(name, hash);
    let mut scope = TenantScope::begin(pool, environment)
        .await
        .expect("a tenant scope");
    recipe_store::set_build(
        &mut scope,
        recipe_id,
        nestbox_control_api::domain::builder::RecipeState::Built,
        Some(tag.as_str()),
        Some(hash),
        None,
        None,
    )
    .await
    .expect("the build is recorded");
    scope.commit().await.expect("the build commits");
    tag
}

/// The node as the appliance reports it: 8 GiB of RAM, no GPU.
async fn measure_node(pool: &PgPool, environment: Uuid) {
    let node: Uuid = sqlx::query_scalar("SELECT id FROM nodes WHERE is_local")
        .fetch_one(pool)
        .await
        .expect("the local node is seeded");
    sqlx::query(
        "INSERT INTO hardware_profiles
             (environment_id, node_id, hostname, gpus, total_vram_bytes, cpu_cores, system_ram_bytes)
         VALUES ($1, $2, 'test-node', '[]'::jsonb, 0, 4, $3)",
    )
    .bind(environment)
    .bind(node)
    .bind(8i64 * 1024 * 1024 * 1024)
    .execute(pool)
    .await
    .expect("a measurement");
}

#[tokio::test]
async fn updating_the_image_recreates_the_container_on_the_recipes_new_build() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let pool = &pool;
    let environment = environment_id(pool).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(pool, &runtime);
    let who = principal(environment);
    measure_node(pool, environment).await;

    let recipe_name = unique("image-recipe");
    let recipe = builder_service::create(&ctx, &who, shell_recipe(&recipe_name))
        .await
        .expect("created");
    let old_hash = "a".repeat(64);
    let old_tag = build_at(pool, environment, recipe.id, &recipe_name, &old_hash).await;
    let sandbox_name = unique("image-sandbox");
    let sandbox = builder_service::instantiate(&ctx, &who, recipe.id, &sandbox_name, None)
        .await
        .expect("instantiated");
    assert_eq!(sandbox.image, old_tag);

    // A rebuild moves the recipe's reference; the container keeps the old one.
    let new_hash = "b".repeat(64);
    let new_tag = build_at(pool, environment, recipe.id, &recipe_name, &new_hash).await;

    // The list and the detail both say an update exists, and they say it from
    // the stored reference, not from the container's own (old) view.
    let params = ListParams {
        search: Some(sandbox.name.clone()),
        ..ListParams::default()
    };
    let page = sandbox_service::list(&ctx, &who, &params)
        .await
        .expect("listed");
    let row = page
        .items
        .iter()
        .find(|item| item.sandbox.id == sandbox.id)
        .expect("the sandbox is listed");
    assert_eq!(row.image_update_available, Some(true));
    let detail = sandbox_service::get(&ctx, &who, sandbox.id)
        .await
        .expect("read");
    assert_eq!(
        detail
            .runtime
            .as_ref()
            .map(|facts| facts.image_update_available),
        Some(true)
    );

    let updated = sandbox_service::update_image(&ctx, &who, sandbox.id)
        .await
        .expect("the image is updated");
    assert_eq!(updated.image, new_tag);
    assert_eq!(
        updated.spec["image_content_hash"],
        serde_json::json!(new_hash)
    );
    assert_eq!(
        updated.spec["recipe_revision"],
        serde_json::json!(recipe.revision)
    );

    // The container was created on the new image, with the sandbox's identity.
    let specs = runtime.created_specs();
    let last = specs.last().expect("a container was created");
    assert_eq!(last.name, sandbox.name);
    assert_eq!(last.image, new_tag);

    let audits: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM audit_events WHERE kind = 'sandbox.update_image' AND subject_id = $1",
    )
    .bind(sandbox.id)
    .fetch_one(pool)
    .await
    .expect("an audit count");
    assert_eq!(audits, 1);

    // Asking twice is a refusal, not a second recreate.
    let error = sandbox_service::update_image(&ctx, &who, sandbox.id)
        .await
        .expect_err("an already current image is refused");
    assert_eq!(error.code, ErrorCode::SANDBOX_INVALID_STATE);
}

#[tokio::test]
async fn a_pack_sandbox_has_no_recipe_image_to_move_to() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let pool = &pool;
    let environment = environment_id(pool).await;
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(pool, &runtime);
    let who = principal(environment);

    let cluster: Uuid = sqlx::query_scalar("SELECT id FROM clusters ORDER BY created_at LIMIT 1")
        .fetch_one(pool)
        .await
        .expect("a seeded cluster");
    let node: Uuid = sqlx::query_scalar("SELECT id FROM nodes WHERE is_local")
        .fetch_one(pool)
        .await
        .expect("the local node is seeded");
    let name = unique("pack-sandbox");
    let mut scope = TenantScope::begin(pool, environment)
        .await
        .expect("a tenant scope");
    let sandbox = sandbox_store::insert(
        &mut scope,
        sandbox_store::NewSandbox {
            cluster_id: cluster,
            gateway_id: None,
            node_id: node,
            name: &name,
            pack_key: "hermes",
            image: "nestbox/hermes@sha256:0123456789abcdef",
            image_digest: Some("sha256:0123456789abcdef"),
            spec: &serde_json::json!({}),
            parent_id: None,
            owner_user_id: None,
        },
    )
    .await
    .expect("the sandbox row is inserted");
    scope.commit().await.expect("the insert commits");

    let error = sandbox_service::update_image(&ctx, &who, sandbox.id)
        .await
        .expect_err("a pack sandbox has no recipe");
    assert_eq!(error.code, ErrorCode::SANDBOX_INVALID_STATE);
}
