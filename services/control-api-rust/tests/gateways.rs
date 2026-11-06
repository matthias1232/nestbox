//! The control plane side of a network gateway (ADR 0072): the row and its writes, the peer
//! list a gateway pulls with its node token, and the status it pushes back.
//!
//! The suite owns its database and applies every migration, then speaks as the same roles the
//! appliance uses: the schema owner for fixtures, `nestbox_app` for everything that must obey
//! row-level security. It skips cleanly when `TEST_DATABASE_URL` is unset.
//!
//!   export TEST_DATABASE_URL='postgres://core@localhost:55432/postgres'
//!   cargo test --test gateways -- --test-threads=1

use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;

use sqlx::postgres::PgConnectOptions;
use sqlx::PgPool;
use uuid::Uuid;

use nestbox_control_api::config::{Config, DeployMode, OverlayConfig};
use nestbox_control_api::domain::auth::{CredentialSource, Principal, Role};
use nestbox_control_api::events::bus::LocalBus;
use nestbox_control_api::runtime::fake::FakeRuntime;
use nestbox_control_api::security::node_token;
use nestbox_control_api::services::network_gateway_service::{self, NewGateway};
use nestbox_control_api::services::node_join_service;
use nestbox_control_api::services::ServiceContext;

const DATABASE: &str = "nestbox_g02_gateways";
const ENVIRONMENT: &str = "00000000-0000-0000-0000-000000000002";
const ORGANIZATION: &str = "00000000-0000-0000-0000-000000000001";
const SECOND_ENVIRONMENT: &str = "00000000-0000-0000-0000-0000000000f1";
const SITE: &str = "00000000-0000-0000-0000-0000000000a1";
const SECOND_SITE: &str = "00000000-0000-0000-0000-0000000000a2";

const KEY_TWO: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=";
const KEY_THREE: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=";
const KEY_GATEWAY: &str = "GGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGGG=";

fn uuid(value: &str) -> Uuid {
    Uuid::from_str(value).unwrap_or_else(|_| Uuid::nil())
}

/// Drop and rebuild the suite's database once per process.
///
/// A set `TEST_DATABASE_URL` that cannot be prepared is a failure, not a skip: a green run
/// that proved nothing is worse than a red one.
async fn prepare() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?;
    let maintenance = PgPool::connect_with(options.clone().database("postgres"))
        .await
        .map_err(|error| eprintln!("gateways prepare: connect maintenance: {error}"))
        .ok()?;
    sqlx::query(
        "DO $$BEGIN
            IF NOT EXISTS (SELECT 1 FROM pg_roles WHERE rolname = 'nestbox_app') THEN
                CREATE ROLE nestbox_app LOGIN;
            END IF;
        END$$",
    )
    .execute(&maintenance)
    .await
    .map_err(|error| eprintln!("gateways prepare: role: {error}"))
    .ok()?;
    sqlx::query(&format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"))
        .execute(&maintenance)
        .await
        .map_err(|error| eprintln!("gateways prepare: drop: {error}"))
        .ok()?;
    sqlx::query(&format!("CREATE DATABASE {DATABASE}"))
        .execute(&maintenance)
        .await
        .map_err(|error| eprintln!("gateways prepare: create: {error}"))
        .ok()?;
    let pool = PgPool::connect_with(options.database(DATABASE))
        .await
        .map_err(|error| eprintln!("gateways prepare: connect suite: {error}"))
        .ok()?;
    sqlx::query("GRANT USAGE, CREATE ON SCHEMA public TO nestbox_app")
        .execute(&pool)
        .await
        .map_err(|error| eprintln!("gateways prepare: grant: {error}"))
        .ok()?;
    sqlx::migrate!("./migrations")
        .run(&pool)
        .await
        .map_err(|error| eprintln!("gateways prepare: migrate: {error}"))
        .ok()?;

    // The fixture is what a running installation has: a site, an admin, a joined node on the
    // hub, and a second data center that must never be able to see the first one's gateways.
    sqlx::raw_sql(&format!(
        "INSERT INTO environments (id, organization_id, name, slug)
         VALUES ('{SECOND_ENVIRONMENT}', '{ORGANIZATION}', 'Second', 'second')
         ON CONFLICT DO NOTHING;

         INSERT INTO sites (id, environment_id, name, slug)
         VALUES ('{SITE}', '{ENVIRONMENT}', 'Berlin', 'berlin'),
                ('{SECOND_SITE}', '{SECOND_ENVIRONMENT}', 'Zurich', 'zurich')
         ON CONFLICT DO NOTHING;

         INSERT INTO users (id, organization_id, email, display_name, password_hash, role)
         VALUES ('00000000-0000-0000-0000-0000000000b1', '{ORGANIZATION}',
                 'admin@example.test', 'Admin', 'x', 'admin')
         ON CONFLICT DO NOTHING;
         INSERT INTO user_scopes (user_id, environment_id, role)
         VALUES ('00000000-0000-0000-0000-0000000000b1', '{ENVIRONMENT}', 'admin'),
                ('00000000-0000-0000-0000-0000000000b1', '{SECOND_ENVIRONMENT}', 'admin')
         ON CONFLICT DO NOTHING;

         -- A node that joined before this change: on the hub, with an address in a site /24.
         INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at)
         VALUES ('00000000-0000-0000-0000-0000000000c1', 'existing-01', 'existing-01', 'vm',
                 'online', false, 'http://10.77.9.2:9000', '{ENVIRONMENT}', '{SITE}',
                 '10.77.9.2', 'EEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEEE=', now())
         ON CONFLICT DO NOTHING;

         -- The hub row the migration writes for a data center that already has nodes.
         INSERT INTO network_gateways
             (environment_id, site_id, node_id, name, overlay_cidr, overlay_ip,
              wg_listen_port, lan_cidrs, status, last_seen_at)
         VALUES ('{ENVIRONMENT}', NULL, NULL, 'hub', '10.77.0.0/24', '10.77.0.1',
                 51821, '{{}}'::text[], 'online', now())
         ON CONFLICT (environment_id, name) DO NOTHING;"
    ))
    .execute(&pool)
    .await
    .map_err(|error| eprintln!("gateways prepare: fixture: {error}"))
    .ok()?;
    Some(pool)
}

