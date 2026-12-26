#!/usr/bin/env bash
# What a restore takes from the backup storage: a damaged file of the log is never taken for
# its end (infrastructure/backup/scripts/get-log.sh), and which backups lead to a moment
# (storage-state.pl), and that a backup which failed does not hold up the next one that is
# needed (backup.sh). In a container of the database image, with a "pgbackrest" whose
# storage is a folder. Takes some seconds. The real one: scripts/test-recovery.sh faults.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${INSIDE:-}" != yes ]]; then
  exec docker run --rm -i --network none --user postgres --tmpfs /tmp:mode=1777,exec --tmpfs /var/lib/pgbackrest:mode=1777 \
    -v "$PWD/scripts:/repository/scripts:ro" -v "$PWD/infrastructure:/repository/infrastructure:ro" \
    -e INSIDE=yes --entrypoint /repository/scripts/test-log-files.sh "${IMAGE:-docker.io/library/postgres:18}"
fi
fail() { echo "FAIL  $*" >&2; exit 1; }
pass() { echo "ok    $*"; }
mkdir /tmp/bin /tmp/data /tmp/storage /tmp/away
cp infrastructure/backup/scripts/* /tmp/bin/
cat > /tmp/bin/pgbackrest <<'FAKE'
#!/bin/bash
# /tmp/storage has the archive of the server, /tmp/away the names of commands that find no storage.
what=() json='' all=''
for word in "$@"; do
  case "$word" in --output=json) json=yes ;; --recurse) all=yes ;; --*) ;; *) what+=("$word") ;; esac
done
echo "${what[*]}" >> /tmp/asked
[[ ! -e "/tmp/away/${what[0]}" ]] || { echo "unable to find a valid repository" >&2; exit 103; }
cd /tmp/storage
case "${what[0]}" in
  info) cat /tmp/info ;;
  backup) echo done >> /tmp/made ;;
  repo-get) cat "${what[1]}" || exit 55 ;;
  repo-ls)
    if [[ -z "$json$all" ]]; then ls "${what[1]}" 2>/dev/null; exit 0; fi
    find . -type f -printf '"%P":{"type":"file","size":%s,"time":%Ts},' | sed 's/^/{/; s/,$/}/' ;;
  archive-get)
    for file in archive/platform/*/"${what[1]}" archive/platform/*/*/"${what[1]}"-*; do
      [[ -e "$file" ]] || continue
      # What the real one says of a file that cannot be decrypted or unpacked.
      [[ "$(head -c 7 "$file")" != nonsens ]] || {
        printf 'ERROR: [042]: unable to get %s:\n repo1: x [%s] what is wrong\n' "${what[1]}" "$(cut -d' ' -f2 "$file")" >&2; exit 42; }
      cp "$file" "${what[2]}"
      [[ ! -e /tmp/slow ]] || sleep 5
      exit 0
    done
    exit 1 ;;
esac
FAKE
chmod +x /tmp/bin/pgbackrest
export PATH="/tmp/bin:$PATH" PGBACKREST_STANZA=platform PGBACKREST_PG1_PATH=/tmp/data
archive=/tmp/storage/archive/platform
name() { printf '%08X00000000%08X' "$1" "$2"; } # timeline number
put() { # archive-id timeline number
  local folder; folder="$archive/$1/$(printf '%08X00000000' "$2")"
  mkdir -p "$folder"
  echo "$1 $2 $3" > /tmp/content
  cp /tmp/content "$folder/$(name "$2" "$3")-$(sha1sum < /tmp/content | cut -d' ' -f1).zst"
}
path_of() { echo "$archive/$1/$(printf '%08X00000000' "$2")/$(name "$2" "$3")"-*; }

# As PostgreSQL runs it, and what it makes of the result: 0 goes on, 1 is the end of the
# log, over 125 stops.
gets() { # result name
  local result=0
  # What was there before must not count.
  echo old > /tmp/data/new
  sh -c "get-log.sh $2 /tmp/data/new" 2> /tmp/said || result=$?
  [[ "$result" == "$1" ]] || { cat /tmp/said >&2; fail "$2 gives $result, not $1"; }
}
damaged="is damaged in the backup storage"
asked() { grep -c "^$1" /tmp/asked || true; }
for n in 1 2 3 4 5; do put 18-1 1 "$n"; done

gets 0 "$(name 1 1)"; [[ "$(cat /tmp/data/new)" == "18-1 1 1" ]] || fail "another content"
before="$(asked repo-ls)"
gets 0 "$(name 1 2)"
[[ "$(asked repo-ls)" == "$before" ]] || fail "the list is read again for each file"
put 18-1 1 6; gets 0 "$(name 1 6)"
gets 1 "$(name 1 9)"
gets 1 00000002.history; echo "1 0/3000000 x" > "$archive/18-1/00000002.history"; gets 0 00000002.history
pass "whole files, with one list for many, and the real end of the log"

file="$(path_of 18-1 1 3)"; cp "$file" /tmp/kept; echo "18-1 1 X" > "$file"
gets 255 "$(name 1 3)"
grep -q "The file $(name 1 3) of the log $damaged" /tmp/said || fail "it does not say which file"
[[ ! -e /tmp/data/new ]] || fail "the damaged file is still there"
cp /tmp/kept "$file"; gets 0 "$(name 1 3)"
pass "a file with another content than its name says stops the database, until it is put back"

