CREATE TABLE workspaces (
    id TEXT PRIMARY KEY,
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    last_turn INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE versions (
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    kind TEXT NOT NULL CHECK (kind IN ('strategy','indicators','model')),
    asset TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    name TEXT NOT NULL,
    content TEXT NOT NULL CHECK(json_valid(content)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (workspace,kind,asset,revision)
) WITHOUT ROWID;

CREATE TABLE drafts (
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    kind TEXT NOT NULL CHECK (kind IN ('strategy','indicators','model')),
    asset TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    name TEXT NOT NULL,
    content TEXT NOT NULL CHECK(json_valid(content)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY (workspace,kind,asset)
) WITHOUT ROWID;

CREATE TABLE jobs (
    id TEXT PRIMARY KEY,
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    name TEXT NOT NULL,
    snapshot_sha256 TEXT NOT NULL,
    source_revision INTEGER,
    resume_from TEXT REFERENCES jobs(id),
    status TEXT NOT NULL CHECK(status IN ('queued','running','completed','failed','cancelled')),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    started INTEGER,
    finished INTEGER,
    attempt TEXT,
    lease_until INTEGER,
    done INTEGER NOT NULL DEFAULT 0,
    total INTEGER NOT NULL,
    error TEXT,
    summary TEXT
);
CREATE INDEX job_history ON jobs(workspace,created DESC);
CREATE INDEX dispatch ON jobs(status,lease_until,workspace,created);

CREATE TABLE execution_accounts (
    exchange TEXT NOT NULL,
    environment TEXT NOT NULL CHECK(environment IN ('paper','recorded')),
    account TEXT NOT NULL,
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    symbol TEXT NOT NULL,
    PRIMARY KEY(exchange,environment,account)
) WITHOUT ROWID;
