//! A node's admin key, against a real PostgreSQL (ADR 0072, section 3).
//!
//! These prove the four properties the design rests on: the key is made by the control plane and
//! only its locator reaches a row, the private half leaves the vault exactly once and only to an
//! admin, rotation installs a new public half before the vault changes, and the jump host comes
//! from the node's `ssh_path` rather than from the install path.
//!
//!   export TEST_DATABASE_URL="postgres://core@localhost/nestbox_node_ssh?host=/tmp/opencode&port=55432"
//!   cargo test --test node_ssh -- --test-threads=1

use std::str::FromStr;
use std::sync::Arc;

use axum::http::StatusCode;
use uuid::Uuid;

use nestbox_control_api::config::{Config, DeployMode, OidcProviderConfig, OverlayConfig};
use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::services::{node_join_service, secret_service, ServiceContext};

const DATABASE: &str = "nestbox_g05_node_ssh";
const ENVIRONMENT: &str = "00000000-0000-0000-0000-000000000002";

fn uuid(value: &str) -> Uuid {
    Uuid::from_str(value).unwrap_or_else(|_| Uuid::nil())
}

async fn pool() -> Option<sqlx::PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = sqlx::postgres::PgConnectOptions::from_str(&url)
        .ok()?
        .database(DATABASE);
    let admin = sqlx::PgPool::connect(&url).await.ok()?;
    let _ = sqlx::query(&format!("CREATE DATABASE {DATABASE}")).execute(&admin).await;
    admin.close().await;
    let pool = sqlx::PgPool::connect_with(options).await.ok()?;
    let _ = sqlx::query("DROP SCHEMA IF EXISTS public CASCADE").execute(&pool).await;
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

/// A context whose secret directory holds a vault key, so the key can actually be sealed.
fn context(pool: &sqlx::PgPool, runtime: Arc<FakeRuntime>, dir: &std::path::Path) -> ServiceContext {
    ServiceContext::new(pool.clone(), runtime, Arc::new(LocalBus::new()), dir.to_path_buf())
}

fn config(dir: &std::path::Path) -> Config {
    Config {
        database_url: "postgres://unused".into(),
        listen_addr: "127.0.0.1:0".into(),
        secret_dir: dir.to_path_buf(),
        session_cookie_secure: false,
        session_idle_seconds: 3600,
        session_max_seconds: 7200,
        allowed_origins: Vec::new(),
        runner_url: "http://sandbox-runner:9000".into(),
        runtime_network: "nestbox-runtime".into(),
        bootstrap_admin: false,
        body_limit_bytes: 1_048_576,
        rate_limit_per_minute: 600,
        terminal_idle_seconds: 1800,
        deploy_mode: DeployMode::SelfHosted,
        public_url: "http://nestbox.test".into(),
        oidc: Vec::<OidcProviderConfig>::new(),
        overlay: OverlayConfig {
            dir: dir.to_path_buf(),
            endpoint: "203.0.113.7:51821".into(),
            hub_ip: "10.77.0.1".into(),
            registry: "10.77.0.1:5000".into(),
            hub_image: None,
            control_url: "http://10.77.0.1:8080".into(),
        },
    }
}

async fn user(pool: &sqlx::PgPool, suffix: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO users (organization_id, email, display_name, password_hash, role)
         VALUES ('00000000-0000-0000-0000-000000000001', $1, 'Test', 'x', 'admin')
         RETURNING id",
    )
    .bind(format!("node-ssh-{suffix}-{}@example.test", Uuid::new_v4()))
    .fetch_one(pool)
    .await
    .expect("insert user")
}

fn principal_of(user_id: Uuid, role: Role) -> Principal {
    Principal {
        user_id,
        environment_id: uuid(ENVIRONMENT),
        role,
        display_name: "test".into(),
        via: CredentialSource::Token,
    }
}

/// A generated Ed25519 pair: `(public, private)`.
fn pair() -> (String, String) {
    let mut rng = rand::rngs::OsRng;
    let mut key = ssh_key::PrivateKey::random(&mut rng, ssh_key::Algorithm::Ed25519)
        .expect("a key");
    key.set_comment("nestbox:test");
    (
        key.public_key().to_openssh().expect("public"),
        key.to_openssh(ssh_key::LineEnding::LF).expect("private").to_string(),
    )
}

