"use client";

import { FormDialog } from "../../components/dialog";
import { Loading } from "../../components/ui";
import { api } from "../../lib/api";
import type { Amount, ResellerTotal } from "../../lib/api-types";
import { AmountFields, amountsIn, leftOf } from "./amounts";

type Props = {
  customer: { id: string; name: string };
  close: () => void;
  done: (said: string) => Promise<unknown>;
};

/** Gives a customer a part of the total of its reseller, or changes it. `total` can still be loading. */
export function ChangeShare({ customer, start, least, total, loading, close, done }: Props & {
  start?: Amount;
  least?: Amount;
  total?: ResellerTotal | null;
  loading?: boolean;
}) {
  const left = total && leftOf(total);
  return (
    <FormDialog title={start ? `Change the share of ${customer.name}` : `Give ${customer.name} a share`} submit={start ? "Save the share" : "Give the share"} close={close} action={async (data) => {
      await api("put", "/api/v1/customers/{id}/share", { path: { id: customer.id }, body: amountsIn(data, start) });
      await done(start ? `The share of ${customer.name} was changed.` : `${customer.name} has a share now and can create mailboxes.`);
    }}>
      {(fields) => loading ? <Loading /> : (
        <>
          <p>
            All mailboxes of the customer together have room in this. It counts at once.
            {total && ` The plan is ${total.plan.name}, as for all customers of this total.`}
          </p>
          <AmountFields
            fields={fields}
            start={start}
            least={least}
            most={left ? { mailboxes: left.mailboxes + (start?.mailboxes ?? 0), storage_bytes: left.storage_bytes + (start?.storage_bytes ?? 0) } : undefined}
          />
          {least && <p className="text-muted-foreground">Storage in use is what the mailboxes may hold, not what is in them. To give less, make mailboxes smaller or delete some first.</p>}
        </>
      )}
    </FormDialog>
  );
}

export function EndShare({ customer, close, done }: Props) {
  return (
    <FormDialog title={`Take back the share of ${customer.name}?`} submit="Take it back" danger close={close} action={async () => {
      await api("delete", "/api/v1/customers/{id}/share", { path: { id: customer.id } });
      await done(`The share of ${customer.name} is back in the total.`);
    }}>
      <ul className="list-disc space-y-1 pl-5">
        <li>Nobody of the customer can open or send mail from then on. New mail still arrives and is kept.</li>
        <li>Nothing is deleted. Give it a share again, and everything works as before.</li>
        <li>The mailboxes and the storage can be given to others at once.</li>
      </ul>
    </FormDialog>
  );
}
