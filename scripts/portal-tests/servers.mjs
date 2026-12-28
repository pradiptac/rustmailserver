// Several mail servers, moves in every state, alarms and backups, for the tests of the portals.
// They are only rows in the database of the development system. What it knows about
// its real servers, one or two, is set aside in tables of its own and comes back.
// The provisioning worker rests meanwhile: it would ask the mail server for domains
// that are not there.
import { execFileSync } from "node:child_process";
import path from "node:path";

const root = path.join(import.meta.dirname, "../..");
const compose = (args, input) =>
  execFileSync("docker", ["compose", ...args], {
    cwd: root, encoding: "utf8", input, stdio: ["pipe", "pipe", "pipe"],
  }).trim();
export const sql = (text) =>
  compose(["exec", "-T", "postgres", "psql", "-U", "postgres", "-d", "resellermail_platform", "-qtA", "-v", "ON_ERROR_STOP=1"], text);

/** Only what is made here has these names. */
const DOMAINS = "%.servers.test";
export const ZONE = "movezone.test";
const nodes = "SELECT id FROM infrastructure.mail_nodes WHERE name LIKE 'test%'";
const domains = `SELECT id FROM mail.domains WHERE name LIKE '${DOMAINS}'`;
const moves = `SELECT id FROM infrastructure.mail_moves WHERE domain_id IN (${domains})`;

const CLEAR = `
  -- Also what a running Prometheus said about these servers.
  DELETE FROM monitoring.service_alerts WHERE fingerprint LIKE 'portal-test-%' OR labels->>'node' LIKE 'test%' OR labels->>'server' LIKE 'test%';
  DELETE FROM infrastructure.backup_jobs WHERE server IN (SELECT name FROM infrastructure.mail_nodes WHERE name LIKE 'test%');
  DELETE FROM infrastructure.backup_servers WHERE server IN (SELECT name FROM infrastructure.mail_nodes WHERE name LIKE 'test%');
  DELETE FROM infrastructure.mail_move_items WHERE move_id IN (${moves});
  DELETE FROM infrastructure.mail_moves WHERE id IN (${moves});
  DELETE FROM infrastructure.mail_names WHERE domain_id IN (${domains}) OR name = '_spf.${ZONE}';
  DELETE FROM mail.addresses WHERE domain_id IN (${domains});
  DELETE FROM mail.mailboxes WHERE domain_id IN (${domains});
  DELETE FROM mail.mail_forwarders WHERE domain_id IN (${domains});
  DELETE FROM mail.domain_dns_records WHERE domain_id IN (${domains});
  DELETE FROM mail.domains WHERE id IN (${domains});
  DELETE FROM monitoring.mail_node_checks WHERE mail_node_id IN (${nodes});
  -- The monitoring worker looks every hour whether a mail server is on a blocklist.
  DELETE FROM abuse.blocklist_states WHERE mail_node_id IN (${nodes});
  DELETE FROM infrastructure.mail_nodes WHERE id IN (${nodes});
  DELETE FROM infrastructure.move_worker WHERE nodes && ARRAY['testeast'];
  UPDATE infrastructure.mail_zone SET zone = NULL, automatic = false, last_error = NULL, next_run_at = now();`;

const REAL = ["mail_names", "move_worker"];
const KEEP = REAL.map((table) => `
  CREATE TABLE portal_tests.${table} AS TABLE infrastructure.${table};
  DELETE FROM infrastructure.${table};`).join("") + `
  CREATE TABLE portal_tests.mail_nodes AS SELECT id, ipv4 FROM infrastructure.mail_nodes;
  UPDATE infrastructure.mail_nodes SET ipv4 = NULL;`;
/** Also after a run that was killed: then its schema is still there. */
const RESTORE = `DO $$ BEGIN
  IF to_regnamespace('portal_tests') IS NOT NULL THEN
    ${REAL.map((table) => `DELETE FROM infrastructure.${table};
    INSERT INTO infrastructure.${table} SELECT * FROM portal_tests.${table};`).join(" ")}
    UPDATE infrastructure.mail_nodes n SET ipv4 = k.ipv4 FROM portal_tests.mail_nodes k WHERE k.id = n.id;
    DROP SCHEMA portal_tests CASCADE;
  END IF; END $$;`;

