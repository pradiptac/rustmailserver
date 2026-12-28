-- Two more ways on which mail to the sign-in address of somebody in a portal arrives in a mailbox,
-- found by the review of phase 13. The rest is as in 0049.
--   1. A forwarding address or a list sends to an address that nobody has, and the catch-all of
--      that domain takes it.
--   2. A domain in another alphabet. Users of portals have it as they typed it, our domains have
--      it as "xn--...". The database cannot translate, so the same name before the @ is enough,
--      and with a catch-all any name. That refuses a code too often rather than once too few.
-- The version before goes on: it does not know this function.
CREATE OR REPLACE FUNCTION mail.opens_a_portal(of uuid) RETURNS boolean
LANGUAGE sql STABLE SET search_path = pg_catalog, pg_temp AS $$
    WITH RECURSIVE boxes AS (
        SELECT of AS id UNION SELECT mailbox_id FROM mail.mailbox_members WHERE member_id = of),
    own_lists AS (
        SELECT l.forwarder_id AS id FROM mail.list_members l JOIN boxes b ON b.id = l.mailbox_id
        UNION
        SELECT f.id FROM mail.mail_forwarders f JOIN mail.mailboxes m ON m.domain_id = f.domain_id
        WHERE m.id = of AND f.everyone AND f.status = 'active'),
    -- Domains whose unknown names arrive here.
    caught AS (
        SELECT d.id, d.name FROM mail.domains d
        LEFT JOIN mail.domains main ON main.id = d.main_domain_id
        WHERE coalesce(main.catch_all_mailbox_id, d.catch_all_mailbox_id) IN (SELECT id FROM boxes)),
    arrives (address) AS (
        (SELECT a.local_part || '@' || d.name
         FROM mail.addresses a JOIN mail.domains d ON d.id = a.domain_id
         WHERE a.mailbox_id IN (SELECT id FROM boxes)
            OR a.forwarder_id IN (SELECT id FROM own_lists)
         UNION
         SELECT a.local_part || '@' || d.name
         FROM caught c
         JOIN mail.mail_forwarders f ON f.status = 'active'
         CROSS JOIN LATERAL unnest(mail.without_extensions(f.destinations)) destination
         JOIN mail.addresses a ON a.forwarder_id = f.id
         JOIN mail.domains d ON d.id = a.domain_id
         WHERE split_part(destination, '@', 2) = c.name
           AND NOT EXISTS (SELECT 1 FROM mail.addresses known WHERE known.domain_id = c.id
               AND known.local_part = split_part(destination, '@', 1)))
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
        SELECT 1 FROM caught c JOIN identity.users u ON split_part(u.email, '@', 2) = c.name
        WHERE NOT EXISTS (SELECT 1 FROM mail.addresses a WHERE a.domain_id = c.id
              AND a.local_part || '@' || c.name = regexp_replace(u.email, '\+[^@]*@', '@')))
    OR EXISTS (
        SELECT 1 FROM (
            SELECT split_part(address, '@', 1) AS name FROM arrives
            WHERE split_part(address, '@', 2) LIKE '%xn--%'
            UNION ALL
            SELECT NULL FROM caught WHERE name LIKE '%xn--%') n
        JOIN identity.users u
            ON octet_length(split_part(u.email, '@', 2)) <> char_length(split_part(u.email, '@', 2))
            AND (n.name IS NULL
                 OR split_part(split_part(u.email, '@', 1), '+', 1) = n.name))
$$;
