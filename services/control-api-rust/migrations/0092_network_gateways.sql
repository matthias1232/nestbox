-- 0092_network_gateways — a gateway is a node that hubs its nodes (ADR 0072).
--
-- The old `gateways` table stays what it is: the NVIDIA OpenShell gateway that runs
-- sandboxes. A *network* gateway is a node with its own overlay /24, its own WireGuard
-- peer list and optionally nodes of its own. The control plane is always one: its row is
-- called `hub`, has no node and no site, and carries the addresses `OverlayConfig` uses.
--
-- The hub row is created for every data center that already has nodes, so an upgrade
-- changes no existing node's behaviour. A data center with no nodes gets no row and
-- therefore an honest empty state.

CREATE TABLE network_gateways (
    id              uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id  uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    -- NULL for the hub, which is the control plane and not tied to a site.
    site_id         uuid REFERENCES sites(id) ON DELETE SET NULL,
    -- NULL for the hub. One node runs at most one network gateway.
    node_id         uuid REFERENCES nodes(id) ON DELETE CASCADE,
    name            text NOT NULL,
    -- One /24 per gateway, handed out from overlay_site_seq; the gateway is .1 in it.
    overlay_cidr    text NOT NULL,
    overlay_ip      text NOT NULL,
    -- The public half only. The private key is made on the gateway and stays there.
    wg_public_key   text,
    wg_listen_port  integer NOT NULL DEFAULT 51821,
    -- The host other nodes dial; empty when this gateway is only reachable inward.
    public_endpoint text,
    lan_cidrs       text[] NOT NULL DEFAULT '{}',
    status          text NOT NULL DEFAULT 'unknown',
    last_seen_at    timestamptz,
    created_at      timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT network_gateways_name_unique UNIQUE (environment_id, name),
    CONSTRAINT network_gateways_node_unique UNIQUE (node_id),
    CONSTRAINT network_gateways_name_format
        CHECK (name ~ '^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$'),
    CONSTRAINT network_gateways_cidr_format
        CHECK (overlay_cidr ~ '^[0-9]{1,3}(\.[0-9]{1,3}){3}/[0-9]{1,2}$'),
    CONSTRAINT network_gateways_ip_format
        CHECK (overlay_ip ~ '^[0-9]{1,3}(\.[0-9]{1,3}){3}$'),
    CONSTRAINT network_gateways_port_sane
        CHECK (wg_listen_port BETWEEN 1 AND 65535),
    CONSTRAINT network_gateways_status_valid
        CHECK (status IN ('online', 'offline', 'degraded', 'unknown'))
);

CREATE INDEX network_gateways_environment_idx ON network_gateways (environment_id);
CREATE INDEX network_gateways_site_idx ON network_gateways (site_id);
-- A gateway owns a /24 that must not collide with another gateway's. The hub is the same
-- physical network in every data center, so its `/24` repeats by design.
CREATE UNIQUE INDEX network_gateways_cidr_unique
    ON network_gateways (overlay_cidr) WHERE name <> 'hub';

ALTER TABLE network_gateways ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON network_gateways
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE network_gateways IS
  'A node that hubs its own nodes over its own overlay; the control plane is the "hub" row.';
COMMENT ON COLUMN network_gateways.node_id IS
  'The gateway node. NULL on the hub, whose runner is the control plane itself.';
COMMENT ON COLUMN network_gateways.overlay_cidr IS
  'One /24 per gateway. The gateway is .1; its nodes take the next free host addresses.';

-- The hub row per data center that has nodes. The values mirror OverlayConfig's defaults
-- (10.77.0.0/24, 10.77.0.1, UDP 51821); the public endpoint is learned by the service.
INSERT INTO network_gateways
    (environment_id, site_id, node_id, name, overlay_cidr, overlay_ip,
     wg_public_key, wg_listen_port, public_endpoint, lan_cidrs, status, last_seen_at)
SELECT DISTINCT
       n.environment_id, NULL::uuid, NULL::uuid, 'hub'::text, '10.77.0.0/24'::text,
       '10.77.0.1'::text, NULL::text, 51821, NULL::text, '{}'::text[], 'online'::text, now()
  FROM nodes n
 WHERE n.environment_id IS NOT NULL
ON CONFLICT (environment_id, name) DO NOTHING;
