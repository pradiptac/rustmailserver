"use client";

import { ExternalLink, Upload } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { FormDialog } from "../../components/dialog";
import { Mark } from "../../components/brand";
import { ErrorAlert, Field, SubmitButton, text, TextArea, useSubmit } from "../../components/form";
import { useNotice } from "../../components/notice";
import { useMe } from "../../components/shell";
import { Badge, Card, CopyButton, Loaded, PageHeader } from "../../components/ui";
import { api } from "../../lib/api";
import type { Availability, BrandColors, BrandSettings as Settings, BrandTone } from "../../lib/api-types";
import { brandColors } from "../../lib/brand-colors";
import { dateTime } from "../../lib/format";
import { ApiFailure, errorText } from "../../lib/session";
import { useApi } from "../../lib/use-api";
import { Alert } from "../../ui/alert";
import { Button, buttonLook } from "../../ui/button";
import { Input } from "../../ui/input";
import { Spinner } from "../../ui/spinner";

/** The sign-in page of customers in one theme, in small. A picture, so nothing in it can be used. */
function SignInPicture({ theme, label, tone, name, logo }: {
  theme: "light" | "dark";
  label: string;
  tone: BrandTone;
  name: string;
  logo: string | null;
}) {
  const box = useRef<HTMLDivElement>(null);
  // The security policy of the page forbids styles in the markup. It allows
  // scripts to set them one by one, and that is all a brand changes.
  useEffect(() => {
    box.current?.style.setProperty("--brand", tone.color);
    box.current?.style.setProperty("--brand-ink", tone.text);
  }, [tone.color, tone.text]);
  return (
    <figure className="min-w-0 flex-1 space-y-2">
      <div ref={box} data-brand={theme} role="img" aria-label={`Sign-in page of ${name}, ${label.toLowerCase()}`} className="rounded-xl border bg-background p-5 text-foreground">
        <div aria-hidden className="mx-auto max-w-64 space-y-3">
          <p className="flex min-w-0 items-center gap-2 font-semibold">
            {logo ? (
              // Its size is unknown and it is small: nothing for the image optimizer.
              // eslint-disable-next-line @next/next/no-img-element
              <img src={logo} alt="" className="h-6 max-w-24 object-contain" />
            ) : (
              <Mark className="size-6" />
            )}
            <span className="truncate">{name}</span>
          </p>
          <div className="space-y-3 rounded-xl border bg-card p-4">
            <p className="font-semibold">Sign in</p>
            <span className="block h-8 rounded-lg border border-input" />
            <span className="block h-8 rounded-lg border border-input" />
            <span className="grid h-8 place-items-center rounded-lg bg-primary text-sm font-medium text-primary-foreground">Sign in</span>
          </div>
        </div>
      </div>
      <figcaption className="text-center text-sm text-muted-foreground">{label}</figcaption>
    </figure>
  );
}

function Preview({ name, logo, colors }: { name: string; logo: string | null; colors: BrandColors }) {
  return (
    <div className="flex gap-4 max-sm:flex-col">
      <SignInPicture theme="light" label="Light" tone={colors.light} name={name} logo={logo} />
      <SignInPicture theme="dark" label="Dark" tone={colors.dark} name={name} logo={logo} />
    </div>
  );
}

function AddressCheck({ name }: { name: string }) {
  const [state, setState] = useState<{ for: string; busy?: boolean; found?: Availability; error?: string } | null>(null);
  const current = state?.for === name ? state : null;
  async function check() {
    if (!name || current?.busy) return;
    setState({ for: name, busy: true });
    try {
      setState({ for: name, found: await api("get", "/api/v1/subdomains", { query: { name } }) });
    } catch (failure) {
      setState({ for: name, error: errorText(failure) });
    }
  }
  const found = current?.found;
  return (
    <div className="flex flex-wrap items-center gap-3">
      <Button variant="outline" aria-disabled={!name || current?.busy} onClick={() => void check()}>
        {current?.busy && <Spinner />}
        Check whether it is free
      </Button>
      <span role="status" className={`min-w-0 text-sm break-words ${current?.error || found?.free === false ? "text-destructive" : ""}`}>
        {current?.error ?? (found && (found.free ? `Free: ${found.url}` : (found.reason ?? "This address is not free.")))}
      </span>
    </div>
  );
}

