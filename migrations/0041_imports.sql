-- Old mail that customers bring along from another provider. Not to be mixed up with
-- mail.mailbox_imports: those are files with new mailboxes.

CREATE SCHEMA imports;
GRANT USAGE ON SCHEMA imports TO platform_app;
-- The version before goes on: the schema is new.
ALTER DEFAULT PRIVILEGES IN SCHEMA imports
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO platform_app;

-- An administrator of the customer allowed our app to read the mailboxes of the company
-- at Microsoft.
CREATE TABLE imports.microsoft_tenants (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Microsoft's number for the company.
    tenant uuid NOT NULL,
    consented_at timestamptz NOT NULL DEFAULT now(),
    consented_by uuid REFERENCES identity.users,
    UNIQUE (customer_id, tenant)
);
-- Somebody is on the way to Microsoft and back.
CREATE TABLE imports.microsoft_consents (
    -- Of the random value that comes back with them.
    state_hash bytea PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    created_by uuid NOT NULL REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL DEFAULT now() + interval '15 minutes'
);
CREATE INDEX ON imports.microsoft_consents (customer_id);

-- Mailboxes of one domain that come from the same server.
CREATE TABLE imports.jobs (
    id uuid PRIMARY KEY,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    domain_id uuid NOT NULL,
    provider text NOT NULL CHECK (provider ~ '^[a-z][a-z0-9_]{0,29}$'),
    protocol text NOT NULL CHECK (protocol IN ('imap', 'pop3')),
    host text NOT NULL CHECK (host = lower(host) AND length(host) BETWEEN 1 AND 253),
    -- Says how it is encrypted as well.
    port integer NOT NULL CHECK (port IN (143, 993) AND protocol = 'imap'
        OR port IN (110, 995) AND protocol = 'pop3'),
    -- Set: sign-in with our app at Microsoft, and no passwords.
    microsoft_tenant uuid,
    -- Mail younger than this waits until our MX is seen: until then people read and delete it
    -- in the old mailbox. 0: everything now.
    hold_days smallint NOT NULL DEFAULT 7 CHECK (hold_days BETWEEN 0 AND 30),
    include_junk boolean NOT NULL DEFAULT false,
    include_trash boolean NOT NULL DEFAULT false,
    -- POP3 does not say what was read.
    pop3_seen boolean NOT NULL DEFAULT true,
    -- checking:       nothing is copied before somebody starts it
    -- running:        old mail comes over, and later rounds bring what is new there
    -- waiting_for_mx: everything old is here; the rest comes when our MX is seen
    -- finishing:      somebody asked for the end: one last round
    -- ended, stopped: passwords are gone. Stopped by a person
    state text NOT NULL DEFAULT 'checking' CHECK (state IN
        ('checking', 'running', 'waiting_for_mx', 'finishing', 'ended', 'stopped')),
    created_by uuid REFERENCES identity.users,
    created_at timestamptz NOT NULL DEFAULT now(),
    started_at timestamptz,
    finish_requested_at timestamptz,
    -- When our MX was seen. The import ends by itself 14 days later.
    switched_at timestamptz,
    ended_at timestamptz,
    -- When the customer was told that the MX can be changed now.
    told_switch_at timestamptz,
    request_key text CHECK (length(request_key) BETWEEN 1 AND 100),
    UNIQUE (id, customer_id),
    UNIQUE (customer_id, request_key),
    FOREIGN KEY (domain_id, customer_id) REFERENCES mail.domains (id, customer_id) ON DELETE CASCADE,
    FOREIGN KEY (customer_id, microsoft_tenant)
        REFERENCES imports.microsoft_tenants (customer_id, tenant),
    CHECK ((state IN ('ended', 'stopped')) = (ended_at IS NOT NULL)),
    CHECK (microsoft_tenant IS NULL OR protocol = 'imap')
);
CREATE INDEX ON imports.jobs (customer_id, id DESC);
CREATE INDEX ON imports.jobs (domain_id);
CREATE INDEX jobs_open ON imports.jobs (id) WHERE ended_at IS NULL;

