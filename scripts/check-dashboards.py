#!/usr/bin/env python3
"""Asks the running Prometheus every question of the dashboards. Finds wrong queries and
names of metrics that do not exist.

    python3 scripts/check-dashboards.py [http://127.0.0.1:9090]

A counter exists only after its first event, a mail server without a stored capacity has
no share of it, and some lines are empty when all is well. Those are listed, and are no
mistake."""

import json, pathlib, re, subprocess, sys, urllib.parse, urllib.request

ROOT = pathlib.Path(__file__).resolve().parent.parent
# Empty on a healthy or new platform.
MAY_BE_EMPTY = re.compile(r"stalwart_|> 0$|_wallets_differing|_work_failing|_storage_used_ratio|_http_request_")
OPEN = urllib.request.build_opener(urllib.request.ProxyHandler({}))


def address():
    if len(sys.argv) > 1:
        return sys.argv[1].rstrip("/")
    compose = ["docker", "compose", "--env-file", ".env", "-f", "infrastructure/compose/dev.yml"]
    found = subprocess.run([*compose, "port", "prometheus", "9090"], cwd=ROOT, check=True, capture_output=True, text=True)
    return f"http://{found.stdout.strip()}"


def main():
    prometheus, wrong, asked = address(), [], 0
    for path in sorted((ROOT / "infrastructure/monitoring/grafana/dashboards").glob("*.json")):
        board = json.loads(path.read_text())
        for panel in board["panels"]:
            for target in panel["targets"]:
                asked += 1
                where = f"{board['title']}, {panel['title']}"
                query = target["expr"].replace("$__rate_interval", "1m")
                try:
                    with OPEN.open(f"{prometheus}/api/v1/query?{urllib.parse.urlencode({'query': query})}") as reply:
                        lines = json.load(reply)["data"]["result"]
                except urllib.error.HTTPError as error:
                    wrong.append(f"{where}: {json.load(error)['error']}")
                    continue
                if lines:
                    # A label in the legend that no line has would show as an empty name.
                    for label in re.findall(r"\{\{(\w+)\}\}", target["legendFormat"]):
                        if not any(label in line["metric"] for line in lines):
                            wrong.append(f"{where}: no line has the label {label}")
                elif MAY_BE_EMPTY.search(query):
                    print(f"empty {where}")
                else:
                    wrong.append(f"{where}: no data")
    if wrong:
        sys.exit("\n".join(wrong))
    print(f"ok    all {asked} queries of the dashboards")


main()
