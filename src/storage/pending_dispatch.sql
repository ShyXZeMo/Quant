-- A review settles an accepted receipt for maintenance only. It neither
-- invents fills nor changes the receipt. Missing or changed evidence blocks.
SELECT x.task_id FROM desk_dispatch x
WHERE x.state IN ('sending','unknown')
   OR (x.state='accepted' AND NOT EXISTS (
       SELECT 1 FROM checked_receipts c JOIN desk_tasks t ON t.id=c.task_id
       WHERE c.task_id=x.task_id AND c.sequence=x.sequence AND c.client_id=x.client_id
         AND c.created=x.created AND c.response=x.response
         AND t.remote=1 AND t.state='stopped' AND t.feed_state IS NULL
         AND t.generation=c.generation AND t.touched=c.touched
         AND t.workspace=c.workspace AND t.account_id=c.account_id AND t.source_id=c.source_id
   ))
