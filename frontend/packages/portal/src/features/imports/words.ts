import { bytes, date, number } from "../../lib/format.ts";
import type { MailImport, MailImportDetail, MailImportMailbox } from "../../lib/api-types";

/** `what` is the matter, and what helps. */
export type Problem = {
  what: string;
  help: string;
  /** Who does the next step: a person, here or at the old provider; or nobody, it goes on by itself. */
  who: "person" | "nobody";
  /** Helped by entering the user or the password again, by another server, or by "Check again". */
  how?: "password" | "server" | "check";
};

const person = (what: string, help: string, how?: Problem["how"]): Problem => ({ what, help, who: "person", how });
const waits = (what: string, help = "We try again by ourselves."): Problem => ({ what, help, who: "nobody" });
const SERVER = "Ask your old provider for the right server name, then start a new import with it.";

/** The words of the API. A test compares them with its description. */
export const PROBLEMS: Record<string, Problem> = {
  sign_in_refused: person("The old provider does not accept the user name or the password.", "Enter them again. Some providers also refuse as long as IMAP is switched off in the old mailbox.", "password"),
  app_password_needed: person("The old provider wants an app password instead of the usual one.", "Create one there and enter it here.", "password"),
  password_other_server: person("This password was entered for another server.", "We send it only where it belongs. Enter it again.", "password"),
  password_gone: person("We have deleted the password, because we keep it only for a short time.", "Enter it again.", "password"),
  switched_off: person("Mail programs may not read the old mailbox.", "Switch on IMAP or POP3 in its settings, then check again.", "check"),
  all_mail_hidden: person("Google hides the folder “All Mail”.", "In Gmail, open Settings, then Labels, and tick “Show in IMAP” for All Mail. Then check again.", "check"),
  no_sign_in_method: person("The old server offers no way to sign in that we can use.", SERVER),
  no_encryption: person("The old server offers no encrypted connection, so we do not send it a password.", SERVER),
  certificate: person("The certificate of the old server does not belong to its name.", SERVER),
  address_invalid: person("The name of the old server is not valid.", SERVER),
  address_refused: person("The old server is not on the public internet, or it is one of ours.", SERVER),
  microsoft_consent: person("Nobody has allowed us to read the mailboxes at Microsoft, or not any more.", "Connect Microsoft 365 again, then check again.", "check"),
  microsoft_permission: person("Microsoft does not let us into this mailbox yet.", "Run the commands below. Microsoft can need an hour to take them over. Then check again.", "check"),
  folders_unread: person("The old server does not let us read some folders, so their mail is missing here.", "Ask your old provider about them, or save their mail yourself. We try again with each look, until the import ends.", "check"),
  microsoft_domain: person("The address at Microsoft is not in one of your domains here any more.", "Add its domain again, then check again. Or take this mailbox out.", "check"),
  microsoft_app: person("The connection of the platform to Microsoft does not work.", "Please ask your support."),
  mailbox_full: person("The new mailbox is almost full.", "Make it larger. The import then goes on by itself."),
  encrypted_mailbox: person("The new mailbox encrypts its mail with a key of its owner, so we cannot see what is there already.", "Its owner switches this off until the import has ended."),
  too_much: person("The old mailbox has more folders or messages than we can copy.", "Please ask your support."),
  address_unknown: waits("The old server was not found."),
  unreachable: waits("The old server does not answer."),
  timeout: waits("The old server takes too long to answer."),
  connection_lost: waits("The connection to the old server broke off."),
  wrong_sizes: waits("The old server sends much more than it says.", "We go on more slowly, one message at a time."),
  throttled: waits("The old provider asks us to go slower."),
  protocol: waits("The old server gave an answer that we do not understand."),
  incomplete: person("The import ended before everything was read.", "Start another import for the rest."),
  folder_refused: waits("The old server does not open a folder.", "We copy the others first and try this one again."),
  earlier_import: waits("An earlier import into this mailbox is still being stopped.", "This takes a few minutes."),
  folder_gone: waits("A folder of the old mailbox has just changed."),
  provider_limit: waits("Today’s limit of the old provider is reached.", "It goes on tomorrow by itself."),
  too_many_sign_ins: waits("There were too many wrong passwords.", "We wait an hour, so that the old provider does not lock the mailbox."),
  too_many_servers: waits("Too many servers that do not answer were tried in the last hour.", "We go on within an hour."),
  mail_server: waits("Our mail server does not answer at the moment."),
  domain_moving: waits("The domain is being moved to another server.", "The import goes on afterwards."),
  suspended: waits("The new mailbox, its domain or the account is suspended.", "The import goes on once that has ended."),
  mailbox_deleted: person("The new mailbox was deleted.", "What was imported is gone with it."),
  blocked: person("The new mailbox was blocked, because it looks as if somebody else uses it.", "See its page for what to do."),
};