/// The suite's database, built once and shared by every test.
async fn ready() -> bool {
    if std::env::var("TEST_DATABASE_URL").is_err() {
        return false;
    }
    static READY: tokio::sync::OnceCell<bool> = tokio::sync::OnceCell::const_new();
    *READY
        .get_or_init(|| async {
            match prepare().await {
                Some(_) => true,
                None => panic!("TEST_DATABASE_URL is set but the gateway fixture could not be created"),
            }
        })
        .await
}

async fn pools() -> Option<(PgPool, PgPool)> {
    if !ready().await {
        return None;
    }
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let options = PgConnectOptions::from_str(&url).ok()?;
    let owner = PgPool::connect_with(options.clone().database(DATABASE)).await.ok()?;
    let app = sqlx::postgres::PgPoolOptions::new()
        .max_connections(4)
        .after_connect(|connection, _| {
            Box::pin(async move {
                sqlx::query("SET ROLE nestbox_app").execute(connection).await?;
                Ok(())
            })
        })
        .connect_with(options.database(DATABASE))
        .await
        .ok()?;
    Some((owner, app))
}

fn context(pool: &PgPool) -> ServiceContext {
    ServiceContext::new(
        pool.clone(),
        Arc::new(FakeRuntime::new()),
        Arc::new(LocalBus::new()),
        std::env::temp_dir(),
    )
}

fn config(dir: PathBuf) -> Config {
    Config {
        database_url: "postgres://unused".into(),
        listen_addr: "127.0.0.1:0".into(),
        secret_dir: std::env::temp_dir(),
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
        oidc: Vec::new(),
        overlay: OverlayConfig {
            dir,
            endpoint: "203.0.113.1:51821".into(),
            hub_ip: "10.77.0.1".into(),
            registry: "10.77.0.1:5000".into(),
            hub_image: None,
            control_url: "http://10.77.0.1:8000".into(),
        },
    }
}

fn admin() -> Principal {
    Principal {
        user_id: uuid("00000000-0000-0000-0000-0000000000b1"),
        environment_id: uuid(ENVIRONMENT),
        role: Role::Admin,
        display_name: "Admin".into(),
        via: CredentialSource::Token,
    }
}

