"use client";

import { useId, useState, type ComponentProps, type ReactNode } from "react";
import { Checkbox, text } from "../../components/form";
import { useHome, useMe } from "../../components/shell";
import { CopyButton } from "../../components/ui";
import { may } from "../../lib/roles";
import { ApiFailure } from "../../lib/session";
import { useList } from "../../lib/use-api";
import { Input, NativeSelect, RadioInput } from "../../ui/input";

/** What a list of mail is limited to, and whether it stands on the page of something else. */
export type Within = {
  customer?: string;
  reseller?: string;
  domain?: string;
  /** Part of another page: a smaller title and filters of its own. */
  section?: boolean;
};

/** Customers look at their own things, so names of customers say nothing there. */
export const useIsCustomer = () => useMe().tenant.kind === "customer";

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
  const list = useList(
    "/api/v1/domains",
    allowed ? { status: "active", customer, limit: 200 } : null,
  );
  return { allowed, loading: allowed && list.loading, rows: list.rows, tooMany: list.more !== null };
}

export type ActiveDomains = ReturnType<typeof useActiveDomains>;

/**
 * The part before @, and one of the domains. People who may not see domains, or
 * have too many for a list, type the whole address.
 */
export function AddressField({ label, domains, fixed, error }: {
  label: string;
  domains: ActiveDomains;
  /** ID of the only possible domain. */
  fixed?: string;
  error?: string;
}) {
  const rows = fixed ? domains.rows.filter((row) => row.id === fixed) : domains.rows;
  const [first] = rows;
  const id = useId();
  const wrong = { "aria-invalid": error ? true : undefined, "aria-describedby": error ? id : undefined };
  const whole = !first || (domains.tooMany && !fixed);
  return (
    <fieldset className="space-y-1.5">
      <legend className="mb-1.5 text-sm font-medium">{label}</legend>
      {whole ? (
        <Input {...wrong} name="address" type="email" aria-label={label} placeholder="name@example.com" required autoFocus />
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          <Input
            {...wrong}
            name="local"
            aria-label="Name before the @"
            placeholder="name"
            autoCapitalize="none"
            autoComplete="off"
            spellCheck={false}
            required
            autoFocus
            className="w-auto min-w-32 flex-1"
          />
          {rows.length === 1 ? (
            <>
              <span className="min-w-0 text-sm break-all">@{first.name}</span>
              <input type="hidden" name="at" value={first.name} />
            </>
          ) : (
            <span className="flex min-w-40 flex-1 items-center gap-2">
              <span className="text-sm" aria-hidden>@</span>
              <NativeSelect name="at" aria-label="Domain" className="min-w-0 flex-1">
                {rows.map((row) => (
                  <option key={row.id} value={row.name} disabled={row.moving}>{row.name}{row.moving && " (being moved)"}</option>
                ))}
              </NativeSelect>
            </span>
          )}
        </div>
      )}
      {error && <p id={id} className="text-sm text-destructive">{error}</p>}
    </fieldset>
  );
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
export const inGigabytes = (size: number) => String(Math.round((size / GIB) * 100) / 100);

/** One address in each line, or separated by commas or spaces. */
export const addressesIn = (typed: string) => typed.split(/[\s,;]+/).filter(Boolean);