export const problemOf = (word: string): Problem =>
  PROBLEMS[word] ?? person("Something is in the way that we do not know.", "Please ask your support.");

/** Without one successful sign-in the server itself may be wrong. While mail is copied, it only stopped for a while. */
function neverReached(word: string, { host, corrects }: Server): Problem | null {
  const fix = (help: string) =>
    corrects ? { help, who: "person", how: "server" } as const : { help: "We try again by ourselves. If it stays like this, ask your support.", who: "nobody" } as const;
  const wrong = { help: "Ask your old provider for the right server, then change it here.", who: "person", how: "server" } as const;
  switch (word) {
    case "address_unknown": return { what: `We could not find ${host}.`, ...fix("Check the name of the server.") };
    case "unreachable": return { what: `We could not reach ${host}.`, ...fix("Check the name of the server and the port.") };
    case "timeout": return { what: `${host} does not answer.`, ...fix("Check the name of the server and the port.") };
    case "connection_lost": return { what: `${host} ended the connection at once.`, ...fix("Check the name of the server, the port and the kind.") };
    case "protocol": return { what: `${host} does not answer like a mail server.`, ...fix("Check the name of the server, the port and the kind.") };
    case "throttled": return waits(`${host} asks us to come back later.`, "We try again by ourselves. You can start as soon as the sign-in works.");
    case "certificate": case "no_encryption": case "no_sign_in_method": case "address_invalid": case "address_refused":
      return corrects ? { what: problemOf(word).what, ...wrong } : problemOf(word);
    default: return null;
  }
}

/** The old server of an import, and whether people can choose another one now. */
type Server = { host: string; corrects: boolean };

/** After the end nothing goes on by itself, and nothing can be entered again. */
export function problemOfBox(box: Pick<MailImportMailbox, "problem" | "state">, server: Server): Problem | null {
  if (!box.problem) return null;
  const problem = problemOf(box.problem);
  if (box.state === "stopped") return person(problem.what, "This was stopped, so we do not try it any more.");
  if (box.state === "ended") return person(problem.what, "Not everything came along. Save what is missing at your old provider, or start another import.");
  return (box.state === "checking" && neverReached(box.problem, server)) || problem;
}

/** As long as no sign-in worked, the server may be the wrong one. Afterwards the API refuses another. */
export const canChangeServer = (item: Pick<MailImportDetail, "state" | "provider" | "ended_at" | "mailboxes">) =>
  !item.ended_at && item.provider !== "microsoft" && item.mailboxes.every((box) => !box.checked_at && !box.last_round_at);

/** Those from which nothing came yet, while the others are done. */
export const missingOf = (mailboxes: readonly MailImportMailbox[]) =>
  mailboxes.filter((box) => box.state !== "ended" && box.state !== "stopped" && !box.last_round_at);

/** More was found than there is room for, and it has not come yet. */
export const tooLarge = (box: MailImportMailbox) =>
  box.fits === false && !box.last_round_at && (box.state === "ready" || box.state === "running");

const named = (boxes: readonly MailImportMailbox[]) =>
  boxes.length > 3 ? `${number(boxes.length)} mailboxes` : boxes.map((box) => box.address).join(", ").replace(/, ([^,]+)$/, " and $1");

export const STEPS = ["Choose the mailboxes", "Check", "Copy", "Switch over"] as const;
type Step = 1 | 2 | 3 | 4;
/** What a person should know or do now. One for each state, so that nobody has to guess. */
export type Next = {
  tone: "info" | "warning" | "success" | "neutral";
  title: string;
  text: string;
  /** Of the four steps, from 0; 4 when all is done. */
  step: Step;
  action?: "domain";
};

/** "Do not close the old accounts" is a part of every one of them until the end. */
/**
 * How many sign-ins are being tried before the start. The API counts one that was refused
 * as `checking` as well, until somebody corrects it.
 */
export const tryingNow = ({ state, counts }: Pick<MailImport, "state" | "counts">) =>
  state === "checking" ? Math.max(0, counts.checking - counts.problems) : 0;