fn gateway_name(suffix: &str) -> String {
    format!("gw-{suffix}")
}

/// One peer's block of a `peers.conf`: its comment line up to the next peer or the end.
fn peer_block<'a>(text: &'a str, name: &str) -> &'a str {
    let marker = format!("# {name}");
    let start = text.find(&marker).unwrap_or_else(|| panic!("no peer {name} in {text}"));
    let rest = &text[start..];
    match rest[1..].find("\n# ") {
        Some(end) => &rest[..=end],
        None => rest,
    }
}

async fn create_gateway(
    ctx: &ServiceContext,
    config: &Config,
    name: &str,
    endpoint: Option<&str>,
) -> serde_json::Value {
    network_gateway_service::create(
        ctx,
        config,
        &admin(),
        NewGateway {
            name: name.to_string(),
            site_id: Some(uuid(SITE)),
            wg_listen_port: 51821,
            public_endpoint: endpoint.map(str::to_string),
            lan_cidrs: vec!["192.168.10.0/24".into()],
        },
    )
    .await
    .expect("create a gateway")
}

#[tokio::test]
async fn a_gateway_is_created_with_its_own_network_a_join_token_and_its_dot_one() {
    let Some((owner, pool)) = pools().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);
    let config = config(std::env::temp_dir().join(format!("nestbox-g02-{}", std::process::id())));

    let made = create_gateway(&ctx, &config, &gateway_name("berlin"), Some("gw.example.com")).await;
    let id = made["id"].as_str().expect("an id").to_string();
    let id = uuid(&id);
    let cidr = made["overlay_cidr"].as_str().expect("a network").to_string();
    let ip = made["overlay_ip"].as_str().expect("an address").to_string();
    assert!(cidr.starts_with("10.77.") && cidr.ends_with(".0/24"), "{cidr}");
    assert_eq!(ip, format!("{}.1", cidr.trim_end_matches(".0/24")), "the gateway is .1");
    assert_eq!(made["node_count"], 0);
    assert_eq!(made["kind"], "gateway");
    assert_eq!(made["is_hub"], false);
    assert_eq!(made["status"], "unknown", "nothing has pushed yet");
    assert!(made["tunnel"].is_null(), "a gateway with no node has no uplink");

    // The create hands the operator the one line the machine runs, with a real token.
    let token = made["join_token"].as_str().expect("a join token").to_string();
    let command = made["join_command"].as_str().expect("a command").to_string();
    assert!(command.contains(&token), "the line carries the token");
    assert!(command.contains("/api/v1/join/"), "and the published join route");
    assert!(token.contains('.'), "the gateway token carries its role and gateway");

    // The token is stored as a hash and names the gateway it will run.
    let stored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM node_join_tokens WHERE token_hash = $1 AND node_name = $2",
    )
    .bind(nestbox_control_api::security::session::hash_token(&token))
    .bind(gateway_name("berlin"))
    .fetch_one(&owner)
    .await
    .expect("the token row");
    assert_eq!(stored, 1);

    // List is the same gateway, the hub first, and get agrees with the create answer.
    let listed = network_gateway_service::list(&ctx, &admin()).await.expect("list");
    assert_eq!(listed[0]["name"], "hub", "the hub is always the first row");
    assert!(listed.iter().any(|row| row["id"] == made["id"]));
    let fetched = network_gateway_service::get(&ctx, &admin(), id).await.expect("get");
    assert_eq!(fetched["overlay_cidr"], made["overlay_cidr"]);

    // A second gateway gets a different /24 and its own .1; the sequence never repeats.
    let second = create_gateway(&ctx, &config, &gateway_name("zurich"), None).await;
    assert_ne!(second["overlay_cidr"], made["overlay_cidr"]);
    assert!(!second["overlay_cidr"].as_str().unwrap_or_default().is_empty());

    // Editing the operator fields is the one write the network does not move.
    let updated = network_gateway_service::update(
        &ctx,
        &admin(),
        id,
        Some("gw2.example.com".into()),
        51822,
        vec!["10.10.0.0/16".into()],
    )
    .await
    .expect("update");
    assert_eq!(updated["public_endpoint"], "gw2.example.com");
    assert_eq!(updated["wg_listen_port"], 51822);
    assert_eq!(updated["lan_cidrs"][0], "10.10.0.0/16");
    assert_eq!(updated["overlay_cidr"], made["overlay_cidr"], "the /24 is never edited");

    // A bad edit is refused before anything is written.
    assert!(network_gateway_service::update(&ctx, &admin(), id, Some("https://gw".into()), 51821, Vec::new())
        .await
        .is_err());
    assert!(network_gateway_service::update(&ctx, &admin(), id, None, 0, Vec::new())
        .await
        .is_err());

    // Nothing hangs on the second gateway, so it can go; the hub never can.
    network_gateway_service::delete(&ctx, &admin(), uuid(second["id"].as_str().unwrap_or_default()))
        .await
        .expect("delete an empty gateway");
    let hub = listed.iter().find(|row| row["name"] == "hub").expect("hub").clone();
    let refused = network_gateway_service::delete(&ctx, &admin(), uuid(hub["id"].as_str().unwrap_or_default())).await;
    assert!(refused.is_err(), "the control plane is not deletable");

    // A node behind the gateway keeps it: deleting would orphan the machine.
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction, network_gateway_id)
         VALUES (gen_random_uuid(), $1, $1, 'vm', 'online', false, '', $2, $3, $4, $5, now(),
                 'sandbox', 'wireguard', 'node_dials', $6)",
    )
    .bind(format!("behind-{}", id))
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{}.2", cidr.trim_end_matches(".0/24")))
    .bind(KEY_TWO)
    .bind(id)
    .execute(&owner)
    .await
    .expect("a node behind the gateway");
    let refused = network_gateway_service::delete(&ctx, &admin(), id).await;
    match refused {
        Ok(()) => panic!("a gateway a node hangs on must not be deleted"),
        Err(error) => assert_eq!(error.code.0, "request.conflict"),
    }
}

