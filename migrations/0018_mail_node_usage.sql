-- What each mail server holds, for its administrators and for choosing one.

CREATE VIEW infrastructure.mail_node_usage WITH (security_invoker = true) AS
SELECT n.id, held.domains, held.mailboxes, held.used_bytes,
       coalesce(held.domains + coming.domains < n.max_domains, true)
           AND coalesce(held.mailboxes + coming.mailboxes < n.max_mailboxes, true)
           AND coalesce(held.used_bytes + coming.used_bytes < n.storage_bytes, true) AS has_room,
       -- 1 is full by the limit that is closest. Without limits always 0.
       coalesce(greatest(held.domains::float8 / nullif(n.max_domains, 0),
                         held.mailboxes::float8 / nullif(n.max_mailboxes, 0),
                         held.used_bytes::float8 / n.storage_bytes), 0) AS load,
       checks.failing
FROM infrastructure.mail_nodes n
CROSS JOIN LATERAL (
    SELECT count(*) AS domains, coalesce(sum(m.mailboxes), 0)::bigint AS mailboxes,
           coalesce(sum(m.used_bytes), 0)::bigint AS used_bytes
    FROM mail.domains d CROSS JOIN LATERAL (
        SELECT count(*) AS mailboxes, sum(b.used_bytes) AS used_bytes
        FROM mail.mailboxes b WHERE b.domain_id = d.id AND b.status <> 'deleted') m
    WHERE d.mail_node_id = n.id AND d.status <> 'deleted') held
-- Places kept for domains that are on their way here.
CROSS JOIN LATERAL (
    SELECT count(*) AS domains, coalesce(sum(m.mailboxes), 0)::bigint AS mailboxes,
           coalesce(sum(m.used_bytes), 0)::bigint AS used_bytes
    FROM infrastructure.mail_moves v
    JOIN mail.domains d ON d.id = v.domain_id
    CROSS JOIN LATERAL (
        SELECT count(*) AS mailboxes, sum(b.used_bytes) AS used_bytes
        FROM mail.mailboxes b WHERE b.domain_id = d.id AND b.status <> 'deleted') m
    WHERE v.target_node_id = n.id AND v.status NOT IN ('finished', 'cancelled')
      AND d.mail_node_id <> n.id AND d.status <> 'deleted') coming
CROSS JOIN LATERAL (
    SELECT count(*) = 3 AND bool_and(NOT c.reachable) AS failing
    FROM (SELECT reachable FROM monitoring.mail_node_checks
          WHERE mail_node_id = n.id ORDER BY checked_at DESC LIMIT 3) c) checks;
