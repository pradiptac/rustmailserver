"use client";

import { X } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Picker } from "../../components/picker";
import { useMe } from "../../components/shell";
import { Badge, Card, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { Mailbox, MailCopies } from "../../lib/api-types";
import { date } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Applying } from "./mail-rules";
import { OwnerPage, useIsCustomer } from "./parts";

const MOST = 3;

/** Whether a mailbox has nothing to do with the world outside its company. */
export function InsideOnly({ box, changed, readOnly }: { box: Mailbox; changed: (box: Mailbox) => void; readOnly: boolean }) {
  const notify = useNotice();
  const [open, setOpen] = useState(false);
  const on = box.inside_only;
  const shared = box.kind === "shared";
  return (
    <Card title="Only inside the company" action={<Badge tone={on ? "success" : "neutral"}>{on ? "On" : "Off"}</Badge>}>
      <div className="space-y-4 text-sm">
        <p>{on ? "This mailbox writes only to people of the company, and gets mail only from them, with all its addresses." : "This mailbox can write to everybody and get mail from everybody."}</p>
        {!readOnly && <Button variant="outline" onClick={() => setOpen(true)}>{on ? "Allow mail from outside again" : "Limit to the company"}</Button>}
      </div>
      {open && (
        <FormDialog title={on ? `Allow ${box.address} mail with everybody?` : `Limit ${box.address} to the company?`} submit={on ? "Allow mail with everybody" : "Limit to the company"} close={() => setOpen(false)} action={async () => {
          changed(await api("patch", "/api/v1/mailboxes/{id}", { path: { id: box.id }, body: { inside_only: !on } }));
          notify(on ? "The mailbox can write to everybody again." : "The mailbox has only mail from inside the company now.");
        }}>
          {on ? (
            <p>It can write to outside again and gets mail from there. What was refused until now does not come back.</p>
          ) : (
            <>
              <p>Mail to outside and from outside is refused, and the sender is told.</p>
              <Alert tone="warning">
                <p className="font-medium">Two things happen without any message:</p>
                <ul className="list-disc space-y-1 pl-5">
                  <li>If {shared ? "a filter of this mailbox" : "this person has a filter that"} passes mail on to an address outside, that mail is lost, also if the filter keeps no copy. {shared ? "End" : "Ask the person to end"} such filters first.</li>
                  <li>Invitations to meetings for people outside are not sent.</li>
                </ul>
              </Alert>
              <p className="text-muted-foreground">What a colleague passes on can still be read, and so can mail in a shared mailbox of which this person is a member.</p>
            </>
          )}
        </FormDialog>
      )}
    </Card>
  );
}

const DIRECTIONS = ({ incoming, outgoing }: Pick<MailCopies, "incoming" | "outgoing">) =>
  incoming && outgoing ? "All mail, in and out" : incoming ? "Mail that arrives" : "Mail that goes out";

/** Who else gets the mail of a mailbox. Never in secret: the owner is told by the API. */
export function Copies({ box, readOnly }: { box: Mailbox; readOnly: boolean }) {
  const notify = useNotice();
  const me = useMe();
  const own = useIsCustomer();
  const found = useApi("/api/v1/mailboxes/{id}/copies", { path: { id: box.id } }, ({ state }) => (state === "pending" ? 2000 : state === "waiting" ? 15_000 : null));
  const [open, setOpen] = useState<"change" | "end" | null>(null);
  const shared = box.kind === "shared";
  const people = shared ? "its members" : "the owner";
  return (
    <Loaded from={found}>
      {(copies) => {
        const on = copies.to.length > 0;
        const change = !readOnly && copies.may_change && !me.opened;
        const save = async (body: { to: string[]; incoming: boolean; outgoing: boolean; staff_told: boolean }) => {
          found.set(await api("put", "/api/v1/mailboxes/{id}/copies", { path: { id: box.id }, body }));
          notify(body.to.length > 0 ? `Saved. ${shared ? "The members get" : "The owner gets"} an email about it.` : `No more copies are made. ${shared ? "The members get" : "The owner gets"} an email about it.`);
        };
        return (
          <Card title="Copies to a supervisor" action={<Badge tone={on ? "warning" : "neutral"}>{on ? "On" : "Off"}</Badge>}>
            <div className="space-y-4 text-sm">
              {on ? (
                <>
                  <p>{DIRECTIONS(copies)}{copies.since && `, since ${date(copies.since)}`}. Copies go to:</p>
                  <ul className="space-y-2">
                    {copies.to.map(({ id, address, working }) => (
                      <li key={id} className="break-all">{address}{!working && <span className="block text-warning-foreground">Gets nothing at the moment: this mailbox is suspended or deleted.</span>}</li>
                    ))}
                  </ul>
                </>
              ) : (
                <p>Nobody gets copies of the mail of this mailbox.</p>
              )}
              <Applying state={copies.state} />
              {change && (
                <div className="flex flex-wrap gap-2">
                  <Button variant="outline" onClick={() => setOpen("change")}>{on ? "Change" : "Send copies"}</Button>
                  {on && <Button variant="outline" onClick={() => setOpen("end")}>End the copies</Button>}
                </div>
              )}
              {!own && !copies.may_change && <p className="text-muted-foreground">Only an administrator of the company can change this.{on && " You can end all copies under “Mail rules” of the customer."}</p>}
            </div>
            {open === "change" && <ChangeCopies box={box} copies={copies} save={save} close={() => setOpen(null)} />}
            {open === "end" && (
              <FormDialog title={`End the copies of ${box.address}?`} submit="End the copies" close={() => setOpen(null)} action={() => save({ to: [], incoming: false, outgoing: false, staff_told: false })}>
                <p>New mail is not copied any more. Copies that were made stay where they are. An email tells {people} about it.</p>
              </FormDialog>
            )}
          </Card>
        );
      }}
    </Loaded>
  );
}

