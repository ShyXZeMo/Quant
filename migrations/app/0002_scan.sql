ALTER TABLE jobs ADD COLUMN batch TEXT;
ALTER TABLE jobs ADD COLUMN parameters TEXT CHECK(parameters IS NULL OR json_valid(parameters));
CREATE INDEX scan_jobs ON jobs(workspace,batch) WHERE batch IS NOT NULL;