#[tokio::test]
async fn a_gateway_pulls_its_peers_and_pushes_the_status_of_the_nodes_behind_it() {
    let Some((owner, pool)) = pools().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);
    let dir = std::env::temp_dir().join(format!("nestbox-g02-status-{}", std::process::id()));
    let config = config(dir.clone());

    let made = create_gateway(&ctx, &config, &gateway_name("peers"), Some("gw.example.com")).await;
    let gateway_id = uuid(made["id"].as_str().unwrap_or_default());
    let prefix = made["overlay_cidr"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches(".0/24")
        .to_string();

    // The gateway's own machine, joined with its key and token.
    let gateway_node = Uuid::new_v4();
    let gateway_token = "gateway-node-token-for-the-peers-test";
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction, node_token_ref)
         VALUES ($1, $2, $2, 'vm', 'online', false, '', $3, $4, $5, $6, now(),
                 'gateway', 'wireguard', 'node_dials', $7)",
    )
    .bind(gateway_node)
    .bind(format!("gw-node-{}", gateway_id))
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.1"))
    .bind(KEY_GATEWAY)
    .bind(node_token::hash_locator(gateway_token))
    .execute(&owner)
    .await
    .expect("the gateway node");
    sqlx::query("UPDATE network_gateways SET node_id = $2 WHERE id = $1")
        .bind(gateway_id)
        .bind(gateway_node)
        .execute(&owner)
        .await
        .expect("claim the gateway");

    // One node that dials the gateway, one the gateway dials, and one on its LAN.
    let dialling = Uuid::new_v4();
    let dialled = Uuid::new_v4();
    let on_lan = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction, network_gateway_id)
         VALUES ($1, $2, $2, 'vm', 'online', false, '', $3, $4, $5, $6, now(),
                 'sandbox', 'wireguard', 'node_dials', $7)",
    )
    .bind(dialling)
    .bind("node-dialling")
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.2"))
    .bind(KEY_TWO)
    .bind(gateway_id)
    .execute(&owner)
    .await
    .expect("a node that dials");
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction, public_endpoint, wg_listen_port,
                            network_gateway_id)
         VALUES ($1, $2, $2, 'vm', 'online', false, '', $3, $4, $5, $6, now(),
                 'sandbox', 'wireguard', 'gateway_dials', '203.0.113.9', 51820, $7)",
    )
    .bind(dialled)
    .bind("node-dialled")
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.3"))
    .bind(KEY_THREE)
    .bind(gateway_id)
    .execute(&owner)
    .await
    .expect("a node the gateway dials");
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, joined_at,
                            role, attach, dial_direction, lan_address, network_gateway_id)
         VALUES ($1, $2, $2, 'vm', 'online', false, '', $3, $4, $5, now(),
                 'sandbox', 'lan', 'node_dials', '192.168.10.9'::inet, $6)",
    )
    .bind(on_lan)
    .bind("node-on-lan")
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.4"))
    .bind(gateway_id)
    .execute(&owner)
    .await
    .expect("a LAN node");

    // The peer list is the hub's format: a /32 per WireGuard node, an endpoint only for the node
    // the gateway dials, and nothing for a LAN node, which has no tunnel.
    let peers = network_gateway_service::peers_for_node(&ctx, gateway_node, gateway_token)
        .await
        .expect("the gateway's peers");
    assert!(peers.contains("[Peer]") && peers.contains("PublicKey = "));
    let dialling_block = peer_block(&peers, "node-dialling");
    assert!(dialling_block.contains(&format!("AllowedIPs = {prefix}.2/32")), "{peers}");
    assert!(!dialling_block.contains("Endpoint"), "a node that dials is not dialled back");
    let dialled_block = peer_block(&peers, "node-dialled");
    assert!(dialled_block.contains(&format!("AllowedIPs = {prefix}.3/32")), "{peers}");
    assert!(dialled_block.contains("Endpoint = 203.0.113.9:51820"), "{peers}");
    assert!(dialled_block.contains("PersistentKeepalive = 25"), "{peers}");
    assert!(!peers.contains("node-on-lan"), "a LAN node is not a WireGuard peer");

    // The token is the credential: a wrong one, an empty one and a node without a gateway all
    // refuse instead of answering another machine's peers.
    assert!(network_gateway_service::peers_for_node(&ctx, gateway_node, "wrong").await.is_err());
    assert!(network_gateway_service::peers_for_node(&ctx, dialling, gateway_token).await.is_err());
    assert!(network_gateway_service::peers_for_node(&ctx, dialling, "anything").await.is_err());

    // The status push: a dump of the gateway's own overlay. One peer handshook, the other never.
    let now = chrono::Utc::now().timestamp();
    let dump = format!(
        "{KEY_GATEWAY}\tprivate\t51821\toff\n\
         {KEY_TWO}\t(none)\t(none)\t{prefix}.2/32\t{now}\t120\t340\toff\n\
         {KEY_THREE}\t(none)\t(none)\t{prefix}.3/32\t0\t0\t0\toff\n"
    );
    network_gateway_service::record_status(
        &ctx,
        &config,
        gateway_node,
        gateway_token,
        Some(KEY_GATEWAY),
        None,
        &dump,
    )
    .await
    .expect("the status push");

    // The nodes behind the gateway now carry what the gateway saw, and nothing else changed.
    let (state, rx): (String, i64) =
        sqlx::query_as("SELECT tunnel_state, tunnel_rx_bytes FROM nodes WHERE id = $1")
            .bind(dialling)
            .fetch_one(&owner)
            .await
            .expect("the dialling node");
    assert_eq!((state.as_str(), rx), ("up", 120));
    let state: String = sqlx::query_scalar("SELECT tunnel_state FROM nodes WHERE id = $1")
        .bind(dialled)
        .fetch_one(&owner)
        .await
        .expect("the dialled node");
    assert_eq!(state, "down", "a peer that never handshook is down, not unknown");
    let state: String = sqlx::query_scalar("SELECT tunnel_state FROM nodes WHERE id = $1")
        .bind(on_lan)
        .fetch_one(&owner)
        .await
        .expect("the LAN node");
    assert_eq!(state, "unknown", "a LAN node is not in that dump and keeps what it had");

    // The gateway row learned the key it reported and that it is alive.
    let fetched = network_gateway_service::get(&ctx, &admin(), gateway_id).await.expect("get");
    assert_eq!(fetched["status"], "online");
    assert_eq!(fetched["wg_public_key"], KEY_GATEWAY);
    assert!(fetched["last_seen_at"].is_string());
    assert!(fetched["tunnel"].is_object(), "the gateway's own uplink is reported beside it");
    assert_eq!(fetched["node_count"], 3);
    assert_eq!(fetched["nodes"].as_array().map(Vec::len), Some(3));

    // A gateway runs no runner, so the push is what says the machine is there.
    let status: String = sqlx::query_scalar("SELECT status FROM nodes WHERE id = $1")
        .bind(gateway_node)
        .fetch_one(&owner)
        .await
        .expect("the gateway node's status");
    assert_eq!(status, "online");

    // The dump is kept on disk, and the refresh loop re-applies it. Forgetting the state first
    // proves that the file — not the push handler's own copy — is what the loop reads.
    let path = dir.join("gateways").join(format!("{gateway_id}.tsv"));
    assert!(path.exists(), "the dump is kept at {}", path.display());
    sqlx::query("UPDATE nodes SET tunnel_state = 'unknown', tunnel_rx_bytes = 0 WHERE network_gateway_id = $1")
        .bind(gateway_id)
        .execute(&owner)
        .await
        .expect("forget the pushed state");
    network_gateway_service::refresh_pushed_tunnels(&ctx, &config)
        .await
        .expect("the refresh");
    let (state, rx): (String, i64) =
        sqlx::query_as("SELECT tunnel_state, tunnel_rx_bytes FROM nodes WHERE id = $1")
            .bind(dialling)
            .fetch_one(&owner)
            .await
            .expect("after the refresh");
    assert_eq!((state.as_str(), rx), ("up", 120));

    // A body that is not a dump and a key that is not a key are refused, and neither overwrites
    // the file a good push left behind.
    let before = std::fs::read_to_string(&path).expect("the stored dump");
    assert!(network_gateway_service::record_status(
        &ctx, &config, gateway_node, gateway_token, Some(KEY_GATEWAY), None, "{\"error\":\"nope\"}"
    )
    .await
    .is_err());
    assert!(network_gateway_service::record_status(
        &ctx, &config, gateway_node, gateway_token, Some("not-a-key"), None, &dump
    )
    .await
    .is_err());
    assert_eq!(std::fs::read_to_string(&path).expect("the stored dump"), before);

    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn the_hub_routes_a_gateway_and_its_lan_nodes_through_one_peer() {
    let Some((owner, pool)) = pools().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);
    let config = config(std::env::temp_dir().join(format!("nestbox-g02-peers-{}", std::process::id())));

    let made = create_gateway(&ctx, &config, &gateway_name("routes"), Some("gw.example.com")).await;
    let gateway_id = uuid(made["id"].as_str().unwrap_or_default());
    let prefix = made["overlay_cidr"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches(".0/24")
        .to_string();

    // The gateway's machine and two nodes behind it: one over WireGuard, one on its LAN.
    let gateway_node = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction)
         VALUES ($1, $2, $2, 'vm', 'online', false, '', $3, $4, $5, $6, now(),
                 'gateway', 'wireguard', 'node_dials')",
    )
    .bind(gateway_node)
    .bind(format!("routes-gw-{}", gateway_id))
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.1"))
    .bind(KEY_GATEWAY)
    .execute(&owner)
    .await
    .expect("the gateway node");
    sqlx::query("UPDATE network_gateways SET node_id = $2 WHERE id = $1")
        .bind(gateway_id)
        .bind(gateway_node)
        .execute(&owner)
        .await
        .expect("claim the gateway");
    sqlx::query(
        "INSERT INTO nodes (id, name, display_name, kind, status, is_local, runner_url,
                            environment_id, site_id, overlay_ip, wg_public_key, joined_at,
                            role, attach, dial_direction, network_gateway_id)
         VALUES (gen_random_uuid(), $1, $1, 'vm', 'online', false, '', $2, $3, $4, $5, now(),
                 'sandbox', 'wireguard', 'node_dials', $6),
                (gen_random_uuid(), $7, $7, 'vm', 'online', false, '', $2, $3, $8, NULL, now(),
                 'sandbox', 'lan', 'node_dials', $6)",
    )
    .bind(format!("routes-wg-{}", gateway_id))
    .bind(uuid(ENVIRONMENT))
    .bind(uuid(SITE))
    .bind(format!("{prefix}.2"))
    .bind(KEY_TWO)
    .bind(gateway_id)
    .bind(format!("routes-lan-{}", gateway_id))
    .bind(format!("{prefix}.5"))
    .execute(&owner)
    .await
    .expect("a WireGuard node and a LAN node behind the gateway");

    // The hub's peer list: one peer per gateway, routing its /24 and every LAN node's /32. The
    // WireGuard node behind it is not the hub's peer — the gateway is.
    std::fs::create_dir_all(&config.overlay.dir).expect("the overlay directory");
    node_join_service::write_peers(&owner, &config.overlay.dir)
        .await
        .expect("the hub's peer list");
    let text = std::fs::read_to_string(config.overlay.dir.join("peers.conf")).expect("peers.conf");
    let block = peer_block(&text, &format!("routes-gw-{}", gateway_id));
    assert!(
        block.contains(&format!("AllowedIPs = {prefix}.0/24, {prefix}.5/32")),
        "the gateway routes its network and its LAN node: {block}"
    );
    assert!(
        !text.contains(&format!("# routes-wg-{}", gateway_id)),
        "a node behind a gateway is not the hub's peer"
    );
    // A node on the hub keeps its own /32, which is what every existing node already has.
    let existing = peer_block(&text, "existing-01");
    assert!(existing.contains("AllowedIPs = 10.77.9.2/32"), "{existing}");

    let _ = std::fs::remove_dir_all(&config.overlay.dir);
}

