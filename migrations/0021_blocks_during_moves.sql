-- Suspensions while a domain moves, and mail servers that show password hashes.

ALTER TABLE infrastructure.mail_moves
    -- What the new server does with mail for the domain, from the redirection to the
    -- opening. NULL: never switched, or a call was not confirmed.
    ADD COLUMN target_enabled boolean;

-- No mail server may accept mail for the domain. Not for an unpaid customer: its
-- mail keeps coming in.
CREATE FUNCTION mail.domain_refuses_mail(domain uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT d.suspension_reason IS NOT NULL
        OR mail.mailbox_access(NULL, false, c.status, c.suspension_reason, false, true) = 'refused'
    FROM mail.domains d JOIN customer.customers c ON c.id = d.customer_id
    WHERE d.id = domain
$$;

-- Whoever switches the domain on or off at the new server during a move holds this
-- until the result is stored: the move worker, and the provisioning worker of that
-- server for a suspension. The row itself stays free for the lease.
CREATE FUNCTION infrastructure.lock_target(move uuid) RETURNS void LANGUAGE sql AS $$
    SELECT pg_advisory_xact_lock(hashtextextended('mail_move.target:' || move, 0))
$$;

ALTER TABLE monitoring.mail_node_checks
    -- The server showed the password hash of our own account, as it would show those
    -- of all accounts to whoever may read them. NULL: it could not be asked.
    ADD COLUMN shows_secrets boolean;

-- For the alarm. While a domain moves, a server shows hashes for moments, so it
-- takes two checks in a row. It ends with a check that finds them masked, and not
-- because the server cannot be asked. NULL: not known.
CREATE FUNCTION monitoring.shows_secrets(node uuid) RETURNS boolean
LANGUAGE sql STABLE AS $$
    SELECT CASE
        WHEN (SELECT count(*) = 2 AND bool_and(k.shows_secrets)
              FROM (SELECT c.shows_secrets FROM monitoring.mail_node_checks c
                    WHERE c.mail_node_id = node AND c.shows_secrets IS NOT NULL
                    ORDER BY c.checked_at DESC LIMIT 2) k) THEN true
        WHEN (SELECT c.shows_secrets IS NOT NULL FROM monitoring.mail_node_checks c
              WHERE c.mail_node_id = node ORDER BY c.checked_at DESC LIMIT 1) THEN false
    END
$$;
