"use client";

import { Plus, Trash2 } from "lucide-react";
import Link from "next/link";
import { useState, type ReactNode } from "react";
import { FormDialog } from "../../components/dialog";
import { Checkbox, ErrorAlert, Field, SubmitButton, TextArea, text, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { DataTable, FilterBar, SearchFilter, SelectFilter } from "../../components/table";
import { Badge, Card, Loaded, PageHeader, Screen } from "../../components/ui";
import { api } from "../../lib/api";
import type { FalseNamesAction, MailRules, MailRulesPart, MailRulesState, SenderKind, SenderRule, SpamStrictness } from "../../lib/api-types";
import { date, number } from "../../lib/format";
import { useLinks } from "../../lib/links";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useApi, useList } from "../../lib/use-api";
import { useFilters } from "../../lib/use-filters";
import { Alert } from "../../ui/alert";
import { Button } from "../../ui/button";
import { Spinner } from "../../ui/spinner";
import { Choice } from "./parts";
import { endingsIn, errorsAt, namesIn, type NameRow } from "./rule-words";

const MOST_NAMES = 20;
const SPAM: Record<SpamStrictness, readonly [label: string, hint: string]> = {
  gentle: ["Gentle", "Less good mail lands in Junk, but more spam gets through."],
  normal: ["Normal", "Right for most companies."],
  strict: ["Strict", "Less spam. Look into Junk more often, because good mail lands there too."],
};
const ACTIONS: Record<FalseNamesAction, readonly [label: string, hint: string]> = {
  warn: ["Warn", "The mail arrives as usual, and webmail shows a red warning above it."],
  junk: ["Put it into Junk", "For names that are written exactly so. Names with other letters that look alike get the warning."],
};
const KINDS = { blocked: ["error", "Blocked"], allowed: ["success", "Allowed"] } as const;

/** What the mail servers know of it. Nothing of a change holds before all of them have it. */
export function Applying({ state }: { state: MailRulesState }) {
  if (state === "active") return null;
  return state === "pending" ? (
    <p role="status" className="flex items-center gap-2 text-sm">
      <Spinner />
      Saved. The mail server is taking it over, which usually takes a few seconds.
    </p>
  ) : (
    <Alert role="status" tone="warning">
      <p className="font-medium">Saved, but not in force yet.</p>
      <p>A mail server is not ready or does not answer. Until then mail goes on as before your last change. It is tried again by itself.</p>
    </Alert>
  );
}

/** The page of a company about its own mail. */
export function OwnMailRules() {
  const me = useMe();
  return (
    <>
      <PageHeader title="Mail rules" hint="What happens to all mail of your company, on its way out and in. A rule counts for everybody, in webmail, on phones and in mail programs." />
      <MailRulesOf customer={me.tenant.id ?? ""} />
    </>
  );
}

/** The mail rules of one company: for itself to change, for those above to read and to switch off. */
export function MailRulesOf({ customer }: { customer: string }) {
  const me = useMe();
  const notify = useNotice();
  const path = { id: customer };
  const found = useApi("/api/v1/customers/{id}/mail-rules", { path }, ({ state }) => (state === "pending" ? 2000 : state === "waiting" ? 15_000 : null));
  // A new number starts the form again with what the API has now.
  const [round, setRound] = useState(0);
  const [off, setOff] = useState<MailRulesPart | null>(null);
  const manage = may(me, "mailboxes:manage") && !me.opened;
  const take = (rules: MailRules) => {
    found.set(rules);
    setRound((before) => before + 1);
  };
  return (
    <Loaded from={found}>
      {(rules) => {
        const own = manage && rules.may_change;
        const above = manage && !rules.may_change;
        const switched = (part: MailRulesPart) => above && <Button variant="outline" size="sm" onClick={() => setOff(part)}>Switch off<span className="sr-only">: {PARTS[part][0]}</span></Button>;
        return (
          <div className="space-y-6">
            {/* Whoever saves looks at the button, so it is said there. */}
            {(!own || rules.state === "waiting") && <Applying state={rules.state} />}
            {above && <Alert tone="info">Only an administrator of the company can change its mail rules. You can switch them off, for example if good mail does not arrive. The administrators of the company then get an email.</Alert>}
            {own ? <Edit key={round} customer={customer} rules={rules} saved={take} /> : <Read rules={rules} action={switched} />}
            <Mailboxes rules={rules} own={rules.may_change} end={manage && rules.copied > 0 ? () => setOff("copies") : undefined} />
            <Senders key={`senders ${round}`} customer={customer} rules={rules} own={own} clear={above && rules.senders.blocked + rules.senders.allowed > 0 ? () => setOff("senders") : undefined} changed={found.reload} />
            {off && (
              <FormDialog title={`${PARTS[off][1]}?`} submit={PARTS[off][1]} danger close={() => setOff(null)} action={async () => {
                take(await api("post", "/api/v1/customers/{id}/mail-rules/off", { path, body: { part: off } }));
                notify(`${PARTS[off][2]}${above ? " The administrators of the company get an email." : ""}`);
              }}>
                <p>{PARTS[off][3]}</p>
                {above && <p>The administrators of the company get an email about it, and can switch it on again.</p>}
              </FormDialog>
            )}
          </div>
        );
      }}
    </Loaded>
  );
}

