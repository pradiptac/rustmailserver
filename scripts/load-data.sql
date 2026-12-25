-- A whole platform for scripts/test-load.sh: as many resellers, customers, domains and
-- mailboxes as one machine should carry, with a month of what happens every day and a year
-- of bills. Only for a database that is empty, and never for a real one.
--
--   psql -v part=1 -f scripts/load-data.sql       100 resellers, 100,000 mailboxes
--   psql -v part=0.02 -f scripts/load-data.sql    a small one, for a quick test
--
-- The same every time but for the date, so that two runs can be compared. The books are
-- right, and the last lines check that.
\set ON_ERROR_STOP 1
SET client_min_messages = warning;
SELECT set_config('app.scope', 'system', false) \gset ignored_
SELECT count(*) = 0 AS empty FROM customer.customers \gset
\if :empty
\else
  DO $$ BEGIN RAISE EXCEPTION 'there are customers already'; END $$;
\endif
BEGIN;
SET LOCAL work_mem = '256MB';
SET LOCAL maintenance_work_mem = '512MB';
SET LOCAL synchronous_commit = off;
SELECT setseed(0.42) \gset ignored_

CREATE SCHEMA load;
-- Like uuidv7(), but the same for the same seed: IDs grow with time, as real ones do.
CREATE FUNCTION load.id(at timestamptz, seed text) RETURNS uuid LANGUAGE sql IMMUTABLE AS $$
    SELECT (lpad(to_hex((extract(epoch FROM at) * 1000)::bigint), 12, '0') || '7'
            || substr(md5(seed), 1, 3) || '8' || substr(md5(seed), 4, 15))::uuid
$$;
-- How the mail server writes its numbers, see `id_text` in crates/mail-engine.
CREATE FUNCTION load.engine_id(number bigint) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT string_agg(substr('abcdefghijklmnopqrstuvwxyz792013', ((number >> 5 * d) & 31)::integer + 1, 1), ''
                      ORDER BY d DESC)
    FROM generate_series(0, 12) d WHERE d = 0 OR number >> 5 * d > 0
$$;
CREATE FUNCTION load.pick(words text[], n bigint) RETURNS text LANGUAGE sql IMMUTABLE AS $$
    SELECT words[1 + n % cardinality(words)]
$$;
CREATE TEMP TABLE size AS SELECT
    greatest(6, (100 * :part)::integer) AS resellers,
    greatest(100, (5000 * :part)::integer) AS customers;
CREATE TEMP TABLE words AS SELECT
    '{sunrise,lotus,coastal,himalaya,kaveri,mango,silver,golden,metro,royal,green,blue,bright,modern,united,global,prime,classic,urban,crystal}'::text[] AS first,
    '{textiles,dental,traders,logistics,foods,motors,steel,schools,pharma,travels,builders,exports,jewellers,software,furniture,papers}'::text[] AS second,
    '{priya,arjun,meera,ravi,ananya,kabir,farah,vikram,neha,rahul,divya,sanjay,kiran,isha,rohan,lakshmi,amit,pooja,nikhil,sara}'::text[] AS given,
    '{sharma,rao,nair,das,sen,mehta,siddiqui,patel,singh,gupta,iyer,khan,bose,reddy,joshi,verma,pillai}'::text[] AS family;

-- Mail servers ---------------------------------------------------------------
INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, created_at, region, ipv4,
    max_domains, max_mailboxes, storage_bytes)
SELECT load.id(now() - interval '400 days', 'node' || n), 'node0' || n, 'mx' || n || '.load.test',
       'active', now() - interval '400 days', 'in-west', ('198.51.100.' || n)::inet,
       20000, 200000, 40::bigint << 40
FROM generate_series(1, 2) n
-- The first one is real, and the platform knows it already.
ON CONFLICT (name) DO UPDATE SET status = 'active', created_at = excluded.created_at, ipv4 = excluded.ipv4,
    max_domains = excluded.max_domains, max_mailboxes = excluded.max_mailboxes, storage_bytes = excluded.storage_bytes;
INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, response_ms, queue_length)
SELECT n.id, now() - k * interval '30 seconds', true, 5 + k % 40, k % 200
FROM infrastructure.mail_nodes n, generate_series(1, 2880 * 30) k
ON CONFLICT DO NOTHING;

-- People of the platform, resellers and customers ----------------------------
-- Everybody has the same password: scripts/test-load.py puts a real hash in its place.
INSERT INTO identity.users (id, tenant_kind, email, display_name, status, password_hash, created_at)
SELECT load.id(now() - interval '400 days', 'admin' || n), 'platform', 'admin' || n || '@load.test',
       'Administrator ' || n, 'active', '$load$', now() - interval '400 days'
FROM generate_series(1, 10) n;
INSERT INTO identity.user_roles (user_id, tenant_kind, role)
SELECT id, tenant_kind, 'SUPER_ADMIN' FROM identity.users;
CREATE TEMP TABLE boss AS SELECT load.id(now() - interval '400 days', 'admin1') AS id;

-- The first tenth are masters, the others are below them.
CREATE TEMP TABLE resellers AS
SELECT n, load.id(now() - interval '399 days', 'reseller' || n) AS id, n <= m.masters AS master,
       CASE WHEN n > m.masters THEN (n - 1) % m.masters + 1 END AS parent
FROM size s, LATERAL (SELECT greatest(2, s.resellers / 10) AS masters) m, generate_series(1, s.resellers) n;
INSERT INTO reseller.resellers (id, kind, parent_id, name, created_at, contact_email)
SELECT r.id, CASE WHEN r.master THEN 'master' ELSE 'reseller' END, p.id,
       initcap(load.pick(w.first, r.n)) || ' Hosting ' || r.n, now() - interval '399 days',
       'office@reseller' || r.n || '.test'
FROM resellers r LEFT JOIN resellers p ON p.n = r.parent, words w ORDER BY r.n;

