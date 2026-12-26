"use client";

import Link from "next/link";
import { createContext, useContext, type ReactNode } from "react";
import { PRODUCT, type Brand } from "../lib/portal";

const BrandContext = createContext<Brand>(PRODUCT);
export const useBrand = () => useContext(BrandContext);

export function BrandProvider({ brand, children }: { brand: Brand; children: ReactNode }) {
  return <BrandContext value={brand}>{children}</BrandContext>;
}

/** An envelope in the colour of the brand, for everybody without a logo. */
export function Mark({ className = "size-8" }: { className?: string }) {
  return (
    <svg viewBox="0 0 32 32" className={`shrink-0 ${className}`} aria-hidden>
      <rect width="32" height="32" rx="9" className="fill-primary" />
      <g fill="none" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" className="stroke-primary-foreground">
        <path d="M7.5 11.5 16 17.6l8.5-6.1" />
        <path d="M7.5 17v5.5h17V17" opacity=".6" />
      </g>
    </svg>
  );
}

/** Logo and name, with the kind of the portal next to it. */
export function BrandMark({ badge, href }: { badge?: string; href?: string }) {
  const { name, logo } = useBrand();
  const content = (
    <>
      {logo ? (
        // Its size is unknown and it is small: nothing for the image optimizer.
        // eslint-disable-next-line @next/next/no-img-element
        <img src={logo} alt="" className="h-8 max-w-24 shrink-0 object-contain" />
      ) : (
        <Mark />
      )}
      <span className="min-w-0 leading-tight">
        <span className="line-clamp-2 tracking-tight break-words">{name}</span>
        {badge && <span className="block text-xs font-normal text-muted-foreground">{badge} portal</span>}
      </span>
    </>
  );
  const look = "flex min-w-0 items-center gap-2.5 font-semibold";
  return href ? (
    <Link href={href} className={look}>
      {content}
    </Link>
  ) : (
    <p className={look}>{content}</p>
  );
}
