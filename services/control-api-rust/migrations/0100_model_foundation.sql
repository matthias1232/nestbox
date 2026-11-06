-- 0100_model_foundation — the model directory, scanned provider models, virtual models that
-- may mix sources, and the environment-wide access switch (ADR 0076).
--
-- The console needs one list of models with an origin: external (a provider profile reported
-- it), local (an install on a node), virtual (a cluster) or catalogue-only. `models` cannot
-- carry that: its key is globally unique (ADR 0019), so a model that a provider reports under
-- an id the catalogue does not know has nowhere to live. `provider_models` is that place: one
-- row per profile and model id, owned by the profile and refreshed by a scan.
--
-- 1. `provider_models` and the scan stamps on provider_profiles.
-- 2. `model_cluster_members` gains an id and an origin: an install, or a provider pair. A
--    virtual model may mix both, and different models (ME3), so `model_clusters.model_key`
--    stops being mandatory.
-- 3. `model_grants` gains the two decisions a release carries (auto_assign, can_configure) and
--    the stamp that says the upstream stopped offering the model.
-- 4. `environments.model_access` is the switch between today's open behaviour and grants as a
--    real boundary (ME1).
-- 5. A cluster's provider profile can no longer take its grants with it.

-- 1. Scanned provider models --------------------------------------------------------------
CREATE TABLE provider_models (
    id                  uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    environment_id      uuid NOT NULL REFERENCES environments(id) ON DELETE CASCADE,
    provider_profile_id uuid NOT NULL REFERENCES provider_profiles(id) ON DELETE CASCADE,
    model_id            text NOT NULL,
    first_seen_at       timestamptz NOT NULL DEFAULT now(),
    last_seen_at        timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT provider_models_model_id_shape CHECK (
        char_length(model_id) BETWEEN 1 AND 200
        AND model_id = btrim(model_id)
    ),
    CONSTRAINT provider_models_unique UNIQUE (provider_profile_id, model_id)
);

CREATE INDEX provider_models_environment_idx ON provider_models (environment_id);
CREATE INDEX provider_models_profile_idx ON provider_models (provider_profile_id);

ALTER TABLE provider_models ENABLE ROW LEVEL SECURITY;
DROP POLICY IF EXISTS tenant_isolation ON provider_models;
CREATE POLICY tenant_isolation ON provider_models
    USING (environment_id = current_setting('app.environment_id', true)::uuid)
    WITH CHECK (environment_id = current_setting('app.environment_id', true)::uuid);

COMMENT ON TABLE provider_models IS
    'The models a provider profile reported at its last scan. A scan removes only these rows, never catalogue entries (ADR 0019, ADR 0076).';
COMMENT ON COLUMN provider_models.last_seen_at IS
    'Last scan that reported this id. A row older than the profile''s models_scanned_at was not in the latest answer.';

-- The scan stamps live on the profile: one answer covers all of its models, and a failed scan
-- must be readable without inventing a row.
ALTER TABLE provider_profiles
    ADD COLUMN IF NOT EXISTS models_scanned_at timestamptz,
    ADD COLUMN IF NOT EXISTS models_scan_error text;

COMMENT ON COLUMN provider_profiles.models_scanned_at IS
    'When this profile was last scanned successfully; NULL means never scanned.';
COMMENT ON COLUMN provider_profiles.models_scan_error IS
    'Why the last scan failed, cleared by the next success. The models of the last success stay listed.';

-- 2. Cluster members with an origin -------------------------------------------------------
--
-- Old members are installs and keep their identity; the new id is the member's, so one cluster
-- can hold the same install once and an external model beside it.
ALTER TABLE model_cluster_members ADD COLUMN IF NOT EXISTS id uuid;
UPDATE model_cluster_members SET id = gen_random_uuid() WHERE id IS NULL;
ALTER TABLE model_cluster_members ALTER COLUMN id SET NOT NULL;
ALTER TABLE model_cluster_members ALTER COLUMN id SET DEFAULT gen_random_uuid();
ALTER TABLE model_cluster_members DROP CONSTRAINT IF EXISTS model_cluster_members_pkey;
ALTER TABLE model_cluster_members ADD CONSTRAINT model_cluster_members_pkey PRIMARY KEY (id);

-- The old primary key was (cluster_id, install_id), which two services relied on for their
-- upsert. It becomes an index so an install still appears at most once per cluster.
ALTER TABLE model_cluster_members ALTER COLUMN install_id DROP NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS model_cluster_members_install_unique
    ON model_cluster_members (cluster_id, install_id);

ALTER TABLE model_cluster_members
    ADD COLUMN IF NOT EXISTS provider_profile_id uuid
        REFERENCES provider_profiles(id) ON DELETE CASCADE,
    ADD COLUMN IF NOT EXISTS upstream_model text,
    ADD COLUMN IF NOT EXISTS position integer;