for kind in CryptoError FormatError; do
  echo "nonsens $kind" > "$file"; gets 255 "$(name 1 3)"
  grep -q "The file $(name 1 3) of the log $damaged" /tmp/said || fail "$kind is not told"
done
echo "nonsens HostConnectError" > "$file"; gets 255 "$(name 1 3)"
! grep -q "$damaged" /tmp/said || fail "a broken connection is called a damaged file"
cp /tmp/kept "$file"
put 18-1 7 1
for command in archive-get repo-ls; do
  : > "/tmp/away/$command"
  gets 255 "$(name 7 1)" # Not 1: nobody knows whether it is there.
  ! grep -q "$damaged" /tmp/said || fail "a storage that is away is called a damaged file"
  mv "/tmp/away/$command" /tmp/came-back
done
pass "a file that cannot be opened is damaged, a storage that does not answer is not"

put 19-2 1 200; gets 0 "$(name 1 200)"
pass "after an upgrade of PostgreSQL there are two archives"

: > /tmp/slow
for signal in TERM KILL; do
  get-log.sh "$(name 1 1)" /tmp/data/new & sleep 0.5
  kill "-$signal" $!; result=0; wait $! || result=$?
  ((result > 125)) || fail "killed with $signal it gives $result"
done
mv /tmp/slow /tmp/fast
mkdir /tmp/closed; chmod 500 /tmp/closed
TMPDIR=/tmp/closed gets 0 "$(name 1 1)"
pass "killed it never says that the log ends, and it needs no place for its list"

# Three histories. The first was left at file 5, for a restore to a moment, and that one at
# file 7. The third began at file 5 of the first, so the second does not lead to it.
rm -r "$archive"; mkdir -p "$archive"
history() { # timeline time line...
  printf '%s\n' "${@:3}" > "$archive/18-1/$(printf '%08X' "$1").history"; touch -d "@$2" "$archive/18-1/$(printf '%08X' "$1").history"
}
at() { put 18-1 "$1" "$2"; touch -d "@$3" "$(path_of 18-1 "$1" "$2")"; }
for n in 1 2 3 4 5 6; do at 1 "$n" $((1000 + n * 10)); done
at 2 5 1105; at 2 6 1110; at 2 7 1120
history 2 1100 '1	0/5800000	before 2026'
at 3 5 1205; at 3 6 1210; at 3 7 1220; at 3 8 1230
history 3 1200 '1	0/5000000	before 2026'
backup() { # label stop timeline number
  printf '{"label":"%s","type":"full","error":false,"info":{"size":9},"database":{"id":%s},"timestamp":{"start":1,"stop":%s},' "$1" "${5:-1}" "$2"
  printf '"lsn":{"start":"0/1","stop":"0/%X000100"},"archive":{"start":"%s","stop":"%s"}}' "$4" "$(name "$3" "$4")" "$(name "$3" "$4")"
}
backups() {
  local all; all="$(printf '%s,' "$@")"
  echo "[{\"name\":\"platform\",\"db\":[{\"id\":1,\"version\":\"18\"},{\"id\":2,\"version\":\"19\"}],\"status\":{\"code\":0},\"backup\":[${all%,}]}]" > /tmp/info
}
backups "$(backup A 1015 1 1)" "$(backup B 1041 1 4)" "$(backup C 1062 1 6)" "$(backup D 1115 2 6)"
says() { # wanted arguments...
  local found; found="$(storage-state.pl "${@:2}" 2>&1 | paste -sd'|')" || true
  # shellcheck disable=SC2053
  [[ "$found" == $1 ]] || fail "storage-state.pl ${*:2}: $found, not $1"
}
says "B 1041 latest 9 3 5" usable
says "B 1041 latest 9 3 5" usable newest
says "A 1015 latest 9 3 8" usable newest A
says "*is no good backup X.|no_backup" usable newest X
says "*does not lead from the backup D to that moment*|left" usable newest D
says "*does not lead from the backup C to that moment*|left" usable newest C
says "B 1041|A 1015" backups
pass "a backup whose history was left by an earlier restore is not used"
says "C 1062 current 9 1 1" usable 1063
says "D 1115 current 9 2 2" usable 1116
says "B 1041 2 9 2 4" usable 1116 B
says "D 1115|B 1041|A 1015" backups 1116
says "*backup D is from after that moment.|too_old" usable 1063 D
says "The oldest backup is from *|too_old" usable 900
says "The log up to that moment is not in the storage yet. It ends at *1970 UTC. Wait a minute, then start the same command again.|--newest is not the same: it would also bring back the mistake *only if the database itself is lost.|too_new" usable 1300
says "That moment is in the future. Times are in UTC, and now it is *|too_new" usable $(($(date +%s) + 3600))
pass "each moment is on the history that was in use then"
says "archive/platform/18-1/0000000300000000/$(name 3 6)-*|$(name 3 5)|$(name 1 4)|$(name 1 3)|$(name 1 2)|$(name 1 1)" before "$(name 3 6)"
pass "the files before a damaged one are those of its own history"
put 19-2 1 1; touch -d @1300 "$(path_of 19-2 1 1)"
backups "$(backup B 1041 1 4)" "$(backup N 1310 1 1 2)"
put 19-2 1 2; touch -d @1320 "$(path_of 19-2 1 2)"
says "N 1310 latest 9 1 2" usable
says "N 1310 current 9 1 2" usable 1315
pass "after an upgrade of PostgreSQL, the histories from before do not count"
put 19-2 1 4; touch -d @1330 "$(path_of 19-2 1 4)"
says "A piece of the log is missing*|gap" usable
says "N 1310 current 9 1 2" usable 1315
says "" backups
says "1041 * gap" summary
pass "across a gap nothing is restored"