const NODES = `
  INSERT INTO infrastructure.mail_nodes (id, name, hostname, status, region, ipv4, max_domains, max_mailboxes, storage_bytes) VALUES
    (uuidv7(), 'testnew', 'mx-new.platform.test', 'new', NULL, NULL, NULL, NULL, NULL),
    (uuidv7(), 'testeast', 'mx-east.platform.test', 'active', 'Kolkata', '198.51.100.21', 200, 2000, 500 * 1024::bigint ^ 3),
    (uuidv7(), 'testfull', 'mx-full.platform.test', 'active', 'Mumbai', '198.51.100.22', 1, 100, 100 * 1024::bigint ^ 3),
    (uuidv7(), 'testold', 'mx-old.platform.test', 'draining', 'Mumbai', '198.51.100.23', 50, NULL, NULL);
  -- Set up as well as the real one, otherwise they take no domain.
  UPDATE infrastructure.mail_nodes SET rules_version = (SELECT rules_version FROM infrastructure.mail_nodes WHERE name = 'node01')
  WHERE id IN (${nodes});`;

/**
 * Checks as the monitoring worker would write them. Three failures mean down.
 * `testold` shows password hashes, as after a move that was cut off.
 */
const CHECKS = `
  INSERT INTO monitoring.mail_node_checks (mail_node_id, checked_at, reachable, response_ms, queue_length, error, shows_secrets)
  SELECT n.id, now() - ago, n.name <> 'testfull', CASE WHEN n.name <> 'testfull' THEN 14 END,
         CASE n.name WHEN 'testfull' THEN NULL WHEN 'testold' THEN 3 ELSE 0 END, CASE WHEN n.name = 'testfull' THEN 'unavailable' END,
         CASE WHEN n.name <> 'testfull' THEN n.name = 'testold' END
  FROM infrastructure.mail_nodes n, unnest('{0s,30s,60s}'::interval[]) ago WHERE n.id IN (${nodes}) ON CONFLICT DO NOTHING;`;

const node = (name) => `(SELECT id FROM infrastructure.mail_nodes WHERE name = '${name}')`;
const domain = (name) => `(SELECT id FROM mail.domains WHERE name = '${name}.servers.test')`;

/** A domain that is in use, with two mailboxes; `named`: it uses the permanent names. */
const inUse = (name, on, named = true) => `
  INSERT INTO mail.domains (id, customer_id, name, status, verified_at, mail_node_id, engine_id, engine_enabled, sending_since, next_run_at)
  SELECT uuidv7(), c.id, '${name}.servers.test', 'active', now(), ${node(on)}, 'test-${name}', true, now(), now() + interval '1 year'
  FROM customer.customers c WHERE c.name = 'Northwind Traders';
  INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value, state, checked_at)
  SELECT d.id, d.customer_id, r.purpose, d.name, r.value, 'verified', now() FROM mail.domains d, LATERAL (VALUES
    ('mx', ${named ? `'10 ' || d.mail_code || '.${ZONE}'` : "'10 mail.localhost'"}), ('spf', 'v=spf1 include:_spf.${ZONE} ~all')) r (purpose, value)
  WHERE d.name = '${name}.servers.test';
  WITH box AS (
    INSERT INTO mail.mailboxes (id, customer_id, domain_id, local_part, quota_bytes, status, engine_id, revision, applied_revision, used_bytes, next_run_at)
    SELECT uuidv7(), d.customer_id, d.id, b.name, 5368709120, 'active', b.name, 1, 1, 734003200, now() + interval '1 year'
    FROM mail.domains d, (VALUES ('accounts'), ('priya')) b (name) WHERE d.name = '${name}.servers.test' RETURNING *)
  INSERT INTO mail.addresses (domain_id, local_part, customer_id, mailbox_id) SELECT domain_id, local_part, customer_id, id FROM box;
  INSERT INTO infrastructure.mail_names (name, type, domain_id, value, works_since, state, checked_at)
  SELECT d.mail_code || '.${ZONE}', 'A', d.id, coalesce(host(n.ipv4), '198.51.100.9'), now(), 'verified', now()
  FROM mail.domains d JOIN infrastructure.mail_nodes n ON n.id = d.mail_node_id WHERE d.name = '${name}.servers.test';`;

