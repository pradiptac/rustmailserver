"use client";

import Link from "next/link";
import { useBrand } from "./brand";

const VERSION = `v${process.env.RESELLERMAIL_VERSION}`;

/** At the bottom of every page, below its content. */
export function Footer({ changes }: { changes?: string }) {
  const { name } = useBrand();
  return (
    <footer className="border-t px-4 py-3 text-xs text-muted-foreground sm:px-8">
      <div className="mx-auto flex max-w-6xl flex-wrap justify-between gap-x-6 gap-y-1">
        <p>
          <span suppressHydrationWarning>© {new Date().getFullYear()}</span> {name} ·{" "}
          {changes ? (
            <Link href={changes} className="underline-offset-4 hover:underline" aria-label={`${VERSION}, list of changes`}>
              {VERSION}
            </Link>
          ) : (
            VERSION
          )}
        </p>
        <p>
          Developed by{" "}
          <a
            href="https://www.altisinfonet.com"
            target="_blank"
            rel="noopener"
            className="font-medium whitespace-nowrap text-foreground underline-offset-4 hover:underline"
          >
            Altis Infonet Private Limited
          </a>
        </p>
      </div>
    </footer>
  );
}
