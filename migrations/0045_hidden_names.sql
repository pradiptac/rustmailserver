-- The mail server has a list under a hidden name. Whoever knows that name can lead mail to it past
-- the question who may write to the list. Until now it was made of the ID, which stands in the
-- address of the page and in every answer of the API, so former staff know it.
--
-- Now it is a random value that is used for nothing else. Only the workers read it. It belongs into
-- no answer, export, record or log.
ALTER TABLE mail.mail_forwarders ADD COLUMN hidden_name uuid NOT NULL DEFAULT gen_random_uuid();
-- For the mail log, which gets this name from the mail server.
CREATE INDEX ON mail.mail_forwarders (hidden_name) WHERE kind = 'list';

-- The lists that exist get their new name by themselves. Not at once: until everything has started
-- again, a worker of the version before would do it, with the old name, and then it would take a day.
-- Without a scope even the owner of the table sees no row, and the UPDATE would change nothing.
-- The version before goes on: it is only for this migration.
SELECT set_config('app.scope', 'system', true);
-- The version before goes on: it looks at them once more, as it does each day.
UPDATE mail.mail_forwarders SET next_run_at = least(next_run_at, now() + interval '5 minutes')
WHERE kind = 'list' AND status <> 'deleted';