export function nextOf(item: MailImport, mailboxes: readonly MailImportMailbox[] = []): Next {
  const { counts, state } = item;
  if (state === "stopped") {
    return {
      tone: "neutral", step: 4, title: "This import was stopped.",
      text: "What was copied stays in the new mailboxes, and we have deleted the old passwords. The old mailboxes were not changed.",
    };
  }
  if (state === "ended") {
    if (counts.problems > 0 || counts.failed_messages > 0) {
      return {
        tone: "warning", step: 4, title: "The import has ended, but not everything came along.",
        text: "See below what is missing. It is still in the old mailboxes, so save it before you close the old accounts. We have deleted the old passwords.",
      };
    }
    return {
      tone: "success", step: 4, title: "The import has ended.",
      text: "We have deleted the old passwords. Look into a few of the new mailboxes before you close the old accounts. Contacts and calendars do not come along with an import.",
    };
  }
  if (state === "finishing") {
    return {
      tone: "info", step: 3, title: "We look into the old mailboxes one last time.",
      text: "Do not close the old accounts before this import says that it has ended.",
    };
  }
  if (state === "checking") {
    return tryingNow(item) > 0
      ? { tone: "info", step: 1, title: "We are signing in to the old mailboxes.", text: "This usually takes less than a minute. Nothing is copied yet." }
      : counts.ready > 0
        ? {
            tone: "info", step: 1,
            title: counts.problems === 0 ? "All sign-ins work. You can start." : `${number(counts.ready)} of ${number(counts.mailboxes - counts.stopped)} sign-ins work.`,
            text: counts.problems === 0
              ? "Nothing is copied before you start. The old mailboxes stay as they are."
              : "Correct the others below, or start with those that work. The others join as soon as they work.",
          }
        : { tone: "warning", step: 1, title: "No sign-in works yet.", text: "See below what each old mailbox needs." };
  }
  if (item.switched_at && counts.found_messages > counts.copied_messages + counts.known_messages + counts.failed_messages && !item.ends_at) {
    return {
      tone: "info", step: 3, title: "New mail arrives here now, and old mail is still being copied.",
      text: "Large mailboxes can take weeks, because some providers hand out only a part each day. The import goes on until it is done. Do not close the old accounts before it says that it has ended.",
    };
  }
  if (item.switched_at) {
    return {
      tone: "info", step: 3, title: "New mail arrives here now.",
      text: `Some may still reach the old mailboxes, so we go on looking there${item.ends_at ? ` until ${date(item.ends_at)}` : ""}. Do not close the old accounts before then.`,
    };
  }
  if (state === "waiting_for_mx") {
    const missing = missingOf(mailboxes);
    if (missing.length > 0) {
      return {
        tone: "warning", step: 3, title: `Nothing came yet from ${named(missing)}.`,
        text: `The old mail of the others is here. You can choose: first correct what is in the way below, or change the MX record of ${item.domain_name} without that mail. The MX record says where new mail goes. What is missing can still come afterwards, as long as this import has not ended. Do not close the old accounts before then.`,
        action: "domain",
      };
    }
    return {
      tone: "warning", step: 3, title: "Now change the MX record.",
      text: `The old mail is here, but new mail for ${item.domain_name} still goes to the old provider. The MX record says where new mail goes. The page of the domain shows what to enter. Do not close the old accounts before this import says that it has ended.`,
      action: "domain",
    };
  }
  return {
    tone: "info", step: 2, title: "The old mail is being copied.",
    text: "This can take hours, with large mailboxes days. You can leave this page. Do not change the MX record yet (it says where new mail goes), and do not close the old accounts: we tell you by email when it is time.",
  };
}

/** How much of what was found is here. Null as long as nobody counted. */
export function progressOf(of: Pick<MailImportMailbox, "found_messages" | "copied_messages" | "known_messages" | "held_messages" | "failed_messages">) {
  const total = of.found_messages ?? null;
  if (total === null) return null;
  // New mail arrives while we copy, so more can be here than was found at first.
  const here = Math.min(of.copied_messages + of.known_messages, total);
  return { here, total, share: total === 0 ? 1 : here / total };
}

/** The day on which we delete the password, if it is near and somebody should enter it again. */
export function passwordEnds(box: Pick<MailImportMailbox, "password_until" | "ended_at">, now = Date.now()): string | null {
  const until = box.password_until;
  return until && !box.ended_at && Date.parse(until) - now < 7 * 86_400_000 ? until : null;
}

export const mailFound = (messages: number, size: number) =>
  `${number(messages)} ${messages === 1 ? "message" : "messages"}, ${bytes(size)}`;

/** The addresses of a domain as a table in which only the passwords are missing. */
export const tableFor = (addresses: readonly string[], microsoft = false) => {
  const cell = (value: string) => (/[",\n]/.test(value) ? `"${value.replaceAll('"', '""')}"` : value);
  return [microsoft ? "address,user" : "address,user,password", ...addresses.map((one) => `${cell(one)},${cell(one)}${microsoft ? "" : ","}`), ""].join("\n");
};

/** What is wrong in which row, for rows typed here and for those of a file. */
export const rowErrors = (fields: Record<string, string>) =>
  Object.entries(fields)
    .flatMap(([key, text]) => {
      const found = /^(\d+)\.(\w+)$/.exec(key);
      return found ? [{ row: Number(found[1]), column: found[2] ?? "", text }] : [];
    })
    .sort((a, b) => a.row - b.row);
