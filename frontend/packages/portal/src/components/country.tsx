import type { CountrySource as Source } from "../lib/api-types";
import { country, network } from "../lib/format";

/** Whoever shows a country has to name where it comes from, with a link: the licence of the list asks for it. */
export function CountrySource({ source, className = "" }: { source: Source | null | undefined; className?: string }) {
  if (!source) return null;
  return (
    <p className={`text-sm text-muted-foreground ${className}`}>
      Countries: <a href={source.url} target="_blank" rel="noopener" className="link">{source.text}<span className="sr-only"> (opens in a new tab)</span></a>.
      They are a good guess, not always right.
    </p>
  );
}

/** An address, and below it the country if one is known. */
export function From({ address, code }: { address: string | null | undefined; code: string | null | undefined }) {
  return (
    <>
      <span className="font-mono text-[13px] break-all">{address ? network(address) : "not known"}</span>
      {code && <span className="block text-muted-foreground">{country(code)}</span>}
    </>
  );
}
