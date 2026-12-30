-- Append-only extensions. Keep these separate from the v0.1/v0.2 migration
-- ledger so users can still open the same root with the previous binary.
CREATE TABLE IF NOT EXISTS desk_versions(
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    revision INTEGER NOT NULL CHECK(revision>0),
    changed TEXT NOT NULL,
    content TEXT NOT NULL CHECK(json_valid(content)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(workspace,revision)
) WITHOUT ROWID;

CREATE TABLE IF NOT EXISTS desk_runs(
    job_id TEXT PRIMARY KEY REFERENCES jobs(id),
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    request_key TEXT NOT NULL,
    source TEXT NOT NULL,
    metadata TEXT NOT NULL CHECK(json_valid(metadata)),
    hidden INTEGER NOT NULL DEFAULT 0 CHECK(hidden IN (0,1))
);
CREATE INDEX IF NOT EXISTS desk_request ON desk_runs(workspace,request_key,hidden);

-- A pending research job has an immutable request in desk_runs, but its
-- job.json only becomes visible once the complete tape has been verified.
CREATE TABLE IF NOT EXISTS desk_market_jobs(
    job_id TEXT PRIMARY KEY REFERENCES desk_runs(job_id),
    phase TEXT CHECK(phase IN ('waiting','checking','loading','writing')),
    reused INTEGER NOT NULL DEFAULT 0 CHECK(reused>=0),
    fetched INTEGER NOT NULL DEFAULT 0 CHECK(fetched>=0)
) WITHOUT ROWID;

-- A bounded, lease-scoped projection only. No preview is a report, an
-- input for sizing or a checkpoint. Old attempts cannot be redisplayed.
CREATE TABLE IF NOT EXISTS desk_replay_progress(
    job_id TEXT PRIMARY KEY REFERENCES desk_runs(job_id) ON DELETE CASCADE,
    attempt TEXT NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload) AND length(payload)<=32768)
) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS desk_clear_replay_progress
AFTER UPDATE OF status,attempt ON jobs
WHEN NEW.status<>'running' OR OLD.attempt IS NOT NEW.attempt
BEGIN
    DELETE FROM desk_replay_progress WHERE job_id=NEW.id;
END;

