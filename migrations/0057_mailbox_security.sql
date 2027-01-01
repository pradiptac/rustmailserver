-- What the owner of a mailbox does on the page "Security of my mailbox": two-step sign-in, app
-- passwords, a new password. The API checks who it is, the worker writes it to the mail server.

-- The version before goes on: it writes only the purposes from before.
ALTER TABLE mail.mailbox_links DROP CONSTRAINT mailbox_links_purpose_check;
-- security: opens the page, to set up two-step sign-in
-- The version before goes on: this allows more than the rule before.
ALTER TABLE mail.mailbox_links ADD CONSTRAINT mailbox_links_purpose_check
    CHECK (purpose IN ('invite', 'code', 'reset', 'address', 'confirm', 'undo', 'security'));

-- Work of an owner that waits for the mail server, at most a few minutes. No row: nothing.
CREATE TABLE mail.mailbox_security (
    mailbox_id uuid PRIMARY KEY REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Two-step sign-in. shown: the owner has the QR code and has not proven it yet;
    -- confirmed and removing: for the worker.
    step text CHECK (step IN ('shown', 'confirmed', 'removing')),
    -- Of this attempt. A second one replaces the first, also while a worker writes that one.
    step_id uuid,
    -- What the app of the owner has, sealed. Gone as soon as the mail server has it.
    sealed_secret bytea CHECK (length(sealed_secret) <= 1000),
    -- Argon2id hash of the password that the owner just gave. The mail server takes the two
    -- together, and nobody else knows whether it was changed meanwhile.
    password_hash text CHECK (password_hash LIKE '$argon2id$%'),
    -- It is another one than before: app passwords end as well.
    new_password boolean NOT NULL DEFAULT false,
    step_until timestamptz,
    CHECK ((step IS NULL) = (step_id IS NULL) AND (step IS NULL) = (password_hash IS NULL)
           AND (step IS NULL) = (step_until IS NULL)),
    CHECK (coalesce(step IN ('shown', 'confirmed'), false) = (sealed_secret IS NOT NULL)),
    -- An app password is being made. Until then the mail server takes one more.
    place_until timestamptz,
    -- The mail server does. Only once: at the next visit the place goes.
    place_open boolean NOT NULL DEFAULT false,
    -- Those that were there before. Of what comes meanwhile only `made` stays.
    known text[] NOT NULL DEFAULT '{}',
    made text CHECK (length(made) <= 100),
    CHECK (place_until IS NOT NULL OR NOT place_open AND made IS NULL AND known = '{}'),
    -- App passwords that go, by the IDs of the mail server.
    removing text[] NOT NULL DEFAULT '{}'
);
CREATE INDEX ON mail.mailbox_security (customer_id);

-- Each opens the page once if the phone is gone. Shown once, so only hashes.
CREATE TABLE mail.mailbox_recovery_codes (
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    code_hash bytea NOT NULL CHECK (length(code_hash) = 32),
    customer_id uuid NOT NULL REFERENCES customer.customers,
    used_at timestamptz,
    PRIMARY KEY (mailbox_id, code_hash)
);
CREATE INDEX ON mail.mailbox_recovery_codes (customer_id);

-- Owners who have signed in on that page. Fifteen minutes, in one browser.
CREATE TABLE mail.mailbox_sessions (
    token_hash bytea PRIMARY KEY CHECK (length(token_hash) = 32),
    mailbox_id uuid NOT NULL REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Came with a link that only the owner has, and may set up two-step sign-in.
    proven boolean NOT NULL DEFAULT false,
    -- Came with a recovery code: a new password goes with the new set-up.
    recovering boolean NOT NULL DEFAULT false,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);
CREATE INDEX ON mail.mailbox_sessions (mailbox_id);
CREATE INDEX ON mail.mailbox_sessions (customer_id);
CREATE INDEX ON mail.mailbox_sessions (expires_at);

ALTER TABLE mail.mailbox_security ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
ALTER TABLE mail.mailbox_recovery_codes ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
ALTER TABLE mail.mailbox_sessions ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
-- An administrator who sets a new password ends what is here (see below), so it is in his scope.
CREATE POLICY scope ON mail.mailbox_security USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));
CREATE POLICY scope ON mail.mailbox_recovery_codes USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));
CREATE POLICY scope ON mail.mailbox_sessions USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

ALTER TABLE mail.mailboxes
    -- What the owner was told about the end of the time: days before it, 0 once it is locked.
    -- NULL: nothing yet. The version before goes on: it never reads these columns.
    ADD COLUMN two_step_told smallint,
    -- An administrator reminded the owner. One a day.
    ADD COLUMN two_step_reminded_at timestamptz,
    -- The administrators know that it is about to be locked (3), or is locked (0).
    ADD COLUMN two_step_summary smallint,
    -- Since when the company asks. NULL: it does not.
    ADD COLUMN two_step_asked_at timestamptz,
    -- The first reminder about this date, and when it has left. Nobody is locked without one.
    ADD COLUMN two_step_mail uuid,
    ADD COLUMN two_step_told_at timestamptz,
    -- The days have begun again once after the mailbox had been closed. More often would be a way
    -- around the rule.
    ADD COLUMN two_step_days_again boolean NOT NULL DEFAULT false;
