-- 0094_client_peers — one WireGuard profile per person and gateway (ADR 0072).
--
-- The private key exists once in the download answer and is never stored (the pattern of
-- ADR 0024). A peer expires after 30 days by default and is revoked by setting revoked_at;
-- the gateway's FORWARD rules are opened only for the nodes the user may administer.
--
-- The address is inside the gateway's /24, so two gateways can reuse `.1` and a peer never
-- takes the gateway's own address.

CREATE TABLE client_peers (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id     uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    network_gateway_id uuid NOT NULL REFERENCES network_gateways(id) ON DELETE CASCADE,
    user_id            uuid NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name               text NOT NULL,
    wg_public_key      text NOT NULL,
    overlay_ip         text NOT NULL,
    expires_at         timestamptz NOT NULL DEFAULT (now() + interval '30 days'),
    revoked_at         timestamptz,
    CONSTRAINT client_peers_gateway_key_unique UNIQUE (network_gateway_id, wg_public_key),
    CONSTRAINT client_peers_gateway_ip_unique UNIQUE (network_gateway_id, overlay_ip),
    CONSTRAINT client_peers_gateway_user_name_unique UNIQUE (network_gateway_id, user_id, name),
    CONSTRAINT client_peers_name_length CHECK (length(name) BETWEEN 1 AND 120),
    CONSTRAINT client_peers_ip_format
        CHECK (overlay_ip ~ '^[0-9]{1,3}(\.[0-9]{1,3}){3}$')
);

CREATE INDEX client_peers_environment_idx ON client_peers (environment_id);
CREATE INDEX client_peers_gateway_idx ON client_peers (network_gateway_id);
CREATE INDEX client_peers_user_idx ON client_peers (user_id);

ALTER TABLE client_peers ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON client_peers
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE client_peers IS
  'A person''s WireGuard client profile for one network gateway. The private key is never stored.';
