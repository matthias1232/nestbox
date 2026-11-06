-- 0097_gateway_proxy_identity — a gateway sandbox presents a credential at the proxy
-- (ADR 0075).
--
-- OpenShell's supervisor dials the egress proxy from the box's own network
-- namespace, so Envoy sees the host's address rather than the sandbox's. A
-- per-sandbox credential in `Proxy-Authorization` is the identity the hop can
-- carry. This table is that credential's *registration*: the SHA-256 of the
-- token and the locator of the sealed value. The value itself lives only in
-- `stored_secrets` (rule 7, ADR 0005).
--
-- No row-level policy on purpose. The proxy asks "which sandbox owns this
-- digest" before any tenant is known, exactly as `sandbox_scope` does, and the
-- row holds no tenant content: a digest, a `db://` locator, and the ids. The
-- caller (`api::policies::internal_check`) is node-authenticated, and the
-- response is one sandbox id for the digest the caller already presented. The
-- tenant filter on writes stays in the store function, which is where a scope
-- exists.
--
-- `sandbox_id` is the primary key: one credential per sandbox. A recreate
-- replaces the row through the upsert, so the credential cannot outlive the
-- container it was minted for.

CREATE TABLE sandbox_proxy_credentials (
    sandbox_id     uuid PRIMARY KEY REFERENCES sandboxes(id) ON DELETE CASCADE,
    environment_id uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    -- Lowercase hex of SHA-256 over the decoded `nestbox:<token>` userinfo.
    digest         text NOT NULL,
    -- `db://<name>` of the sealed value in `stored_secrets`. Never the value.
    locator        text NOT NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    rotated_at     timestamptz,
    CONSTRAINT sandbox_proxy_credentials_digest_shape CHECK (digest ~ '^[0-9a-f]{64}$'),
    CONSTRAINT sandbox_proxy_credentials_locator_shape CHECK (locator ~ '^db://[a-z0-9._-]+$')
);

CREATE UNIQUE INDEX sandbox_proxy_credentials_digest_idx
    ON sandbox_proxy_credentials (digest);
CREATE INDEX sandbox_proxy_credentials_environment_idx
    ON sandbox_proxy_credentials (environment_id);

COMMENT ON TABLE sandbox_proxy_credentials IS
  'The digest and vault locator of one gateway sandbox`s Proxy-Authorization credential. The value is never stored here (ADR 0075).';
COMMENT ON COLUMN sandbox_proxy_credentials.locator IS
  'Where the sealed value is (`db://<name>` in stored_secrets); the digest is what the proxy matches.';
