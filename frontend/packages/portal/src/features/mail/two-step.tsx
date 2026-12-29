"use client";

import { useState } from "react";
import { FormDialog, SecretDialog } from "../../components/dialog";
import { Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useHome } from "../../components/shell";
import { Card, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { Mailbox } from "../../lib/api-types";
import { longDate } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Choice, CopyValue, useIsCustomer } from "./parts";
import { TwoStepBadge } from "./states";

type Part = { box: Mailbox; changed: (box: Mailbox) => void };
/** Page of the owner, of the brand. */
export const SECURITY = "/mailbox/security";
/** How long the link for the owner can be used, as the API has it. */
const VALID = "24 hours";

function state(box: Mailbox) {
  if (box.two_step === "on") return "It is set up: signing in with the password takes a code from the phone of the owner.";
  if (box.two_step_exempt) return "It is not set up. This mailbox is exempt from the rule of the company.";
  if (box.two_step_locked) return "The time to set it up is over. Mail arrives, but the password alone opens nothing until the owner has set it up.";
  if (box.two_step_due_at) return `It is not set up yet. The owner has time until ${longDate(box.two_step_due_at)}. After that the mailbox waits.`;
  return "It is not set up: the password alone opens the mailbox.";
}

/** Two-step sign-in of one mailbox, what helps its owner, and what the rules of the company do not hold for. */
export function TwoStepOf({ box, changed, manage, open }: Part & { manage: boolean; /** Opens the window for a link. */ open: () => void }) {
  const own = useIsCustomer();
  const { portal_url } = useHome();
  const rules = useApi("/api/v1/customers/{id}/sign-in-rules/mailboxes", { path: { id: box.customer } });
  const [exempting, setExempting] = useState<"two-step" | "networks" | null>(null);
  return (
    <Card title="Two-step sign-in" action={<TwoStepBadge box={box} />}>
      <div className="space-y-4 text-sm">
        <p>{state(box)}</p>
        {manage && <Button variant="outline" onClick={open}>{box.two_step === "on" ? "Help with a lost phone" : "Send the owner a link"}</Button>}
        {own && <CopyValue label="Page for the owner" value={new URL(SECURITY, portal_url).href} hint="Two-step sign-in, app passwords and the password. The owner signs in there with the address and password of the mailbox." />}
        <Loaded from={rules}>
          {({ two_step_days, networks }) => (
            <>
              {(two_step_days != null || box.two_step_exempt) && (
                <Exemption
                  text={box.two_step_exempt ? "Exempt: the owner need not set up two-step sign-in." : "Your sign-in rules ask the owner for two-step sign-in."}
                  label={box.two_step_exempt ? "End the exemption" : "Exempt from two-step sign-in"}
                  open={manage && (() => setExempting("two-step"))}
                />
              )}
              {(networks.length > 0 || box.networks_exempt) && (
                <Exemption
                  text={box.networks_exempt ? "Exempt: this mailbox can be opened from every network." : "Your sign-in rules open this mailbox only from the allowed networks."}
                  label={box.networks_exempt ? "End the exemption" : "Allow from every network"}
                  open={manage && (() => setExempting("networks"))}
                />
              )}
            </>
          )}
        </Loaded>
      </div>
      {exempting && <Exempt what={exempting} box={box} changed={changed} close={() => setExempting(null)} />}
    </Card>
  );
}

function Exemption({ text, label, open }: { text: string; label: string; open: (() => void) | false }) {
  return (
    <div className="space-y-2 border-t pt-4">
      <p>{text}</p>
      {open && <Button variant="outline" size="sm" onClick={open}>{label}</Button>}
    </div>
  );
}

