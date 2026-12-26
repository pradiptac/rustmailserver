"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Card, Loaded, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import { ago, dateTime } from "../../lib/format";
import { may } from "../../lib/roles";
import { isSupport } from "../../lib/support";
import { useApi, useList } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { ImportTable, refreshOf } from "./import-list";
import type { MailImportSwitch } from "../../lib/api-types";

/** The worker says that it is alive every minute or so. */
const SILENT = 5 * 60_000;
const runs = ({ worker_runs, worker_seen_at }: MailImportSwitch) =>
  worker_runs ?? (Boolean(worker_seen_at) && Date.now() - Date.parse(worker_seen_at ?? "") < SILENT);

/** For the platform: whether imports run at all, and the switch that stops all of them. */
export function ImportsOfPlatform() {
  const me = useMe();
  // Support staff look at one customer, and see there that everything is paused.
  return may(me, "mail-nodes:read") && !isSupport(me) ? <Switch /> : null;
}

function Switch() {
  const notify = useNotice();
  const manage = may(useMe(), "mail-nodes:manage");
  const state = useApi("/api/v1/import-switch", {}, () => 30_000);
  const [open, setOpen] = useState<"stop" | "go" | null>(null);
  const close = () => setOpen(null);
  const button = (what: "stop" | "go", label: string) =>
    manage && <Button variant={what === "stop" ? "destructive" : "default"} size="sm" onClick={() => setOpen(what)}>{label}</Button>;
  return (
    <>
      <Loaded from={state}>
        {(data) =>
          data.stopped ? (
            <Alert role="status" tone="warning" action={button("go", "Let imports go on")}>
              <p className="font-medium">All imports of old mail are stopped{data.stopped_at && ` since ${dateTime(data.stopped_at)}`}.</p>
              {data.reason && <p>Reason: {data.reason}</p>}
            </Alert>
          ) : !runs(data) ? (
            <Alert role="status" tone="error" action={button("stop", "Stop all imports")}>
              <p className="font-medium">The import worker gives no sign of life, so nothing is copied.</p>
              <p>{data.worker_seen_at ? `It was last seen ${ago(data.worker_seen_at)}.` : "It was never seen."} Look at the container “import-worker”.</p>
            </Alert>
          ) : (
            <Card>
              <div className="flex flex-wrap items-center justify-between gap-3 text-sm">
                <p>Imports are running. The import worker was last seen {ago(data.worker_seen_at ?? "")}.</p>
                {button("stop", "Stop all imports")}
              </div>
            </Card>
          )
        }
      </Loaded>
      {open === "stop" && (
        <FormDialog title="Stop all imports?" submit="Stop all imports" danger close={close} action={async (data) => {
          state.set(await api("put", "/api/v1/import-switch", { body: { stopped: true, reason: text(data, "reason").trim() } }));
          notify("All imports are stopped.");
        }}>
          {(fields) => (
            <>
              <p>
                Within seconds nothing is read from other providers any more, for all customers. Their portal says that imports are paused.
                Nothing is lost: they go on where they were.
              </p>
              <Field label="Reason" name="reason" hint="For the audit log. Customers do not see it." error={fields.reason} maxLength={500} required />
            </>
          )}
        </FormDialog>
      )}
      {open === "go" && (
        <FormDialog title="Let imports go on?" submit="Let imports go on" close={close} action={async () => {
          state.set(await api("put", "/api/v1/import-switch", { body: { stopped: false } }));
          notify("Imports go on.");
        }}>
          <p>Every import goes on where it was.</p>
        </FormDialog>
      )}
    </>
  );
}

/** Imports that write to one mail server, on its page. They put load on it. */
export function ImportsOfNode({ node }: { node: string }) {
  const list = useList("/api/v1/mail-nodes/{id}/imports", {}, { path: { id: node }, refresh: refreshOf });
  return (
    <Screen title="Imports of old mail" section>
      <ImportTable list={list} customers empty="No import writes to this server at the moment." />
    </Screen>
  );
}
