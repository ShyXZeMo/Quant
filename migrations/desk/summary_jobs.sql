-- A reference to a terminal job retained without a replay archive.
-- Keep history distinct from a completed job with missing or corrupt files.
CREATE TABLE IF NOT EXISTS desk_summary_jobs(
    job_id TEXT PRIMARY KEY REFERENCES jobs(id) ON DELETE CASCADE
) WITHOUT ROWID;
