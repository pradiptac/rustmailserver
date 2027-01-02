#!/bin/sh
# Writes the key that signs our add-on into a file, as the webmail wants it, and starts the webmail.
# Without a key, or if the file cannot be written, the webmail starts without the add-on.
set -eu
if [ -n "${ADDON_KEY:-}" ]; then
  (umask 077; printf '%s\n' '-----BEGIN PRIVATE KEY-----' "$ADDON_KEY" '-----END PRIVATE KEY-----' \
    > "$PLUGIN_SIGNING_KEY_FILE") || unset PLUGIN_DEV_DIR PLUGIN_SIGNING_KEY_FILE
else
  unset PLUGIN_DEV_DIR PLUGIN_SIGNING_KEY_FILE
fi
unset ADDON_KEY
exec "$@"
