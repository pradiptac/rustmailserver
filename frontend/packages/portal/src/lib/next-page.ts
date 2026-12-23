/** Where to go after the sign-in. Anything but a page of this portal gives its start page. */
export function safeNext(next: string | null): string {
  if (!next || !/^\/[\w\-/]*(\?[\w\-=&%.]*)?$/.test(next) || next.startsWith("//")) return "/";
  return /^\/(api|sign-in)(\/|\?|$)/.test(next) ? "/" : next;
}