CREATE INDEX mailboxes_two_step_mail ON mail.mailboxes (two_step_mail) WHERE two_step_mail IS NOT NULL;

ALTER TABLE mail.mailbox_recovery
    -- An administrator sent an invitation there. Any other address was named by somebody who
    -- could read the mail, and an app password is enough for that.
    ADD COLUMN vouched boolean NOT NULL DEFAULT false,
    ADD COLUMN former_vouched boolean NOT NULL DEFAULT false;

ALTER TABLE customer.sign_in_rules
    -- The administrators know that the rule has begun.
    ADD COLUMN mailbox_start_told boolean NOT NULL DEFAULT false,
    -- Their last summary about owners who have not set it up. One a day.
    ADD COLUMN mailbox_summary_at timestamptz;

-- The company asks, and the owner has not set it up. Then whoever reads the mail, perhaps with an
-- app password that was stolen, must not get further with it.
CREATE FUNCTION mail.waits_for_two_step(of uuid) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT EXISTS (SELECT 1 FROM mail.mailboxes
                   WHERE id = of AND two_step_due_at IS NOT NULL AND two_step IS NOT TRUE)
$$;

-- Dates and marks that belong to a time that is over.
CREATE FUNCTION mail.two_step_date_changed() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.two_step_due_at IS NULL THEN
        NEW.two_step_asked_at := NULL;
        NEW.two_step_days_again := false;
    ELSIF TG_OP = 'INSERT' OR OLD.two_step_due_at IS NULL THEN
        NEW.two_step_asked_at := now();
    END IF;
    -- Somebody who gets another date is told anew, from there on.
    NEW.two_step_told := NULL;
    NEW.two_step_summary := NULL;
    NEW.two_step_mail := NULL;
    IF TG_OP = 'INSERT' OR NEW.two_step_told_at IS NOT DISTINCT FROM OLD.two_step_told_at THEN
        NEW.two_step_told_at := NULL;
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it never changes the date.
CREATE TRIGGER two_step_date_changed BEFORE UPDATE OF two_step_due_at ON mail.mailboxes
    FOR EACH ROW WHEN (OLD.two_step_due_at IS DISTINCT FROM NEW.two_step_due_at)
    EXECUTE FUNCTION mail.two_step_date_changed();

-- After `new_mailbox_under_rules`, which gives it the date: triggers go by their names.
-- The version before goes on: it has no such rules, so this changes nothing.
CREATE TRIGGER two_step_date_new BEFORE INSERT ON mail.mailboxes
    FOR EACH ROW EXECUTE FUNCTION mail.two_step_date_changed();

-- While a mailbox, its domain or its customer is suspended, nobody can set up anything. So the days
-- begin again when it opens, if fewer than half of them are left. Not for one that was locked
-- before: its owner had all the time, and the password alone must not open it again.
CREATE FUNCTION mail.two_step_days_begin_again(of_customer uuid, of_domain uuid, of_mailbox uuid)
RETURNS void LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM customer.sign_in_rules
                   WHERE customer_id = of_customer AND mailbox_two_step_days IS NOT NULL) THEN
        RETURN;
    END IF;
    -- Always in the same order, so that two changes never wait for each other.
    PERFORM 1 FROM mail.mailboxes
    WHERE customer_id = of_customer AND (of_domain IS NULL OR domain_id = of_domain)
      AND (of_mailbox IS NULL OR id = of_mailbox)
    ORDER BY kind, id FOR NO KEY UPDATE;
    UPDATE mail.mailboxes m
    SET two_step_due_at = now() + make_interval(days => r.mailbox_two_step_days),
        two_step_days_again = true, next_run_at = now()
    FROM customer.sign_in_rules r, mail.mailbox_details v
    WHERE r.customer_id = m.customer_id AND v.id = m.id
      AND m.customer_id = of_customer AND (of_domain IS NULL OR m.domain_id = of_domain)
      AND (of_mailbox IS NULL OR m.id = of_mailbox)
      AND m.two_step IS NOT TRUE AND NOT m.two_step_locked AND NOT m.two_step_days_again
      AND m.two_step_due_at < now() + make_interval(days => r.mailbox_two_step_days) / 2
      AND v.access IN ('full', 'no_sending') AND NOT v.domain_suspended;
END
$$;
CREATE FUNCTION mail.two_step_after_closing() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    CASE TG_TABLE_NAME
        WHEN 'customers' THEN PERFORM mail.two_step_days_begin_again(NEW.id, NULL, NULL);
        WHEN 'domains' THEN PERFORM mail.two_step_days_begin_again(NEW.customer_id, NEW.id, NULL);
        ELSE PERFORM mail.two_step_days_begin_again(NEW.customer_id, NEW.domain_id, NEW.id);
    END CASE;
    RETURN NULL;
