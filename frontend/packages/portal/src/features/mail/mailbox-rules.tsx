"use client";

import { Hourglass, LockKeyhole, ShieldCheck, UserRoundCheck } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { CountrySource, From } from "../../components/country";
import { FormDialog } from "../../components/dialog";
import { Checkbox, Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Figures, Loaded, Loading, Stat } from "../../components/ui";
import { api, request } from "../../lib/api";
import type { ChangeSignInRules, MailboxSignInRules, NetworksPreview } from "../../lib/api-types";
import { dateTime, number } from "../../lib/format";
import { may } from "../../lib/roles";
import { ApiFailure, errorText } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { WAYS } from "../reports/words";
import { allNetworks, NetworkAdvice, NetworkList, Networks } from "../security/networks";
import { BulkResults, MOST_AT_ONCE, REMINDER, type Outcome } from "./bulk";
import type { TwoStepOnly } from "./mailbox-list";
import { Choice, useIsCustomer } from "./parts";
import { PhoneRules } from "./phones";

const boxes = (count: number) => (count === 1 ? "1 mailbox" : `${number(count)} mailboxes`);
const DAYS = 14;

/** How the owners of the mailboxes of one customer sign in: with a code, from where, and who hears of a new country. */
export function MailboxRules({ customer, list }: {
  customer: string;
  /** Address of the list of mailboxes that shows only these. */
  list: (only: TwoStepOnly) => string;
}) {
  const me = useMe();
  const own = useIsCustomer();
  const where = { path: { id: customer } };
  const found = useApi("/api/v1/customers/{id}/sign-in-rules/mailboxes", where);
  const notify = useNotice();
  const [open, setOpen] = useState<"two-step" | "networks" | "remind" | null>(null);
  const [outcome, setOutcome] = useState<Outcome | null>(null);
  const manage = may(me, "mailboxes:manage") && !me.opened;
  const save = async (body: Omit<ChangeSignInRules, "confirm">, said: string) => {
    found.set(await api("put", "/api/v1/customers/{id}/sign-in-rules/mailboxes", { ...where, body }));
    notify(said);
  };
  const close = () => setOpen(null);
  return (
    <>
      <Loaded from={found}>
        {(rules) => {
          const asked = rules.two_step_days != null;
          const limited = rules.networks.length > 0;
          return (
            <div className="space-y-5">
              <Figures>
                <Stat label="With two-step sign-in" icon={ShieldCheck} value={number(rules.set_up)} detail={`of ${boxes(rules.people)}`} href={list("two-step-on")} />
                <Stat label="Not set up yet" icon={Hourglass} tone={asked && rules.missing > 0 ? "warning" : "default"} value={number(rules.missing)} detail={asked ? "Their time is running" : "Nobody asks for it"} href={list("two-step-missing")} />
                {asked && <Stat label="Waiting" icon={LockKeyhole} tone={rules.locked > 0 ? "error" : "default"} value={number(rules.locked)} detail="Time is over" href={list("two-step-locked")} />}
                {(asked || rules.exempt > 0) && <Stat label="Exempt" icon={UserRoundCheck} value={number(rules.exempt)} detail="The rule does not apply" href={list("two-step-exempt")} />}
              </Figures>
              <div className="grid items-start gap-5 lg:grid-cols-2">
                <Card title="Two-step sign-in" action={<Badge tone={asked ? "success" : "neutral"}>{asked ? "Required" : "Each owner decides"}</Badge>}>
                  <div className="space-y-4 text-sm">
                    <p>
                      After the password the owner also enters a code from an app on the phone.{" "}
                      {asked
                        ? `Each owner has ${rules.two_step_days} days to set it up. After that the mailbox waits: mail arrives, but the password alone opens nothing.`
                        : "Each owner can set it up without being asked. You can also require it from everybody."}
                    </p>
                    <p className="text-muted-foreground">Phones and mail programs cannot ask for a code. They use an app password, which the owner makes once for each of them.</p>
                    {manage && (
                      <div className="flex flex-wrap gap-2">
                        <Button variant="outline" onClick={() => setOpen("two-step")}>Change<span className="sr-only"> two-step sign-in of mailboxes</span></Button>
                        {asked && rules.missing + rules.locked > 0 && <Button variant="outline" onClick={() => setOpen("remind")}>Remind the others</Button>}
                      </div>
                    )}
                  </div>
                </Card>
                <Card title="Allowed networks" action={<Badge tone={limited ? "success" : "neutral"}>{limited ? "Limited" : "From everywhere"}</Badge>}>
                  <div className="space-y-4 text-sm">
                    {limited ? (
                      <>
                        <p>Mailboxes can be opened only from these networks, also by phones and mail programs:</p>
                        <Networks list={rules.networks} />
                        {rules.networks_exempt > 0 && <p className="text-muted-foreground">{boxes(rules.networks_exempt)} {rules.networks_exempt === 1 ? "is" : "are"} exempt and can be opened from everywhere.</p>}
                      </>
                    ) : (
                      <p>
                        Mailboxes can be opened from everywhere. You can allow only certain networks, such as the one of the office. A stolen password is then
                        useless elsewhere.
                      </p>
                    )}
                    {manage && <Button variant="outline" onClick={() => setOpen("networks")}>Change<span className="sr-only"> allowed networks of mailboxes</span></Button>}
                  </div>
                </Card>
                <NewCountries customer={customer} manage={manage} />
                <PhoneRules customer={customer} manage={manage} />
              </div>
              {open === "two-step" && <ChangeTwoStep rules={rules} save={save} close={close} />}
              {open === "networks" && <ChangeNetworks customer={customer} own={own} rules={rules} save={save} close={close} />}
              {open === "remind" && <RemindAll customer={customer} count={rules.missing + rules.locked} close={close} show={setOutcome} />}
            </div>
          );
        }}
      </Loaded>
      {outcome && <BulkResults {...outcome} close={() => setOutcome(null)} chosen={false} />}
    </>
  );
}

