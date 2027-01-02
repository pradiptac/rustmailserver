import { ApiFailure } from "./failure.ts";

/**
 * Refusals that are about what a plan allows. They name the limits in `fields`, and the message
 * says what to do, so a form shows both. The API speaks of a subscription that is ordered, which
 * is wrong if another portal sells.
 */
const PLAN: Record<string, { text: string; customer?: string }> = {
  LIMIT_REACHED: {
    text: "The plan does not allow that much. Delete what nobody uses, or get a larger plan. Deleted mailboxes count until they are destroyed.",
    customer: "Your plan does not allow that much. Delete what nobody uses, or get a larger plan: see “Plan”. Deleted mailboxes count until they are destroyed.",
  },
  DOES_NOT_FIT: { text: "More is in use than this allows. Delete something first, or choose more. Nothing was changed." },
  UNPAID: {
    text: "The plan is not paid, so nothing can be added. Everything works again once it is paid.",
    customer: "Your plan is not paid, so nothing can be added. Everything works again once it is paid: see “Plan”.",
  },
  NO_PLAN: {
    text: "There is no plan yet. Give one first, then try again.",
    customer: "You have no plan yet, and need one first: see “Plan”.",
  },
  BILLING_ELSEWHERE: {
    text: "This is not done in this portal: orders, prices and payments are where the plan is sold.",
  },
};

let seller: { elsewhere: boolean; customer: boolean } = { elsewhere: false, customer: false };
/** Who reads, so that the texts are right. The shell knows it from `GET /me`. */
export function readBy(me: { billing_elsewhere: boolean; tenant: { kind: string } }) {
  seller = { elsewhere: me.billing_elsewhere, customer: me.tenant.kind === "customer" };
}

/** The sentence for people if it is one of these refusals, otherwise null. */
export function planRefusal(error: unknown, { elsewhere, customer } = seller): string | null {
  const known = error instanceof ApiFailure ? PLAN[error.code] : undefined;
  if (!known || !(error instanceof ApiFailure)) return null;
  const wrong = elsewhere && /subscription|\border/i.test(error.message);
  return wrong || !error.message ? ((customer && known.customer) || known.text) : error.message;
}
