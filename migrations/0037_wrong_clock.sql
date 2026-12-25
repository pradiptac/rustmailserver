-- With a wrong clock everything looks old, and every bill due. So for three days after the
-- clock jumped nothing is destroyed because of its age, and nobody pays or is blocked
-- because time has passed. An alarm tells it (docs/15). And what was written with a time that
-- is ahead of the right one is put right, or it would stay in the way until that time comes.

CREATE TABLE infrastructure.clock (
    only_one boolean PRIMARY KEY DEFAULT true CHECK (only_one),
    -- When a worker last looked. Two of them do so, each at least once a minute.
    last_seen timestamptz NOT NULL DEFAULT now(),
    -- The time it would be if the clock had only gone on, without its jumps.
    expected timestamptz NOT NULL DEFAULT now(),
    -- It jumped: until then nothing happens only because of the time. NULL: all is well.
    waits_until timestamptz,
    -- It went back further than it should. So perhaps this time is the wrong one, and records
    -- that lie ahead are right: until then they stay.
    rows_wait_until timestamptz,
    -- It went back a bit: also the large tables have to be searched for times ahead.
    went_back boolean NOT NULL DEFAULT false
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
BEGIN
    SELECT * INTO STRICT was FROM infrastructure.clock FOR UPDATE;
    jumped := now() NOT BETWEEN was.last_seen - interval '1 day' AND was.last_seen + interval '1 day';
    IF jumped THEN
        was.rows_wait_until := CASE WHEN now() < was.expected - interval '1 day'
                                    THEN now() + interval '3 days' END;
    ELSIF now() >= was.rows_wait_until THEN
        was.rows_wait_until := NULL;
    END IF;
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
    SET last_seen = now(), expected = was.expected, waits_until = was.waits_until,
        rows_wait_until = was.rows_wait_until,
        went_back = was.went_back OR now() < was.last_seen - interval '10 seconds';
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

-- Which times cannot be later than `latest`, and what they become. Without `becomes` the row
-- goes: it is only a measurement. A new column with a time belongs here, or into the list of
-- the test in clock.rs that says why it does not matter.
CREATE FUNCTION infrastructure.times_ahead() RETURNS TABLE (
    place text, columns text[], latest text, becomes text, only_where text,
    -- No index helps, so it is searched only if there is a sign of a wrong time.
    is_large boolean,
    -- Also while the clock may be behind. Too much work is done then, but nothing is lost.
    at_once boolean)
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    -- When something is to happen next: not later than the longest regular pause, and a bit.
    SELECT place, ARRAY['next_run_at'], latest, 'now()', only_where, false, true FROM (VALUES
        -- One that is held after a restore waits 100 years.
        ('mail.domains', 'now() + interval ''2 days''',
            'status NOT IN (''deleted'', ''deleting'') AND next_run_at - interval ''50 years'' < now()'),
        ('mail.mailboxes', 'now() + interval ''2 days''', 'status <> ''deleted'''),
        ('mail.mail_forwarders', 'now() + interval ''2 days''', 'status = ''active'''),
        -- Up to the end of what is paid, and otherwise a day.
        ('billing.subscriptions', 'greatest(now(), CASE status WHEN ''active'' THEN period_end END) + interval ''2 days''',
            'status <> ''ended'''),
        ('billing.payment_requests', 'now() + interval ''1 day''', 'status IN (''creating'', ''open'', ''cancelling'')'),
        ('billing.refunds', 'now() + interval ''1 day''', 'status IN (''requested'', ''pending'')'),
        -- Without end: given up.
        ('billing.payment_webhooks', 'now() + interval ''1 day''', 'processed_at IS NULL AND next_run_at < ''infinity'''),
        ('billing.document_file_work', 'now() + interval ''2 days''', 'done_at IS NULL'),
        -- The start or the end of the move, which a person has planned.
        ('infrastructure.mail_moves', 'greatest(now(), close_at, clean_at) + interval ''1 day''', 'true'),
        ('infrastructure.mail_zone', 'now() + interval ''1 hour''', 'true')
    ) work (place, latest, only_where)
    UNION ALL
    -- After a restore they are kept for seven days. Nobody knows which ones.
    SELECT unnest(ARRAY['mail.domains', 'mail.mail_forwarders']), ARRAY['next_run_at'],
        'now() + interval ''8 days''', 'now() + interval ''7 days''', 'status = ''deleting''', false, true
    UNION ALL
    -- Held by a worker, which takes some minutes at most. Only what is due waits for that.
    SELECT place, ARRAY['leased_until'], 'now() + interval ''1 hour''', 'NULL',
        only_where || ' AND next_run_at <= now()', false, true
    FROM (VALUES ('mail.domains', 'status <> ''deleted'''), ('mail.mailboxes', 'status <> ''deleted'''),
        ('mail.mail_forwarders', 'status <> ''deleted'''), ('billing.subscriptions', 'status <> ''ended'''),
        ('billing.payment_requests', 'true'), ('billing.refunds', 'true'),
        ('billing.payment_webhooks', 'processed_at IS NULL'),
        ('infrastructure.mail_moves', 'true'), ('infrastructure.mail_zone', 'true')) held (place, only_where)
    UNION ALL
    SELECT * FROM (VALUES
        ('identity.outgoing_emails', ARRAY['next_attempt_at'], 'now() + interval ''20 minutes''', 'now()',
            'status = ''queued''', false, true),
        ('infrastructure.mail_names', ARRAY['publish_at'], 'now() + interval ''1 hour''', 'now()', 'true', false, true),
        ('infrastructure.mail_names', ARRAY['next_check_at'], 'now() + interval ''2 days''', 'now()', 'true', false, true),
        -- The alarm for a mail server that is down looks at the last checks.
        ('monitoring.mail_node_checks', ARRAY['checked_at'], 'now() + interval ''10 minutes''', NULL, 'true', false, true)
    ) other
    UNION ALL
    -- When something happened. Ten minutes, as other machines write as well.
    SELECT place, columns, 'now() + interval ''10 minutes''', becomes, only_where, is_large, false FROM (VALUES
        ('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),
        ('abuse.sign_in_networks', ARRAY['last_at'], NULL, 'true', false),
        ('abuse.blocklist_states', ARRAY['since', 'checked_at', 'ended_at'], 'now()', 'true', false),
        ('abuse.event_sources', ARRAY['last_at'], 'now()', 'true', false),
        ('abuse.cases', ARRAY['opened_at', 'updated_at', 'closed_at'], 'now()', 'true', false),
        -- Before the end of its case, or it would count again.
        ('abuse.case_events', ARRAY['at'], 'now() - interval ''1 minute''', 'true', false),
        ('billing.payment_webhooks', ARRAY['processed_at'], 'now()', 'last_error IS NOT NULL', false),
        ('billing.summary_entries', ARRAY['created_at', 'sent_at'], 'now()', 'true', false),
        ('identity.outgoing_emails', ARRAY['created_at'], 'now()', 'status = ''queued''', false),
        ('identity.outgoing_emails', ARRAY['refused_since'], 'now()', 'refused_since IS NOT NULL', false),
        ('identity.outgoing_emails', ARRAY['finished_at'], 'now()', 'status = ''done'' AND kind = ''message''', false),
        ('identity.outgoing_emails', ARRAY['finished_at'], 'now()', 'status = ''failed''', false),
        ('infrastructure.backup_jobs', ARRAY['started_at', 'finished_at', 'oldest_restorable', 'newest_restorable'],
            'now()', 'true', false),
        ('infrastructure.backup_servers', ARRAY['reported_at', 'log_archived_until', 'oldest_restorable',
            'newest_restorable'], 'now()', 'true', false),
        ('infrastructure.mail_moves', ARRAY['closed_at', 'opened_at', 'round_started_at', 'copied_at',
            'redirected_at', 'held_since'], 'now()', 'true', false),
        -- Compared with the start of the round. Without a time it is copied again.
        ('infrastructure.mail_move_items', ARRAY['prepared_at', 'copied_at'], 'NULL', 'true', false),
        ('infrastructure.mail_names', ARRAY['changed_at', 'works_since', 'checked_at', 'failing_since'],
            'now()', 'true', false),
        ('infrastructure.mail_zone', ARRAY['last_run_at', 'last_success_at', 'compared_at'], 'now()', 'true', false),
        ('infrastructure.move_worker', ARRAY['seen_at'], 'now()', 'true', false),
        ('mail.domains', ARRAY['mailboxes_compared_at'], 'now()', 'true', false),
        ('mail.domain_dns_records', ARRAY['checked_at', 'failing_since'], 'now()', 'true', true),
        ('mail.mailboxes', ARRAY['checked_at', 'sending_blocked_at', 'password_changed_at'], 'now()', 'true', true),
        ('monitoring.findings', ARRAY['since', 'checked_at'], 'now()', 'true', false),
        -- An alarm that is over cannot begin now: perhaps it is on again since.
        ('monitoring.service_alerts', ARRAY['started_at'], NULL, 'resolved_at IS NOT NULL', false),
        ('monitoring.service_alerts', ARRAY['started_at', 'seen_at', 'resolved_at'], 'now()', 'true', false)
    ) happened (place, columns, becomes, only_where, is_large)
$$;

-- Puts right what was written with a wrong time that was ahead. Such a time may have been there
-- for seconds, and nobody saw it, so two workers do this each minute. `true` if there is more:
-- a statement may take five seconds. A row that somebody holds is put right the next time.
CREATE FUNCTION infrastructure.put_times_right() RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    most CONSTANT integer := 1000;
    clock record;
    one record;
    changes text;
    found_rows integer;
    signs boolean;
    more boolean := false;
BEGIN
    SELECT * INTO STRICT clock FROM infrastructure.clock;
    -- Before somebody has looked at this time, nobody knows whether it is behind.
    IF now() NOT BETWEEN clock.last_seen - interval '10 seconds' AND clock.last_seen + interval '5 minutes'
       OR NOT pg_try_advisory_xact_lock(hashtext('infrastructure.put_times_right')) THEN
        RETURN false;
    END IF;
    signs := clock.went_back;
    -- What goes comes first, and what waits only for due work comes after that has become due.
    FOR one IN SELECT * FROM infrastructure.times_ahead()
               ORDER BY is_large, becomes IS NOT NULL, columns = ARRAY['leased_until'] LOOP
        CONTINUE WHEN one.is_large AND NOT signs OR NOT one.at_once AND clock.rows_wait_until IS NOT NULL;
        IF one.becomes IS NULL THEN
            changes := 'DELETE FROM ' || one.place;
        ELSE
            SELECT format('UPDATE %s SET ', one.place) || string_agg(format(
                '%1$I = CASE WHEN %1$I > coalesce(%2$s, %3$s) THEN %2$s ELSE %1$I END',
                name, one.becomes, one.latest), ', ')
            INTO changes FROM unnest(one.columns) name;
        END IF;
        BEGIN
            EXECUTE format('%s WHERE ctid = ANY (ARRAY(
                    SELECT ctid FROM %s WHERE (%s) AND (%s) LIMIT %s FOR UPDATE SKIP LOCKED))',
                changes, one.place, one.only_where,
                (SELECT string_agg(format('%I > %s', name, one.latest), ' OR ') FROM unnest(one.columns) name),
                most);
            GET DIAGNOSTICS found_rows = ROW_COUNT;
        EXCEPTION WHEN integrity_constraint_violation THEN
            -- The others must not wait for this one.
            RAISE WARNING 'a time ahead stays in %: %', one.place, SQLERRM;
            found_rows := 0;
        END;
        IF found_rows > 0 THEN
            RAISE LOG 'the clock was wrong: % rows of % were ahead', found_rows, one.place;
        END IF;
        signs := signs OR found_rows > 0;
        more := more OR found_rows = most;
    END LOOP;
    IF clock.went_back AND NOT more THEN
        UPDATE infrastructure.clock SET went_back = false;
    END IF;
    RETURN more;