type Change = { rules: MailboxSignInRules; save: (body: Omit<ChangeSignInRules, "confirm">, said: string) => Promise<void>; close: () => void };

function ChangeTwoStep({ rules, save, close }: Change) {
  const [asked, setAsked] = useState(rules.two_step_days != null);
  const { missing, locked } = rules;
  return (
    <FormDialog
      title="Two-step sign-in of mailboxes"
      submit="Save"
      close={close}
      action={(data) => {
        const days = asked ? Number(text(data, "days")) : null;
        if (days !== null && !(Number.isInteger(days) && days >= 3 && days <= 30)) throw new ApiFailure(0, "INVALID", "", { two_step_days: "Enter 3 to 30 days." });
        return save(
          { two_step_days: days, networks: rules.networks },
          days === null ? "Each owner decides about two-step sign-in now." : `Owners have ${days} days to set up two-step sign-in.`,
        );
      }}
    >
      {(fields) => (
        <>
          <fieldset className="space-y-2">
            <legend className="sr-only">Who needs two-step sign-in</legend>
            <Choice name="rule" label="Each owner decides" checked={!asked} onChange={() => setAsked(false)} />
            <Choice name="rule" label="Everybody needs it" hint="Also for mailboxes that you create later. You can exempt single ones on their page." checked={asked} onChange={() => setAsked(true)} />
          </fieldset>
          {asked && (
            <>
              <Field label="Days to set it up" name="days" type="number" inputMode="numeric" min={3} max={30} defaultValue={rules.two_step_days ?? DAYS} hint="3 to 30. For each mailbox they begin now, or when it is created." error={fields.two_step_days} required />
              <Alert tone="info">
                <p className="font-medium">What the owners notice</p>
                <ul className="list-disc space-y-1 pl-4">
                  <li>{missing > 0 ? `${boxes(missing)} ${missing === 1 ? "gets" : "get"} an email that explains it step by step.` : "Every mailbox has it already."}</li>
                  <li>They need a phone, and about five minutes.</li>
                  <li>When the days are over, the mailbox waits: mail arrives, but nobody opens it with the password until two-step sign-in is set up.</li>
                  <li>App passwords from before go on working. Programs that use the password of the mailbox need an app password.</li>
                </ul>
              </Alert>
            </>
          )}
          {!asked && rules.two_step_days != null && (
            <p>{locked > 0 ? `${boxes(locked)} that ${locked === 1 ? "waits" : "wait"} can be opened with the password again.` : "Nobody has to set it up any more."} Whoever has set it up keeps it.</p>
          )}
        </>
      )}
    </FormDialog>
  );
}