-- Most have a brand, with a logo.
INSERT INTO reseller.brands (reseller_id, name, name_key, color, logo, logo_type, logo_hash)
SELECT r.id, 'Brand ' || r.n, 'brand' || r.n, '#1d4ed8', l.bytes, 'image/png', sha256(l.bytes)
FROM resellers r, LATERAL (SELECT decode(repeat(md5(r.n::text), 1000), 'hex') AS bytes) l WHERE r.n % 3 > 0;
INSERT INTO reseller.subdomains (name, name_key, reseller_id, current)
SELECT 'brand' || r.n, 'brand' || r.n, r.id, true FROM resellers r WHERE r.n % 3 > 0;

-- A tenth of the customers has no reseller, the first master has a third, the last reseller
-- 50, and the rest is spread. The size has nothing to do with the reseller.
CREATE TEMP TABLE customers AS
SELECT c.n, load.id(born, 'customer' || c.n) AS id, born, r.id AS reseller, r.n AS reseller_n, rank,
       CASE WHEN rank <= greatest(1, 0.004 * s.customers) THEN 500 WHEN rank <= 0.044 * s.customers THEN 100
            WHEN rank <= 0.244 * s.customers THEN 35 WHEN rank <= 0.644 * s.customers THEN 14
            WHEN rank <= 0.844 * s.customers THEN 5 WHEN rank <= 0.9 * s.customers THEN 1
            WHEN rank <= 0.944 * s.customers THEN 4 ELSE 3 END AS mailboxes,
       CASE WHEN rank <= 0.044 * s.customers THEN 10 WHEN rank % 100 < 37 THEN 1 ELSE 2 END AS domains,
       CASE WHEN c.n % 100 IN (17, 57) THEN 'closed' WHEN c.n % 100 IN (23, 63) THEN 'suspended'
            ELSE 'active' END AS status
FROM size s CROSS JOIN LATERAL generate_series(1, s.customers) c (n)
CROSS JOIN LATERAL (SELECT c.n::bigint * 7919 % s.customers + 1 AS rank,
    now() - interval '390 days' + c.n * interval '380 days' / s.customers AS born) t
LEFT JOIN resellers r ON r.n = CASE WHEN c.n % 10 = 0 THEN NULL WHEN c.n % 10 < 4 THEN 1
    WHEN (c.n % 10 = 4 AND c.n <= 500) THEN s.resellers ELSE 2 + c.n % (s.resellers - 2) END;
INSERT INTO customer.customers (id, reseller_id, name, status, created_at, contact_email,
    suspension_reason, status_rank, updated_at)
SELECT c.id, c.reseller, initcap(load.pick(w.first, c.n) || ' ' || load.pick(w.second, c.n / 20)) || ' ' || c.n,
       c.status, c.born, 'office@customer' || c.n || '.test',
       CASE WHEN c.status = 'suspended' THEN CASE WHEN c.n % 100 = 23 THEN 'billing' ELSE 'admin' END END,
       CASE WHEN c.status <> 'active' THEN 100 END, c.born
FROM customers c, words w ORDER BY c.n;

-- Two people each.
INSERT INTO identity.users (id, tenant_kind, reseller_id, email, display_name, status, password_hash, created_at)
SELECT load.id(now() - interval '398 days', 'ru' || r.n || p), CASE WHEN r.master THEN 'master' ELSE 'reseller' END,
       r.id, 'user' || p || '@reseller' || r.n || '.test', 'Person ' || p, 'active', '$load$', now() - interval '398 days'
FROM resellers r, generate_series(1, 2) p;
INSERT INTO identity.users (id, tenant_kind, customer_id, email, display_name, status, password_hash, created_at)
SELECT load.id(c.born, 'cu' || c.n || '-' || p), 'customer', c.id, 'user' || p || '@customer' || c.n || '.test',
       initcap(load.pick(w.given, c.n + p)), 'active', '$load$', c.born
FROM customers c, words w, generate_series(1, 2) p ORDER BY c.n;
INSERT INTO identity.user_roles (user_id, tenant_kind, role)
SELECT id, tenant_kind, CASE tenant_kind WHEN 'master' THEN 'MASTER_RESELLER' WHEN 'reseller' THEN 'RESELLER_ADMIN'
           ELSE CASE WHEN email LIKE 'user1@%' THEN 'CUSTOMER_ADMIN' ELSE 'CUSTOMER_STAFF' END END
FROM identity.users WHERE tenant_kind <> 'platform';

-- Domains and mailboxes ------------------------------------------------------
-- The first one is always active, so that the mailboxes have a place.
CREATE TEMP TABLE domains AS
SELECT c.n AS customer_n, c.id AS customer, k, load.id(c.born + k * interval '1 minute', 'domain' || c.n || '-' || k) AS id,
       load.pick(w.first, c.n) || '-' || load.pick(w.second, c.n / 20) || '-' || c.n
           || CASE WHEN k > 1 THEN '-' || k ELSE '' END || '.example' AS name,
       CASE WHEN k > 1 AND (c.n + k) % 25 = 0 THEN 'pending' ELSE 'active' END AS status,
       c.born, CASE WHEN c.n % 5 = 0 THEN 2 ELSE 1 END AS node,
       row_number() OVER (ORDER BY c.n, k) AS number
FROM customers c, words w, LATERAL generate_series(1, c.domains) k;
INSERT INTO mail.domains (id, customer_id, name, status, created_at, verified_at, mail_node_id, engine_id,
    next_run_at, sending_since, mailboxes_compared_at, mail_code)
SELECT d.id, d.customer, d.name, d.status, d.born, CASE WHEN d.status = 'active' THEN d.born END,
       CASE WHEN d.status = 'active' THEN n.id END,
       CASE WHEN d.status = 'active' THEN load.engine_id(d.number) END,
       now() + interval '1 hour' + (d.number % 23) * interval '1 hour',
       CASE WHEN d.status = 'active' THEN d.born END, now() - (d.number % 20) * interval '1 hour',
       substr(md5('code' || d.number), 1, 10)