function LookForm({ settings, of, saved }: { settings: Settings; of: string; saved: (settings: Settings) => void }) {
  const me = useMe();
  const { own, applies, subdomains } = settings;
  const [name, setName] = useState(own?.name ?? "");
  const [color, setColor] = useState(own?.colors.color ?? applies.colors.color);
  const current = subdomains.find((one) => one.current)?.name ?? "";
  const [subdomain, setSubdomain] = useState(current);
  const colors = brandColors(color);
  const platform = of === "platform";
  const { onSubmit, pending, fields, message } = useSubmit(async () => {
    saved(
      await api("put", "/api/v1/brands/{id}", {
        path: { id: of },
        body: { name: name.trim(), color: color.toLowerCase(), subdomain: platform ? undefined : subdomain || null },
      }),
    );
  });
  return (
    <form method="post" onSubmit={onSubmit} className="grid gap-x-8 gap-y-6 lg:grid-cols-[minmax(0,5fr)_minmax(0,6fr)] lg:grid-rows-[auto_1fr]">
      <div className="space-y-5">
        <ErrorAlert>{message}</ErrorAlert>
        <Field label="Name" name="name" value={name} onChange={(event) => setName(event.target.value)} error={fields.name} hint="2 to 40 characters. Emails to customers have it as sender, too." minLength={2} maxLength={40} required />
        <div className="flex items-start gap-2">
          <div className="min-w-0 flex-1">
            <Field
              label="Main colour"
              name="color"
              value={color}
              onChange={(event) => setColor(event.target.value.trim())}
              error={fields.color ?? (color.length === 7 && !colors ? "Neither black nor white text can be read on this colour. Make it a little lighter or darker." : undefined)}
              hint="Such as #0f766e. If needed, it is made a little darker or lighter, so that it can be seen."
              pattern="#[0-9a-fA-F]{6}"
              title="# and six digits or letters from a to f"
              maxLength={7}
              spellCheck={false}
              autoComplete="off"
              required
            />
          </div>
          <Input
            type="color"
            aria-label="Choose the main colour"
            className="mt-6.5 w-14 shrink-0 cursor-pointer p-1"
            value={/^#[0-9a-fA-F]{6}$/.test(color) ? color.toLowerCase() : applies.colors.color}
            onChange={(event) => setColor(event.target.value)}
          />
        </div>
        {!platform && (
          <div className="space-y-3">
            <Field
              label="Address of your customers’ portal (optional)"
              name="subdomain"
              value={subdomain}
              onChange={(event) => setSubdomain(event.target.value.trim().toLowerCase())}
              error={fields.subdomain}
              hint="Only the first part, such as “bluewave”. Without one, your customers use the address of the platform. It stays yours for good; links to earlier ones go on working."
              autoComplete="off"
              spellCheck={false}
              maxLength={63}
            />
            {of === me.tenant.id && subdomain !== current && subdomain !== "" && <AddressCheck name={subdomain} />}
          </div>
        )}
      </div>
      {colors && (
        <div className="space-y-1.5 lg:col-start-2 lg:row-span-2 lg:row-start-1">
          <p className="text-sm font-medium">Preview</p>
          <Preview name={name.trim() || "Your name"} logo={own?.logo_url ?? null} colors={colors} />
        </div>
      )}
      <div>
        <SubmitButton pending={pending} small>Save brand</SubmitButton>
      </div>
    </form>
  );
}

/** Every address that was ever chosen: all of them lead to the portal. */
function Addresses({ settings: { subdomains, max_subdomains, blocked }, mine }: { settings: Settings; mine: boolean }) {
  return (
    <Card title="Addresses" hint={`${subdomains.length} of ${max_subdomains} addresses used`} flush>
      <ul className="divide-y text-sm">
        {subdomains.toSorted((a, b) => Number(b.current) - Number(a.current)).map(({ name, url, current }) => (
          <li key={name} className="flex items-center gap-3 py-3 pr-4 pl-5">
            <div className="min-w-0 flex-1">
              <p className="font-medium">{current ? `Portal of ${mine ? "your" : "its"} customers` : `Earlier address, which ${mine ? "you" : "the reseller"} can take again`}</p>
              <p className="break-all text-muted-foreground">{url}</p>
              <Badge className="mt-1.5" tone={blocked ? "error" : current ? "success" : "neutral"}>
                {blocked ? "Switched off" : current ? "In use" : "Links go on working"}
              </Badge>
            </div>
            <CopyButton value={url} label={url} />
          </li>
        ))}
      </ul>
    </Card>
  );
}

const TYPES = ["image/png", "image/jpeg", "image/webp"];

function Logo({ settings, of, changed }: { settings: Settings; of: string; changed: () => void }) {
  const logo = settings.own?.logo_url;
  const [chosen, setChosen] = useState<string | null>(null);
  const notify = useNotice();
  const { onSubmit, pending, fields, message } = useSubmit(async (data) => {
    const file = data.get("logo");
    if (!(file instanceof File) || file.size === 0) throw new ApiFailure(0, "INVALID", "Choose a file first.");
    if (!TYPES.includes(file.type)) throw new ApiFailure(0, "INVALID", "The logo must be a PNG, JPEG or WebP file.");
    if (file.size > 200 * 1024) throw new ApiFailure(0, "INVALID", "The logo can have 200 KB at most. Save it smaller and try again.");
    await api("put", "/api/v1/brands/{id}/logo", { path: { id: of }, body: file });
    changed();
    notify("The logo was replaced.");
  });
  const [removing, setRemoving] = useState(false);
  return (
    <Card title="Logo">
      <div className="space-y-5 text-sm">
        {logo ? (
          <div className="flex flex-wrap items-center gap-4">
            <span className="rounded-lg border bg-muted p-3">
              {/* Small and of unknown size: nothing for the image optimizer. */}
              {/* eslint-disable-next-line @next/next/no-img-element */}
              <img src={logo} alt="Present logo" className="h-10 max-w-48 object-contain" />
            </span>
            <Button variant="outline" onClick={() => setRemoving(true)}>Remove logo</Button>
          </div>
        ) : (
          <p>No logo yet. Only the name is shown.</p>
        )}
        <form method="post" onSubmit={onSubmit} className="space-y-3">
          <ErrorAlert>{message ?? Object.values(fields)[0]}</ErrorAlert>
          <Field
            label="New logo"
            name="logo"
            type="file"
            accept={TYPES.join(",")}
            onChange={(event) => setChosen(event.target.files?.[0]?.name ?? null)}
            hint="PNG, JPEG or WebP, at most 200 KB and 1024 by 1024 pixels. A transparent background looks best in light and dark."
          />
          <Button type="submit" variant="outline" aria-disabled={pending || !chosen}>
            {pending ? <Spinner /> : <Upload aria-hidden />}
            Upload logo
          </Button>
        </form>
      </div>
      {removing && (
        <FormDialog
          title="Remove the logo"
          submit="Remove logo"
          danger
          close={() => setRemoving(false)}
          action={async () => {
            await api("delete", "/api/v1/brands/{id}/logo", { path: { id: of } });
            changed();
            notify("The logo was removed.");
          }}
        >
          <p>Customers then see only the name.</p>
        </FormDialog>
      )}
    </Card>
  );
}

/** Switching the brand of a reseller off and on. Only for the platform. */
function Switch({ settings, of, changed }: { settings: Settings; of: string; changed: () => void }) {
  const [open, setOpen] = useState(false);
  const notify = useNotice();
  const off = Boolean(settings.blocked);
  return (
    <>
      <Button variant={off ? "outline" : "destructive"} onClick={() => setOpen(true)}>
        {off ? "Switch brand on" : "Switch brand off"}
      </Button>
      {open && (
        <FormDialog
          title={off ? "Switch the brand on again" : `Switch the brand ${settings.own?.name ?? ""} off`}
          submit={off ? "Switch on" : "Switch off"}
          danger={!off}
          close={() => setOpen(false)}
          action={async (data) => {
            if (off) await api("delete", "/api/v1/brands/{id}/block", { path: { id: of } });
            else await api("post", "/api/v1/brands/{id}/block", { path: { id: of }, body: { reason: text(data, "reason") } });
            changed();
            notify(off ? "The brand is on again." : "The brand was switched off.");
          }}
        >
          {(fields) =>
            off ? (
              <p>Customers see name, logo and colour again, and the address works.</p>
            ) : (
              <>
                <p>Customers see the brand of the level above at once, and the address of this brand no longer works. Mail is not affected.</p>
                <TextArea label="Reason" name="reason" hint="The reseller sees it." error={fields.reason} maxLength={500} required />
              </>
            )
          }
        </FormDialog>
      )}
    </>
  );
}

/** Brand of one reseller, or of the platform with `platform`. */
export function BrandSettings({ of }: { of: string }) {
  const me = useMe();
  const found = useApi("/api/v1/brands/{id}", { path: { id: of } });
  const notify = useNotice();
  const mine = of === me.tenant.id;
  const platform = me.tenant.kind === "platform";
  const settings = found.data;
  const portal = settings?.subdomains.find((one) => one.current);
  return (
    <>
      <PageHeader title="Brand" hint={mine ? "What your customers see: in their portal, on the sign-in page and in emails." : "What customers see: in their portal, on the sign-in page and in emails."}>
        {portal && !settings?.blocked && (
          <a href={portal.url} target="_blank" rel="noopener noreferrer" className={buttonLook({ variant: "outline" })}>
            <ExternalLink aria-hidden />
            Open the portal of {mine ? "your customers" : "its customers"}
            <span className="sr-only">(opens in a new tab)</span>
          </a>
        )}
        {platform && of !== "platform" && settings?.own && <Switch settings={settings} of={of} changed={() => void found.reload()} />}
      </PageHeader>
      <Loaded from={found}>
        {(data) => (
          <>
            {data.blocked && (
              <Alert tone="error">
                <p className="font-medium">The platform has switched this brand off on {dateTime(data.blocked.blocked_at)}.</p>
                <p>Reason: {data.blocked.reason}</p>
                <p>Customers see the brand below under “What customers see now”. A new name does not switch it on again{mine && "; please contact the platform"}.</p>
              </Alert>
            )}
            {(mine || platform) && (
              <Card title="Look">
                <LookForm
                  settings={data}
                  of={of}
                  saved={(next) => {
                    found.set(next);
                    notify("The brand was saved. Customers see it within a minute.");
                  }}
                />
              </Card>
            )}
            <div className={`grid items-start gap-6 ${data.own ? "lg:grid-cols-2" : ""}`}>
              {data.own && (
                <div className="min-w-0 space-y-6">
                  {data.subdomains.length > 0 && <Addresses settings={data} mine={mine} />}
                  {(mine || platform) && <Logo key={data.own.logo_url} settings={data} of={of} changed={() => void found.reload()} />}
                </div>
              )}
              <Card title="What customers see now" action={data.own && !data.blocked ? <Badge tone="success">Own brand</Badge> : of !== "platform" && <Badge>Brand of the level above</Badge>}>
                <Preview name={data.applies.name} logo={data.applies.logo_url ?? null} colors={data.applies.colors} />
              </Card>
            </div>
          </>
        )}
      </Loaded>
    </>
  );
}