/** First the list, then who would be kept out, and only then it is saved. */
function ChangeNetworks({ customer, own, rules, save, close }: Change & { customer: string; own: boolean }) {
  const [list, setList] = useState(rules.networks);
  const [mine, setMine] = useState<string | null>(null);
  const [preview, setPreview] = useState<NetworksPreview | null>(null);
  const [failed, setFailed] = useState<string | null>(null);
  const look = useCallback((networks: string[]) => api("post", "/api/v1/customers/{id}/sign-in-rules/mailboxes/preview", { path: { id: customer }, body: { networks } }), [customer]);
  useEffect(() => {
    // Only the preview says where this person is.
    look([]).then(({ your_address }) => setMine(your_address), (error: unknown) => setFailed(errorText(error)));
  }, [look]);
  const everywhere = preview?.networks.length === 0;
  return (
    <FormDialog
      title={preview ? (everywhere ? "Allow all networks?" : "Who would be locked out") : "Networks for mailboxes"}
      submit={preview ? (everywhere ? "Allow all networks" : "Allow only these networks") : "Next: check who is affected"}
      close={close}
      action={async (data) => {
        if (!preview) {
          const next = await look(allNetworks(list, data));
          setList(next.networks);
          setPreview(next);
          return false;
        }
        await save(
          { two_step_days: rules.two_step_days ?? null, networks: preview.networks },
          everywhere ? "Mailboxes can be opened from everywhere now." : "Mailboxes can be opened only from these networks now.",
        );
      }}
    >
      {(fields) =>
        preview ? (
          <>
            <Affected preview={preview} own={own} />
            <Button variant="link" className="min-h-6" onClick={() => setPreview(null)}>Change the list</Button>
          </>
        ) : failed ? (
          <Alert tone="error" role="alert">{failed}</Alert>
        ) : mine === null ? (
          <Loading />
        ) : (
          <>
            <NetworkAdvice />
            <NetworkList list={list} change={setList} mine={mine} error={fields.networks} />
            <Alert tone="warning">
              After 100 refusals within an hour the mail server blocks an address for an hour, for everybody there. So a mistake in this list can shut out a
              whole office, and the block does not end when you correct the list.
            </Alert>
            <p className="text-muted-foreground">Nothing changes yet. First you see who would be locked out.</p>
          </>
        )
      }
    </FormDialog>
  );
}

function Affected({ preview, own }: { preview: NetworksPreview; own: boolean }) {
  const { mailboxes_outside: outside, sign_ins: rows } = preview;
  if (preview.networks.length === 0) return <p>All mailboxes can then be opened from everywhere again, with their password or an app password.</p>;
  const bothKinds = rows?.some((row) => row.also_at);
  return (
    <div className="space-y-4">
      <div className="space-y-1.5">
        <p>Mailboxes could be opened only from:</p>
        <Networks list={preview.networks} />
      </div>
      {outside > 0 ? (
        <Alert tone="warning">
          <p className="font-medium">{number(outside)} of {boxes(preview.mailboxes_limited)} {outside === 1 ? "was" : "were"} opened from elsewhere in the last {preview.days} days, or refused there.</p>
          <p>From there it does not work with this list, also not with an app password or on a phone. Exempt people who travel or work from home, on the page of their mailbox.</p>
        </Alert>
      ) : (
        <Alert tone="success">Nobody has opened a mailbox from elsewhere in the last {preview.days} days.</Alert>
      )}
      {bothKinds && (
        <Alert tone="info">Some were also opened from your networks with the other kind of address. Offices often have two, one for IPv4 and one for IPv6. If both are yours, add both.</Alert>
      )}
      {rows === null || rows === undefined ? (
        outside > 0 && <p className="text-muted-foreground">Who that is, you see with the right to the mail log.</p>
      ) : (
        rows.length > 0 && (
          <>
            <div role="region" aria-label="Sign-ins from elsewhere" tabIndex={0} className="max-h-72 overflow-y-auto rounded-lg border">
              <ul className="divide-y">
                {rows.map((row) => (
                  <li key={`${row.mailbox} ${row.way} ${row.network}`} className="flex flex-wrap justify-between gap-x-4 px-3 py-2">
                    <span className="min-w-0">
                      <span className="block font-medium wrap-anywhere">{row.address}</span>
                      <span className="block text-muted-foreground">{WAYS[row.way]}, last on {dateTime(row.last_at)}{row.refused && ", refused"}</span>
                    </span>
                    <span className="min-w-0"><From address={row.network} code={row.country} />{row.also_at && <span className="block text-muted-foreground">also from {row.also_at}</span>}</span>
                  </li>
                ))}
              </ul>
            </div>
            {(preview.total ?? 0) > rows.length && <p className="text-muted-foreground">The newest {number(rows.length)} of {number(preview.total ?? 0)}.</p>}
            <CountrySource source={preview.country_source} />
          </>
        )
      )}
      {own && !preview.covers_you && (
        <Alert tone="warning">
          <p>
            <strong className="font-medium">You would shut yourself out.</strong> You are at {preview.your_address} now, which is not in the list. From here you could
            not open your mailbox any more.
          </p>
          <div className="pt-2"><Checkbox label="I am not in the office now, and the list is right" required /></div>
        </Alert>
      )}
    </div>
  );
}

