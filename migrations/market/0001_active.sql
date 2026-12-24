CREATE TABLE streams (
    id TEXT PRIMARY KEY,
    instrument TEXT NOT NULL CHECK(json_valid(instrument)),
    interval_secs INTEGER NOT NULL,
    last_ts INTEGER NOT NULL,
    version TEXT NOT NULL
);
CREATE TABLE bars (
    stream TEXT NOT NULL REFERENCES streams(id),
    ts INTEGER NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    PRIMARY KEY (stream,ts)
) WITHOUT ROWID;
CREATE TABLE events (
    id TEXT PRIMARY KEY,
    occurred_at INTEGER NOT NULL,
    visible_at INTEGER NOT NULL,
    payload TEXT NOT NULL CHECK(json_valid(payload))
);
CREATE INDEX events_visible ON events(visible_at);
