"use client";

import { BellRing, CirclePause, CirclePlay, Pencil, Trash2, type LucideIcon } from "lucide-react";
import { useState, type ReactNode } from "react";
import { Dialog, DialogActions, FormDialog } from "../../components/dialog";
import { Field, Select, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Badge } from "../../components/ui";
import { api, type Data } from "../../lib/api";
import type { Mailbox, MailboxUses, ManyMailboxes, ManyMailboxesAction, SuspensionReason } from "../../lib/api-types";
import { number } from "../../lib/format";
import { ApiFailure } from "../../lib/session";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { usesWith } from "./allowed";
import { TABLE } from "./import-mailboxes";
import { fromGigabytes, useIsCustomer, usePlanWord } from "./parts";
import { useActiveSyncOffered } from "./phones";
import { STOP, SuspendDialog } from "./suspend-dialog";
import { REASONS } from "./states";

/** As many as the API takes at once. */
export const MOST_AT_ONCE = 100;

type Rows = Data<"/api/v1/mailboxes/bulk", "post">["results"];
export type Outcome = { action: ManyMailboxesAction; rows: Rows };

const mailboxes = (count: number) => (count === 1 ? "1 mailbox" : `${number(count)} mailboxes`);
const DONE: Record<ManyMailboxesAction, string> = { suspend: "suspended", restore: "restored", delete: "deleted", change: "changed", remind: "reminded" };

/** What can be done with the chosen mailboxes. Each stands alone: one that is refused stops no other. */
export function BulkActions({ chosen, choose, changed, show, shared }: {
  chosen: ReadonlyMap<string, Mailbox>;
  choose: (rows: Mailbox[]) => void;
  /** Something may be different now. */
  changed: () => unknown;
  /** With `BulkResults`, outside the list: it may be empty now. */
  show: (outcome: Outcome) => void;
  shared?: boolean;
}) {
  const notify = useNotice();
  const [open, setOpen] = useState<ManyMailboxesAction | null>(null);
  const boxes = [...chosen.values()];
  const close = () => setOpen(null);
  const run = async (body: Omit<ManyMailboxes, "mailboxes">) => {
    const { results } = await api("post", "/api/v1/mailboxes/bulk", { body: { ...body, mailboxes: boxes.map(({ id }) => id) } });
    const refused = new Set(results.filter((row) => !row.ok).map((row) => row.mailbox));
    void changed();
    if (refused.size === 0) {
      choose([]);
      notify(`${mailboxes(results.length)} ${results.length === 1 ? "was" : "were"} ${DONE[body.action]}.`);
      return;
    }
    // Still chosen, so that people can try them again or do something else.
    choose(boxes.filter(({ id }) => refused.has(id)));
    // The API does not name what it has not tried.
    const names = new Map(boxes.map(({ id, address }) => [id, address]));
    show({ action: body.action, rows: results.map((row) => ({ ...row, address: row.address ?? names.get(row.mailbox) })) });
  };
  const button = (action: ManyMailboxesAction, label: string, Icon: LucideIcon) => (
    <Button size="sm" variant={action === "delete" ? "destructive" : "outline"} onClick={() => setOpen(action)}>
      <Icon aria-hidden />
      {label}
    </Button>
  );
  const dialog = { boxes, close, run, shared };
  return (
    <>
      {button("change", "Change", Pencil)}
      {!shared && boxes.some(waitsForTwoStep) && button("remind", "Remind of two-step sign-in", BellRing)}
      {button("suspend", "Suspend", CirclePause)}
      {button("restore", "Restore", CirclePlay)}
      {button("delete", "Delete", Trash2)}
      <Button size="sm" variant="ghost" onClick={() => choose([])}>Choose none</Button>
      {open === "change" && <ChangeMany {...dialog} />}
      {open === "remind" && <RemindMany {...dialog} />}
      {open === "suspend" && <SuspendMany {...dialog} />}
      {open === "restore" && <RestoreMany {...dialog} />}
      {open === "delete" && <DeleteMany {...dialog} />}
    </>
  );
}

