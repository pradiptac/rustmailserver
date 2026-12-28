/** Takes in what is shown as far as the limit allows it, or takes all of it out again. */
export function allShown<R extends { id: string }>(chosen: ReadonlyMap<string, R>, rows: readonly R[], most: number): R[] {
  const shown = new Set(rows.map(({ id }) => id));
  const others = [...chosen.values()].filter(({ id }) => !shown.has(id));
  if (rows.every(({ id }) => chosen.has(id))) return others;
  const more = rows.filter(({ id }) => !chosen.has(id));
  return [...chosen.values(), ...more.slice(0, Math.max(0, most - chosen.size))];
}
