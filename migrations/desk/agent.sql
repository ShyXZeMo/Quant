-- Audit records stay on this deployment and are excluded from account exports.
CREATE TABLE IF NOT EXISTS ai_log (
    seq INTEGER PRIMARY KEY,
    home TEXT NOT NULL REFERENCES accounts(workspace) ON DELETE CASCADE,
    action TEXT NOT NULL,
    subject TEXT NOT NULL,
    status TEXT NOT NULL,
    created INTEGER NOT NULL DEFAULT (unixepoch())
);
CREATE INDEX IF NOT EXISTS ai_log_home ON ai_log(home,seq);
