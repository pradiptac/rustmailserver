"use client";

import { CalendarClock } from "lucide-react";
import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text, TextArea } from "../../components/form";
import { useNotice } from "../../components/notice";
import { Badge, Card, Facts, Loaded, type Tone } from "../../components/ui";
import { api, type Data } from "../../lib/api";
import type { Absence as Reply, Mailbox } from "../../lib/api-types";
import { date } from "../../lib/format";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { endOfDay, firstMoment, inputDay } from "./days";
import { Webmail, useIsCustomer } from "./parts";

type Answer = Data<"/api/v1/mailboxes/{id}/absence">;

export const REPLY: Record<Reply["state"], readonly [tone: Tone, text: string]> = {
  waiting: ["info", "Not yet on"],
  on: ["success", "On"],
  ended: ["neutral", "Ended"],
  own_filters: ["warning", "Needs a decision"],
  failed: ["warning", "Being tried again"],
};

const ENDED = {
  date: "It ended by itself after the last day.",
  owner: "The owner turned it off in the webmail. It is not turned on again by itself.",
  person: "An administrator ended it.",
} as const;

/** The automatic reply of a person, set by somebody who looks after the mailbox. */
export function AutomaticReply({ box, readOnly, changed }: { box: Mailbox; readOnly: boolean; changed: () => unknown }) {
  const found = useApi("/api/v1/mailboxes/{id}/absence", { path: { id: box.id } }, (data) => (data.absence?.pending ? 2000 : null));
  const [open, setOpen] = useState<"set" | "end" | null>(null);
  const close = () => setOpen(null);
  const done = (answer: Answer) => {
    found.set(answer);
    void changed();
  };
  const reply = found.data?.absence;
  return (
    <Card
      title="Automatic reply"
      action={reply && <Badge tone={REPLY[reply.state][0]}>{reply.paused ? "Paused" : REPLY[reply.state][1]}</Badge>}
    >
      <Loaded from={found}>
        {() => (
          <div className="space-y-4 text-sm">
            {!reply && <p>There is none. Set one if the person is ill or on holiday and has forgotten it: whoever writes gets your answer.</p>}
            {reply && <State reply={reply} />}
            {!readOnly && (
              <div className="flex flex-wrap gap-2">
                <Button variant="outline" onClick={() => setOpen("set")}>
                  <CalendarClock aria-hidden />
                  {!reply ? "Set automatic reply" : reply.enabled ? "Change reply" : "Use it again"}
                </Button>
                {reply?.enabled && <Button variant="ghost" onClick={() => setOpen("end")}>End it now</Button>}
              </div>
            )}
          </div>
        )}
      </Loaded>
      {open === "set" && <SetReply box={box} reply={reply} close={close} done={done} />}
      {open === "end" && <EndReply box={box} reply={reply} close={close} done={done} />}
    </Card>
  );
}

function State({ reply }: { reply: Reply }) {
  return (
    <>
      {reply.paused && <p>Nothing is answered while the mailbox is suspended or may not send. It goes on by itself afterwards.</p>}
      {reply.state === "own_filters" && (
        <Alert tone="warning">
          <p className="font-medium">No reply is sent yet.</p>
          <p>
            The owner has filters of their own, and the mail server cannot use both at once. Decide with “Change reply” whether the filters rest
            meanwhile.
          </p>
        </Alert>
      )}
      {reply.state === "failed" && <p>The mail server has not taken it over yet. It is tried again by itself.</p>}
      {reply.state === "ended" && <p>{reply.ended_by ? ENDED[reply.ended_by] : "It has ended."}</p>}
      {reply.filters_resting && <p>The filters of the owner rest until the reply ends.</p>}
      <Facts
        items={[
          ["Subject", reply.subject],
          ["Days", days(reply)],
        ]}
      />
      <p className="max-h-40 overflow-y-auto rounded-lg border bg-muted/40 px-3 py-2 break-words whitespace-pre-wrap" role="region" aria-label="Text of the reply" tabIndex={0}>
        {reply.text}
      </p>
    </>
  );
}

