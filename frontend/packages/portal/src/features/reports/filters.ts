import type { Mailbox, paths } from "../../lib/api-types";

export const isShared = (box: Mailbox) => box.kind === "shared";
/** Filters of the list of mailboxes. */
export type MailboxFilters = NonNullable<paths["/api/v1/mailboxes"]["get"]["parameters"]["query"]>;
