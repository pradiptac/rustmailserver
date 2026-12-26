"use client";

import type { LucideIcon } from "lucide-react";
import { ArrowLeft, Check, ChevronRight, Copy } from "lucide-react";
import Link from "next/link";
import { Fragment, useState, type ComponentProps, type ReactNode } from "react";
import { words } from "../lib/format";
import { usePageTitle } from "../lib/page-title";
import { ApiFailure, errorText } from "../lib/session";
import { Alert } from "../ui/alert";
import { Badge, type Tone } from "../ui/badge";
import { Button } from "../ui/button";
import { Spinner } from "../ui/spinner";
import { ErrorAlert } from "./form";
import { useLoadingSaid } from "./notice";

export { Badge, type Tone };

/** Title of a page with what can be done there. One per page. */
export function PageHeader({ title, hint, back, status, children }: {
  title: ReactNode;
  hint?: ReactNode;
  /** The state of the thing, next to its name. */
  status?: ReactNode;
  back?: { href: string; label: string };
  children?: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-end justify-between gap-x-6 gap-y-3">
      <div className="min-w-0 space-y-1 break-words">
        {back && (
          <Link href={back.href} className="mb-1 inline-flex min-h-6 items-center gap-1.5 text-sm text-muted-foreground hover:text-foreground">
            <ArrowLeft className="size-4 shrink-0" aria-hidden />
            {back.label}
          </Link>
        )}
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <h1 className="min-w-0 text-2xl font-semibold tracking-tight text-balance break-words">{title}</h1>
          {status}
        </div>
        {hint && <p className="max-w-prose text-sm text-muted-foreground">{hint}</p>}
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
        <h2 className="text-lg font-semibold tracking-tight">{title}</h2>
        {actions && <div className="flex flex-wrap items-center gap-2">{actions}</div>}
      </div>
      {children}
    </section>
  );
}

/** A part of a page in a box. */
export function Card({ title, hint, action, flush, children }: {
  title?: string;
  /** What this part is about, in one sentence. */
  hint?: ReactNode;
  action?: ReactNode;
  /** The content reaches the edge, for lists whose rows have their own space. */
  flush?: boolean;
  children: ReactNode;
}) {
  return (
    <section data-slot="card" className="overflow-hidden rounded-xl border bg-card break-words">
      {(title || action) && (
        <div className="flex flex-wrap items-center justify-between gap-x-4 gap-y-2 border-b px-5 py-3.5">
          <div className="min-w-0">
            {title && <h2 className="font-medium">{title}</h2>}
            {hint && <p className="text-sm text-muted-foreground">{hint}</p>}
          </div>
          {action}
        </div>
      )}
      <div className={flush ? "" : "p-5"}>{children}</div>
    </section>
  );
}

/** Several `Stat` in one frame with lines between them. */
export function Figures({ children }: { children: ReactNode }) {
  return (
    <div className="grid gap-px overflow-hidden rounded-xl border bg-card *:rounded-none *:border-0 *:shadow-[0_0_0_1px_var(--line)] sm:grid-cols-2 xl:grid-cols-3 xl:has-[>:nth-child(4):last-child]:grid-cols-4">
      {children}
    </div>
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
      <span className="flex items-center justify-between gap-2 text-sm text-muted-foreground">
        {label}
        <Icon className="size-4 shrink-0" aria-hidden />
      </span>
      <span className="mt-2 block text-2xl font-semibold tracking-tight tabular-nums">{value}</span>
      {detail && <span className="mt-1 block text-sm text-muted-foreground">{detail}</span>}
    </>
  );
  const look = "block rounded-xl border bg-card p-4 sm:p-5";
  return href ? (
    <Link href={href} className={`${look} transition-colors hover:bg-accent focus-visible:-outline-offset-2`}>
      {content}
    </Link>
  ) : (
    <div className={look}>{content}</div>
  );
}

const TASK = {
  error: "bg-destructive/10 text-destructive",
  warning: "bg-warning/15 text-warning-foreground",
  info: "bg-info/10 text-info-foreground",
  success: "bg-success/10 text-success-foreground",
} as const;
export type Task = { icon: LucideIcon; tone: keyof typeof TASK; title: ReactNode; hint?: ReactNode; href?: string };

/** What needs a person, the worst first; each leads to where it is done. In a `Card` with `flush`. */
export function Tasks({ items }: { items: (Task & { key: string })[] }) {
  return (
    <ul className="divide-y">
      {items.map(({ key, icon: Icon, tone, title, hint, href }) => {
        const content = (
          <>
            <span className={`grid size-9 shrink-0 place-items-center rounded-lg ${TASK[tone]}`}>
              <Icon className="size-4.5" aria-hidden />
            </span>
            <span className="min-w-0 flex-1">
              <span className="block font-medium break-words">{title}</span>
              {hint && <span className="block text-sm text-muted-foreground">{hint}</span>}
            </span>
          </>
        );
        const look = "flex items-center gap-4 px-5 py-3.5";
        return (
          <li key={key}>
            {href ? (
              <Link href={href} className={`${look} group transition-colors hover:bg-accent focus-visible:-outline-offset-2`}>
                {content}
                <ChevronRight className="size-4 shrink-0 text-muted-foreground transition-transform group-hover:translate-x-0.5" aria-hidden />
              </Link>
            ) : (
              <div className={look}>{content}</div>
            )}
          </li>
        );
      })}
    </ul>
  );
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
              <dt className="text-sm text-muted-foreground">{item[0]}</dt>
              <dd className="mt-0.5 font-medium break-words">{item[1] || "–"}</dd>
            </div>
          ),
      )}
    </dl>
  );
}

export function Loading() {
  useLoadingSaid();
  return (
    <p data-slot="loading" className="grid place-items-center py-10 text-muted-foreground">
      <Spinner className="size-5" />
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
        <Button variant="outline" size="sm" onClick={() => void retry()}>Try again</Button>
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
        <Alert role="alert">There is nothing at this address. It may have been deleted, or it belongs to somebody else.</Alert>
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
      <Button
        variant="ghost"
        size="icon"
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
      </Button>
      <span role="status" className={result && result !== "Copied" ? "text-sm" : "sr-only"}>
        {result}
      </span>
    </>
  );
}
