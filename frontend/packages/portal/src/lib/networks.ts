/** IPv4 as four numbers. Nothing with leading zeros, which some programs read as octal. */
function v4(text: string): number[] | null {
  if (!/^(0|[1-9]\d{0,2})(\.(0|[1-9]\d{0,2})){3}$/.test(text)) return null;
  const numbers = text.split(".").map(Number);
  return numbers.every((number) => number < 256) ? numbers : null;
}

/** The browser knows how IPv6 is written. */
const v6 = (text: string) => /^[0-9a-f:.]+$/i.test(text) && text.includes(":") && URL.canParse(`http://[${text}]/`);

const inside = ([a = 0, b = 0]: number[]) =>
  a === 10 || a === 127 || (a === 172 && b >= 16 && b < 32) || (a === 192 && b === 168) || (a === 169 && b === 254) || (a === 100 && b >= 64 && b < 128);

/** What is wrong with an address or network that somebody typed. The API has the last word; this says it at the field. */
export function networkError(text: string): string | null {
  const [address = "", length, more] = text.split("/");
  const four = v4(address);
  const most = four ? 32 : 128;
  if ((!four && !v6(address)) || more !== undefined || (length !== undefined && (!/^\d{1,3}$/.test(length) || Number(length) > most))) {
    return `“${text}” is not an address or network. Enter for example 203.0.113.7 or 203.0.113.0/24.`;
  }
  if (length !== undefined && Number(length) < (four ? 8 : 16)) {
    return `${text} is too large. Enter only the networks of your company. To allow all networks, leave the list empty.`;
  }
  if (four && inside(four)) {
    return `${text} is only known inside your own network. Enter the address that your office has on the internet.`;
  }
  return null;
}
