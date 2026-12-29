import type { BrandColors, BrandTone } from "./api-types";

/*
 * What the API will make of a main colour, for the preview while somebody
 * chooses. The same steps as `crates/brands/src/color.rs`, which decides.
 */

type Triple = readonly [number, number, number];
const BLACK: Triple = [10, 10, 10];
const WHITE: Triple = [255, 255, 255];
const TEXT = 4.5;
const SHAPE = 3;

const linear = (value: number) =>
  value / 255 <= 0.04045 ? value / 255 / 12.92 : ((value / 255 + 0.055) / 1.055) ** 2.4;

/** OKLab: lightness changes without changing how the hue looks. */
export function toLab([red, green, blue]: Triple): Triple {
  const [r, g, b] = [linear(red), linear(green), linear(blue)];
  const l = Math.cbrt(0.4122214708 * r + 0.5363325363 * g + 0.0514459945 * b);
  const m = Math.cbrt(0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b);
  const s = Math.cbrt(0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b);
  return [
    0.2104542553 * l + 0.793617785 * m - 0.0040720468 * s,
    1.9779984951 * l - 2.428592205 * m + 0.4505937099 * s,
    0.0259040371 * l + 0.7827717662 * m - 0.808675766 * s,
  ];
}

function toLinear([light, a, b]: Triple): Triple {
  const l = (light + 0.3963377774 * a + 0.2158037573 * b) ** 3;
  const m = (light - 0.1055613458 * a - 0.0638541728 * b) ** 3;
  const s = (light - 0.0894841775 * a - 1.291485548 * b) ** 3;
  return [
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
  ];
}

const byte = (value: number) => {
  const part = Math.min(Math.max(value, 0), 1);
  return Math.round(255 * (part <= 0.0031308 ? part * 12.92 : 1.055 * part ** (1 / 2.4) - 0.055));
};

/** With less colour where a screen cannot show it at this lightness. */
export function toRgb([light, a, b]: Triple): Triple {
  for (let step = 0; ; step++) {
    const part = 1 - step / 50;
    const shown = toLinear([light, a * part, b * part]);
    if (step === 50 || shown.every((value) => value >= -0.0001 && value <= 1.0001)) {
      return [byte(shown[0]), byte(shown[1]), byte(shown[2])];
    }
  }
}

const luminance = ([r, g, b]: Triple) => 0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b);
export function contrast(one: Triple, two: Triple) {
  const [a, b] = [luminance(one), luminance(two)];
  return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
}
const hex = (color: Triple) => `#${color.map((part) => part.toString(16).padStart(2, "0")).join("")}`;

function tone(color: Triple): BrandTone | null {
  const text = contrast(color, BLACK) > contrast(color, WHITE) ? BLACK : WHITE;
  return contrast(color, text) >= TEXT ? { color: hex(color), text: hex(text) } : null;
}

/** The nearest lightness that stands out from the page and carries text. */
function onPage(color: Triple, page: Triple, step: number): BrandTone | null {
  const good = (one: Triple) => (contrast(one, page) >= SHAPE ? tone(one) : null);
  const [light, a, b] = toLab(color);
  let found = good(color);
  for (let count = 1; !found && count <= 200; count++) {
    found = good(toRgb([Math.min(Math.max(light + step * count, 0), 1), a, b]));
  }
  return found;
}

const oklch = (light: number, chroma: number, degrees: number) => {
  const hue = (degrees * Math.PI) / 180;
  return toRgb([light, chroma * Math.cos(hue), chroma * Math.sin(hue)]);
};
// --muted in styles.css, the grey areas: everything else is lighter in the light theme and darker in the dark one.
const LIGHT = oklch(0.962, 0.005, 230);
const DARK = oklch(0.27, 0.016, 240);

/** Null if it is no `#rrggbb`, or if neither black nor white can be read on it. */
export function brandColors(text: string): BrandColors | null {
  const found = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(text);
  if (!found) return null;
  const color = [1, 2, 3].map((part) => parseInt(found[part] ?? "", 16)) as [number, number, number];
  const own = tone(color);
  const light = onPage(color, LIGHT, -0.005);
  const dark = onPage(color, DARK, 0.005);
  return own && light && dark ? { color: own.color, text_color: own.text, light, dark } : null;
}

/**
 * The colour of the second line in charts, which has to differ from the brand: green next to
 * most brands, blue next to green ones. Names of variables in styles.css.
 */
export function companion(brand: string): "green" | "blue" {
  const [, a, b] = toLab([1, 3, 5].map((at) => parseInt(brand.slice(at, at + 2), 16)) as unknown as Triple);
  const hue = ((Math.atan2(b, a) * 180) / Math.PI + 360) % 360;
  return Math.hypot(a, b) > 0.03 && hue > 100 && hue < 212 ? "blue" : "green";
}
