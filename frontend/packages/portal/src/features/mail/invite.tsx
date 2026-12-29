"use client";

import { Send } from "lucide-react";
import { useState } from "react";
import { FormDialog, SecretDialog } from "../../components/dialog";
import { Checkbox, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useHome } from "../../components/shell";
import { Card, Facts } from "../../components/ui";
import { api } from "../../lib/api";
import type { Mailbox } from "../../lib/api-types";
import { dateTime } from "../../lib/format";
import { Button } from "../../ui/button";
import { Choice, CopyValue, OwnerPage, PasswordChoice, useIsCustomer } from "./parts";

type Way = "email" | "link" | "password";
/** How long an invitation can be used, as the API has it. */
const VALID = "3 days";

/** Which way the link takes to the person, and with `password` whether there is one at all. Read it with `chosenInvite`. */
export function InviteChoice({ password, fields }: { password?: boolean; fields: Record<string, string> }) {
  const [way, setWay] = useState<Way>("email");
  const choice = (value: Way, label: string, hint: string) => (
    <Choice name="way" value={value} label={label} hint={hint} checked={way === value} onChange={() => setWay(value)} />
  );
  return (
    <fieldset className="space-y-2">
      <legend className="mb-1.5 text-sm font-medium">{password ? "How does the person get in?" : "How does the link reach the person?"}</legend>
      {choice("email", "Send an invitation by email", "The person opens the link in it and chooses the password. Nobody else ever knows it.")}
      {way === "email" && (
        <div className="py-1.5">
          <Field
            label="Another email address of the person"
            name="invite_email"
            type="email"
            autoComplete="off"
            placeholder="asha@example.org"
            hint={`One that the person can read now, such as a private one. The link works for ${VALID}.`}
            error={fields["invite.email"]}
            required
          />
        </div>
      )}
      {choice("link", "Show me the link", `You pass it on yourself, for example in a chat. It works for ${VALID}, and only once.`)}
      {password && choice("password", "Set a password for the person", "You see it and have to tell it to the person.")}
      {way === "password" && <div className="border-s-2 ps-4"><PasswordChoice error={fields.password} /></div>}
      {fields.invite && <p className="text-sm text-destructive">{fields.invite}</p>}
    </fieldset>
  );
}

/** Undefined if a password was chosen instead. */
export function chosenInvite(data: FormData) {
  const way = text(data, "way");
  if (way === "password") return undefined;
  return way === "link" ? { link: true } : { email: text(data, "invite_email").trim() };
}

export type LinkToShow = { address: string; link: string };

/** A link that opens a mailbox, once. */
export function LinkShown({ address, link, close }: LinkToShow & { close: () => void }) {
  return (
    <SecretDialog title={`Link for ${address}`} close={close}>
      <CopyValue label="Link" value={link} />
      <p>
        Send it only to the person who uses the mailbox. Whoever opens it first chooses the password and can then read all mail.
      </p>
      <p className="text-muted-foreground">
        It works once and for {VALID}. If it gets lost, make a new one on the page of the mailbox: then this one stops working.
      </p>
    </SecretDialog>
  );
}

type Part = { box: Mailbox; changed: (box: Mailbox) => void };