/** All that still have to do it. The API takes 100 at once, and says for each whether it worked. */
function RemindAll({ customer, count, close, show }: { customer: string; count: number; close: () => void; show: (outcome: Outcome) => void }) {
  const notify = useNotice();
  return (
    <FormDialog
      title={`Remind ${count === 1 ? "1 owner" : `${number(count)} owners`}?`}
      submit="Send the reminder"
      close={close}
      action={async () => {
        const rows: Outcome["rows"] = [];
        for (const two_step of ["missing", "locked"] as const) {
          let cursor: string | undefined;
          do {
            const { data, page } = await request("get", "/api/v1/mailboxes", { query: { customer, two_step, limit: MOST_AT_ONCE, cursor } });
            // Nobody opens a deleted one.
            const mailboxes = data.filter(({ status }) => status !== "deleting" && status !== "purging").map(({ id }) => id);
            if (mailboxes.length > 0) rows.push(...(await api("post", "/api/v1/mailboxes/bulk", { body: { action: "remind", mailboxes } })).results);
            cursor = page.next_cursor ?? undefined;
          } while (cursor);
        }
        if (rows.every((row) => row.ok)) notify(`${rows.length === 1 ? "The reminder is" : `${number(rows.length)} reminders are`} on the way.`);
        else show({ action: "remind", rows });
      }}
    >
      <p>{REMINDER}</p>
    </FormDialog>
  );
}

function NewCountries({ customer, manage }: { customer: string; manage: boolean }) {
  const where = { path: { id: customer } };
  const notify = useNotice();
  const found = useApi("/api/v1/customers/{id}/sign-in-rules/countries", where);
  const [changing, setChanging] = useState(false);
  const state = found.data;
  const known = Boolean(state?.country_source);
  const on = state?.warnings ?? true;
  return (
    <Card title="Sign-ins from a new country" action={state && <Badge tone={known && on ? "success" : "neutral"}>{known ? (on ? "People are told" : "Off") : "Not available"}</Badge>}>
      <Loaded from={found}>
        {(rule) => (
          <div className="space-y-4 text-sm">
            {rule.country_source ? (
              <>
                <p>
                  {rule.warnings
                    ? "We tell people by email when somebody signs in to their mailbox from a country that is new for it, and the same for their account in the portal. Nothing is blocked."
                    : "Nobody is told when somebody signs in from a country that is new for a mailbox."}
                </p>
                {rule.warnings && <p className="text-muted-foreground">For the first 14 days we only learn. Administrators get one summary a day.</p>}
                <CountrySource source={rule.country_source} />
                {manage && <Button variant="outline" onClick={() => setChanging(true)}>{rule.warnings ? "Turn it off" : "Turn it on"}</Button>}
              </>
            ) : (
              <p>This platform has no list of countries at the moment, so nobody is told. Your support can tell you more.</p>
            )}
          </div>
        )}
      </Loaded>
      {changing && (
        <FormDialog
          title={on ? "Tell nobody about new countries?" : "Tell people about new countries?"}
          submit={on ? "Turn it off" : "Turn it on"}
          close={() => setChanging(false)}
          action={async () => {
            found.set(await api("put", "/api/v1/customers/{id}/sign-in-rules/countries", { ...where, body: { warnings: !on } }));
            notify(on ? "Nobody is told about new countries now." : "People are told about sign-ins from a new country now.");
          }}
        >
          <p>
            {on
              ? "Such an email is often the first sign that a password was stolen. Without it, people and administrators see a new country only in the list of sign-ins."
              : "People get an email when somebody signs in to their mailbox from a country that is new for it. Nothing is blocked. For the first 14 days we only learn."}
          </p>
        </FormDialog>
      )}
    </Card>
  );
}
