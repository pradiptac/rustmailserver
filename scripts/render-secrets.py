#!/usr/bin/env python3
"""Writes each secret of a production system from .env into a file of its own in .secrets.

.env stays the only place where secrets are changed: the encrypted copy of the settings,
scripts/restore.sh and all others work with it. Containers never see it. prod.yml gives each
of them the files that it needs, so neither `docker inspect` nor `docker compose config` nor
`ps` shows a secret.

Only root opens the folder. The files in it can be read by all, because each container has
another user. Run it after every change of .env; `scripts/deploy.sh apply` does so and starts
again whatever uses a changed file. Prints the names of the files that changed.

    render-secrets.py --check [FILE]    only says which settings of .env, or of FILE, no
                                        program could use. Without it nothing is written if
                                        there are any
"""

import base64
import binascii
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
        "imports_encryption_keys": "IMPORTS_ENCRYPTION_KEYS",
        "mailboxes_encryption_keys": "MAILBOXES_ENCRYPTION_KEYS",
        "microsoft_client_secret": "MICROSOFT_CLIENT_SECRET",
        "razorpay_webhook_secret": "RAZORPAY_WEBHOOK_SECRET",
        "razorpay_previous_webhook_secret": "RAZORPAY_PREVIOUS_WEBHOOK_SECRET",
        "razorpay_key_id": "RAZORPAY_KEY_ID",
        "razorpay_key_secret": "RAZORPAY_KEY_SECRET",
        "mail_names_cloudflare_token": "MAIL_NAMES_CLOUDFLARE_TOKEN",
        "alerts_secret": "ALERTS_SECRET",
        "smtp_password": "SMTP_PASSWORD",
        "webmail_session_secret": "WEBMAIL_SESSION_SECRET",
        "webmail_addon_key": "WEBMAIL_ADDON_KEY",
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


NEW = "Make a new one with: openssl rand -hex 24"
# They stand in the address of a database, or in a line whose parts are separated by a colon.
IN_ADDRESSES = ("PLATFORM_APP_PASSWORD", "PLATFORM_OWNER_PASSWORD", "REDIS_PASSWORD")
IN_LINES = tuple(f"BACKUP_REPORT_PASSWORD_{server}" for server in (*SERVERS, "FILES"))
# Of others, so nobody here chooses their characters. They stand between quotes.
QUOTED = ("BACKUP_S3_KEY_ID", "BACKUP_S3_KEY_SECRET", "WEB_DNS_TOKEN", "MAIL_DNS_TOKEN", "MAIL_NAMES_CLOUDFLARE_TOKEN")
KEYS = ("AUTH_ENCRYPTION_KEYS", "EMAILS_ENCRYPTION_KEYS", "IMPORTS_ENCRYPTION_KEYS", "MAILBOXES_ENCRYPTION_KEYS")


def decoded(text):
    try:
        found = base64.b64decode(text, validate=True)
    except (binascii.Error, ValueError):
        return b""
    return found if base64.b64encode(found).decode() == text else b""


