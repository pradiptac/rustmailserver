/**
 * The query of the address while it changes. The router needs a moment for each change, and
 * whoever chooses two filters in that time would lose the first one.
 */
export class ChangingAddress {
  #waiting: { pathname: string; query: string; until: number } | undefined;

  /** The query with this one changed. `current` is what the address shows now. */
  change(pathname: string, current: string, name: string, value: string, now = Date.now()): string {
    const waiting = this.#waiting;
    const next = new URLSearchParams(waiting?.pathname === pathname && now < waiting.until ? waiting.query : current);
    if (value) next.set(name, value);
    else next.delete(name);
    const query = next.toString();
    // If something else has changed the address meanwhile, this one never arrives.
    this.#waiting = { pathname, query, until: now + 5_000 };
    return query;
  }

  /** The address shows this now. */
  arrived(pathname: string, query: string): void {
    if (this.#waiting?.pathname !== pathname || this.#waiting.query === query) this.#waiting = undefined;
  }
}
