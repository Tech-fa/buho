# Buho

A small desktop window that serves a built web app on this computer and writes the settings that app asks for.

The window is the setup screen. The web app is a folder of static files. That folder includes `shell.manifest.json`, which names the settings. Buho saves them on this computer and serves them at the path the app already fetches (`/config.json` for the dashboard). The same project runs on macOS and Windows. Build the installer on each system.

## Run

```bash
cd desktop-shell
npm install
npm run tauri dev
```

The first time the app opens, it asks you to choose a web app bundle: the folder that contains `index.html`. For the dashboard, build it, then choose `4es_dashboard/dist`:

```bash
cd 4es_dashboard
npm run build
```

You can also point at a folder without the menu:

```bash
npm run tauri -- dev -- --ui ../4es_dashboard/dist
```

Or set `APP_SHELL_UI` to that folder.

Enter the app's public URL and choose **Open**. The Shell menu has **Setup**, **Open app**, and **Agent CLI**. Agent CLI opens a terminal on this computer. That terminal has `APP_MCP_URL` and `APP_TOOLS_URL`. Your agent's CLI connects to `APP_MCP_URL`. The tools `list_pages`, `navigate`, `describe_page`, `set_fields`, and `submit_form` run in the open window. The same list is posted at `APP_TOOLS_URL` and, for the dashboard, at `/app-tools.json`. A local bundle still works from the section below. The local pages are only served on `127.0.0.1`.

## What the web app ships

Put `shell.manifest.json` next to `index.html` (in Vite, that is the `public/` folder):

```json
{
  "id": "my-app",
  "name": "My App",
  "configFile": "config.json",
  "spa": true,
  "fields": [
    {
      "key": "apiUrl",
      "label": "API URL",
      "type": "url",
      "required": true,
      "placeholder": "http://127.0.0.1:3002"
    }
  ]
}
```

| Field | Meaning |
| --- | --- |
| `id` | Stable name for the saved settings. Same id shares settings across folders. |
| `name` | Title shown in the setup window. |
| `configFile` | File the running app fetches. Must stay inside the build folder. |
| `spa` | Unknown paths without a file extension serve `index.html`. |
| `fields` | Settings to ask for. `type` is `string`, `url`, `number`, `boolean`, or `text`. |

A folder with no manifest still runs. Settings are inferred from an existing `config.json`, and you can add keys by hand. Those settings are not declared by the app, so a manifest is the contract to ship.

Saved settings go in the OS app-data folder and override `config.json` inside the build. Replacing the build folder does not wipe them.

## Ticket runner

The home screen lists **Ticket runner** next to Fourss. Its card opens the ticket runner setup screen, where every key and password it needs is entered. Buho keeps them in `ticket-runner.json` in the app-data folder (mode `0600`) and never sends a saved secret back to the page.

| Panel | What you enter | Needed? |
| --- | --- | --- |
| Where should it run? | A new DigitalOcean computer, or your own: IP address, SSH user, private key file | Yes |
| DigitalOcean key | The same Full Access key Fourss uses (shared, saved once) | Only for DigitalOcean |
| Sign in with GitHub | OAuth app client ID and secret, admin GitHub logins | Optional |
| GitHub App | App ID, slug, private key (`.pem`, pasted or chosen), webhook secret | Optional; needed to link projects to repositories |
| Use your own domain | A domain you own; Buho uses `tickets.<domain>` | Optional, recommended |

Buho generates the rest: the Postgres password, `SECRET_KEY`, and a break-glass `admin` login. The admin password is shown after deploy, so you can sign in before GitHub sign-in is set up.

**Create ticket runner** makes its own DigitalOcean droplet (`ticket-runner`, `s-1vcpu-2gb`), separate from the Fourss server, with its own SSH key in `<app data>/ticket-runner/`. It uploads `deploy/ticket-runner/docker-compose.yml`, `deploy.sh` and a generated `.env` to `/opt/ticket-runner` and starts Postgres, the web app and the worker, pinned to the newest `techfa22/ticket-runner` tag. The app answers on `http://<ip>:8000` until you add a domain. **The row is in place** then runs `deploy/ticket-runner/https.sh`, which sets up nginx and a Let's Encrypt certificate and switches `PUBLIC_URL` to `https://tickets.<domain>`. The setup screen shows the GitHub callback and webhook URLs for the current address; update them on GitHub after switching to HTTPS.

**A computer I already have** skips DigitalOcean: Buho signs in with your key (as root, or a user with passwordless `sudo`), refuses a first install if something already listens on port 80, 443 or 8000, installs Docker if missing, and deploys the same way. **Forget this computer** only removes it from Buho; ticket runner keeps running there, and the database password stays saved so adding the same computer again finds its data.

After changing a GitHub setting, choose **Update ticket runner** so the server gets the new `.env`. **Remove this computer** deletes the droplet with its database; the GitHub settings stay saved.
