#!/usr/bin/env python3
"""Writes the settings of the monitoring from .env into .monitoring.

Prometheus and the Alertmanager read files only, and secrets stand in files of their
own. The folder can be opened by its owner only; the files inside can be read by all,
because the programs run as nobody.

Settings, all optional:
  ALERT_EMAIL_TO        who gets all alarms, several with commas
  ALERT_EMAIL_HOST      mail server for them as HOST:PORT. It must not be one of ours:
                        an alarm about our mail has to arrive
  ALERT_EMAIL_FROM, ALERT_EMAIL_USERNAME, ALERT_EMAIL_PASSWORD
  ALERT_EMAIL_TLS       `none` for a mail catcher in development
  ALERT_TELEGRAM_TOKEN, ALERT_TELEGRAM_CHAT
                        bot and chat for urgent alarms
  ALERT_TELEGRAM_API    another address of the Telegram API, for tests
  ALERT_WATCHDOG_URL    is called every minute. The service behind it tells you when
                        the calls stop, because then nothing here can
  ALERT_GROUP_WAIT, ALERT_GROUP_INTERVAL, ALERT_REPEAT
                        30s, 5m and 4h
  MONITOR_HOSTS         node exporters of further machines as NAME=HOST:PORT, with spaces

RENDER_ENV names another file than .env. Prints a warning if nobody is told.
"""

import json
import os
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent


def settings():
    """From .env, as Compose does it: the shell wins."""
    found = {}
    path = pathlib.Path(os.environ.get("RENDER_ENV", ROOT / ".env"))
    for line in path.read_text().splitlines() if path.exists() else []:
        name, equals, value = line.partition("=")
        if equals and re.fullmatch(r"[A-Z][A-Z0-9_]*", name):
            found[name] = value
    for name, value in os.environ.items():
        if name in found or name.startswith(("ALERT_", "MONITOR_")):
            found[name] = value
    return {name: value.strip() for name, value in found.items() if value.strip()}


def write(path, text):
    """In one step, so that no program reads half a file."""
    path.parent.mkdir(parents=True, exist_ok=True)
    # What is the same stays, so that nothing starts again because of it.
    if path.exists() and path.read_text() == text:
        return
    new = path.with_name(path.name + ".new")
    new.write_text(text)
    new.chmod(0o644)
    new.replace(path)


def alertmanager(known, folder):
    """Its settings, and what is missing to reach a person."""
    inside = "/etc/alertmanager/secrets"
    secrets, missing = {}, []

    def secret(name, value):
        secrets[name] = value
        return f"{inside}/{name}"

    email = []
    if known.get("ALERT_EMAIL_TO") and known.get("ALERT_EMAIL_HOST"):
        to = known["ALERT_EMAIL_TO"]
        entry = {
            "to": to,
            "from": known.get("ALERT_EMAIL_FROM", to.split(",")[0].strip()),
            "smarthost": known["ALERT_EMAIL_HOST"],
            "require_tls": known.get("ALERT_EMAIL_TLS") != "none",
            "send_resolved": True,
            "headers": {"Subject": '{{ template "alarm.subject" . }}'},
            "text": '{{ template "alarm.text" . }}',
            "html": "",
        }
        if known.get("ALERT_EMAIL_USERNAME"):
            entry["auth_username"] = known["ALERT_EMAIL_USERNAME"]
            entry["auth_password_file"] = secret("email", known.get("ALERT_EMAIL_PASSWORD", ""))
        email.append(entry)
    else:
        missing.append("ALERT_EMAIL_TO and ALERT_EMAIL_HOST")

    telegram = []
    if known.get("ALERT_TELEGRAM_TOKEN") and known.get("ALERT_TELEGRAM_CHAT"):
        chat = known["ALERT_TELEGRAM_CHAT"]
        if not re.fullmatch(r"-?[0-9]+", chat):
            sys.exit("ALERT_TELEGRAM_CHAT is the number of a chat, such as -1001234567890")
        telegram.append(
            {
                "bot_token_file": secret("telegram", known["ALERT_TELEGRAM_TOKEN"]),
                "chat_id": int(chat),
                "api_url": known.get("ALERT_TELEGRAM_API", "https://api.telegram.org"),
                "parse_mode": "",
                "message": '{{ template "alarm.subject" . }}\n\n{{ template "alarm.text" . }}',
                "send_resolved": True,
            }
        )
    else:
        missing.append("ALERT_TELEGRAM_TOKEN and ALERT_TELEGRAM_CHAT")

    watchdog = []
    if known.get("ALERT_WATCHDOG_URL"):
        # Whoever knows the address can pretend that all is well.
        watchdog.append({"url_file": secret("watchdog", known["ALERT_WATCHDOG_URL"]), "send_resolved": False})
    else:
        missing.append("ALERT_WATCHDOG_URL")

    history = []
    if known.get("ALERTS_SECRET"):
        history.append(
            {
                "url": "http://monitoring-worker:8000/hooks/alerts",
                "send_resolved": True,
                "http_config": {
                    "authorization": {"credentials_file": secret("history", known["ALERTS_SECRET"])}
                },
            }
        )

    config = {
        "templates": ["/etc/alarm-messages/*.tmpl"],
        "receivers": [
            {"name": "urgent", "email_configs": email, "telegram_configs": telegram},
            {"name": "important", "email_configs": email},
            {"name": "history", "webhook_configs": history},
            {"name": "watchdog", "webhook_configs": watchdog},
        ],
        "route": {
            "receiver": "urgent",
            "group_by": ["alertname"],
            "group_wait": known.get("ALERT_GROUP_WAIT", "30s"),
            "group_interval": known.get("ALERT_GROUP_INTERVAL", "5m"),
            "repeat_interval": known.get("ALERT_REPEAT", "4h"),
            "routes": [
                {
                    "receiver": "watchdog",
                    "matchers": ['alertname="Watchdog"'],
                    "group_wait": "0s",
                    "group_interval": "1m",
                    # Shorter: with a full minute, every second call falls out.
                    "repeat_interval": "50s",
                },
                {
                    # The platform ends an alarm that it does not hear of for three hours, and all
                    # that are open after a restore. One that is still true is back soon.
                    "receiver": "history",
                    "matchers": ['severity=~"urgent|important"'],
                    "group_wait": "5s",
                    "group_interval": "15s",
                    "repeat_interval": "5m",
                    "continue": True,
                },
                {"receiver": "important", "matchers": ['severity="important"']},
                # Also an alarm without a severity: better once too often. Not left to the
                # receiver above, which only gets what no other route took.
                {"receiver": "urgent"},
            ],
        },
        # What is wrong only because something else is down. An alarm names in `causes`
        # what it is about, and others name in `hidden_by` what they follow from. `node`
        # has to be the same, or absent in both.
        "inhibit_rules": [
            {
                "source_matchers": [f'causes="{cause}"'],
                "target_matchers": [f'hidden_by=~"(.* )?{cause}( .*)?"'],
                "equal": ["node"],
            }
            for cause in ("database", "redis", "mail_database", "mail_server", "monitoring_worker", "recovery")
        ],
    }
    # JSON is YAML.
    write(folder / "alertmanager.yml", json.dumps(config, indent=2) + "\n")
    kept = folder / "secrets"
    kept.mkdir(parents=True, exist_ok=True)
    for name, value in secrets.items():
        write(kept / name, value)
    for old in kept.iterdir():
        if old.name not in secrets:
            old.unlink()
    return missing, bool(email or telegram)