CREATE TABLE imports.mailboxes (
    id uuid PRIMARY KEY,
    job_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    -- Where the mail goes to.
    mailbox_id uuid NOT NULL,
    source_user text NOT NULL CHECK (length(source_user) BETWEEN 1 AND 320),
    -- Sealed for this row with keys that only the API and the import worker have.
    password_sealed bytea,
    -- When the first one was entered. A new one makes the time longer only shortly before its end,
    -- when we ask for it, and afterwards.
    password_at timestamptz,
    -- When the customer was told that its time ends soon.
    password_told_at timestamptz,
    -- The old provider refused it. It is not tried again, and deleted 7 days later.
    refused_at timestamptz,
    -- checking: whether the sign-in works and how much is there
    -- ready:    it does; waits for the start
    -- running:  copies, or waits for the next round
    state text NOT NULL DEFAULT 'checking' CHECK (state IN
        ('checking', 'ready', 'running', 'ended', 'stopped')),
    -- What is in the way, in one word. It can go on nevertheless, or need a person.
    problem text CHECK (problem ~ '^[a-z][a-z0-9_]{0,49}$'),
    -- Of the certificate that was shown instead.
    problem_names text[],
    -- When the customer was told about it.
    told_at timestamptz,
    checked_at timestamptz,
    -- By the check: what is there, without what is left out.
    found_messages bigint CHECK (found_messages >= 0),
    found_bytes bigint CHECK (found_bytes >= 0),
    copied_messages bigint NOT NULL DEFAULT 0 CHECK (copied_messages >= 0),
    copied_bytes bigint NOT NULL DEFAULT 0 CHECK (copied_bytes >= 0),
    -- Was here already: moved over there since, or copied before a restore.
    known_messages bigint NOT NULL DEFAULT 0 CHECK (known_messages >= 0),
    failed_messages bigint NOT NULL DEFAULT 0 CHECK (failed_messages >= 0),
    -- Younger than hold_days at the last round.
    held_messages bigint NOT NULL DEFAULT 0 CHECK (held_messages >= 0),
    -- Complete rounds, and the one that is on.
    rounds integer NOT NULL DEFAULT 0,
    round_started_at timestamptz,
    round_done_at timestamptz,
    -- The end was asked for before this round began, so nothing waited in it.
    last_round boolean NOT NULL DEFAULT false,
    -- Our notes may miss something that is at the mail server: after a restore, or if there
    -- was an import before this one. Then date and size say what is there.
    careful boolean NOT NULL DEFAULT false,
    -- An import before this one read another old mailbox. The same second and size can then be
    -- another message, so only the content counts.
    by_content boolean NOT NULL DEFAULT false,
    -- What came on this day (UTC), for the limits of providers and of our mail servers.
    day date,
    day_bytes bigint NOT NULL DEFAULT 0 CHECK (day_bytes >= 0),
    created_at timestamptz NOT NULL DEFAULT now(),
    ended_at timestamptz,

    -- Work of the import worker. A lease is for this process and this attempt.
    next_run_at timestamptz NOT NULL DEFAULT now(),
    leased_until timestamptz,
    lease_id uuid,
    failures smallint NOT NULL DEFAULT 0,
    last_error text CHECK (length(last_error) <= 50),
    UNIQUE (id, customer_id),
    FOREIGN KEY (job_id, customer_id) REFERENCES imports.jobs (id, customer_id) ON DELETE CASCADE,
    FOREIGN KEY (mailbox_id, customer_id) REFERENCES mail.mailboxes (id, customer_id) ON DELETE CASCADE,
    CHECK ((state IN ('ended', 'stopped')) = (ended_at IS NOT NULL)),
    CHECK (state NOT IN ('ended', 'stopped') OR password_sealed IS NULL),
    CHECK (password_sealed IS NULL OR password_at IS NOT NULL)
);
-- Two at once would confuse each other after a crash.
CREATE UNIQUE INDEX mailboxes_open ON imports.mailboxes (mailbox_id) WHERE ended_at IS NULL;
CREATE INDEX ON imports.mailboxes (mailbox_id);
CREATE INDEX ON imports.mailboxes (job_id);
CREATE INDEX ON imports.mailboxes (customer_id);
CREATE INDEX mailboxes_due ON imports.mailboxes (next_run_at) WHERE ended_at IS NULL;
CREATE INDEX ON imports.mailboxes (day);