const SAME = '{"messages": 4210, "folders": 18, "others": 37, "missing": 0, "different": 0, "extra": 0}';
/** A move of a domain of its own, which is called like its state. */
const move = (name, from, to, values, copied = 4210) => {
  const all = {
    status: `'${name}'`, close_at: "now() + interval '2 days'", source_engine_id: `'test-${name}'`, next_run_at: "now() + interval '1 hour'",
    messages_found: 4210, messages_copied: copied, ...values,
  };
  return `
  INSERT INTO infrastructure.mail_moves (id, domain_id, customer_id, source_node_id, target_node_id, ${Object.keys(all).join(", ")})
  SELECT uuidv7(), d.id, d.customer_id, ${node(from)}, ${node(to)}, ${Object.values(all).join(", ")} FROM mail.domains d WHERE d.id = ${domain(name)};
  INSERT INTO infrastructure.mail_move_items (move_id, kind, item_id, source_engine_id, target_engine_id, messages_found, messages_copied, copied_at)
  SELECT m.id, 'mailbox', b.id, b.engine_id, b.engine_id, 2105, CASE b.local_part WHEN 'accounts' THEN 2105 ELSE ${copied} - 2105 END,
         CASE WHEN b.local_part = 'accounts' OR ${copied} = 4210 THEN now() - interval '4 minutes' END
  FROM infrastructure.mail_moves m JOIN mail.mailboxes b ON b.domain_id = m.domain_id
  WHERE m.domain_id = ${domain(name)} AND m.status <> 'planned';`;
};

const WORLD = [
  inUse("movable", "node01"), inUse("oldnames", "testold", false), inUse("leaving", "testold"), inUse("closed", "node01"),
  `INSERT INTO mail.mail_forwarders (id, customer_id, domain_id, local_part, destinations, on_server, applied_revision, next_run_at)
   SELECT uuidv7(), customer_id, id, 'team', '{asha@example.com}', true, 1, now() + interval '1 year' FROM mail.domains WHERE id = ${domain("closed")};
   INSERT INTO mail.addresses (domain_id, local_part, customer_id, forwarder_id)
   SELECT domain_id, local_part, customer_id, id FROM mail.mail_forwarders WHERE domain_id = ${domain("closed")};`,
  inUse("filling", "testfull"),
  `UPDATE mail.domains SET moving_since = now() WHERE id = ${domain("closed")};`,
  // Proven, but there was no room.
  `INSERT INTO mail.domains (id, customer_id, name, last_error, next_run_at)
   SELECT uuidv7(), id, 'waiting.servers.test', 'no_server', now() + interval '1 year' FROM customer.customers WHERE name = 'Northwind Traders';
   INSERT INTO mail.domain_dns_records (domain_id, customer_id, purpose, name, value, state, checked_at)
   SELECT id, customer_id, 'ownership', '_mail-verify.' || name, 'proof', 'verified', now() FROM mail.domains WHERE id = ${domain("waiting")};`,
  inUse("planned", "node01"), move("planned", "node01", "testeast", { next_run_at: "now() - interval '1 minute'" }, 0),
  inUse("copying", "testold"), move("copying", "testold", "testeast", {}, 2900),
  inUse("closing", "node01"),
  move("closing", "node01", "testeast", {
    close_at: "now() - interval '9 minutes'", closed_at: "now() - interval '8 minutes'", failures: 2, last_error: "'unavailable'",
    next_run_at: "now() + interval '10 minutes'",
  }, 4000),
  inUse("redirecting", "node01"),
  move("redirecting", "node01", "testeast", {
    close_at: "now() - interval '19 minutes'", closed_at: "now() - interval '18 minutes'",
    redirected_at: "now() - interval '9 minutes'", comparison: `'${SAME.replace('"missing": 0', '"missing": 2')}'`,
  }),
  inUse("opened", "testeast"),
  move("opened", "node01", "testeast", {
    close_at: "now() - interval '49 minutes'", closed_at: "now() - interval '48 minutes'", opened_at: "now() - interval '20 minutes'",
    clean_at: "now() + interval '7 days'", comparison: `'${SAME}'`,
  }),
  `UPDATE infrastructure.mail_names SET state = 'incorrect', found = '{198.51.100.9}' WHERE domain_id = ${domain("opened")};
   UPDATE infrastructure.mail_move_items SET compared_at = now(), finished_at = now() WHERE move_id IN (
     SELECT id FROM infrastructure.mail_moves WHERE domain_id = ${domain("opened")});`,
  inUse("finished", "testeast"),
  move("finished", "node01", "testeast", {
    close_at: "now() - interval '9 days'", closed_at: "now() - interval '9 days'", opened_at: "now() - interval '9 days'",
    clean_at: "now() - interval '2 days'", ended_at: "now() - interval '2 days'", comparison: `'${SAME}'`,
  }),
  inUse("cancelled", "node01"),
  move("cancelled", "node01", "testeast", {
    close_at: "now() - interval '2 days'", closed_at: "now() - interval '2 days'", ended_at: "now() - interval '47 hours'", cancel_reason: "'took_too_long'",
  }),
  inUse("refused", "node01"),
  move("refused", "node01", "testeast", {
    status: "'cancelled'", ended_at: "now() - interval '3 hours'", cancel_reason: "'refused_message'",
  }, 2900),
  `UPDATE infrastructure.mail_move_items i SET copied_at = NULL,
     problem = CASE b.local_part WHEN 'priya' THEN 'refused_message' ELSE 'folders_too_deep' END,
     problem_message = CASE b.local_part WHEN 'priya' THEN 'eaaaaab' END
   FROM mail.mailboxes b WHERE b.id = i.item_id AND b.domain_id = ${domain("refused")};`,
  // It knows all servers, but does not run.
  `INSERT INTO infrastructure.move_worker (instance, seen_at, nodes) VALUES (NULL, now(), '{node01,testeast,testfull,testold}')
   ON CONFLICT (single) DO UPDATE SET instance = NULL, nodes = excluded.nodes;`,
  `INSERT INTO infrastructure.mail_names (name, type, value, state) VALUES ('_spf.${ZONE}', 'TXT', 'v=spf1 ip4:198.51.100.9 ip4:198.51.100.21 -all', 'missing');`,
];
/** Seen in the future, so that the monitoring worker does not end them meanwhile. */
const alarm = (key, name, severity, summary, action, began, ended = "NULL", unknown = false) => `
  INSERT INTO monitoring.service_alerts (id, fingerprint, name, severity, summary, action, labels, started_at, seen_at, resolved_at, end_unknown)
  VALUES (uuidv7(), 'portal-test-${key}', '${name}', '${severity}', '${summary}', '${action}', '{"node": "testfull"}', now() - interval '${began}',
          now() + interval '1 day', ${ended === "NULL" ? ended : `now() - interval '${ended}'`}, ${unknown});`;