type Many = { boxes: Mailbox[]; shared?: boolean; close: () => void; run: (body: Omit<ManyMailboxes, "mailboxes">) => Promise<void> };

/** All of them by name: some may not be on the screen any more. */
function Which({ boxes }: { boxes: Mailbox[] }) {
  return (
    <div role="region" aria-label="Chosen mailboxes" tabIndex={0} className="max-h-40 overflow-y-auto rounded-lg border">
      <ul className="divide-y">
        {boxes.map(({ id, address }) => <li key={id} className="px-3 py-1.5 wrap-anywhere">{address}</li>)}
      </ul>
    </div>
  );
}

function SuspendMany({ boxes, close, run }: Many) {
  const own = useIsCustomer();
  const kept = "Nobody can open them or send. New mail still arrives and is kept.";
  const refused = "Nobody can open them or send, and new mail is refused: senders get an error.";
  return (
    <SuspendDialog
      title={`Suspend ${mailboxes(boxes.length)}?`}
      submit={`Suspend ${mailboxes(boxes.length)}`}
      question={own ? STOP : undefined}
      choices={
        own
          ? [["admin", "Pause them", kept], ["abuse", "Stop everything", `${refused} For mailboxes that somebody else has taken over.`]]
          : [["admin", REASONS.admin, kept], ["billing", REASONS.billing, kept], ["abuse", REASONS.abuse, refused]]
      }
      close={close}
      action={(reason: SuspensionReason) => run({ action: "suspend", reason })}
    >
      <Which boxes={boxes} />
      <p>Mail that is there is kept, and you can restore them at any time.</p>
    </SuspendDialog>
  );
}

const waitsForTwoStep = (box: Mailbox) => box.two_step !== "on" && !box.two_step_exempt && Boolean(box.two_step_due_at);

function RemindMany({ boxes, close, run }: Many) {
  return (
    <FormDialog title={`Remind ${boxes.length === 1 ? "1 owner" : `${number(boxes.length)} owners`}?`} submit="Send the reminder" close={close} action={() => run({ action: "remind" })}>
      <Which boxes={boxes} />
      <p>{REMINDER}</p>
    </FormDialog>
  );
}
export const REMINDER =
  "Each owner gets an email in the mailbox, and at the private address if there is one. It says until when two-step sign-in has to be set up, and where. Nobody gets more than one a day.";

function RestoreMany({ boxes, close, run, shared }: Many) {
  return (
    <FormDialog title={`Restore ${mailboxes(boxes.length)}?`} submit={`Restore ${mailboxes(boxes.length)}`} close={close} action={() => run({ action: "restore" })}>
      <Which boxes={boxes} />
      <p>
        Deleted ones are back with all their mail, and {shared ? "their members can open them again" : "people can sign in with the same password as before"}. One that was suspended before it was
        deleted is suspended again: restore it a second time.
      </p>
      <p>Mail that was refused meanwhile does not come back.</p>
    </FormDialog>
  );
}

function DeleteMany({ boxes, close, run, shared }: Many) {
  const word = usePlanWord();
  return (
    <FormDialog
      title={`Delete ${mailboxes(boxes.length)}?`}
      submit={`Delete ${mailboxes(boxes.length)}`}
      danger
      close={close}
      action={(data) => {
        if (Number(text(data, "count").trim()) !== boxes.length) {
          throw new ApiFailure(0, "MISMATCH", "", { count: `This is not the number of chosen mailboxes. It is ${boxes.length}.` });
        }
        return run({ action: "delete" });
      }}
    >
      {(fields) => (
        <>
          <Which boxes={boxes} />
          <p>
            Nobody can open them, and new mail is refused at once. The mail is kept for 30 days, and until then you can restore them. They count in
            the {word} until then.
          </p>
          <Alert tone="warning">
            {shared
              ? "Check first that nobody needs the mail in them any more."
              : "Shared mailboxes and lists go on for their other members. If one of these mailboxes gets the mail to unknown names of a domain, that mail is refused from now on."}
          </Alert>
          <Field label={`How many mailboxes do you delete? Type ${boxes.length}`} name="count" inputMode="numeric" autoComplete="off" error={fields.count} required />
        </>
      )}
    </FormDialog>
  );
}

