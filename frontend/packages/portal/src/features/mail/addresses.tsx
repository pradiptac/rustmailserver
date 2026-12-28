"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { api } from "../../lib/api";
import type { Mailbox } from "../../lib/api-types";
import { ApiFailure } from "../../lib/session";
import { Alert } from "../../ui/alert";

type Part = { box: Mailbox; changed: (box: Mailbox) => void; close: () => void };

const split = (address: string) => [address.slice(0, address.indexOf("@")), address.slice(address.indexOf("@"))] as const;
/** Many people type the whole address out of habit. */
const whole = (typed: string, at: string) => (typed.includes("@") ? typed : `${typed}${at}`);

function LocalPart({ label, at, error, hint, ...input }: { label: string; at: string; error?: string; hint?: string; name: string; defaultValue?: string }) {
  return <Field {...input} label={`${label}, before ${at}`} hint={hint} error={error} autoCapitalize="none" autoComplete="off" spellCheck={false} required />;
}

/** Another main address, for example after a wedding or a typing error. */
export function ChangeAddress({ box, changed, close }: Part) {
  const notify = useNotice();
  const shared = box.kind === "shared";
  const [local, at] = split(box.address);
  return (
    <FormDialog
      title={`Change the address ${box.address}`}
      submit="Change address"
      close={close}
      action={async (data) => {
        const address = whole(text(data, "local").trim(), at);
        if (address.toLowerCase() === box.address) throw new ApiFailure(0, "SAME", "", { address: "This is the present address." });
        const now = await api("post", "/api/v1/mailboxes/{id}/address", { path: { id: box.id }, body: { address } });
        changed(now);
        notify(`The new address is ${now.address}. It works in a few seconds.`);
      }}
    >
      {(fields) => (
        <>
          <LocalPart label="New name" name="local" at={at} defaultValue={local} error={fields.address} />
          <ul className="list-disc space-y-1 pl-5">
            <li>All mail, folders and settings stay.</li>
            <li>{box.address} stays as an alias, so mail to it still arrives.</li>
            {shared ? (
              <li>Members find the mailbox under its new address.</li>
            ) : (
              <li>The person can sign in with the new or the old address, and with the same password. Mail programs go on working.</li>
            )}
            <li>
              Receivers see the new address as sender only after {shared ? "each member has" : "the person has"} chosen it: in a mail program, it
              has to be entered. In webmail it is there by itself, without a signature.
            </li>
          </ul>
          <p className="text-muted-foreground">Tell {shared ? "the members" : "the person"} about it. This is possible three times in 30 days.</p>
        </>
      )}
    </FormDialog>
  );
}

/** What everybody should know before somebody else gets an address. */
function Consequences({ address }: { address: string }) {
  return (
    <Alert tone="warning">
      <p className="font-medium">Whoever gets the address next also gets mail that is meant for the person before.</p>
      <p>
        This can be private mail, and links for a new password of a bank, a shop or another website where the person used {address}. Give
        the address only to somebody who may see that.
      </p>
      <p>
        The address is usually free after about 15 minutes. If other servers still have mail for it, it takes longer, in rare cases days: that mail
        goes back to its senders first, so that nobody else gets it.
      </p>
    </Alert>
  );
}

/** In the window that deletes a mailbox. */
export function ReleaseChoice({ box }: { box: Mailbox }) {
  const [release, setRelease] = useState(false);
  return (
    <div className="space-y-3">
      <Checkbox
        name="release_address"
        label="Let me use the address again soon"
        hint={`For a new mailbox, an alias, a list or a forwarding address. That takes about 15 minutes. Otherwise ${box.address} is free only when the mailbox is destroyed, after 30 days.`}
        checked={release}
        onChange={(event) => setRelease(event.target.checked)}
      />
      {release && <Consequences address={box.address} />}
    </div>
  );
}

/** Takes a deletion or a suspension back. If somebody else has the address now, it asks for another one. */
export function RestoreMailbox({ box, deleted, changed, close }: Part & { deleted: boolean }) {
  const [taken, setTaken] = useState(false);
  const shared = box.kind === "shared";
  const [, at] = split(box.address);
  return (
    <FormDialog
      title={`Restore ${box.address}?`}
      submit="Restore mailbox"
      close={close}
      action={async (data) => {
        const typed = text(data, "local").trim();
        try {
          changed(await api("post", "/api/v1/mailboxes/{id}/restore", { path: { id: box.id }, body: typed ? { address: whole(typed, at) } : {} }));
        } catch (failure) {
          if (!(failure instanceof ApiFailure) || failure.code !== "ADDRESS_TAKEN") throw failure;
          if (typed) throw new ApiFailure(failure.status, failure.code, "", { address: "Somebody has this address already. Choose another one." });
          setTaken(true);
          return false;
        }
      }}
    >
      {(fields) => (
        <>
          <p>
            {deleted
              ? `The mailbox is back with all its mail, its ${shared ? "members" : "password"} and its aliases. If it was suspended before, it is suspended again.`
              : shared ? "Its members can open it again." : "The person can sign in and send again, with the same password."}
            {(deleted || box.access === "refused") && " Mail that was refused meanwhile does not come back."}
          </p>
          {deleted && box.address_released && !taken && (
            <p>Its address was free to be used again. If nobody has it, the mailbox gets it back.</p>
          )}
          {taken && (
            <>
              <Alert tone="warning" role="alert">{box.address} belongs to somebody else now. Give this mailbox another address.</Alert>
              <LocalPart label="New name" name="local" at={at} error={fields.address} hint="The person signs in with it. Aliases that somebody else has now do not come back." />
            </>
          )}
        </>
      )}
    </FormDialog>
  );
}

/** For a mailbox that is deleted already. */
export function FreeAddress({ box, changed, close }: Part) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Use ${box.address} again?`}
      submit="Free the address"
      danger
      close={close}
      action={async () => {
        changed(await api("delete", "/api/v1/mailboxes/{id}", { path: { id: box.id }, query: { release_address: true } }));
        notify(`${box.address} is free in a moment.`);
      }}
    >
      <p>
        The address{box.aliases.length > 0 && " and its aliases"} can then be given to a new mailbox, an alias, a list or a forwarding address. The
        deleted mailbox stays as it is, and you can still restore it.
      </p>
      <Consequences address={box.address} />
    </FormDialog>
  );
}
