-- Registration permissions are independent of ownership, sharing, execution
-- and installation rights. A role never implies access to another workspace.
CREATE TABLE IF NOT EXISTS administrators (
    workspace TEXT PRIMARY KEY REFERENCES accounts(workspace) ON DELETE CASCADE
) WITHOUT ROWID;
-- On upgrade use the same unambiguous first owner as the desktop installer.
INSERT OR IGNORE INTO administrators(workspace)
SELECT min(workspace) FROM accounts
WHERE created=(SELECT min(created) FROM accounts)
AND NOT EXISTS(SELECT 1 FROM administrators)
HAVING count(*)=1;

CREATE TABLE IF NOT EXISTS registration_policy (
    id INTEGER PRIMARY KEY CHECK(id=1),
    required INTEGER NOT NULL CHECK(required IN (0,1))
);
INSERT OR IGNORE INTO registration_policy(id,required) VALUES(1,0);

CREATE TABLE IF NOT EXISTS invitations (
    id TEXT PRIMARY KEY,
    digest TEXT NOT NULL UNIQUE,
    suffix TEXT NOT NULL,
    issuer TEXT NOT NULL REFERENCES administrators(workspace) ON DELETE CASCADE,
    role TEXT NOT NULL CHECK(role IN ('member','admin')),
    quota INTEGER NOT NULL CHECK(quota BETWEEN 1 AND 100),
    redeemed INTEGER NOT NULL DEFAULT 0 CHECK(redeemed BETWEEN 0 AND quota),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    expires INTEGER NOT NULL,
    revoked INTEGER,
    CHECK(role='member' OR quota=1)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS invitations_by_creation ON invitations(created);
