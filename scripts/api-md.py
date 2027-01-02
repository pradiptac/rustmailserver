#!/usr/bin/env python3
"""Writes API.md from the contract of the API. scripts/api-types.sh runs it after every change.

  scripts/api-md.py          writes API.md
  scripts/api-md.py --check  fails if API.md is not what the contract says, if an operation has no
                             summary, or if FEATURES.md is of another version
"""

import json
import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONTRACT = json.loads((ROOT / "frontend/packages/portal/openapi.json").read_text())
SCHEMAS = CONTRACT["components"]["schemas"]
METHODS = ("get", "post", "put", "patch", "delete")
# In the order in which people need them.
GROUPS = {
    "auth": "Signing in",
    "account": "Own account",
    "users": "Users",
    "api keys": "API keys",
    "resellers": "Resellers",
    "customers": "Customers",
    "domains": "Domains",
    "mailboxes": "Mailboxes",
    "mailbox owners": "Owners of mailboxes, without a sign-in",
    "mail rules": "Rules of a company for its mail",
    "forwarders": "Forwarders",
    "lists": "Lists",
    "imports": "Old mail from another provider",
    "mail-log": "Where is my email, and sign-ins",
    "usage": "Usage and limits",
    "billing": "Plans, prices, subscriptions, tax documents",
    "plans from elsewhere": "Plans, totals and shares from a selling portal",
    "selling portal": "Messages to a selling portal",
    "wallets": "Wallets",
    "payments": "Payments",
    "brands": "Brands",
    "support": "Support contacts",
    "audit": "Audit log",
    "abuse": "Abuse",
    "mail nodes": "Mail servers",
    "mail moves": "Moves between mail servers",
    "monitoring": "Monitoring",
    "backups": "Backups",
    "health": "Health",
}
used: list[str] = []


def anchor(title: str) -> str:
    return re.sub(r"[^\w\- ]", "", title.lower()).replace(" ", "-")


def named(schema: dict, name: str) -> dict:
    """The same, but with a type of this name in place of the object that is written out."""
    if "$ref" in schema:
        return schema
    if schema.get("properties") or len(schema.get("allOf", [])) > 1:
        SCHEMAS.setdefault(name, schema)
        return {"$ref": f"#/components/schemas/{name}"}
    if "items" in schema:
        return {**schema, "items": named(schema["items"], name)}
    if "oneOf" in schema:
        return {**schema, "oneOf": [named(one, name) for one in schema["oneOf"]]}
    return schema


def name_answers() -> None:
    """The contract writes the data of an answer out, but its envelope has the name:
    `ApiResponse_Domain`, `ListResponse_Domain`, `ApiResponse_Vec_Domain`."""
    for envelope in [name for name in SCHEMAS if name.startswith(("ApiResponse_", "ListResponse_"))]:
        name = re.sub(r"^(Option|Vec)_", "", envelope.split("_", 1)[1])
        inside = SCHEMAS[envelope]["properties"]
        inside["data"] = named(inside["data"], name)


def one_line(text: str | None) -> str:
    # In a table a line break ends the row, and a bar the cell.
    return re.sub(r"\s+", " ", text or "").strip().replace("|", "\\|")


def of(schema: dict) -> str:
    """The type in a few words, with a link if it has a name."""
    if "$ref" in schema:
        name = schema["$ref"].rsplit("/", 1)[1]
        if name not in used:
            used.append(name)
        return f"[{name}](#{anchor(name)})"
    if "allOf" in schema and len(schema["allOf"]) == 1:
        return of(schema["allOf"][0])
    for several in ("oneOf", "anyOf"):
        if several in schema:
            return " or ".join(dict.fromkeys(of(one) for one in schema[several]))
    if "enum" in schema:
        return ", ".join(f"`{value}`" for value in schema["enum"])
    kinds = schema.get("type", "any")
    kinds = kinds if isinstance(kinds, list) else [kinds]
    words = []
    for kind in kinds:
        if kind == "array":
            words.append(f"list of {of(schema.get('items', {}))}")
        elif kind == "object" and isinstance(schema.get("additionalProperties"), dict):
            words.append(f"object of {of(schema['additionalProperties'])}")
        elif kind == "object" and schema.get("properties"):
            inside = schema["properties"].items()
            words.append("object with " + ", ".join(f"`{key}` ({of(one)})" for key, one in inside))
        elif kind == "string" and schema.get("format"):
            words.append(schema["format"])
        else:
            words.append(kind)
    return " or ".join(words)


def limits(schema: dict) -> str:
    words = {
        "minimum": "at least",
        "maximum": "at most",
        "minLength": "characters at least",
        "maxLength": "characters at most",
        "minItems": "entries at least",
        "maxItems": "entries at most",
    }
    return ", ".join(f"{text} {schema[key]}" for key, text in words.items() if key in schema)


def fields(schema: dict) -> tuple[dict, set]:
    """With those of the types it is made of."""
    if "$ref" in schema:
        return fields(SCHEMAS[schema["$ref"].rsplit("/", 1)[1]])
    properties, required = dict(schema.get("properties", {})), set(schema.get("required", []))
    for part in schema.get("allOf", []):
        more, needed = fields(part)
        properties.update(more)
        required |= needed
    return properties, required


def table(schema: dict) -> list[str]:
    properties, required = fields(schema)
    if not properties:
        return []
    lines = ["| Field | Type | Notes |", "|---|---|---|"]
    for name, field in properties.items():
        notes = [one_line(field.get("description")), limits(field)]
        if name not in required:
            notes.append("optional")
        lines.append(f"| `{name}` | {of(field)} | {'; '.join(note.rstrip('.') for note in notes if note)} |")
    return [*lines, ""]


