import type { MailboxSignIn, MailLogGap as LogGap, MailLogMessage as LogMessage } from "../../lib/api-types";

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

/** Why the other side did not take it. */
const REASONS: Record<string, string> = {
  try_later: "The other server asks to try again later.",
  unreachable: "The other server does not answer.",
  no_server: "This domain has no mail server. Check the spelling.",
  no_such_address: "Nobody has this address there.",
  mailbox_full: "The mailbox is full.",
  too_large: "The message is too large.",
  not_wanted: "The other server does not want this message.",
  insecure: "No safe connection was possible.",
  other: "The other server gave another reason, see the details.",
};
const why = (reason?: string | null) => (reason && REASONS[reason]) || "The reason is not known.";

export type Tone = "success" | "info" | "warning" | "error" | "neutral";
export type Outcome = { tone: Tone; word: string; text: string };

/** What became of a message for one recipient: a word, and one plain sentence. */
export function outcome(message: Pick<LogMessage, "state" | "reason" | "direction" | "other_server" | "next_try">): Outcome {
  const arrived = (text: string): Outcome => ({ tone: "success", word: "Arrived", text });
  switch (message.state) {
    case "waiting":
      return { tone: "info", word: "On its way", text: "Our mail server is handing it over." };
    case "delayed":
      return { tone: "warning", word: "Delayed", text: `${why(message.reason)}${message.next_try ? ` Next try ${at(message.next_try)}.` : ""}` };
    case "refused":
      return { tone: "error", word: "Not delivered", text: why(message.reason) };
    case "expired":
      return { tone: "error", word: "Given up", text: `Not delivered after many tries. ${why(message.reason)}` };
    case "cancelled":
      return {
        tone: "error", word: "Cancelled",
        text: message.reason === "sending_stopped"
          ? "It was not delivered, because this mailbox was not allowed to send any more. Send it again when it can."
          : "It was taken out of the queue and not delivered. Whoever wrote it can send it again.",
      };
    case "unknown":
      return {
        tone: "neutral", word: "Not known",
        text: "Nobody reported how it ended, and it does not wait any more. Ask the recipient whether it is there.",
      };
    case "junk":
      return { tone: "warning", word: "Junk", text: "It is in the junk folder." };
    case "sorted":
      return { tone: "success", word: "Accepted", text: "A rule of the mailbox then moved or removed it." };
    case "to_list":
      return { tone: "success", word: "Accepted", text: "It went on to the list or forwarding address." };
    case "delivered":
      // Whether it is in the inbox or in the junk folder there, nobody tells us.
      if (message.other_server) return { tone: "success", word: "Accepted", text: "Their mail server has it. If they do not see it, ask them to look in junk mail." };
      if (message.reason === "folder") return arrived("It is in the mailbox. A rule put it into another folder.");
      if (message.reason === "duplicate") return arrived("The same message was in the mailbox already.");
      // A list or a forwarding address has no mailbox of its own.
      if (message.direction === "passed_on") return arrived("It was passed on and is in the mailbox of the recipient.");
      if (message.direction === "sent") return arrived("It is in the mailbox of the recipient.");
      return arrived("It is in the mailbox.");
    default:
      return { tone: "neutral", word: "Not known", text: "What happened to it is not known." };
  }
}

export const DIRECTIONS: Record<LogMessage["direction"], string> = {
  sent: "Sent",
  received: "Received",
  passed_on: "Passed on",
};

export const WAYS: Record<MailboxSignIn["way"], string> = {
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
  wrong_network: ["error", "Right password, network not allowed"],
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
