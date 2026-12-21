#!/bin/bash
# Runs on the ticket-runner server as root, after the app is installed and APP_HOST points at PUBLIC_IP.
# Puts nginx in front with a Let's Encrypt certificate for APP_HOST, binds the app to 127.0.0.1 and switches
# PUBLIC_URL to https://APP_HOST. On any failure it goes back to plain http://PUBLIC_IP:8000.
set -euo pipefail

: "${APP_HOST:?}"
: "${PUBLIC_IP:?}"
CERT_EMAIL="${CERT_EMAIL:-}"

DIR=/opt/ticket-runner
ENV_FILE="$DIR/.env"
SITE=/etc/nginx/sites-available/ticket-runner

export DEBIAN_FRONTEND=noninteractive

echo "https-setup"

apt-get update
apt-get install -y python3

compose() {
  docker compose --env-file "$ENV_FILE" -f "$DIR/docker-compose.yml" "$@"
}

# Sets KEY='value' lines in .env (values are single-quoted, as Buho writes them). An empty value removes the key.
set_env() {
  python3 - "$ENV_FILE" "$@" <<'PY'
import pathlib, sys
path = pathlib.Path(sys.argv[1])
updates = dict(arg.split("=", 1) for arg in sys.argv[2:])
lines = [l for l in path.read_text().splitlines() if l.split("=", 1)[0] not in updates]
lines += [f"{k}='{v}'" for k, v in updates.items() if v]
path.write_text("\n".join(lines) + "\n")
PY
}

restore_http() {
  set_env "PUBLIC_URL=http://${PUBLIC_IP}:8000" "TICKET_RUNNER_BIND=8000" "TRUSTED_PROXIES=" || true
  compose up -d --force-recreate web worker || true
  systemctl stop nginx || true
}

on_error() {
  trap - ERR
  restore_http
  exit 1
}

trap on_error ERR

set_env "PUBLIC_URL=https://${APP_HOST}" "TICKET_RUNNER_BIND=127.0.0.1:8000" "TRUSTED_PROXIES=127.0.0.1,::1"
compose up -d --force-recreate web worker

apt-get install -y nginx certbot python3-certbot-nginx
systemctl stop nginx || true

# Port 80 answers only for the certificate request until 443 has a certificate.
python3 - "$SITE" "$APP_HOST" <<'PY'
import pathlib, sys
path, host = sys.argv[1:]
pathlib.Path(path).write_text(f"""server {{
  listen 80 default_server;
  server_name _;
  return 444;
}}

server {{
  listen 80;
  server_name {host};
  client_max_body_size 50m;
  location / {{
    proxy_pass http://127.0.0.1:8000;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto $scheme;
  }}
}}
""")
PY

ln -sfn "$SITE" /etc/nginx/sites-enabled/ticket-runner
rm -f /etc/nginx/sites-enabled/default
nginx -t
systemctl enable nginx
systemctl restart nginx

if command -v ufw >/dev/null 2>&1 && ufw status | grep -q "Status: active"; then
  ufw allow 80/tcp
  ufw allow 443/tcp
fi

if certbot certificates 2>/dev/null | grep -F -q "Certificate Name: ${APP_HOST}"; then
  certbot --nginx --non-interactive --redirect --reinstall --cert-name "$APP_HOST"
elif [ -n "$CERT_EMAIL" ]; then
  certbot --nginx --non-interactive --agree-tos --email "$CERT_EMAIL" --redirect -d "$APP_HOST"
else
  certbot --nginx --non-interactive --agree-tos --register-unsafely-without-email --redirect -d "$APP_HOST"
fi

python3 - "$SITE" "$APP_HOST" <<'PY'
import pathlib, sys
path, host = sys.argv[1:]
cert = f"/etc/letsencrypt/live/{host}/fullchain.pem"
key = f"/etc/letsencrypt/live/{host}/privkey.pem"
pathlib.Path(path).write_text(f"""server {{
  listen 80 default_server;
  server_name _;
  return 444;
}}

server {{
  listen 80;
  server_name {host};
  return 301 https://$host$request_uri;
}}

server {{
  listen 443 ssl;
  server_name {host};
  ssl_certificate {cert};
  ssl_certificate_key {key};
  ssl_protocols TLSv1.2 TLSv1.3;
  client_max_body_size 50m;
  location / {{
    proxy_pass http://127.0.0.1:8000;
    proxy_http_version 1.1;
    proxy_set_header Host $host;
    proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
    proxy_set_header X-Forwarded-Proto https;
    proxy_read_timeout 300s;
  }}
}}
""")
PY

nginx -t
systemctl reload nginx

# Ask nginx on this computer directly: going out to the public IP and back can be blocked by the
# provider's firewall or not routed at all, which would hang here. Buho checks 443 from outside first.
for _ in $(seq 1 24); do
  if curl -fsS --connect-timeout 5 --max-time 15 --resolve "${APP_HOST}:443:127.0.0.1" \
      "https://${APP_HOST}/api/health" >/dev/null 2>&1; then
    trap - ERR
    echo "https-ready"
    exit 0
  fi
  sleep 5
done

echo "https-not-answering: https://${APP_HOST} did not answer." >&2
false
