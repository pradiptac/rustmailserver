"use client";

import { useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Field, text } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, Loaded } from "../../components/ui";
import { api } from "../../lib/api";
import type { PortalRules as Rules, SetPortalRules } from "../../lib/api-types";
import { longDate, number } from "../../lib/format";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Choice } from "../mail/parts";
import type { Scope } from "../tenants/labels";
import { allNetworks, NetworkAdvice, NetworkList, Networks } from "./networks";

const DAY = 86_400_000;
/** So far ahead the API lets the day be. */
const MOST_DAYS = 30;
/** The day in the time zone of the reader, as fields for dates have it. */
const dayOf = (time: Date) => [time.getFullYear(), time.getMonth() + 1, time.getDate()].map((part) => String(part).padStart(2, "0")).join("-");
const inDays = (days: number) => dayOf(new Date(Date.now() + days * DAY));
const requiredFrom = ({ two_step }: Rules) => (two_step === "optional" ? null : two_step.required_from);
const people = (count: number) => (count === 1 ? "1 person" : `${number(count)} people`);

/** How the people of one company sign in to their portal: a customer or a reseller, its own or one below. */
export function PortalRules({ of }: { of: Scope }) {
  const me = useMe();
  const where = { path: { id: of.id } };
  const customer = useApi("/api/v1/customers/{id}/sign-in-rules/portal", of.kind === "customer" ? where : null);
  const reseller = useApi("/api/v1/resellers/{id}/sign-in-rules/portal", of.kind === "reseller" ? where : null);
  const found = of.kind === "customer" ? customer : reseller;
  const notify = useNotice();
  const [open, setOpen] = useState<"two-step" | "networks" | null>(null);
  const own = me.tenant.id === of.id;
  // Staff with the right to manage people cannot change it for their own company.
  const manage = may(me, "users:manage") && !me.opened && !(own && me.role.endsWith("_STAFF"));
  const save = async (body: Omit<SetPortalRules, "confirm">, said: string) => {
    found.set(of.kind === "customer"
      ? await api("put", "/api/v1/customers/{id}/sign-in-rules/portal", { ...where, body })
      : await api("put", "/api/v1/resellers/{id}/sign-in-rules/portal", { ...where, body }));
    notify(said);
  };
  const close = () => setOpen(null);
  return (
    <Loaded from={found}>
      {(rules) => (
        <div className="grid items-start gap-5 lg:grid-cols-2">
          <TwoStep rules={rules} own={own} change={manage && (() => setOpen("two-step"))} />
          <Where rules={rules} own={own} change={manage && (() => setOpen("networks"))} />
          {!manage && <p className="text-sm text-muted-foreground lg:col-span-2">Only {own ? "an administrator of your company" : "administrators"} can change this.</p>}
          {open === "two-step" && <ChangeTwoStep rules={rules} own={own} save={save} close={close} />}
          {open === "networks" && <ChangeNetworks rules={rules} own={own} save={save} close={close} />}
        </div>
      )}
    </Loaded>
  );
}

type Shown = { rules: Rules; own: boolean; change: (() => void) | false };

function TwoStep({ rules, own, change }: Shown) {
  const from = requiredFrom(rules);
  const now = from !== null && new Date(from) <= new Date();
  const without = rules.without_two_step;
  return (
    <Card title="Two-step sign-in" action={<Badge tone={now ? "success" : from ? "info" : "neutral"}>{now ? "Required" : from ? "Required soon" : "Each person decides"}</Badge>}>
      <div className="space-y-4 text-sm">
        <p>
          After the password people also enter a code from an app on their phone. A stolen password alone is then useless.{" "}
          {from && (now ? `Everybody needs it since ${longDate(from)}.` : `Everybody needs it from ${longDate(from)}.`)}
        </p>
        <p className="font-medium">
          {rules.people === 0
            ? "Nobody can sign in yet."
            : without === 0
              ? `${rules.people === 1 ? "The only person has" : `All ${number(rules.people)} people have`} set it up.`
              : `${number(without)} of ${people(rules.people)} ${without === 1 ? "has" : "have"} not set it up yet.`}
        </p>
        {from && without > 0 && (
          <p className="text-muted-foreground">
            {now
              ? "The portal asks them to set it up as soon as they open a page, also if they are signed in, and shows nothing else before."
              : `They see a notice on every page${own ? "" : " of their portal"}, and get an email 7 days and 1 day before.`}
          </p>
        )}
        {change && <Button variant="outline" onClick={change}>Change<span className="sr-only"> two-step sign-in</span></Button>}
      </div>
    </Card>
  );
}

