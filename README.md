# Buho

A desktop app that sets up apps on a server: Fourss, ticket runner, and your own projects. It asks for what each needs, keeps the keys and passwords on this computer, and does the work on the server over SSH. It runs on macOS and Windows; build the installer on each system.

## Run

```bash
cd desktop-shell
npm install
npm run tauri dev
```

## Your own apps

**Add app** on the home screen takes a project's `buho/` folder, whose `buho.json` lists what its setup asks for. Buho checks the file, shows what it found, and gives the app its own page with a form per step. Secrets go in an encrypted file, with the key in the macOS Keychain or the Windows Credential Manager.

The app's **Server** step connects a Linux server you already have, from any provider, by IP address and SSH key. It checks the memory, disk, ports and that no other app runs there, and changes nothing on it.

Then connect your AI agent under **Your agent**. It reads the app through Buho's MCP server and writes a script for each step. You read and approve each script in Buho, which runs it on the server, checks the result and keeps it for next time. The agent never gets a secret.

**HTTPS** is a step of the project. Buho checks that the domain points at the server, runs the step with the HTTPS settings, and opens the `https://` address to see that it works. When anything fails, it puts the previous settings back and runs the install script again, so the app stays reachable at its old address.

Not there yet: updates, backups, and creating a DigitalOcean server for an added app.

## Make your project work with Buho

Do this in your project's repository. An AI agent can do it for you: give it a link to this section.

**1. Publish a Docker image** on Docker Hub, public, with version tags like `1.2.3`. Buho installs the highest one; `latest` alone is not enough. Your app needs a health path that answers `200` without signing in.

**2. Add a `buho/` folder** with these files:

| File | What it is |
| --- | --- |
| `buho.json` | What to ask, what to set, and the steps |
| `docker-compose.yml` | Your app from its published image (`image:`, not `build:`) |
| `install.sh` | Optional. Starts the app and waits for its health path. Without it, the person's agent writes the script |
| `https.sh` | Optional. Puts HTTPS in front of the app |

A small `buho.json` that installs an app and turns on HTTPS:

```json
{
  "buho": 1,
  "id": "my-app",
  "name": "My app",
  "summary": "What it does, in one sentence.",
  "server": { "memoryMb": 1900, "ports": [80, 443, 8000] },
  "files": ["docker-compose.yml", "install.sh", "https.sh"],
  "addresses": {
    "web": { "port": 8000, "host": "{{input.host}}", "health": "/api/health", "secureStep": "https", "open": true }
  },
  "inputs": {
    "host": { "label": "Address", "type": "domain", "placeholder": "app.example.com" }
  },
  "generated": {
    "dbPassword": { "length": 32, "keep": "forever", "why": "The database was created with it." }
  },
  "env": {
    "APP_VERSION": "{{version.app}}",
    "POSTGRES_PASSWORD": "{{generated.dbPassword}}",
    "PUBLIC_URL": "{{url.web}}",
    "APP_BIND": { "value": "8000", "secure": "127.0.0.1:8000" }
  },
  "versions": { "app": { "image": "my-name/my-app" } },
  "steps": [
    {
      "id": "install", "title": "Install", "kind": "run", "script": "install.sh",
      "instructions": "Install Docker when missing, start docker-compose.yml, and wait until http://127.0.0.1:8000/api/health answers 200.",
      "checks": [{ "type": "http", "address": "web" }]
    },
    {
      "id": "domain", "title": "Your address", "kind": "form", "optional": true, "after": ["install"],
      "help": "Add an A record for this name that points at your server.",
      "copy": [{ "label": "Value", "value": "{{server.ip}}" }],
      "inputs": ["host"], "required": ["host"],
      "checks": [{ "type": "dns", "address": "web" }, { "type": "port", "port": 80 }, { "type": "port", "port": 443 }]
    },
    {
      "id": "https", "title": "Turn on HTTPS", "kind": "run", "optional": true, "after": ["domain"], "script": "https.sh",
      "instructions": "Put nginx with a Let's Encrypt certificate for $BUHO_HOST_WEB in front of 127.0.0.1:8000, and start the app again with the new .env.",
      "checks": [{ "type": "http", "address": "web" }]
    }
  ]
}
```

**3. Follow these rules:**

