/*
 * Types of the mail log and the sign-ins, written by hand after the outline of the API,
 * because openapi.json does not have these routes yet. When it has them: delete this file
 * and import the same names from `lib/api-types`.
 */
import type { Mailbox } from "../../lib/api-types";

/** Times without reports of the mail server. */
export type LogGap = { from: string; to: string };
export type Known = { kept_days: number; since: string | null; gaps: LogGap[] };

export type LogMessage = {
  id: string;
  at: string;
  direction: "sent" | "received" | "passed_on";
  mailbox: string | null;
  from: string | null;
  to: string;
  list: string | null;
  automatic: boolean;
  state: "waiting" | "delayed" | "delivered" | "junk" | "sorted" | "to_list" | "refused" | "expired";
  reason: string | null;
  answer: { code: number | null; text: string } | null;
  other_server: boolean | null;
  next_try: string | null;
  changed_at: string;
  size: number | null;
};
export type SignInWay = "webmail" | "imap" | "pop3" | "sending" | "other";
export type MailboxSignIn = {
  day: string;
  way: SignInWay;
  result: "ok" | "wrong_password" | "code_missing" | "suspended";
  address: string | null;
  app_password: string | null;
  count: number;
  first_at: string;
  last_at: string;
};
export type MailboxSignIns = Known & { last: { way: SignInWay; at: string }[]; sign_ins: MailboxSignIn[] };
export type UnknownRecipient = { address: string; tries: number; servers: number; last_at: string };

/** The generated type of a mailbox does not say its kind yet. */
export const isShared = (box: Mailbox) => (box as { kind?: string }).kind === "shared";
/** Filters of the list of mailboxes, with those that its generated type does not have yet. */
export type MailboxFilters = {
  kind?: "person" | "shared";
  search?: string;
  nearly_full?: boolean;
  unused_since?: string;
  limit?: number;
  status?: Mailbox["status"];
};

type Answer<T> = { responses: { 200: { content: { "application/json": T } } } };
type Period = { from?: string; to?: string };
type Id = { path: { id: string }; query?: Period };

/** A path says of every method whether it has it. */
type Route<T> = T & { [M in Exclude<"get" | "post" | "put" | "patch" | "delete", keyof T>]?: never };

declare module "../../lib/api-types" {
  interface paths {
    "/api/v1/mail-log": Route<{
      get: {
        parameters: {
          path?: never;
          query?: Period & {
            limit?: number; cursor?: string; address?: string; other?: string; direction?: LogMessage["direction"]; problems?: boolean;
          };
        };
      } & Answer<{ data: Known & { entries: LogMessage[] }; page: { next_cursor?: string | null } }>;
    }>;
    "/api/v1/mailboxes/{id}/sign-ins": Route<{ get: { parameters: Id } & Answer<{ data: MailboxSignIns }> }>;
    "/api/v1/domains/{id}/unknown-recipients": Route<{ get: { parameters: Id } & Answer<{ data: Known & { addresses: UnknownRecipient[] } }> }>;
  }
}