rm -r "$archive"; mkdir -p "$archive"
for n in $(seq 1 5); do at 1 "$n" $((1000 + n)); done
for n in $(seq 5 100); do at 2 "$n" $((1100 + n)); done
history 2 1100 '1	0/5800000	before 2026'
history 3 1300 '1	0/5800000	before 2026' '2	0/64000000	before 2026'
backups "$(backup A 1002 1 1)"
says "A 1002 latest 9 3 100" usable
rm -r "$archive"; mkdir -p "$archive"
for n in $(seq 1 60); do at 1 "$n" $((1000 + n)); done
history 2 2000 '1	0/5800000	before 2026'
says "A 1002 latest 9 2 5" usable
# For the loop below.
rm "$archive"/18-1/*.history "$(path_of 18-1 1 30)"
pass "just after a restore, the files up to where it left the older histories are counted"

# A restore that is cut off while the log is repeated, and started again. The original data is
# what must stay; the copy that is not finished is what may go.
(
  export PGBACKREST_PG1_PATH=/tmp/volume/18/docker
  volume=/tmp/volume/18
  mkdir /tmp/other; export PATH="/tmp/other:$PATH"
  printf '#!/bin/bash\nexec "${@:2}"\n' > /tmp/other/gosu
  cat > /tmp/other/pgbackrest <<'FAKE'
#!/bin/bash
mkdir -p "$PGBACKREST_PG1_PATH/global"
touch "$PGBACKREST_PG1_PATH/global/pg_control" "$PGBACKREST_PG1_PATH/recovery.signal"
echo copy > "$PGBACKREST_PG1_PATH/what"; echo restored
FAKE
  chmod +x /tmp/other/*
  mkdir -p "$volume/docker/global"; touch "$volume/docker/global/pg_control"; echo original > "$volume/docker/what"
  kept() { cat "$volume"/docker.before-*/what | paste -sd' '; }
  for try in 1 2; do
    restore-database.sh restore id A latest 2>/dev/null
    [[ "$(kept)" == original ]] || fail "after restore $try, these are kept: $(kept)"
    /usr/bin/sleep 1.1
  done
  # It was opened, and works. Then something damages it: that is data of people, and stays.
  rm "$volume/docker/recovery.signal" "$volume/docker/global/pg_control"; echo opened > "$volume/docker/what"
  restore-database.sh restore id A latest 2>/dev/null
  [[ "$(kept)" == "original opened" ]] || fail "after an opened one, these are kept: $(kept)"
) || exit 1
pass "a restore that is started again keeps the original data, and throws away only its own copy"

# The loop with the jobs, with short nights and a database that always answers.
cat > /tmp/bin/psql <<'FAKE'
#!/bin/bash
[[ "$*" != *resellermail_platform* ]] || exit 2
echo f
FAKE
printf '#!/bin/bash\nexec /usr/bin/sleep 0.2\n' > /tmp/bin/sleep
chmod +x /tmp/bin/psql /tmp/bin/sleep
export BACKUP_AT=00:00 KEEP_DAYS=35 FULL_EVERY_DAYS=7 TEST_EVERY_DAYS=7
state=/var/lib/pgbackrest
date +%s > "$state/test_restore"
: > /tmp/made
made() { wc -l < /tmp/made; }
within() { # what command...
  local what="$1"; shift
  for _ in $(seq 50); do ! "$@" || return 0; /usr/bin/sleep 0.2; done
  ls -l "$state" >&2; cat /tmp/jobs.log >&2; fail "not in 10 s: $what"
}
: > /tmp/away/backup
backup.sh jobs > /tmp/jobs.log 2>&1 &
within "a backup that fails" test -e "$state/failed-full"
/usr/bin/sleep 1
[[ "$(grep -c '^backup' /tmp/asked)" == 1 ]] || fail "it is tried again at once"
mv /tmp/away/backup /tmp/came-back
backup.sh full > /tmp/said 2>&1 || { cat /tmp/said >&2; fail "a backup by hand"; }
[[ "$(made)" == 1 ]] || fail "the loop did not wait"
! backup.sh log_check > /tmp/said 2>&1 || fail "the gap is not found"
more() { (($(made) > 1)); }
within "a new full backup after the gap" more
kill %1
pass "a failed backup is tried again later, but after one that worked, a gap gets its new backup at once"