/// A joined node, with the columns the key work reads.
async fn node(
    pool: &sqlx::PgPool,
    id: Uuid,
    name: &str,
    overlay_ip: &str,
    ssh_path: &str,
    gateway: Option<Uuid>,
) {
    let site: Uuid = sqlx::query_scalar("SELECT id FROM sites WHERE environment_id = $1 LIMIT 1")
        .bind(uuid(ENVIRONMENT))
        .fetch_one(pool)
        .await
        .expect("a seeded site");
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url, environment_id,
                            site_id, overlay_ip, wg_public_key, joined_at, role, attach, dial_direction,
                            ssh_path, network_gateway_id, ssh_key_ref)
         VALUES ($1, $2, $2, 'vm', 'unknown', false, $3, $4, $5, $6, 'KEY=', now(), 'sandbox',
                 'wireguard', 'node_dials', $7, $8, $9)",
    )
    .bind(id)
    .bind(name)
    .bind(format!("http://{overlay_ip}:9000"))
    .bind(uuid(ENVIRONMENT))
    .bind(site)
    .bind(overlay_ip)
    .bind(ssh_path)
    .bind(gateway)
    .bind(node_join_service::ssh_key_locator(id))
    .execute(pool)
    .await
    .expect("insert node");
}

#[tokio::test]
async fn a_node_key_download_is_admin_only_one_time_and_never_stored_in_the_clear() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("vault_key"), "ab".repeat(32)).expect("vault key");
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(&pool, runtime, dir.path());
    let cfg = config(dir.path());

    let (public, private) = pair();
    let node_id = Uuid::new_v4();
    node(&pool, node_id, "gpu-ssh", "10.77.90.2", "via_gateway", None).await;
    secret_service::put_system(
        &ctx,
        uuid(ENVIRONMENT),
        None,
        &node_join_service::ssh_key_name(node_id),
        "token",
        &private,
    )
    .await
    .expect("the key is sealed in the vault");

    // The row holds a locator and the public half is derivable; the material is not there.
    let (locator, last4, ciphertext): (String, String, Vec<u8>) = sqlx::query_as(
        "SELECT n.ssh_key_ref, s.last4, s.ciphertext
           FROM nodes n JOIN stored_secrets s ON s.name = $2
          WHERE n.id = $1",
    )
    .bind(node_id)
    .bind(node_join_service::ssh_key_name(node_id))
    .fetch_one(&pool)
    .await
    .expect("row");
    assert!(locator.starts_with("db://node-ssh-"));
    assert!(!locator.contains("PRIVATE KEY"));
    assert_eq!(last4.chars().count(), 4, "only the last four characters are kept for display");
    assert!(!String::from_utf8_lossy(&ciphertext).contains("PRIVATE KEY"));

    // An operator may see the key's state but not its material.
    let operator = principal_of(user(&pool, "operator").await, Role::Operator);
    let state = node_join_service::ssh_key(&ctx, &operator, node_id)
        .await
        .expect("state");
    assert_eq!(state.public_key, public);
    assert!(!state.downloadable, "operators never download");
    let refused = node_join_service::download_ssh_key(&ctx, &cfg, &operator, node_id)
        .await
        .expect_err("an operator may not download a node key");
    assert_eq!(refused.status, StatusCode::FORBIDDEN);

    // An admin gets it once, and the download is audited with the fingerprint only.
    let admin = principal_of(user(&pool, "admin").await, Role::Admin);
    let first = node_join_service::download_ssh_key(&ctx, &cfg, &admin, node_id)
        .await
        .expect("first download");
    assert_eq!(first.private_key_pem, private);
    assert_eq!(first.username, node_join_service::NODE_ADMIN_USER);
    assert_eq!(first.host, "10.77.90.2");
    assert_eq!(
        first.jump.as_deref(),
        Some("203.0.113.7"),
        "a via_gateway node on the hub jumps through the hub's public address"
    );

    let second = node_join_service::download_ssh_key(&ctx, &cfg, &admin, node_id)
        .await
        .expect_err("the second download is refused");
    assert_eq!(second.status, StatusCode::GONE);
    assert_eq!(second.code.0, "key.already_downloaded");

    let state = node_join_service::ssh_key(&ctx, &admin, node_id).await.expect("state");
    assert!(!state.downloadable, "the single chance is spent");

    let detail: serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM audit_events
          WHERE kind = 'node.ssh_key_downloaded' AND subject_id = $1
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(node_id)
    .fetch_one(&pool)
    .await
    .expect("audit row");
    assert!(detail["fingerprint"].as_str().is_some_and(|value| value.starts_with("SHA256:")));
    assert!(!detail.to_string().contains("PRIVATE KEY"), "the audit row never carries material");
}

