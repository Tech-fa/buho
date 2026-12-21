#!/bin/bash
# Runs on the ticket-runner server as root. Buho has already placed docker-compose.yml and .env in
# /opt/ticket-runner. Installs Docker if needed, starts the app and waits until it answers.
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive

if ! command -v docker >/dev/null 2>&1; then
  apt-get update
  apt-get install -y docker.io docker-compose-v2
fi

systemctl enable --now docker

cd /opt/ticket-runner
# The auto-updater (update.sh) takes the same lock: wait for a running update to finish first.
exec 9>/opt/ticket-runner/.update.lock
flock -w 900 9 || { echo "An automatic update is still running. Try again in a few minutes." >&2; exit 1; }
compose=(docker compose --env-file .env -f docker-compose.yml)
"${compose[@]}" pull
"${compose[@]}" up -d --remove-orphans

# The web container migrates the database on start. Wait for it, so Buho only says "ready" when it is.
for _ in $(seq 1 60); do
  if curl -fsS http://127.0.0.1:8000/api/health >/dev/null 2>&1; then
    echo "ticket-runner is running."
    exit 0
  fi
  sleep 5
done

echo "ticket-runner did not answer on port 8000 within 5 minutes." >&2
"${compose[@]}" ps >&2 || true
"${compose[@]}" logs --tail 40 web >&2 || true
exit 1
