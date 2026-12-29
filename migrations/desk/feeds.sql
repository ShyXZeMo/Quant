-- One administrator-controlled document per installation. No secrets or data pages.
CREATE TABLE IF NOT EXISTS desk_market_sources (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    revision INTEGER NOT NULL CHECK (revision > 0),
    config TEXT NOT NULL,
    updated INTEGER NOT NULL
);
