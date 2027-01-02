"use client";

import { useEffect, useId, useState, type ComponentProps, type ReactNode } from "react";
import { planWord } from "../../components/billing-elsewhere";
import { Checkbox, text } from "../../components/form";
import { useHome, useMe } from "../../components/shell";
import { CopyButton } from "../../components/ui";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Input, NativeSelect, RadioInput } from "../../ui/input";
import { domainText, severalCustomers } from "./choosing";
import type { Domain } from "../../lib/api-types";

/** What a list of mail is limited to, and whether it stands on the page of something else. */
export type Within = {
  customer?: string;
  reseller?: string;
  domain?: string;
  /** Part of another page: a smaller title and filters of its own. */
  section?: boolean;
};

/** One address that gets the mail, and what to do if it gets none. */
export function Destination({ to, leftOut, className }: { to: string; leftOut: string[]; className: string }) {
  return (
    <li className={className}>
      {to}
      {leftOut.includes(to) && (
        <span className="block text-sm text-muted-foreground">Gets no mail from here: it does not take mail that is passed on. Choose another address.</span>
      )}
    </li>
  );
}

/** Customers look at their own things, so names of customers say nothing there. */
export const useIsCustomer = () => useMe().tenant.kind === "customer";

/** What limits the number and the size of mailboxes: "subscription", or "plan" if another portal sells it. */
export const usePlanWord = () => planWord(useMe());

/** The word "webmail", with a link where the address is that of the person who reads it. */
export function Webmail({ children = "webmail" }: { children?: ReactNode }) {
  const { webmail_url } = useHome();
  if (!useIsCustomer()) return <>{children}</>;
  return (
    <a href={webmail_url} target="_blank" rel="noopener" className="link">
      {children}
      <span className="sr-only"> (opens in a new tab)</span>
    </a>
  );
}

/** Page of the owner of a mailbox for its password, app passwords and two-step sign-in, of the brand. */
export const SECURITY = "/mailbox/security";
export function OwnerPage() {
  const { portal_url } = useHome();
  const name = "“Security of my mailbox”";
  if (!useIsCustomer()) return <>{name}</>;
  return (
    <a href={new URL(SECURITY, portal_url).href} target="_blank" rel="noopener" className="link">
      {name}
      <span className="sr-only"> (opens in a new tab)</span>
    </a>
  );
}

/** A value to copy to another website. */
export function CopyValue({ label, value, hint }: { label: string; value: string; hint?: ReactNode }) {
  return (
    <div className="min-w-0">
      <p className="text-sm text-muted-foreground">{label}</p>
      <div className="mt-1.5 flex min-h-9 items-center gap-1 rounded-lg border bg-muted/60 pr-0.5 pl-3">
        <code className="min-w-0 flex-1 py-1.5 font-mono text-[13px] break-all">{value}</code>
        <CopyButton value={value} label={label.toLowerCase()} />
      </div>
      {hint && <p className="mt-1.5 text-sm break-words text-muted-foreground">{hint}</p>}
    </div>
  );
}

/** One of several ways, with what it means. */
export function Choice({ label, hint, ...input }: Omit<ComponentProps<"input">, "type"> & { label: string; hint?: string }) {
  return (
    <label className="flex cursor-pointer items-start gap-3 rounded-lg border px-3 py-2.5 text-sm transition-colors hover:bg-muted/50 has-checked:border-primary/60 has-checked:bg-accent">
      <RadioInput className="mt-px" {...input} />
      <span className="min-w-0">
        <span className="font-medium">{label}</span>
        {hint && <span className="mt-0.5 block text-muted-foreground">{hint}</span>}
      </span>
    </label>
  );
}

const LETTERS = "abcdefghijkmnpqrstuvwxyz23456789";

/** 100 random bits without characters that look alike, as the API makes them for an import. */
export function newPassword() {
  const letters = Array.from(crypto.getRandomValues(new Uint8Array(20)), (byte) => LETTERS[byte % 32]);
  return letters.join("").replace(/.{5}(?=.)/g, "$&-");
}

/** Offers a generated password first. Read it with `chosenPassword`. */
export function PasswordChoice({ error }: { error?: string }) {
  const [own, setOwn] = useState(false);
  return (
    <fieldset className="space-y-2">
      <legend className="mb-1.5 text-sm font-medium">Password</legend>
      <Choice name="how" value="new" label="Make a strong one and show it to me" checked={!own} onChange={() => setOwn(false)} />
      <Choice name="how" value="own" label="Type one" checked={own} onChange={() => setOwn(true)} />
      {own && <OwnPassword error={error} />}
    </fieldset>
  );
}

function OwnPassword({ error }: { error?: string }) {
  const [shown, setShown] = useState(false);
  return (
    <div className="space-y-2 pt-1">
      <Input
        name="password"
        type={shown ? "text" : "password"}
        aria-label="New password"
        aria-describedby="own-password-note"
        aria-invalid={error ? true : undefined}
        autoComplete="new-password"
        minLength={12}
        maxLength={128}
        required
      />
      <p id="own-password-note" className={`text-sm ${error ? "text-destructive" : "text-muted-foreground"}`}>
        {error ?? "At least 12 characters. Several unrelated words work well."}
      </p>
      <Checkbox label="Show what I type" checked={shown} onChange={(event) => setShown(event.target.checked)} />
    </div>
  );
}

/**
 * `made` is from `newPassword` and stays the same while the dialog is open. If an
 * answer got lost, the mailbox has the password of the first attempt.
 */
export function chosenPassword(data: FormData, made: string) {
  const generated = text(data, "how") === "new";
  // A generated one has to be shown afterwards: nobody has seen it yet.
  return { generated, password: generated ? made : text(data, "password") };
}

