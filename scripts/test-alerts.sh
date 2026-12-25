#!/usr/bin/env bash
# Checks the alarms without starting anything: every rule has a test for the alarm and
# one for silence, all tests pass, and Prometheus and the Alertmanager accept their
# settings. Needs the image `monitoring`.
set -euo pipefail
cd "$(dirname "$0")/.."

image=resellermail/monitoring:3.17.0-2
docker image inspect "$image" >/dev/null 2>&1 || scripts/build-images.sh monitoring
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
chmod 755 "$work"
monitoring=infrastructure/monitoring
run() { # command...
  docker run --rm --network none -v "$PWD/$monitoring:/etc/monitoring:ro" -v "$work:/work:ro" \
    -v "$PWD/$monitoring/alertmanager:/etc/alarm-messages:ro" \
    -v "$work/full/prometheus:/etc/generated:ro" \
    -v "$work/full/alertmanager/secrets:/etc/alertmanager/secrets:ro" "$image" "$@"
}

echo "==> Settings"
# Nobody's: only the form of the files counts. The second one is a new installation.
env ALERT_EMAIL_TO=a@example.com,b@example.com ALERT_EMAIL_HOST=smtp.example.com:587 \
  ALERT_EMAIL_USERNAME=u ALERT_EMAIL_PASSWORD=p ALERT_TELEGRAM_TOKEN=1:t ALERT_TELEGRAM_CHAT=-100 \
  ALERT_WATCHDOG_URL=https://watchdog.example.com/x MONITOR_HOSTS="mail1=10.0.0.5:9100" \
  RENDER_ENV="$work/env" bash -c '
    printf "ALERTS_SECRET=s\nSTALWART_METRICS_PASSWORD=m\nSTALWART_NODE02_URL=http://x:8080\nSTALWART_NODE02_METRICS_PASSWORD=m\n" > "$RENDER_ENV"
    scripts/render-monitoring.py "$1"' _ "$work/full"
touch "$work/none"
RENDER_ENV="$work/none" scripts/render-monitoring.py "$work/empty" 2>"$work/warning"
grep -q "Nobody is told" "$work/warning" || { echo "No warning that nobody is told" >&2; exit 1; }
# The folder itself is closed for others; here the program only sees what is inside.
chmod 755 "$work/full" "$work/empty"
run promtool check config /etc/monitoring/prometheus.yml
for settings in full empty; do
  run amtool check-config "/work/$settings/alertmanager/alertmanager.yml"
done
routed() { # receivers labels...
  local to; to="$(run amtool config routes test --config.file=/work/full/alertmanager/alertmanager.yml "${@:2}")"
  [[ "$to" == "$1" ]] || { echo "An alarm with ${*:2} goes to $to and not to $1" >&2; exit 1; }
}
routed history,urgent alertname=A severity=urgent
routed history,important alertname=A severity=important
routed urgent alertname=A
routed watchdog alertname=Watchdog severity=none

echo "==> Rules"
python3 - "$monitoring" <<'PY'
import pathlib, re, sys

folder, wrong, causes, hidden = pathlib.Path(sys.argv[1]), [], [], []
words = set(re.findall(r'"(\w+)"', re.search(r"for cause in \((.*?)\)", pathlib.Path("scripts/render-monitoring.py").read_text()).group(1)))
for rules in sorted((folder / "rules").glob("*.yml")):
    tests = folder / "tests" / rules.name
    tested = tests.read_text() if tests.exists() else ""
    for name, rule in re.findall(r"- alert: (\w+)\n(.*?)(?=\n +- alert: |\n  - name: |\Z)", rules.read_text(), re.S):
        def need(yes, what):
            yes or wrong.append(f"{rules.name}: {name} {what}")
        severity = re.search(r"severity: (\w+)", rule)
        need(severity and severity[1] in ("urgent", "important") or name == "Watchdog", "has no severity urgent or important")
        need("summary: " in rule and "action: " in rule, "needs summary and action")
        minutes = int((re.search(r"keep_firing_for: (\d+)m", rule) or [0, 0])[1])
        for kind, label in re.findall(r"(causes|hidden_by): ([\w ]+?) *[,}\n]", rule):
            need(set(label.split()) <= words, f"has an unknown word in '{label}'")
            (causes if kind == "causes" else hidden).append((name, set(label.split()), minutes))
        need(re.search(rf"alertname: {name}\n +exp_alerts:\n", tested), "has no test that it comes")
        need(re.search(rf"alertname: {name}, exp_alerts: \[\]", tested) or name == "Watchdog", "has no test that it stays away")
for name, word, minutes in causes:
    for follower, by, longer in hidden:
        if word & by and minutes < longer + 2:
            wrong.append(f"{name} has to outlast {follower}: keep_firing_for of at least {longer + 2}m")
sys.exit("\n".join(wrong) or 0)
PY
for tests in "$monitoring"/tests/*.yml; do
  run promtool test rules "/etc/monitoring/tests/$(basename "$tests")"
done
echo "All alarms pass."
