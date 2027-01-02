// The mail rules of a company, as the made-up API of mock.mjs has them.
import { randomUUID } from "node:crypto";

const DAY = 86_400_000;
const SUGGESTED = ["ade", "apk", "bat", "chm", "cmd", "com", "cpl", "dll", "exe", "hta", "img", "iso", "jar", "js", "jse", "lnk", "msi", "msp", "pif", "ps1", "reg", "scr", "vb", "vbe", "vbs", "vhd", "wsf", "wsh"];

export function ruleRoutes({ boxes, one, at, Refused, invalid, conflict, confirm, PEOPLE, shown, domain }) {
  /** What a test changes. `later`: how long the mail server takes; `down`: one does not answer. */
  const world = { rules: null, senders: [], copies: new Map(), until: 0, later: 1500, down: false, told: [], changed: null };
  function fresh() {
    Object.assign(world, { rules: { footer: null, attachments: null, names: null, spam: "normal" }, senders: [], copies: new Map(), until: 0, down: false, told: [], changed: null });
    for (const box of boxes) box.inside_only = false;
  }
  const state = () => (world.down ? "waiting" : Date.now() < world.until ? "pending" : "active");
  const touch = () => Object.assign(world, { until: Date.now() + world.later, changed: at() });
  const own = (who) => PEOPLE[who].kind === "customer" && PEOPLE[who].role === "CUSTOMER_ADMIN";
  const count = (kind) => world.senders.filter((entry) => entry.kind === kind).length;
  const all = (who) => ({
    ...world.rules, senders: { blocked: count("blocked"), allowed: count("allowed") }, inside_only: boxes.filter((box) => box.inside_only).length,
    copied: world.copies.size, state: state(), suggested_attachments: SUGGESTED, changed_at: world.changed, may_change: own(who),
  });
  const only = (who) => { if (!own(who)) throw new Refused(403, "FORBIDDEN", "Only an administrator of the company itself can change its mail rules. You can switch them off."); };
  const copiesOf = (box, who) => {
    const found = world.copies.get(box.id);
    return {
      to: (found?.to ?? []).map((id) => {
        const { address, display_name, status } = one(id);
        return { id, address, display_name, working: status === "active" };
      }),
      incoming: found?.incoming ?? false, outgoing: found?.outgoing ?? false, since: found?.since ?? null, state: state(), may_change: own(who),
    };
  };
  const R = "/api/v1/customers/{id}/mail-rules";
  const routes = {
    [`GET ${R}`]: (_, __, ___, who) => [200, all(who)],
    [`PUT ${R}`](body, _, __, who) {
      only(who);
      const fields = {};
      if (body.footer && !body.footer.text.trim()) fields["footer.text"] = "Write a text, or switch the footer off.";
      const wrong = body.attachments?.blocked.find((ending) => !/^[a-z0-9]{1,10}$/.test(ending));
      if (body.attachments && body.attachments.blocked.length === 0) fields["attachments.blocked"] = "Enter at least one kind.";
      if (wrong) fields["attachments.blocked"] = `“${wrong}” is not the ending of a file name.`;
      body.names?.people.forEach(({ name, allowed }, place) => {
        if (name.split(/\s+/).length < 2) fields[`names.people.${place}.name`] = "Enter the first and the last name.";
        if (allowed.length < 1 || allowed.length > 5 || allowed.some((address) => !/^\S+@\S+\.\S+$/.test(address))) fields[`names.people.${place}.allowed`] = "Enter 1 to 5 complete addresses.";
      });
      if (Object.keys(fields).length > 0) throw invalid(fields);
      world.rules = { ...body, footer: body.footer && { everywhere: false, ...body.footer } };
      touch();
      return [200, all(who)];
    },
    [`POST ${R}/off`]({ part }, _, __, who) {
      if (part === "senders") world.senders = [];
      else if (part === "copies") world.copies.clear();
      else world.rules[part] = part === "spam" ? "normal" : null;
      touch();
      if (!own(who)) world.told.push(part);
      return [200, all(who)];
    },
    [`GET ${R}/senders`]: (_, __, { kind, search }) => [200, world.senders.filter((entry) => (!kind || entry.kind === kind) && (!search || entry.sender.includes(search.toLowerCase()))), { page: { next_cursor: null } }],
    [`POST ${R}/senders`](body, _, __, who) {
      only(who);
      const typed = body.sender.toLowerCase();
      const sender = typed.includes("@") ? typed : `@${typed}`;
      if (!/^[^\s@]*@[\w-]+(\.[\w-]+)+$/.test(sender)) throw invalid({ sender: "This is not an address or a domain." });
      if (sender.endsWith(`@${domain}`)) throw invalid({ sender: "This is your own domain." });
      if (world.senders.some((entry) => entry.sender === sender && entry.kind !== body.kind)) throw invalid({ sender: "This sender is in the other list. Remove it there first." });
      if (count(body.kind) >= 500) throw conflict("There are 500 of this kind already. Remove one first.", "LIMIT_REACHED");
      const made = { id: randomUUID(), sender, kind: body.kind, created_at: at() };
      world.senders.unshift(made);
      touch();
      return [201, made];
    },
    [`DELETE ${R}/senders/{sender}`](_, [__, id], ___, who) {
      only(who);
      world.senders = world.senders.filter((entry) => entry.id !== id);
      touch();
      return [204];
    },
    "GET /api/v1/mailboxes/{id}/copies": (_, [id], __, who) => [200, copiesOf(one(id), who)],
    "PUT /api/v1/mailboxes/{id}/copies"(body, [id], __, who) {
      only(who);
      confirm(who, body);
      const box = one(id);
      if (body.to.length > 3) throw invalid({ to: "At most 3." });
      if (body.to.includes(id)) throw invalid({ to: "A mailbox cannot get its own copies." });
      if (body.to.length === 0) world.copies.delete(id);
      else {
        if (!body.incoming && !body.outgoing) throw invalid({ incoming: "Choose what is copied." });
        if (!body.staff_told) throw invalid({ staff_told: "The people concerned have to know." });
        world.copies.set(id, { to: body.to, incoming: body.incoming, outgoing: body.outgoing, since: world.copies.get(id)?.since ?? at(-DAY) });
      }
      touch();
      return [200, copiesOf(box, who)];
    },
  };
  /** Refuses as the API does if strangers still reach the mailbox. */
  const inside = (box, wanted) => {
    if (wanted && box.address.startsWith("sunil")) throw conflict(`Strangers can write to sales@${domain}, and this mailbox gets that mail. Take it out there first, or let only people of the company write to the list.`);
    box.inside_only = wanted;
  };
  const copiedTo = (box) => {
    const found = world.copies.get(box.id);
    return (found?.to ?? []).map((id) => ({ address: one(id).address, incoming: found.incoming, outgoing: found.outgoing }));
  };
  return { world, routes, fresh, inside, copiedTo, shown };
}