/** Whether the owner can get in, and what helps if not. */
export function OwnerAccess({ box, changed, readOnly }: Part & { readOnly: boolean }) {
  const own = useIsCustomer();
  const { portal_url } = useHome();
  const [open, setOpen] = useState<"invite" | "cancel" | "recovery" | null>(null);
  const [shown, setShown] = useState<LinkToShow | null>(null);
  const { invitation, recovery, awaiting_password: waiting } = box;
  const close = () => setOpen(null);
  const until = invitation && (invitation.expired ? "It is too old and does not work any more." : `It works until ${dateTime(invitation.expires_at)}.`);
  const sent = invitation && (invitation.sent_to ? `The link was sent to ${invitation.sent_to}.` : "The link was shown to an administrator.");
  return (
    <Card title="Password of the owner">
      <div className="space-y-5 text-sm">
        {waiting ? (
          <div className="space-y-1">
            <p className="font-medium">The owner has not chosen a password yet.</p>
            <p className="text-muted-foreground">
              {invitation ? `${sent} ${until}` : "There is no invitation now. Send one, or set a password yourself."} Mail arrives and is kept.
            </p>
          </div>
        ) : invitation ? (
          <div className="space-y-1">
            <p className="font-medium">The owner can choose a new password.</p>
            <p className="text-muted-foreground">{sent} {until} The present password works until then.</p>
          </div>
        ) : (
          <p>
            The owner has a password and can change it on the page <OwnerPage />. If it is forgotten, send a link for a new one: then nobody but the owner
            knows it.
          </p>
        )}
        {!readOnly && (
          <div className="flex flex-wrap gap-2">
            <Button variant="outline" onClick={() => setOpen("invite")}>
              <Send aria-hidden />
              {waiting ? (invitation ? "Invite again" : "Invite the owner") : "Send a link for a new password"}
            </Button>
            {invitation && <Button variant="ghost" onClick={() => setOpen("cancel")}>Cancel invitation</Button>}
          </div>
        )}
        <div className="border-t pt-5">
          <Facts items={[["Private address for a forgotten password", recovery?.email_hint ?? "None"]]} />
          <p className="mt-2 text-muted-foreground">
            {!recovery
              ? "The owner can add one on the sign-in page of the webmail, under “Forgot your password?”. A code goes there if the password is forgotten."
              : new Date(recovery.usable_from) > new Date()
                ? `It was changed. For safety, codes go there only from ${dateTime(recovery.usable_from)}.`
                : `If the password is forgotten, a code goes there, and ${own ? "you are" : "nobody is"} not needed for it.`}
          </p>
          {/* Of the brand, which only its own customers have in their address bar. */}
          {!recovery && own && <div className="mt-3"><CopyValue label="Page for the owner to add it" value={new URL("/mailbox/recovery", portal_url).href} /></div>}
          {recovery && !readOnly && <Button variant="outline" size="sm" className="mt-3" onClick={() => setOpen("recovery")}>Remove private address</Button>}
        </div>
      </div>
      {open === "invite" && <InviteOwner box={box} changed={changed} close={close} show={setShown} />}
      {open === "cancel" && <CancelInvitation box={box} changed={changed} close={close} />}
      {open === "recovery" && <RemoveRecovery box={box} changed={changed} close={close} />}
      {shown && <LinkShown {...shown} close={() => setShown(null)} />}
    </Card>
  );
}

function InviteOwner({ box, changed, close, show }: Part & { close: () => void; show: (link: LinkToShow) => void }) {
  const notify = useNotice();
  const waiting = box.awaiting_password;
  return (
    <FormDialog
      title={waiting ? `Invite the owner of ${box.address}` : `Link for a new password of ${box.address}`}
      submit="Make the link"
      close={close}
      action={async (data) => {
        const invite = chosenInvite(data);
        const { invitation_link: link, ...now } = await api("post", "/api/v1/mailboxes/{id}/invitation", {
          path: { id: box.id },
          body: { ...invite, lock: data.has("lock") },
        });
        changed(now);
        if (link) show({ address: box.address, link });
        else notify(`The invitation is on its way to ${invite?.email ?? "the person"}.`);
      }}
    >
      {(fields) => (
        <>
          <p>With the link, the person chooses a password without telling it to anybody. {box.invitation && "The link from before stops working."}</p>
          <InviteChoice fields={fields} />
          {!waiting && (
            <Checkbox
              name="lock"
              label="Stop the present password now"
              hint="For a password that somebody else may know. Nobody can sign in until a new one is chosen, and app passwords stop working too."
            />
          )}
          {!waiting && box.recovery && (
            <p>
              The private address for a forgotten password, {box.recovery.email_hint}, is removed: at once if you stop the present password, otherwise when
              a new one is chosen. It stays only if you send the link to that address and it is older than 30 days.
            </p>
          )}
          {!waiting && (
            <p className="text-muted-foreground">
              A new password signs all mail programs out, and app passwords have to be made again. Two-step sign-in stays. Your name appears in
              the audit log.
            </p>
          )}
        </>
      )}
    </FormDialog>
  );
}

function CancelInvitation({ box, changed, close }: Part & { close: () => void }) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Cancel the invitation for ${box.address}?`}
      submit="Cancel invitation"
      cancel="Keep it"
      danger
      close={close}
      action={async () => {
        changed(await api("delete", "/api/v1/mailboxes/{id}/invitation", { path: { id: box.id } }));
        notify("The link does not work any more.");
      }}
    >
      <p>
        The link stops working. {box.awaiting_password ? "Nobody can sign in until you invite the owner again or set a password." : "The present password goes on working."}
      </p>
    </FormDialog>
  );
}

function RemoveRecovery({ box, changed, close }: Part & { close: () => void }) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Remove the private address ${box.recovery?.email_hint}?`}
      submit="Remove private address"
      danger
      close={close}
      action={async () => {
        changed(await api("delete", "/api/v1/mailboxes/{id}/recovery", { path: { id: box.id } }));
        notify("The private address was removed. The owner was told.");
      }}
    >
      <p>
        Do this if the address does not belong to the owner, or not any more. Nobody can replace a forgotten password with it then. The owner gets
        an email about it and can add another one.
      </p>
    </FormDialog>
  );
}

