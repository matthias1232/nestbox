-- 0093_node_attachment — how a node reaches its gateway, and what it may run (ADR 0072).
--
-- Direction is a field, not a side effect of the install path: every installer renders the
-- same four values. Existing nodes keep today's behaviour:
--   * a node with a `public_endpoint` was dialled by the hub, so it stays `gateway_dials`;
--   * a joined node is reached through its gateway, so it gets `ssh_path = 'via_gateway'`;
--   * the local node is the one machine that runs everything, so its role is `all`.
--
-- `network_gateway_id` stays NULL for every existing node: NULL means the hub, which is the
-- gateway each of them already talks to.

ALTER TABLE nodes
    ADD COLUMN IF NOT EXISTS network_gateway_id uuid REFERENCES network_gateways(id) ON DELETE RESTRICT,
    ADD COLUMN IF NOT EXISTS role text NOT NULL DEFAULT 'sandbox',
    ADD COLUMN IF NOT EXISTS attach text NOT NULL DEFAULT 'wireguard',
    ADD COLUMN IF NOT EXISTS dial_direction text NOT NULL DEFAULT 'node_dials',
    ADD COLUMN IF NOT EXISTS ssh_path text NOT NULL DEFAULT 'direct',
    ADD COLUMN IF NOT EXISTS lan_address inet,
    ADD COLUMN IF NOT EXISTS ssh_key_ref text;

DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'nodes_role_valid') THEN
        ALTER TABLE nodes ADD CONSTRAINT nodes_role_valid
            CHECK (role IN ('sandbox', 'model', 'gateway', 'all'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'nodes_attach_valid') THEN
        ALTER TABLE nodes ADD CONSTRAINT nodes_attach_valid
            CHECK (attach IN ('wireguard', 'lan'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'nodes_dial_direction_valid') THEN
        ALTER TABLE nodes ADD CONSTRAINT nodes_dial_direction_valid
            CHECK (dial_direction IN ('node_dials', 'gateway_dials'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'nodes_ssh_path_valid') THEN
        ALTER TABLE nodes ADD CONSTRAINT nodes_ssh_path_valid
            CHECK (ssh_path IN ('via_gateway', 'direct'));
    END IF;
    IF NOT EXISTS (SELECT 1 FROM pg_constraint WHERE conname = 'nodes_lan_address_needs_lan') THEN
        ALTER TABLE nodes ADD CONSTRAINT nodes_lan_address_needs_lan
            CHECK (lan_address IS NULL OR attach = 'lan');
    END IF;
END $$;

CREATE INDEX IF NOT EXISTS nodes_network_gateway_idx ON nodes (network_gateway_id);
CREATE INDEX IF NOT EXISTS nodes_role_idx ON nodes (role);

-- The local node runs sandboxes and models. Existing joined nodes keep the default
-- `sandbox`; a gateway node is created later with its role named explicitly.
UPDATE nodes SET role = 'all' WHERE is_local;

-- A node the hub dials today keeps that direction; everyone else dials the hub.
UPDATE nodes SET dial_direction = 'gateway_dials' WHERE public_endpoint IS NOT NULL;
UPDATE nodes SET ssh_path = 'via_gateway' WHERE joined_at IS NOT NULL;

COMMENT ON COLUMN nodes.role IS
  'sandbox | model | gateway | all. A gateway runs no sandboxes and no models of its own.';
COMMENT ON COLUMN nodes.network_gateway_id IS
  'The network gateway this node belongs to. NULL means the control plane hub.';
COMMENT ON COLUMN nodes.dial_direction IS
  'Who opens the WireGuard connection: node_dials writes Endpoint on the node, gateway_dials on the gateway.';
COMMENT ON COLUMN nodes.lan_address IS
  'The node address on its gateway LAN when attach = lan; no tunnel exists on that node.';
COMMENT ON COLUMN nodes.ssh_key_ref IS
  'Vault locator for the node ed25519 key (ADR 0037). Never the key itself.';

-- Whether a purpose may run on a node. This overload is the role gate M01 uses; the
-- two-uuid form from 0062 keeps answering the different question "may this data center
-- use this node at all".
CREATE OR REPLACE FUNCTION nb_node_usable(p_node uuid, p_purpose text)
RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = public AS
$$
    SELECT EXISTS (
        SELECT 1 FROM nodes n
         WHERE n.id = p_node
           AND (
               n.role = 'all'
               OR (p_purpose = 'sandbox' AND n.role = 'sandbox')
               OR (p_purpose = 'model' AND n.role = 'model')
           )
    )
$$;

COMMENT ON FUNCTION nb_node_usable(uuid, text) IS
  'True when the node role allows the purpose (sandbox or model). A gateway allows neither.';
