-- Disposable public market cache, deliberately outside of the application backup.
CREATE TABLE IF NOT EXISTS feed_observations (
    provider TEXT NOT NULL,
    symbol TEXT NOT NULL,
    step INTEGER NOT NULL,
    ts INTEGER NOT NULL,
    observed_ms INTEGER NOT NULL,
    received_ms INTEGER NOT NULL,
    payload TEXT NOT NULL,
    PRIMARY KEY (provider, symbol, step, ts)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS feed_retention ON feed_observations(ts);
CREATE TABLE IF NOT EXISTS feed_health (
    provider TEXT PRIMARY KEY,
    checked INTEGER NOT NULL,
    ok INTEGER NOT NULL,
    message TEXT NOT NULL
);
