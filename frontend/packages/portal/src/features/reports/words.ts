import type { LogGap, LogMessage, MailboxSignIn, SignInWay } from "./types";

const day = new Intl.DateTimeFormat("en-IN", { dateStyle: "medium" });
const clock = new Intl.DateTimeFormat("en-IN", { timeStyle: "short" });
const at = (value: string) => `${day.format(new Date(value))}, ${clock.format(new Date(value))}`;

/** A time on one day names the day once. */
export function gapText({ from, to }: LogGap) {
  const one = day.format(new Date(from)) === day.format(new Date(to));
  const time = one
    ? `On ${day.format(new Date(from))} between ${clock.format(new Date(from))} and ${clock.format(new Date(to))}`
    : `Between ${at(from)} and ${at(to)}`;
  return `${time} the log has a gap.`;
}

/** Why the other side did not take it, as the end of a sentence. */
const REASONS: Record<string, string> = {
  try_later: "the other server asks to try again later",
  unreachable: "the other server does not answer",
  no_server: "this domain has no mail server, so check the spelling",
  no_such_address: "nobody has this address there",
  mailbox_full: "the mailbox is full",
  too_large: "the message is too large",
  not_wanted: "the other server does not want this message",
  insecure: "no safe connection was possible",
  other: "the other server gave another reason, see the details",
};
const why = (reason: string | null) => (reason && REASONS[reason]) || "the reason is not known";

export type Tone = "success" | "info" | "warning" | "error" | "neutral";

/** What became of a message for one recipient, in one plain sentence. */
export function outcome(message: Pick<LogMessage, "state" | "reason" | "direction" | "other_server" | "next_try">): { tone: Tone; text: string } {
  switch (message.state) {
    case "waiting":
      return { tone: "info", text: "On its way." };
    case "delayed":
      return { tone: "warning", text: `Delayed: ${why(message.reason)}.${message.next_try ? ` Next try ${at(message.next_try)}.` : ""}` };
    case "refused":
      return { tone: "error", text: `Not delivered: ${why(message.reason)}.` };
    case "expired":
      return { tone: "error", text: `Given up after many tries: ${why(message.reason)}.` };
    case "junk":
      return { tone: "warning", text: "In the junk folder." };
    case "sorted":
      return { tone: "success", text: "Accepted, then moved or removed by a rule of the mailbox." };
    case "to_list":
      return { tone: "success", text: "Handed to the list or forwarding address." };
    case "delivered":
      if (message.other_server) return { tone: "success", text: "Accepted by the other server." };
      if (message.direction !== "received") return { tone: "success", text: "Delivered." };
      if (message.reason === "folder") return { tone: "success", text: "In the mailbox. A rule put it into another folder." };
      if (message.reason === "duplicate") return { tone: "success", text: "The same message was in the mailbox already." };
      return { tone: "success", text: "In the mailbox." };
    default:
      return { tone: "neutral", text: "What happened to it is not known." };
  }
}

export const DIRECTIONS: Record<LogMessage["direction"], string> = {
  sent: "Sent",
  received: "Received",
  passed_on: "Passed on",
};

export const WAYS: Record<SignInWay, string> = {
  webmail: "Webmail",
  imap: "Mail program (IMAP)",
  pop3: "Mail program (POP3)",
  sending: "Sending (SMTP)",
  other: "Another way",
};
export const RESULTS: Record<MailboxSignIn["result"], readonly [tone: Tone, text: string]> = {
  ok: ["success", "Signed in"],
  wrong_password: ["error", "Wrong password"],
  code_missing: ["warning", "Needs an app password"],
  suspended: ["neutral", "Mailbox suspended"],
};

const DAY = 86_400_000;
/** Local midnight of a chosen day, moved by some days. */
export function midnight(value: string, plus: number) {
  const [year = 0, month = 1, date = 1] = value.split("-").map(Number);
  return new Date(year, month - 1, date + plus).toISOString();
}
/** The times that belong to a choice: a number of days until now, or two days with all their hours. */
export function periodOf(choice: string, from: string, to: string, now = Date.now()) {
  if (choice !== "days") return { from: new Date(now - Number(choice) * DAY).toISOString(), to: new Date(now).toISOString() };
  return { from: from ? midnight(from, 0) : undefined, to: to ? midnight(to, 1) : undefined };
}
