-- Links and passwords for owners of mailboxes: invitations, a forgotten password, and the
-- address outside that helps with it. This decides who can get into a mailbox.

ALTER TABLE mail.mailboxes
    -- The owner has not chosen a password yet, and nobody knows the present one.
    -- The version before goes on: it never reads these columns.
    ADD COLUMN awaiting_password boolean NOT NULL DEFAULT false,
    -- What administrators see of an open invitation. Complete, so that they find a typing
    -- mistake; it goes as soon as the link is used or cancelled.
    ADD COLUMN invitation_expires_at timestamptz,
    ADD COLUMN invited_to text CHECK (length(invited_to) <= 320),
    -- The owner replaced a forgotten password, and the administrators are not told yet.
    ADD COLUMN password_recovered_at timestamptz;
CREATE INDEX mailboxes_awaiting ON mail.mailboxes (customer_id, id) WHERE awaiting_password;
CREATE INDEX mailboxes_recovered ON mail.mailboxes (password_recovered_at)
    WHERE password_recovered_at IS NOT NULL;

ALTER TABLE customer.customers
    -- Whether owners of mailboxes can replace a forgotten password themselves.
    ADD COLUMN mailbox_password_help boolean NOT NULL DEFAULT true,
    -- When its administrators last got the email about replaced passwords. One a day.
    ADD COLUMN recovered_told_at timestamptz;

-- The version before goes on: the table is new.
CREATE TABLE mail.mailbox_recovery (
    mailbox_id uuid PRIMARY KEY REFERENCES mail.mailboxes,
    customer_id uuid NOT NULL REFERENCES customer.customers,
    -- Lower case, domain in punycode. No answer of the API and no log has it completely.
    email text NOT NULL CHECK (length(email) <= 320),
    confirmed_at timestamptz NOT NULL DEFAULT now(),
    -- Later than `confirmed_at` after a change: whoever sits in a mailbox of somebody else
    -- could name an own address to come back, so the owner gets time to undo it.
    usable_from timestamptz NOT NULL,
    -- The last one that worked before, which a link brings back. It goes with that link.
    former_email text CHECK (length(former_email) <= 320),
    former_confirmed_at timestamptz,
    CHECK ((former_email IS NULL) = (former_confirmed_at IS NULL))
);
CREATE INDEX ON mail.mailbox_recovery (customer_id);
ALTER TABLE mail.mailbox_recovery ENABLE ROW LEVEL SECURITY, FORCE ROW LEVEL SECURITY;
CREATE POLICY scope ON mail.mailbox_recovery USING (
    (SELECT identity.sees_everything())
    OR customer_id IN (SELECT customer.visible_customers()));

ALTER TABLE mail.mailbox_links
    -- Of codes: the browser that asked. A browser can ask again, so this is not the key.
    ADD COLUMN browser_hash bytea CHECK (length(browser_hash) = 32),
    -- Who asked for a code or a link from outside, for the limits. A /24 or a /48.
    ADD COLUMN network cidr,
    -- The owner has signed in from that network before.
    ADD COLUMN known boolean NOT NULL DEFAULT false;
CREATE INDEX mailbox_links_browser ON mail.mailbox_links (browser_hash) WHERE browser_hash IS NOT NULL;
CREATE INDEX mailbox_links_old ON mail.mailbox_links (expires_at);
COMMENT ON COLUMN mail.mailbox_links.token_hash IS 'Of codes a random one, which nobody has.';

-- The version before goes on: it writes only the two kinds from before.
ALTER TABLE identity.outgoing_emails DROP CONSTRAINT outgoing_emails_kind_check;
-- The version before goes on: this allows more than the rule before.
ALTER TABLE identity.outgoing_emails ADD CONSTRAINT outgoing_emails_kind_check
    CHECK (kind IN ('message', 'reset_request', 'mailbox_request'));

-- Whether mail to the sign-in address of somebody in a portal arrives where this mailbox can
-- read it: directly, as alias, in a second domain, in a shared mailbox, by a list, a forwarding
-- address or a catch-all. Then a weak address outside would open the portal as well.
CREATE INDEX users_by_domain ON identity.users (split_part(email, '@', 2));
CREATE FUNCTION mail.opens_a_portal(of uuid) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    WITH RECURSIVE boxes AS (
        SELECT of AS id UNION SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = of),
    own_lists AS (
        SELECT l.forwarder_id AS id FROM mail.list_members l JOIN boxes b ON b.id = l.mailbox_id
        UNION
        SELECT f.id FROM mail.mail_forwarders f JOIN mail.mailboxes m ON m.domain_id = f.domain_id
        WHERE m.id = of AND f.everyone AND f.status = 'active'),
    arrives (address) AS (
        (SELECT a.local_part || '@' || d.name
         FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
         WHERE a.mailbox_id IN (SELECT id FROM boxes)
            OR a.forwarder_id IN (SELECT id FROM own_lists))
        UNION
        SELECT a.local_part || '@' || d.name
        FROM arrives n
        JOIN mail.mail_forwarders f ON f.status = 'active'
            AND mail.without_extensions(f.destinations) @> ARRAY[n.address]
        JOIN mail.addresses a ON a.forwarder_id = f.id
        JOIN mail.domains d ON d.id = a.domain_id)
    SELECT EXISTS (
        SELECT 1 FROM arrives n
        JOIN identity.users u ON split_part(u.email, '@', 2) = split_part(n.address, '@', 2)
            AND regexp_replace(u.email, '\+[^@]*@', '@') = n.address)
    OR EXISTS (
        SELECT 1 FROM mail.domains d
        LEFT JOIN mail.domains main ON main.id = d.main_domain_id
        JOIN identity.users u ON split_part(u.email, '@', 2) = d.name
        WHERE coalesce(main.catch_all_mailbox_id, d.catch_all_mailbox_id) IN (SELECT id FROM boxes)
          AND NOT EXISTS (SELECT 1 FROM mail.addresses a WHERE a.domain_id = d.id
              AND a.local_part || '@' || d.name = regexp_replace(u.email, '\+[^@]*@', '@')))
