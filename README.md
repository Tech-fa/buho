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

Not there yet: HTTPS, updates, backups, and creating a DigitalOcean server for an added app. The file format and the plan are in [docs/deploy-apps](docs/deploy-apps/README.md), with [a sample to try](docs/deploy-apps/examples/ticket-runner/buho/buho.json).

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
