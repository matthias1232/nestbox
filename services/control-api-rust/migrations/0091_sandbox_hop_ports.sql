-- 0091_sandbox_hop_ports — a gateway sandbox's identity is the proxy port it dialled (ADR 0072).
--
-- The supervisor dials the egress proxy from the box's own loopback, so Envoy cannot report a
-- sandbox address; `resolve_source` found nothing, `policy_service::check` refused before any rule
-- or window, and a gateway sandbox produced no alert and could not be allowed by a window or an
-- allow-everything mode (the original complaint).
--
-- The fix is a pool of loopback-published proxy ports, one per gateway sandbox. Each sandbox's own
-- OpenShell policy allows only its port, so the supervisor enforces the identity and the port
-- cannot be forged by the sandbox. This table is the assignment: `(node_id, port)` is unique, and
-- `sandbox_id` is unique so one sandbox never holds two ports. The pool itself is 18100-18163,
-- published on the host loopback only (deploy/docker-compose.yml).
--
-- The table is tenant-scoped like every other table with an `environment_id`; the allocator and the
-- lookup below may cross tenants because the pool is per node and a proxy check has no tenant of
-- its own. They reveal one port, or one sandbox id, and no row.

CREATE TABLE sandbox_hop_ports (
    node_id uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    port integer NOT NULL,
    sandbox_id uuid NOT NULL UNIQUE REFERENCES sandboxes (id) ON DELETE CASCADE,
    environment_id uuid NOT NULL REFERENCES environments (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (node_id, port)
);

COMMENT ON TABLE sandbox_hop_ports IS
    'One published egress-proxy port per gateway sandbox; the port is the identity the proxy reports.';

ALTER TABLE sandbox_hop_ports ENABLE ROW LEVEL SECURITY;

DROP POLICY IF EXISTS tenant_isolation ON sandbox_hop_ports;

CREATE POLICY tenant_isolation ON sandbox_hop_ports
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON POLICY tenant_isolation ON sandbox_hop_ports IS
    'A hop port belongs to the environment of its sandbox; only the two functions below cross tenants.';

-- Allocate the lowest free pool port on a node. Returns NULL when the pool is exhausted, so the
-- service can answer 409 instead of a database error. The advisory lock serialises two creates on
-- the same node; the unique constraint is the second line of defence.
CREATE OR REPLACE FUNCTION nb_allocate_sandbox_hop_port(
    p_sandbox uuid,
    p_node uuid,
    p_environment uuid
) RETURNS integer
LANGUAGE plpgsql
SECURITY DEFINER
SET search_path = public
AS $$
DECLARE
    v_first constant integer := 18100;
    v_last constant integer := 18163;
    v_port integer;
BEGIN
    PERFORM pg_advisory_xact_lock(hashtextextended('sandbox_hop_ports:' || p_node::text, 0));

    SELECT candidate
      INTO v_port
      FROM generate_series(v_first, v_last) AS candidate
     WHERE NOT EXISTS (
         SELECT 1
           FROM sandbox_hop_ports h
          WHERE h.node_id = p_node
            AND h.port = candidate
     )
     ORDER BY candidate
     LIMIT 1;

    IF v_port IS NULL THEN
        RETURN NULL;
    END IF;

    INSERT INTO sandbox_hop_ports (node_id, port, sandbox_id, environment_id)
    VALUES (p_node, v_port, p_sandbox, p_environment);

    RETURN v_port;
END;
$$;

REVOKE ALL ON FUNCTION nb_allocate_sandbox_hop_port(uuid, uuid, uuid) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION nb_allocate_sandbox_hop_port(uuid, uuid, uuid) TO nestbox_app;

-- Which sandbox holds a pool port on a node. The proxy check is authenticated as a node, before a
-- tenant is known, and the answer must not depend on row-level security; it returns an id and
-- nothing else.
CREATE OR REPLACE FUNCTION nb_sandbox_for_hop_port(p_node uuid, p_port integer)
RETURNS uuid
LANGUAGE sql
STABLE
SECURITY DEFINER
SET search_path = public
AS $$
    SELECT sandbox_id
      FROM sandbox_hop_ports
     WHERE node_id = p_node
       AND port = p_port
$$;

REVOKE ALL ON FUNCTION nb_sandbox_for_hop_port(uuid, integer) FROM PUBLIC;
GRANT EXECUTE ON FUNCTION nb_sandbox_for_hop_port(uuid, integer) TO nestbox_app;

-- Refuse to leave a node's live sandboxes without an identity. 64 is the published ceiling
-- (ADR 0072); a node above it needs a larger pool in all four places before this migration runs.
DO $$
BEGIN
    IF EXISTS (
        SELECT 1
          FROM (
              SELECT row_number() OVER (PARTITION BY node_id ORDER BY created_at, id) AS rn
                FROM sandboxes
               WHERE gateway_id IS NOT NULL
                 AND status <> 'deleted'
          ) AS ranked
         WHERE ranked.rn > 64
    ) THEN
        RAISE EXCEPTION
            'More than 64 gateway sandboxes on one node; grow the hop pool (ADR 0072) first.';
    END IF;
END;
$$;

-- Backfill every gateway sandbox that existed before the pool. A sandbox created after this
-- migration gets its port in the create transaction. Ports are handed out per node in creation
-- order.
INSERT INTO sandbox_hop_ports (node_id, port, sandbox_id, environment_id)
SELECT s.node_id,
       (18100 + (s.rn - 1))::integer,
       s.id,
       s.environment_id
  FROM (
      SELECT s.id,
             s.node_id,
             s.environment_id,
             row_number() OVER (PARTITION BY s.node_id ORDER BY s.created_at, s.id) AS rn
        FROM sandboxes s
       WHERE s.gateway_id IS NOT NULL
         AND s.status <> 'deleted'
  ) AS s
 WHERE s.rn <= 64;
