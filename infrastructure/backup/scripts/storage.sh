# Access to the storage. Sourced by everything that uses it directly.
umask 077
# Only if the authority of its certificate is not a public one.
[[ ! -s /etc/storage-ca.crt ]] || export PGBACKREST_REPO1_STORAGE_CA_FILE=/etc/storage-ca.crt
# The name of a damaged file of the log, if get-log.sh has found one. For a file with what
# PostgreSQL has written.
damaged_in() { sed -nE 's/^The file ([0-9A-F]{24}) of the log is damaged in the backup storage\.$/\1/p' "$1" | tail -1; }