type Chosen = { id: string; address: string };

function ChangeCopies({ box, copies, save, close }: { box: Mailbox; copies: MailCopies; save: (body: { to: string[]; incoming: boolean; outgoing: boolean; staff_told: boolean }) => Promise<void>; close: () => void }) {
  const [to, setTo] = useState<Chosen[]>(copies.to);
  const [round, setRound] = useState(0);
  const shared = box.kind === "shared";
  const on = copies.to.length > 0;
  return (
    <FormDialog title={`Copies of the mail of ${box.address}`} submit={on ? "Save" : "Send copies"} close={close} action={(data) =>
      save({ to: to.map(({ id }) => id), incoming: data.has("incoming"), outgoing: data.has("outgoing"), staff_told: data.has("staff_told") })}>
      {(fields) => (
        <>
          <p>From now on up to {MOST} colleagues get a copy of each email, with everything private that is in it. Mail from before is not copied.</p>
          {to.length > 0 && (
            <ul aria-label="Who gets copies" className="divide-y rounded-lg border">
              {to.map(({ id, address }) => (
                <li key={id} className="flex items-center justify-between gap-2 py-1 pr-1 pl-3">
                  <span className="min-w-0 break-all">{address}</span>
                  <Button variant="ghost" size="icon" aria-label={`Remove ${address}`} onClick={() => setTo(to.filter((one) => one.id !== id))}><X className="size-4" aria-hidden /></Button>
                </li>
              ))}
            </ul>
          )}
          {to.length < MOST ? (
            <Picker
              key={round}
              label={to.length === 0 ? "Who gets the copies" : "One more (optional)"}
              name="supervisor"
              hint="A mailbox of your company."
              error={fields.to}
              required={to.length === 0}
              find={async (typed) => {
                const rows = (await api("get", "/api/v1/mailboxes", { query: { search: typed || undefined, status: "active", limit: 20 } })) as unknown as Mailbox[];
                return rows.filter(({ id }) => id !== box.id && !to.some((one) => one.id === id)).map((row) => ({ id: row.id, name: row.address, detail: row.display_name }));
              }}
              onChoose={(choice) => {
                if (!choice) return;
                setTo([...to, { id: choice.id, address: choice.name }]);
                setRound(round + 1);
              }}
            />
          ) : fields.to && <p role="alert" className="text-destructive">{fields.to}</p>}
          <fieldset className="space-y-2">
            <legend className="mb-2 font-medium">What is copied</legend>
            <Checkbox name="incoming" label="Mail that arrives" defaultChecked={!on || copies.incoming} />
            <Checkbox name="outgoing" label="Mail that goes out" defaultChecked={!on || copies.outgoing} />
            {fields.incoming && <p role="alert" className="text-destructive">{fields.incoming}</p>}
          </fieldset>
          <Alert tone="info">
            <p className="font-medium">This is never secret.</p>
            <p>{shared ? "The members get" : "The owner gets"} an email at once that says who gets copies, and sees it at any time on the page <OwnerPage />.</p>
          </Alert>
          <Checkbox name="staff_told" label="The people concerned were told" hint="In many countries the law asks for it, and sometimes for their consent." required />
          {fields.staff_told && <p role="alert" className="text-destructive">{fields.staff_told}</p>}
        </>
      )}
    </FormDialog>
  );
}
