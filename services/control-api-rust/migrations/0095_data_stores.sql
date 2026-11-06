-- 0095_data_stores — a node has one or more places its persistent data lives (ADR 0073).
--
-- Today every node has one base directory, `NESTBOX_PERSISTENT_BASE`, hard-checked in the
-- runner. This migration makes that base an explicit row called `default` on every node and
-- points every existing persistent root at it. The `host_path` of a root stays as it is, so
-- an upgrade moves no data and changes no path.
--
-- At most one default per node: a partial unique index rather than a trigger, because the
-- database can state the rule directly.

CREATE TABLE data_stores (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    node_id        uuid NOT NULL REFERENCES nodes(id) ON DELETE CASCADE,
    name           text NOT NULL,
    -- `local` today. A closed set, so a new kind is a migration rather than a typo.
    kind           text NOT NULL DEFAULT 'local',
    path           text NOT NULL,
    is_default     boolean NOT NULL DEFAULT false,
    capacity_bytes bigint,
    free_bytes     bigint,
    measured_at    timestamptz,
    state          text NOT NULL DEFAULT 'ready',
    created_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT data_stores_node_name_unique UNIQUE (node_id, name),
    CONSTRAINT data_stores_node_path_unique UNIQUE (node_id, path),
    CONSTRAINT data_stores_name_format
        CHECK (name ~ '^[a-z0-9]([a-z0-9-]{0,62}[a-z0-9])?$'),
    CONSTRAINT data_stores_kind_valid CHECK (kind IN ('local')),
    CONSTRAINT data_stores_path_absolute CHECK (path ~ '^/' AND path <> '/'),
    CONSTRAINT data_stores_state_valid CHECK (state IN ('ready', 'unreachable', 'draining')),
    CONSTRAINT data_stores_capacity_sane
        CHECK ((capacity_bytes IS NULL OR capacity_bytes >= 0)
           AND (free_bytes IS NULL OR free_bytes >= 0)
           AND (capacity_bytes IS NULL OR free_bytes IS NULL OR free_bytes <= capacity_bytes))
);

CREATE UNIQUE INDEX data_stores_one_default
    ON data_stores (node_id) WHERE is_default;
CREATE INDEX data_stores_environment_idx ON data_stores (environment_id);
CREATE INDEX data_stores_node_idx ON data_stores (node_id);

ALTER TABLE data_stores ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON data_stores
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE data_stores IS
  'A directory on one node that persistent roots live in. The runner is never recreated to add one.';
COMMENT ON COLUMN data_stores.path IS
  'Absolute host path. The runner refuses /, /etc, /proc, /sys, /var/run and /var/lib/docker.';

-- The default store per node: exactly today's base. Nodes without an environment cannot
-- receive one (the column is required), which is the same rule the rest of the tree follows.
INSERT INTO data_stores (environment_id, node_id, name, kind, path, is_default, state)
SELECT n.environment_id, n.id, 'default', 'local', '/var/lib/nestbox/persistent', true, 'ready'
  FROM nodes n
 WHERE n.environment_id IS NOT NULL
   AND NOT EXISTS (
       SELECT 1 FROM data_stores s WHERE s.node_id = n.id AND s.is_default
   )
ON CONFLICT (node_id, name) DO NOTHING;

-- Every existing root lives on its node's default store. `host_path` is untouched.
ALTER TABLE persistent_roots
    ADD COLUMN IF NOT EXISTS data_store_id uuid REFERENCES data_stores(id) ON DELETE RESTRICT;

CREATE INDEX IF NOT EXISTS persistent_roots_store_idx ON persistent_roots (data_store_id);

UPDATE persistent_roots r
   SET data_store_id = s.id
  FROM data_stores s
 WHERE s.node_id = r.node_id
   AND s.is_default
   AND r.data_store_id IS NULL;

COMMENT ON COLUMN persistent_roots.data_store_id IS
  'The data store the root lives in. host_path is the resolved path inside it; both switch together.';
