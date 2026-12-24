# Access to the storage. Sourced by everything that uses it directly.
umask 077
# Only if the authority of its certificate is not a public one.
[[ ! -s /etc/storage-ca.crt ]] || export PGBACKREST_REPO1_STORAGE_CA_FILE=/etc/storage-ca.crt