/** Domains that can take new addresses; none for people who may not see domains. */
export function useActiveDomains(customer?: string) {
  const allowed = may(useMe(), "domains:read");
  /** Somebody who looks after customers, and not on the page of one of them. */
  const named = !useIsCustomer() && !customer;
  const list = useList(
    "/api/v1/domains",
    allowed ? { status: "active", customer, customer_active: named || undefined, limit: 200 } : null,
  );
  const all: Domain[] = list.rows;
  // New addresses are made in the main domain, and exist in its second names by themselves.
  const rows = all.filter((row) => !row.main_domain);
  if (named) rows.sort((a, b) => a.customer_name.localeCompare(b.customer_name) || a.name.localeCompare(b.name));
  return { allowed, loading: allowed && list.loading, rows, all, tooMany: list.more !== null, named };
}

export type ActiveDomains = ReturnType<typeof useActiveDomains>;

/**
 * The part before @, and one of the domains. People who may not see domains, or
 * have too many for a list, type the whole address.
 */
export function AddressField({ label, domains, fixed, start, error, onDomain }: {
  label: string;
  domains: ActiveDomains;
  /** ID of the only possible domain. */
  fixed?: string;
  /** The whole address that stands there at first. */
  start?: string;
  error?: string;
  /** Tells the name of the domain that was chosen or typed. */
  onDomain?: (name: string) => void;
}) {
  const rows = fixed ? domains.rows.filter((row) => row.id === fixed) : domains.rows;
  const [first] = rows;
  // One that nobody chose would put the address at the wrong customer.
  const open = severalCustomers(rows);
  const id = useId();
  const wrong = { "aria-invalid": error ? true : undefined, "aria-describedby": error ? id : undefined };
  const whole = !first || (domains.tooMany && !fixed);
  return (
    <fieldset className="space-y-1.5">
      <legend className="mb-1.5 text-sm font-medium">{label}</legend>
      {whole ? (
        <Input {...wrong} name="address" type="email" aria-label={label} placeholder="name@example.com" defaultValue={start} onChange={(event) => onDomain?.(event.target.value.split("@")[1] ?? "")} required />
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            {...wrong}
            name="local"
            aria-label="Name before the @"
            placeholder="name"
            defaultValue={start?.split("@")[0]}
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            required
            className="w-auto min-w-[min(100%,8rem)] flex-1"
          />
          {rows.length === 1 ? (
            <>
              <span className="min-w-0 text-sm break-all">@{domainText(first, domains.named)}</span>
              <input type="hidden" name="at" value={first.name} />
            </>
          ) : (
            <span className="flex min-w-[min(100%,10rem)] flex-1 items-center gap-2">
              <span className="text-sm" aria-hidden>@</span>
              <NativeSelect name="at" aria-label="Domain" className="min-w-0 flex-1" defaultValue={open ? "" : undefined} required onChange={(event) => onDomain?.(event.target.value)}>
                {open && <option value="" disabled>Choose a domain</option>}
                {rows.map((row) => <option key={row.id} value={row.name} disabled={row.moving}>{domainText(row, domains.named)}</option>)}
              </NativeSelect>
            </span>
          )}
        </div>
      )}
      {error && <p id={id} className="text-sm text-destructive">{error}</p>}
    </fieldset>
  );
}

/** The domain of the address in an `AddressField`, for what depends on it. Undefined if it is not known. */
export function useDomainOf(domains: ActiveDomains, fixed?: string) {
  const [name, setName] = useState("");
  const wanted = name.trim().toLowerCase();
  const [asked, setAsked] = useState("");
  useEffect(() => {
    // Waits until people stop typing: searching has a small limit.
    const timer = setTimeout(() => setAsked(wanted), 400);
    return () => clearTimeout(timer);
  }, [wanted]);
  /** Then people type the whole address. */
  const whole = domains.tooMany || domains.rows.length === 0;
  const chosen = domains.rows.find((row) => (fixed ? row.id === fixed : row.name === wanted));
  const search = domains.allowed && whole && !chosen && asked.includes(".");
  const found = useList("/api/v1/domains", search ? { status: "active", customer_active: domains.named || undefined, search: asked, limit: 50 } : null);
  const first = severalCustomers(domains.rows) ? undefined : domains.rows.find((row) => !row.moving) ?? domains.rows[0];
  const domain = chosen ?? (whole ? found.rows.find((row) => row.name === wanted) : first);
  return { domain, onDomain: setName };
}

export function typedAddress(data: FormData) {
  if (data.has("address")) return text(data, "address").trim();
  // Many people type the whole address out of habit.
  const local = text(data, "local").trim();
  return local.includes("@") ? local : `${local}@${text(data, "at")}`;
}

const GIB = 1024 ** 3;
export function fromGigabytes(typed: string) {
  const size = Number(typed);
  if (!Number.isFinite(size) || size <= 0) {
    throw new ApiFailure(0, "INVALID", "", { quota_bytes: "Enter a size in GB, such as 5 or 0.5." });
  }
  return Math.round(size * GIB);
}
/** What the name of a mailbox does, next to its field. */
export const NAME_OF_PERSON = "Receivers see it next to the address.";
/** The mail server writes the name of the member next to the address, and mail programs do too. */
export const NAME_OF_SHARED = "Only for you, in the portal. Receivers usually see the name of the member who writes, next to this address.";
export const inGigabytes = (size: number) => String(Math.round((size / GIB) * 100) / 100);

/** One address in each line, or separated by commas or spaces. */
export const addressesIn = (typed: string) => typed.split(/[\s,;]+/).filter(Boolean);
