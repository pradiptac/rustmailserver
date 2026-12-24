"use client";

import type { LucideIcon } from "lucide-react";
import { Check, Copy } from "lucide-react";
import Link from "next/link";
import { Fragment, useState, type ComponentProps, type ReactNode } from "react";
import { words } from "../lib/format";
import { usePageTitle } from "../lib/page-title";
import { ApiFailure, errorText } from "../lib/session";
import { ErrorAlert } from "./form";
import { useLoadingSaid } from "./notice";

/** Title of a page with what can be done there. One per page. */
export function PageHeader({ title, hint, back, children }: {
  title: ReactNode;
  hint?: ReactNode;
  back?: { href: string; label: string };
  children?: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-end justify-between gap-3">
      <div className="min-w-0">
        {back && (
          <Link href={back.href} className="link link-hover text-sm text-base-content/75">
            ← {back.label}
          </Link>
        )}
        <h1 className="text-2xl font-semibold break-words">{title}</h1>
        {hint && <p className="mt-1 max-w-prose text-base-content/75">{hint}</p>}
      </div>
      {children && <div className="flex flex-wrap items-center gap-2">{children}</div>}
    </div>
  );
}

/** The header of the page of one thing: its name is also the title of the window. */
export function DetailHeader({ name, ...props }: Omit<ComponentProps<typeof PageHeader>, "title"> & { name: string }) {
  usePageTitle(name);
  return <PageHeader title={name} {...props} />;
}

