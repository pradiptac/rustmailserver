"use client";

import { Checkbox, Field, text } from "@resellermail/portal/components/form";
import { CopyValue } from "@resellermail/portal/features/mail/parts";
import type { MailMove, MailNode } from "@resellermail/portal/lib/api-types";
import { number } from "@resellermail/portal/lib/format";
import { useApi } from "@resellermail/portal/lib/use-api";
import { Alert } from "@resellermail/portal/ui/alert";
import { Disclosure } from "@resellermail/portal/ui/disclosure";
import { useState } from "react";
import { hasAddress, statusText } from "../mail-nodes/parts";

const HOUR = 3600_000;
const COMPOSE = "docker compose --profile moves";

function HowToStart() {
  return (
    <>
      <p>
        It is normally off, because its keys open every mailbox. Each move needs it twice: for the first copy, up to two days before, and
        again at the closing time. A week later it is needed once more, to delete the old copy.
      </p>
      <p>
        <strong>The simple choice while moves are planned:</strong> start it with <code className="font-mono">--wait</code>. Then it keeps
        running until you stop it. Without that, it ends when nothing is due within 10 minutes, and has to be started again in time.
      </p>
      <p>These commands are for the development system, in the folder of the platform. Elsewhere, ask whoever runs the installation.</p>
      <CopyValue label="Keeps running" value={`${COMPOSE} run --rm move-worker resellermail-move-worker --wait`} />
      <CopyValue label="Ends by itself" value={`${COMPOSE} up move-worker`} />
    </>
  );
}

/** The process with the keys to all mailboxes is off until a person starts it. */
export function StartWorker({ waiting }: { waiting: number }) {
  return (
    <Alert role="status" tone="warning">
      <div className="max-w-prose space-y-3">
        <p className="font-medium">
          {waiting === 1 ? "A move waits for the move worker." : `${number(waiting)} moves wait for the move worker.`} Please start it.
        </p>
        <HowToStart />
      </div>
    </Alert>
  );
}

/** Critical: a move switched them on for a moment, and was cut off before it could switch them off. */
export function SecretsShown({ nodes, manage }: { nodes: MailNode[]; manage: boolean }) {
  const shown = nodes.filter((node) => node.shows_secrets);
  if (shown.length === 0) return null;
  return (
    <Alert role="alert" tone="error">
      <div className="max-w-prose space-y-3">
        <p className="font-medium">
          {shown.map((node) => node.name).join(", ")} {shown.length === 1 ? "shows" : "show"} password hashes.
        </p>
        <p>
          A move was cut off while it copied passwords. Since then, our own keys that may read accounts can also read the password hashes of
          all mailboxes there. Normally the server hides them.
        </p>
        {manage ? (
          <>
            <p>
              <strong>Start the move worker once, now.</strong> It hides them again before it does anything else, and ends by itself. This
              message goes away about a minute later.
            </p>
            <p>This command is for the development system, in the folder of the platform. Elsewhere, ask whoever runs the installation.</p>
            <CopyValue label="Command" value={`${COMPOSE} up move-worker`} />
          </>
        ) : (
          <p>Tell an administrator now: the move worker has to be started once. It hides them again.</p>
        )}
      </div>
    </Alert>
  );
}

/** Also without a move: it has to run once before the first one can be planned. */
export function WorkerHelp() {
  return (
    <Disclosure title="How to start the move worker">
      <div className="max-w-prose space-y-3 text-sm">
        <p>The move worker does the moves. Start it once after its settings changed: before that, no move to a new server can be planned.</p>
        <HowToStart />
      </div>
    </Disclosure>
  );
}

export const waitingFor = (moves: MailMove[]) => moves.filter((move) => move.waits_for_worker).length;

/** Of a moment as the field for date and time wants it, in the time zone of the browser. */
const typed = (time: number) => new Date(time - new Date(time).getTimezoneOffset() * 60_000).toISOString().slice(0, 16);

/** In two days at ten in the evening, when few people work. */
function suggested(now: number) {
  const day = new Date(now + 48 * HOUR);
  day.setHours(22, 0, 0, 0);
  return typed(day.getTime());
}

const inUtc = new Intl.DateTimeFormat("en-IN", { dateStyle: "medium", timeStyle: "short", timeZone: "UTC" });

/** When the domain is closed. Read it with `chosenTime`. */
export function TimeFields({ label, before }: { label: string; before?: MailMove }) {
  const [now] = useState(() => Date.now());
  const [value, setValue] = useState(() => (before ? typed(new Date(before.close_at).getTime()) : suggested(now)));
  const [short, setShort] = useState(before?.short_notice ?? false);
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  const time = new Date(value);
  return (
    <>
      <Field
        label={label}
        name="close_at"
        type="datetime-local"
        required
        value={value}
        min={typed(now + (short ? 0 : 24 * HOUR) + 60_000)}
        onChange={(event) => setValue(event.target.value)}
        hint={`In your time zone (${zone}).${Number.isNaN(time.getTime()) ? "" : ` The email to the customer says ${inUtc.format(time)} UTC.`}`}
      />
      <Checkbox
        name="short_notice"
        label="The customer agreed to less than 24 hours of notice"
        hint="Otherwise customers are told at least 24 hours before."
        checked={short}
        onChange={(event) => setShort(event.target.checked)}
      />
    </>
  );
}

export const chosenTime = (data: FormData) => ({
  close_at: new Date(text(data, "close_at")).toISOString(),
  short_notice: data.has("short_notice"),
});

/** Why a server cannot take a domain, or null if it can. */
function refusal(node: MailNode) {
  if (node.status !== "active") return `it is not in use (${statusText(node.status).toLowerCase()})`;
  if (!node.has_room) return "it is full";
  return hasAddress(node) ? null : "it has no public address yet";
}

/** Servers that could take domains of `source`, and why the others cannot. */
export function useTargets(source: string | null | undefined) {
  const nodes = useApi("/api/v1/mail-nodes");
  const others = (nodes.data ?? []).filter((node) => node.id !== source);
  return {
    nodes,
    source: nodes.data?.find((node) => node.id === source),
    possible: others.filter((node) => refusal(node) === null),
    impossible: others.flatMap((node) => {
      const why = refusal(node);
      return why ? [`${node.name}: ${why}`] : [];
    }),
  };
}

export function Impossible({ reasons }: { reasons: string[] }) {
  if (reasons.length === 0) return null;
  return <p className="text-sm text-muted-foreground">Not possible now: {reasons.join("; ")}.</p>;
}
