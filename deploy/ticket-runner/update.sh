#!/bin/bash
# Auto-update for ticket-runner, as Buho installs it in /opt/ticket-runner. Runs as root.
#
#   update.sh            check Docker Hub; if a newer x.y.z is published, move to it (the timer runs this)
#   update.sh --install  install and start the systemd timer (every 15 minutes)
#   update.sh --remove   stop and remove the timer
#   update.sh --status   print one JSON line: running version, whether the timer is on, the last result
#
# There is an update when Docker Hub has a higher x.y.z than TICKET_RUNNER_VERSION, or when the image behind
# the pinned tag changed (CI pushes again under the same version until pyproject's version is raised).
# An update snapshots the database, moves TICKET_RUNNER_VERSION in .env (for a higher version), pulls and
# restarts web and worker, and waits for /api/health. If the new version does not come up it goes back to the old one; if the old one
# does not come up either (a migration it cannot read), it restores the snapshot too. Each run writes
# update-state.json, which Buho shows. Buho's own deploy takes the same lock, so the two never overlap.
set -uo pipefail

DIR=/opt/ticket-runner
ENV_FILE="$DIR/.env"
STATE="$DIR/update-state.json"
BACKUPS="$DIR/backups"
IMAGE=techfa22/ticket-runner
UNIT=ticket-runner-update
KEEP_BACKUPS=5

export DEBIAN_FRONTEND=noninteractive
command -v python3 >/dev/null 2>&1 || { apt-get update -q && apt-get install -y -q python3; } >/dev/null 2>&1

compose() {
  docker compose --env-file "$ENV_FILE" -f "$DIR/docker-compose.yml" "$@"
}

current_version() {
  python3 - "$ENV_FILE" <<'PY'
import sys
for line in open(sys.argv[1]):
    key, _, value = line.strip().partition("=")
    if key == "TICKET_RUNNER_VERSION":
        print(value.strip("'\""))
PY
}

set_version() {
  python3 - "$ENV_FILE" "$1" <<'PY'
import pathlib, sys
path, version = pathlib.Path(sys.argv[1]), sys.argv[2]
lines = [l for l in path.read_text().splitlines() if l.split("=", 1)[0] != "TICKET_RUNNER_VERSION"]
path.write_text(f"TICKET_RUNNER_VERSION='{version}'\n" + "\n".join(lines) + "\n")
PY
}

# The highest x.y.z tag on Docker Hub ("latest" and anything else are ignored).
newest_version() {
  curl -fsS --max-time 30 "https://hub.docker.com/v2/repositories/${IMAGE}/tags?page_size=100&ordering=last_updated" |
    python3 -c '
import json, re, sys
tags = [t["name"] for t in json.load(sys.stdin).get("results", [])]
found = sorted(tuple(map(int, t.split("."))) for t in tags if re.fullmatch(r"\d+\.\d+\.\d+", t))
print(".".join(map(str, found[-1])) if found else "")
'
}

# True when $1 is a higher x.y.z than $2.
is_newer() {
  python3 - "$1" "$2" <<'PY'
import sys
def parse(v):
    try:
        return tuple(int(p) for p in v.split("."))
    except ValueError:
        return ()
sys.exit(0 if parse(sys.argv[1]) > parse(sys.argv[2]) else 1)
PY
}

healthy() {
  for _ in $(seq 1 36); do
    curl -fsS --max-time 5 http://127.0.0.1:8000/api/health >/dev/null 2>&1 && return 0
    sleep 5
  done
  return 1
}

# write_state RESULT DETAIL [UPDATED]: RESULT is up-to-date | updated | rolled-back | failed.
write_state() {
  python3 - "$STATE" "$1" "$2" "${3:-}" "$(current_version)" <<'PY'
import datetime, json, pathlib, sys
path, result, detail, updated, version = sys.argv[1:]
now = datetime.datetime.now(datetime.timezone.utc).strftime("%Y-%m-%dT%H:%M:%SZ")
try:
    old = json.loads(pathlib.Path(path).read_text())
except Exception:
    old = {}
state = {"result": result, "detail": detail, "checkedAt": now, "version": version,
         "updatedAt": now if updated else old.get("updatedAt", "")}
pathlib.Path(path).write_text(json.dumps(state) + "\n")
PY
}

install_timer() {
  cat >/etc/systemd/system/$UNIT.service <<EOF
[Unit]
Description=Update ticket-runner to the newest published version
After=docker.service network-online.target
Wants=network-online.target

[Service]
Type=oneshot
ExecStart=/bin/bash $DIR/update.sh
EOF
  cat >/etc/systemd/system/$UNIT.timer <<EOF
[Unit]
Description=Check for a new ticket-runner every 15 minutes

[Timer]
# By the clock, not "15 minutes after the last run": that kind can stop with no next run.
OnCalendar=*:0/15
RandomizedDelaySec=60
Persistent=true

[Install]
WantedBy=timers.target
EOF
  systemctl daemon-reload
  systemctl enable $UNIT.timer
  # restart, not start: a running timer keeps its old schedule otherwise.
  systemctl restart $UNIT.timer
}

