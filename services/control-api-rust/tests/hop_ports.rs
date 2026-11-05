//! The gateway hop port pool against a real PostgreSQL (ADR 0072).
//!
//! These tests prove the two properties the decider relies on: the allocator
//! hands out one free pool port per sandbox on a node, and a port held by a
//! sandbox in another environment is invisible through a tenant scope but still
//! resolvable by the node-authenticated lookup. They skip when
//! `TEST_DATABASE_URL` is unset, so `cargo test` works without a database:
//!
//!   export TEST_DATABASE_URL="postgres://core@localhost:55432/nestbox_hop?host=/tmp/opencode/pgtest"
//!   cargo test --test hop_ports -- --test-threads=1

use std::str::FromStr;

use uuid::Uuid;

use nestbox_control_api::store::TenantScope;
use nestbox_control_api::store::postgres::egress;

/// The environment, cluster and local node every migration seeds.
const ENVIRONMENT: &str = "00000000-0000-0000-0000-000000000002";
const CLUSTER: &str = "00000000-0000-0000-0000-000000000004";
const LOCAL_NODE: &str = "00000000-0000-0000-0000-000000000003";

fn uuid(value: &str) -> Uuid {
    Uuid::from_str(value).unwrap_or_else(|_| Uuid::nil())
}

/// A fresh schema with the migrations applied, as the database owner.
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

/// The same database as the application role, so row-level security applies.
async fn app_pool() -> sqlx::PgPool {
    let url = std::env::var("TEST_DATABASE_URL").expect("url");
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
        .connect(&url)
        .await
        .expect("app pool")
}

/// A sandbox row on the seeded local node.
async fn sandbox(pool: &sqlx::PgPool, environment: Uuid, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO sandboxes (environment_id, cluster_id, node_id, name, image, status)
         VALUES ($1, $2, $3, $4, 'ghcr.io/nestbox/base@sha256:0000', 'running')
         RETURNING id",
    )
    .bind(environment)
    .bind(uuid(CLUSTER))
    .bind(uuid(LOCAL_NODE))
    .bind(name)
    .fetch_one(pool)
    .await
    .expect("insert sandbox")
}

/// A second environment in a customer organisation.
async fn other_environment(pool: &sqlx::PgPool) -> Uuid {
    let parent: Uuid = sqlx::query_scalar("SELECT organization_id FROM environments WHERE id = $1")
        .bind(uuid(ENVIRONMENT))
        .fetch_one(pool)
        .await
        .expect("the seeded organisation");
    let organization: Uuid = sqlx::query_scalar(
        "INSERT INTO organizations (name, slug, parent_id, kind)
         VALUES ('Hop other', 'hop-other', $1, 'customer')
         RETURNING id",
    )
    .bind(parent)
    .fetch_one(pool)
    .await
    .expect("insert the other organisation");
    sqlx::query_scalar(
        "INSERT INTO environments (organization_id, name, slug)
         VALUES ($1, 'Hop other', 'hop-other')
         RETURNING id",
    )
    .bind(organization)
    .fetch_one(pool)
    .await
    .expect("insert the other environment")
}

#[tokio::test]
async fn the_allocator_hands_out_one_free_port_and_the_lookup_finds_it() {
    let Some(owner) = connect().await else {
        return;
    };
    let app = app_pool().await;
    let environment = uuid(ENVIRONMENT);
    let first = sandbox(&owner, environment, "hop-first").await;
    let second = sandbox(&owner, environment, "hop-second").await;

    let mut scope = TenantScope::begin(&app, environment).await.expect("scope");
    let first_port = egress::allocate_hop_port(&mut scope, first, uuid(LOCAL_NODE))
        .await
        .expect("allocate the first")
        .expect("a free port");
    let second_port = egress::allocate_hop_port(&mut scope, second, uuid(LOCAL_NODE))
        .await
        .expect("allocate the second")
        .expect("a free port");
    assert_eq!(first_port, 18100);
    assert_eq!(second_port, 18101);
    assert_eq!(
        egress::hop_port(&mut scope, first).await.expect("read"),
        Some(18100)
    );
    scope.commit().await.expect("commit");

    assert_eq!(
        egress::sandbox_for_hop_port(&app, uuid(LOCAL_NODE), 18100)
            .await
            .expect("lookup"),
        Some(first)
    );
    // A pool port nobody holds is not an identity.
    assert_eq!(
        egress::sandbox_for_hop_port(&app, uuid(LOCAL_NODE), 18163)
            .await
            .expect("lookup"),
        None
    );
}

