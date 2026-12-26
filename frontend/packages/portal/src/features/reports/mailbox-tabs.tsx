"use client";

import { useMe } from "../../components/shell";
import type { Tab } from "../../components/tabs";
import type { Mailbox } from "../../lib/api-types";
import { may } from "../../lib/roles";
import { MAIL_LOG } from "../../lib/support";
import { AuditLog } from "../security/audit-log";
import { MailLog } from "./find-email";
import { SignInsOf } from "./sign-ins";
import { isShared } from "./types";

/** Further tabs for the page of a mailbox. `false` stands for what this person may not see. */
export function useMailboxReports(box: Mailbox): (Tab | false)[] {
  const me = useMe();
  const log = may(me, MAIL_LOG);
  // Members of a shared mailbox sign in as themselves.
  const shared = isShared(box);
  return [
    log && {
      id: "email-log",
      label: "Find an email",
      content: (
        <section className="space-y-4">
          <div className="space-y-1">
            <h2 className="text-lg font-semibold tracking-tight">Find an email</h2>
            <p className="max-w-prose text-sm text-muted-foreground">
              Was it sent, did it arrive, and if not, why? You see addresses and times, never subjects or contents.
            </p>
          </div>
          <MailLog addresses={[box.address, ...box.aliases]} />
        </section>
      ),
    },
    log && !shared && {
      id: "sign-ins",
      label: "Sign-ins",
      content: (
        <>
          <p className="text-sm text-muted-foreground">Looking at the sign-ins is recorded in the audit log.</p>
          <SignInsOf mailbox={box.id} />
        </>
      ),
    },
    may(me, "audit:read") && { id: "changes", label: "Changes", content: <AuditLog resource={box.id} section /> },
  ];
}
