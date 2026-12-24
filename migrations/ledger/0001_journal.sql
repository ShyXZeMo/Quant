CREATE TABLE machine (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1),
    scope TEXT NOT NULL,
    state TEXT NOT NULL CHECK(json_valid(state)),
    view TEXT NOT NULL CHECK(json_valid(view)),
    history TEXT NOT NULL,
    events TEXT NOT NULL,
    paused_at INTEGER
);
CREATE TABLE decisions (
    ts INTEGER PRIMARY KEY,
    visible_at INTEGER NOT NULL,
    bar TEXT NOT NULL CHECK(json_valid(bar)),
    step TEXT NOT NULL CHECK(json_valid(step))
);
CREATE TABLE intents (
    id INTEGER PRIMARY KEY,
    decided INTEGER NOT NULL REFERENCES decisions(ts),
    payload TEXT NOT NULL CHECK(json_valid(payload)),
    remaining INTEGER NOT NULL CHECK(remaining>=0),
    status TEXT NOT NULL CHECK(status IN ('pending','partial','filled','cancelled','unknown'))
);
CREATE TABLE receipts (
    external_id TEXT PRIMARY KEY,
    order_id INTEGER NOT NULL REFERENCES intents(id),
    accepted INTEGER NOT NULL REFERENCES decisions(ts),
    payload TEXT NOT NULL CHECK(json_valid(payload))
);
CREATE INDEX receipts_by_order ON receipts(order_id);