/** Only what somebody has chosen is changed; everything else stays as it is in each mailbox. */
function ChangeMany({ boxes, close, run, shared }: Many) {
  // Members open a shared mailbox with their own, so only sending can be forbidden there.
  const activeSync = useActiveSyncOffered(shared ? undefined : boxes[0]?.customer);
  const uses = usesWith(activeSync).filter(([use]) => !shared || use === "sending");
  return (
    <FormDialog
      title={`Change ${mailboxes(boxes.length)}`}
      submit={`Change ${mailboxes(boxes.length)}`}
      close={close}
      action={(data) => {
        const size = text(data, "size").trim();
        const allowed: Partial<MailboxUses> = {};
        for (const [use] of uses) {
          const wanted = text(data, use);
          if (wanted) allowed[use] = wanted === "on";
        }
        const some = Object.keys(allowed).length > 0;
        if (!size && !some) throw new ApiFailure(0, "INVALID", "Nothing is chosen yet. Enter a size, or allow or forbid something.");
        return run({ action: "change", change: { ...(size ? { quota_bytes: fromGigabytes(size) } : {}), ...(some ? { allowed } : {}) } });
      }}
    >
      {(fields) => (
        <>
          <Which boxes={boxes} />
          <Field label="Size of each in GB (optional)" name="size" type="number" min="0.01" step="0.01" inputMode="decimal" hint="Leave it empty to keep the present sizes." error={fields.quota_bytes} />
          {uses.map(([use, label]) => (
            <Select key={use} name={use} label={label} defaultValue="">
              <option value="">Leave as it is</option>
              <option value="on">Allow</option>
              <option value="off">Forbid</option>
            </Select>
          ))}
          <p className="text-muted-foreground">If you allow or forbid something, the mail programs of these mailboxes are signed out for a moment.</p>
        </>
      )}
    </FormDialog>
  );
}

export function BulkResults({ action, rows, close, chosen = true }: Outcome & { close: () => void; /** They are still ticked in a list. */ chosen?: boolean }) {
  const done = rows.filter((row) => row.ok).length;
  const line = (row: Rows[number], result: ReactNode) => (
    <tr key={row.mailbox}>
      <td className="wrap-anywhere">{row.address ?? "Unknown mailbox"}</td>
      <td>{result}</td>
    </tr>
  );
  return (
    <Dialog title={done === 0 ? "Nothing was done" : `${number(done)} of ${mailboxes(rows.length)} ${done === 1 ? "was" : "were"} ${DONE[action]}`} close={close}>
      <p>{number(rows.length - done)} did not work.{chosen && ` ${rows.length - done === 1 ? "It is" : "They are"} still chosen, so that you can try again.`}</p>
      <div className="max-h-80 overflow-auto rounded-lg border" role="region" aria-label="Results" tabIndex={0}>
        <table className={TABLE}>
          <thead><tr><th scope="col">Mailbox</th><th scope="col">Result</th></tr></thead>
          <tbody>
            {/* What needs a person comes first. */}
            {rows.filter((row) => !row.ok).map((row) => line(row, <><Badge tone="error">Not done</Badge> {row.error?.message}</>))}
            {rows.filter((row) => row.ok).map((row) => line(row, <Badge tone="success">Done</Badge>))}
          </tbody>
        </table>
      </div>
      <DialogActions><Button onClick={close}>Close</Button></DialogActions>
    </Dialog>
  );
}
