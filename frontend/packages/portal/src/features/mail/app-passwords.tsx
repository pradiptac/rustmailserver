"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Card, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { Mailbox } from "../../lib/api-types";
import { date, dateTime } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { Button } from "../../ui/button";
import { OwnerPage } from "./parts";

/** What opens the mailbox besides its password, as the mail server had it at the last check. */
export function AppPasswords({ box, changed }: { box: Mailbox; changed: (box: Mailbox) => void }) {
  const [revoking, setRevoking] = useState(false);
  const known = useApi("/api/v1/mailboxes/{id}/app-passwords", { path: { id: box.id } }, (data) =>
    data.checking || data.revoking ? 2000 : null,
  );
  return (
    <Card
      title="App passwords"
      hint={
        <>
          The owner makes them on the page <OwnerPage />, one for each mail program or phone. Each opens the whole mailbox and works without the code of the
          two-step sign-in.
        </>
      }
    >
      <Loaded from={known}>
        {(data) => (
          <div className="space-y-4 text-sm">
            {data.items.length > 0 ? (
              <ul className="divide-y rounded-lg border">
                {data.items.map((item, index) => (
                  // Two can have the same description and date.
                  <li key={index} className="px-3 py-2.5">
                    <span className="block font-medium break-words">{item.description || "Without a name"}</span>
                    <span className="block text-muted-foreground">
                      {[
                        item.kind === "api_key" ? "API key" : "App password",
                        item.created_at && `made on ${date(item.created_at)}`,
                        item.expires_at ? `valid until ${date(item.expires_at)}` : "does not expire",
                      ].filter(Boolean).join(", ")}
                    </span>
                  </li>
                ))}
              </ul>
            ) : (
              data.checked_at && <p>There are none.</p>
            )}
            <div className="flex flex-wrap items-center justify-between gap-2">
              <p role="status" className="text-muted-foreground">
                {data.revoking
                  ? "They are being revoked…"
                  : data.checking
                    ? "Asking the mail server for the latest list…"
                    : data.checked_at && `As of ${dateTime(data.checked_at)}.`}
              </p>
              {data.items.length > 0 && !data.revoking && (
                <Button variant="destructive" size="sm" disabled={box.moving} onClick={() => setRevoking(true)}>
                  Revoke all
                </Button>
              )}
            </div>
          </div>
        )}
      </Loaded>
      {revoking && (
        <FormDialog
          title={`Revoke all app passwords of ${box.address}?`}
          submit="Revoke all"
          danger
          close={() => setRevoking(false)}
          action={async () => {
            changed(await api("delete", "/api/v1/mailboxes/{id}/app-passwords", { path: { id: box.id } }));
            await known.reload();
          }}
        >
          <p>
            The mail programs that use them are signed out within seconds. The owner can make new ones on the page “Security of my mailbox”. The password of the
            mailbox stays as it is: if somebody else may know it, set a new one instead, which revokes these as well.
          </p>
        </FormDialog>
      )}
    </Card>
  );
}
