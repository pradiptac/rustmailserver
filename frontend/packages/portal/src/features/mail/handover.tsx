"use client";

import Link from "next/link";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, optional, text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { api } from "../../lib/api";
import type { HandedOver, Mailbox } from "../../lib/api-types";
import { number } from "../../lib/format";
import { LinkTo, useLinks } from "../../lib/links";
import { ApiFailure } from "../../lib/session";
import { Alert } from "../../ui/alert";
import { Progress } from "../../ui/progress";
import { folderOf, type Person } from "./choosing";
import { Choice, NAME_OF_SHARED, useIsCustomer, usePlanWord } from "./parts";
import { PeoplePicker } from "./people-picker";
import { TellMembers } from "./shared-details";
import { MOST_MEMBERS } from "./shared-mailboxes";

type Part = { box: Mailbox; changed: (box: Mailbox) => void; close: () => void };
export const domainOf = (address: string) => address.slice(address.indexOf("@") + 1);
/** Shorter ones say nothing to whoever reads the audit log later. */
const SHORTEST_REASON = 5;

/** Somebody has left: the address goes on as a shared mailbox of colleagues. */
export function HandOver({ box, changed, close }: Part) {
  const own = useIsCustomer();
  const notify = useNotice();
  const links = useLinks();
  const word = usePlanWord();
  const [people, setPeople] = useState<Person[]>([]);
  const [old, setOld] = useState(false);
  return (
    <FormDialog
      title={`Hand over ${box.address}`}
      submit="Hand over"
      danger
      close={close}
      action={async (data) => {
        const problems: Record<string, string> = {};
        if (people.length === 0) problems.members = "Choose at least one person.";
        const reason = optional(data, "reason");
        if (old && (reason ?? "").length < SHORTEST_REASON) problems.reason = "Say in a few words why the old mail is needed.";
        if (Object.keys(problems).length > 0) throw new ApiFailure(0, "INVALID", "", problems);
        changed(
          await api("post", "/api/v1/mailboxes/{id}/handover", {
            path: { id: box.id },
            body: { members: people.map(({ id }) => id), old_mail: old, reason: old ? reason : undefined, display_name: optional(data, "display_name") },
          }),
        );
        notify(`${box.address} is being handed over. This takes a few seconds.`);
      }}
    >
      {(fields) => (
        <>
          <p>For somebody who has left the company or cannot be reached. What happens:</p>
          <ul className="list-disc space-y-1 pl-5">
            <li>The person is signed out everywhere at once and cannot sign in any more.</li>
            <li>{box.address} becomes a shared mailbox. New mail arrives there for the people you choose.</li>
            <li>They can also write as {box.address}. Receivers may think that it is still the same person.</li>
          </ul>
          <PeoplePicker domain={{ id: box.domain, name: domainOf(box.address) }} peopleOnly without={box.id} most={MOST_MEMBERS} chosen={people} choose={setPeople} error={fields.members} />
          <fieldset className="space-y-2">
            <legend className="mb-1.5 text-sm font-medium">What do they see?</legend>
            <Choice name="mail" label="Only new mail" hint="The old mail stays closed. Nobody can read it." checked={!old} onChange={() => setOld(false)} />
            <Choice name="mail" label="New and old mail" hint="A copy of the old mail is put into a folder of the shared mailbox, without junk and trash." checked={old} onChange={() => setOld(true)} />
            {fields.old_mail && <p className="text-destructive">{fields.old_mail}</p>}
          </fieldset>
          {old && (
            <>
              <TextArea label="Why is the old mail needed?" name="reason" hint="Kept in the audit log with your name." error={fields.reason} maxLength={500} required />
              <Alert tone="warning">
                Private mail of the person can be among it. In many cases they have to agree first. Ask your lawyer if you are not sure.
              </Alert>
            </>
          )}
          <Field label="Name of the shared mailbox (optional)" name="display_name" defaultValue={box.display_name ?? ""} hint={NAME_OF_SHARED} error={fields.display_name} maxLength={200} />
          <p className="text-muted-foreground">
            The old mailbox is kept and counts in the {word} until you delete it. You can take the hand-over back{old && "; the person then needs an invitation to get in again"}.
            {!own && " The administrators of the customer get an email that you did this."}
            {own && links.imports && <> An import of old mail into this mailbox has to be ended first, under <Link href={links.imports} className="link">Bring old mail</Link>.</>}
          </p>
        </>
      )}
    </FormDialog>
  );
}

/** Why not all old mail is there. */
const PROBLEMS: Record<NonNullable<HandedOver["old_mail_problem"]>, string> = {
  encrypted: "The old mail was not copied, because the person had it encrypted. Nobody else can read it.",
  full: "The copy has stopped, because the shared mailbox would be too full for new mail.",
  shared_deleted: "The copy has stopped, because the shared mailbox was deleted.",
  messages_refused: "The mail server did not accept some of the messages. All others were copied.",
  other: "The copy has stopped because of an error of the mail server.",
};