- **Settings come from `.env`.** Buho writes it from `env`. Pass it to your app with `env_file: .env`, and publish the port as `"${APP_BIND:-8000}:8000"`.
- **Never put a secret in the folder.** Ask for it (`"type": "secret"`) or let Buho make it (`generated`). Use `"keep": "forever"` when losing it loses data.
- **Scripts are safe to run twice.** They start with `set -euo pipefail`, ask nothing and never print `.env`. Buho runs the install script again to apply changed settings and to go back when HTTPS fails, so it must apply a changed `.env`.
- **For HTTPS, use `{"value": …, "secure": …}`** for settings that differ. The `secure` value is used once HTTPS is on. The script leaves `.env` alone, and undoes its own changes to nginx when it fails.

**4. Check the folder.** Choose it with **Add app** in Buho, which lists every mistake. Or, in this repository:

```bash
cd src-tauri
BUHO_FOLDER=/path/to/project/buho cargo test --lib check_a_folder -- --ignored
```

Every field is explained in [docs/deploy-apps](docs/deploy-apps/README.md), and in [the schema](docs/deploy-apps/buho-app.schema.json) for editors and agents. [Ticket runner](docs/deploy-apps/examples/ticket-runner/buho/buho.json) is a longer example.

## Ticket runner

The home screen lists **Ticket runner** next to Fourss. Its card opens the ticket runner setup screen, where every key and password it needs is entered. Buho keeps them in `ticket-runner.json` in the app-data folder (mode `0600`) and never sends a saved secret back to the page.

| Panel | What you enter | Needed? |
| --- | --- | --- |
| Where should it run? | A new DigitalOcean computer, or your own: IP address, SSH user, private key file | Yes |
| DigitalOcean key | The same Full Access key Fourss uses (shared, saved once) | Only for DigitalOcean |
| Sign in with GitHub | OAuth app client ID and secret, admin GitHub logins | Optional |
| GitHub App | App ID, slug, private key (`.pem`, pasted or chosen), webhook secret | Optional; needed to link projects to repositories |
| Email (Resend) | Resend API key, sending address on a domain verified in Resend, sender name; can send a test email | Optional; without it ticket runner sends no email |
| Use your own domain | A domain you own; Buho uses `tickets.<domain>` | Optional, recommended |

Buho generates the rest: the Postgres password, `SECRET_KEY`, and a break-glass `admin` login. The admin password is shown after deploy, so you can sign in before GitHub sign-in is set up.

**Create ticket runner** makes its own DigitalOcean droplet (`ticket-runner`, `s-1vcpu-2gb`), separate from the Fourss server, with its own SSH key in `<app data>/ticket-runner/`. It uploads `deploy/ticket-runner/docker-compose.yml`, `deploy.sh` and a generated `.env` to `/opt/ticket-runner` and starts Postgres, the web app and the worker, pinned to the newest `techfa22/ticket-runner` tag. The app answers on `http://<ip>:8000` until you add a domain. **Turn on HTTPS** then runs `deploy/ticket-runner/https.sh`, which sets up nginx and a Let's Encrypt certificate and switches `PUBLIC_URL` to `https://tickets.<domain>`. The setup screen shows the GitHub callback and webhook URLs for the current address; update them on GitHub after switching to HTTPS.

**A computer I already have** skips DigitalOcean: Buho signs in with your key (as root, or a user with passwordless `sudo`), refuses a first install if something already listens on port 80, 443 or 8000, installs Docker if missing, and deploys the same way. **Forget this computer** only removes it from Buho; ticket runner keeps running there, and the database password stays saved so adding the same computer again finds its data.

**Server logs** shows what the web app, the worker and the database write, read over SSH from Docker: the newest 200 lines first, and 200 older ones each time you choose **Load 200 older lines**. The secrets Buho saved are replaced with `[hidden]`. Docker keeps logs per container, so an update starts new ones.

After changing a GitHub or email setting, choose **Update ticket runner** so the server gets the new `.env`. **Remove this computer** deletes the droplet with its database; the GitHub settings stay saved.

**Update automatically** (in the Install step, once installed) uploads `deploy/ticket-runner/update.sh` and turns on a systemd timer (`ticket-runner-update.timer`) that runs it every 15 minutes, whether Buho is open or not. It updates when Docker Hub has a higher `x.y.z` tag than the pinned `TICKET_RUNNER_VERSION`, or when the image behind the pinned tag was rebuilt (CI pushes the same version again until `backend/pyproject.toml`'s version is raised). Each update backs up the database to `/opt/ticket-runner/backups/` (the newest five are kept), restarts web and worker, and waits for `/api/health`; if the new image does not start it goes back to the previous image, and restores the backup if the old one does not start either. The result goes to `update-state.json`, which the setup screen shows with the running version. Buho's own deploy waits for a running update (they share `/opt/ticket-runner/.update.lock`).