CREATE TABLE imports.folders (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    import_mailbox_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    -- As the old server writes it.
    name text NOT NULL CHECK (length(name) BETWEEN 1 AND 2000),
    -- The same for people.
    path text[] NOT NULL,
    -- UIDVALIDITY: with another one all numbers of messages are new.
    generation bigint NOT NULL,
    -- As imports.mailboxes.rounds after it is done.
    round integer NOT NULL DEFAULT 0,
    -- How far the round is.
    cursor bigint,
    messages bigint NOT NULL DEFAULT 0,
    copied bigint NOT NULL DEFAULT 0,
    held bigint NOT NULL DEFAULT 0,
    -- The round in which it was opened last.
    begun integer NOT NULL DEFAULT 0,
    -- Attempts in a row that did not get through it.
    tries smallint NOT NULL DEFAULT 0,
    -- Not read in the last round, and why, in one word. The customer sees it.
    problem text CHECK (problem ~ '^[a-z][a-z0-9_]{0,49}$'),
    UNIQUE (import_mailbox_id, name),
    UNIQUE (id, customer_id),
    FOREIGN KEY (import_mailbox_id, customer_id)
        REFERENCES imports.mailboxes (id, customer_id) ON DELETE CASCADE
);
CREATE INDEX ON imports.folders (customer_id);

-- What was copied, about 40 bytes for each message. One that is not done was begun, and
-- nobody knows how far it got: see crates/mail-imports/src/batch.rs.
CREATE TABLE imports.batches (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    folder_id uuid NOT NULL,
    import_mailbox_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    generation bigint NOT NULL,
    round integer NOT NULL,
    -- Each of these has one entry per message, in the order in which they are sent.
    -- The number of the message in its folder; of POP3 made of its UIDL.
    ids bigint[] NOT NULL,
    -- When it arrived, in seconds since 1970.
    times bigint[] NOT NULL,
    sizes bigint[] NOT NULL,
    -- The first 16 bytes of SHA-256 of the content.
    digests bytea NOT NULL,
    -- c copied, f found at the mail server, k known (is there from another folder or number),
    -- r refused by the mail server, b too big, u not handed out
    -- by the old server, o open
    results text NOT NULL,
    -- Open only: how many messages with the same time and size were at the mail server before.
    before integer[],
    opened_at timestamptz NOT NULL DEFAULT now(),
    done_at timestamptz,
    FOREIGN KEY (folder_id, customer_id) REFERENCES imports.folders (id, customer_id) ON DELETE CASCADE,
    FOREIGN KEY (import_mailbox_id, customer_id)
        REFERENCES imports.mailboxes (id, customer_id) ON DELETE CASCADE,
    CHECK ((done_at IS NULL) = (before IS NOT NULL)),
    CHECK (cardinality(ids) = cardinality(times) AND cardinality(ids) = cardinality(sizes)
        AND length(digests) = 16 * cardinality(ids) AND length(results) = cardinality(ids)
        AND (before IS NULL OR cardinality(before) = cardinality(ids)))
);
CREATE UNIQUE INDEX batches_open ON imports.batches (import_mailbox_id) WHERE done_at IS NULL;
CREATE INDEX ON imports.batches (import_mailbox_id);
CREATE INDEX ON imports.batches (folder_id);
CREATE INDEX ON imports.batches (customer_id);

