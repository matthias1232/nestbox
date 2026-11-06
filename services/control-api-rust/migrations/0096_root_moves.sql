-- 0096_root_moves — moving a persistent root between stores is one job (ADR 0073).
--
-- The row id is the job id, like `sandbox_moves`: the dock's Tasks entry and this record
-- name the same operation. A move is same-node (copy, verify, switch) or cross-node
-- (restic snapshot, restore, switch); the row records which stores and how far it got.
--
-- The state names are the job states the console already renders; `step` carries the
-- machine word of the phase (`copy`, `verify`, `switch`, `restart`).

CREATE TABLE root_moves (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    root_id        uuid NOT NULL REFERENCES persistent_roots(id) ON DELETE CASCADE,
    from_store     uuid NOT NULL REFERENCES data_stores(id) ON DELETE RESTRICT,
    to_store       uuid NOT NULL REFERENCES data_stores(id) ON DELETE RESTRICT,
    state          text NOT NULL DEFAULT 'pending',
    step           text NOT NULL DEFAULT 'pending',
    bytes_total    bigint NOT NULL DEFAULT 0,
    bytes_done     bigint NOT NULL DEFAULT 0,
    started_by     uuid REFERENCES users(id) ON DELETE SET NULL,
    error          text,
    created_at     timestamptz NOT NULL DEFAULT now(),
    started_at     timestamptz,
    finished_at    timestamptz,
    CONSTRAINT root_moves_different_stores CHECK (from_store <> to_store),
    CONSTRAINT root_moves_state_valid
        CHECK (state IN ('pending', 'running', 'succeeded', 'failed', 'cancelled')),
    CONSTRAINT root_moves_bytes_sane
        CHECK (bytes_total >= 0 AND bytes_done >= 0)
);

CREATE INDEX root_moves_environment_idx ON root_moves (environment_id);
CREATE INDEX root_moves_root_idx ON root_moves (root_id);
CREATE INDEX root_moves_state_idx ON root_moves (state);

ALTER TABLE root_moves ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON root_moves
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE root_moves IS
  'One move of a persistent root between two data stores. The id is the job id.';