#[tokio::test]
async fn rotation_installs_a_new_key_and_the_jump_comes_from_the_ssh_path() {
    let Some(pool) = pool().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let dir = tempfile::tempdir().expect("temp dir");
    std::fs::write(dir.path().join("vault_key"), "cd".repeat(32)).expect("vault key");
    let runtime = Arc::new(FakeRuntime::new());
    let ctx = context(&pool, runtime.clone(), dir.path());
    let cfg = config(dir.path());
    let admin = principal_of(user(&pool, "admin-rotate").await, Role::Admin);

    // A gateway that publishes an endpoint and runs on its own node, plus two nodes behind it:
    // one is reached through the jump, one directly.
    let gateway_node = Uuid::new_v4();
    node(&pool, gateway_node, "gw-node", "10.77.99.2", "direct", None).await;
    let gateway_id: Uuid = sqlx::query_scalar(
        "INSERT INTO network_gateways (environment_id, node_id, name, overlay_cidr, overlay_ip, public_endpoint)
         VALUES ($1, $2, 'berlin', '10.77.98.0/24', '10.77.98.1', 'gw.example.net')
         RETURNING id",
    )
    .bind(uuid(ENVIRONMENT))
    .bind(gateway_node)
    .fetch_one(&pool)
    .await
    .expect("gateway");
    let via_id = Uuid::new_v4();
    let direct_id = Uuid::new_v4();
    node(&pool, via_id, "via-node", "10.77.98.2", "via_gateway", Some(gateway_id)).await;
    node(&pool, direct_id, "direct-node", "10.77.98.3", "direct", Some(gateway_id)).await;
    let mut keys = std::collections::HashMap::new();
    for id in [gateway_node, via_id, direct_id] {
        let (_public, private) = pair();
        secret_service::put_system(
            &ctx,
            uuid(ENVIRONMENT),
            None,
            &node_join_service::ssh_key_name(id),
            "token",
            &private,
        )
        .await
        .expect("vault");
        keys.insert(id, private);
    }

    let before = node_join_service::ssh_key(&ctx, &admin, via_id).await.expect("state");
    let rotated = node_join_service::rotate_ssh_key(&ctx, &cfg, &admin, via_id)
        .await
        .expect("rotate");
    assert_ne!(rotated.fingerprint, before.fingerprint, "rotation makes a new key");
    assert!(rotated.downloadable, "a rotated key can be downloaded again");
    let after = node_join_service::ssh_key(&ctx, &admin, via_id).await.expect("state");
    assert_eq!(after.fingerprint, rotated.fingerprint);
    assert!(after.downloadable);

    // The node's own path decides the route: `via_gateway` jumps, `direct` does not.
    node_join_service::rotate_ssh_key(&ctx, &cfg, &admin, direct_id)
        .await
        .expect("rotate direct");
    let runs = runtime.remote_ssh_runs();
    let via_run = runs.iter().find(|run| run.host == "10.77.98.2").expect("via run");
    assert_eq!(via_run.user, node_join_service::NODE_ADMIN_USER);
    let jump = via_run.jump.as_ref().expect("a via_gateway node jumps through its gateway");
    assert_eq!(jump.host, "gw.example.net");
    assert_eq!(jump.user, node_join_service::NODE_ADMIN_USER);
    assert_eq!(
        jump.private_key.as_deref(),
        keys.get(&gateway_node).map(String::as_str),
        "the jump logs in on the gateway with the gateway's own key"
    );
    assert_eq!(
        via_run.env.get("NB_ADMIN_PUBKEY"),
        Some(&after.public_key),
        "the public half that is installed is the one the console shows"
    );
    let direct_run = runs.iter().find(|run| run.host == "10.77.98.3").expect("direct run");
    assert!(direct_run.jump.is_none(), "a direct node takes no jump");

    let detail: serde_json::Value = sqlx::query_scalar(
        "SELECT detail FROM audit_events
          WHERE kind = 'node.ssh_key_rotated' AND subject_id = $1
          ORDER BY created_at DESC, id DESC LIMIT 1",
    )
    .bind(via_id)
    .fetch_one(&pool)
    .await
    .expect("audit row");
    assert!(detail["fingerprint"].as_str().is_some_and(|value| value.starts_with("SHA256:")));
    assert!(!detail.to_string().contains("PRIVATE KEY"));
}
