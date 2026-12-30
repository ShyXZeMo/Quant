-- Keep the original same-symbol unique index. A null slot means exclusive,
-- including tasks made before the upgrade. A position mode is account-wide.
DROP INDEX IF EXISTS desk_remote_owner;
CREATE INDEX IF NOT EXISTS desk_active_remote ON desk_tasks(account_id)
    WHERE remote=1 AND state IN ('starting','running','reconcile');
CREATE TRIGGER IF NOT EXISTS desk_slot_insert
    AFTER INSERT ON desk_tasks
    WHEN NEW.remote=1 AND NEW.state IN ('starting','running','reconcile')
BEGIN
    SELECT RAISE(ABORT,'incompatible account tasks')
        WHERE EXISTS(SELECT 1 FROM desk_tasks t WHERE t.account_id=NEW.account_id
            AND t.remote=1 AND t.id<>NEW.id AND t.state IN ('starting','running','reconcile')
            AND (t.isolation IS NULL OR NEW.isolation IS NULL
                OR json_extract(t.isolation,'$.mode')<>json_extract(NEW.isolation,'$.mode')));
END;
CREATE TRIGGER IF NOT EXISTS desk_slot_update
    AFTER UPDATE OF state,account_id,remote,isolation ON desk_tasks
    WHEN NEW.remote=1 AND NEW.state IN ('starting','running','reconcile')
BEGIN
    SELECT RAISE(ABORT,'incompatible account tasks')
        WHERE EXISTS(SELECT 1 FROM desk_tasks t WHERE t.account_id=NEW.account_id
            AND t.remote=1 AND t.id<>NEW.id AND t.state IN ('starting','running','reconcile')
            AND (t.isolation IS NULL OR NEW.isolation IS NULL
                OR json_extract(t.isolation,'$.mode')<>json_extract(NEW.isolation,'$.mode')));
END;