END
$$;

-- For a person who has compared the clock and does not want to wait. It does not look itself:
-- somebody has to have seen this time already, or a jump just now would be confirmed unseen.
CREATE FUNCTION infrastructure.confirm_clock(OUT seen boolean, OUT waited_until timestamptz)
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    SELECT now() BETWEEN c.last_seen - interval '5 minutes' AND c.last_seen + interval '5 minutes',
           greatest(c.waits_until, c.rows_wait_until)
    INTO STRICT seen, waited_until FROM infrastructure.clock c FOR UPDATE;
    IF seen AND waited_until IS NOT NULL THEN
        UPDATE infrastructure.clock SET last_seen = now(), expected = now(), waits_until = NULL,
            rows_wait_until = NULL;
    END IF;
END
$$;

-- As audit.at_most, for what is deleted because of its age.
CREATE FUNCTION audit.at_most_old(wanted integer) RETURNS integer
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN CASE WHEN infrastructure.time_is_sure() THEN audit.at_most(wanted) ELSE 0 END;

REVOKE EXECUTE ON FUNCTION infrastructure.clock_seen, infrastructure.time_is_sure,
    infrastructure.confirm_clock, infrastructure.times_ahead, infrastructure.put_times_right,
    audit.at_most_old FROM PUBLIC;
GRANT EXECUTE ON FUNCTION infrastructure.clock_seen, infrastructure.time_is_sure,
    infrastructure.confirm_clock, infrastructure.put_times_right TO platform_app;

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
