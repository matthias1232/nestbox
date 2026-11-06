-- 0098_gateway_port_maps — a port on a gateway that leads to one node (ADR 0072).
--
-- A node behind a gateway is not reachable from outside on its own address. An operator
-- who needs SSH, or a sandbox port, on such a node asks the gateway for one public port;
-- the gateway forwards it to the node's overlay or LAN address (the `NB-MAP` lines its
-- peer list carries). Nothing is published on the node for this: the gateway is the only
-- machine with a public address.
--
-- The row is the single source of truth. The gateway rebuilds its DNAT and FORWARD rules
-- from it on every peer sync, so a deleted row stops a port working within one sync.

CREATE TABLE gateway_port_maps (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id     uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    network_gateway_id uuid NOT NULL REFERENCES network_gateways(id) ON DELETE CASCADE,
    node_id            uuid NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    -- A sandbox port names the sandbox it belongs to; an SSH map does not.
    sandbox_id         uuid REFERENCES sandboxes(id) ON DELETE CASCADE,
    public_port        integer NOT NULL,
    target_port        integer NOT NULL,
    protocol           text NOT NULL DEFAULT 'tcp',
    -- ssh | sandbox | custom
    purpose            text NOT NULL DEFAULT 'ssh',
    label              text,
    created_by         uuid REFERENCES users(id) ON DELETE SET NULL,
    created_at         timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT gateway_port_maps_public_unique
        UNIQUE (network_gateway_id, protocol, public_port),
    CONSTRAINT gateway_port_maps_port_sane
        CHECK (public_port BETWEEN 1024 AND 65535 AND target_port BETWEEN 1 AND 65535),
    CONSTRAINT gateway_port_maps_protocol_valid
        CHECK (protocol IN ('tcp', 'udp')),
    CONSTRAINT gateway_port_maps_purpose_valid
        CHECK (purpose IN ('ssh', 'sandbox', 'custom'))
);

CREATE INDEX gateway_port_maps_environment_idx ON gateway_port_maps (environment_id);
CREATE INDEX gateway_port_maps_gateway_idx ON gateway_port_maps (network_gateway_id);
CREATE INDEX gateway_port_maps_node_idx ON gateway_port_maps (node_id);

ALTER TABLE gateway_port_maps ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON gateway_port_maps
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE gateway_port_maps IS
  'A public port on a network gateway that forwards to one node or sandbox behind it.';
COMMENT ON COLUMN gateway_port_maps.sandbox_id IS
  'Set for a sandbox port; NULL for the node''s own SSH port.';
