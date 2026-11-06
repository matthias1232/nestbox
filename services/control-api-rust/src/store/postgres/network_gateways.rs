//! Network gateways: the row, its LANs and its client peers (ADR 0072).
//!
//! These queries run inside a tenant scope, so row-level security and the explicit
//! `environment_id` filter agree. The hub is a row like any other; `node_id IS NULL` and the
//! name `hub` say so.

use sqlx::Row;
use uuid::Uuid;

use super::super::TenantScope;
use crate::domain::network_gateway::{
    ClientPeer, NetworkGateway, NetworkGatewayStatus, NewNetworkGateway, PortMap,
};
use crate::error::StoreError;

const GATEWAY_COLUMNS: &str = "id, environment_id, site_id, node_id, name, overlay_cidr, \
     overlay_ip, wg_public_key, wg_listen_port, public_endpoint, lan_cidrs, status, \
     last_seen_at, created_at";

const PEER_COLUMNS: &str = "id, environment_id, network_gateway_id, user_id, name, \
     wg_public_key, overlay_ip, expires_at, revoked_at";

fn row_to_gateway(row: &sqlx::postgres::PgRow) -> Result<NetworkGateway, StoreError> {
    let status_raw: String = row.try_get("status")?;
    Ok(NetworkGateway {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        site_id: row.try_get("site_id")?,
        node_id: row.try_get("node_id")?,
        name: row.try_get("name")?,
        overlay_cidr: row.try_get("overlay_cidr")?,
        overlay_ip: row.try_get("overlay_ip")?,
        wg_public_key: row.try_get("wg_public_key")?,
        wg_listen_port: row.try_get("wg_listen_port")?,
        public_endpoint: row.try_get("public_endpoint")?,
        lan_cidrs: row.try_get("lan_cidrs")?,
        status: NetworkGatewayStatus::parse(&status_raw)
            .unwrap_or(NetworkGatewayStatus::Unknown),
        last_seen_at: row.try_get("last_seen_at")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Every gateway of the data center, hub first, then by name.
pub async fn list(scope: &mut TenantScope<'_>) -> Result<Vec<NetworkGateway>, StoreError> {
    let sql = format!(
        "SELECT {GATEWAY_COLUMNS} FROM network_gateways
          WHERE environment_id = $1
          ORDER BY (name = 'hub') DESC, name"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .fetch_all(scope.connection())
        .await?;
    rows.iter().map(row_to_gateway).collect()
}

/// One gateway by id, scoped to the tenant.
pub async fn get(
    scope: &mut TenantScope<'_>,
    id: Uuid,
) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "SELECT {GATEWAY_COLUMNS} FROM network_gateways
          WHERE environment_id = $1 AND id = $2"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_gateway(&row)
}

/// The hub row of this data center.
pub async fn hub(scope: &mut TenantScope<'_>) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "SELECT {GATEWAY_COLUMNS} FROM network_gateways
          WHERE environment_id = $1 AND node_id IS NULL AND name = 'hub'"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_gateway(&row)
}

/// Write the hub row of a data center that has none.
///
/// Every path that creates a data center calls this in the same transaction. A data center
/// without a hub row cannot accept a node, map a port or answer an access question, so the
/// row is as much a part of a new data center as its first site. It carries no site and no
/// node: the hub is the control plane itself.
pub async fn ensure_hub(
    connection: &mut sqlx::PgConnection,
    environment_id: Uuid,
) -> Result<(), StoreError> {
    let hub = NewNetworkGateway::hub();
    sqlx::query(
        "INSERT INTO network_gateways
            (environment_id, site_id, node_id, name, overlay_cidr, overlay_ip,
             wg_public_key, wg_listen_port, public_endpoint, lan_cidrs, status, last_seen_at)
         VALUES ($1, NULL, NULL, $2, $3, $4, NULL, $5, NULL, '{}', 'online', now())
         ON CONFLICT (environment_id, name) DO NOTHING",
    )
    .bind(environment_id)
    .bind(&hub.name)
    .bind(&hub.overlay_cidr)
    .bind(&hub.overlay_ip)
    .bind(hub.wg_listen_port)
    .execute(connection)
    .await?;
    Ok(())
}

/// Insert a gateway. `node_id` may be `None` while the node is still being installed; the
/// `hub` row is the only one that is meant to stay without a node.
pub async fn create(
    scope: &mut TenantScope<'_>,
    request: &NewNetworkGateway,
    node_id: Option<Uuid>,
) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "INSERT INTO network_gateways
            (environment_id, site_id, node_id, name, overlay_cidr, overlay_ip,
             wg_public_key, wg_listen_port, public_endpoint, lan_cidrs, status)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'unknown')
         RETURNING {GATEWAY_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(request.site_id)
        .bind(node_id)
        .bind(&request.name)
        .bind(&request.overlay_cidr)
        .bind(&request.overlay_ip)
        .bind(request.wg_public_key.as_deref())
        .bind(request.wg_listen_port)
        .bind(request.public_endpoint.as_deref())
        .bind(request.lan_cidrs.as_slice())
        .fetch_one(scope.connection())
        .await?;
    row_to_gateway(&row)
}

/// Change the fields an operator edits: endpoint, listen port and LAN list.
pub async fn update_endpoint(
    scope: &mut TenantScope<'_>,
    id: Uuid,
    public_endpoint: Option<&str>,
    wg_listen_port: i32,
    lan_cidrs: &[String],
) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "UPDATE network_gateways
            SET public_endpoint = $3, wg_listen_port = $4, lan_cidrs = $5
          WHERE environment_id = $1 AND id = $2
          RETURNING {GATEWAY_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .bind(public_endpoint)
        .bind(wg_listen_port)
        .bind(lan_cidrs)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_gateway(&row)
}

/// Attach the gateway row to its node once the node exists.
pub async fn set_node(
    scope: &mut TenantScope<'_>,
    id: Uuid,
    node_id: Uuid,
) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "UPDATE network_gateways
            SET node_id = $3
          WHERE environment_id = $1 AND id = $2
          RETURNING {GATEWAY_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(id)
        .bind(node_id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_gateway(&row)
}

/// Record what the gateway reported about itself.
pub async fn set_status(
    scope: &mut TenantScope<'_>,
    id: Uuid,
    status: NetworkGatewayStatus,
    public_key: Option<&str>,
) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "UPDATE network_gateways
            SET status = $3, wg_public_key = COALESCE($4, wg_public_key), last_seen_at = now()
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(id)
    .bind(status.as_str())
    .bind(public_key)
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// Delete a gateway. The caller refuses first while nodes still belong to it; the hub row
/// cannot be deleted at all.
pub async fn delete(scope: &mut TenantScope<'_>, id: Uuid) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "DELETE FROM network_gateways
          WHERE environment_id = $1 AND id = $2 AND name <> 'hub'",
    )
    .bind(scope.environment_id())
    .bind(id)
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// How many nodes still use this gateway. A delete is refused while this is above zero.
pub async fn node_count(scope: &mut TenantScope<'_>, id: Uuid) -> Result<i64, StoreError> {
    let count: i64 = sqlx::query_scalar(
        "SELECT COUNT(*)::bigint FROM nodes
          WHERE environment_id = $1 AND network_gateway_id = $2",
    )
    .bind(scope.environment_id())
    .bind(id)
    .fetch_one(scope.connection())
    .await?;
    Ok(count)
}

/// The next `/24` number a gateway may own (ADR 0072).
///
/// The sequence is shared with site networks, so a gateway network can never collide with a
/// site's. The service turns the number into an address and refuses one above 254; the store
/// only hands out the number.
pub async fn next_overlay_number(scope: &mut TenantScope<'_>) -> Result<i64, StoreError> {
    let number: i64 = sqlx::query_scalar("SELECT nextval('overlay_site_seq')")
        .fetch_one(scope.connection())
        .await?;
    Ok(number)
}

/// The gateway row a node runs, if it runs one.
///
/// A node presents its own token, and a token speaks for its machine only: this is what makes
/// `GET /gateway/peers` and `POST /gateway/status` scoped to that gateway instead of to the
/// installation.
pub async fn for_node(scope: &mut TenantScope<'_>, node_id: Uuid) -> Result<NetworkGateway, StoreError> {
    let sql = format!(
        "SELECT {GATEWAY_COLUMNS} FROM network_gateways
          WHERE environment_id = $1 AND node_id = $2"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(node_id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    row_to_gateway(&row)
}

/// One node that belongs to a gateway, with what its tunnel last reported.
///
/// Read for the gateway's page, its peer list and the pushed status: the console needs the
/// node rows, and the node-token answer needs the key and the direction of each of them.
#[derive(Debug, Clone)]
pub struct GatewayNode {
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub role: String,
    pub attach: String,
    pub dial_direction: String,
    pub overlay_ip: Option<String>,
    pub lan_address: Option<String>,
    pub wg_public_key: Option<String>,
    pub public_endpoint: Option<String>,
    pub wg_listen_port: Option<i32>,
    pub tunnel_state: String,
    pub tunnel_handshake_at: Option<chrono::DateTime<chrono::Utc>>,
    pub tunnel_rx_bytes: i64,
    pub tunnel_tx_bytes: i64,
}

const ATTACHED_NODE_COLUMNS: &str = "id, name, display_name, role, attach, dial_direction, \
     overlay_ip, host(lan_address) AS lan_address, wg_public_key, public_endpoint, \
     wg_listen_port, tunnel_state, tunnel_handshake_at, tunnel_rx_bytes, tunnel_tx_bytes";

fn row_to_gateway_node(row: &sqlx::postgres::PgRow) -> Result<GatewayNode, StoreError> {
    Ok(GatewayNode {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        display_name: row.try_get("display_name")?,
        role: row.try_get("role")?,
        attach: row.try_get("attach")?,
        dial_direction: row.try_get("dial_direction")?,
        overlay_ip: row.try_get("overlay_ip")?,
        lan_address: row.try_get("lan_address")?,
        wg_public_key: row.try_get("wg_public_key")?,
        public_endpoint: row.try_get("public_endpoint")?,
        wg_listen_port: row.try_get("wg_listen_port")?,
        tunnel_state: row.try_get("tunnel_state")?,
        tunnel_handshake_at: row.try_get("tunnel_handshake_at")?,
        tunnel_rx_bytes: row.try_get("tunnel_rx_bytes")?,
        tunnel_tx_bytes: row.try_get("tunnel_tx_bytes")?,
    })
}

/// The nodes that belong to a gateway. `None` means the hub.
///
/// The hub is "no gateway chosen" (`network_gateway_id IS NULL`), exactly as the column means
/// it everywhere else. A gateway node is not a node *of* the hub and the control plane's own
/// host is not a node *of* the hub either, so both stay out of the hub's list.
pub async fn nodes_of(
    scope: &mut TenantScope<'_>,
    gateway_id: Option<Uuid>,
) -> Result<Vec<GatewayNode>, StoreError> {
    let sql = format!(
        "SELECT {ATTACHED_NODE_COLUMNS} FROM nodes
          WHERE environment_id = $1
            AND (network_gateway_id = $2
                 OR ($2::uuid IS NULL AND network_gateway_id IS NULL
                     AND role <> 'gateway' AND NOT is_local))
          ORDER BY name"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .fetch_all(scope.connection())
        .await?;
    rows.iter().map(row_to_gateway_node).collect()
}

/// The gateway's own uplink as the control plane last saw it.
#[derive(Debug, Clone)]
pub struct GatewayUplink {
    pub state: String,
    pub handshake_at: Option<chrono::DateTime<chrono::Utc>>,
    pub rx_bytes: i64,
    pub tx_bytes: i64,
    pub endpoint: Option<String>,
}

/// One node's tunnel row, for the gateway's page. A gateway node has no runner, so its own
/// tunnel is the only health signal it can give.
pub async fn tunnel_of(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Option<GatewayUplink>, StoreError> {
    let row = sqlx::query(
        "SELECT tunnel_state, tunnel_handshake_at, tunnel_rx_bytes, tunnel_tx_bytes,
                public_endpoint
           FROM nodes
          WHERE environment_id = $1 AND id = $2",
    )
    .bind(scope.environment_id())
    .bind(node_id)
    .fetch_optional(scope.connection())
    .await?;
    let Some(row) = row else { return Ok(None) };
    Ok(Some(GatewayUplink {
        state: row.try_get("tunnel_state")?,
        handshake_at: row.try_get("tunnel_handshake_at")?,
        rx_bytes: row.try_get("tunnel_rx_bytes")?,
        tx_bytes: row.try_get("tunnel_tx_bytes")?,
        endpoint: row.try_get("public_endpoint")?,
    }))
}

/// A node's name, for the sentence that refuses deleting the gateway it runs.
pub async fn node_name(scope: &mut TenantScope<'_>, node_id: Uuid) -> Result<Option<String>, StoreError> {
    let name: Option<String> =
        sqlx::query_scalar("SELECT name FROM nodes WHERE environment_id = $1 AND id = $2")
            .bind(scope.environment_id())
            .bind(node_id)
            .fetch_optional(scope.connection())
            .await?;
    Ok(name)
}

/// What a node that presents a token is: its data center and the locator of its token.
///
/// Unscoped on purpose: the caller is a node, which has no session, and the answer is what
/// lets the scope be opened at all. `nodes` carries no row-level security (ADR 0034).
pub async fn node_credentials(
    pool: &sqlx::PgPool,
    node_id: Uuid,
) -> Result<Option<(Option<Uuid>, Option<String>)>, StoreError> {
    let row: Option<(Option<Uuid>, Option<String>)> = sqlx::query_as(
        "SELECT environment_id, node_token_ref FROM nodes
          WHERE id = $1 AND wg_public_key IS NOT NULL",
    )
    .bind(node_id)
    .fetch_optional(pool)
    .await?;
    Ok(row)
}

/// The nodes of one gateway as the pushed status needs them: key, tenant and last state.
///
/// Unscoped: the status push of a gateway speaks for one machine at a time, and `nodes` has no
/// row-level security. The caller passes the gateway id the node token proved.
pub async fn nodes_for_gateway_refresh(
    pool: &sqlx::PgPool,
    gateway_id: Uuid,
) -> Result<Vec<super::node_gateway::TunnelNode>, StoreError> {
    let rows: Vec<(Uuid, Option<Uuid>, String, String)> = sqlx::query_as(
        "SELECT id, environment_id, wg_public_key, tunnel_state FROM nodes
          WHERE network_gateway_id = $1 AND wg_public_key IS NOT NULL",
    )
    .bind(gateway_id)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, environment_id, wg_public_key, tunnel_state)| super::node_gateway::TunnelNode {
            id,
            environment_id,
            wg_public_key,
            tunnel_state,
        })
        .collect())
}

/// Mark a gateway's own node online. A gateway runs no runner, so the sync loop can never see
/// it answer; its status push is the only proof that the machine is there.
pub async fn mark_node_online(pool: &sqlx::PgPool, node_id: Uuid) -> Result<(), StoreError> {
    sqlx::query("UPDATE nodes SET status = 'online', last_seen = now(), updated_at = now() WHERE id = $1")
        .bind(node_id)
        .execute(pool)
        .await?;
    Ok(())
}

/// Store the address the gateway reports for the LAN it fronts.
///
/// Unscoped like its neighbours above: the caller is a node that has just proved its token, and
/// `nodes` carries no row-level security (ADR 0034). A gateway's `lan_address` describes its own
/// LAN, not its uplink, so the CHECK that ties a node's address to `attach = 'lan'` allows the
/// gateway role (migration 0099).
pub async fn record_node_lan_address(
    pool: &sqlx::PgPool,
    node_id: Uuid,
    lan_address: &str,
) -> Result<(), StoreError> {
    sqlx::query("UPDATE nodes SET lan_address = $2::inet, updated_at = now() WHERE id = $1")
        .bind(node_id)
        .bind(lan_address)
        .execute(pool)
        .await?;
    Ok(())
}

/// The client profiles of one gateway, newest first. Revoked and expired rows stay for the
/// audit trail; the console shows them greyed out.
pub async fn client_peers(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
) -> Result<Vec<ClientPeer>, StoreError> {
    let sql = format!(
        "SELECT {PEER_COLUMNS} FROM client_peers
          WHERE environment_id = $1 AND network_gateway_id = $2
          ORDER BY expires_at DESC"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .fetch_all(scope.connection())
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ClientPeer {
                id: row.try_get("id")?,
                environment_id: row.try_get("environment_id")?,
                network_gateway_id: row.try_get("network_gateway_id")?,
                user_id: row.try_get("user_id")?,
                name: row.try_get("name")?,
                wg_public_key: row.try_get("wg_public_key")?,
                overlay_ip: row.try_get("overlay_ip")?,
                expires_at: row.try_get("expires_at")?,
                revoked_at: row.try_get("revoked_at")?,
            })
        })
        .collect()
}

/// Store a client peer. The caller allocated the address and holds the private key; this
/// row carries only the public half.
pub async fn insert_client_peer(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    user_id: Uuid,
    name: &str,
    wg_public_key: &str,
    overlay_ip: &str,
    expires_at: chrono::DateTime<chrono::Utc>,
) -> Result<ClientPeer, StoreError> {
    let sql = format!(
        "INSERT INTO client_peers
            (environment_id, network_gateway_id, user_id, name, wg_public_key, overlay_ip,
             expires_at)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING {PEER_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .bind(user_id)
        .bind(name)
        .bind(wg_public_key)
        .bind(overlay_ip)
        .bind(expires_at)
        .fetch_one(scope.connection())
        .await?;
    Ok(ClientPeer {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        network_gateway_id: row.try_get("network_gateway_id")?,
        user_id: row.try_get("user_id")?,
        name: row.try_get("name")?,
        wg_public_key: row.try_get("wg_public_key")?,
        overlay_ip: row.try_get("overlay_ip")?,
        expires_at: row.try_get("expires_at")?,
        revoked_at: row.try_get("revoked_at")?,
    })
}

/// Revoke a peer now. Idempotent for an already revoked row.
pub async fn revoke_client_peer(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    peer_id: Uuid,
) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "UPDATE client_peers SET revoked_at = now()
          WHERE environment_id = $1 AND network_gateway_id = $2 AND id = $3",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .bind(peer_id)
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// The client profiles a gateway may still apply: neither revoked nor expired.
pub async fn active_client_peers(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
) -> Result<Vec<ClientPeer>, StoreError> {
    let sql = format!(
        "SELECT {PEER_COLUMNS} FROM client_peers
          WHERE environment_id = $1 AND network_gateway_id = $2
            AND revoked_at IS NULL AND expires_at > now()
          ORDER BY overlay_ip"
    );
    let rows = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .fetch_all(scope.connection())
        .await?;
    rows.iter()
        .map(|row| {
            Ok(ClientPeer {
                id: row.try_get("id")?,
                environment_id: row.try_get("environment_id")?,
                network_gateway_id: row.try_get("network_gateway_id")?,
                user_id: row.try_get("user_id")?,
                name: row.try_get("name")?,
                wg_public_key: row.try_get("wg_public_key")?,
                overlay_ip: row.try_get("overlay_ip")?,
                expires_at: row.try_get("expires_at")?,
                revoked_at: row.try_get("revoked_at")?,
            })
        })
        .collect()
}

/// One client profile of a gateway, or `NotFound`.
pub async fn client_peer(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    peer_id: Uuid,
) -> Result<ClientPeer, StoreError> {
    let sql = format!(
        "SELECT {PEER_COLUMNS} FROM client_peers
          WHERE environment_id = $1 AND network_gateway_id = $2 AND id = $3"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .bind(peer_id)
        .fetch_optional(scope.connection())
        .await?
        .ok_or(StoreError::NotFound)?;
    Ok(ClientPeer {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        network_gateway_id: row.try_get("network_gateway_id")?,
        user_id: row.try_get("user_id")?,
        name: row.try_get("name")?,
        wg_public_key: row.try_get("wg_public_key")?,
        overlay_ip: row.try_get("overlay_ip")?,
        expires_at: row.try_get("expires_at")?,
        revoked_at: row.try_get("revoked_at")?,
    })
}

/// Every address inside one `/24` that is already spoken for.
///
/// A node's row is not the only claimant: a personal profile takes an address, and a node
/// that is moving holds its target address before its row switches. Handing any of them out
/// again would give two peers the same `/32`, so the allocator reads all three sources.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AddressesInUse {
    /// Addresses of the nodes whose row already says so.
    pub nodes: Vec<String>,
    /// Addresses of live personal profiles.
    pub clients: Vec<String>,
    /// Target addresses of moves that are still pending or running.
    pub moves: Vec<String>,
}

impl AddressesInUse {
    /// Every address, together, in the shape the allocator consumes.
    pub fn all(&self) -> Vec<String> {
        self.nodes
            .iter()
            .chain(self.clients.iter())
            .chain(self.moves.iter())
            .cloned()
            .collect()
    }
}

/// The addresses one `/24` already holds, from every table that can hold one.
///
/// It takes the connection rather than opening a scope, because a node join allocates inside
/// its own transaction: the node row and its address must appear together or not at all.
pub async fn addresses_in_use(
    connection: &mut sqlx::PgConnection,
    environment_id: Uuid,
    prefix: &str,
) -> Result<AddressesInUse, StoreError> {
    let like = format!("{prefix}.%");
    let nodes: Vec<String> = sqlx::query_scalar(
        "SELECT overlay_ip FROM nodes
          WHERE environment_id = $1 AND overlay_ip LIKE $2",
    )
    .bind(environment_id)
    .bind(&like)
    .fetch_all(&mut *connection)
    .await?;
    let clients: Vec<String> = sqlx::query_scalar(
        "SELECT overlay_ip FROM client_peers
          WHERE environment_id = $1 AND overlay_ip LIKE $2",
    )
    .bind(environment_id)
    .bind(&like)
    .fetch_all(&mut *connection)
    .await?;
    let moves: Vec<Option<String>> = sqlx::query_scalar(
        "SELECT payload->>'to_overlay_ip' FROM jobs
          WHERE environment_id = $1 AND kind = 'node_gateway_move'
            AND status IN ('pending', 'running')
            AND payload->>'to_overlay_ip' LIKE $2",
    )
    .bind(environment_id)
    .bind(&like)
    .fetch_all(&mut *connection)
    .await?;
    Ok(AddressesInUse {
        nodes,
        clients,
        moves: moves.into_iter().flatten().collect(),
    })
}

/// The port maps of one gateway, the SSH ones first.
pub async fn port_maps(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
) -> Result<Vec<PortMap>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, environment_id, network_gateway_id, node_id, sandbox_id, public_port,
                target_port, protocol, purpose, label, created_at
           FROM gateway_port_maps
          WHERE environment_id = $1 AND network_gateway_id = $2
          ORDER BY (purpose = 'ssh') DESC, public_port",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .fetch_all(scope.connection())
    .await?;
    rows.iter().map(row_to_port_map).collect()
}

/// The port maps that lead to one node.
pub async fn port_maps_for_node(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<Vec<PortMap>, StoreError> {
    let rows = sqlx::query(
        "SELECT id, environment_id, network_gateway_id, node_id, sandbox_id, public_port,
                target_port, protocol, purpose, label, created_at
           FROM gateway_port_maps
          WHERE environment_id = $1 AND node_id = $2
          ORDER BY (purpose = 'ssh') DESC, public_port",
    )
    .bind(scope.environment_id())
    .bind(node_id)
    .fetch_all(scope.connection())
    .await?;
    rows.iter().map(row_to_port_map).collect()
}

fn row_to_port_map(row: &sqlx::postgres::PgRow) -> Result<PortMap, StoreError> {
    Ok(PortMap {
        id: row.try_get("id")?,
        environment_id: row.try_get("environment_id")?,
        network_gateway_id: row.try_get("network_gateway_id")?,
        node_id: row.try_get("node_id")?,
        sandbox_id: row.try_get("sandbox_id")?,
        public_port: row.try_get("public_port")?,
        target_port: row.try_get("target_port")?,
        protocol: row.try_get("protocol")?,
        purpose: row.try_get("purpose")?,
        label: row.try_get("label")?,
        created_at: row.try_get("created_at")?,
    })
}

/// Store one gateway port map. The caller allocated the public port and checked the target.
pub async fn insert_port_map(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    node_id: Uuid,
    sandbox_id: Option<Uuid>,
    public_port: i32,
    target_port: i32,
    protocol: &str,
    purpose: &str,
    label: Option<&str>,
    created_by: Option<Uuid>,
) -> Result<PortMap, StoreError> {
    let row = sqlx::query(
        "INSERT INTO gateway_port_maps
            (environment_id, network_gateway_id, node_id, sandbox_id, public_port,
             target_port, protocol, purpose, label, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         RETURNING id, environment_id, network_gateway_id, node_id, sandbox_id, public_port,
                   target_port, protocol, purpose, label, created_at",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .bind(node_id)
    .bind(sandbox_id)
    .bind(public_port)
    .bind(target_port)
    .bind(protocol)
    .bind(purpose)
    .bind(label)
    .bind(created_by)
    .fetch_one(scope.connection())
    .await?;
    row_to_port_map(&row)
}

/// Delete one port map of a gateway.
pub async fn delete_port_map(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    map_id: Uuid,
) -> Result<(), StoreError> {
    let affected = sqlx::query(
        "DELETE FROM gateway_port_maps
          WHERE environment_id = $1 AND network_gateway_id = $2 AND id = $3",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .bind(map_id)
    .execute(scope.connection())
    .await?
    .rows_affected();
    if affected == 0 {
        Err(StoreError::NotFound)
    } else {
        Ok(())
    }
}

/// The first free public port in `[first, last]` for a gateway and protocol.
///
/// `generate_series` plus `NOT EXISTS` leaves the choice to the database in one statement, so
/// two concurrent requests cannot both see the same port as free and one unique violation is
/// the worst that happens.
pub async fn next_public_port(
    scope: &mut TenantScope<'_>,
    gateway_id: Uuid,
    protocol: &str,
    first: i32,
    last: i32,
) -> Result<Option<i32>, StoreError> {
    let port: Option<i32> = sqlx::query_scalar(
        "SELECT candidate FROM generate_series($3, $4) AS candidate
          WHERE NOT EXISTS (
                SELECT 1 FROM gateway_port_maps m
                 WHERE m.environment_id = $1 AND m.network_gateway_id = $2
                   AND m.protocol = $5 AND m.public_port = candidate)
          ORDER BY candidate LIMIT 1",
    )
    .bind(scope.environment_id())
    .bind(gateway_id)
    .bind(first)
    .bind(last)
    .bind(protocol)
    .fetch_optional(scope.connection())
    .await?;
    Ok(port)
}

/// The sandbox and node port one published forward points at, when it belongs to that node.
pub async fn forward_target(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
    forward_id: Uuid,
) -> Result<Option<(Uuid, i32, String)>, StoreError> {
    let row: Option<(Uuid, i32, String)> = sqlx::query_as(
        "SELECT f.sandbox_id, f.local_port, COALESCE(f.label, s.name)
           FROM forwards f
           JOIN sandboxes s ON s.id = f.sandbox_id
          WHERE f.environment_id = $1 AND f.id = $2 AND s.node_id = $3",
    )
    .bind(scope.environment_id())
    .bind(forward_id)
    .bind(node_id)
    .fetch_optional(scope.connection())
    .await?;
    Ok(row)
}

/// What the Access tab needs about one node and the gateway it belongs to.
#[derive(Debug, Clone)]
pub struct NodeAccessFacts {
    pub id: Uuid,
    pub name: String,
    pub display_name: String,
    pub role: String,
    pub attach: String,
    pub ssh_path: String,
    pub overlay_ip: Option<String>,
    pub lan_address: Option<String>,
    pub network_gateway_id: Option<Uuid>,
    /// The address clients dial, when an operator set one.
    pub public_address: Option<String>,
    pub is_local: bool,
}

/// Read the fields a node's access answer is built from.
///
/// `nodes` carries no row-level security (ADR 0034), so the tenant check is the same
/// `nb_node_usable` predicate the node page uses; another data center's node is a 404.
pub async fn node_access_facts(
    scope: &mut TenantScope<'_>,
    node_id: Uuid,
) -> Result<NodeAccessFacts, StoreError> {
    let row = sqlx::query(
        "SELECT id, name, display_name, role, attach, ssh_path, overlay_ip,
                host(lan_address) AS lan_address, network_gateway_id, public_address, is_local
           FROM nodes
          WHERE id = $1
            AND nb_node_usable(environment_id, current_setting('app.environment_id', true)::uuid)",
    )
    .bind(node_id)
    .fetch_optional(scope.connection())
    .await?
    .ok_or(StoreError::NotFound)?;
    Ok(NodeAccessFacts {
        id: row.try_get("id")?,
        name: row.try_get("name")?,
        display_name: row.try_get("display_name")?,
        role: row.try_get("role")?,
        attach: row.try_get("attach")?,
        ssh_path: row.try_get("ssh_path")?,
        overlay_ip: row.try_get("overlay_ip")?,
        lan_address: row.try_get("lan_address")?,
        network_gateway_id: row.try_get("network_gateway_id")?,
        public_address: row.try_get("public_address")?,
        is_local: row.try_get("is_local")?,
    })
}