-- A member is exactly one of the two: an install (which carries its node and its own profile)
-- or an explicit provider pair (profile + the model id at that provider).
ALTER TABLE model_cluster_members DROP CONSTRAINT IF EXISTS model_cluster_members_source_valid;
ALTER TABLE model_cluster_members ADD CONSTRAINT model_cluster_members_source_valid CHECK (
    (install_id IS NOT NULL AND provider_profile_id IS NULL AND upstream_model IS NULL)
 OR (install_id IS NULL AND provider_profile_id IS NOT NULL AND upstream_model IS NOT NULL)
);

-- Ordering used to be `added_at, node name`. Materialise it so a reorder is a change of
-- `position`, not a change of a timestamp that also records when the member arrived.
WITH ordered AS (
    SELECT m.id,
           row_number() OVER (
               PARTITION BY m.cluster_id
               ORDER BY m.added_at,
                        coalesce(n.name, p.name, ''),
                        m.install_id
           )::integer AS position
      FROM model_cluster_members m
      LEFT JOIN model_installs i ON i.id = m.install_id
      LEFT JOIN nodes n ON n.id = i.node_id
      LEFT JOIN provider_profiles p ON p.id = m.provider_profile_id
)
UPDATE model_cluster_members m
   SET position = o.position
  FROM ordered o
 WHERE o.id = m.id;

ALTER TABLE model_cluster_members ALTER COLUMN position SET NOT NULL;
ALTER TABLE model_cluster_members DROP CONSTRAINT IF EXISTS model_cluster_members_position_valid;
ALTER TABLE model_cluster_members ADD CONSTRAINT model_cluster_members_position_valid
    CHECK (position >= 0);
CREATE INDEX IF NOT EXISTS model_cluster_members_position_idx
    ON model_cluster_members (cluster_id, position);

-- A virtual model may route to an external provider or mix models, so the catalogue key is
-- optional (ME3). A cluster that names a key still cascades with that catalogue row.
ALTER TABLE model_clusters ALTER COLUMN model_key DROP NOT NULL;

COMMENT ON COLUMN model_cluster_members.install_id IS
    'The local install this member routes to; NULL when the member is a provider pair.';
COMMENT ON COLUMN model_cluster_members.position IS
    'The member order a failover follows. Round robin and least loaded ignore it.';

-- 3. Releases carry two decisions ---------------------------------------------------------
--
-- `auto_assign` says whether a release also places the model in every sandbox of its scope.
-- Old rows keep `true`, which is what they did. New releases from the console send `false`:
-- "may use" first, "put it in this sandbox" second (MP1).
ALTER TABLE model_grants
    ADD COLUMN IF NOT EXISTS auto_assign boolean NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS can_configure boolean NOT NULL DEFAULT true,
    ADD COLUMN IF NOT EXISTS upstream_gone_at timestamptz;

COMMENT ON COLUMN model_grants.auto_assign IS
    'Place the model in the sandboxes of the scope as well as releasing it. False for a shelf entry.';
COMMENT ON COLUMN model_grants.can_configure IS
    'The holder may point the release at another provider profile (a user or sandbox key).';
COMMENT ON COLUMN model_grants.upstream_gone_at IS
    'When a scan found the upstream model missing; NULL while it is still offered.';

-- 4. One access switch per data center ----------------------------------------------------
--
-- `open` is today's behaviour: a sandbox without a grant gets the gateway key and therefore
-- every model. `released` makes the grants a boundary. The default keeps running agents
-- working; the console previews what a switch costs before it happens (ME1).
ALTER TABLE environments
    ADD COLUMN IF NOT EXISTS model_access text NOT NULL DEFAULT 'open',
    ADD CONSTRAINT environments_model_access_valid CHECK (model_access IN ('open', 'released'));

COMMENT ON COLUMN environments.model_access IS
  'open: a sandbox without a grant still gets every gateway model. released: only granted models.';

-- 5. A granted cluster is not deleted silently --------------------------------------------
--
-- 0078 deleted a grant whenever its provider profile was deleted, and a cluster deletes its
-- profile. Deleting a cluster therefore took its releases with it without saying so. The
-- database now refuses; the service names the grants instead (MF, ADR 0076). Other profiles
-- keep their old behaviour in the service, which deletes their grants explicitly.
ALTER TABLE model_grants DROP CONSTRAINT IF EXISTS model_grants_provider_profile_id_fkey;
ALTER TABLE model_grants ADD CONSTRAINT model_grants_provider_profile_id_fkey
    FOREIGN KEY (provider_profile_id) REFERENCES provider_profiles(id) ON DELETE RESTRICT;
