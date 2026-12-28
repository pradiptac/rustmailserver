"use client";

import Link from "next/link";
import type { ReactNode } from "react";
import { Backdrop } from "./backdrop";
import { BrandMark } from "./brand";
import { Footer } from "./footer";

/** Frame of the pages before the sign-in. */
export function AuthLayout({ badge, children }: { badge?: string; children: ReactNode }) {
  return (
    <div className="flex min-h-dvh flex-col">
      <main className="relative isolate flex flex-1 flex-col items-center justify-center gap-4 px-4 py-10">
        <Backdrop />
        <div className="w-full max-w-md space-y-6 rounded-2xl border bg-card p-6 shadow-xl shadow-black/5 sm:p-8">
          <BrandMark badge={badge} />
          <div className="space-y-5">{children}</div>
        </div>
        {/* Nothing shines through: the light behind it has every colour. */}
        <Link href="/licences" className="rounded-md bg-background px-2 py-1 text-sm text-foreground underline-offset-4 hover:underline">Licences</Link>
      </main>
      <Footer />
    </div>
  );
}