#[tokio::test]
async fn a_port_held_in_another_environment_is_hidden_but_resolvable_for_the_node() {
    let Some(owner) = connect().await else {
        return;
    };
    let app = app_pool().await;
    let environment = uuid(ENVIRONMENT);
    let other = other_environment(&owner).await;
    let mine = sandbox(&owner, environment, "hop-mine").await;
    let theirs = sandbox(&owner, other, "hop-theirs").await;

    let mut other_scope = TenantScope::begin(&app, other).await.expect("other scope");
    let their_port = egress::allocate_hop_port(&mut other_scope, theirs, uuid(LOCAL_NODE))
        .await
        .expect("allocate for the other tenant")
        .expect("a free port");
    other_scope.commit().await.expect("commit");

    // Row-level security hides the other tenant's assignment from a scoped read.
    let mut my_scope = TenantScope::begin(&app, environment)
        .await
        .expect("my scope");
    assert_eq!(
        egress::hop_port(&mut my_scope, theirs).await.expect("read"),
        None
    );
    my_scope.commit().await.expect("commit");

    // The node-authenticated lookup crosses tenants: the port is the identity.
    assert_eq!(
        egress::sandbox_for_hop_port(&app, uuid(LOCAL_NODE), their_port)
            .await
            .expect("lookup"),
        Some(theirs)
    );
    assert_ne!(their_port, 0);
    // The other sandbox never received my environment's port.
    let mut my_scope = TenantScope::begin(&app, environment)
        .await
        .expect("my scope");
    assert_eq!(
        egress::hop_port(&mut my_scope, mine).await.expect("read"),
        None
    );
    my_scope.commit().await.expect("commit");
}

#[tokio::test]
async fn an_exhausted_pool_returns_none_instead_of_sharing_a_port() {
    let Some(owner) = connect().await else {
        return;
    };
    let app = app_pool().await;
    let environment = uuid(ENVIRONMENT);

    // Fill the pool directly, one sandbox per port.
    let ids: Vec<Uuid> = sqlx::query_scalar(
        "INSERT INTO sandboxes (environment_id, cluster_id, node_id, name, image, status)
         SELECT $1, $2, $3, 'hop-full-' || n,
                'ghcr.io/nestbox/base@sha256:0000', 'running'
           FROM generate_series(1, 64) AS n
         RETURNING id",
    )
    .bind(environment)
    .bind(uuid(CLUSTER))
    .bind(uuid(LOCAL_NODE))
    .fetch_all(&owner)
    .await
    .expect("fill the sandboxes");
    for (index, id) in ids.iter().enumerate() {
        sqlx::query(
            "INSERT INTO sandbox_hop_ports (node_id, port, sandbox_id, environment_id)
             VALUES ($1, $2, $3, $4)",
        )
        .bind(uuid(LOCAL_NODE))
        .bind(18100 + index as i32)
        .bind(id)
        .bind(environment)
        .execute(&owner)
        .await
        .expect("fill a port");
    }

    let extra = sandbox(&owner, environment, "hop-extra").await;
    let mut scope = TenantScope::begin(&app, environment).await.expect("scope");
    assert_eq!(
        egress::allocate_hop_port(&mut scope, extra, uuid(LOCAL_NODE))
            .await
            .expect("allocate"),
        None
    );
    scope.commit().await.expect("commit");
}
