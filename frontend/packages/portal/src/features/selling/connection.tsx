"use client";

import Link from "next/link";
import { useState } from "react";
import { FormDialog, SecretDialog } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { DataTable, FilterBar, SelectFilter } from "../../components/table";
import { Badge, Card, CopyButton, Facts, Loaded, PageHeader, Screen, ShortList } from "../../components/ui";
import { api } from "../../lib/api";
import type { Delivery, Receiver, SellingWebhook } from "../../lib/api-types";
import { ago, date, dateTime, network, number } from "../../lib/format";
import { LinkTo } from "../../lib/links";
import { ApiFailure, errorText } from "../../lib/session";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { OldRecords } from "../billing/old-records";
import { state as keyState } from "../security/api-keys";
import { eventText, grouped, problemText } from "./events";

const STATES = { waiting: ["warning", "Waiting"], delivered: ["success", "Arrived"], given_up: ["error", "Not delivered"] } as const;
type DeliveryState = keyof typeof STATES;
const isState = (value: string | undefined): value is DeliveryState => value !== undefined && value in STATES;
const stateOf = (value: string) => STATES[isState(value) ? value : "waiting"];

/** For the operator whose own portal sells: how the two talk to each other. */
export function Connection() {
  const notify = useNotice();
  const filters = useFilters();
  const wanted = filters.get("state") ?? undefined;
  const found = useApi("/api/v1/selling-webhook");
  const list = useList("/api/v1/selling-webhook/deliveries", { state: isState(wanted) ? wanted : undefined });
  const [open, setOpen] = useState<"set" | "secret" | "remove" | null>(null);
  const [secret, setSecret] = useState<string | null>(null);
  const reload = () => Promise.all([found.reload(), list.reload()]);
  return (
    <>
      <PageHeader title="Connection to your portal" hint="Your own portal sells. It gives plans and totals here with a key, and hears from here what happens." />
      <Loaded from={found}>
        {(webhook) => (
          <>
            <Messages webhook={webhook} open={setOpen} tested={list.reload} />
            {(webhook.receiver || list.rows.length > 0 || wanted) && (
              <Screen section title="Messages sent">
                <p className="max-w-prose text-sm text-muted-foreground">Of the last 30 days. What does not arrive is sent again for three days, with longer and longer waits between the tries.</p>
                <FilterBar>
                  <SelectFilter filters={filters} name="state" label="State" options={Object.entries(STATES).map(([value, [, label]]) => [value, label] as const)} />
                  <Button variant="outline" size="sm" onClick={() => void reload()}>Look again</Button>
                </FilterBar>
                <Deliveries list={list} receiver={webhook.receiver ?? null} changed={reload} />
              </Screen>
            )}
            {open === "set" && (
              <SetReceiver webhook={webhook} close={() => setOpen(null)} done={async (made) => {
                setSecret(made);
                if (!made) notify("The connection was saved.");
                await reload();
              }} />
            )}
            {open === "secret" && (
              <FormDialog title="Make a new secret?" submit="Make a new secret" close={() => setOpen(null)} action={async () => {
                const made = await api("post", "/api/v1/selling-webhook/secret", { body: {} });
                setSecret(made.secret);
                await reload();
              }}>
                <p>For 24 hours every message is signed with both, the old one and the new one. Put the new one into your portal in that time.</p>
                {webhook.receiver?.former_secret_until && (
                  <Alert tone="warning">The secret was changed less than a day ago. The one before that stops working at once.</Alert>
                )}
              </FormDialog>
            )}
            {open === "remove" && (
              <FormDialog title="Send no more messages?" submit="Remove the address" danger close={() => setOpen(null)} action={async () => {
                await api("delete", "/api/v1/selling-webhook", { body: {} });
                notify("The address was removed. Your portal hears nothing more.");
                await reload();
              }}>
                <p>
                  Your portal is no longer told what happens here{webhook.receiver && webhook.receiver.waiting > 0 && `, and ${number(webhook.receiver.waiting)} waiting messages are dropped`}.
                  Its keys go on working, and so does mail.
                </p>
              </FormDialog>
            )}
          </>
        )}
      </Loaded>
      <Keys />
      <OldRecords />
      {secret && (
        <SecretDialog title="The secret of this connection" close={() => setSecret(null)}>
          <p>Put this into your portal. With it, your portal can check that a message really comes from here. Nobody can show it again, not even us.</p>
          <div className="flex items-start gap-2 rounded-lg border bg-muted p-3">
            <code className="min-w-0 flex-1 font-mono text-sm break-all">{secret}</code>
            <CopyButton value={secret} label="secret" />
          </div>
        </SecretDialog>
      )}
    </>
  );
}