#[tokio::test]
async fn another_data_centers_gateway_does_not_exist_here() {
    let Some((owner, pool)) = pools().await else {
        eprintln!("skipping: TEST_DATABASE_URL is not set");
        return;
    };
    let ctx = context(&pool);

    // The other data center's gateway, written as the schema owner so row-level security does
    // not hide it from this fixture.
    let foreign = Uuid::new_v4();
    sqlx::query(
        "INSERT INTO network_gateways
             (id, environment_id, site_id, node_id, name, overlay_cidr, overlay_ip,
              wg_listen_port, lan_cidrs, status)
         VALUES ($1, $2, $3, NULL, 'elsewhere', '10.77.77.0/24', '10.77.77.1',
                 51821, '{}'::text[], 'unknown')",
    )
    .bind(foreign)
    .bind(uuid(SECOND_ENVIRONMENT))
    .bind(uuid(SECOND_SITE))
    .execute(&owner)
    .await
    .expect("the other data center's gateway");

    // It exists — for its own data center.
    let visible: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_gateways WHERE id = $1")
        .bind(foreign)
        .fetch_one(&owner)
        .await
        .expect("the row");
    assert_eq!(visible, 1);

    // For this one it is a 404, on every read and write, and the list never mentions it.
    let error = network_gateway_service::get(&ctx, &admin(), foreign)
        .await
        .expect_err("a foreign gateway must not be readable");
    assert_eq!(error.code.0, "gateway.not_found");
    let error = network_gateway_service::update(&ctx, &admin(), foreign, None, 51821, Vec::new())
        .await
        .expect_err("a foreign gateway must not be editable");
    assert_eq!(error.code.0, "gateway.not_found");
    let error = network_gateway_service::delete(&ctx, &admin(), foreign)
        .await
        .expect_err("a foreign gateway must not be deletable");
    assert_eq!(error.code.0, "gateway.not_found");
    let listed = network_gateway_service::list(&ctx, &admin()).await.expect("list");
    assert!(!listed.iter().any(|row| row["id"] == foreign.to_string()));

    // And it is still there: the refusals changed nothing.
    let still: i64 = sqlx::query_scalar("SELECT COUNT(*)::bigint FROM network_gateways WHERE id = $1")
        .bind(foreign)
        .fetch_one(&owner)
        .await
        .expect("the row after the refusals");
    assert_eq!(still, 1);
}
