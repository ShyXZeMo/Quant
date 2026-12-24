-- Installation credentials are local to this deployment. Do not copy them to
-- account exports. No OAuth token, code or verifier is stored in clear text.
CREATE TABLE IF NOT EXISTS mcp_clients (
    id TEXT PRIMARY KEY NOT NULL,
    origin TEXT NOT NULL,
    redirect TEXT NOT NULL,
    confirmed INTEGER NOT NULL DEFAULT 0 CHECK(confirmed IN (0,1)),
    created INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS mcp_pending_clients ON mcp_clients(created) WHERE confirmed=0;
CREATE TABLE IF NOT EXISTS mcp_grants (
    id TEXT PRIMARY KEY NOT NULL,
    client TEXT NOT NULL REFERENCES mcp_clients(id) ON DELETE CASCADE,
    home TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    workspace TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('read','research')),
    code TEXT UNIQUE,
    challenge TEXT,
    access_key TEXT UNIQUE,
    refresh_key TEXT UNIQUE,
    expires INTEGER NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    used INTEGER,
    revision INTEGER NOT NULL DEFAULT 1,
    CHECK (scope='read' OR home=workspace),
    CHECK ((code IS NOT NULL AND challenge IS NOT NULL AND access_key IS NULL AND refresh_key IS NULL)
        OR (code IS NULL AND challenge IS NULL AND access_key IS NOT NULL AND refresh_key IS NOT NULL))
);
CREATE INDEX IF NOT EXISTS mcp_user ON mcp_grants(home);
CREATE INDEX IF NOT EXISTS mcp_shared ON mcp_grants(workspace);
CREATE INDEX IF NOT EXISTS mcp_registered ON mcp_grants(client);
CREATE TABLE IF NOT EXISTS mcp_rotated (
    digest TEXT PRIMARY KEY NOT NULL,
    grant_id TEXT NOT NULL REFERENCES mcp_grants(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS mcp_rotated_grant ON mcp_rotated(grant_id);
-- A restored share or a later password change must not revive old access.
CREATE TRIGGER IF NOT EXISTS mcp_password AFTER UPDATE OF verifier ON accounts
BEGIN
    DELETE FROM mcp_grants WHERE home=NEW.workspace OR workspace=NEW.workspace;
END;
CREATE TRIGGER IF NOT EXISTS mcp_unshare AFTER DELETE ON shares
BEGIN
    DELETE FROM mcp_grants WHERE home=OLD.viewer AND workspace=OLD.owner;
END;

-- An outstanding code inherits the issuing session's lifetime. A completed
-- OAuth connection is independent of the session and can be revoked separately.
CREATE TABLE IF NOT EXISTS mcp_bindings (
    home TEXT PRIMARY KEY REFERENCES accounts(workspace) ON DELETE CASCADE,
    id TEXT UNIQUE NOT NULL,
    fingerprint TEXT UNIQUE NOT NULL,
    session_hash TEXT NOT NULL REFERENCES sessions(digest) ON DELETE CASCADE,
    origin TEXT NOT NULL,
    workspace TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    scope TEXT NOT NULL CHECK(scope IN ('read','research')),
    expires INTEGER NOT NULL,
    CHECK(home=workspace OR scope='read')
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS binding_expiry ON mcp_bindings(expires);
CREATE TRIGGER IF NOT EXISTS mcp_binding_password AFTER UPDATE OF verifier ON accounts
BEGIN
    DELETE FROM mcp_bindings WHERE home=NEW.workspace OR workspace=NEW.workspace;
END;
CREATE TRIGGER IF NOT EXISTS mcp_binding_unshare AFTER DELETE ON shares
BEGIN
    DELETE FROM mcp_bindings WHERE home=OLD.viewer AND workspace=OLD.owner;
END;

-- A desktop installation can disconnect only its own link, even when the
-- host's OAuth logout implementation merely forgets its local credential.
CREATE TABLE IF NOT EXISTS mcp_disconnect (
    grant_id TEXT PRIMARY KEY REFERENCES mcp_grants(id) ON DELETE CASCADE,
    fingerprint TEXT NOT NULL UNIQUE
) WITHOUT ROWID;

-- Live consent is an additional capability on a personal research grant.
-- Preserve the existing constraints. No implicit upgrades or shared keys.
CREATE TABLE IF NOT EXISTS mcp_live_tickets (
    binding_id TEXT PRIMARY KEY REFERENCES mcp_bindings(id) ON DELETE CASCADE
) WITHOUT ROWID;
CREATE TABLE IF NOT EXISTS mcp_live_keys (
    grant_id TEXT PRIMARY KEY REFERENCES mcp_grants(id) ON DELETE CASCADE,
    public_key BLOB NOT NULL CHECK(length(public_key)=32)
) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS mcp_drop_live AFTER UPDATE OF workspace,scope,revision ON mcp_grants
BEGIN
    DELETE FROM mcp_live_keys WHERE grant_id=OLD.id;
END;
CREATE VIEW IF NOT EXISTS mcp_authorized AS
    SELECT g.rowid AS grant_order,g.id,g.home,g.workspace,g.revision,g.access_key,g.expires,g.client,g.created,g.used,g.code,
        CASE WHEN k.public_key IS NOT NULL THEN 'confirm' ELSE g.scope END AS scope,
        k.public_key
    FROM mcp_grants g LEFT JOIN mcp_live_keys k
      ON k.grant_id=g.id AND g.home=g.workspace AND g.scope='research';