function Messages({ webhook, open, tested }: {
  webhook: SellingWebhook;
  open: (what: "set" | "secret" | "remove") => void;
  tested: () => unknown;
}) {
  const { receiver } = webhook;
  const test = useTest(tested);
  if (!receiver) {
    return (
      <Card title="Messages to your portal" hint="So that it knows at once if a customer was suspended, closed or stopped for abuse.">
        <div className="space-y-4 text-sm">
          <p className="max-w-prose">No address is set, so your portal has to ask by itself. Enter the address where it takes messages, and try it with a test.</p>
          <Button onClick={() => open("set")}>Enter the address</Button>
        </div>
      </Card>
    );
  }
  return (
    <Card
      title="Messages to your portal"
      action={(
        <span className="flex flex-wrap gap-2">
          {test.button}
          <Button variant="outline" size="sm" onClick={() => open("set")}>Change</Button>
          <Button variant="outline" size="sm" onClick={() => open("secret")}>New secret</Button>
          <Button variant="destructive" size="sm" onClick={() => open("remove")}>Remove</Button>
        </span>
      )}
    >
      <div className="space-y-5">
        {test.outcome ? <Alert role="status" tone={test.outcome.tone}>{test.outcome.text}</Alert> : <Trouble receiver={receiver} />}
        <Facts
          items={[
            ["Address", <span key="url" className="break-all">{receiver.url}</span>],
            ["Tells about", receiver.events.length >= webhook.events.length ? "Everything" : `${number(receiver.events.length)} of ${number(webhook.events.length)} kinds of events`],
            ["Last one arrived", receiver.last_delivered_at ? ago(receiver.last_delivered_at) : "None yet"],
            ["Waiting", number(receiver.waiting)],
            ["Not delivered", receiver.given_up > 0 ? `${number(receiver.given_up)} in the last 30 days` : "None in the last 30 days"],
            receiver.former_secret_until && ["Former secret", `Works until ${dateTime(receiver.former_secret_until)}`],
          ]}
        />
      </div>
    </Card>
  );
}

function Trouble({ receiver: { last_problem: last } }: { receiver: Receiver }) {
  return last ? (
    <Alert tone="warning">
      <p className="font-medium">The last message did not arrive.</p>
      <p>{problemText(last.problem, last.status)} That was {ago(last.at)}.</p>
    </Alert>
  ) : null;
}

type Outcome = { tone: "success" | "error" | "info"; text: string };

/** One message on trial, with what came of it. */
function useTest(sent: () => unknown) {
  const [busy, setBusy] = useState(false);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const run = async () => {
    setBusy(true);
    setOutcome(null);
    try {
      let test = await api("post", "/api/v1/selling-webhook/test");
      for (let tries = 0; test.state === "waiting" && tries < 15; tries += 1) {
        await new Promise((done) => setTimeout(done, 1000));
        const rows = await api("get", "/api/v1/selling-webhook/deliveries", { query: { limit: 20 } });
        test = (rows as unknown as Delivery[]).find(({ id }) => id === test.id) ?? test;
      }
      if (test.state === "delivered") setOutcome({ tone: "success", text: "The test arrived. Your portal took it." });
      else if (test.state === "given_up") setOutcome({ tone: "error", text: `The test did not arrive. ${test.problem ? problemText(test.problem, test.status) : ""}` });
      else setOutcome({ tone: "info", text: "The test is still on its way. See “Messages sent” in a moment." });
      await sent();
    } catch (error) {
      setOutcome({ tone: "error", text: errorText(error) });
    } finally {
      setBusy(false);
    }
  };
  return {
    outcome,
    button: <Button size="sm" aria-disabled={busy} onClick={() => !busy && void run()}>{busy ? "Sending a test…" : "Send a test"}</Button>,
  };
}

function SetReceiver({ webhook, close, done }: { webhook: SellingWebhook; close: () => void; done: (secret: string | null) => Promise<unknown> }) {
  const { receiver, events } = webhook;
  const [all, setAll] = useState(!receiver || receiver.events.length >= events.length);
  return (
    <FormDialog title={receiver ? "Change the connection" : "Messages to your portal"} submit={receiver ? "Save" : "Save and show the secret"} close={close} action={async (data) => {
      const chosen = events.filter((kind) => data.has(`event:${kind}`));
      if (!all && chosen.length === 0) throw new ApiFailure(0, "INVALID", "Choose at least one kind of event.");
      const made = await api("put", "/api/v1/selling-webhook", {
        body: { url: text(data, "url").trim(), events: all ? undefined : chosen },
      });
      await done(made.secret ?? null);
    }}>
      {(fields) => (
        <>
          <Field label="Address of your portal" name="url" type="url" defaultValue={receiver?.url} placeholder="https://" hint="The page that takes the messages. Whoever builds your portal knows it. Only https." error={fields.url} maxLength={500} autoComplete="off" required />
          <Checkbox label="Tell about everything" hint="Also about kinds of events that come with later versions once you save again." toggle checked={all} onChange={(event) => setAll(event.target.checked)} />
          {!all && (
            <div className="space-y-4">
              {grouped(events).map(([group, kinds]) => (
                <fieldset key={group} className="space-y-2">
                  <legend className="mb-2 text-sm font-medium">{group}</legend>
                  {kinds.map(([kind, label]) => <Checkbox key={kind} name={`event:${kind}`} label={label} defaultChecked={!receiver || receiver.events.includes(kind)} />)}
                </fieldset>
              ))}
            </div>
          )}
          {fields.events && <p role="alert" className="text-sm text-destructive">{fields.events}</p>}
          {receiver && <p className="text-muted-foreground">Messages that wait go to the new address. The secret stays.</p>}
        </>
      )}
    </FormDialog>
  );
}

