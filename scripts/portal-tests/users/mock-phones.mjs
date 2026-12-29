// Phones, as the made-up API of mock.mjs has them: the three switches of ActiveSync, those that
// use a mailbox, and the settings for an iPhone.
import { randomUUID } from "node:crypto";

const DAY = 86_400_000;
export const SERVER = "phones.bluewave.example";
const WEBMAIL = "mail.bluewave.localhost:8090";

export function phoneRoutes({ boxes, person, later, confirm, session, at, conflict, missing, portal }) {
  /** What a test changes. `later` is how long the mail server takes. */
  const world = { offered: false, company: false, seen: new Map(), later: 1500, profiles: [], fails: false, lasts: 600_000 };
  const people = () => boxes.filter((box) => box.kind === "person" && ["provisioning", "active"].includes(box.status));
  const rules = () => ({ active_sync: world.company, offered: world.offered, server: world.offered ? SERVER : null, people: people().length, allowed: people().filter((box) => box.allowed.active_sync).length });
  const on = (box) => world.offered && world.company && box.allowed.active_sync;
  const settings = (box) => {
    const dav = (part) => (box.allowed.dav ? { server: WEBMAIL, url: `https://${WEBMAIL}/dav/${part}`, username: box.address } : null);
    const mail = (allowed, port) => (allowed ? { server: "mail.bluewave.example", port } : null);
    return {
      username: box.address, mail: { imap: mail(box.allowed.imap, 993), smtp: mail(box.allowed.sending, 465) }, calendars: dav("cal"), contacts: dav("card"),
      active_sync: on(box) ? { server: SERVER, username: box.address, domain: "" } : null,
    };
  };
  const seen = (box) => {
    if (!world.seen.has(box.id)) world.seen.set(box.id, []);
    return world.seen.get(box.id);
  };
  const list = (box) => {
    const rows = seen(box).filter((one) => !one.gone || one.gone > Date.now());
    world.seen.set(box.id, rows);
    return { active_sync: on(box), checking: false, checked_at: on(box) ? at() : null, items: on(box) ? rows.map(({ gone, ...one }) => ({ ...one, removing: Boolean(gone) })) : [] };
  };
  const remove = (box, id) => {
    const found = on(box) && seen(box).find((one) => one.id === id);
    if (!found) throw missing();
    found.gone ??= Date.now() + world.later;
    return [202, list(box)];
  };
  const OWN = "/api/v1/mailbox-security";
  const routes = {
    "GET /api/v1/customers/{id}/sign-in-rules/phones": () => [200, rules()],
    "PUT /api/v1/customers/{id}/sign-in-rules/phones"(body, _, __, who) {
      confirm(who, body);
      if (body.active_sync && !world.offered) throw conflict("This platform does not offer ActiveSync. Phones can use IMAP, CalDAV and CardDAV.");
      world.company = body.active_sync;
      return [200, rules()];
    },
    "GET /api/v1/mailboxes/{id}/phones": (_, [id]) => [200, list(person(id))],
    "DELETE /api/v1/mailboxes/{id}/phones/{phone}": (_, [id, phone]) => remove(person(id), phone),
    "DELETE /api/v1/mailboxes/{id}/app-passwords"(_, [id]) {
      const box = person(id);
      if (box.own) box.own.apps = [];
      world.seen.set(id, []);
      return [202, later(box)];
    },
    [`GET ${OWN}/phones`]: (_, __, ___, ____, cookies) => [200, list(session(cookies).box)],
    [`DELETE ${OWN}/phones/{phone}`]: (_, [phone], __, ___, cookies) => remove(session(cookies).box, phone),
    [`POST ${OWN}/phone-profile`](_, __, ___, ____, cookies) {
      const { imap, dav } = session(cookies).box.allowed;
      if (!imap && !dav) throw conflict("Mail, calendar and contacts are switched off for this mailbox.");
      if (world.fails) throw conflict("The mail server of this mailbox is not known yet. Try again in a minute.");
      const url = `${portal}/api/v1/mailbox-phone-profile/${randomUUID()}`;
      world.profiles.push(url);
      return [201, { url, expires_at: at(world.lasts) }];
    },
  };
  /** One that has signed in. */
  const add = (box, name, number) => seen(box).push({ id: randomUUID().slice(0, 16).replaceAll("-", ""), name, device_id: number, first_seen_at: at(-20 * DAY), last_seen_at: at(-3_600_000) });
  return { world, routes, settings, on, add };
}