remove_timer() {
  systemctl disable --now $UNIT.timer 2>/dev/null || true
  rm -f /etc/systemd/system/$UNIT.service /etc/systemd/system/$UNIT.timer
  systemctl daemon-reload
}

print_status() {
  local on=false
  systemctl is-enabled --quiet $UNIT.timer 2>/dev/null && on=true
  # A timer from an older update.sh can stall: put in the current one.
  if [ "$on" = true ] && ! grep -q '^OnCalendar=' /etc/systemd/system/$UNIT.timer 2>/dev/null; then
    install_timer >/dev/null 2>&1 || true
  fi
  python3 - "$STATE" "$(current_version)" "$on" <<'PY'
import json, pathlib, sys
path, version, on = sys.argv[1:]
try:
    state = json.loads(pathlib.Path(path).read_text())
except Exception:
    state = {}
print(json.dumps({"version": version, "autoUpdate": on == "true", "result": state.get("result", ""),
                  "detail": state.get("detail", ""), "checkedAt": state.get("checkedAt", ""),
                  "updatedAt": state.get("updatedAt", "")}))
PY
}

case "${1:-}" in
  --install) install_timer; exit 0 ;;
  --remove) remove_timer; exit 0 ;;
  --status) print_status; exit 0 ;;
  "") ;;
  *) echo "usage: update.sh [--install|--remove|--status]" >&2; exit 2 ;;
esac

cd "$DIR" || exit 1
exec 9>"$DIR/.update.lock"
# A deploy from Buho holds the lock: skip this round rather than wait.
flock -n 9 || exit 0

image_id() {
  docker image inspect --format '{{.Id}}' "$1" 2>/dev/null || true
}

old=$(current_version)
new=$(newest_version) || new=""
if [ -z "$new" ]; then
  write_state failed "Could not read the published versions from Docker Hub."
  exit 1
fi
# The image the server runs now: kept so a failed update can go back to exactly it.
previous_id=$(image_id "$IMAGE:$old")
if is_newer "$new" "$old"; then
  what="from $old to $new"
else
  # Same version: was the image behind the tag rebuilt? (Only a changed image is downloaded.)
  if ! docker pull -q "$IMAGE:$old" >/dev/null 2>&1; then
    write_state failed "Could not reach Docker Hub to check for a new image."
    exit 1
  fi
  if [ -z "$previous_id" ] || [ "$(image_id "$IMAGE:$old")" = "$previous_id" ]; then
    write_state up-to-date ""
    exit 0
  fi
  new=$old
  what="to a new build of $old"
fi

echo "Updating ticket-runner $what"
mkdir -p "$BACKUPS" && chmod 700 "$BACKUPS"
snapshot="$BACKUPS/before-$new-$(date -u +%Y%m%dT%H%M%SZ).sql.gz"
if ! compose exec -T db pg_dump -U ticket_runner -d ticket_runner --clean --if-exists | gzip >"$snapshot"; then
  rm -f "$snapshot"
  write_state failed "Could not back up the database, so $new was not installed. Still on $old."
  exit 1
fi
# Keep the newest few snapshots.
ls -1t "$BACKUPS"/before-*.sql.gz 2>/dev/null | tail -n +$((KEEP_BACKUPS + 1)) | xargs -r rm -f

set_version "$new"
if compose pull web worker && compose up -d web worker && healthy; then
  docker image prune -f >/dev/null 2>&1 || true
  write_state updated "Updated $what." yes
  exit 0
fi

echo "The update did not start; going back to the image from before" >&2
compose logs --tail 40 web >&2 || true
set_version "$old"
# Put the old image back under its tag (a same-version rebuild moved the tag to the new image).
[ -n "$previous_id" ] && docker tag "$previous_id" "$IMAGE:$old"
compose up -d web worker
if healthy; then
  write_state rolled-back "The update $what did not start, so the server went back to what it ran before."
  exit 1
fi

# The old version cannot run on the database the new one changed: restore the snapshot.
compose stop web worker
gunzip -c "$snapshot" | compose exec -T db psql -q -U ticket_runner -d ticket_runner >/dev/null 2>&1
compose up -d web worker
if healthy; then
  write_state rolled-back "The update $what did not start, so the server went back to what it ran before, with its database from before the update."
else
  write_state failed "The update $what did not start, and going back did not work either. Choose Update ticket runner in Buho."
fi
exit 1
