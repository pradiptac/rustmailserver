"use client";

import { DataTable, FilterBar, SelectFilter } from "@resellermail/portal/components/table";
import { Badge, Facts, Loaded, PageHeader, Screen, StatusBadge, type Tone } from "@resellermail/portal/components/ui";
import { CopyValue } from "@resellermail/portal/features/mail/parts";
import type { BackupKind, BackupResult, BackupServer } from "@resellermail/portal/lib/api-types";
import { ago, bytes, dateTime, number } from "@resellermail/portal/lib/format";
import { useApi, useList } from "@resellermail/portal/lib/use-api";
import { useFilters } from "@resellermail/portal/lib/use-filters";
import { Alert } from "@resellermail/portal/ui/alert";
import { Disclosure } from "@resellermail/portal/ui/disclosure";
import { NativeSelect } from "@resellermail/portal/ui/input";
import { Progress } from "@resellermail/portal/ui/progress";
import { CircleAlert, CircleX } from "lucide-react";
import { useId, useState } from "react";
import { errorSentence, FILES, KINDS, nameOf, problemsOf } from "./states";

const RESULTS: Record<BackupResult, readonly [Tone, string]> = { ok: ["success", "Good"], failed: ["error", "Failed"] };
const KIND = Object.keys(KINDS) as BackupKind[];
const RESULT = Object.keys(RESULTS) as BackupResult[];

const moment = (time: string | null | undefined) =>
  time ? <>{dateTime(time)}<span className="block text-sm font-normal text-muted-foreground">{ago(time)}</span></> : null;

function ServerCard({ server }: { server: BackupServer }) {
  const problems = problemsOf(server);
  const files = server.server === FILES;
  const never = !server.last_backup_at;
  const tested = server.last_jobs.find(({ kind }) => kind === "test_restore");
  const worst = problems[0]?.bad;
  return (
    <section className={`rounded-xl border bg-card ${worst ? "border-destructive/50" : ""}`}>
      <div className="flex flex-wrap items-center justify-between gap-2 border-b px-5 py-3.5">
        <h3 className="font-medium">{nameOf(server.server)}</h3>
        <Badge tone={worst ? "error" : problems.length > 0 ? "warning" : "success"}>
          {never ? "No backup" : worst ? "Not safe" : problems.length > 0 ? "Look at it" : "Good"}
        </Badge>
      </div>
      <div className="space-y-5 p-5">
        {problems.length > 0 && (
          <ul className="space-y-2 text-sm">
            {problems.map(({ bad, text }) => (
              <li key={text} className="flex gap-2">
                {bad ? <CircleX className="mt-0.5 size-4 shrink-0 text-destructive" aria-hidden /> : <CircleAlert className="mt-0.5 size-4 shrink-0 text-warning-foreground" aria-hidden />}
                <span className="min-w-0 max-w-prose break-words">{text}</span>
              </li>
            ))}
          </ul>
        )}
        {!never && (
          <Facts items={[
            ["Last good backup", moment(server.last_backup_at)],
            !files && ["Next backup", moment(server.next_backup_at)],
            files
              ? ["Can be brought back", "As it was at each copy"]
              : ["Can be brought back", server.oldest_restorable && server.newest_restorable && `To any moment from ${dateTime(server.oldest_restorable)} until ${dateTime(server.newest_restorable)}`],
            !files && ["Last test restore", tested ? <>{tested.result === "failed" && "Failed: "}{moment(tested.finished_at)}</> : "None yet"],
            !files && ["Log files that wait for the storage", server.log_files_waiting == null ? null : number(server.log_files_waiting)],
            !files && ["Used in the storage", server.stored_bytes == null ? null : bytes(server.stored_bytes)],
          ]} />
        )}
      </div>
    </section>
  );
}

/** All servers share one storage, and each reports its part. */
function Storage({ servers }: { servers: BackupServer[] }) {
  const id = useId();
  const used = servers.reduce((sum, { stored_bytes }) => sum + (stored_bytes ?? 0), 0);
  const size = Math.max(0, ...servers.map(({ storage_bytes }) => storage_bytes ?? 0));
  if (used === 0) return null;
  const part = size > 0 ? used / size : 0;
  return (
    <section className="rounded-xl border bg-card">
      <h3 id={id} className="border-b px-5 py-3.5 font-medium">Storage of all databases</h3>
      <div className="space-y-2 p-5 text-sm">
        {size > 0 ? (
          <>
            <p>{bytes(used)} of {bytes(size)} used, {number(Math.round(part * 100))}%.</p>
            <Progress aria-labelledby={id} tone={part > 0.8 ? "error" : "default"} value={Math.min(part, 1)} max={1} />
            {part > 0.8 && <p className="flex gap-2"><CircleAlert className="mt-0.5 size-4 shrink-0 text-warning-foreground" aria-hidden />It is nearly full. Buy more storage before backups fail.</p>}
          </>
        ) : (
          <p>{bytes(used)} used. No limit is set for the storage, so nobody is warned before it is full.</p>
        )}
        <p className="text-muted-foreground">Older copies that the storage itself still keeps are not counted.</p>
      </div>
    </section>
  );
}

