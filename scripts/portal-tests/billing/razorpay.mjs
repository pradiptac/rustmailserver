// A simulated Razorpay, for tests only. It answers over HTTP with the samples of
// the documentation in crates/payments/samples, changed only where the request
// decides, as the one of the integration tests (apps/api/tests/integration/razorpay.rs).
// It also has what that one lacks: a page to pay on.
//   node razorpay.mjs HOST PORT API FOLDER    alone, for scripts/test-recovery.py, with
//   razorpay.crt and razorpay.key of the folder. The platform hears of a payment only after
//   POST /notify/LINK.
import { createHmac, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { createServer as createSecureServer } from "node:https";
import path from "node:path";

export const KEY_ID = "rzp_test_simulated";
export const KEY_SECRET = "only-for-tests-0123456789";
export const WEBHOOK_SECRET = "only-for-tests-webhook-secret";

const alone = process.argv[1] === import.meta.filename;
const SAMPLES = path.join(import.meta.dirname, "../../../crates/payments/samples");
const sample = (name) => JSON.parse(readFileSync(path.join(SAMPLES, `${name}.json`), "utf8"));
const newId = (kind) => `${kind}_${randomBytes(7).toString("hex")}`;
const refusal = (description) => {
  const body = sample("payment_fetch_error");
  body.error.description = description;
  return [400, body];
};
const page = (title, body) =>
  `<!doctype html><html lang="en"><title>${title}</title><h1>${title}</h1>${body}</html>`;

/** `api` is the platform that hears of payments. */
export async function startRazorpay({ port, api, host = "127.0.0.1", tls }) {
  const links = [];
  const payments = new Map();
  const refunds = [];
  const keys = new Map();
  const sim = {
    links,
    payments,
    refunds,
    /** Whether the platform hears of a payment at once. */
    notifies: true,
    /** Refuses to make links, with this reason. */
    refuses: null,
    /** Answers to new links only once this is resolved. */
    holds: null,
    /** Status of new refunds. */
    refundsBecome: "processed",
    link: (request) => links.find((link) => link.reference === request.replaceAll("-", "")),
    pay,
    notify,
    /** Somebody ends the link in the dashboard, or its time is over. */
    end(request, status = "expired") {
      sim.link(request).status = status;
    },
    async finishRefund(refund, status) {
      refund.status = status;
      if (status === "failed") payments.get(refund.payment).refunded -= refund.amount;
      const event = sample(`webhook_refund.${status}`);
      Object.assign(event.payload.refund.entity, { id: refund.id, payment_id: refund.payment, amount: refund.amount });
      event.payload.payment.entity = show(payments.get(refund.payment));
      await send(event);
    },
    /** A notification with any signature. Gives the status of the answer. */
    send,
    stop: () => new Promise((resolve) => server.close(resolve).closeAllConnections()),
  };

  const show = (payment) => ({
    ...sample("payment_fetch_card"),
    id: payment.id,
    amount: payment.amount,
    created_at: Math.floor(payment.at),
    order_id: payment.order,
    amount_refunded: payment.refunded,
    refund_status: payment.refunded === 0 ? null : payment.refunded === payment.amount ? "full" : "partial",
  });
  const showLink = (form, link, paid) => ({
    ...form,
    id: link.id,
    short_url: `${tls ? "https" : "http"}://${host}:${port}/pay/${link.id}`,
    amount: link.amount,
    amount_paid: link.status === "paid" ? link.amount : 0,
    accept_partial: false,
    first_min_partial_amount: 0,
    description: link.description,
    reference_id: link.reference,
    status: link.status,
    expire_by: link.expireBy,
    customer: [],
    payments: paid,
    ...(link.status === "paid" ? { order_id: link.order } : {}),
  });
  const showRefund = (form, refund) => ({
    ...form,
    id: refund.id,
    payment_id: refund.payment,
    amount: refund.amount,
    receipt: refund.receipt,
    status: refund.status,
  });

  /** Somebody pays, whatever the state of the link. */
  async function pay(link) {
    const payment = { id: newId("pay"), amount: link.amount, order: link.order, refunded: 0, at: Date.now() / 1000 };
    payments.set(payment.id, payment);
    link.payments.push(payment.id);
    link.status = "paid";
    if (sim.notifies) await notify(link);
    return payment;
  }

  async function notify(link) {
    const event = sample("webhook_payment_link.paid");
    const payment = payments.get(link.payments.at(-1));
    Object.assign(event.payload.payment_link.entity, {
      id: link.id,
      reference_id: link.reference,
      amount: link.amount,
      order_id: link.order,
    });
    Object.assign(event.payload.order.entity, { id: link.order.replace("order_", ""), receipt: link.reference });
    event.payload.payment.entity = show(payment);
    return send(event);
  }

  async function send(event, secret = WEBHOOK_SECRET) {
    const body = JSON.stringify(event);
    const signature = createHmac("sha256", secret).update(body).digest("hex");
    const headers = { "content-type": "application/json", "x-razorpay-signature": signature };
    return (await fetch(`${api}/api/v1/webhooks/razorpay`, { method: "POST", headers, body })).status;
  }

  async function createLink(body) {
    await sim.holds;
    if (sim.refuses) return refusal(sim.refuses);
    const known = [
      "amount", "currency", "accept_partial", "reference_id", "description", "expire_by", "notify", "reminder_enable",
    ];
    if (Object.keys(body).some((key) => !known.includes(key))) return refusal("extra fields sent.");
    if (body.expire_by < Date.now() / 1000 + 15 * 60) {
      return refusal("expire_by should be at least 15 minutes from current time.");
    }
    if (links.some((link) => link.reference === body.reference_id)) {
      return refusal(`payment link creation with reference ID already attempted: ${body.reference_id}`);
    }
    const link = {
      id: newId("plink"),
      reference: body.reference_id,
      amount: body.amount,
      description: body.description,
      status: "created",
      order: newId("order"),
      payments: [],
      expireBy: body.expire_by,
    };
    links.push(link);
    return [200, showLink(sample("payment_link_create_response"), link, null)];
  }

  function refund(id, body, key) {
    const payment = payments.get(id);
    const known = keys.get(key);
    if (known) return [200, showRefund(sample("refund_create_response"), known)];
    if (!payment) return refusal("The id provided does not exist");
    if (payment.refunded + body.amount > payment.amount) {
      return refusal("The refund amount provided is greater than amount captured.");
    }
    const made = { id: newId("rfnd"), at: Date.now() / 1000, payment: id, amount: body.amount, receipt: body.receipt ?? null, status: sim.refundsBecome };
    payment.refunded += body.amount;
    refunds.push(made);
    keys.set(key, made);
    return [200, showRefund(sample("refund_create_response"), made)];
  }

  async function answer(request, url, body) {
    const [, , kind, id, action] = url.pathname.split("/");
    /** One page of all that is from this time. */
    const list = (all, show) => {
      const { from, to, count = 10, skip = 0 } = Object.fromEntries(url.searchParams);
      const items = all.filter((one) => one.at >= from && one.at <= Number(to) + 1).slice(skip, Number(skip) + Math.min(count, 100));
      return [200, { entity: "collection", count: items.length, items: items.map(show) }];
    };
    const call = `${request.method} ${kind}${id ? "/:id" : ""}${action ? `/${action}` : ""}`;
    const link = links.find((one) => one.id === id);
    switch (call) {
      case "POST payment_links":
        return createLink(body);
      case "GET payment_links": {
        const form = sample("payment_link_list_response").payment_links[0];
        const { reference_id: reference, payment_id: payment } = Object.fromEntries(url.searchParams);
        const found = links.filter((one) => one.reference === reference || one.payments.includes(payment));
        return [200, { payment_links: found.map((one) => showLink(form, one, [])) }];
      }
      case "GET payment_links/:id": {
        if (!link) return refusal("The id provided does not exist");
        const form = sample("payment_link_fetch_response");
        const paid = link.payments.map((one) => ({ ...form.payments[0], payment_id: one, amount: payments.get(one).amount }));
        return [200, showLink(form, link, paid)];
      }
      case "POST payment_links/:id/cancel":
        if (!link) return refusal("The id provided does not exist");
        if (link.status !== "created") return refusal(`cannot cancel or expire an ${link.status} link`);
        link.status = "cancelled";
        return [200, showLink(sample("payment_link_cancel_response"), link, [])];
      case "GET payments":
        return list([...payments.values()], show);
      case "GET refunds": {
        const form = sample("refund_list_for_payment_response").items[0];
        return list(refunds, (one) => showRefund(form, one));
      }
      case "GET payments/:id":
        return payments.has(id) ? [200, show(payments.get(id))] : refusal("The id provided does not exist");
      case "POST payments/:id/refund":
        return refund(id, body, request.headers["x-refund-idempotency"]);
      case "GET payments/:id/refunds": {
        const list = sample("refund_list_for_payment_response");
        const items = refunds.filter((one) => one.payment === id).map((one) => showRefund(list.items[0], one));
        return [200, { ...list, count: items.length, items }];
      }
      default:
        return [404, sample("error_sample")];
    }
  }

  /** What the buyer sees. A link that is paid cannot be paid again, as with the real one. */
  async function pay_page(request, id) {
    const link = links.find((one) => one.id === id);
    if (!link) return page("Not found", "");
    if (request.method === "POST" && link.status === "created") {
      await pay(link);
      return page("Payment successful", "<p>You can close this page.</p>");
    }
    if (link.status === "paid") return page("Already paid", "<p>This payment link was paid.</p>");
    if (link.status !== "created") return page("Link expired", "<p>Nothing can be paid here any more.</p>");
    const amount = (link.amount / 100).toFixed(2);
    return page("Simulated payment", `<p>${link.description}</p><p>INR <b>${amount}</b></p><form method="post"><button>Pay now</button></form>`);
  }

  const listener = async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    const chunks = [];
    for await (const chunk of request) chunks.push(chunk);
    if (url.pathname.startsWith("/pay/")) {
      response.setHeader("content-type", "text/html; charset=utf-8");
      return response.end(await pay_page(request, url.pathname.split("/")[2]));
    }
    if (alone && url.pathname.startsWith("/notify/")) {
      const link = links.find((one) => one.id === url.pathname.split("/")[2]);
      return response.end(String(await notify(link)));
    }
    const key = Buffer.from(`${KEY_ID}:${KEY_SECRET}`).toString("base64");
    const [status, body] =
      request.headers.authorization === `Basic ${key}`
        ? await answer(request, { pathname: url.pathname.replace(/\/$/, ""), searchParams: url.searchParams }, chunks.length ? JSON.parse(Buffer.concat(chunks)) : null)
        : [401, sample("payment_link_fetch_error")];
    response.writeHead(status, { "content-type": "application/json" }).end(JSON.stringify(body));
  };
  const server = tls ? createSecureServer(tls, listener) : createServer(listener);
  await new Promise((resolve, reject) => server.once("error", reject).listen(port, host, resolve));
  return sim;
}

if (alone) {
  const [host, port, api, folder] = process.argv.slice(2);
  const tls = { cert: readFileSync(`${folder}/razorpay.crt`), key: readFileSync(`${folder}/razorpay.key`) };
  (await startRazorpay({ host, port: Number(port), api, tls })).notifies = false;
}