FROM domains d JOIN infrastructure.mail_nodes n ON n.name = 'node0' || d.node ORDER BY d.number;
INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value, state, found, checked_at)
SELECT d.id, d.customer, r.purpose, r.host || d.name, r.value || substr(md5(r.purpose || r.host || d.number), 1, 30),
       CASE WHEN d.status = 'pending' THEN 'missing' WHEN d.number % 20 = 0 AND r.purpose IN ('spf', 'dmarc')
            THEN 'incorrect' ELSE 'verified' END, '{}', now() - (d.number % 24) * interval '1 hour'
FROM domains d, (VALUES ('ownership', '_mail-verify.', 'mail-verify='), ('mx', '', '10 mx.'), ('spf', '', 'v=spf1 '),
    ('dkim', 'v1._domainkey.', 'v=DKIM1; k=ed25519; p='), ('dkim', 'v2._domainkey.', 'v=DKIM1; k=rsa; p='),
    ('dmarc', '_dmarc.', 'v=DMARC1; p=quarantine; rua=')) r (purpose, host, value)
WHERE d.status = 'active' OR r.purpose = 'ownership' ORDER BY d.number;
INSERT INTO mail.program_dns_records (domain_id, customer_id, name, value, state, checked_at)
SELECT d.id, d.customer, r.host || d.name, '0 1 443 mx.load.test', CASE WHEN d.number % 3 = 0 THEN 'missing' ELSE 'verified' END, now()
FROM domains d, unnest('{_imaps._tcp.,_submissions._tcp.,_submission._tcp.}'::text[]) r (host) WHERE d.status = 'active';

-- Some more that were deleted some time ago. `kind`: how much somebody uses it.
CREATE TEMP TABLE mailboxes AS
SELECT number, customer, customer_n, domain, domain_name, born, gone,
       load.id(born, 'mailbox' || number) AS id,
       load.pick(w.given, number * 31) || '.' || load.pick(w.family, number) || '-' || number AS local_part,
       CASE WHEN gone THEN 0 WHEN number % 20 < 4 THEN 0 WHEN number % 20 < 14 THEN 1 WHEN number % 20 < 19 THEN 2 ELSE 3 END AS kind
FROM words w, (
    SELECT row_number() OVER (ORDER BY c.n, m.k) AS number, c.id AS customer, c.n AS customer_n, d.id AS domain,
           d.name AS domain_name, c.born + (m.k % 60) * interval '1 hour' AS born, m.k > c.mailboxes AS gone
    FROM customers c CROSS JOIN LATERAL generate_series(1, c.mailboxes + (c.mailboxes + c.n % 20) / 20) m (k)
    -- Two thirds are in the first domain, the rest is spread over those that are active.
    JOIN domains d ON d.customer_n = c.n
        AND d.k = CASE WHEN m.k % 3 = 0 AND (c.n + 1 + m.k % c.domains) % 25 <> 0 THEN 1 + m.k % c.domains ELSE 1 END) t;
SET LOCAL session_replication_role = replica; -- the checks come at the end, and faster
INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, display_name, quota_bytes, status, created_at,
    deleted_at, engine_id, revision, applied_revision, used_bytes, checked_at, next_run_at, two_step, credentials,
    suspension_reason, suspension_rank, purge_at, password_changed_at)
SELECT m.id, m.customer, m.domain, m.local_part, initcap(replace(split_part(m.local_part, '-', 1), '.', ' ')),
       (ARRAY[1, 2, 5, 10])[1 + m.number % 4] * (1::bigint << 30),
       CASE WHEN m.gone THEN 'deleted' ELSE 'active' END, m.born,
       CASE WHEN m.gone THEN greatest(m.born, now() - (m.number % 300) * interval '1 day') END,
       load.engine_id(1000 + m.number), 1, 1,
       (random() ^ 3 * (ARRAY[1, 2, 5, 10])[1 + m.number % 4] * (1::bigint << 30))::bigint,
       now() - random() * interval '1 day', now() + interval '1 hour' + random() * interval '1 day',
       m.number % 9 = 0, CASE WHEN m.number % 6 = 0 THEN '[{"id": "a", "description": "Phone", "created_at": "2026-01-01T00:00:00Z"}]' ELSE '[]' END::jsonb,
       CASE WHEN NOT m.gone AND m.number % 100 = 7 THEN 'admin' END, CASE WHEN NOT m.gone AND m.number % 100 = 7 THEN 50 END,
       CASE WHEN NOT m.gone AND m.number % 100 = 8 THEN now() + (m.number % 29 + 1) * interval '1 day' END, m.born
FROM mailboxes m ORDER BY m.number;
INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id, alias, id)
SELECT m.domain, m.local_part, m.customer, m.id, false, load.id(m.born, 'address' || m.number)
FROM mailboxes m WHERE NOT m.gone ORDER BY m.number;
INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id, alias, id)
SELECT m.domain, 'info-' || m.number, m.customer, m.id, true, load.id(m.born, 'alias' || m.number)
FROM mailboxes m WHERE NOT m.gone AND m.number % 5 < 2 ORDER BY m.number;
-- `postmaster` and `abuse`, and one of the customer's own in every second domain.
CREATE TEMP TABLE forwarders AS
SELECT d.customer, d.id AS domain, a.name AS local_part, load.id(d.born, a.name || d.number) AS id, d.born,
       a.name IN ('postmaster', 'abuse') AS automatic, d.number,
       coalesce(m.local_part || '@' || d.name, 'office@elsewhere.example') AS to_address
FROM domains d CROSS JOIN unnest('{postmaster,abuse,team}'::text[]) a (name)
LEFT JOIN LATERAL (SELECT b.local_part FROM mail.mailboxes b WHERE b.domain_id = d.id AND b.status = 'active'
                   AND b.purge_at IS NULL ORDER BY b.id LIMIT 1) m ON true
WHERE d.status = 'active' AND CASE a.name WHEN 'team' THEN d.number % 2 = 0 ELSE m.local_part IS NOT NULL END;
INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, created_at, engine_id,
    on_server, applied_revision, next_run_at, automatic)
SELECT id, customer, domain, local_part, ARRAY[to_address], born, load.engine_id(number * 4 + length(local_part) % 4), true, 1,
       now() + interval '1 hour' + random() * interval '1 day', automatic FROM forwarders ORDER BY number;
