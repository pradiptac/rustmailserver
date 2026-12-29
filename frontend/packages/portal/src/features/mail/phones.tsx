"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Badge, Card, Loaded } from "../../components/ui";
import { useNotice } from "../../components/notice";
import { api } from "../../lib/api";
import type { Mailbox, Phone, Phones } from "../../lib/api-types";
import { dateTime, number } from "../../lib/format";
import { ApiFailure } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Choice, CopyValue } from "./parts";

const RULES = "/api/v1/customers/{id}/sign-in-rules/phones";

/**
 * Whether the operator offers ActiveSync. Without it nothing on the screens speaks of it, except
 * the page with the rules of the company. It is the same for all customers.
 */
export const useActiveSyncOffered = (customer: string | undefined) => useApi(RULES, customer ? { path: { id: customer } } : null).data?.offered ?? false;

/** The switch of the company. The operator has one above it, and each mailbox one below. */
export function PhoneRules({ customer, manage }: { customer: string; manage: boolean }) {
  const notify = useNotice();
  const where = { path: { id: customer } };
  const found = useApi(RULES, where);
  const [changing, setChanging] = useState(false);
  const rules = found.data;
  const on = rules?.active_sync ?? false;
  return (
    <Card
      title="Phones with ActiveSync"
      action={rules && <Badge tone={rules.offered && on ? "success" : "neutral"}>{!rules.offered ? "Not offered by this platform" : on ? "On" : "Off"}</Badge>}
    >
      <Loaded from={found}>
        {({ offered, active_sync, people, allowed, server }) => (
          <div className="space-y-4 text-sm">
            <p>
              ActiveSync brings mail, calendar and contacts to a phone with one account, and new mail appears at once. On most phones this kind of account is
              called “Exchange”.
            </p>
            {!offered ? (
              <p className="text-muted-foreground">Phones work without it too: mail with IMAP, calendar and contacts with CalDAV and CardDAV. Owners find the steps on the page “Security of my mailbox”.</p>
            ) : active_sync ? (
              <>
                <p>{number(allowed)} of {people === 1 ? "1 mailbox" : `${number(people)} mailboxes`} may use it. You choose that on the page of a mailbox, or for many at once in the list of mailboxes.</p>
                {server && <CopyValue label="Server that people enter on the phone" value={server} />}
              </>
            ) : (
              <p className="text-muted-foreground">It is off for all mailboxes. Phones can still use IMAP, CalDAV and CardDAV.</p>
            )}
            {!offered && active_sync && <p className="text-muted-foreground">Your own switch is still on. It works again if the platform offers ActiveSync again.</p>}
            {manage && (offered || active_sync) && <Button variant="outline" onClick={() => setChanging(true)}>{active_sync ? "Turn it off" : "Turn it on"}<span className="sr-only"> for phones</span></Button>}
          </div>
        )}
      </Loaded>
      {changing && rules && (
        <FormDialog
          title={on ? "Turn off ActiveSync for phones?" : "Allow phones with ActiveSync?"}
          submit={on ? "Turn it off" : "Turn it on"}
          close={() => setChanging(false)}
          action={async () => {
            found.set(await api("put", RULES, { ...where, body: { active_sync: !on } }));
            notify(on ? "Phones cannot use ActiveSync any more." : "Phones can use ActiveSync now.");
          }}
        >
          {on ? (
            <p>Phones that use it get no new mail, calendar entries or contacts from now on. One that is waiting for mail stops after 14 minutes at most. What is on the phones stays there, and mail programs go on working.</p>
          ) : (
            <>
              <p>{rules.allowed === rules.people ? "All mailboxes of people may use it then" : `${number(rules.allowed)} of ${number(rules.people)} mailboxes may use it then`}. You can forbid it for single ones.</p>
              <p>Nothing changes on phones that are set up already. The owners add an account to their phone, with an app password. The page “Security of my mailbox” leads them through it.</p>
            </>
          )}
        </FormDialog>
      )}
    </Card>
  );
}

const called = ({ name }: Phone) => name || "Phone without a name";

export function PhoneList({ items, remove, fixed }: { items: Phone[]; remove: (phone: Phone) => void; /** Cannot be changed now. */ fixed?: boolean }) {
  return (
    <ul className="divide-y rounded-lg border text-sm">
      {items.map((phone) => (
        <li key={phone.id} className="flex items-center justify-between gap-3 px-3 py-2.5">
          <span className="min-w-0">
            <span className="block font-medium wrap-anywhere">{called(phone)}</span>
            <span className="block text-muted-foreground wrap-anywhere">
              {[phone.last_seen_at && `last used ${dateTime(phone.last_seen_at)}`, phone.first_seen_at && `since ${dateTime(phone.first_seen_at)}`, `ID ${phone.device_id}`].filter(Boolean).join(", ")}
            </span>
          </span>
          {phone.removing ? (
            <span role="status" className="shrink-0 text-muted-foreground">Being removed…</span>
          ) : (
            <Button variant="outline" size="sm" className="shrink-0" disabled={fixed} onClick={() => remove(phone)}>Remove<span className="sr-only"> {called(phone)}, ID {phone.device_id}</span></Button>
          )}
        </li>
      ))}
    </ul>
  );
}