const PARTS: Record<MailRulesPart, readonly [name: string, submit: string, done: string, what: string]> = {
  footer: ["footer", "Switch off the footer", "The footer is off.", "New mail goes out without it. Its text is lost, so the company has to write it again."],
  attachments: ["attachments", "Allow all attachments", "All attachments are allowed.", "Mail with any kind of file arrives and goes out again. The list of the company is lost."],
  names: ["false names", "Stop looking for false names", "Nobody looks for false names any more.", "Strangers who use the name of somebody in the company are not marked any more. The list of names is lost."],
  spam: ["spam filter", "Set the spam filter to normal", "The spam filter is normal.", "It is then as strict as for every other company."],
  senders: ["senders", "Remove all senders", "The lists of senders are empty.", "All blocked and all allowed senders are removed. The spam filter alone decides then."],
  copies: ["copies", "End all copies", "No copies are made any more.", "No mailbox of the company is copied to a supervisor any more. Copies that were made stay where they are. The owners get an email."],
};

/** Attachments and names have "on" and "off"; what was typed stays there while it is off. */
function Edit({ customer, rules, saved }: { customer: string; rules: MailRules; saved: (rules: MailRules) => void }) {
  const notify = useNotice();
  const [footer, setFooter] = useState(Boolean(rules.footer));
  const [words, setWords] = useState(rules.footer?.text ?? "");
  const [attachments, setAttachments] = useState(Boolean(rules.attachments));
  const [endings, setEndings] = useState((rules.attachments?.blocked ?? rules.suggested_attachments).join(", "));
  const [names, setNames] = useState(Boolean(rules.names));
  const [people, setPeople] = useState<NameRow[]>(() => {
    const rows = (rules.names?.people ?? []).map(({ name, allowed }, key) => ({ key, name, allowed: allowed.join(", ") }));
    return rows.length > 0 ? rows : [{ key: 0, name: "", allowed: "" }];
  });
  const [touched, setTouched] = useState(false);
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const named = namesIn(people);
    if (names && named.people.length === 0) throw new ApiFailure(0, "INVALID", "", { "names.people.0.name": "Enter a name, or switch this off." });
    const body = {
      footer: footer ? { text: words, everywhere: data.has("everywhere") } : null,
      attachments: attachments ? { blocked: endingsIn(endings) } : null,
      names: names ? { action: text(data, "action") as FalseNamesAction, people: named.people } : null,
      spam: text(data, "spam") as SpamStrictness,
    };
    try {
      saved(await api("put", "/api/v1/customers/{id}/mail-rules", { path: { id: customer }, body }));
    } catch (error) {
      if (!(error instanceof ApiFailure)) throw error;
      throw new ApiFailure(error.status, error.code, error.message, errorsAt(error.fields, named.places), error.retryAfter);
    }
    notify("The mail rules were saved.");
  });
  const missing = rules.suggested_attachments.filter((ending) => !endingsIn(endings).includes(ending));
  const row = (key: number, change: Partial<NameRow>) => setPeople((rows) => rows.map((one) => (one.key === key ? { ...one, ...change } : one)));
  return (
    <form method="post" onSubmit={onSubmit} onChange={() => setTouched(true)} className="space-y-6">
      <div className="grid items-start gap-5 lg:grid-cols-2">
        <Card title="Footer" hint="A text under every email, such as the address of your company.">
          <div className="space-y-4">
            <Checkbox toggle label="Add a footer" checked={footer} onChange={(event) => setFooter(event.target.checked)} />
            {footer && (
              <>
                <TextArea label="Text" name="footer" rows={4} maxLength={1000} value={words} onChange={(event) => setWords(event.target.value)} hint={`Up to 1,000 characters, without pictures. ${number(1000 - words.length)} left.`} error={fields["footer.text"]} required />
                <Checkbox name="everywhere" label="Also on mail inside the company" defaultChecked={rules.footer?.everywhere} hint="Otherwise only on mail that leaves it." />
                <Preview words={words} />
                <p className="text-sm text-muted-foreground">The copy in “Sent” does not show the footer. Signed and encrypted mail goes out without it, because a change would break the signature.</p>
              </>
            )}
          </div>
        </Card>

        <Card title="Attachments" hint="Refuse files that are often dangerous, in mail from outside and in your own.">
          <div className="space-y-4">
            <Checkbox toggle label="Refuse certain kinds of files" checked={attachments} onChange={(event) => setAttachments(event.target.checked)} />
            {attachments && (
              <>
                <TextArea label="Kinds of files" name="attachments" rows={4} value={endings} onChange={(event) => setEndings(event.target.value)} hint="The ending of the file name, such as exe or js. Separate them with commas." error={fields["attachments.blocked"]} autoCapitalize="none" spellCheck={false} required />
                {missing.length > 0 && (
                  <Button variant="outline" size="sm" onClick={() => { setEndings([...endingsIn(endings), ...missing].join(", ")); setTouched(true); }}>
                    <Plus aria-hidden />
                    Add the suggested kinds
                  </Button>
                )}
                <p className="text-sm text-muted-foreground">The whole email is refused, and its sender is told. This is no protection against viruses: a file inside a ZIP file is not seen.</p>
              </>
            )}
          </div>
        </Card>

        <Card title="False names" hint="A stranger writes as “Ann Director”, but from a foreign address, and asks for money.">
          <div className="space-y-4">
            <Checkbox toggle label="Look for the names of these people" checked={names} onChange={(event) => setNames(event.target.checked)} />
            {names && (
              <>
                <fieldset className="space-y-3">
                  <legend className="mb-2 text-sm font-medium">People whose name is protected</legend>
                  {people.map((person, place) => (
                    <div key={person.key} className="space-y-3 rounded-lg border p-3">
                      <Field label="Name" name={`name-${person.key}`} value={person.name} onChange={(event) => row(person.key, { name: event.target.value })} error={fields[`names.people.${place}.name`]} hint="First and last name." maxLength={100} autoComplete="off" />
                      <Field label="Addresses that may use the name" name={`allowed-${person.key}`} value={person.allowed} onChange={(event) => row(person.key, { allowed: event.target.value })} error={fields[`names.people.${place}.allowed`]} hint="Their own one and private ones, up to 5, separated by commas." autoComplete="off" autoCapitalize="none" spellCheck={false} />
                      {people.length > 1 && (
                        <Button variant="ghost" size="sm" onClick={() => { setPeople(people.filter(({ key }) => key !== person.key)); setTouched(true); }}>
                          <Trash2 aria-hidden />
                          Remove<span className="sr-only"> {person.name || "this person"}</span>
                        </Button>
                      )}
                    </div>
                  ))}
                  {fields["names.people"] && <p role="alert" className="text-sm text-destructive">{fields["names.people"]}</p>}
                  {people.length < MOST_NAMES && (
                    <Button variant="outline" size="sm" onClick={() => setPeople([...people, { key: Math.max(-1, ...people.map(({ key }) => key)) + 1, name: "", allowed: "" }])}>
                      <Plus aria-hidden />
                      Add a person
                    </Button>
                  )}
                </fieldset>
                <fieldset className="space-y-2">
                  <legend className="mb-2 text-sm font-medium">If somebody else uses the name</legend>
                  {Object.entries(ACTIONS).map(([value, [label, hint]]) => <Choice key={value} name="action" value={value} label={label} hint={hint} defaultChecked={value === (rules.names?.action ?? "warn")} />)}
                </fieldset>
              </>
            )}
          </div>
        </Card>

        <Card title="Spam filter" hint="How much of the mail from outside goes into Junk.">
          <fieldset className="space-y-2">
            <legend className="sr-only">How strict the spam filter is</legend>
            {Object.entries(SPAM).map(([value, [label, hint]]) => <Choice key={value} name="spam" value={value} label={label} hint={hint} defaultChecked={value === rules.spam} />)}
            {fields.spam && <p role="alert" className="text-sm text-destructive">{fields.spam}</p>}
          </fieldset>
        </Card>
      </div>
      <div className="space-y-3 rounded-xl border bg-card p-4">
        <ErrorAlert>{message}</ErrorAlert>
        <div className="flex flex-wrap items-center justify-between gap-3">
          {!touched && rules.state === "pending" ? <Applying state="pending" /> : <p className="max-w-prose text-sm text-muted-foreground">{touched ? "You have changes that are not saved yet." : "These four rules are saved together."} They count for new mail, a few seconds after saving.</p>}
          <SubmitButton pending={pending} small>Save the mail rules</SubmitButton>
        </div>
      </div>
    </form>
  );
}