const days = ({ starts_at: from, ends_at: to }: Pick<Reply, "starts_at" | "ends_at">) => {
  const last = to && date(new Date(new Date(to).getTime() - 1).toISOString());
  if (from && last) return `${date(from)} to ${last}`;
  return last ? `Until ${last}` : from ? `From ${date(from)}, until somebody ends it` : "Until somebody ends it";
};

function SetReply({ box, reply, close, done }: { box: Mailbox; reply?: Reply | null; close: () => void; done: (answer: Answer) => void }) {
  const own = useIsCustomer();
  const notify = useNotice();
  // Days that are over cannot be used again.
  const kept = reply?.enabled ? reply : undefined;
  return (
    <FormDialog
      title={`Automatic reply of ${box.address}`}
      submit="Turn the reply on"
      close={close}
      action={async (data) => {
        done(
          await api("put", "/api/v1/mailboxes/{id}/absence", {
            path: { id: box.id },
            body: {
              subject: text(data, "subject").trim(),
              text: text(data, "text").trim(),
              starts_at: firstMoment(text(data, "from")),
              ends_at: endOfDay(text(data, "to")),
              replace_filters: data.has("replace_filters"),
            },
          }),
        );
        notify("The automatic reply is set. It counts in a few seconds.");
      }}
    >
      {(fields) => (
        <>
          <Field label="Subject" name="subject" defaultValue={reply?.subject} placeholder="Away until 5 January" error={fields.subject} maxLength={200} required />
          <TextArea
            label="Text"
            name="text"
            rows={6}
            defaultValue={reply?.text}
            placeholder={"I am away until 5 January.\nIf it is urgent, please write to office@example.com."}
            hint="Whoever writes gets this text, also people outside the company. Each of them once in seven days."
            error={fields.text}
            required
          />
          <div data-together className="grid gap-4 sm:grid-cols-2">
            <Field label="First day (optional)" name="from" type="date" defaultValue={inputDay(kept?.starts_at)} hint="Empty: at once" error={fields.starts_at} />
            <Field label="Last day (optional)" name="to" type="date" defaultValue={inputDay(kept?.ends_at, true)} hint="Empty: until somebody ends it" error={fields.ends_at} />
          </div>
          {(reply?.state === "own_filters" || reply?.replace_filters) && (
            <Checkbox
              name="replace_filters"
              label="Let the filters of the owner rest meanwhile"
              hint="Mail that they sort stays in the inbox, and forwarding by them stops. They come back when the reply ends. Without this, no reply is sent."
              defaultChecked={reply.replace_filters}
            />
          )}
          <p className="text-muted-foreground">
            The owner sees the reply in <Webmail /> and can turn it off there. A reply that they have set themselves is replaced by this one. Lists,
            spam and other automatic mail get no answer.
            {!own && " The administrators of the customer get an email that you did this."}
          </p>
        </>
      )}
    </FormDialog>
  );
}

function EndReply({ box, reply, close, done }: { box: Mailbox; reply?: Reply | null; close: () => void; done: (answer: Answer) => void }) {
  const own = useIsCustomer();
  const notify = useNotice();
  return (
    <FormDialog
      title={`End the automatic reply of ${box.address}?`}
      submit="End the reply"
      close={close}
      action={async () => {
        done(await api("delete", "/api/v1/mailboxes/{id}/absence", { path: { id: box.id } }));
        notify("The automatic reply has ended.");
      }}
    >
      <p>
        Whoever writes from now on gets no answer by itself. {reply?.filters_resting && "The filters of the owner work again. "}The text is kept for
        30 days, so that you can use it again.
      </p>
      {!own && <p className="text-muted-foreground">The administrators of the customer get an email that you did this.</p>}
    </FormDialog>
  );
}
