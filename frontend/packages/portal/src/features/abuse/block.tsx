"use client";

import { FormDialog } from "../../components/dialog";
import { optional, text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { api } from "../../lib/api";
import type { AbuseCaseDetail } from "../../lib/api-types";

type Box = { id: string; address: string };

/** Stops a mailbox from sending. `direct`: no reseller is there that could end the block. */
export function BlockSending({ box, direct, close, done }: {
  box: Box;
  direct?: boolean;
  close: () => void;
  done: (opened: AbuseCaseDetail) => unknown;
}) {
  const notify = useNotice();
  const platform = useMe().tenant.kind === "platform";
  return (
    <FormDialog title={`Stop ${box.address} from sending?`} submit="Block sending" danger close={close} action={async (data) => {
      const opened = await api("post", "/api/v1/mailboxes/{id}/sending-block", {
        path: { id: box.id },
        body: { reason: text(data, "reason"), platform_only: platform },
      });
      await done(opened);
      notify(`${box.address} cannot send any more.`);
    }}>
      {(fields) => (
        <>
          <p>Do this if somebody else may know the password. What happens:</p>
          <ul className="list-disc space-y-1 pl-5">
            <li>Nobody can send from it, not with mail programs, not in webmail and no invitations. Mail still arrives and can be read.</li>
            <li>Its app passwords stop working for good, and mail that waits to be sent is cancelled.</li>
            <li>The administrators of the customer{platform && !direct ? " and of its reseller" : ""} get an email that says what to do.</li>
            <li>
              It can send again only after it got a new password and {platform ? "you allow" : "somebody allows"} it.
              {platform && !direct && " The reseller cannot do that, unless you choose “Let the reseller decide” in the case."}
            </li>
          </ul>
          <TextArea
            label="Reason"
            name="reason"
            hint="For the history of the case. The customer does not see it."
            error={fields.reason}
            maxLength={2000}
            required
          />
        </>
      )}
    </FormDialog>
  );
}

/** Only offered once the mailbox has a new password. */
export function AllowSending({ box, close, done }: { box: Box; close: () => void; done: () => unknown }) {
  const notify = useNotice();
  return (
    <FormDialog title={`Allow ${box.address} to send again?`} submit="Allow sending" close={close} action={async (data) => {
      await api("delete", "/api/v1/mailboxes/{id}/sending-block", { path: { id: box.id }, query: { reason: optional(data, "reason") } });
      await done();
      notify(`${box.address} can send again.`);
    }}>
      {(fields) => (
        <>
          <p>
            The mailbox has a new password. Ask its owner first whether the computers and phones with the old one were checked: a virus there
            would take the new password too.
          </p>
          <p>This closes the case. Its app passwords have to be made again, and cancelled mail has to be sent again.</p>
          <TextArea label="What you found out (optional)" name="reason" hint="For the history of the case. The customer does not see it." error={fields.reason} maxLength={2000} />
        </>
      )}
    </FormDialog>
  );
}

type Customer = { id: string; name: string };

/** Stops everything that leaves a customer. Only the platform can. */
export function BlockCustomerSending({ customer, close, done }: { customer: Customer; close: () => void; done: () => unknown }) {
  const notify = useNotice();
  return (
    <FormDialog title={`Stop all mailboxes of ${customer.name} from sending?`} submit="Block sending" danger close={close} action={async (data) => {
      await api("post", "/api/v1/customers/{id}/sending-block", { path: { id: customer.id }, body: { reason: text(data, "reason") } });
      await done();
      notify(`${customer.name} cannot send any more.`);
    }}>
      {(fields) => (
        <>
          <p>Do this if somebody has broken in at the customer. What happens:</p>
          <ul className="list-disc space-y-1 pl-5">
            <li>None of its mailboxes can send, and its forwarding addresses do not pass mail on: whoever writes to one gets an error.</li>
            <li>Mail still arrives in the mailboxes, and people can sign in and read.</li>
            <li>The administrators of the customer and of its reseller get an email that says what to do.</li>
            <li>Only the platform can allow sending again.</li>
          </ul>
          <TextArea label="Reason" name="reason" hint="For the history of the case. The customer does not see it." error={fields.reason} maxLength={2000} required />
        </>
      )}
    </FormDialog>
  );
}

export function AllowCustomerSending({ customer, close, done }: { customer: Customer; close: () => void; done: () => unknown }) {
  const notify = useNotice();
  return (
    <FormDialog title={`Allow ${customer.name} to send again?`} submit="Allow sending" close={close} action={async (data) => {
      await api("delete", "/api/v1/customers/{id}/sending-block", { path: { id: customer.id }, query: { reason: optional(data, "reason") } });
      await done();
      notify(`${customer.name} can send again.`);
    }}>
      {(fields) => (
        <>
          <p>Ask the customer first how somebody got the passwords, and whether that has ended. Otherwise the same happens again.</p>
          <p>This closes the case. Mailboxes that were blocked themselves stay blocked until each has a new password and is allowed again.</p>
          <TextArea label="What you found out (optional)" name="reason" hint="For the history of the case. The customer does not see it." error={fields.reason} maxLength={2000} />
        </>
      )}
    </FormDialog>
  );
}
