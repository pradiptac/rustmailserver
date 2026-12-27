-- The mail server reports nothing when we take a message out of its queue. So we write it down
-- ourselves: before, and that it is done after. A crash between the two leaves `done` false.
CREATE TABLE trace.cancelled (
    mail_node_id uuid NOT NULL REFERENCES infrastructure.mail_nodes ON DELETE CASCADE,
    -- The first half of the IDs of its rows in `trace.deliveries`, with zeros behind it.
    message uuid NOT NULL,
    -- That was stopped from sending. NULL: somebody of the platform took the message out. Not a
    -- foreign key: whoever stops a mailbox may hold its row, and this must not wait for that.
    mailbox_id uuid,
    at timestamptz NOT NULL DEFAULT now(),
    done boolean NOT NULL DEFAULT false,
    PRIMARY KEY (mail_node_id, message)
);
CREATE INDEX ON trace.cancelled (mailbox_id) WHERE mailbox_id IS NOT NULL;
CREATE INDEX ON trace.cancelled (at);

-- Whoever sees a row of the message. Not by the mail server of the domain, which may have changed.
ALTER TABLE trace.cancelled ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON trace.cancelled USING ((SELECT identity.sees_everything())
    OR EXISTS (SELECT 1 FROM trace.deliveries d
               WHERE d.mail_node_id = cancelled.mail_node_id AND d.id >= cancelled.message
                 AND d.id <= (left(cancelled.message::text, 19) || 'ffff-ffffffffffff')::uuid));

-- The message that a row of `trace.deliveries` belongs to.
CREATE FUNCTION trace.message_of(id uuid) RETURNS uuid
LANGUAGE sql IMMUTABLE AS $$
    SELECT (left(id::text, 19) || '0000-000000000000')::uuid
$$;

-- What became of a message of which the last report says `waiting` or `delayed`.
--
-- The mail server gives up after 3 days (`x:MtaDeliverySchedule`), counted from the time that a
-- person chose for sending. Its reports can be an hour late. After that the end is lost.
CREATE FUNCTION trace.state_now(node uuid, id uuid, day date, state text, next_try timestamptz)
RETURNS text LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN EXISTS (SELECT 1 FROM trace.cancelled c
                     WHERE c.mail_node_id = node AND c.message = trace.message_of(id) AND c.done)
            THEN 'cancelled'
        WHEN greatest((day + 1)::timestamp AT TIME ZONE 'UTC',
                      CASE state WHEN 'waiting' THEN next_try END) < now() - interval '3 days 6 hours'
            AND (next_try IS NULL OR next_try < now() - interval '6 hours')
            THEN 'unknown'
        ELSE state END
$$;
REVOKE EXECUTE ON FUNCTION trace.message_of, trace.state_now FROM PUBLIC;
GRANT EXECUTE ON FUNCTION trace.message_of, trace.state_now TO platform_app;
