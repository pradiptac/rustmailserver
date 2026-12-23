-- Unknown (NULL) from before the mail server is asked to switch a domain until
-- it has confirmed. Otherwise a lost answer looks like nothing had happened, and
-- a suspension could be skipped.
ALTER TABLE mail.domains ALTER COLUMN engine_enabled DROP NOT NULL;

-- Something has to change on the mail server. This goes before looking up
-- records, which strangers can make slow.
ALTER TABLE mail.domains ADD COLUMN server_work boolean NOT NULL GENERATED ALWAYS AS (
    status IN ('verified', 'deleting')
    OR (status = 'active' AND engine_enabled IS DISTINCT FROM (suspension_reason IS NULL))
) STORED;

DROP INDEX mail.domains_due;
CREATE INDEX domains_due ON mail.domains (server_work DESC, next_run_at)
    WHERE status <> 'deleted';