-- These are trading destinations, separate from the people who sign in.
-- Secrets never enter this database. The opaque reference resolves only in
-- the original data directory and operating-system identity.
CREATE TABLE IF NOT EXISTS desk_accounts(
    id TEXT PRIMARY KEY,
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    exchange TEXT NOT NULL CHECK(exchange IN ('gate','bitget','okx','binance')),
    environment TEXT NOT NULL CHECK(environment IN ('paper','demo','live')),
    label TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1,
    credential_ref TEXT,
    verified_id TEXT,
    snapshot TEXT CHECK(snapshot IS NULL OR json_valid(snapshot)),
    retired INTEGER NOT NULL DEFAULT 0 CHECK(retired IN (0,1)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    UNIQUE(workspace,id)
);
CREATE UNIQUE INDEX IF NOT EXISTS desk_active_label ON desk_accounts(workspace,exchange,environment,label COLLATE NOCASE) WHERE retired=0;
CREATE UNIQUE INDEX IF NOT EXISTS desk_exchange_identity ON desk_accounts(exchange,environment,verified_id) WHERE verified_id IS NOT NULL AND retired=0;

-- A direct launch is an account-bound frozen strategy, never a research job.
-- Paper-only warm-up data is retained separately for a restart of the ledger.
CREATE TABLE IF NOT EXISTS desk_direct(
    id TEXT PRIMARY KEY,
    workspace TEXT NOT NULL,
    account_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    metadata TEXT NOT NULL CHECK(json_valid(metadata)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    summary TEXT NOT NULL CHECK(json_valid(summary)),
    initial_job TEXT CHECK(initial_job IS NULL OR json_valid(initial_job)),
    UNIQUE(workspace,account_id,id),
    FOREIGN KEY(workspace,account_id) REFERENCES desk_accounts(workspace,id)
);
CREATE INDEX IF NOT EXISTS desk_direct_owner ON desk_direct(workspace,created);

CREATE TABLE IF NOT EXISTS desk_tasks(
    id TEXT PRIMARY KEY,
    job_id TEXT REFERENCES desk_runs(job_id),
    direct_id TEXT,
    source_id TEXT GENERATED ALWAYS AS (coalesce(job_id,direct_id)) VIRTUAL,
    direct INTEGER GENERATED ALWAYS AS (direct_id IS NOT NULL) VIRTUAL,
    workspace TEXT NOT NULL,
    account_id TEXT NOT NULL,
    symbol TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 1,
    state TEXT NOT NULL CHECK(state IN ('starting','running','stopped','finished','failed','reconcile')),
    follow INTEGER NOT NULL CHECK(follow IN (0,1)),
    touched INTEGER NOT NULL DEFAULT (unixepoch()),
    error TEXT,
    feed_state TEXT,
    remote INTEGER NOT NULL DEFAULT 0 CHECK(remote IN(0,1)),
    CHECK((job_id IS NULL) <> (direct_id IS NULL)),
    CHECK(direct_id IS NULL OR follow=1),
    FOREIGN KEY(workspace,account_id,direct_id) REFERENCES desk_direct(workspace,account_id,id),
    FOREIGN KEY(workspace,account_id) REFERENCES desk_accounts(workspace,id)
);
CREATE UNIQUE INDEX IF NOT EXISTS desk_paper_ledger ON desk_tasks(account_id,job_id) WHERE remote=0;
CREATE UNIQUE INDEX IF NOT EXISTS desk_direct_ledger ON desk_tasks(account_id,direct_id) WHERE remote=0;
CREATE INDEX IF NOT EXISTS desk_direct_task ON desk_tasks(direct_id,workspace);
-- Per-contract uniqueness is enforced below. Remote account compatibility
-- is installed after upgrading existing desk_tasks rows (isolated.sql).
-- Payment ownership outlives credential changes and strategy switches.
-- Each task's journal records the actual amounts, including a two-sided net.
CREATE TABLE IF NOT EXISTS desk_funding_owners(
    exchange TEXT NOT NULL,
    environment TEXT NOT NULL CHECK(environment IN ('demo','live')),
    verified_id TEXT NOT NULL,
    symbol TEXT NOT NULL,
    cutoff INTEGER NOT NULL CHECK(cutoff>0 AND cutoff%3600=0),
    task_id TEXT NOT NULL REFERENCES desk_tasks(id),
    PRIMARY KEY(exchange,environment,verified_id,symbol,cutoff)
) WITHOUT ROWID;
-- Archive a stopped or failed incarnation without losing its ledger or hiding a later restart.
CREATE TABLE IF NOT EXISTS desk_removed_tasks(
    task_id TEXT PRIMARY KEY REFERENCES desk_tasks(id) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    removed INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS desk_task_state ON desk_tasks(state,workspace);
CREATE INDEX IF NOT EXISTS desk_task_owner ON desk_tasks(workspace,touched DESC);
CREATE INDEX IF NOT EXISTS desk_task_report ON desk_tasks(job_id,workspace);
CREATE UNIQUE INDEX IF NOT EXISTS desk_one_contract ON desk_tasks(account_id,symbol)
    WHERE state IN ('starting','running','reconcile');

-- Pending reviews expire. Once consumed, they identify the exact authorized
-- generation. Older tasks never inherit a grant on migration or restart.
CREATE TABLE IF NOT EXISTS desk_live_reviews(
    review TEXT NOT NULL,
    workspace TEXT NOT NULL,
    account_id TEXT NOT NULL,
    revision INTEGER NOT NULL,
    source_id TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    task_id TEXT UNIQUE REFERENCES desk_tasks(id),
    generation INTEGER,
    CHECK((task_id IS NULL) = (generation IS NULL)),
    PRIMARY KEY(review,account_id),
    FOREIGN KEY(workspace,account_id) REFERENCES desk_accounts(workspace,id)
);
CREATE INDEX IF NOT EXISTS desk_review_expiry ON desk_live_reviews(created) WHERE task_id IS NULL;

-- Separate from trading permission. Never reused for recovery or a later generation.
CREATE TABLE IF NOT EXISTS desk_mode_switches(
    task_id TEXT PRIMARY KEY REFERENCES desk_tasks(id) ON DELETE CASCADE,
    from_mode TEXT NOT NULL CHECK(from_mode IN ('single','dual')),
    to_mode TEXT NOT NULL CHECK(to_mode IN ('single','dual')),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    consumed INTEGER,
    CHECK(from_mode <> to_mode)
);

-- The exact reviewed contract and both legs are claimed before the first POST.
CREATE TABLE IF NOT EXISTS desk_contract_switches(
    task_id TEXT PRIMARY KEY REFERENCES desk_tasks(id) ON DELETE CASCADE,
    proposal TEXT NOT NULL CHECK(json_valid(proposal)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    consumed INTEGER
);

-- Each venue order is written before dispatch. Uncertain outcomes are never
-- retried under a fresh client order id.
CREATE TABLE IF NOT EXISTS desk_dispatch(
    task_id TEXT NOT NULL REFERENCES desk_tasks(id),
    sequence INTEGER NOT NULL,
    client_id TEXT NOT NULL UNIQUE,
    state TEXT NOT NULL CHECK(state IN ('sending','accepted','filled','rejected','unknown')),
    request TEXT NOT NULL CHECK(json_valid(request)),
    response TEXT CHECK(response IS NULL OR json_valid(response)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    PRIMARY KEY(task_id,sequence)
);

-- A verified owner reconciliation is separate from the exchange's original
-- accepted reply. Do not infer a fill, rejection or cancellation.
CREATE TABLE IF NOT EXISTS desk_reviewed_receipts(
    task_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    client_id TEXT NOT NULL,
    created INTEGER NOT NULL,
    response TEXT NOT NULL CHECK(json_valid(response)),
    generation INTEGER NOT NULL,
    touched INTEGER NOT NULL,
    workspace TEXT NOT NULL,
    account_id TEXT NOT NULL,
    source_id TEXT NOT NULL,
    PRIMARY KEY(task_id,sequence),
    FOREIGN KEY(task_id,sequence) REFERENCES desk_dispatch(task_id,sequence)
) WITHOUT ROWID;

-- One runner owns this data root. A stale heartbeat never authorizes a
-- connected launch. The exclusive OS lease is authoritative for ownership.
CREATE TABLE IF NOT EXISTS desk_runner(
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    heartbeat INTEGER NOT NULL,
    live INTEGER NOT NULL CHECK(live IN (0,1))
);

-- The first immutable report is the identity and fixed start of a continuous
-- research run. Its live checkpoint and append journal never become trade inputs.
CREATE TABLE IF NOT EXISTS desk_follows(
    seed TEXT PRIMARY KEY REFERENCES desk_runs(job_id),
    workspace TEXT NOT NULL REFERENCES workspaces(id),
    enabled INTEGER NOT NULL DEFAULT 1 CHECK(enabled IN (0,1)),
    created INTEGER NOT NULL DEFAULT (unixepoch()),
    updated INTEGER NOT NULL DEFAULT (unixepoch()),
    cursor INTEGER NOT NULL,
    step INTEGER NOT NULL CHECK(step IN (10,60,300)),
    next_at INTEGER NOT NULL,
    lease TEXT,
    lease_until INTEGER,
    failures INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    added INTEGER NOT NULL DEFAULT 0,
    last_count INTEGER NOT NULL DEFAULT 0,
    state BLOB,
    state_hash TEXT,
    summary TEXT CHECK(summary IS NULL OR json_valid(summary))
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS desk_follow_due ON desk_follows(enabled,next_at);
CREATE INDEX IF NOT EXISTS desk_follow_owner ON desk_follows(workspace,created);

CREATE TABLE IF NOT EXISTS desk_follow_parts(
    seed TEXT NOT NULL REFERENCES desk_follows(seed),
    until INTEGER NOT NULL,
    signal_total INTEGER NOT NULL,
    new_signals INTEGER NOT NULL,
    data BLOB NOT NULL,
    PRIMARY KEY(seed,until)
) WITHOUT ROWID;

CREATE INDEX IF NOT EXISTS desk_follow_signals ON desk_follow_parts(seed,signal_total) WHERE new_signals>0;

-- A user-requested fixed report pins the latest state while the original
-- subscription continues. No new report, Parquet copy or job per close.
CREATE TABLE IF NOT EXISTS desk_follow_exports(
    job_id TEXT PRIMARY KEY REFERENCES desk_runs(job_id),
    seed TEXT NOT NULL REFERENCES desk_follows(seed),
    state BLOB NOT NULL,
    state_hash TEXT NOT NULL,
    tape_hash TEXT
) WITHOUT ROWID;

CREATE TRIGGER IF NOT EXISTS desk_follow_seed_stopped AFTER UPDATE OF status ON jobs
WHEN NEW.status IN ('cancelled','failed') BEGIN
    UPDATE desk_follows SET enabled=0,lease=NULL,lease_until=NULL,updated=unixepoch()
    WHERE seed=NEW.id;
END;
