//! Network gateways: the row, its LANs and its client peers (ADR 0072).
//!
//! These queries run inside a tenant scope, so row-level security and the explicit
//! `environment_id` filter agree. The hub is a row like any other; `node_id IS NULL` and the
//! name `hub` say so.

use sqlx::Row;
use uuid::Uuid;

use super::super::TenantScope;
use crate::domain::network_gateway::{
    ClientPeer, NetworkGateway, NetworkGatewayStatus, NewNetworkGateway,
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
          ORDER BY (node_id IS NULL) DESC, name"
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
) -> Result<ClientPeer, StoreError> {
    let sql = format!(
        "INSERT INTO client_peers
            (environment_id, network_gateway_id, user_id, name, wg_public_key, overlay_ip)
         VALUES ($1, $2, $3, $4, $5, $6)
         RETURNING {PEER_COLUMNS}"
    );
    let row = sqlx::query(&sql)
        .bind(scope.environment_id())
        .bind(gateway_id)
        .bind(user_id)
        .bind(name)
        .bind(wg_public_key)
        .bind(overlay_ip)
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