/** What the list knows, and since when. */
export const phonesAsOf = ({ checking, checked_at }: Phones) => (checking ? "Asking the mail server for the latest list…" : checked_at ? `As of ${dateTime(checked_at)}.` : "");
export const phonesBusy = ({ checking, items }: Phones) => checking || items.some(({ removing }) => removing);
export const removePhoneTitle = (phone: Phone) => `Remove “${called(phone)}”?`;

/** The same for the owner and an administrator: nobody shall believe that the phone is empty now. */
export const PhoneStays = () => (
  <>
    <p>The phone gets nothing new. Nothing on it is erased: mail, calendar and contacts that it has stay there.</p>
    <Alert tone="warning">It comes back by itself as long as its password is right. To keep it out, take its password away as well.</Alert>
  </>
);
/** One that went by itself meanwhile is no error. */
export async function removed<T>(request: Promise<T>): Promise<T | null> {
  try {
    return await request;
  } catch (error) {
    if (error instanceof ApiFailure && error.status === 404) return null;
    throw error;
  }
}

const AFTER = [
  ["only", "Only remove it", "For a phone that nobody uses any more."],
  ["passwords", "Also revoke all app passwords", "All phones and mail programs of this mailbox are signed out. The owner makes a new app password for each."],
  ["off", "Also turn off ActiveSync for this mailbox", "No phone can use it with ActiveSync until you allow it again. Mail programs go on working."],
] as const;

/** Phones that use the mailbox by ActiveSync. The mail server knows no others. */
export function PhonesOf({ box, changed }: { box: Mailbox; changed: (box: Mailbox) => void }) {
  const where = { path: { id: box.id } };
  const notify = useNotice();
  const known = useApi("/api/v1/mailboxes/{id}/phones", where, (data) => (phonesBusy(data) ? 3000 : null));
  const [removing, setRemoving] = useState<Phone | null>(null);
  const [after, setAfter] = useState<(typeof AFTER)[number][0]>("only");
  const ask = (phone: Phone) => {
    setAfter("only");
    setRemoving(phone);
  };
  return (
    <Card title="Phones" hint="Those that use ActiveSync. Phones with IMAP are not in this list, because the mail server does not tell them from other mail programs.">
      <Loaded from={known}>
        {(data) => (
          <div className="space-y-4 text-sm">
            {!data.active_sync ? (
              <p>{box.allowed.active_sync ? "ActiveSync is off for the whole company. You find the switch under the sign-in rules." : "ActiveSync is not allowed for this mailbox."}</p>
            ) : data.items.length > 0 ? (
              <PhoneList items={data.items} remove={ask} fixed={box.moving} />
            ) : (
              data.checked_at && <p>No phone uses it yet.</p>
            )}
            {data.active_sync && <p role="status" className="text-muted-foreground">{phonesAsOf(data)}</p>}
          </div>
        )}
      </Loaded>
      {removing && (
        <FormDialog
          title={removePhoneTitle(removing)}
          submit="Remove the phone"
          danger
          close={() => setRemoving(null)}
          action={async () => {
            const left = await removed(api("delete", "/api/v1/mailboxes/{id}/phones/{phone}", { path: { id: box.id, phone: removing.id } }));
            if (left) known.set(left);
            if (after === "passwords") changed(await api("delete", "/api/v1/mailboxes/{id}/app-passwords", where));
            if (after === "off") changed(await api("patch", "/api/v1/mailboxes/{id}", { ...where, body: { allowed: { active_sync: false } } }));
            if (!left || after !== "only") await known.reload();
            notify("The phone is being removed.");
          }}
        >
          <PhoneStays />
          <fieldset className="space-y-2">
            <legend className="mb-1.5 text-sm font-medium">What else shall happen?</legend>
            {AFTER.map(([what, label, hint]) => <Choice key={what} name="after" label={label} hint={hint} checked={after === what} onChange={() => setAfter(what)} />)}
          </fieldset>
          <p className="text-muted-foreground">Only one app password: the owner removes it on the page “Security of my mailbox”. If the phone uses the password of the mailbox itself, set a new one.</p>
        </FormDialog>
      )}
    </Card>
  );
}
