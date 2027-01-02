/** What people typed about mail rules, as the API wants it. Without React, so that it can be tested. */

/** Endings of files: with or without a dot, separated by anything, each one once. */
export const endingsIn = (typed: string) =>
  [...new Set(typed.toLowerCase().split(/[\s,;]+/).map((ending) => ending.replace(/^\*?\.+/, "")).filter(Boolean))];

export type NameRow = { key: number; name: string; allowed: string };

/** The names of the list, and for each the place of its row. Rows without anything are left out. */
export function namesIn(rows: readonly NameRow[]) {
  const filled = rows.map((row, place) => ({ ...row, place })).filter((row) => row.name.trim() || row.allowed.trim());
  return {
    people: filled.map(({ name, allowed }) => ({ name: name.trim(), allowed: allowed.split(/[\s,;]+/).filter(Boolean) })),
    places: filled.map(({ place }) => place),
  };
}

/** `names.people.0.name` counts only the rows that were sent. */
export const errorsAt = (fields: Record<string, string>, places: readonly number[]) =>
  Object.fromEntries(
    Object.entries(fields).map(([field, text]) => {
      const row = /^names\.people\.(\d+)\.(.+)$/.exec(field);
      return [row ? `names.people.${places[Number(row[1])] ?? row[1]}.${row[2]}` : field, text];
    }),
  );
