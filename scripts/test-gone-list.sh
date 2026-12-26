#!/usr/bin/env bash
# The list of customers who must not come back with a restore (infrastructure/backup/scripts/
# gone.sh): it only grows, and there is always a whole one, also when its writer is killed or
# the disk is full. In a container of the database image, with a "psql" that says what the test
# wants. Takes about a minute.
set -euo pipefail
cd "$(dirname "$0")/.."
if [[ "${INSIDE:-}" != yes ]]; then
  exec docker run --rm -i --network none --user postgres --tmpfs /gone:size=256k,uid=999 --tmpfs /tmp:mode=1777,exec \
    -v "$PWD/scripts:/repository/scripts:ro" -v "$PWD/infrastructure:/repository/infrastructure:ro" \
    -e INSIDE=yes --entrypoint /repository/scripts/test-gone-list.sh "${IMAGE:-docker.io/library/postgres:18}"
fi
fail() { echo "FAIL  $*" >&2; exit 1; }
pass() { echo "ok    $*"; }
mkdir /tmp/bin
cp infrastructure/backup/scripts/{gone,reports}.sh /tmp/bin/
# What the platform says is in a file. A second one makes it break off.
printf '#!/bin/sh\ncat > /dev/null\ncat /tmp/answer\n[ ! -e /tmp/breaks ]\n' > /tmp/bin/psql
chmod +x /tmp/bin/psql
export PATH="/tmp/bin:$PATH" REPORTS_OF=files
list=/gone/customers
id() { printf '01890a5d-ac96-774b-bcce-%012x' "$1"; }
at() { printf '2026-12-%02dT10:00:00.000000Z' "$1"; }
says() { # day line...
  { echo "customers 1 $(at "$1")"; (($# == 1)) || printf '%s\n' "${@:2}"; } > /tmp/answer
}
is() { diff <(printf '%s\n' "$@") "$list" || fail "another list than expected"; }

says 1
gone.sh
is "customers 1 $(at 1)" "end 0"
says 2 "erased $(id 1) $(at 1)" "closed $(id 2) $(at 2)"
gone.sh
is "customers 1 $(at 2)" "closed $(id 2) $(at 2)" "erased $(id 1) $(at 1)" "end 2"
pass "a list is made, and gets what is new"

says 3 "closed $(id 2) $(at 3)" "erased $(id 3) $(at 3)"
gone.sh
is "customers 1 $(at 3)" "closed $(id 2) $(at 3)" "erased $(id 1) $(at 1)" "erased $(id 3) $(at 3)" "end 3"
pass "what the platform forgot stays, and of two times the later one counts"

before="$(cat "$list")"
: > /tmp/answer
gone.sh || fail "a restored platform is an error"
says 4 "erased $(id 4) $(at 4)"
touch /tmp/breaks
! gone.sh 2>/dev/null || fail "an answer that breaks off counts"
rm /tmp/breaks
says 4 "erased $(id 4)"
! gone.sh 2>/dev/null || fail "an answer that cannot be read counts"
[[ "$(cat "$list")" == "$before" ]] || fail "the list was changed"
pass "a platform that was restored, breaks off or talks nonsense changes nothing"

says 5 "erased $(id 5) $(at 5)"
for damage in "head -c 150" "head -2" "sed 2s/closed/clsed/" "sed 3d" "true"; do
  $damage "$list" > /tmp/broken || true
  cat /tmp/broken > "$list"
  rm -f "$list".broken-*
  gone.sh 2>/dev/null
  is "customers 1 $(at 5)" "erased $(id 5) $(at 5)" "end 1"
  cmp -s /tmp/broken "$list".broken-* || fail "the broken list is gone: $damage"
  printf '%s\n' "$before" > "$list"
done
rm "$list".broken-*
pass "a list that is not whole is kept aside, and does not count as a short one"

# One entry more each time, and killed at any moment.
whole() { [[ "$(tail -1 "$list")" == "end $(($(wc -l < "$list") - 2))" ]]; }
says 6
# How long it takes here, in microseconds. Another time it takes longer or shorter, so this
# follows: about half of them are to be killed.
long=${EPOCHREALTIME/./}; gone.sh; long=$((${EPOCHREALTIME/./} - long))
killed=0 most=0
for i in $(seq 100 199); do
  says 6 "erased $(id "$i") $(at 6)"
  setsid gone.sh 2>/dev/null &
  sleep "$(printf 0.%06d $((RANDOM * long / 32768 % 1000000)))"
  if kill -9 -- "-$!" 2>/dev/null; then
    killed=$((killed + 1)) long=$((long * 11 / 10))
  else
    long=$((long * 9 / 10))
  fi
  wait "$!" 2>/dev/null || true
  whole || fail "half a list after it was killed"
  now="$(wc -l < "$list")"
  ((now >= most)) || fail "the list became shorter: $most, then $now"
  most="$now"
done
((killed > 20 && most > 10)) || fail "killed $killed times, $most lines: this proves nothing"
pass "killed $killed times: always a whole list, never a shorter one"

before="$(cat "$list")"
{ echo "customers 1 $(at 7)"; for i in $(seq 1000 4999); do echo "erased $(id "$i") $(at 7)"; done; } > /tmp/answer
! gone.sh 2>/dev/null || fail "the disk was not full"
[[ "$(cat "$list")" == "$before" ]] || fail "a full disk changed the list"
says 8 "erased $(id 8) $(at 8)"
gone.sh
grep "$(id 8)" "$list" >/dev/null && whole || fail "nothing new after the disk had room again"
pass "a full disk changes nothing, and it goes on when there is room"
