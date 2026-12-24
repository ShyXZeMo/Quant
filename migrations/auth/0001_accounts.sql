-- Credentials live outside the research database and its ordinary snapshots.
CREATE TABLE accounts (
    workspace TEXT PRIMARY KEY,
    username TEXT NOT NULL,
    canonical TEXT NOT NULL UNIQUE,
    verifier TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
) WITHOUT ROWID;

CREATE TABLE shares (
    owner TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    viewer TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    PRIMARY KEY (owner, viewer),
    CHECK (owner <> viewer)
) WITHOUT ROWID;
CREATE INDEX shared_with ON shares(viewer);

CREATE TABLE sessions (
    digest TEXT PRIMARY KEY,
    home TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    active TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    expires INTEGER NOT NULL
) WITHOUT ROWID;
CREATE INDEX session_expiry ON sessions(expires);
CREATE INDEX user_sessions ON sessions(home);
