-- With a wrong clock everything looks old, and every bill due. So for three days after the
-- clock jumped nothing is destroyed because of its age, and nobody pays or is blocked
-- because time has passed. An alarm tells it (docs/15).

CREATE TABLE infrastructure.clock (
    only_one boolean PRIMARY KEY DEFAULT true CHECK (only_one),
    -- When a worker last looked. Two of them do so, each at least once a minute.
    last_seen timestamptz NOT NULL DEFAULT now(),
    -- The time it would be if the clock had only gone on, without its jumps.
    expected timestamptz NOT NULL DEFAULT now(),
    -- It jumped: until then nothing happens only because of the time. NULL: all is well.
    waits_until timestamptz
);
INSERT INTO infrastructure.clock DEFAULT VALUES;
-- The version before goes on: it does not know this table.
REVOKE INSERT, UPDATE, DELETE ON infrastructure.clock FROM platform_app;
-- The owner is not subject to it: the functions below run without a scope.
ALTER TABLE infrastructure.clock ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.clock
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));

-- Looks at the clock, and returns until when the work waits. More than a day between two
-- looks is a jump. If everything was off for so long, or the database was restored, it
-- looks the same. Once the clock is where it should be, nothing waits any more.
CREATE FUNCTION infrastructure.clock_seen() RETURNS timestamptz
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    was record;
    jumped boolean;
    work text;
BEGIN
    SELECT * INTO STRICT was FROM infrastructure.clock FOR UPDATE;
    jumped := now() NOT BETWEEN was.last_seen - interval '1 day' AND was.last_seen + interval '1 day';
    IF NOT jumped THEN
        was.expected := was.expected + (now() - was.last_seen);
    END IF;
    IF now() <= was.expected + interval '1 day' OR NOT jumped AND now() >= was.waits_until THEN
        was.expected := now();
        was.waits_until := NULL;
    ELSIF jumped THEN
        was.waits_until := now() + interval '3 days';
    END IF;
    UPDATE infrastructure.clock
    SET last_seen = now(), expected = was.expected, waits_until = was.waits_until;
    -- Back again: what a worker held or put off with the wrong time would wait as long as the
    -- clock was ahead. Not what was put off for longer, because that can be on purpose.
    IF now() < was.last_seen - interval '1 day' THEN
        FOREACH work IN ARRAY ARRAY['mail.domains', 'mail.mailboxes', 'mail.mail_forwarders',
            'billing.subscriptions', 'billing.payment_requests', 'billing.refunds',
            'billing.payment_webhooks', 'infrastructure.mail_moves'] LOOP
            EXECUTE format('UPDATE %s SET leased_until = NULL WHERE leased_until > now() + interval ''1 hour''', work);
            EXECUTE format('UPDATE %s SET next_run_at = now()
                WHERE next_run_at BETWEEN $1 - interval ''1 minute'' AND $1 + interval ''61 minutes''', work)
                USING was.last_seen;
        END LOOP;
        UPDATE identity.outgoing_emails SET next_attempt_at = now()
        WHERE status = 'queued'
          AND next_attempt_at BETWEEN was.last_seen - interval '1 minute' AND was.last_seen + interval '61 minutes';
        -- A visit too many does no harm here: it only compares.
        UPDATE billing.subscriptions SET next_run_at = now()
        WHERE status IN ('active', 'grace', 'blocked') AND next_run_at > now();
        UPDATE billing.payment_requests SET next_run_at = now()
        WHERE status IN ('creating', 'open', 'cancelling') AND next_run_at > now();
        UPDATE billing.refunds SET next_run_at = now()
        WHERE status IN ('requested', 'pending') AND next_run_at > now();
    END IF;
    RETURN was.waits_until;
END
$$;

-- Whether something may happen only because time has passed: destroying what is old, taking
-- money, ending a service. Every statement that does so asks this in its own transaction, so
-- that both see the same time. What a person orders or pays does not. Also `false` if nobody
-- has looked for a day: after a jump, other work can come before the first look.
CREATE FUNCTION infrastructure.time_is_sure() RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
RETURN EXISTS (SELECT 1 FROM infrastructure.clock
               WHERE waits_until IS NULL AND now() <= last_seen + interval '1 day');

-- For a person who has compared the clock and does not want to wait. It does not look itself:
-- somebody has to have seen this time already, or a jump just now would be confirmed unseen.
CREATE FUNCTION infrastructure.confirm_clock(OUT seen boolean, OUT waited_until timestamptz)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    SELECT now() BETWEEN c.last_seen - interval '5 minutes' AND c.last_seen + interval '5 minutes',
           c.waits_until
    INTO STRICT seen, waited_until FROM infrastructure.clock c FOR UPDATE;
    IF seen AND waited_until IS NOT NULL THEN
        UPDATE infrastructure.clock SET last_seen = now(), expected = now(), waits_until = NULL;
    END IF;
END
$$;

-- As audit.at_most, for what is deleted because of its age.
CREATE FUNCTION audit.at_most_old(wanted integer) RETURNS integer
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN infrastructure.time_is_sure() THEN audit.at_most(wanted) ELSE 0 END;

REVOKE EXECUTE ON FUNCTION infrastructure.clock_seen, infrastructure.time_is_sure,
    infrastructure.confirm_clock, audit.at_most_old FROM PUBLIC;
GRANT EXECUTE ON FUNCTION infrastructure.clock_seen, infrastructure.time_is_sure,
    infrastructure.confirm_clock TO platform_app;

-- The functions of 0034 and 0028 stay as they are, except that they ask first.
-- The version before goes on: it only deletes less.
DO $$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('audit.forget_entries', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('identity.forget_sign_ins', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('identity.forget_api_keys', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('identity.forget_support_grants', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('abuse.forget_cases', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('mail.forget_deleted', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('billing.forget_payers', 'audit.at_most(most)', 'audit.at_most_old(most)'),
        ('infrastructure.forget_recoveries', 'AND r.finished_at <',
            'AND infrastructure.time_is_sure() AND r.finished_at <'),
        ('infrastructure.report_backup', 'AND finished_at <',
            'AND infrastructure.time_is_sure() AND finished_at <')
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$$;

-- A person ordered it to be destroyed at once: that does not wait for the clock.
ALTER TABLE mail.mailboxes ADD COLUMN destroy_at_once boolean NOT NULL DEFAULT false;
