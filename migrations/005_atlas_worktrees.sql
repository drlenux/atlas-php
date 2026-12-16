-- Graphs of linked worktrees: each one lives in its own schema (see src/worktree_store.rs).
CREATE TABLE IF NOT EXISTS atlas_worktrees (
  id text PRIMARY KEY,
  schema_name text NOT NULL UNIQUE
);
