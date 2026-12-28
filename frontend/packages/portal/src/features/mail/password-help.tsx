"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import { may } from "../../lib/roles";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { useIsCustomer } from "./parts";

/** Whether people of a customer may replace a forgotten password of their mailbox themselves. */
export function PasswordHelp({ customer }: { customer: string }) {
  const allowed = may(useMe(), "mailboxes:manage");
  const own = useIsCustomer();
  const notify = useNotice();
  const found = useApi("/api/v1/customers/{id}/password-help", allowed ? { path: { id: customer } } : null);
  const [changing, setChanging] = useState(false);
  if (!allowed) return null;
  const on = found.data?.enabled ?? true;
  return (
    <Card title="Forgotten passwords of mailboxes" action={found.data && <Badge tone={on ? "success" : "neutral"}>{on ? "People help themselves" : "Off"}</Badge>}>
      <Loaded from={found}>
        {() => (
          <div className="max-w-prose space-y-4 text-sm">
            <p>
              {on
                ? "Whoever has forgotten the password of a mailbox gets a code to a private address that they confirmed before, and chooses a new one."
                : `Whoever has forgotten the password of a mailbox has to ask ${own ? "you or another administrator" : "an administrator"}.`}
            </p>
            {on && <p className="text-muted-foreground">{own ? "Administrators get" : "The administrators of the customer get"} one email a day that says who did it.</p>}
            <Button variant="outline" onClick={() => setChanging(true)}>{on ? "Turn it off" : "Turn it on"}</Button>
          </div>
        )}
      </Loaded>
      {changing && (
        <FormDialog
          title={on ? "Turn this help off?" : "Turn this help on?"}
          submit={on ? "Turn it off" : "Turn it on"}
          close={() => setChanging(false)}
          action={async () => {
            found.set(await api("put", "/api/v1/customers/{id}/password-help", { path: { id: customer }, body: { enabled: !on } }));
            notify(on ? "Administrators help with forgotten passwords now." : "People can replace a forgotten password themselves.");
          }}
        >
          <p>
            {on
              ? "Then only an administrator can help somebody who has forgotten the password: with a link or with a new password on the page of the mailbox. Codes that were sent already stop working."
              : "Then people who have confirmed a private address can replace a forgotten password without you. Whoever can read that private mail can do it as well."}
          </p>
        </FormDialog>
      )}
    </Card>
  );
}
