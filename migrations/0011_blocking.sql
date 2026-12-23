-- A customer that was suspended keeps the reason when it is closed. Otherwise
-- closing would soften a block for abuse: mail would be accepted again.
ALTER TABLE customer.customers
    DROP CONSTRAINT customers_check,
    ADD CONSTRAINT customers_reason_check
        CHECK (suspension_reason IS NULL OR status <> 'active');

-- Urgent work has a job loop of its own. The others take turns, so that a
-- customer that keeps asking for urgent work does not hold up everybody.
DROP INDEX mail.mailboxes_due;
CREATE INDEX mailboxes_due ON mail.mailboxes (server_work DESC, next_run_at)
    WHERE status <> 'deleted';
CREATE INDEX mailboxes_due_urgent ON mail.mailboxes (next_run_at)
    WHERE status <> 'deleted' AND urgent;
