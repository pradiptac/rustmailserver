// Compares an answer with the description of the API, so that a made-up API cannot say what the
// real one never says. Gives what is wrong, or an empty list.
import { readFileSync } from "node:fs";

const { components: { schemas }, paths } = JSON.parse(readFileSync(new URL("../../../frontend/packages/portal/openapi.json", import.meta.url), "utf8"));

function wrong(value, schema, at) {
  if (schema.$ref) return wrong(value, schemas[schema.$ref.split("/").at(-1)], at);
  if (schema.allOf) return schema.allOf.flatMap((part) => wrong(value, part, at));
  const several = schema.oneOf ?? schema.anyOf;
  if (several) {
    const all = several.map((part) => wrong(value, part, at));
    return all.some((one) => one.length === 0) ? [] : all.toSorted((a, b) => b.length - a.length)[0];
  }
  if (schema.enum) return schema.enum.includes(value) ? [] : [`${at}: ${JSON.stringify(value)} is not known`];
  if (!schema.type) return [];
  const kind = value === null ? "null" : Array.isArray(value) ? "array" : Number.isInteger(value) ? "integer" : typeof value;
  const kinds = [schema.type].flat();
  if (!kinds.includes(kind) && !(kind === "integer" && kinds.includes("number"))) return [`${at}: ${kind} instead of ${kinds}`];
  if (kind === "array") return value.flatMap((one, index) => wrong(one, schema.items ?? {}, `${at}[${index}]`));
  if (kind !== "object") return [];
  return [
    ...(schema.required ?? []).filter((name) => !(name in value)).map((name) => `${at}.${name} is missing`),
    ...Object.entries(value).flatMap(([name, one]) => (schema.properties?.[name] ? wrong(one, schema.properties[name], `${at}.${name}`) : [])),
  ];
}

const known = Object.keys(paths).map((path) => [path, new RegExp(`^${path.replaceAll(/\{\w+\}/g, "[^/]+")}$`)]);
/** The description of a call. Fixed parts of a path win over `{id}`. */
export function described(method, pathname) {
  const path = pathname in paths ? pathname : known.find(([, pattern]) => pattern.test(pathname))?.[0];
  return path && paths[path][method.toLowerCase()];
}
const json = (part) => part?.content?.["application/json"]?.schema;
export function wrongAnswer(method, pathname, status, body) {
  const call = described(method, pathname);
  if (!call) return [`${method} ${pathname} does not exist`];
  const answer = call.responses[status];
  if (!answer) return [`${method} ${pathname} never answers ${status}`];
  return json(answer) ? wrong(body, json(answer), `${method} ${pathname}`) : [];
}
export function wrongRequest(method, pathname, body) {
  const schema = json(described(method, pathname)?.requestBody);
  if (!schema || body === undefined) return [];
  const whole = schema.$ref ? schemas[schema.$ref.split("/").at(-1)] : schema;
  const extra = whole.properties ? Object.keys(body).filter((name) => !(name in whole.properties)) : [];
  return [...wrong(body, schema, "body"), ...extra.map((name) => `body.${name} is not known`)];
}
