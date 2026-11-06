//! F0's schema upgrade: the migrations after 0091 leave existing nodes working (ADR 0072,
//! ADR 0073).
//!
//! The suite owns its database and applies the migrations in two parts: everything up to
//! 0091, then a fixture that looks like a running installation (a local node, a joined node
//! behind NAT, a persistent root and a second data center), then 0092 to 0096. That is the
//! upgrade an appliance performs in place, not a fresh install.
//!
//! It skips cleanly when `TEST_DATABASE_URL` is unset:
//!
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/nestbox_f0?host=/tmp/opencode/pgtest'
//!   cargo test --test f0_foundation

use std::path::PathBuf;
use std::str::FromStr;

use sqlx::PgPool;
use sqlx::postgres::PgConnectOptions;
use tokio::sync::OnceCell;
use uuid::Uuid;

const DATABASE: &str = "nestbox_f0_foundation";
const DEFAULT_ENV: &str = "00000000-0000-0000-0000-000000000002";
const LOCAL_NODE: &str = "00000000-0000-0000-0000-000000000003";
const SECOND_ENV: &str = "00000000-0000-0000-0000-0000000000f1";
const REMOTE_NODE: &str = "00000000-0000-0000-0000-0000000000f2";
const SECOND_NODE: &str = "00000000-0000-0000-0000-0000000000f3";

static READY: OnceCell<bool> = OnceCell::const_new();

fn migrations_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("migrations")
}

/// Apply every migration whose numeric prefix is in `from..to`, in file-name order.
async fn apply_between(pool: &PgPool, from: u32, to: u32) -> Result<(), sqlx::Error> {
    let mut files: Vec<(u32, PathBuf)> = std::fs::read_dir(migrations_dir())
        .map_err(|error| sqlx::Error::Io(error))?
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_string_lossy().to_string();
            if !name.ends_with(".sql") {
                return None;
            }
            let version = name.split('_').next()?.parse::<u32>().ok()?;
            Some((version, path))
        })
        .collect();
    files.sort_by_key(|(version, _)| *version);
    for (version, path) in files {
        if version < from {
            continue;
        }
        if version >= to {
            break;
        }
        let sql = std::fs::read_to_string(&path).map_err(sqlx::Error::Io)?;
        sqlx::raw_sql(&sql).execute(pool).await?;
    }
    Ok(())
}

/// Create the suite's database once per process.
async fn prepare() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?;
    let maintenance = match PgPool::connect_with(options.clone().database("postgres")).await {
        Ok(pool) => pool,
        Err(error) => {
            eprintln!("f0 prepare: connect maintenance: {error}");
            return None;
        }
    };

    sqlx::query(
        "DO $$BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'nestbox_app') THEN
                CREATE ROLE nestbox_app LOGIN;
            END IF;
        END$$",
    )
    .execute(&maintenance)
    .await
    .map_err(|error| eprintln!("f0 prepare: role: {error}"))
    .ok()?;
    sqlx::query(&format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"))
        .execute(&maintenance)
        .await
        .ok()?;
    sqlx::query(&format!("CREATE DATABASE {DATABASE}"))
        .execute(&maintenance)
        .await
        .ok()?;
    let pool = PgPool::connect_with(options.database(DATABASE)).await.map_err(|error| eprintln!("f0 prepare: connect suite: {error}")).ok()?;
    sqlx::query("GRANT USAGE, CREATE ON SCHEMA public TO nestbox_app")
        .execute(&pool)
        .await
        .map_err(|error| eprintln!("f0 prepare: grant: {error}"))
        .ok()?;

    apply_between(&pool, 0, 92).await.map_err(|error| eprintln!("f0 prepare: migrations before 0092: {error}")).ok()?;

    // An installation that is already running: a local node, a joined node the hub dials
    // (it carries a public endpoint), a persistent root and a second data center.
    sqlx::raw_sql(&format!(
        "INSERT INTO environments (id, organization_id, name, slug)
         VALUES ('{SECOND_ENV}', '00000000-0000-0000-0000-000000000001', 'Second', 'second')
         ON CONFLICT DO NOTHING;

         INSERT INTO nodes
             (id, name, display_name, kind, status, is_local, runner_url, environment_id,
              overlay_ip, wg_public_key, public_endpoint, wg_listen_port, joined_at)
         VALUES
             ('{REMOTE_NODE}', 'remote-01', 'Remote 01', 'vm', 'online', false,
              'http://10.77.1.2:9000', '{DEFAULT_ENV}', '10.77.1.2',
              'REMOTEKEYREMOTEKEYREMOTEKEYREMOTEKEYREMOTEKEY=', '203.0.113.9', 51820, now()),
             ('{SECOND_NODE}', 'second-01', 'Second 01', 'vm', 'online', false,
              'http://10.77.2.2:9000', '{SECOND_ENV}', '10.77.2.2',
              'SECONDKEYSECONDKEYSECONDKEYSECONDKEYSECONDKEY=', NULL, NULL, now());

         INSERT INTO persistent_roots
             (environment_id, node_id, kind, slug, host_path)
         VALUES
             ('{DEFAULT_ENV}', '{REMOTE_NODE}', 'project', 'demo',
              '/var/lib/nestbox/persistent/project--demo');
        "
    ))
    .execute(&pool)
    .await
    .map_err(|error| eprintln!("f0 prepare: fixture: {error}"))
    .ok()?;

    // The upgrade itself.
    apply_between(&pool, 92, 10_000).await.map_err(|error| eprintln!("f0 prepare: migrations 0092+: {error}")).ok()?;
    Some(pool)
}