const job = (server, kind, ago, error, seconds = 40) => `
  INSERT INTO infrastructure.backup_jobs (server, kind, result, started_at, finished_at, stored_bytes, error)
  VALUES ('${server}', '${kind}', '${error ? "failed" : "ok"}', now() - interval '${ago}' - interval '${seconds} seconds', now() - interval '${ago}',
          3221225472, ${error ? `'${error}'` : "NULL"});`;
const backups = (server, reported, log, waiting) => `
  INSERT INTO infrastructure.backup_servers (server, reported_at, log_archived_until, log_files_waiting, oldest_restorable, newest_restorable, stored_bytes, storage_bytes, next_backup_at)
  VALUES ('${server}', now() ${reported}, now() - interval '${log}', ${waiting}, now() - interval '29 days', now() - interval '${log}', 3221225472, 12000000000, now() + interval '9 hours');`;

/** `testeast` is well, `testold` was never tried, `testfull` has every trouble, and `testnew` never had a backup. */
const WATCHED = [
  alarm("down", "MailServerDown", "urgent", "The mail server testfull is down, so its customers have no mail.",
    "Look at the state and the log of the mail server, and at the free disk space of its machine.", "25 minutes"),
  alarm("queue", "MailQueueGrowing", "important", "Many messages wait on the mail server testold (412), and they do not get fewer.",
    "Look at the mail queue in the admin portal. One sender means a stolen mailbox, one receiver a problem there.", "3 minutes"),
  alarm("disk", "DiskFilling", "important", "A disk of the machine testold (/dev/sda1) is 91% full.", "Find what grows, and make room.", "9 days", "8 days"),
  alarm("api", "ApiDown", "urgent", "The API does not answer, so nobody can use the portals.", "Look at the container api.", "3 days", "70 hours", true),
  backups("testeast", "+ interval '1 day'", "1 minute", 0), job("testeast", "full", "5 days", null, 340), job("testeast", "test_restore", "2 days", null, 95),
  job("testeast", "log_check", "5 hours"), job("testeast", "differential", "5 hours"),
  backups("testold", "+ interval '1 day'", "1 minute", 1), job("testold", "full", "6 hours"),
  backups("testfull", "- interval '3 hours'", "3 hours", 140), job("testfull", "full", "3 days"), job("testfull", "test_restore", "1 day", "not_the_same"),
  job("testfull", "differential", "4 hours", "storage"),
];
export const setZone = (zone, more = "") =>
  sql(`UPDATE infrastructure.mail_zone SET zone = ${zone ? `'${zone}'` : "NULL"}, last_run_at = now()${more};`);