/** No button on purpose: whoever restores has to be at the machine and see what happens. */
function HowToRestore({ servers }: { servers: string[] }) {
  const id = useId();
  const [server, setServer] = useState(servers[0] ?? "platform");
  return (
    <Disclosure title="How to bring a database back">
      <div className="max-w-prose space-y-4 text-sm">
        <p>
          This cannot be done in the portal. Run the commands in the folder of the platform. The platform and each mail server go back alone.
          What came after the chosen moment is lost there, so go back only if there is no other way.
        </p>
        <div className="flex flex-wrap items-center gap-2">
          <label htmlFor={id}>Bring back</label>
          <NativeSelect id={id} look="sm" className="w-auto max-w-full" value={server} onChange={(event) => setServer(event.target.value)}>
            {servers.map((name) => <option key={name} value={name}>{nameOf(name)}</option>)}
          </NativeSelect>
        </div>
        <CopyValue label="To the newest change" value={`scripts/restore.sh ${server} --newest`} hint="For a broken disk or database. It shows what it will do and asks first. The old data stays in the volume." />
        <CopyValue label="To a moment" value={`scripts/restore.sh ${server} --to "YYYY-MM-DD HH:MM:SS"`} hint="After a mistake: enter the time just before it, in UTC and not in your own time." />
        <CopyValue label="Afterwards: only look" value="scripts/after-restore.sh --show" hint="Compares the platform with the mail servers and shows what does not fit. Changes nothing." />
        <CopyValue label="Afterwards: finish" value="scripts/after-restore.sh" hint="Sets right what does not fit, after asking, and lets everything work again. Until it has finished, nobody can change anything." />
      </div>
    </Disclosure>
  );
}

function Jobs({ servers }: { servers: string[] }) {
  const filters = useFilters();
  const chosen = { server: filters.choice("server", servers), kind: filters.choice("kind", KIND), result: filters.choice("result", RESULT) };
  const list = useList("/api/v1/backup-jobs", chosen, { refresh: () => 60_000 });
  return (
    <Screen title="What was done" section>
      <FilterBar>
        <SelectFilter filters={filters} name="server" label="Of" options={servers.map((name) => [name, nameOf(name)])} />
        <SelectFilter filters={filters} name="kind" label="Kind" options={KIND.map((kind) => [kind, KINDS[kind]])} />
        <SelectFilter filters={filters} name="result" label="Result" options={RESULT.map((result) => [result, RESULTS[result][1]])} />
      </FilterBar>
      <DataTable
        list={list}
        label="Backup jobs"
        empty={Object.values(chosen).some(Boolean) ? "Nothing found with these filters." : "Nothing was done yet. The first backup starts by itself soon after the backups are switched on."}
        columns={[
          { header: "What", cell: (row) => KINDS[row.kind] },
          { header: "Of", cell: (row) => nameOf(row.server) },
          {
            header: "Result",
            cell: (row) => (
              <>
                <StatusBadge value={row.result} map={RESULTS} />
                {row.result === "failed" && <span className="mt-1 block max-w-prose">{errorSentence(row.error)}</span>}
              </>
            ),
          },
          { header: "Finished", cell: (row) => <span className="whitespace-nowrap">{dateTime(row.finished_at)}</span> },
          { header: "Took", right: true, cell: (row) => took(row.started_at, row.finished_at) },
        ]}
      />
    </Screen>
  );
}
function took(from: string, to: string) {
  const seconds = Math.round((Date.parse(to) - Date.parse(from)) / 1000);
  return seconds < 120 ? `${number(seconds)}\u00a0s` : `${number(Math.round(seconds / 60))}\u00a0min`;
}

export function Backups() {
  const read = useApi("/api/v1/backups", {}, () => 60_000);
  return (
    <>
      <PageHeader title="Backups" hint="Whether the databases can be brought back, and to which moment." />
      <Loaded from={read}>
        {(servers) => {
          const databases = servers.filter(({ server }) => server !== FILES).map(({ server }) => server);
          const rank = (server: BackupServer) => {
            const [worst] = problemsOf(server);
            return worst ? (worst.bad ? 0 : 1) : 2;
          };
          return (
            <>
              {servers.every(({ last_backup_at }) => !last_backup_at) && (
                <Alert role="alert" tone="error">
                  <div className="max-w-prose space-y-3">
                    <p className="font-medium">No backups are made.</p>
                    <p>If the platform is new, the first ones are still on their way. Otherwise use these commands on the server, or ask whoever runs the installation.</p>
                    <CopyValue label="See what does not work" value="scripts/deploy.sh status" />
                    <CopyValue label="Switch them on" value="scripts/deploy.sh install" hint="Asks for the settings of the backup storage that are missing. Everything else stays as it is." />
                  </div>
                </Alert>
              )}
              <Screen title="State" section>
                <div className="grid gap-4 lg:grid-cols-2">
                  {[...servers].sort((a, b) => rank(a) - rank(b)).map((server) => <ServerCard key={server.server} server={server} />)}
                  <Storage servers={servers} />
                </div>
              </Screen>
              <HowToRestore servers={databases} />
              <Jobs servers={servers.map(({ server }) => server)} />
            </>
          );
        }}
      </Loaded>
    </>
  );
}
