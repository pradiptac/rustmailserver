-- Changes of many mailboxes at once, and warnings before a mailbox is full.

-- The revision that one action for many mailboxes made. As long as it is the last one, urgent
-- work for single mailboxes goes first: a block for abuse does not wait behind a hundred others.
ALTER TABLE mail.mailboxes ADD COLUMN bulk_revision bigint;
-- Any other change raises the revision. What comes without a new one is named here. While the
-- mailbox is not on the server yet, the password is only that of its creation.
-- The version before goes on: the database makes the value itself, and stores nothing.
ALTER TABLE mail.mailboxes ADD COLUMN bulk boolean GENERATED ALWAYS AS (
    bulk_revision IS NOT NULL AND bulk_revision = revision
    AND (password_hash IS NULL OR engine_id IS NULL)
    AND revoke_requested_at IS NULL AND cancel_mail_requested_at IS NULL) VIRTUAL;

ALTER TABLE mail.mailboxes
    -- The highest warning that its owner has got: 80 or 95 percent, or 0.
    ADD COLUMN full_level smallint NOT NULL DEFAULT 0 CHECK (full_level IN (0, 80, 95)),
    -- The administrators have not read about this level yet.
    ADD COLUMN full_untold boolean NOT NULL DEFAULT false;
-- When the administrators last got their email about full mailboxes.
ALTER TABLE customer.customers ADD COLUMN full_told_at timestamptz;

-- The level after a look at the usage. Up at 80 and 95 percent. Down only 5 points below, so
-- that a mailbox around the mark does not bring one email after the other.
CREATE FUNCTION mail.full_level_now(level smallint, used bigint, quota bigint) RETURNS smallint
LANGUAGE sql IMMUTABLE PARALLEL SAFE
RETURN CASE WHEN used IS NULL THEN level
            WHEN used >= quota / 100.0 * 95 THEN 95
            WHEN level = 95 AND used >= quota / 100.0 * 90 THEN 95
            WHEN used >= quota / 100.0 * 80 THEN 80
            WHEN level >= 80 AND used >= quota / 100.0 * 75 THEN 80
            ELSE 0 END;

-- What is full already today counts as told: the upgrade alone must not send an email to
-- thousands of people at once. Without a scope the owner of the table sees no row.
-- The version before goes on: it is only for this migration.
SELECT set_config('app.scope', 'system', true);
-- The version before goes on: it does not know the column.
UPDATE mail.mailboxes SET full_level = mail.full_level_now(0::smallint, used_bytes, quota_bytes)
WHERE status <> 'deleted' AND mail.full_level_now(0::smallint, used_bytes, quota_bytes) <> 0;

-- Nearly always empty, so that the look each minute costs nothing.
CREATE INDEX mailboxes_full_changed ON mail.mailboxes (id)
    WHERE status <> 'deleted' AND full_level <> mail.full_level_now(full_level, used_bytes, quota_bytes);
CREATE INDEX mailboxes_full_untold ON mail.mailboxes (customer_id) WHERE full_untold;

-- With a time ahead, the administrators would hear nothing until it comes. As in 0041.
-- The version before goes on: it only calls this function.
DO $do$
DECLARE
    anchor constant text := $$SELECT place, columns, 'now() + interval ''10 minutes''', becomes, only_where, is_large, false FROM (VALUES$$;
    body text := pg_get_functiondef('infrastructure.times_ahead'::regproc);
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'infrastructure.times_ahead is another function'; END IF;
    EXECUTE replace(body, anchor, anchor || $$
        ('customer.customers', ARRAY['full_told_at'], 'now()', 'true', false),$$);
END
$do$;
