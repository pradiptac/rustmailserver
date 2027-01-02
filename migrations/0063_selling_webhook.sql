-- The portal that sells is told what happened here: suspended for abuse, closed, a domain
-- proven, a mailbox created or deleted. One address for the platform. A message holds a kind and
-- IDs only, no names and no addresses; the other side asks for the rest with its API key.

CREATE TABLE infrastructure.webhook_receiver (
    only_one boolean PRIMARY KEY DEFAULT true CHECK (only_one),
    -- Another one after it was removed and set again: what waited for the one before is not for it.
    id uuid NOT NULL,
    url text NOT NULL CHECK (length(url) <= 500),
    events text[] NOT NULL CHECK (cardinality(events) BETWEEN 1 AND 100),
    -- Sealed with the key of emails, which the API and the notification worker have.
    secret bytea NOT NULL,
    -- For a day after a change messages are signed with both.
    former_secret bytea,
    former_until timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    CHECK ((former_secret IS NULL) = (former_until IS NULL))
);

CREATE TABLE infrastructure.webhook_messages (
    -- Stays the same however often it is sent: the receiver knows by it what it has already.
    id uuid PRIMARY KEY DEFAULT uuidv7(),
    receiver_id uuid NOT NULL,
    kind text NOT NULL CHECK (length(kind) <= 60),
    at timestamptz NOT NULL,
    -- Without references: these are only IDs, and nothing here may hold up something else.
    customer_id uuid,
    reseller_id uuid,
    resource_kind text NOT NULL,
    resource_id uuid NOT NULL,
    state text NOT NULL DEFAULT 'waiting' CHECK (state IN ('waiting', 'delivered', 'given_up')),
    attempts integer NOT NULL DEFAULT 0,
    -- It is given up three days after this. Somebody can start it again.
    waiting_since timestamptz NOT NULL DEFAULT now(),
    -- While one is being sent, this is when somebody else may try: its worker may have died.
    next_attempt_at timestamptz NOT NULL DEFAULT now(),
    last_attempt_at timestamptz,
    finished_at timestamptz,
    -- Of the last answer. Its text is not kept.
    status integer,
    problem text CHECK (length(problem) <= 40),
    CHECK ((state = 'waiting') = (finished_at IS NULL))
);
CREATE INDEX ON infrastructure.webhook_messages (next_attempt_at) WHERE state = 'waiting';
CREATE INDEX ON infrastructure.webhook_messages (finished_at);

-- Only the platform. Not forced: the functions below run in the transaction of somebody else, as
-- the owner of the tables.
ALTER TABLE infrastructure.webhook_receiver ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.webhook_receiver
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));
ALTER TABLE infrastructure.webhook_messages ENABLE ROW LEVEL SECURITY;
CREATE POLICY scope ON infrastructure.webhook_messages
    USING ((SELECT identity.sees_everything())) WITH CHECK ((SELECT identity.sees_everything()));

-- Without a receiver, or if it does not want this kind, nothing is written.
CREATE FUNCTION infrastructure.webhook_note(kind text, at timestamptz, customer uuid, reseller uuid,
    resource_kind text, resource_id uuid) RETURNS void
LANGUAGE sql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
    INSERT INTO infrastructure.webhook_messages (receiver_id, kind, at, customer_id, reseller_id,
        resource_kind, resource_id)
    SELECT r.id, $1, $2, $3, $4, $5, $6 FROM infrastructure.webhook_receiver r
    WHERE $1 = ANY (r.events)
    -- Whoever removes the receiver waits for this transaction, and then gives up its messages.
    FOR KEY SHARE
$$;
REVOKE EXECUTE ON FUNCTION infrastructure.webhook_note FROM PUBLIC;

-- In the transaction of what happened, so that neither is there without the other.
CREATE FUNCTION infrastructure.webhook_from_audit() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
DECLARE
    scope text;
    ours boolean;
BEGIN
    -- The portal that sells knows what it did itself, and only people of a reseller do the rest.
    -- The scope is that of the system for this one question: a customer sees no such person.
    IF NEW.action LIKE 'customer.share%' OR NEW.action LIKE 'reseller.total%' THEN
        scope := current_setting('app.scope', true);
        PERFORM set_config('app.scope', 'system', true);
        ours := NOT EXISTS (SELECT 1 FROM identity.users
                            WHERE id = NEW.actor_user_id AND tenant_kind IN ('master', 'reseller'));
        PERFORM set_config('app.scope', coalesce(scope, ''), true);
        IF ours THEN
            RETURN NULL;
        END IF;
    END IF;
    PERFORM infrastructure.webhook_note(
        CASE NEW.action WHEN 'recovery.finished' THEN 'platform.restored' ELSE NEW.action END,
        NEW.created_at, NEW.customer_id, NEW.reseller_id, NEW.resource_type, NEW.resource_id);
    RETURN NULL;