INSERT INTO mail.addresses (domain_id, local_part, customer_id, forwarder_id, id)
SELECT domain, local_part, customer, id, load.id(born, 'fa' || local_part || number) FROM forwarders;

-- What happens every day -----------------------------------------------------
INSERT INTO mail.mailbox_usage_snapshots (mailbox_id, customer_id, day, used_bytes, quota_bytes)
SELECT m.id, m.customer_id, billing.today() - day, m.used_bytes * (100 - day) / 100, m.quota_bytes
FROM generate_series(29, 0, -1) day, mail.mailboxes m WHERE m.status = 'active';
INSERT INTO tenant.usage_daily (customer_id, day, domains, mailboxes, storage_used_bytes, storage_booked_bytes, messages_sent)
SELECT c.id, billing.today() - day, c.domains, c.mailboxes, c.mailboxes * 300000000::bigint, c.mailboxes * 4000000000::bigint,
       CASE WHEN day BETWEEN 2 AND 29 THEN c.mailboxes * 3 END
FROM generate_series(400, 1, -1) day, customers c
WHERE c.status <> 'closed' AND c.born < now() - day * interval '1 day';

-- A row for each hour in which somebody signs in or sends: none, 2, 5 or 12 on a day.
INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour, messages, recipients, outside, refused, sign_ins, failed_sign_ins)
SELECT m.id, m.customer, date_trunc('hour', now(), 'UTC') - make_interval(hours => day * 24 + h.hour),
       (m.number + h.hour) % 3, (m.number + h.hour) % 3 * 2, (m.number + h.hour) % 3, 0, 1 + h.hour % 4,
       CASE WHEN (m.number + day) % 50 = 0 THEN 1 ELSE 0 END
FROM generate_series(29, 0, -1) day, mailboxes m,
     LATERAL (SELECT ((m.number + k * 7) % 24)::integer AS hour FROM generate_series(1, (ARRAY[2, 5, 12])[m.kind]) k) h
WHERE m.kind > 0;
INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, sign_ins, last_at)
SELECT m.id, m.customer, ((now() AT TIME ZONE 'UTC')::date - day),
       ('10.' || (m.number / 250 + k) % 250 || '.' || (m.number + k * 50) % 250 || '.0/24')::cidr, 5,
       greatest((((now() AT TIME ZONE 'UTC')::date - day)::timestamp AT TIME ZONE 'UTC'),
                now() - day * interval '1 day' - (m.number % 700) * interval '1 minute')
FROM generate_series(29, 0, -1) day, mailboxes m, generate_series(1, 3) k WHERE k <= m.kind AND (k = 1 OR (m.number + day) % 2 = 0);
-- Some look stolen, and each in another way. The last ones only a little.
UPDATE abuse.sending_counts s SET messages = 400, recipients = CASE WHEN n % 3 = 0 THEN 1200 ELSE 350 END, outside = 340,
    refused = CASE WHEN n % 3 = 1 THEN 180 ELSE 0 END, limited = CASE WHEN n % 3 = 2 THEN 5 ELSE 0 END
FROM (SELECT id, row_number() OVER (ORDER BY number) AS n FROM mailboxes WHERE kind = 3 AND number % 40 = 19) m
WHERE m.n <= 30 AND s.mailbox_id = m.id AND s.hour > now() - interval '12 hours';
INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, sign_ins, last_at)
SELECT m.id, m.customer, (now() AT TIME ZONE 'UTC')::date, ('172.16.' || k || '.0/24')::cidr, 1, now() - k * interval '1 minute'
FROM (SELECT * FROM mailboxes WHERE kind = 2 ORDER BY number LIMIT 10) m, generate_series(1, 40) k;
-- Old cases, most of them closed.
INSERT INTO abuse.cases (id, customer_id, mailbox_id, kind, severity, state, signs, opened_at, updated_at, closed_at)
SELECT load.id(at, 'case' || n), m.customer, m.id, 'sending', 'low', 'closed', '{"refused_recipients": 60}', at, at, at + interval '1 day'
FROM (SELECT number AS n, id, customer, now() - (number % 380 + 3) * interval '1 day' AS at FROM mailboxes WHERE number % 50 = 1) m;
INSERT INTO abuse.case_events (id, case_id, customer_id, at, kind, signs)
SELECT load.id(c.opened_at, 'e' || k || c.id), c.id, c.customer_id, c.opened_at + k * interval '1 hour',
       (ARRAY['opened', 'sign', 'closed'])[k], c.signs FROM abuse.cases c, generate_series(1, 3) k;
INSERT INTO abuse.seen (mail_node_id, id, forget_at)
SELECT n.id, 'aaaa' || md5(k::text) || '/auth.success', now() + random() * interval '1 day' - interval '1 hour'
FROM size s, infrastructure.mail_nodes n, generate_series(1, s.customers * 100) k ORDER BY k;
INSERT INTO abuse.connections (mail_node_id, span_id, mailbox_id, forget_at)
SELECT n.id, m.number + k * 1000000, m.id, now() + random() * interval '1 day'
FROM mailboxes m, generate_series(1, 2) k, infrastructure.mail_nodes n WHERE n.name = 'node01' AND m.kind > 0;
INSERT INTO abuse.queued (mail_node_id, queue_id, mailbox_id, forget_at)
SELECT n.id, load.engine_id(m.number * 10 + k), m.id, now() + random() * interval '4 days'
FROM mailboxes m, generate_series(1, 6) k, infrastructure.mail_nodes n WHERE n.name = 'node01' AND m.kind > 0;
INSERT INTO abuse.event_sources (mail_node_id, last_at) SELECT id, now() FROM infrastructure.mail_nodes ON CONFLICT DO NOTHING;
INSERT INTO abuse.dmarc_days (domain_id, customer_id, day, ours, others, others_failed)
SELECT d.id, d.customer, current_date - day, 100, 3, 3 FROM generate_series(89, 0, -1) day, domains d WHERE d.status = 'active';
INSERT INTO abuse.blocklist_states (id, mail_node_id, address, list, state)
SELECT load.id(now(), n.name || l), n.id, n.ipv4, l, 'clean' FROM infrastructure.mail_nodes n, unnest('{zen,bcl,score}'::text[]) l
ON CONFLICT DO NOTHING;