function copied(box: Mailbox, count: number | null | undefined) {
  if (count === 0) return "There was no old mail to copy.";
  const place = `in the folder “${folderOf(box)}” of the shared mailbox.`;
  if (typeof count !== "number") return `The old mail was copied. It is ${place}`;
  return count === 1 ? `1 message was copied. It is ${place}` : `${number(count)} messages were copied. They are ${place}`;
}

/** At the top of the page of the closed mailbox. */
export function HandedOverNote({ box, to }: { box: Mailbox; to: HandedOver }) {
  const own = useIsCustomer();
  const word = usePlanWord();
  return (
    <Alert tone={to.old_mail === "failed" ? "error" : "info"}>
      <p className="font-medium">
        This mailbox was handed over. New mail arrives in the shared mailbox <LinkTo to="sharedMailbox" id={to.to}>{to.address}</LinkTo>.
      </p>
      <p>
        Nobody can sign in here. The mail that is in it is kept. It counts in the {word} until {own ? "you delete it" : "it is deleted"}.
      </p>
      {(to.old_mail === "waiting" || to.old_mail === "copying") && (
        <div className="space-y-1.5 pt-1">
          <p role="status">
            {to.old_mail === "waiting" || typeof to.total !== "number"
              ? "The old mail will be copied in a moment."
              : `The old mail is being copied: ${number(to.copied ?? 0)} of ${number(to.total)} messages.`}{" "}
            This goes on even if you leave this page. Do not delete the mailbox before it has ended.
          </p>
          {to.old_mail === "copying" && typeof to.total === "number" && to.total > 0 && <Progress value={to.copied ?? 0} max={to.total} aria-label="Copied messages" />}
        </div>
      )}
      {to.old_mail === "done" && <p>{copied(box, to.copied)}</p>}
      {to.old_mail === "failed" && (
        <>
          <p>{PROBLEMS[to.old_mail_problem ?? "other"]}</p>
          <p>
            {typeof to.copied === "number" && typeof to.total === "number" && `${number(to.copied)} of ${number(to.total)} messages are in the shared mailbox. `}
            Nothing is lost: all old mail is still in this closed mailbox.
          </p>
        </>
      )}
      {!!to.unreadable && (
        <p>
          {to.unreadable === 1 ? "1 message is" : `${number(to.unreadable)} messages are`} encrypted for the person. Colleagues cannot read {to.unreadable === 1 ? "its copy" : "their copies"}.
        </p>
      )}
      <TellMembers box={to.to} address={to.address} />
    </Alert>
  );
}

/**
 * The person is back. If the shared mailbox was destroyed or gave the address away, somebody else
 * may have it, and then it asks for another one.
 */
export function TakeBack({ box, to, changed, close }: Part & { to: HandedOver }) {
  const notify = useNotice();
  const [taken, setTaken] = useState(false);
  const at = domainOf(to.address);
  const whole = (name: string) => (name.includes("@") ? name : `${name}@${at}`);
  return (
    <FormDialog
      title={`Give ${box.address} back to the person?`}
      submit="Give the address back"
      close={close}
      action={async (data) => {
        const own = text(data, "own").trim();
        try {
          changed(
            await api("delete", "/api/v1/mailboxes/{id}/handover", {
              path: { id: box.id },
              body: { address_for_shared: whole(text(data, "local").trim()), ...(own && { address: whole(own) }) },
            }),
          );
        } catch (failure) {
          if (!(failure instanceof ApiFailure)) throw failure;
          const { status, code, fields } = failure;
          if (code !== "ADDRESS_TAKEN") {
            // Without this code it is about the only other address of this form.
            throw fields.address && !own ? new ApiFailure(status, code, "", { address_for_shared: fields.address }) : failure;
          }
          if (own) throw new ApiFailure(status, code, "", { address: fields.address ?? "Somebody has this address already. Choose another one." });
          setTaken(true);
          return false;
        }
        notify(`${own ? whole(own) : box.address} is being given to the person. This takes a few seconds.`);
      }}
    >
      {(fields) => (
        <>
          <ul className="list-disc space-y-1 pl-5">
            {!taken && <li>New mail to {box.address} arrives in the mailbox of the person again.</li>}
            <li>The shared mailbox stays with everything in it, also with the mail that arrived meanwhile. It needs another address.</li>
            {to.old_mail !== "none" && <li>The person needs a new password. Send an invitation afterwards: the password from before is gone for good.</li>}
          </ul>
          {taken && (
            <>
              <Alert tone="warning" role="alert">Somebody else has {box.address} by now. The person needs another address, and finds all old mail there.</Alert>
              <Field
                label={`New address of the person, before @${at}`}
                name="own"
                error={fields.address}
                autoCapitalize="none"
                autoComplete="off"
                spellCheck={false}
                autoFocus
                required
              />
            </>
          )}
          <Field
            label={`New address of the shared mailbox, before @${at}`}
            name="local"
            defaultValue={`${to.address.slice(0, to.address.indexOf("@"))}-team`}
            error={fields.address_for_shared}
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            required
          />
        </>
      )}
    </FormDialog>
  );
}
