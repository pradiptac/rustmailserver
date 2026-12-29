import { headers } from "next/headers";
import type { ReactNode } from "react";
import { BrandProvider } from "../components/brand";
import type { BrandTone } from "../lib/api-types";
import { companion } from "../lib/brand-colors";
import { PRODUCT, type Brand } from "../lib/portal";
import { BRAND_HEADER } from "./brand";
import { NONCE_HEADER } from "./security-policy";

const COLOR = /^#[0-9a-f]{6}$/;
const LOGO = /^\/api\/v1\/brand\/logo\/[0-9a-f]{64}$/;

/** Name, logo and colours for the address of this request; see `brandedPolicy`. */
export async function readBrand(): Promise<Brand & { css: string | null }> {
  const text = (await headers()).get(BRAND_HEADER);
  if (!text) return { ...PRODUCT, css: null };
  const { name, logo, colors } = JSON.parse(decodeURIComponent(text));
  const tone = ({ color, text }: BrandTone) => {
    // They go into a style sheet, so nothing else may be in them.
    if (!COLOR.test(color) || !COLOR.test(text)) throw new Error("not a colour");
    // The text, the icons and the second line of a chart are chosen for our own accent.
    return `:root:root{--brand:${color};--brand-ink:${text};--brand-text:var(--any-brand-text);--tile:var(--any-brand-text);--chart-2:var(--${companion(color)})}`;
  };
  return {
    name,
    logo: logo && LOGO.test(logo) ? logo : null,
    css: colors
      ? `${tone(colors.light)}@media (prefers-color-scheme:dark){${tone(colors.dark)}}`
      : null,
  };
}

/** Body of a portal in the look of its brand. */
export async function Branded({ children }: { children: ReactNode }) {
  const { name, logo, css } = await readBrand();
  const nonce = (await headers()).get(NONCE_HEADER) ?? undefined;
  return (
    <BrandProvider brand={{ name, logo }}>
      {/* Browsers hide the nonce from scripts, which React would call a difference. */}
      {css && <style nonce={nonce} suppressHydrationWarning dangerouslySetInnerHTML={{ __html: css }} />}
      {children}
    </BrandProvider>
  );
}
