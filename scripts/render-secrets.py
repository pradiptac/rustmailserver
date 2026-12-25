#!/usr/bin/env python3
"""Writes each secret of a production system from .env into a file of its own in .secrets.

.env stays the only place where secrets are changed: the encrypted copy of the settings,
scripts/restore.sh and all others work with it. Containers never see it. prod.yml gives each
of them the files that it needs, so neither `docker inspect` nor `docker compose config` nor
`ps` shows a secret.

Only root opens the folder. The files in it can be read by all, because each container has
another user. Run it after every change of .env; `scripts/deploy.sh apply` does so and starts
again whatever uses a changed file. Prints the names of the files that changed.
"""

import os
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
POSTGRES = 999
SERVERS = ("PLATFORM", "NODE01", "NODE02")


def settings(path):
    found = {}
    for line in path.read_text().splitlines():
        name, equals, value = line.partition("=")
        if equals and re.fullmatch(r"[A-Z][A-Z0-9_]*", name):
            found[name] = value
    return found


def secrets(known):
    """Name of the file: content, and the owner if nobody else may read it."""

    def get(name):
        return known.get(name, "")

    def database(role, password):
        # In a network of Docker on this machine that nobody else is in.
        return f"postgres://{role}:{get(password)}@postgres/resellermail_platform"

    plain = {
        "postgres_password": "POSTGRES_PASSWORD",
        "platform_owner_password": "PLATFORM_OWNER_PASSWORD",
        "platform_app_password": "PLATFORM_APP_PASSWORD",
        "mail_postgres_password": "MAIL_POSTGRES_PASSWORD",
        "mail_db_password": "STALWART_DB_PASSWORD",
        "auth_signing_key": "AUTH_SIGNING_KEY",
        "auth_encryption_keys": "AUTH_ENCRYPTION_KEYS",
        "emails_encryption_keys": "EMAILS_ENCRYPTION_KEYS",
        "razorpay_webhook_secret": "RAZORPAY_WEBHOOK_SECRET",
        "razorpay_previous_webhook_secret": "RAZORPAY_PREVIOUS_WEBHOOK_SECRET",
        "razorpay_key_id": "RAZORPAY_KEY_ID",
        "razorpay_key_secret": "RAZORPAY_KEY_SECRET",
        "mail_names_cloudflare_token": "MAIL_NAMES_CLOUDFLARE_TOKEN",
        "alerts_secret": "ALERTS_SECRET",
        "smtp_password": "SMTP_PASSWORD",
        "webmail_session_secret": "WEBMAIL_SESSION_SECRET",
        # Of the zone with the portals, for the proxy.
        "web_dns_token": "WEB_DNS_TOKEN",
        # Of the zone with the mail servers, for the mail server.
        "mail_dns_token": "MAIL_DNS_TOKEN",
    }
    for node, prefix in (("node01", "STALWART"), ("node02", "STALWART_NODE02")):
        for key in ("API_KEY", "QUEUE_KEY", "MONITOR_KEY", "REPORTS_KEY", "EVENT_SECRET"):
            plain[f"{node}_{key.lower()}"] = f"{prefix}_{key}"
    files = {name: (get(setting), None) for name, setting in plain.items()}
    files["database_url"] = (database("platform_app", "PLATFORM_APP_PASSWORD"), None)
    files["migration_url"] = (database("platform_owner", "PLATFORM_OWNER_PASSWORD"), None)
    files["redis_url"] = (f"redis://:{get('REDIS_PASSWORD')}@redis/0", None)
    files["redis.conf"] = (f"requirepass {get('REDIS_PASSWORD')}\nappendonly yes\n", None)
    key = f"{get('BACKUP_S3_KEY_ID')}:{get('BACKUP_S3_KEY_SECRET')}"
    files["storage_files.curl"] = (f'user = "{key}"\n', None)
    for server in SERVERS:
        files[f"storage_{server.lower()}.conf"] = (
            f"[global]\nrepo1-s3-key={get('BACKUP_S3_KEY_ID')}\n"
            f"repo1-s3-key-secret={get('BACKUP_S3_KEY_SECRET')}\n"
            f"repo1-cipher-pass={get('BACKUP_CIPHER_' + server)}\n",
            None,
        )
    for server in (*SERVERS, "FILES"):
        name = server.lower()
        # psql refuses it if anybody else can read it.
        files[f"reporter_{name}.pgpass"] = (
            f"platform-postgres:5432:resellermail_platform:backup_of_{name}:"
            f"{get('BACKUP_REPORT_PASSWORD_' + server) or 'none'}\n",
            POSTGRES,
        )
    return files


def write(folder, name, content, owner):
    """In one step. Nothing happens if it is the same: programs that use it go on."""
    path = folder / name
    mode = 0o444 if owner is None else 0o400
    if path.exists() and path.read_text() == content and path.stat().st_mode & 0o777 == mode:
        return False
    new = folder / f".{name}.new"
    new.unlink(missing_ok=True)
    try:
        with open(os.open(new, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "w") as file:
            file.write(content)
        if owner is not None:
            os.chown(new, owner, owner)
        new.chmod(mode)
        new.replace(path)
    except OSError as error:
        new.unlink(missing_ok=True)
        sys.exit(f"{path} cannot be written, so it stays as it was: {error.strerror}. Is the disk full? df -h")
    return True


def main():
    source = ROOT / ".env"
    if not source.exists():
        sys.exit("There is no .env here.")
    folder = ROOT / ".secrets"
    folder.mkdir(mode=0o700, exist_ok=True)
    folder.chmod(0o700)
    files = secrets(settings(source))
    # Keys that open every mailbox, for the move worker only.
    moves = ROOT / ".env.move"
    files["move.env"] = (moves.read_text() if moves.exists() else "", None)
    for name, (content, owner) in files.items():
        if write(folder, name, content, owner):
            print(name)
    for old in folder.iterdir():
        if old.name not in files:
            old.unlink()


main()