-- Messages that did not come along. No subject and no sender.
CREATE TABLE imports.failures (
    id uuid NOT NULL UNIQUE DEFAULT uuidv7(),
    folder_id uuid NOT NULL,
    message bigint NOT NULL,
    import_mailbox_id uuid NOT NULL,
    customer_id uuid NOT NULL,
    sent_at timestamptz,
    bytes bigint NOT NULL,
    kind text NOT NULL CHECK (kind IN ('too_big', 'refused', 'unreadable')),
    created_at timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (folder_id, message),
    FOREIGN KEY (folder_id, customer_id) REFERENCES imports.folders (id, customer_id) ON DELETE CASCADE,
    FOREIGN KEY (import_mailbox_id, customer_id)
        REFERENCES imports.mailboxes (id, customer_id) ON DELETE CASCADE
);
CREATE INDEX ON imports.failures (import_mailbox_id);
CREATE INDEX ON imports.failures (customer_id);

-- Sign-ins and connections that failed in the last hour, so that nobody guesses passwords
-- or searches networks through us.
CREATE TABLE imports.failed_sign_ins (
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- SHA-256 of host and user.
    source bytea NOT NULL,
    at timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX ON imports.failed_sign_ins (customer_id, at);
CREATE INDEX ON imports.failed_sign_ins (source, at);
CREATE INDEX ON imports.failed_sign_ins (at);

-- The platform can stop all imports. One row.
CREATE TABLE imports.switch (
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    stopped_at timestamptz,
    stopped_by uuid REFERENCES identity.users,
    reason text CHECK (length(reason) BETWEEN 1 AND 500)
);
INSERT INTO imports.switch DEFAULT VALUES;
REVOKE INSERT, DELETE ON imports.switch FROM platform_app;

-- One process at a time. One row: the last one that ran.
CREATE TABLE imports.worker (
    single boolean PRIMARY KEY DEFAULT true CHECK (single),
    -- NULL: it ended by itself.
    instance uuid,
    seen_at timestamptz NOT NULL,
    -- Mail servers that it has keys for.
    nodes text[] NOT NULL
);

-- The version before goes on: all of these tables are new.
DO $$
DECLARE
    t text;
BEGIN
    FOREACH t IN ARRAY ARRAY['microsoft_tenants', 'microsoft_consents', 'jobs', 'mailboxes', 'folders',
                             'batches', 'failures', 'failed_sign_ins'] LOOP
        EXECUTE format('ALTER TABLE imports.%I ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON imports.%I USING (
            (SELECT identity.sees_everything())
            OR customer_id IN (SELECT customer.visible_customers()))', t);
    END LOOP;
    FOREACH t IN ARRAY ARRAY['switch', 'worker'] LOOP
        -- The owner is not subject to it: the function below runs without a scope.
        EXECUTE format('ALTER TABLE imports.%I ENABLE ROW LEVEL SECURITY', t);
        EXECUTE format('CREATE POLICY scope ON imports.%I USING ((SELECT identity.sees_everything()))
            WITH CHECK ((SELECT identity.sees_everything()))', t);
    END LOOP;
END
$$;

-- Everybody may know that all imports are stopped, and only the platform why.
CREATE FUNCTION imports.stopped() RETURNS boolean
LANGUAGE sql STABLE SECURITY DEFINER SET search_path = pg_catalog, pg_temp
RETURN (SELECT stopped_at IS NOT NULL FROM imports.switch);
REVOKE EXECUTE ON FUNCTION imports.stopped FROM PUBLIC;
GRANT EXECUTE ON FUNCTION imports.stopped TO platform_app;

-- What keeps old mail out of this mailbox now, if anything:
-- blocked: stopped for good, because of abuse
-- suspended: until the mailbox, the domain and the customer are open again
-- domain_moving: until the domain is open on its new mail server. From a little earlier on,
--   or a mailbox that is copied without a break would keep the domain from closing
-- mail_server: not there yet
CREATE FUNCTION imports.hindrance(mailbox uuid) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp
RETURN (
    SELECT CASE
        WHEN 'abuse' IN (m.suspension_reason, d.suspension_reason, c.suspension_reason) THEN 'blocked'
        WHEN c.status <> 'active' OR d.suspension_reason IS NOT NULL OR m.suspension_reason IS NOT NULL
            THEN 'suspended'
        WHEN d.moving_since IS NOT NULL OR EXISTS (
            SELECT 1 FROM infrastructure.mail_moves v
            WHERE v.domain_id = d.id AND v.ended_at IS NULL AND v.opened_at IS NULL
              AND (v.closed_at IS NOT NULL OR v.close_at < now() + interval '5 minutes'))
            THEN 'domain_moving'
        WHEN m.status <> 'active' OR m.engine_id IS NULL OR d.status <> 'active' THEN 'mail_server'
    END
    FROM mail.mailboxes m JOIN mail.domains d ON d.id = m.domain_id
    JOIN customer.customers c ON c.id = m.customer_id
    WHERE m.id = mailbox);
REVOKE EXECUTE ON FUNCTION imports.hindrance FROM PUBLIC;
GRANT EXECUTE ON FUNCTION imports.hindrance TO platform_app;

-- A deleted mailbox needs no old mail, and nobody shall wait until its password is gone.
CREATE FUNCTION imports.mailbox_goes() RETURNS trigger
LANGUAGE plpgsql SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    UPDATE imports.mailboxes SET state = 'stopped', problem = 'mailbox_deleted', ended_at = now(),
        password_sealed = NULL
    WHERE mailbox_id = NEW.id AND ended_at IS NULL;
    RETURN NULL;
END
$$;
-- The version before goes on: it knows no imports, so there is nothing to stop.
CREATE TRIGGER imports_stop AFTER UPDATE OF status, purge_at ON mail.mailboxes FOR EACH ROW
    WHEN (NEW.purge_at IS NOT NULL OR NEW.status IN ('purging', 'deleted'))
    EXECUTE FUNCTION imports.mailbox_goes();

-- Something may have come from there already: by an import before this one, or by one that the
-- platform forgot because it was restored.
CREATE FUNCTION imports.careful_again() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    NEW.careful := NEW.careful
        OR EXISTS (SELECT 1 FROM imports.mailboxes WHERE mailbox_id = NEW.mailbox_id)
        OR EXISTS (SELECT 1 FROM infrastructure.recoveries
                   WHERE finished_at IS NOT NULL AND servers @> '[{"server": "platform"}]');
    NEW.by_content := EXISTS (SELECT 1 FROM imports.mailboxes
                              WHERE mailbox_id = NEW.mailbox_id AND lower(source_user) <> lower(NEW.source_user));
    RETURN NEW;
END
$$;
CREATE TRIGGER careful_again BEFORE INSERT ON imports.mailboxes FOR EACH ROW
    EXECUTE FUNCTION imports.careful_again();

-- Part of customer.erase_step(). `true`: there is more. Call it again.
CREATE FUNCTION imports.erase(customer uuid, most integer) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    pieces integer := audit.at_most(most);
    t text;
    gone integer;
BEGIN
    -- What refers to others goes first.
    FOREACH t IN ARRAY ARRAY['failures', 'batches', 'folders', 'mailboxes', 'jobs',
                             'microsoft_consents', 'microsoft_tenants', 'failed_sign_ins'] LOOP
        EXECUTE format('DELETE FROM imports.%1$I WHERE ctid = ANY (ARRAY(
            SELECT ctid FROM imports.%1$I WHERE customer_id = $1 LIMIT $2))', t)
        USING customer, pieces;
        GET DIAGNOSTICS gone = ROW_COUNT;
        IF gone > 0 THEN RETURN true; END IF;
    END LOOP;
    RETURN false;
END
$$;

-- What nobody needs any more. The jobs and their mailboxes stay as long as the mailbox: a
-- second import has to know that there was one. `true`: there is more.
CREATE FUNCTION imports.forget(most integer) RETURNS boolean
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    pieces integer := audit.at_most_old(most);
    t text;
    gone integer;
BEGIN
    DELETE FROM imports.failed_sign_ins WHERE id = ANY (ARRAY(
        SELECT id FROM imports.failed_sign_ins WHERE at < now() - interval '1 day' LIMIT pieces));
    DELETE FROM imports.microsoft_consents WHERE state_hash = ANY (ARRAY(
        SELECT state_hash FROM imports.microsoft_consents WHERE expires_at < now() - interval '1 day'
        LIMIT pieces));
    FOREACH t IN ARRAY ARRAY['failures', 'batches', 'folders'] LOOP
        EXECUTE format('DELETE FROM imports.%1$I WHERE ctid = ANY (ARRAY(
            SELECT x.ctid FROM imports.%1$I x JOIN imports.mailboxes m ON m.id = x.import_mailbox_id
            WHERE m.ended_at < now() - interval ''30 days'' LIMIT $1))', t)
        USING pieces;
        GET DIAGNOSTICS gone = ROW_COUNT;
        IF gone > 0 THEN RETURN true; END IF;
    END LOOP;
    -- As mail.forget_deleted, which takes the names of deleted mailboxes away.
    DELETE FROM imports.mailboxes WHERE id = ANY (ARRAY(
        SELECT i.id FROM imports.mailboxes i JOIN mail.mailboxes m ON m.id = i.mailbox_id
        WHERE m.status = 'deleted' AND m.deleted_at < now() - interval '1 year'
          AND i.ended_at IS NOT NULL LIMIT pieces));
    DELETE FROM imports.jobs WHERE id = ANY (ARRAY(
        SELECT j.id FROM imports.jobs j WHERE j.ended_at < now() - interval '1 year'
          AND NOT EXISTS (SELECT 1 FROM imports.mailboxes i WHERE i.job_id = j.id) LIMIT pieces));
    RETURN false;
