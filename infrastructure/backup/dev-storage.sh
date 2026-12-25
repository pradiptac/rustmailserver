#!/usr/bin/env bash
# Development: prepares the storage that dev-up.sh starts. A bucket that keeps older
# versions, and a key that cannot destroy them (storage-policy.json). A bought storage
# needs the same, and a rule that removes versions 4 days after they were replaced,
# which this one does not know. Safe to run again.
set -euo pipefail
cd "$(dirname "$0")/../.."
. scripts/lib.sh
bucket="$(setting BACKUP_S3_BUCKET)" key="$(setting BACKUP_S3_KEY_ID)" endpoint="$(setting BACKUP_S3_ENDPOINT)"
address="$(compose port backup-storage 7070)"
owner="$(setting BACKUP_STORAGE_OWNER_SECRET)"
s3() { # method path [curl arguments]
  curl -sS --noproxy '*' --cacert .certificates/storage/ca.crt --resolve "${endpoint%:*}:${address##*:}:127.0.0.1" \
    --aws-sigv4 "aws:amz:$(setting BACKUP_S3_REGION):s3" --config <(echo "user = \"storage-owner:$owner\"") \
    -o /dev/null -w '%{http_code}' -X "$1" "https://${endpoint%:*}:${address##*:}/$bucket$2" "${@:3}"
}
admin() {
  ADMIN_SECRET_KEY="$owner" compose exec -T -e ADMIN_SECRET_KEY -e ADMIN_ACCESS_KEY=storage-owner \
    -e SSL_CERT_FILE=/tls/ca.crt -e "ADMIN_ENDPOINT_URL=https://$endpoint" backup-storage versitygw admin "$@"
}
for _ in $(seq 50); do [[ "$(s3 GET '' || true)" =~ ^(200|404)$ ]] && break; sleep 0.2; done
admin list-users | grep "^$key " >/dev/null || admin create-user -a "$key" -s "$(setting BACKUP_S3_KEY_SECRET)" -r user
[[ "$(s3 GET '')" == 200 ]] || s3 PUT '' >/dev/null
answers="$(s3 PUT '?versioning=' -d '<VersioningConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Status>Enabled</Status></VersioningConfiguration>') \
$(s3 PUT '?policy=' --data-binary @<(sed "s/BACKUP_KEY/$key/; s/BACKUP_BUCKET/$bucket/" infrastructure/backup/storage-policy.json))"
[[ "$answers" =~ ^20[04]\ 20[04]$ ]] || { echo "The storage refuses its settings: $answers" >&2; exit 1; }