/** A page of its own, or with `section` a part of the page of something else. */
export function Screen({ title, hint, back, section, actions, children }: {
  title: ReactNode;
  /** Only for a page of its own. */
  hint?: ReactNode;
  back?: { href: string; label: string };
  section?: boolean;
  actions?: ReactNode;
  children: ReactNode;
}) {
  if (!section) {
    return (
      <>
        <PageHeader title={title} hint={hint} back={back}>{actions}</PageHeader>
        {children}
      </>
    );
  }
  return (
    <section className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-lg font-semibold">{title}</h2>
        {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

/** A part of a page in a box. */
export function Card({ title, action, children }: {
  title?: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <section className="rounded-box border border-base-300 bg-base-100 p-5 sm:p-6">
      {(title || action) && (
        <div className="mb-4 flex flex-wrap items-center justify-between gap-2">
          {title && <h2 className="text-lg font-semibold">{title}</h2>}
          {action}
        </div>
      )}
      {children}
    </section>
  );
}

/** One figure of a dashboard. */
export function Stat({ label, value, detail, icon: Icon, href }: {
  label: string;
  value: ReactNode;
  detail?: ReactNode;
  icon: LucideIcon;
  href?: string;
}) {
  const content = (
    <>
      <span className="flex items-center justify-between gap-2 text-sm text-base-content/75">
        {label}
        <Icon className="size-5 shrink-0 text-primary" aria-hidden />
      </span>
      <span className="block text-2xl font-semibold tabular-nums">{value}</span>
      {detail && <span className="block text-sm text-base-content/75">{detail}</span>}
    </>
  );
  const look = "block space-y-1 rounded-box border border-base-300 bg-base-100 p-5";
  return href ? (
    <Link href={href} className={`${look} hover:border-primary`}>
      {content}
    </Link>
  ) : (
    <div className={look}>{content}</div>
  );
}

const TONES = {
  success: "badge-success",
  warning: "badge-warning",
  error: "badge-error",
  info: "badge-info",
  neutral: "",
} as const;
export type Tone = keyof typeof TONES;

/** Never colour alone: the text says it too. */
export function Badge({ tone = "neutral", children }: { tone?: Tone; children: ReactNode }) {
  return <span className={`badge badge-soft whitespace-nowrap ${TONES[tone]}`}>{children}</span>;
}

/** A value of the API as a label. Values without an entry are shown in plain words. */
export function StatusBadge<T extends string>({ value, map }: {
  value: T;
  map: Partial<Record<T, readonly [tone: Tone, text: string]>>;
}) {
  const [tone, text] = map[value] ?? (["neutral", words(value)] as const);
  return <Badge tone={tone}>{text}</Badge>;
}

/** Names and values, for example on the page of a customer. */
export function Facts({ items }: { items: (readonly [label: string, value: ReactNode] | false | "" | null | undefined)[] }) {
  return (
    <dl className="grid gap-x-8 gap-y-4 sm:grid-cols-2">
      {items.map(
        (item) =>
          item && (
            <div key={item[0]} className="min-w-0">
              <dt className="text-sm text-base-content/75">{item[0]}</dt>
              <dd className="mt-0.5 break-words">{item[1] || "–"}</dd>
            </div>
          ),
      )}
    </dl>
  );
}

export function Loading() {
  useLoadingSaid();
  return (
    <p className="py-10 text-center">
      <span className="loading loading-spinner" aria-hidden />
      <span className="sr-only">Loading…</span>
    </p>
  );
}

/** What stands in place of something that could not be read. */
export function LoadError({ error, retry }: { error: unknown; retry: () => unknown }) {
  // Asking again changes nothing about these.
  const final = error instanceof ApiFailure && (error.status === 403 || error.status === 404);
  return (
    <div className="space-y-3">
      <ErrorAlert>{errorText(error)}</ErrorAlert>
      {!final && (
        <button type="button" className="btn btn-sm" onClick={() => void retry()}>
          Try again
        </button>
      )}
    </div>
  );
}

/** Loading, error or content of one `useApi`. */
export function Loaded<T>({ from, children }: {
  from: { data: T | undefined; error: unknown; reload: () => unknown };
  children: (data: T & {}) => ReactNode;
}) {
  if (from.data === undefined || from.data === null) {
    return from.error ? <LoadError error={from.error} retry={from.reload} /> : <Loading />;
  }
  return (
    <>
      {from.error ? <LoadError error={from.error} retry={from.reload} /> : null}
      {children(from.data)}
    </>
  );
}

/** The thing was deleted, or was never there for this person. */
export const gone = (error: unknown) => error instanceof ApiFailure && error.status === 404;

/**
 * The page of one thing. Its title and the way back are there from the start,
 * also if the thing cannot be read. `kind` is the title until its name is known.
 */
export function DetailPage<T>({ kind, back, from, children }: {
  /** Such as "Domain". */
  kind: string;
  back?: { href: string; label: string };
  from: { data: T | undefined; error: unknown; reload: () => unknown };
  children: (data: T & {}) => ReactNode;
}) {
  const missing = gone(from.error);
  if (from.data !== undefined && from.data !== null && !missing) {
    // With a key, the title is a new element: whoever waited on the old one hears the name.
    return <Fragment key="known">{children(from.data)}</Fragment>;
  }
  return (
    <>
      <PageHeader title={kind} back={back} />
      {missing ? (
        <p role="alert" className="alert alert-soft block">
          There is nothing at this address. It may have been deleted, or it belongs to somebody else.
        </p>
      ) : (
        <Loaded from={from}>{() => null}</Loaded>
      )}
    </>
  );
}

export function CopyButton({ value, label }: { value: string; label: string }) {
  const [result, setResult] = useState<string | null>(null);
  return (
    <>
      <button
        type="button"
        className="btn btn-square btn-ghost btn-sm"
        aria-label={`Copy ${label}`}
        onClick={() =>
          navigator.clipboard.writeText(value).then(
            () => setResult("Copied"),
            () => setResult("Copying is blocked. Select the text instead."),
          )
        }
      >
        {result === "Copied" ? (
          <Check className="size-4" aria-hidden />
        ) : (
          <Copy className="size-4" aria-hidden />
        )}
      </button>
      <span role="status" className={result && result !== "Copied" ? "text-sm" : "sr-only"}>
        {result}
      </span>
    </>
  );
}