END
$$;
REVOKE EXECUTE ON FUNCTION imports.erase, imports.forget FROM PUBLIC;
GRANT EXECUTE ON FUNCTION imports.forget TO platform_app;

-- Times that cannot be ahead, as for all others.
-- The version before goes on: it only calls this function.
DO $do$
DECLARE
    -- The list of what has happened.
    anchor constant text := $$SELECT place, columns, 'now() + interval ''10 minutes''', becomes, only_where, is_large, false FROM (VALUES$$;
    body text := pg_get_functiondef('infrastructure.times_ahead'::regproc);
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'infrastructure.times_ahead is another function'; END IF;
    EXECUTE replace(body, anchor, $$SELECT * FROM (VALUES
        ('imports.mailboxes', ARRAY['next_run_at'], 'now() + interval ''2 days''', 'now()', 'ended_at IS NULL', false, true),
        ('imports.mailboxes', ARRAY['leased_until'], 'now() + interval ''1 hour''', 'NULL',
            'ended_at IS NULL AND next_run_at <= now()', false, true)
    ) imports
    UNION ALL
    $$ || anchor || $$
        ('imports.jobs', ARRAY['switched_at', 'finish_requested_at', 'started_at'], 'now()', 'ended_at IS NULL', false),
        ('imports.mailboxes', ARRAY['password_at', 'refused_at', 'round_started_at', 'round_done_at'], 'now()',
            'ended_at IS NULL', false),
        ('imports.batches', ARRAY['opened_at', 'done_at'], 'now()', 'true', true),
        ('imports.failed_sign_ins', ARRAY['at'], NULL, 'true', false),
        ('imports.worker', ARRAY['seen_at'], 'now()', 'true', false),$$);
END
$do$;
