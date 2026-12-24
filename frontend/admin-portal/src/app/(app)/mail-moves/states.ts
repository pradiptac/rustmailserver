import type { Tone } from "@resellermail/portal/components/ui";
import type { MailMove, MailMoveStatus } from "@resellermail/portal/lib/api-types";
import { words } from "@resellermail/portal/lib/format";

export const MOVE_STATUS: Record<MailMoveStatus, readonly [Tone, string]> = {
  planned: ["info", "Planned"],
  copying: ["info", "Being copied"],
  closing: ["warning", "Closed, last copy"],
  redirecting: ["warning", "Closed, being compared"],
  opened: ["success", "Open on the new server"],
  finished: ["success", "Finished"],
  cancelled: ["neutral", "Cancelled"],
};
export const STATUSES = Object.keys(MOVE_STATUS) as MailMoveStatus[];

const CANCELLED: Record<string, string> = {
  person: "Somebody cancelled it.",
  not_ready: "The domain could not be closed within half an hour after the planned time, because the copy was not ready.",
  took_too_long: "The last copy took longer than an hour. The customer should not wait any longer.",
  domain_deleted: "The domain is no longer active on the platform.",
  encrypted_mailbox: "A mailbox encrypts its stored mail with a key of its owner. Such a mailbox cannot be copied. Its owner can turn this off in webmail.",
};
export const whyCancelled = (reason: string) => CANCELLED[reason] ?? `${words(reason)}.`;

/** Kinds of failures. Each step is tried again by itself. */
const FAILED: Record<string, string> = {
  unavailable: "A mail server did not answer.",
  timeout: "A mail server took too long to answer.",
  busy: "A mail server is overloaded.",
  unauthorized: "A mail server did not accept the key of the move worker. Check its settings.",
  forbidden: "The key of the move worker lacks a right on a mail server. Set the server up again.",
  target_not_active: "The new server is not in use any more. Put it into use again, or cancel the move.",
  mail_names: "The DNS records of the customer no longer show the permanent mail names. The domain is only closed when they do.",
  incomplete: "Something in the domain was not compared yet, so it stays closed.",
  old_address: "The DNS entry of the domain still shows the old server. The old copy stays until this is right.",
  late_mail: "Mail arrived on the old server after the comparison. Look at the old mailboxes before the old copy is deleted.",
  not_elsewhere: "The domain is not on the new server, so the old copy stays.",
};
export const whyFailed = (error: string) => FAILED[error] ?? `The mail server gave an unexpected answer (${words(error).toLowerCase()}).`;

/** The mailboxes are open again at once, and nothing is lost. */
export const mayCancel = ({ status }: MailMove) => status === "planned" || status === "copying" || status === "closing";
/** Nobody can sign in at the moment. */
export const isClosed = ({ status }: MailMove) => status === "closing" || status === "redirecting";

/** How soon something new can be seen, in ms. */
export function pace(move: MailMove) {
  if (isClosed(move)) return 3000;
  if (move.status === "copying" || (move.status === "cancelled" && move.clean_at)) return 10_000;
  return move.status === "planned" || move.status === "opened" ? 30_000 : null;
}
