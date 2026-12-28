/** Somebody who can be chosen for a shared mailbox or a list. */
export type Person = { id: string; address: string; display_name?: string | null };

/** From A to Z. The API gives the newest first, and nobody looks for a colleague by that. */
export const byAddress = <P extends { address: string }>(people: readonly P[]): P[] =>
  people.toSorted((one, other) => one.address.localeCompare(other.address, "en", { numeric: true }));

/** Chooses one, or takes it out again. Nobody is added beyond the limit. */
export function toggled(chosen: readonly Person[], person: Person, most: number): Person[] {
  if (chosen.some(({ id }) => id === person.id)) return chosen.filter(({ id }) => id !== person.id);
  return chosen.length < most ? [...chosen, person] : [...chosen];
}

/** Those who are not chosen yet, or null if the limit does not allow all of them. */
export function addable(chosen: readonly Person[], shown: readonly Person[], most: number): Person[] | null {
  const known = new Set(chosen.map(({ id }) => id));
  const more = shown.filter(({ id }) => !known.has(id));
  return more.length > 0 && chosen.length + more.length <= most ? more : null;
}

export const matching = <P extends Person>(people: readonly P[], typed: string): P[] => {
  const wanted = typed.trim().toLowerCase();
  return people.filter(({ address, display_name }) => `${address} ${display_name ?? ""}`.toLowerCase().includes(wanted));
};

export const sameChoice = (one: readonly Person[], other: readonly Person[]) =>
  one.length === other.length && addable(one, other, Infinity) === null;

type Place = { name: string; customer: string; customer_name: string; moving?: boolean };
export const severalCustomers = (domains: readonly Pick<Place, "customer">[]) => new Set(domains.map(({ customer }) => customer)).size > 1;
/** A domain in a list to choose from. `named`: for people who look after customers. */
export function domainText({ name, customer_name, moving }: Place, named: boolean) {
  const notes = [named && customer_name, moving && "being moved"].filter(Boolean);
  return notes.length > 0 ? `${name} (${notes.join(", ")})` : name;
}

/** What shared mailboxes cost, in one sentence. Without numbers for people who look at more than one customer. */
export function sharedPrice(usage?: { shared_mailboxes?: number; shared_mailboxes_included?: number } | null) {
  const included = usage?.shared_mailboxes_included;
  if (included === undefined) return "Each plan includes some shared mailboxes. Each further one counts as a mailbox of the plan.";
  const have = usage?.shared_mailboxes ?? 0;
  if (included === 0) return "Your plan includes none, so each shared mailbox counts as a mailbox.";
  return `${included} ${included === 1 ? "is" : "are"} included in your plan, each further one counts as a mailbox. You have ${have}.`;
}

/** How many shared mailboxes count as mailboxes, because the plan does not include them. */
export const beyond = (usage?: { shared_mailboxes?: number; shared_mailboxes_included?: number } | null) =>
  usage?.shared_mailboxes_included === undefined ? 0 : Math.max(0, (usage.shared_mailboxes ?? 0) - usage.shared_mailboxes_included);

/** Where the copy of the old mail is. The mail server names the folder like this too (`folder()` of the API). */
export function folderOf({ display_name: name, address }: Pick<Person, "display_name" | "address">) {
  const plain = Array.from((name ?? address).replace(/[/\\%*"\u0000-\u001f\u007f-\u009f]/g, " ")).slice(0, 100).join("").split(/\s+/).filter(Boolean).join(" ");
  return !plain || plain.startsWith(".") ? address : plain;
}
