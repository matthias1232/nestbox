-- 0091_user_preferences — what a person chose to see, kept with the account.
--
-- The alert pop-up switch lived in the browser's localStorage, so the choice
-- vanished on another device and the server could not honour it while it built
-- a notification. This table is the server's copy; the browser keeps a cache
-- and reads it after sign-in. One row per person; the JSON object grows with
-- each preference and never holds a secret (A15).
CREATE TABLE user_preferences (
    user_id     uuid PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    preferences jsonb NOT NULL DEFAULT '{}'::jsonb,
    updated_at  timestamptz NOT NULL DEFAULT now()
);

COMMENT ON TABLE user_preferences IS
  'Per-person UI preferences the server has to know about, e.g. whether alert '
  'pop-ups are shown. Not tenant data: it follows the account across data centers.';