const OnOff = ({ on }: { on: boolean }) => <Badge tone={on ? "success" : "neutral"}>{on ? "On" : "Off"}</Badge>;

/** How the footer stands under an email. A line of only dashes and the like is a part of the text. */
function Preview({ words }: { words: string }) {
  return (
    <figure className="space-y-2">
      <figcaption className="text-sm font-medium">So it looks</figcaption>
      <div className="space-y-3 rounded-lg border bg-muted/50 p-4 text-sm">
        <p>Dear Mrs Rao,</p>
        <p>thank you for your order. It leaves our house tomorrow.</p>
        <p>Kind regards, Ann</p>
        <p className="border-t pt-3 break-words whitespace-pre-wrap text-muted-foreground">{words.trim() || "Your text stands here."}</p>
      </div>
    </figure>
  );
}

/** The four rules for people who cannot change them. */
function Read({ rules, action }: { rules: MailRules; action: (part: MailRulesPart) => ReactNode }) {
  const { footer, attachments, names, spam } = rules;
  const head = (on: boolean, part: MailRulesPart) => <span className="flex flex-wrap items-center gap-2"><OnOff on={on} />{on && action(part)}</span>;
  return (
    <div className="grid items-start gap-5 lg:grid-cols-2">
      <Card title="Footer" action={head(Boolean(footer), "footer")}>
        {footer ? (
          <div className="space-y-2 text-sm">
            <p className="break-words whitespace-pre-wrap">{footer.text}</p>
            <p className="text-muted-foreground">{footer.everywhere ? "Under all mail, also inside the company." : "Under mail that leaves the company."}</p>
          </div>
        ) : <p className="text-sm text-muted-foreground">No text is added to emails.</p>}
      </Card>
      <Card title="Attachments" action={head(Boolean(attachments), "attachments")}>
        {attachments ? (
          <div className="space-y-2 text-sm">
            <p>Mail with files of these kinds is refused:</p>
            <p className="font-mono text-sm break-words">{attachments.blocked.join(", ")}</p>
          </div>
        ) : <p className="text-sm text-muted-foreground">All kinds of files are allowed.</p>}
      </Card>
      <Card title="False names" action={head(Boolean(names), "names")}>
        {names ? (
          <div className="space-y-2 text-sm">
            <p>{names.action === "warn" ? "Webmail warns" : "Mail goes into Junk"} if somebody else uses one of these names:</p>
            <ul className="space-y-1">
              {names.people.map(({ name, allowed }) => <li key={name}><span className="font-medium">{name}</span> <span className="break-all text-muted-foreground">{allowed.join(", ")}</span></li>)}
            </ul>
          </div>
        ) : <p className="text-sm text-muted-foreground">Nobody’s name is protected.</p>}
      </Card>
      <Card title="Spam filter" action={<span className="flex flex-wrap items-center gap-2"><Badge tone={spam === "normal" ? "neutral" : "success"}>{SPAM[spam][0]}</Badge>{spam !== "normal" && action("spam")}</span>}>
        <p className="text-sm">{SPAM[spam][1]}</p>
      </Card>
    </div>
  );
}