END
$$;
-- The version before goes on: it has no receiver, so this finds nothing to do.
CREATE TRIGGER webhook AFTER INSERT ON audit.audit_logs FOR EACH ROW
    WHEN (NEW.action IN ('customer.suspended', 'customer.restored', 'customer.closed', 'customer.erased',
        'customer.sending_blocked', 'customer.sending_allowed', 'domain.verified', 'domain.deleted',
        'domain.claim_expired', 'reseller.suspended', 'reseller.restored', 'reseller.closed',
        'customer.share_given', 'customer.share_changed', 'customer.share_ended',
        'reseller.total_given', 'reseller.total_changed', 'reseller.total_ended', 'recovery.finished'))
    EXECUTE FUNCTION infrastructure.webhook_from_audit();

-- These have one audit entry for many, or none: a file with 200 mailboxes, and cases that the
-- platform opens and closes by itself. So their own rows say it.
CREATE FUNCTION infrastructure.webhook_from_row() RETURNS trigger
LANGUAGE plpgsql SECURITY DEFINER SET search_path = pg_catalog, pg_temp AS $$
BEGIN
    PERFORM infrastructure.webhook_note(TG_ARGV[0], now(), NEW.customer_id, NULL,
        split_part(TG_ARGV[0], '.', 1), NEW.id);
    RETURN NULL;
END
$$;
-- The version before goes on: without a receiver nothing is written.
CREATE TRIGGER webhook_created AFTER INSERT ON mail.mailboxes FOR EACH ROW
    WHEN (NEW.status <> 'deleted')
    EXECUTE FUNCTION infrastructure.webhook_from_row('mailbox.created');
-- The version before goes on: without a receiver nothing is written.
CREATE TRIGGER webhook_deleted AFTER UPDATE OF status ON mail.mailboxes FOR EACH ROW
    WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted')
    EXECUTE FUNCTION infrastructure.webhook_from_row('mailbox.deleted');
-- The version before goes on: without a receiver nothing is written.
CREATE TRIGGER webhook_opened AFTER INSERT ON abuse.cases FOR EACH ROW
    WHEN (NEW.state <> 'closed')
    EXECUTE FUNCTION infrastructure.webhook_from_row('abuse_case.opened');
-- The version before goes on: without a receiver nothing is written.
CREATE TRIGGER webhook_closed AFTER UPDATE OF state ON abuse.cases FOR EACH ROW
    WHEN (NEW.state = 'closed' AND OLD.state <> 'closed')
    EXECUTE FUNCTION infrastructure.webhook_from_row('abuse_case.closed');

-- Its owner was told that the key ends within so many days: 30, and then 7.
-- The version before goes on: it never writes this column.
ALTER TABLE identity.api_keys ADD COLUMN warned_days smallint CHECK (warned_days IN (7, 30));
CREATE INDEX ON identity.api_keys (expires_at) WHERE revoked_at IS NULL;

-- The version before goes on: it only calls these functions, which know two tables more.
DO $do$
DECLARE
    f record;
    body text;
BEGIN
    FOR f IN SELECT * FROM (VALUES
        -- The version before sends nothing, and the other portal would not hear why.
        ('infrastructure.unknown_before', ') x (what, how_many)',
            $$, ('address of the selling portal for messages', (SELECT count(*) FROM infrastructure.webhook_receiver))
    ) x (what, how_many)$$),
        ('infrastructure.times_ahead', $$('infrastructure.mail_names', ARRAY['publish_at'],$$,
            $$('infrastructure.webhook_messages', ARRAY['next_attempt_at'], 'now() + interval ''7 hours''', 'now()',
            'state = ''waiting''', false, true),
        ('infrastructure.webhook_receiver', ARRAY['former_until'], 'now() + interval ''25 hours''',
            'now() + interval ''24 hours''', 'true', false, true),
        ('infrastructure.mail_names', ARRAY['publish_at'],$$),
        ('infrastructure.times_ahead', $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),$$,
            $$('abuse.sending_counts', ARRAY['hour'], NULL, 'true', false),
        ('infrastructure.webhook_messages', ARRAY['waiting_since', 'last_attempt_at', 'finished_at'], 'now()', 'true', false),$$)
    ) v(name, old, new) LOOP
        body := pg_get_functiondef(f.name::regproc);
        IF strpos(body, f.old) = 0 THEN RAISE EXCEPTION '% is another function', f.name; END IF;
        EXECUTE replace(body, f.old, f.new);
    END LOOP;
END
$do$;