/**
 * Makes all of it. Call `end` at the end, also after a failure. What an earlier
 * run left behind goes first.
 */
export function manyServers() {
  // Lists and forwarding addresses that the mail server is still to learn would wait until the end,
  // and their pages with them. A worker that was killed keeps its work for two minutes.
  // Not those that an earlier run left behind.
  for (let tries = 0; tries < 40 && sql(`SELECT EXISTS (SELECT 1 FROM mail.mail_forwarders WHERE server_work AND status = 'active' AND domain_id NOT IN (${domains}))`) === "t"; tries++) {
    execFileSync("sleep", ["5"]);
  }
  compose(["stop", "provisioning-worker"]);
  let checks;
  const end = () => {
    clearInterval(checks);
    try {
      sql(`BEGIN; ${CLEAR} ${RESTORE} COMMIT;`);
    } finally {
      compose(["start", "provisioning-worker"]);
    }
  };
  try {
    sql(`BEGIN; ${CLEAR} ${RESTORE} CREATE SCHEMA portal_tests; ${KEEP} ${NODES} ${CHECKS} ${WORLD.join("\n")} ${WATCHED.join("\n")} COMMIT;`);
    setZone(ZONE);
  } catch (error) {
    end();
    throw error;
  }
  checks = setInterval(() => sql(CHECKS), 40_000);
  checks.unref();
  const rows = (query) => Object.fromEntries(sql(query).split("\n").map((row) => row.split("|")));
  return {
    end,
    nodes: rows("SELECT name, id FROM infrastructure.mail_nodes WHERE status <> 'removed'"),
    /** By the first part of the name. */
    domains: rows(`SELECT split_part(name, '.', 1), id FROM mail.domains WHERE id IN (${domains})`),
    moves: rows(`SELECT split_part(d.name, '.', 1), m.id FROM infrastructure.mail_moves m JOIN mail.domains d ON d.id = m.domain_id WHERE m.id IN (${moves})`),
  };
}

/** Values as Prometheus would give them: a gap in the first line, one figure that failed, one that was not measured. */
export const FIGURES = {
  available: true, range: "24h", from: new Date(Math.floor(Date.now() / 900_000 - 95) * 900_000).toISOString(), step_seconds: 900,
  figures: [
    ["mail_queue", "messages", ["node01", "testold"]], ["mail_delivered", "messages_per_hour", ["node01", "testold"]],
    ["mail_refused", "messages_per_hour", ["node01"]], ["mail_sign_ins_failed", "attempts_per_hour", []], ["cpu", "percent", ["dev"]],
    ["memory", "percent", ["dev"]], ["disk", "percent", ["dev"]], ["database_connections", "percent", ["platform", "node01", "testold"]],
    ["api_requests", "requests_per_minute", [null]], ["api_errors", "requests_per_minute", null],
  ].map(([name, unit, lines], place) => ({
    name, unit,
    lines: lines?.map((line, index) => ({
      name: line,
      values: Array.from({ length: 96 }, (_, at) =>
        place === 0 && index === 0 && at > 40 && at < 52 ? null : Math.round(200 + 120 * Math.sin(at / 9 + place) + 40 * Math.cos(at / 2)) / 8 + index * 9 + 7),
    })) ?? null,
  })),
};
