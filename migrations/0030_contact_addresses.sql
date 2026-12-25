-- Every domain has postmaster@ and abuse@, because strangers write there when something
-- is wrong with its mail. The provisioning worker makes them and keeps them at the
-- oldest mailbox, until the customer chooses another destination (then it is no longer
-- automatic) or makes a mailbox, alias or forwarding address of that name.
ALTER TABLE mail.mail_forwarders
    ADD COLUMN automatic boolean NOT NULL DEFAULT false,
    ADD CONSTRAINT only_contacts_are_automatic
        CHECK (NOT automatic OR local_part IN ('postmaster', 'abuse'));

-- What the worker has to change, for one domain or all. `forwarder` is NULL if the
-- address is missing, `destination` if it has to go.
CREATE FUNCTION mail.wrong_contacts(only_domain uuid)
RETURNS TABLE (customer_id uuid, domain_id uuid, local_part text, address text,
               forwarder uuid, destination text)
LANGUAGE sql STABLE AS $$
    SELECT d.customer_id, d.id, contact.name, contact.name || '@' || d.name, f.id, m.address
    FROM mail.domains d
    CROSS JOIN (VALUES ('postmaster'), ('abuse')) contact (name)
    LEFT JOIN mail.addresses a ON a.domain_id = d.id AND a.local_part = contact.name
    LEFT JOIN mail.mail_forwarders f ON f.id = a.forwarder_id
    LEFT JOIN LATERAL (
        SELECT m.local_part || '@' || d.name AS address FROM mail.mailboxes m
        WHERE m.domain_id = d.id AND m.status IN ('provisioning', 'active')
          AND m.purge_at IS NULL AND m.suspension_reason IS DISTINCT FROM 'abuse'
        ORDER BY m.id LIMIT 1) m ON true
    WHERE d.status = 'active' AND d.moving_since IS NULL
      AND (only_domain IS NULL OR d.id = only_domain)
      AND CASE WHEN a.domain_id IS NULL THEN m.address IS NOT NULL
               ELSE f.automatic AND f.status = 'active'
                    AND f.destinations IS DISTINCT FROM ARRAY[m.address] END
$$;
