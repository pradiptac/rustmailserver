import type { Tone } from "@resellermail/portal/components/ui";
import type { MailMove, MailMoveStatus } from "@resellermail/portal/lib/api-types";
import { words } from "@resellermail/portal/lib/format";

export const MOVE_STATUS: Record<MailMoveStatus, readonly [Tone, string]> = {
  planned: ["info", "Planned"],
  copying: ["info", "Being copied"],
  closing: ["warning", "Closed, last copy"],
  redirecting: ["warning", "Closed, switching over"],
  opened: ["success", "Open on the new server"],
  finished: ["success", "Finished"],
  cancelled: ["neutral", "Cancelled"],
};
export const STATUSES = Object.keys(MOVE_STATUS) as MailMoveStatus[];

/** What cannot move, what to do about it. Also the word for why the move ended. */
const PROBLEMS: Record<string, string> = {
  encrypted_mailbox: "The stored mail is encrypted with a key of the owner, so nobody else can copy it. The owner has to switch this encryption off in webmail.",
  folders_too_deep: "There are folders inside folders, more than 10 levels deep. The owner has to move them further up.",
  unknown_kind_of_mailbox: "The old server has something here that the platform does not know, so it does not copy it. Look at the mailbox on the old server.",
  refused_message: "The new server does not accept a message. The owner has to delete it.",
};
export const whyNot = (problem: string) => PROBLEMS[problem] ?? `${words(problem)}.`;

const CANCELLED: Record<string, string> = {
  person: "Somebody cancelled it.",
  not_ready: "The domain could not be closed in time, because the copy was not ready. Start the move worker earlier next time, and plan a new move.",
  took_too_long: "The last copy took longer than an hour, and the customer should not wait any longer. Plan a new move for a quieter time.",
  domain_deleted: "The domain is no longer active on the platform.",
  no_second_domain: "It is no second name of the main domain any more, so it stayed where it was.",
};
export const whyCancelled = (reason: string) =>
  reason in PROBLEMS ? `Something in the domain cannot move. ${whyNot(reason)} See below which mailbox it is. Plan a new move afterwards.` : (CANCELLED[reason] ?? `${words(reason)}.`);

/** Kinds of failures. Each step is tried again by itself. */
const FAILED: Record<string, string> = {
  unavailable: "A mail server did not answer.",
  timeout: "A mail server took too long to answer.",
  busy: "A mail server is overloaded.",
  unauthorized: "A mail server did not accept the key of the move worker. Check its settings.",
  forbidden: "The key of the move worker lacks a right on a mail server. Set the server up again.",
  target_not_active: "The new server is not in use any more. Put it into use again, or cancel the move.",
  mail_names: "The DNS records of a domain do not show the permanent mail names, and the move only goes on when those of all its domains do. Ask the customer to correct them, or cancel the move.",
  old_rules: "The new server was set up by an older version and does not know lists and second domains yet. Set it up again, as described for upgrades. The move goes on by itself after that.",
  other_server: "A second name of the domain is on another mail server. End that it is a second name, or cancel this move and bring the two together first.",
  earlier_copy: "A second name of the domain still has the copy of an earlier move. It goes on when the move worker has deleted that one.",
  difference: "The two servers do not hold the same yet. What differs is copied again. If this stays, look at the comparison below and at both servers.",
  incomplete: "Something in the domain was not compared yet, so it stays closed. You do not have to do anything, unless this stays.",
  refused_message: "The new server does not accept a message, so the domain stays closed. Delete the message on the old server; see below which one it is.",
  old_address: "The DNS entry of the domain still shows the old server, so the old copy stays. Look at it under DNS entries, and correct it if it is made by hand.",
  late_mail: "The old server has more mail than was compared, so the old copy stays. Look at the old mailboxes, and bring over what is missing.",
  not_elsewhere: "The platform does not find the domain on the new server, so the old copy stays. Look at the domain on both servers before you delete anything.",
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
