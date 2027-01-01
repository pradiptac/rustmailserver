// Signs of abuse and a past, for the tests of the portals: a mailbox of its own at
// Northwind Traders that sent far too much, reports about its domain, an entry on a
// blocklist, and the usage of a year. Only the mailbox is real. The rest are rows in
// the database of the development system, and `end` removes all of it again.
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { API, assert, proof, unique } from "./common.mjs";

// The database of the system in this folder, never by a fixed name: with several systems on
// one machine, the rows would land in that of somebody else.
const place = process.env.POSTGRES ? ["exec", "-i", process.env.POSTGRES] : ["compose", "exec", "-T", "postgres"];
export const sql = (text) =>
  execFileSync("docker", [...place, "psql", "-U", "postgres", "-d", "resellermail_platform", "-qtA", "-v", "ON_ERROR_STOP=1"], {
    encoding: "utf8", input: text, cwd: new URL("../..", import.meta.url).pathname, stdio: ["pipe", "pipe", "pipe"],
  }).trim();

const CUSTOMER = "Northwind Traders";
const DOMAIN = "northwind-demo.example";
/** Only what is made here has these names. */
const BOXES = `SELECT b.id FROM mail.mailboxes b JOIN mail.domains d ON d.id = b.domain_id WHERE d.name = '${DOMAIN}' AND b.local_part LIKE 'signs-%'`;
const CASES = `SELECT id FROM abuse.cases WHERE mailbox_id IN (${BOXES})`;
export const BLOCKLIST = "blocklist.portal.test";
/** Figures that no real report and no real customer has. */
const MARK = 98_761;
const BOOKED = 25 * 1024 ** 3 + MARK;

const CLEAR = `
  DELETE FROM abuse.case_events WHERE case_id IN (${CASES});
  DELETE FROM abuse.cases WHERE mailbox_id IN (${BOXES});
  DELETE FROM abuse.sending_counts WHERE mailbox_id IN (${BOXES});
  DELETE FROM abuse.sign_in_networks WHERE mailbox_id IN (${BOXES});
  UPDATE mail.mailboxes SET sending_blocked_at = NULL, sending_block_rank = NULL WHERE id IN (${BOXES});
  DELETE FROM abuse.dmarc_days WHERE others_failed = ${MARK};
  DELETE FROM abuse.blocklist_states WHERE list = '${BLOCKLIST}';
  DELETE FROM tenant.usage_daily WHERE storage_booked_bytes = ${BOOKED};`;

/** All counted figures are judged already, so that the worker opens no case of its own. */
const write = (box) => `
  INSERT INTO abuse.sending_counts (mailbox_id, customer_id, hour, messages, recipients, outside, refused, limited, sign_ins, failed_sign_ins,
      judged_recipients, judged_outside, judged_refused, judged_limited)
  SELECT id, customer_id, date_trunc('hour', now(), 'UTC') - ago * interval '1 hour', m, r, r - 3, f, l, 2, 5, r, r - 3, f, l
  FROM mail.mailboxes, (VALUES (1, 41, 100, 22, 3), (2, 60, 100, 31, 4), (3, 12, 20, 0, 0), (26, 4, 6, 0, 0), (50, 9, 11, 0, 0),
      (240, 7, 9, 0, 0), (400, 3, 5, 0, 0)) h (ago, m, r, f, l) WHERE id = '${box}';
  UPDATE mail.mailboxes SET created_at = now() - interval '20 days' WHERE id = '${box}';
  INSERT INTO abuse.sign_in_networks (mailbox_id, customer_id, day, network, sign_ins, last_at)
  SELECT id, customer_id, current_date, n::cidr, 3, now() FROM mail.mailboxes, unnest('{203.0.113.0/24,198.51.100.0/24,2001:db8:7::/64}'::text[]) n WHERE id = '${box}';
  WITH opened AS (
    INSERT INTO abuse.cases (id, customer_id, mailbox_id, kind, severity, state, signs)
    SELECT uuidv7(), customer_id, id, 'sending', 'high', 'open',
           '{"hours_at_limit": 2, "hourly_limit": 100, "refused_recipients": 53, "refused_percent": 26, "recipients_in_a_day": 220, "recipients_elsewhere_in_a_day": 211}'
    FROM mail.mailboxes WHERE id = '${box}' RETURNING *)
  INSERT INTO abuse.case_events (id, case_id, customer_id, kind, signs) SELECT uuidv7(), id, customer_id, 'opened', signs FROM opened;
  INSERT INTO abuse.dmarc_days (domain_id, customer_id, day, ours, ours_failed, others, others_failed)
  SELECT id, customer_id, current_date - ago, 40 + ago, 0, 98770, ${MARK} FROM mail.domains, unnest('{2,3,9}'::int[]) ago WHERE name = '${DOMAIN}' ON CONFLICT DO NOTHING;
  INSERT INTO abuse.blocklist_states (id, mail_node_id, address, list, state, codes)
  SELECT uuidv7(), id, '198.51.100.7', '${BLOCKLIST}', 'listed', '{127.0.0.2}' FROM infrastructure.mail_nodes ORDER BY name LIMIT 1;
  INSERT INTO tenant.usage_daily (customer_id, day, domains, mailboxes, storage_used_bytes, storage_booked_bytes, messages_sent)
  SELECT c.id, billing.today() - ago, 2, 25 - ago / 20, (400 - ago) * 20000000::bigint, ${BOOKED}, 
      -- One day was not counted: the first that has no figures of its own.
      CASE WHEN ago <> (SELECT min(free) FROM generate_series(5, 25) free WHERE NOT EXISTS (
          SELECT FROM tenant.usage_daily WHERE customer_id = c.id AND day = billing.today() - free)) THEN 30 + ago % 7 END
  FROM customer.customers c, generate_series(1, 380) ago WHERE c.name = '${CUSTOMER}' ON CONFLICT DO NOTHING;`;