-- People who sign in to the portals: a year of history, a month of sessions.
CREATE TEMP TABLE people AS SELECT row_number() OVER (ORDER BY id) AS n, id, customer_id, reseller_id FROM identity.users;
INSERT INTO identity.login_history (id, user_id, outcome, ip, user_agent, created_at)
SELECT load.id(at, 'l' || p.n || '-' || k), p.id, CASE WHEN (p.n + k) % 15 = 0 THEN 'wrong_password' ELSE 'success' END,
       ('203.0.113.' || p.n % 250)::inet, 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/140.0', at
FROM generate_series(364, 0, -7) k, people p, LATERAL (SELECT now() - k * interval '1 day' - (p.n % 5000) * interval '10 seconds' AS at) t;
INSERT INTO identity.user_sessions (id, user_id, stage, ip, user_agent, created_at, last_seen_at, expires_at, revoked_at, revoke_reason)
SELECT load.id(at, 's' || p.n || '-' || k), p.id, 'active', ('203.0.113.' || p.n % 250)::inet, 'Mozilla/5.0 Chrome/140.0',
       at, at, at + interval '12 hours', CASE WHEN p.n % 3 = 0 THEN at + interval '1 hour' END, CASE WHEN p.n % 3 = 0 THEN 'sign_out' END
FROM generate_series(6, 0, -1) k, people p, LATERAL (SELECT now() - k * interval '1 day' - (p.n % 5000) * interval '10 seconds' AS at) t;
INSERT INTO identity.refresh_tokens (token_hash, session_id, created_at, expires_at, used_at)
SELECT sha256((s.id::text || k)::bytea), s.id, s.created_at, s.expires_at, CASE WHEN k < 4 THEN s.created_at + k * interval '10 minutes' END
FROM identity.user_sessions s, generate_series(1, 4) k;
INSERT INTO identity.outgoing_emails (id, kind, user_id, status, attempts, created_at, finished_at, next_attempt_at)
SELECT load.id(at, 'o' || p.n || '-' || k), 'message', p.id, CASE WHEN (p.n + k) % 500 = 0 THEN 'failed' ELSE 'done' END, 1, at, at + interval '3 seconds', at
FROM generate_series(360, 0, -12) k, people p, LATERAL (SELECT now() - k * interval '1 day' - (p.n % 5000) * interval '10 seconds' AS at) t;
INSERT INTO audit.audit_logs (id, created_at, category, action, actor_user_id, resource_type, resource_id, reseller_id, customer_id, ip, request_id, detail)
SELECT load.id(at, 'a' || p.n || '-' || k), at, CASE WHEN k % 2 = 0 THEN 'security' ELSE 'admin' END,
       (ARRAY['session.signed_in', 'mailbox.changed', 'session.signed_out', 'domain.added', 'customer.changed'])[1 + k % 5], p.id,
       'user', p.id, p.reseller_id, p.customer_id, ('203.0.113.' || p.n % 250)::inet, md5(p.n::text || k), '{"name": "Load test"}'
FROM generate_series(364, 0, -6) k, people p, LATERAL (SELECT now() - k * interval '1 day' - (p.n % 5000) * interval '10 seconds' AS at) t;

-- Plans, subscriptions and money ---------------------------------------------
-- Prices are in whole rupees, so that 9 % of each is a whole number of paise.
CREATE TEMP TABLE plans (n integer, name text, mailboxes integer, platform_price bigint, master_price bigint, own_price bigint);
INSERT INTO plans VALUES (1, 'Starter', 5, 200, 250, 300), (2, 'Business', 50, 1000, 1250, 1500),
    (3, 'Company', 150, 3000, 3700, 4500), (4, 'Enterprise', 600, 9000, 11000, 13500);
INSERT INTO billing.plans (id, name, mailboxes, storage_bytes, domains, forwarders, aliases, api_access, created_at)
SELECT load.id(now() - interval '397 days', 'plan' || n), name, mailboxes, mailboxes * (10::bigint << 30) / 6, 20, 20, 20, true, now() - interval '397 days'
FROM plans;
INSERT INTO billing.prices (id, plan_id, "interval", seller_id, base_minor, extra_mailbox_minor, created_by, created_at)
SELECT load.id(now() - interval '397 days', 'price' || p.n || coalesce(r.n, 0)), load.id(now() - interval '397 days', 'plan' || p.n), 'month', r.id,
       100 * CASE WHEN r.id IS NULL THEN platform_price WHEN r.master THEN master_price ELSE own_price END, 1000, boss.id, now() - interval '397 days'
FROM plans p CROSS JOIN boss CROSS JOIN (SELECT n, id, master FROM resellers UNION ALL SELECT NULL, NULL, NULL) r;
INSERT INTO billing.tax_settings (id, valid_from, legal_name, address, state_code, gstin, sac, rate_bp, receipt_vouchers, created_by)
SELECT load.id(now() - interval '400 days', 'tax'), billing.today() - 400, 'Load Test Private Limited', '4 Park Street, Kolkata 700016', '19',
       '19AAACD1234E1Z6', '998315', 1800, true, id FROM boss;
CREATE TEMP TABLE profiles AS
SELECT load.id(now() - interval '396 days', 'profile' || id) AS id, reseller, customer, name, state,
       jsonb_build_object('legal_name', name, 'address', '1 Main Road', 'state_code', state, 'gstin', NULL) AS party
FROM (SELECT id, id AS reseller, NULL::uuid AS customer, 'Reseller ' || n AS name, CASE WHEN n % 2 = 0 THEN '19' ELSE '29' END AS state FROM resellers
      UNION ALL SELECT id, NULL, id, 'Customer ' || n, CASE WHEN n % 3 = 0 THEN '19' ELSE '27' END FROM customers WHERE reseller IS NULL) b;
INSERT INTO billing.profiles (id, reseller_id, customer_id, legal_name, address, state_code) SELECT id, reseller, customer, name, '1 Main Road', state FROM profiles;
INSERT INTO billing.profile_versions (profile_id, legal_name, address, state_code) SELECT id, name, '1 Main Road', state FROM profiles;