END
$$;
-- The version before goes on: it finds no dates, so these three change nothing.
CREATE TRIGGER two_step_after_closing AFTER UPDATE OF suspension_reason, purge_at ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.two_step_due_at IS NOT NULL
        AND (OLD.suspension_reason IS NOT NULL AND NEW.suspension_reason IS NULL
             OR OLD.purge_at IS NOT NULL AND NEW.purge_at IS NULL))
    EXECUTE FUNCTION mail.two_step_after_closing();
-- The version before goes on: it finds no dates.
CREATE TRIGGER two_step_after_closing AFTER UPDATE OF suspension_reason ON mail.domains
    FOR EACH ROW WHEN (OLD.suspension_reason IS NOT NULL AND NEW.suspension_reason IS NULL)
    EXECUTE FUNCTION mail.two_step_after_closing();
-- The version before goes on: it finds no dates. After `mail_follows`: triggers go by their names.
CREATE TRIGGER two_step_after_closing AFTER UPDATE OF status, billing_blocked_at ON customer.customers
    FOR EACH ROW WHEN (NEW.status = 'active' AND NEW.billing_blocked_at IS NULL
        AND (OLD.status <> 'active' OR OLD.billing_blocked_at IS NOT NULL))
    EXECUTE FUNCTION mail.two_step_after_closing();

-- Two-step sign-in is sealed by the API and opened by the worker. If their keys differ, nobody can
-- set it up, and then nobody may be locked either.
CREATE TABLE infrastructure.mailbox_key (
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    -- A word without any meaning, by the API. No row: it has no key.
    sealed bytea NOT NULL,
    -- Whether the worker can open it. NULL: it has not looked yet.
    readable boolean
);
ALTER TABLE infrastructure.mailbox_key ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.mailbox_key
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));

-- A new password, whoever sets it, ends what somebody with the one before has begun here.
-- Whatever destroys a mailbox takes along what could open it. Recovery codes stay with a new
-- password, like the two-step sign-in that they belong to.
CREATE FUNCTION mail.end_mailbox_security() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    DELETE FROM mail.mailbox_sessions WHERE mailbox_id = NEW.id;
    IF NEW.status = 'deleted' THEN
        DELETE FROM mail.mailbox_security WHERE mailbox_id = NEW.id;
        DELETE FROM mail.mailbox_recovery_codes WHERE mailbox_id = NEW.id;
        NEW.two_step_locked := false;
        NEW.two_step_due_at := NULL;
    ELSE
        UPDATE mail.mailbox_security SET step = NULL, step_id = NULL, sealed_secret = NULL,
            password_hash = NULL, new_password = false, step_until = NULL
        WHERE mailbox_id = NEW.id AND step IS NOT NULL;
        IF NEW.remove_two_step THEN
            DELETE FROM mail.mailbox_recovery_codes WHERE mailbox_id = NEW.id;
        END IF;
    END IF;
    RETURN NEW;
END
$$;
-- The version before goes on: it finds these tables empty.
CREATE TRIGGER end_mailbox_security BEFORE UPDATE OF password_hash, status ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted'
        OR NEW.password_hash IS NOT NULL AND NEW.password_hash IS DISTINCT FROM OLD.password_hash)
    EXECUTE FUNCTION mail.end_mailbox_security();

-- The version before goes on: it only calls these functions, which know more tables.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        ('customer.erase_step', 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);',
            $$DELETE FROM mail.mailbox_sessions WHERE token_hash = ANY (ARRAY(
        SELECT token_hash FROM mail.mailbox_sessions WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM mail.mailbox_security WHERE mailbox_id = ANY (ARRAY(
        SELECT mailbox_id FROM mail.mailbox_security WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    DELETE FROM mail.mailbox_recovery_codes WHERE mailbox_id = ANY (ARRAY(
        SELECT mailbox_id FROM mail.mailbox_recovery_codes WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;
    people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);$$),
        -- Minutes. With a clock that was ahead, an unfinished one would stay for years, and an
        -- email would not be sent before that time.
        ('infrastructure.times_ahead', '-- When something happened. Ten minutes',
            $$-- See 0057.
    SELECT place, columns, 'now() + interval ''1 hour''', 'now()', 'true', false, false FROM (VALUES
        ('mail.mailbox_security', ARRAY['step_until', 'place_until']),
        ('mail.mailbox_sessions', ARRAY['expires_at'])
    ) given (place, columns)
    UNION ALL
    SELECT 'mail.mailboxes', ARRAY['two_step_reminded_at', 'two_step_asked_at', 'two_step_told_at'], 'now() + interval ''10 minutes''', 'now()', 'true', true, false
    UNION ALL
    SELECT 'customer.sign_in_rules', ARRAY['mailbox_summary_at'], 'now() + interval ''10 minutes''', 'now()', 'true', false, false
    UNION ALL
    -- When something happened. Ten minutes$$),
        -- The version before would leave it half done.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('mailboxes whose owners change two-step sign-in or app passwords right now, wait some minutes', (
        SELECT count(*) FROM mail.mailbox_security
        WHERE step IN ('confirmed', 'removing') OR place_until IS NOT NULL OR removing <> '{}'))
    ) x (what, how_many)$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