/** What is set on the page of a mailbox, so that nobody looks for it here in vain. */
function Mailboxes({ rules: { inside_only: inside, copied }, own, end }: { rules: MailRules; own: boolean; end?: () => void }) {
  const { mailboxes } = useLinks();
  return (
    <Card title="For single mailboxes" hint={`Set on the page of each mailbox${own ? ", under “Mailboxes”" : ""}.`}>
      <ul className="space-y-3 text-sm">
        <li className="flex flex-wrap items-center justify-between gap-3">
          <span><span className="font-medium">Only inside the company:</span> {inside === 0 ? "no mailbox" : `${number(inside)} ${inside === 1 ? "mailbox" : "mailboxes"}`}</span>
          {inside > 0 && own && mailboxes && <Link href={`${mailboxes}?only=inside_only`} className="link">Show {inside === 1 ? "it" : "them"}</Link>}
        </li>
        <li className="flex flex-wrap items-center justify-between gap-3">
          <span><span className="font-medium">Copies to a supervisor:</span> {copied === 0 ? "no mailbox" : `of ${number(copied)} ${copied === 1 ? "mailbox" : "mailboxes"}`}</span>
          {end && <Button variant="outline" size="sm" onClick={end}>End all copies</Button>}
        </li>
      </ul>
    </Card>
  );
}