def wrong(known):
    """What the programs would refuse, and then start again and again. Names a setting and
    never shows a value."""
    found = []

    def say(name, what, repair):
        found.append(f"{name} {what}. {repair}")

    for name, value in known.items():
        if value != value.strip() and re.search("PASSWORD|SECRET|TOKEN|KEY|CIPHER", name):
            say(name, "has a space or another invisible character at its beginning or end", "Remove it")
    for name in IN_ADDRESSES + IN_LINES:
        value = known.get(name, "").strip()
        if value and not re.fullmatch(r"[A-Za-z0-9._~+=-]+", value):
            say(name, "has characters that cannot be used there. Only letters and digits always work", NEW)
        elif value and len(value) < 16 and name in IN_ADDRESSES:
            say(name, "is shorter than 16 characters", NEW)
    for name, least in (("ALERTS_SECRET", 16), ("STALWART_EVENT_SECRET", 32)):
        if 0 < len(known.get(name, "").strip()) < least:
            say(name, f"is shorter than {least} characters", NEW)
    for name in QUOTED:
        if re.search(r'["\\\s]', known.get(name, "").strip()):
            say(name, "has a quotation mark, a backslash or a space in it", "Copy it once more from where it was made")
    if ":" in known.get("BACKUP_S3_KEY_ID", ""):
        say("BACKUP_S3_KEY_ID", "has a colon in it", "Give only the ID here, and the secret part in BACKUP_S3_KEY_SECRET")

    seen = []
    for name in KEYS:
        value = known.get(name, "")
        for number, entry in enumerate(value.split(",") if value else [], 1):
            key_id, _, key = entry.strip().partition(":")
            if not 1 <= len(key_id.encode()) <= 32 or len(decoded(key)) != 32:
                say(name, f"has a wrong entry, number {number}. Entries look like ID:KEY and are separated by commas",
                    "Make a KEY with: openssl rand -base64 32")
                continue
            for other, other_id, other_key in seen:
                both = name if other == name else f"{other} and {name}"
                if key_id == other_id:
                    say(both, f"{'has' if other == name else 'have'} the ID {key_id} twice", "Every key needs an ID of its own, also in the other setting")
                elif key == other_key and other != name:
                    say(both, f"have the same key twice, as {other_id} and {key_id}", "Make another one with: openssl rand -base64 32")
            seen.append((name, key_id, key))
    if known.get("ACTIVE_SYNC", "").strip() not in ("", "on", "off"):
        say("ACTIVE_SYNC", "is neither on nor off", "docs/10-docker-deployment.md, \"Phones with ActiveSync\", says what has to be clear before it is on")
    selling = '"Another portal that sells" in docs/10-docker-deployment.md says what it changes'
    if known.get("BILLING_ELSEWHERE", "").strip() not in ("", "on", "off"):
        say("BILLING_ELSEWHERE", "is neither on nor off", selling)
    shop = known.get("SELLING_PORTAL_URL", "").strip()
    if shop and (len(shop) > 300 or not re.fullmatch(r'https://[^\s"<>\\@]+', shop)):
        say("SELLING_PORTAL_URL", "is no address that begins with https://", selling)
    if known.get("MICROSOFT_CLIENT_SECRET", "").strip() and not known.get("MICROSOFT_CLIENT_ID", "").strip():
        say("MICROSOFT_CLIENT_SECRET", "is there without MICROSOFT_CLIENT_ID", "Set both, or none")
    for name in ("AUTH_SIGNING_KEY", "WEBMAIL_ADDON_KEY"):
        signing = known.get(name, "").strip()
        # The mark of Ed25519 in every such key.
        if signing and b"\x06\x03\x2b\x65\x70" not in decoded(signing):
            say(name, "is no key for signatures", "Make a new one with: openssl genpkey -algorithm ed25519 -outform DER | openssl base64 -A")
    previous = [key.strip() for key in known.get("AUTH_PREVIOUS_PUBLIC_KEYS", "").split(",")]
    if any(key and len(decoded(key)) != 32 for key in previous):
        say("AUTH_PREVIOUS_PUBLIC_KEYS", "is no list of public keys with commas between them",
            'docs/10-docker-deployment.md, "Replacing secrets", says how to make it')

    for name, form, example in (
        ("ALERT_TELEGRAM_TOKEN", r"[0-9]+:[A-Za-z0-9_-]+", "a number, a colon and letters, as the BotFather shows it"),
        ("ALERT_TELEGRAM_CHAT", r"-?[0-9]+", "the number of a chat, such as -1001234567890"),
        ("ALERT_WATCHDOG_URL", r"https?://[^\s/]+\S*", "an address that begins with https://"),
    ):
        value = known.get(name, "").strip()
        if value and not re.fullmatch(form, value):
            say(name, "has a wrong form", f"It should be {example}")
    return found


def check(known, source):
    if found := wrong(known):
        sys.exit("\n".join((
            f"These settings in {source} cannot work:", *(f"  {one}" for one in found),
            'If one of them worked before, first read "Replacing secrets" in docs/10-docker-deployment.md:',
            "a database, for example, has to get its new password as well.",
            "Nothing was changed.")))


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
    only_check = sys.argv[1:2] == ["--check"]
    source = pathlib.Path(sys.argv[2]) if only_check and len(sys.argv) > 2 else ROOT / ".env"
    if not source.exists():
        sys.exit("There is no .env here.")
    known = settings(source)
    check(known, ".env" if source == ROOT / ".env" else source)
    if only_check:
        return
    folder = ROOT / ".secrets"
    folder.mkdir(mode=0o700, exist_ok=True)
    folder.chmod(0o700)
    files = secrets(known)
    # Keys that open every mailbox, for the move worker only.
    moves = ROOT / ".env.move"
    files["move.env"] = (moves.read_text() if moves.exists() else "", None)
    # Keys that add mail to every mailbox, for the import worker only.
    imports = ROOT / ".env.import"
    files["import.env"] = (imports.read_text() if imports.exists() else "", None)
    # Keys for automatic replies, for the provisioning worker only.
    absences = ROOT / ".env.absence"
    files["absence.env"] = (absences.read_text() if absences.exists() else "", None)
    for name, (content, owner) in files.items():
        if write(folder, name, content, owner):
            print(name)
    for old in folder.iterdir():
        if old.name not in files:
            old.unlink()


main()