function Where({ rules, own, change }: Shown) {
  const limited = rules.networks.length > 0;
  return (
    <Card title="Allowed networks" action={<Badge tone={limited ? "success" : "neutral"}>{limited ? "Limited" : "From everywhere"}</Badge>}>
      <div className="space-y-4 text-sm">
        {limited ? (
          <>
            <p>{own ? "You and your colleagues" : "Its people"} can use the portal only from these networks, and so can API keys:</p>
            <Networks list={rules.networks} />
            <p className="text-muted-foreground">
              Your address now is <span className="font-mono text-[13px]">{rules.your_address}</span>
              {rules.covers_you ? ", which is allowed." : own ? ", which is not allowed." : ". The rule does not apply to you."}
            </p>
          </>
        ) : (
          <p>
            {own ? "You and your colleagues" : "Its people"} can use the portal from everywhere. You can allow only certain networks, such as the one of the office. A
            stolen password is then useless elsewhere.
          </p>
        )}
        {change && <Button variant="outline" onClick={change}>Change<span className="sr-only"> allowed networks</span></Button>}
      </div>
    </Card>
  );
}

type Change = { rules: Rules; own: boolean; save: (body: Omit<SetPortalRules, "confirm">, said: string) => Promise<void>; close: () => void };

function ChangeTwoStep({ rules, own, save, close }: Change) {
  const me = useMe();
  const from = requiredFrom(rules);
  const before = from !== null && new Date(from) <= new Date();
  const [required, setRequired] = useState(from !== null);
  const [day, setDay] = useState(from && !before ? dayOf(new Date(from)) : before ? "" : inDays(7));
  const without = rules.without_two_step;
  return (
    <FormDialog
      title="Two-step sign-in for the portal"
      submit="Save"
      close={close}
      action={async (data) => {
        const chosen = text(data, "day");
        if (required && !before && !chosen) throw new ApiFailure(0, "INVALID", "", { two_step: "Choose a day." });
        // The hour is that of the reader: the day begins when it begins here. One in the past means now.
        const start = before ? from : new Date(`${chosen}T00:00:00`).toISOString();
        await save(
          { two_step: required ? { required_from: start } : "optional", networks: rules.networks },
          !required ? "Each person decides about two-step sign-in now." : before || new Date(start) <= new Date() ? "Everybody needs two-step sign-in now." : `Everybody needs two-step sign-in from ${longDate(start)}.`,
        );
      }}
    >
      {(fields) => (
        <>
          <fieldset className="space-y-2">
            <legend className="sr-only">Who needs two-step sign-in</legend>
            <Choice name="rule" label="Each person decides" hint="Some roles need it anyway, such as administrators of a reseller." checked={!required} onChange={() => setRequired(false)} />
            <Choice name="rule" label="Everybody needs it" hint={`${own ? "You and all your colleagues" : "Everybody of this company"} who sign in to the portal.`} checked={required} onChange={() => setRequired(true)} />
          </fieldset>
          {required && !before && (
            <Field
              label="From this day on"
              name="day"
              type="date"
              value={day}
              min={inDays(0)}
              max={inDays(MOST_DAYS)}
              onChange={(event) => setDay(event.target.value)}
              hint="Within the next 30 days. Give people a few days: today means at once."
              error={fields.two_step}
              required
            />
          )}
          {required && without > 0 && (
            <Alert tone="info">
              <p>
                {people(without)} of {number(rules.people)} {without === 1 ? "has" : "have"} not set it up yet. They keep their account. From that day the portal asks
                them to set it up before it shows anything else.
              </p>
              {own && !me.mfa_enabled && <p>You are one of them.</p>}
            </Alert>
          )}
          {required && <p className="text-muted-foreground">Whoever loses the phone uses a recovery code, or asks an administrator to reset two-step sign-in under “Staff”.</p>}
        </>
      )}
    </FormDialog>
  );
}

function ChangeNetworks({ rules, own, save, close }: Change) {
  const [list, setList] = useState(rules.networks);
  return (
    <FormDialog
      title="Networks for the portal"
      submit="Save"
      close={close}
      action={async (data) => {
        const networks = allNetworks(list, data);
        await save({ two_step: rules.two_step, networks }, networks.length > 0 ? "The portal works only from these networks now." : "The portal works from everywhere now.");
      }}
    >
      {(fields) => (
        <>
          <NetworkAdvice />
          <NetworkList list={list} change={setList} mine={rules.your_address} error={fields.networks} />
          <Alert tone="warning">
            <p>
              This works at once: whoever is signed in from elsewhere cannot do anything any more, also at home and on a phone outside the office Wi-Fi.
              API keys work only from these networks as well.
            </p>
            {own ? <p>If you ever shut yourself out, your support can change this list.</p> : <p>The rule does not apply to you. The administrators of this company get an email about the change.</p>}
          </Alert>
        </>
      )}
    </FormDialog>
  );
}