function Senders({ customer, rules, own, clear, changed }: { customer: string; rules: MailRules; own: boolean; clear?: () => void; changed: () => Promise<unknown> }) {
  const notify = useNotice();
  const filters = useFilters();
  const kind = filters.get("kind");
  const [adding, setAdding] = useState(false);
  const [removing, setRemoving] = useState<SenderRule | null>(null);
  const list = useList("/api/v1/customers/{id}/mail-rules/senders", { kind: kind === "blocked" || kind === "allowed" ? kind : undefined, search: filters.get("sender") || undefined }, { path: { id: customer } });
  const reload = () => Promise.all([list.reload(), changed()]);
  return (
    <Screen
      section
      title="Blocked and allowed senders"
      actions={own ? <Button onClick={() => setAdding(true)}><Plus aria-hidden />Add a sender</Button> : clear && <Button variant="outline" onClick={clear}>Remove all senders</Button>}
    >
      <p className="max-w-prose text-sm text-muted-foreground">
        {number(rules.senders.blocked)} blocked and {number(rules.senders.allowed)} allowed, of 500 each. They count for the whole company.
      </p>
      <FilterBar>
        <SearchFilter filters={filters} name="sender" label="Search senders" />
        <SelectFilter filters={filters} name="kind" label="Kind" options={[["blocked", "Blocked"], ["allowed", "Allowed"]]} />
      </FilterBar>
      <DataTable
        list={list}
        label="Blocked and allowed senders"
        empty={kind || filters.get("sender") ? "Nobody like this is in the lists." : "Nobody is in the lists. Mail from blocked senders is refused. Mail from allowed ones does not land in Junk."}
        columns={[
          { header: "Sender", cell: (row) => <><span className="break-all">{row.sender.replace(/^@/, "")}</span>{row.sender.startsWith("@") && <span className="block text-sm font-normal text-muted-foreground">Everybody with this domain</span>}</> },
          { header: "Kind", cell: (row) => <Badge tone={KINDS[row.kind][0]}>{KINDS[row.kind][1]}</Badge> },
          { header: "Since", cell: (row) => date(row.created_at) },
          own && { header: "Actions", actions: true, cell: (row) => <Button variant="ghost" size="sm" onClick={() => setRemoving(row)}>Remove<span className="sr-only"> {row.sender}</span></Button> },
        ]}
      />
      {adding && (
        <FormDialog title="Add a sender" submit="Add the sender" close={() => setAdding(false)} action={async (data) => {
          const made = await api("post", "/api/v1/customers/{id}/mail-rules/senders", { path: { id: customer }, body: { sender: text(data, "sender").trim(), kind: text(data, "sender-kind") as SenderKind } });
          notify(`${made.sender.replace(/^@/, "")} is ${KINDS[made.kind][1].toLowerCase()} now.`);
          await reload();
        }}>
          {(fields) => (
            <>
              <Field label="Address or domain" name="sender" hint="person@shop.example for one sender, or shop.example for everybody there. Names in front, such as news.shop.example, count as another domain." error={fields.sender} maxLength={254} autoComplete="off" autoCapitalize="none" spellCheck={false} required />
              <fieldset className="space-y-2">
                <legend className="sr-only">Kind</legend>
                <Choice name="sender-kind" value="blocked" label="Block" hint="Mail is refused, and the sender is told." defaultChecked />
                <Choice name="sender-kind" value="allowed" label="Allow" hint="Mail does not land in Junk. It counts only if the mail really comes from this sender, otherwise anybody could use the address." />
              </fieldset>
            </>
          )}
        </FormDialog>
      )}
      {removing && (
        <FormDialog title={`Remove ${removing.sender.replace(/^@/, "")}?`} submit="Remove the sender" close={() => setRemoving(null)} action={async () => {
          await api("delete", "/api/v1/customers/{id}/mail-rules/senders/{sender}", { path: { id: customer, sender: removing.id } });
          notify("The sender was removed.");
          await reload();
        }}>
          <p>{removing.kind === "blocked" ? "Mail from this sender arrives again." : "The spam filter decides about mail from this sender again."}</p>
        </FormDialog>
      )}
    </Screen>
  );
}
