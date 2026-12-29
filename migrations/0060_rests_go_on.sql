-- The names of a deleted mailbox rest for 15 minutes, and a list that has to be written again
-- begins that anew (0053): perhaps the mail server still passes mail on to it. But the end of
-- each deletion had the lists of the domain written again, though nobody who is in them had
-- changed. So of many mailboxes that were deleted together each one held up all others.

-- As in 0048, but lists and shared mailboxes are written again only for somebody who was in them
-- until now or is from now on.
-- The version before goes on: it only fires this function.
CREATE OR REPLACE FUNCTION mail.groups_follow() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'INSERT' OR OLD.state = 'active' OR NEW.state = 'active' THEN
        -- Always in the same order, so that two changes never wait for each other.
        PERFORM 1 FROM mail.mailboxes
        WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
        ORDER BY id FOR NO KEY UPDATE;
        UPDATE mail.mailboxes
        SET revision = revision + 1, next_run_at = now(),
            urgent = urgent OR NEW.state <> 'active' OR NEW.release_requested_at IS NOT NULL
        WHERE id IN (SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = NEW.id)
            AND status IN ('provisioning', 'active');
        PERFORM 1 FROM mail.mail_forwarders
        WHERE kind = 'list' AND domain_id = NEW.domain_id AND (everyone AND NEW.kind = 'person'
            OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id))
        ORDER BY id FOR NO KEY UPDATE;
        UPDATE mail.mail_forwarders SET revision = revision + 1, next_run_at = now()
        WHERE kind = 'list' AND status = 'active' AND domain_id = NEW.domain_id
            AND (everyone AND NEW.kind = 'person'
                 OR id IN (SELECT forwarder_id FROM mail.list_members WHERE mailbox_id = NEW.id));
    END IF;
    IF NEW.status = 'deleted' THEN
        DELETE FROM mail.mailbox_members WHERE NEW.id IN (member_id, mailbox_id);
        DELETE FROM mail.list_members WHERE mailbox_id = NEW.id;
    END IF;
    RETURN NULL;
END
$$;