CREATE TEMP TABLE subscriptions AS
SELECT c.n, load.id(c.born + interval '1 hour', 'sub' || c.n) AS id, c.id AS customer, c.reseller, c.reseller_n, c.status,
       (c.born AT TIME ZONE 'Asia/Kolkata')::date AS first_day,
       (SELECT min(p.n) FROM plans p WHERE p.mailboxes >= c.mailboxes) AS plan,
       (SELECT max(k) FROM generate_series(0, 14) k
        WHERE ((c.born AT TIME ZONE 'Asia/Kolkata')::date + k * interval '1 month')::date <= billing.today()) AS last_period
FROM customers c;
INSERT INTO billing.subscriptions (id, customer_id, plan_id, "interval", status, period_start, period_end, anchor_day,
    sale_base_minor, sale_extra_mailbox_minor, created_at, ended_at, next_run_at, version)
SELECT s.id, s.customer, load.id(now() - interval '397 days', 'plan' || s.plan), 'month', CASE WHEN s.status = 'closed' THEN 'ended' ELSE 'active' END,
       (s.first_day + s.last_period * interval '1 month')::date, (s.first_day + (s.last_period + 1) * interval '1 month')::date,
       extract(day FROM s.first_day), p.own_price * 100, 1000, s.first_day, CASE WHEN s.status = 'closed' THEN now() - interval '1 day' END,
       ((s.first_day + (s.last_period + 1) * interval '1 month')::timestamp AT TIME ZONE 'Asia/Kolkata'), 1 + s.last_period
FROM subscriptions s JOIN plans p ON p.n = s.plan ORDER BY s.n;
UPDATE billing.subscriptions SET notices = ARRAY['ending'] WHERE period_end <= billing.today() + 7;
-- The chain above each customer: reseller, its master, the platform.
CREATE TEMP TABLE links AS
SELECT s.n, s.id AS subscription, 0 AS level, m.id AS seller, r.id AS buyer, NULL::uuid AS buyer_customer,
       100 * CASE WHEN r.master THEN p.platform_price ELSE p.master_price END AS net, r.master AS taxed, r.n AS buyer_n
FROM subscriptions s JOIN plans p ON p.n = s.plan JOIN resellers r ON r.n = s.reseller_n LEFT JOIN resellers m ON m.n = r.parent
UNION ALL
SELECT s.n, s.id, 1, NULL, m.id, NULL, 100 * p.platform_price, true, m.n
FROM subscriptions s JOIN plans p ON p.n = s.plan JOIN resellers r ON r.n = s.reseller_n JOIN resellers m ON m.n = r.parent
UNION ALL
SELECT s.n, s.id, 0, NULL, NULL, s.customer, 100 * p.platform_price, true, NULL
FROM subscriptions s JOIN plans p ON p.n = s.plan WHERE s.reseller IS NULL;
INSERT INTO billing.subscription_prices (subscription_id, level, seller_id, buyer_reseller_id, buyer_customer_id, base_minor, extra_mailbox_minor)
SELECT subscription, level, seller, buyer, buyer_customer, net, 1000 FROM links;
CREATE TEMP TABLE charges AS
SELECT load.id(at, 'charge' || l.n || '-' || l.level || '-' || k) AS id, at, l.*, k,
       (s.first_day + k * interval '1 month')::date AS period_start, (s.first_day + (k + 1) * interval '1 month')::date AS period_end,
       CASE WHEN l.taxed THEN pr.state END AS buyer_state, coalesce(l.taxed AND pr.state = '19', false) AS same_state,
       date_trunc('month', at AT TIME ZONE 'Asia/Kolkata')::date AS month
FROM links l JOIN subscriptions s ON s.n = l.n JOIN profiles pr ON pr.reseller = l.buyer OR pr.customer = l.buyer_customer,
     LATERAL generate_series(0, s.last_period) k,
     LATERAL (SELECT least(now() - interval '1 minute', ((s.first_day + k * interval '1 month')::timestamp + interval '2 hours' + s.n * interval '1 second')
                                AT TIME ZONE 'Asia/Kolkata') AS at) t;
INSERT INTO billing.charges (id, created_at, subscription_id, seller_id, buyer_reseller_id, buyer_customer_id, kind, reference, description,
    period_start, period_end, net_minor, tax_rate_bp, cgst_minor, sgst_minor, igst_minor, total_minor, sac, seller_state, buyer_state)
SELECT id, at, subscription, seller, buyer, buyer_customer, CASE WHEN k = 0 THEN 'start' ELSE 'renewal' END,
       CASE WHEN k = 0 THEN 'start:' ELSE 'renewal:' END || period_start, 'Mail for customer ' || n, period_start, period_end, net,
       CASE WHEN taxed THEN 1800 ELSE 0 END, CASE WHEN same_state THEN net * 9 / 100 ELSE 0 END, CASE WHEN same_state THEN net * 9 / 100 ELSE 0 END,
       CASE WHEN taxed AND NOT same_state THEN net * 18 / 100 ELSE 0 END, CASE WHEN taxed THEN net * 118 / 100 ELSE net END,
       CASE WHEN taxed THEN '998315' END, CASE WHEN taxed THEN '19' END, buyer_state
FROM charges ORDER BY at, n, level;

-- Each month a reseller pays in what the month costs, before the first charge.
CREATE TEMP TABLE entries AS
SELECT load.id(at, 'top-up' || c.buyer_n || c.month) AS id, c.buyer AS reseller, at, 'manual_payment' AS kind, c.total AS amount,
       'NEFT ' || c.month AS reference, 'Bank transfer' AS description, c.month
FROM (SELECT buyer, buyer_n, month, sum(CASE WHEN taxed THEN net * 118 / 100 ELSE net END)::bigint AS total
      FROM charges WHERE buyer IS NOT NULL GROUP BY 1, 2, 3) c,
     LATERAL (SELECT (c.month::timestamp + interval '1 minute') AT TIME ZONE 'Asia/Kolkata' AS at) t
