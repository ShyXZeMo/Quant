-- Older releases retained the original exchange receipt after a successful
-- owner review. Only import a fully corroborated, accepted live receipt.
-- No account, order, price or workspace identifiers are supplied by callers.
SELECT x.task_id, x.sequence, x.client_id, x.created, x.response,
       t.generation, t.touched, t.workspace, t.account_id, t.source_id
FROM desk_dispatch x
JOIN desk_tasks t ON t.id=x.task_id
JOIN desk_live_reviews r ON r.task_id=t.id AND r.workspace=t.workspace
    AND r.account_id=t.account_id AND r.source_id=t.source_id
JOIN desk_accounts a ON a.workspace=t.workspace AND a.id=t.account_id
    AND a.revision=r.revision
WHERE x.state='accepted'
  AND json_type(x.response,'$.exchange_order')='text'
  AND length(trim(json_extract(x.response,'$.exchange_order')))>0
  AND t.remote=1 AND t.state='stopped' AND t.feed_state IS NULL
  AND t.error='已人工核对，原始回执保留'
  AND r.generation>0 AND t.generation-r.generation IN (1,2)
  AND x.created BETWEEN r.created AND t.touched AND t.touched<=unixepoch()
  AND a.environment='live' AND a.retired=0 AND length(a.verified_id)>0
  AND json_type(a.snapshot,'$.positions')='array'
  AND json_array_length(a.snapshot,'$.positions')=0
  AND json_type(a.snapshot,'$.checked_at')='integer'
  AND json_extract(a.snapshot,'$.checked_at') BETWEEN x.created AND unixepoch()