def content(part: dict) -> str:
    """What a body has: the data of the envelope, or a file."""
    if "$ref" in part:
        part = {}
    kinds = []
    for kind, body in part.get("content", {}).items():
        schema = body.get("schema", {})
        name = schema.get("$ref", "").rsplit("/", 1)[-1]
        if name.startswith(("ApiResponse", "ListResponse")):
            schema = SCHEMAS[name].get("properties", {}).get("data", {})
        if kind != "application/json":
            kinds.append(f"`{kind}`")
        else:
            kinds.append(of(schema))
    return " or ".join(kinds)


def access(operation: dict) -> str:
    names = {name for way in operation.get("security") or [] for name in way}
    if not names:
        return "without signing in"
    return "session or API key" if "api_key" in names else "session"


def operation(method: str, path: str, what: dict) -> list[str]:
    lines = [f"### `{method.upper()} {path}`", ""]
    summary, description = what.get("summary", ""), what.get("description", "")
    lines += [text for text in (summary.strip(), "", description.strip()) if text or summary]
    lines += ["", f"- **Access:** {access(what)}"]
    if parameters := [one for one in what.get("parameters", []) if one["in"] != "path"]:
        lines.append("- **Query:**")
        for one in parameters:
            schema = one.get("schema", {})
            words = [of(schema), limits(schema), one_line(one.get("description"))]
            words.append("required" if one.get("required") else "")
            lines.append(f"  - `{one['name']}`: {'; '.join(word.rstrip('.') for word in words if word)}")
    if body := what.get("requestBody"):
        lines.append(f"- **Body:** {content(body)}")
    answers = []
    for status, answer in what["responses"].items():
        if status.startswith("2"):
            text = content(answer) or "no content"
            answers.append(f"`{status}` {text}")
    refusals = [f"`{status}`" for status in what["responses"] if not status.startswith("2")]
    lines.append(f"- **Answer:** {'; '.join(answers)}")
    if refusals:
        lines.append(f"- **Refusals:** {', '.join(refusals)}")
    return [*lines, ""]


def page() -> str:
    name_answers()
    groups: dict[str, list] = {}
    for path, methods in CONTRACT["paths"].items():
        for method in METHODS:
            if method in methods:
                tag = methods[method]["tags"][0]
                groups.setdefault(tag, []).append((method, path, methods[method]))
    if unknown := set(groups) - set(GROUPS):
        sys.exit(f"scripts/api-md.py: no title for the group {', '.join(sorted(unknown))}")
    number = sum(len(group) for group in groups.values())
    lines = [
        "# API of ResellerMail",
        "",
        "<!-- Written by scripts/api-md.py. Do not change it by hand: run scripts/api-types.sh. -->",
        "",
        f"Version {CONTRACT['info']['version']}, {number} operations. The API describes itself at"
        " `/api/v1/openapi.json`, and this page is made from that. Rules and reasons are in"
        " [docs/05](docs/05-api-specification.md), what the product can do is in"
        " [FEATURES.md](FEATURES.md).",
        "",
        "## How it works",
        "",
        "- **Signing in:** `Authorization: Bearer TOKEN`, with the token of a session or an API key."
        " Each operation says which of them it takes. Permissions and the own tenant are always"
        " checked by the server.",
        '- **Answers** are JSON: `{"data": ...}`, for lists with `"page"`,'
        " whose `next_cursor` leads to the next part. The type named at an"
        " operation is that of `data`.",
        '- **Refusals:** `{"error": {"code": "...", "message": "..."}}`. `401` not signed in, `403`'
        " not allowed, `404` not there or not yours, `409` does not fit the present state, `422`"
        " wrong input, `429` too many requests.",
        "- **Money** is a whole number of the smallest unit (paise). **Times** are in UTC (RFC 3339).",
        "",
        "## Contents",
        "",
    ]
    lines += [
        f"- [{title}](#{anchor(title)}) ({len(groups[tag])})"
        for tag, title in GROUPS.items()
        if tag in groups
    ]
    lines += ["- [Types](#types)", ""]
    for tag, title in GROUPS.items():
        if tag in groups:
            lines += [f"## {title}", ""]
            for method, path, what in groups[tag]:
                lines += operation(method, path, what)
    # A type can name further ones, which come to the end of the list.
    types: dict[str, list[str]] = {}
    for name in used:
        schema = SCHEMAS[name]
        text = [f"### {name}", ""]
        if about := schema.get("description"):
            text += [about.strip(), ""]
        shown = table(schema)
        types[name] = [*text, *(shown or [of(schema), ""])]
    lines += ["## Types", ""]
    for name in sorted(types):
        lines += types[name]
    return re.sub(r"\n{3,}", "\n\n", "\n".join(lines)).rstrip() + "\n"


def main() -> None:
    text, target = page(), ROOT / "API.md"
    if sys.argv[1:] != ["--check"]:
        target.write_text(text)
        return
    wrong = []
    if not target.exists() or target.read_text() != text:
        wrong.append("API.md is not what the contract says: run scripts/api-types.sh")
    for path, methods in CONTRACT["paths"].items():
        wrong += [
            f"{method.upper()} {path} has no summary"
            for method in METHODS
            if method in methods and not methods[method].get("summary")
        ]
    version, features = CONTRACT["info"]["version"], ROOT / "FEATURES.md"
    if not features.exists() or f"Version {version}" not in features.read_text():
        wrong.append(f"FEATURES.md does not say Version {version}: bring it up to date")
    if wrong:
        sys.exit("\n".join(wrong))


main()
