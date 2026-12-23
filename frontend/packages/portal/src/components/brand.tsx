"use client";

import { Mails } from "lucide-react";
import Link from "next/link";
import { createContext, useContext, type ReactNode } from "react";
import { PRODUCT, type Brand } from "../lib/portal";

const BrandContext = createContext<Brand>(PRODUCT);
export const useBrand = () => useContext(BrandContext);

export function BrandProvider({ brand, children }: { brand: Brand; children: ReactNode }) {
  return <BrandContext value={brand}>{children}</BrandContext>;
}

/** Logo and name, with the kind of the portal next to it. */
export function BrandMark({ badge, href }: { badge?: string; href?: string }) {
  const { name, logo } = useBrand();
  const content = (
    <>
      {logo ? (
        // Its size is unknown and it is small: nothing for the image optimizer.
        // eslint-disable-next-line @next/next/no-img-element
        <img src={logo} alt="" className="h-7 max-w-24 object-contain" />
      ) : (
        <Mails className="size-6 shrink-0 text-primary" aria-hidden />
      )}
      <span className="truncate">{name}</span>
      {badge && <span className="badge badge-outline badge-sm shrink-0">{badge}</span>}
    </>
  );
  const look = "flex min-w-0 items-center gap-2 text-lg font-semibold";
  return href ? (
    <Link href={href} className={look}>
      {content}
    </Link>
  ) : (
    <p className={look}>{content}</p>
  );
}