def prometheus(known, folder):
    nodes = [("node01", "STALWART", known.get("STALWART_URL", "http://stalwart:8080"), "mail-postgres-exporter")]
    if known.get("STALWART_NODE02_URL"):
        nodes.append(("node02", "STALWART_NODE02", known["STALWART_NODE02_URL"], "mail-postgres2-exporter"))
    jobs, databases = [], [{"targets": ["postgres-exporter:9187"], "labels": {"database": "platform"}}]
    for name, prefix, url, exporter in nodes:
        databases.append({"targets": [f"{exporter}:9187"], "labels": {"database": name, "node": name}})
        password = known.get(f"{prefix}_METRICS_PASSWORD")
        if not password:
            continue
        write(folder / "secrets" / name, password)
        scheme, _, address = url.rstrip("/").partition("://")
        jobs.append(
            {
                "job_name": f"mail-server-{name}",
                "metrics_path": "/metrics/prometheus",
                "scheme": scheme,
                "basic_auth": {
                    "username": "metrics",
                    "password_file": f"/etc/generated/secrets/{name}",
                },
                "static_configs": [{"targets": [address], "labels": {"node": name}}],
                # One job for all rules and charts.
                "relabel_configs": [{"target_label": "job", "replacement": "mail_servers"}],
            }
        )
    hosts = [{"targets": ["node-exporter:9100"], "labels": {"host": "platform"}}]
    for entry in known.get("MONITOR_HOSTS", "").split():
        name, equals, address = entry.partition("=")
        if not equals or not re.fullmatch(r"[a-z][a-z0-9-]{0,29}", name):
            sys.exit("MONITOR_HOSTS: NAME=HOST:PORT, and names of lower case letters, digits and -")
        hosts.append({"targets": [address], "labels": {"host": name}})
    write(folder / "mail-servers.yml", json.dumps({"scrape_configs": jobs}, indent=2) + "\n")
    write(folder / "databases.yml", json.dumps(databases, indent=2) + "\n")
    write(folder / "hosts.yml", json.dumps(hosts, indent=2) + "\n")


def main():
    # Whoever started this may want new files for himself only.
    os.umask(0o022)
    known = settings()
    folder = pathlib.Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / ".monitoring"
    folder.mkdir(mode=0o700, exist_ok=True)
    folder.chmod(0o700)
    for inside in folder.rglob("*/"):
        inside.chmod(0o755)
    prometheus(known, folder / "prometheus")
    for name, setting in (
        ("platform", "METRICS_DB_PASSWORD"),
        ("node01", "MAIL_METRICS_DB_PASSWORD"),
        ("node02", "MAIL2_METRICS_DB_PASSWORD"),
    ):
        write(folder / "databases" / name / "user", "metrics")
        write(folder / "databases" / name / "password", known.get(setting, ""))
    write(folder / "grafana" / "password", known.get("GRAFANA_PASSWORD", ""))
    missing, told = alertmanager(known, folder / "alertmanager")
    if not told:
        print("Nobody is told about alarms.", file=sys.stderr)
    for names in missing:
        print(f"  Not set in .env: {names}", file=sys.stderr)


main()