$$;

-- Why no link may change the password of this mailbox now. NULL: one may. The only place that
-- says so: whatever closes a mailbox in another way belongs here. `invited_at`: when an
-- administrator made the link. NULL: the owner helps himself, with an address outside.
CREATE FUNCTION mail.password_refused(of uuid, invited_at timestamptz) RETURNS text
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT CASE WHEN count(*) = 0 THEN 'closed' ELSE min(why) END FROM (
        SELECT CASE
            WHEN m.kind <> 'person' OR m.status NOT IN ('provisioning', 'active')
                OR m.purge_at IS NOT NULL OR m.suspension_reason IS NOT NULL
                OR d.suspension_reason IS NOT NULL OR d.status <> 'active'
                OR NOT identity.tenant_active(NULL, m.customer_id)
                OR v.access NOT IN ('full', 'no_sending') THEN 'closed'
            -- It looks stolen, and a person has to look at it first. An invitation from after
            -- that is what this person decided.
            WHEN m.sending_blocked_at IS NOT NULL
                AND (invited_at IS NULL OR invited_at < m.sending_blocked_at)
                OR c.sending_blocked_at IS NOT NULL
                AND (invited_at IS NULL OR invited_at < c.sending_blocked_at) THEN 'blocked'
            WHEN invited_at IS NULL AND NOT c.mailbox_password_help THEN 'off'
            WHEN invited_at IS NULL AND mail.opens_a_portal(m.id) THEN 'portal'
            WHEN d.moving_since IS NOT NULL THEN 'moving'
        END AS why
        FROM mail.mailboxes m
        JOIN mail.mailbox_details v ON v.id = m.id
        JOIN mail.domains d ON d.id = m.domain_id
        JOIN customer.customers c ON c.id = m.customer_id
        WHERE m.id = of) x
$$;

-- Mail to a domain on this platform cannot help somebody who cannot sign in here. One that is
-- not proven does not count: otherwise anybody could enter gmail.com and end the help of others.
CREATE FUNCTION mail.is_outside(email text) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    SELECT NOT EXISTS (SELECT 1 FROM mail.domains
                       WHERE name = split_part(email, '@', 2) AND status NOT IN ('pending', 'deleted'))
$$;

-- With the mailbox goes what could open it. Whatever destroys one cannot forget that. The links
-- stay for a week, for the limits.
CREATE FUNCTION mail.forget_password_help() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.awaiting_password := false;
    NEW.invitation_expires_at := NULL;
    NEW.invited_to := NULL;
    NEW.password_recovered_at := NULL;
    DELETE FROM mail.mailbox_recovery WHERE mailbox_id = NEW.id;
    UPDATE mail.mailbox_links SET used_at = now() WHERE mailbox_id = NEW.id AND used_at IS NULL;
    RETURN NEW;
END
$$;
-- The version before goes on: it only sets the status, and has nothing of this.
CREATE TRIGGER forget_password_help BEFORE UPDATE OF status ON mail.mailboxes
    FOR EACH ROW WHEN (NEW.status = 'deleted' AND OLD.status <> 'deleted')
    EXECUTE FUNCTION mail.forget_password_help();

-- The version before goes on: it only calls these two functions, and this version changes what they do.
-- One erases more, the other names what the version before does not know.
DO $do$
DECLARE
    anchor constant text := 'people := ARRAY(SELECT id FROM identity.users WHERE customer_id = of.id);';
    ending constant text := ') x (what, how_many)';
    body text := pg_get_functiondef('customer.erase_step'::regproc);
BEGIN
    IF strpos(body, anchor) = 0 THEN RAISE EXCEPTION 'customer.erase_step is another function'; END IF;
    EXECUTE replace(body, anchor, $$DELETE FROM mail.mailbox_recovery WHERE mailbox_id = ANY (ARRAY(
        SELECT mailbox_id FROM mail.mailbox_recovery WHERE customer_id = of.id LIMIT pieces));
    IF FOUND THEN RETURN true; END IF;

    $$ || anchor);

    body := pg_get_functiondef('infrastructure.unknown_before'::regproc);
    IF strpos(body, ending) = 0 THEN RAISE EXCEPTION 'infrastructure.unknown_before is another function'; END IF;
    EXECUTE replace(body, ending, $$, ('mailboxes that wait for the password of their owner',
            (SELECT count(*) FROM mail.mailboxes
             WHERE status <> 'deleted' AND (awaiting_password OR invitation_expires_at > now())))
    $$ || ending);
END
$do$;