/** Support staff may open few customers in a day, so those of tests do not stay. */
export const TICKET = "Test of the portals, ticket";
export const forgetGrants = () => sql(`DELETE FROM identity.support_grants WHERE reason LIKE '${TICKET} %'`);

/** As if the platform had kept the decision about a case, or gave it back. */
export const decide = (id, platform) => sql(`UPDATE abuse.cases SET platform_only = ${platform} WHERE id = '${id}'`);

/** Blocks a mailbox in the database only, for portals of people who may not do it. */
export const block = (id) => sql(`UPDATE mail.mailboxes SET sending_blocked_at = now(), sending_block_rank = 50 WHERE id = '${id}'`);

/** Asks the API as whoever is signed in there, `name` of the accounts. */
export const caller = (context, portal, name) => async (method, route, data) => {
  const { data: session } = await (await context.request.post(`${portal}/api/v1/auth/refresh`, { headers: { Origin: portal } })).json();
  const send = (body) => context.request.fetch(`${API}/api/v1${route}`, { method, data: body, headers: { Authorization: `Bearer ${session.access_token}` } });
  let answer = await send(data);
  const confirm = answer.status() === 403 && (await proof(name, { status: 403, error: (await answer.json()).error }));
  if (confirm) answer = await send({ ...data, confirm });
  assert(answer.ok(), `${method} ${route}: ${answer.status()} ${await answer.text()}`);
  return answer.status() === 204 ? null : (await answer.json()).data;
};

/**
 * `call` is from `caller`, of somebody who may create mailboxes there. Not together with
 * the servers of servers.mjs: they fill the plan, and the worker rests.
 */
export async function signs(call) {
  const old = await call("GET", "/mailboxes?search=signs-&limit=200");
  sql(CLEAR);
  for (const box of old) if (box.status !== "purging") await call("DELETE", `/mailboxes/${box.id}?permanent=true`);
  const [domain] = await call("GET", `/domains?search=${DOMAIN}`);
  const mailbox = await call("POST", "/mailboxes", {
    address: `signs-${unique()}@${DOMAIN}`, display_name: "Test of the portals", password: `Aa1-${randomUUID()}`, quota_bytes: 1024 ** 3,
  });
  for (let i = 0; ; i++) {
    const { status } = await call("GET", `/mailboxes/${mailbox.id}`);
    if (status === "active") break;
    assert(i < 60, `the mailbox is still ${status}`);
    await new Promise((resolve) => setTimeout(resolve, 1000));
  }
  sql(write(mailbox.id));
  return {
    mailbox, domain, customer: domain.customer,
    case: sql(`SELECT id FROM abuse.cases WHERE mailbox_id = '${mailbox.id}'`),
    async end() {
      sql(CLEAR);
      await call("DELETE", `/mailboxes/${mailbox.id}?permanent=true`);
    },
  };
}