function Deliveries({ list, receiver, changed }: {
  list: ReturnType<typeof useList<"/api/v1/selling-webhook/deliveries">>;
  receiver: Receiver | null;
  changed: () => Promise<unknown>;
}) {
  const notify = useNotice();
  const [busy, setBusy] = useState<string | null>(null);
  const [failed, setFailed] = useState("");
  const again = async (row: Delivery) => {
    setBusy(row.id);
    setFailed("");
    try {
      await api("post", "/api/v1/selling-webhook/deliveries/{id}/again", { path: { id: row.id } });
      notify("It is sent again now.");
      await changed();
    } catch (error) {
      setFailed(errorText(error));
    } finally {
      setBusy(null);
    }
  };
  return (
    <>
    <ErrorAlert>{failed}</ErrorAlert>
    <DataTable
      list={list}
      label="Messages to your portal"
      empty="Nothing here. A message goes out as soon as something happens that your portal wants to know."
      columns={[
        {
          header: "What happened",
          cell: (row) => (
            <>
              {eventText(row.kind)}
              {(row.customer ?? row.reseller) && (
                <span className="block text-sm font-normal text-muted-foreground">
                  {row.customer ? <LinkTo to="customer" id={row.customer}>Open customer</LinkTo> : <LinkTo to="reseller" id={row.reseller}>Open reseller</LinkTo>}
                </span>
              )}
            </>
          ),
        },
        { header: "When", cell: (row) => dateTime(row.at) },
        {
          header: "State",
          cell: (row) => {
            const [tone, label] = stateOf(row.state);
            return (
              <>
                <Badge tone={tone}>{label}</Badge>
                {row.problem && <span className="mt-1 block max-w-xs text-sm text-muted-foreground">{problemText(row.problem, row.status)}</span>}
                {row.state === "waiting" && row.next_attempt_at && row.attempts > 0 && (
                  <span className="block text-sm text-muted-foreground">Next try at {dateTime(row.next_attempt_at)}</span>
                )}
              </>
            );
          },
        },
        { header: "Tries", right: true, cell: (row) => number(row.attempts) },
        {
          header: "Actions",
          actions: true,
          cell: (row) => receiver && (row.state !== "waiting" || row.attempts > 0) && row.kind !== "test" && (
            <Button variant="outline" size="sm" aria-disabled={busy === row.id} onClick={() => busy === null && void again(row)}>
              Send again<span className="sr-only">: {eventText(row.kind)}, {dateTime(row.at)}</span>
            </Button>
          ),
        },
      ]}
    />
    </>
  );
}

/** The keys that can give plans. They end by themselves, and then the shop stands still. */
function Keys() {
  const list = useList("/api/v1/api-keys", {});
  const [now] = useState(() => Date.now());
  const keys = list.rows.filter((key) => key.permissions.includes("plans:assign") && !key.revoked_at && new Date(key.expires_at).getTime() > now);
  if (list.loading || list.error) return null;
  return (
    <Card title="Keys of your portal" hint="With such a key your portal creates customers and gives them plans. Only your own keys are listed." action={<Link href="/api-keys" className={buttonLook({ variant: "outline", size: "sm" })}>{keys.length > 0 ? "API keys" : "Create a key"}</Link>} flush>
      <ShortList
        empty="You have no key that may give plans. Create one under “API keys” and tick “Give plans and totals”. It needs the address of the server of your portal."
        items={keys.map((key) => ({
          key: key.id,
          title: <span className="font-medium">{key.name}</span>,
          hint: `Ends on ${date(key.expires_at)}. Only from ${key.networks.map(network).join(", ")}. ${key.last_used_at ? `Last used ${ago(key.last_used_at)}` : "Never used"}.`,
          state: keyState(key, now),
        }))}
      />
      {keys.length > 0 && <p className="border-t p-5 text-sm text-muted-foreground">Keys also end when you change your password. You get an email 30 and 7 days before a key ends.</p>}
    </Card>
  );
}