function Exempt({ what, box, changed, close }: Part & { what: "two-step" | "networks"; close: () => void }) {
  const notify = useNotice();
  const field = what === "two-step" ? "two_step_exempt" : "networks_exempt";
  const on = !box[field];
  const words = what === "two-step"
    ? {
        title: on ? `Exempt ${box.address} from two-step sign-in?` : `Ask the owner of ${box.address} for two-step sign-in?`,
        text: on
          ? "The password alone then opens the mailbox, now and later. A stolen password is enough for a thief. Do this only where nobody has a phone, for example for a scanner or a till."
          : "The owner gets an email and the usual number of days to set it up.",
      }
    : {
        title: on ? `Open ${box.address} from every network?` : `Open ${box.address} only from the allowed networks?`,
        text: on
          ? "For somebody who travels or works from home. The password then opens the mailbox from everywhere, so two-step sign-in is a good idea."
          : "The owner then cannot open the mailbox from elsewhere, also not with an app password or on a phone.",
      };
  return (
    <FormDialog
      title={words.title}
      submit={on ? (what === "two-step" ? "Exempt the mailbox" : "Allow from every network") : "End the exemption"}
      close={close}
      action={async () => {
        changed(await api("patch", "/api/v1/mailboxes/{id}", { path: { id: box.id }, body: { [field]: on } }));
        notify(on ? "The mailbox is exempt." : "The rule holds for the mailbox again.");
      }}
    >
      <p>{words.text}</p>
    </FormDialog>
  );
}

/** With the link and the password the owner sets up two-step sign-in, also again on a new phone. */
export function LinkForOwner({ box, changed, close, show }: Part & { close: () => void; show: (link: string) => void }) {
  const notify = useNotice();
  const [way, setWay] = useState<"email" | "link">("email");
  const lost = box.two_step === "on";
  return (
    <FormDialog
      title={lost ? `New phone for ${box.address}` : `Link for two-step sign-in of ${box.address}`}
      submit="Make the link"
      close={close}
      action={async (data) => {
        const email = text(data, "email").trim();
        const { security_link: link, ...now } = await api("post", "/api/v1/mailboxes/{id}/two-step/link", { path: { id: box.id }, body: way === "link" ? { link: true } : { email } });
        changed(now);
        if (link) show(link);
        else notify(`The link is on its way to ${email}.`);
      }}
    >
      {(fields) => (
        <>
          <p>
            {lost
              ? "For somebody whose phone is lost or new. With the link and the password of the mailbox the owner sets up two-step sign-in on another phone. The old phone works until then."
              : "With the link and the password of the mailbox the owner sets up two-step sign-in. The link alone opens nothing."}
          </p>
          <fieldset className="space-y-2">
            <legend className="mb-1.5 text-sm font-medium">How does the link reach the person?</legend>
            <Choice name="way" label="Send it by email" checked={way === "email"} onChange={() => setWay("email")} hint="To another address that the person can read now." />
            {way === "email" && (
              <div className="py-1.5">
                <Field label="Another email address of the person" name="email" type="email" autoComplete="off" placeholder="asha@example.org" hint={`Not ${box.address} itself.`} error={fields["invite.email"] ?? fields.email} required />
              </div>
            )}
            <Choice name="way" label="Show me the link" checked={way === "link"} onChange={() => setWay("link")} hint="You pass it on yourself, for example in a chat." />
            {fields.invite && <p className="text-sm text-destructive">{fields.invite}</p>}
          </fieldset>
          <Alert tone="warning">
            Be sure who is asking, for example by calling back: somebody with the password and this link gets into the mailbox. The link works once and for {VALID}, an
            earlier one stops working, and the owner gets an email about it.
          </Alert>
        </>
      )}
    </FormDialog>
  );
}

export function SecurityLinkShown({ address, link, close }: { address: string; link: string; close: () => void }) {
  return (
    <SecretDialog title={`Link for ${address}`} close={close}>
      <CopyValue label="Link" value={link} />
      <p>Send it only to the owner, and not together with the password. The page asks for the password of the mailbox and then leads through the set-up.</p>
      <p className="text-muted-foreground">It works once and for {VALID}. If it gets lost, make a new one: then this one stops working.</p>
    </SecretDialog>
  );
}