UNION ALL
SELECT load.id(at, 'entry' || id), buyer, at, 'charge', -CASE WHEN taxed THEN net * 118 / 100 ELSE net END, id::text, 'Mail for customer ' || n, month
FROM charges WHERE buyer IS NOT NULL;
INSERT INTO reseller.wallet_ledger (id, sequence, reseller_id, kind, credit_minor, debit_minor, balance_before_minor, balance_after_minor,
    reference, description, created_at)
SELECT id, row_number() OVER w, reseller, kind, greatest(amount, 0), greatest(-amount, 0),
       sum(amount) OVER w - amount, sum(amount) OVER w, reference, description, at
FROM entries WINDOW w AS (PARTITION BY reseller ORDER BY at, id) ORDER BY at, id;
UPDATE reseller.reseller_wallets w SET balance_minor = l.total, credit_limit_minor = 100000000
FROM (SELECT reseller_id, sum(credit_minor - debit_minor) AS total FROM reseller.wallet_ledger GROUP BY 1) l WHERE l.reseller_id = w.reseller_id;

-- Whoever buys from the platform directly gets documents: a voucher for each payment of a master,
-- an invoice for each month that is over, and for customers one for each payment. Those of
-- the last month are still to be written.
CREATE TEMP TABLE documents AS
SELECT load.id(at, 'doc' || kind || key) AS id, *, row_number() OVER (PARTITION BY kind, year ORDER BY at, key) AS count
FROM (SELECT t.*, extract(year FROM t.issued_on - interval '3 months')::integer AS year FROM (
    SELECT 'receipt_voucher' AS kind, e.reseller, NULL::uuid AS customer, e.at, (e.at AT TIME ZONE 'Asia/Kolkata')::date AS issued_on,
           e.amount * 100 / 118 AS net, e.amount AS total, e.id AS entry, NULL::uuid AS charge, NULL::date AS month, e.reseller::text || e.month AS key
    FROM entries e JOIN resellers r ON r.id = e.reseller AND r.master WHERE e.kind = 'manual_payment'
    UNION ALL
    SELECT 'invoice', c.buyer, NULL, ((c.month + interval '1 month')::timestamp + interval '1 hour') AT TIME ZONE 'Asia/Kolkata',
           (c.month + interval '1 month')::date, sum(c.net), sum(c.net) * 118 / 100, NULL, NULL, c.month, c.buyer::text || c.month
    FROM charges c WHERE c.buyer IS NOT NULL AND c.taxed AND c.month < date_trunc('month', billing.today()) - interval '1 month' GROUP BY c.buyer, c.month
    UNION ALL
    SELECT 'invoice', NULL, c.buyer_customer, c.at, (c.at AT TIME ZONE 'Asia/Kolkata')::date, c.net, c.net * 118 / 100, NULL, c.id, NULL, c.id::text
    FROM charges c WHERE c.buyer_customer IS NOT NULL) t) u;
INSERT INTO billing.payment_requests (id, buyer_customer_id, purpose, subscription_id, subscription_version, plan_id, "interval", extra_mailboxes,
    description, amount_minor, status, provider_ref, expires_at, created_at, paid_at)
SELECT load.id(c.at, 'request' || c.id), c.buyer_customer, CASE WHEN c.k = 0 THEN 'start' ELSE 'renewal' END, c.subscription, c.k,
       load.id(now() - interval '397 days', 'plan' || s.plan), 'month', 0, 'Mail', c.net * 118 / 100, 'paid', 'plink_' || substr(md5(c.id::text), 1, 14),
       c.at + interval '7 days', c.at, c.at
FROM charges c JOIN subscriptions s ON s.n = c.n WHERE c.buyer_customer IS NOT NULL;
INSERT INTO billing.payments (id, provider, provider_payment_id, request_id, buyer_customer_id, amount_minor, currency, outcome, created_at)
SELECT load.id(c.at, 'payment' || c.id), 'razorpay', 'pay_' || substr(md5(c.id::text), 1, 14), load.id(c.at, 'request' || c.id), c.buyer_customer,
       c.net * 118 / 100, 'INR', 'applied', c.at FROM charges c WHERE c.buyer_customer IS NOT NULL;
INSERT INTO billing.payment_webhooks (id, provider, event_id, event, body, received_at, processed_at)
SELECT load.id(c.at, 'hook' || c.id), 'razorpay', md5(c.id::text), 'payment_link.paid', jsonb_build_object('email', 'someone@example.com', 'filler', repeat(md5(c.id::text), 30)), c.at, c.at
FROM charges c WHERE c.buyer_customer IS NOT NULL;
INSERT INTO billing.documents (id, kind, number, issued_on, buyer_reseller_id, buyer_customer_id, seller, buyer, place_of_supply, net_minor, cgst_minor,
    sgst_minor, igst_minor, total_minor, payment_id, ledger_entry_id, month, created_at)
SELECT d.id, d.kind, CASE d.kind WHEN 'invoice' THEN 'INV' ELSE 'RCV' END || '/' || lpad((d.year % 100)::text, 2, '0') || '-' || lpad(((d.year + 1) % 100)::text, 2, '0')
           || '/' || lpad(d.count::text, 6, '0'), d.issued_on, d.reseller, d.customer,
       jsonb_build_object('legal_name', 'Load Test Private Limited', 'address', '4 Park Street, Kolkata 700016', 'state_code', '19', 'gstin', '19AAACD1234E1Z6'),
       p.party, p.state, d.net, CASE WHEN p.state = '19' THEN (d.total - d.net) / 2 ELSE 0 END, CASE WHEN p.state = '19' THEN (d.total - d.net) / 2 ELSE 0 END,
       CASE WHEN p.state = '19' THEN 0 ELSE d.total - d.net END, d.total, CASE WHEN d.charge IS NOT NULL THEN load.id(d.at, 'payment' || d.charge) END, d.entry, d.month, d.at