/// Whether the suite's database exists, created once and shared by both tests.
///
/// A missing `TEST_DATABASE_URL` is a skip. A set one that cannot be prepared is a failure:
/// silently skipping there would report a green run that proved nothing.
async fn ready() -> bool {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        return false;
    }
    *READY
        .get_or_init(|| async {
            match prepare().await {
                Some(_) => true,
                None => panic!("TEST_DATABASE_URL is set but the F0 fixture could not be created"),
            }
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

#[tokio::test]
async fn an_upgrade_keeps_existing_nodes_on_the_hub_and_gives_every_node_a_store() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set or unusable");
        return;
    };

    // The local node runs everything; the joined node is a sandbox node on the hub.
    let (role, attach, ssh_path): (String, String, String) =
        sqlx::query_as("SELECT role, attach, ssh_path FROM nodes WHERE id = $1")
            .bind(Uuid::parse_str(LOCAL_NODE).expect("uuid"))
            .fetch_one(&pool)
            .await
            .expect("local node");
    assert_eq!((role.as_str(), attach.as_str(), ssh_path.as_str()), ("all", "wireguard", "direct"));

    let (role, direction, ssh_path, gateway, overlay): (String, String, String, Option<Uuid>, String) =
        sqlx::query_as(
            "SELECT role, dial_direction, ssh_path, network_gateway_id, overlay_ip
               FROM nodes WHERE id = $1",
        )
        .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("remote node");
    assert_eq!(role, "sandbox");
    assert_eq!(direction, "gateway_dials", "a node with a public endpoint is dialled by the hub");
    assert_eq!(ssh_path, "via_gateway");
    assert_eq!(gateway, None, "NULL means the hub");
    assert_eq!(overlay, "10.77.1.2", "an existing address never changes");

    // One hub row per data center that has nodes, and none for a data center without one.
    let hubs: Vec<(Uuid, Option<Uuid>, String, String)> = sqlx::query_as(
        "SELECT environment_id, node_id, overlay_cidr, overlay_ip
           FROM network_gateways WHERE name = 'hub' ORDER BY environment_id",
    )
    .fetch_all(&pool)
    .await
    .expect("hub rows");
    assert_eq!(hubs.len(), 2, "one hub per data center with nodes");
    assert!(hubs.iter().all(|(_, node, cidr, ip)| node.is_none()
        && cidr == "10.77.0.0/24"
        && ip == "10.77.0.1"));

    // Every node has exactly one default store at today's base, and the existing root points
    // at its node's store.
    let nodes: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM nodes")
        .fetch_one(&pool)
        .await
        .expect("nodes");
    let defaults: i64 =
        sqlx::query_scalar("SELECT COUNT(*)::bigint FROM data_stores WHERE is_default")
            .fetch_one(&pool)
            .await
            .expect("defaults");
    assert_eq!(defaults, nodes);
    let (store_path, store_id): (String, Uuid) = sqlx::query_as(
        "SELECT path, id FROM data_stores WHERE node_id = $1 AND is_default",
    )
    .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
    .fetch_one(&pool)
    .await
    .expect("remote store");
    assert_eq!(store_path, "/var/lib/nestbox/persistent");
    let root_store: Option<Uuid> =
        sqlx::query_scalar("SELECT data_store_id FROM persistent_roots WHERE slug = 'demo'")
            .fetch_one(&pool)
            .await
            .expect("root");
    assert_eq!(root_store, Some(store_id));

    // The two default stores of one node cannot both exist.
    sqlx::query(
        "INSERT INTO data_stores (environment_id, node_id, name, path)
         VALUES ($1, $2, 'scratch', '/mnt/scratch/nestbox')",
    )
    .bind(Uuid::parse_str(DEFAULT_ENV).expect("uuid"))
    .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
    .execute(&pool)
    .await
    .expect("second store");
    let second_default = sqlx::query(
        "UPDATE data_stores SET is_default = true WHERE node_id = $1 AND name = 'scratch'",
    )
    .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
    .execute(&pool)
    .await;
    assert!(second_default.is_err(), "a node has at most one default store");

    // The role gate: a sandbox node runs sandboxes but no models, the local node runs both,
    // and a gateway row would run neither.
    let sandbox_ok: bool = sqlx::query_scalar("SELECT nb_node_usable($1, 'sandbox')")
        .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("sandbox check");
    let model_on_sandbox: bool = sqlx::query_scalar("SELECT nb_node_usable($1, 'model')")
        .bind(Uuid::parse_str(REMOTE_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("model check");
    let model_on_local: bool = sqlx::query_scalar("SELECT nb_node_usable($1, 'model')")
        .bind(Uuid::parse_str(LOCAL_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("local model check");
    assert!(sandbox_ok);
    assert!(!model_on_sandbox);
    assert!(model_on_local);

    // A gateway node runs neither purpose.
    sqlx::query("UPDATE nodes SET role = 'gateway' WHERE id = $1")
        .bind(Uuid::parse_str(SECOND_NODE).expect("uuid"))
        .execute(&pool)
        .await
        .expect("make a gateway node");
    let gateway_sandbox: bool = sqlx::query_scalar("SELECT nb_node_usable($1, 'sandbox')")
        .bind(Uuid::parse_str(SECOND_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("gateway sandbox check");
    let gateway_model: bool = sqlx::query_scalar("SELECT nb_node_usable($1, 'model')")
        .bind(Uuid::parse_str(SECOND_NODE).expect("uuid"))
        .fetch_one(&pool)
        .await
        .expect("gateway model check");
    assert!(!gateway_sandbox && !gateway_model);
}

#[tokio::test]
async fn the_new_tables_are_tenant_scoped_for_the_application_role() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set or unusable");
        return;
    };

    // One connection: `SET ROLE` and a session `set_config` belong to it, and a pool may
    // hand the next query a different backend.
    let mut connection = pool.acquire().await.expect("connection");
    sqlx::raw_sql(&format!(
        "SET ROLE nestbox_app;
         SELECT set_config('app.environment_id', '{DEFAULT_ENV}', false);"
    ))
    .execute(&mut *connection)
    .await
    .expect("scope as the application role");
    let visible: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_gateways")
        .fetch_one(&mut *connection)
        .await
        .expect("gateways as the application role");
    assert_eq!(visible, 1, "only this data center's hub is visible");
    let stores: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM data_stores WHERE is_default")
        .fetch_one(&mut *connection)
        .await
        .expect("stores as the application role");
    assert_eq!(stores, 2, "the local node and the joined node of this data center");
    sqlx::raw_sql("RESET ROLE;")
        .execute(&mut *connection)
        .await
        .expect("reset");
}
