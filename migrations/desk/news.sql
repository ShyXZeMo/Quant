-- Shared public observations. Repeated downloads preserve first visibility.
CREATE TABLE IF NOT EXISTS headlines(
    id TEXT PRIMARY KEY, source TEXT NOT NULL, published INTEGER NOT NULL,
    seen INTEGER NOT NULL, title TEXT NOT NULL, url TEXT NOT NULL
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS headlines_time ON headlines(published DESC,seen);
CREATE TABLE IF NOT EXISTS feed_status(
    source TEXT PRIMARY KEY, attempted INTEGER NOT NULL, success INTEGER
) WITHOUT ROWID;