FROM documents d JOIN profiles p ON p.reseller = d.reseller OR p.customer = d.customer ORDER BY d.at;
INSERT INTO billing.number_series (kind, fiscal_year, last_number) SELECT kind, year, max(count) FROM documents GROUP BY 1, 2;
INSERT INTO billing.document_items (document_id, position, charge_id, description, sac, tax_rate_bp, net_minor, cgst_minor, sgst_minor, igst_minor)
SELECT d.id, row_number() OVER (PARTITION BY d.id ORDER BY c.id), c.id, 'Mail for customer ' || c.n, '998315', 1800, c.net,
       CASE WHEN c.same_state THEN c.net * 9 / 100 ELSE 0 END, CASE WHEN c.same_state THEN c.net * 9 / 100 ELSE 0 END, CASE WHEN c.same_state THEN 0 ELSE c.net * 18 / 100 END
FROM documents d JOIN charges c ON c.id = d.charge OR (d.reseller = c.buyer AND c.taxed AND c.month = d.month) WHERE d.kind = 'invoice';
INSERT INTO billing.document_items (document_id, position, description, sac, tax_rate_bp, net_minor, cgst_minor, sgst_minor, igst_minor)
SELECT id, 1, 'Advance', '998315', 1800, net_minor, cgst_minor, sgst_minor, igst_minor FROM billing.documents WHERE kind = 'receipt_voucher';
-- What was paid in for a month is what its invoice uses up.
INSERT INTO billing.document_advances (document_id, voucher_id, amount_minor)
SELECT i.id, v.id, i.total FROM documents i JOIN entries e ON e.reseller = i.reseller AND e.month = i.month AND e.kind = 'manual_payment'
JOIN documents v ON v.entry = e.id WHERE i.kind = 'invoice';
-- As long as real ones, and as little to compress.
INSERT INTO billing.document_files (document_id, bytes) SELECT id, decode((SELECT string_agg(md5(d.id::text || k), '') FROM generate_series(1, 600) k), 'hex') FROM documents d;
INSERT INTO billing.document_file_work (document_id, done_at) SELECT id, at FROM documents;
SET LOCAL session_replication_role = origin;
DROP SCHEMA load CASCADE;
COMMIT;

-- Whether it could be a real platform ----------------------------------------
ANALYZE;
\echo checking
DO $$
DECLARE
    key record;
    missing bigint;
BEGIN
    -- The insertions above did not look at foreign keys.
    FOR key IN SELECT c.conname, c.conrelid::regclass AS child, c.confrelid::regclass AS parent,
            (SELECT string_agg(format('a.%I = b.%I', x.attname, y.attname), ' AND ') FROM unnest(c.conkey, c.confkey) AS k (own, other)
             JOIN pg_attribute x ON x.attrelid = c.conrelid AND x.attnum = k.own JOIN pg_attribute y ON y.attrelid = c.confrelid AND y.attnum = k.other) AS joined,
            (SELECT string_agg(format('a.%I IS NOT NULL', x.attname), ' AND ') FROM unnest(c.conkey) AS k (own)
             JOIN pg_attribute x ON x.attrelid = c.conrelid AND x.attnum = k.own) AS filled
        FROM pg_constraint c WHERE c.contype = 'f' LOOP
        EXECUTE format('SELECT count(*) FROM %s a WHERE %s AND NOT EXISTS (SELECT 1 FROM %s b WHERE %s)', key.child, key.filled, key.parent, key.joined) INTO missing;
        IF missing > 0 THEN RAISE EXCEPTION '% rows of % break %', missing, key.child, key.conname; END IF;
    END LOOP;
    SELECT count(*) INTO missing FROM reseller.reseller_wallets w
    WHERE w.balance_minor <> (SELECT coalesce(sum(credit_minor - debit_minor), 0) FROM reseller.wallet_ledger l WHERE l.reseller_id = w.reseller_id);
    IF missing > 0 THEN RAISE EXCEPTION '% wallets differ from their ledger', missing; END IF;
    SELECT count(*) INTO missing FROM (SELECT balance_before_minor AS before, lag(balance_after_minor, 1, 0) OVER (PARTITION BY reseller_id ORDER BY sequence) AS wanted
                                       FROM reseller.wallet_ledger) l WHERE before <> wanted;
    IF missing > 0 THEN RAISE EXCEPTION '% ledger entries do not follow each other', missing; END IF;
    SELECT count(*) INTO missing FROM reseller.wallet_ledger WHERE balance_after_minor < 0;
    IF missing > 0 THEN RAISE EXCEPTION '% entries leave a wallet below zero', missing; END IF;
    SELECT count(*) INTO missing FROM billing.documents d JOIN LATERAL (SELECT sum(net_minor) AS net, sum(cgst_minor) AS cgst, sum(igst_minor) AS igst
        FROM billing.document_items i WHERE i.document_id = d.id) i ON true WHERE (d.net_minor, d.cgst_minor, d.igst_minor) IS DISTINCT FROM (i.net, i.cgst, i.igst);
    IF missing > 0 THEN RAISE EXCEPTION '% documents differ from their lines', missing; END IF;
    SELECT count(*) INTO missing FROM mail.wrong_contacts(NULL);
    IF missing > 0 THEN RAISE EXCEPTION '% contact addresses are wrong', missing; END IF;
END
$$;
VACUUM (ANALYZE);
SELECT 'resellers' AS what, count(*) AS rows FROM reseller.resellers
UNION ALL SELECT 'customers', count(*) FROM customer.customers
UNION ALL SELECT 'domains', count(*) FROM mail.domains
UNION ALL SELECT 'mailboxes', count(*) FROM mail.mailboxes WHERE status <> 'deleted'
UNION ALL SELECT 'hours of sending', count(*) FROM abuse.sending_counts
UNION ALL SELECT 'networks', count(*) FROM abuse.sign_in_networks
UNION ALL SELECT 'days of storage', count(*) FROM mail.mailbox_usage_snapshots
UNION ALL SELECT 'audit entries', count(*) FROM audit.audit_logs
UNION ALL SELECT 'ledger entries', count(*) FROM reseller.wallet_ledger
UNION ALL SELECT 'documents', count(*) FROM billing.documents
UNION ALL SELECT 'megabytes', pg_database_size(current_database()) >> 20;
