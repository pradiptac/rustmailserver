"use client";

import Link from "next/link";
import type { ReactNode } from "react";
import { BrandMark } from "./brand";
import { Footer } from "./footer";

/** Frame of the pages before the sign-in. */
export function AuthLayout({ badge, children }: { badge?: string; children: ReactNode }) {
  return (
    <div className="flex min-h-dvh flex-col">
      <main className="mx-auto flex w-full max-w-md flex-1 flex-col justify-center gap-4 px-4 py-10">
        <BrandMark badge={badge} />
        <div className="space-y-5 rounded-box border border-base-300 bg-base-100 p-6 sm:p-8">
          {children}
        </div>
        <Link href="/licences" className="link link-hover self-center text-sm text-base-content/75">Licences</Link>
      </main>
      <Footer />
    </div>
  );
}
