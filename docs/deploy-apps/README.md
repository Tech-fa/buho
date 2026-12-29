# Deploying any app with Buho

Status: stages 1 to 3 of "Order of work" are built, except creating a DigitalOcean server: for now you connect one you
already have. Of stage 4, HTTPS is built and the actions are not. The skill (stage 5) is not built. Fourss and ticket runner keep their own screens and code.

A project describes its setup in a file. Buho shows the steps, keeps the secrets and runs the work on the server.
An AI agent, connected through MCP, writes the scripts. Buho saves them and runs them again without the agent.

| Who | Does |
| --- | --- |
| The project | Ships `buho/buho.json`: what to ask, what each step must achieve, how to tell it worked |
| Buho | Server, form, secrets, approval, running scripts, checking results, saving scripts |
| The agent | Reads the steps and writes one script per step. It never gets a secret or an SSH connection |
| You | Fill in the form, approve scripts |

Files here: [the schema](buho-app.schema.json) and [a complete sample](examples/ticket-runner/buho/buho.json).

## From "Add app" to running

1. **Add app**: choose the project's `buho/` folder. Buho checks the file and shows what it found.
2. **Server**: always the first step, and Buho's own. A new DigitalOcean computer, or your own by IP address and
   SSH key. One server per app: Buho says so when another app is already there. The server's identity is saved at the
   first connection, and a different one is refused later.
3. **Connect an agent**: Buho shows the command that adds its MCP server to Claude Code, Cursor or another agent.
4. The agent writes the script of a step and asks Buho to run it.
5. **You approve** in Buho's window. Buho runs it, does the step's checks, and marks it done.
6. Next time, Buho runs the saved script. The agent is needed again only when a script fails, or when the project
   changes the step.

## The app file

A folder named `buho/` with `buho.json` and the files it lists. Unknown fields are errors.

| Field | Meaning |
| --- | --- |
| `buho` | Version of this format: `1` |
| `id`, `name`, `summary` | The card on the home screen. The app lives in `/opt/buho/<id>/` on the server |
| `server` | Memory, disk and the ports that must be free |
| `files` | Files copied to the server, such as `docker-compose.yml` |
| `addresses` | What people or other programs open: port, health path, and host once there is a domain |
| `inputs` | What you type. `secret` and `secretFile` are never shown again |
| `generated` | Passwords Buho makes. `keep: "forever"` is never replaced, for example a database password |
| `env` | The app's `.env`, built from the values below |
| `versions` | Docker images; Buho finds the highest published `x.y.z` |
| `steps` | Setup, in order |
| `actions` | Things to do later: apply settings, update, back up, restore |

### Variables of your own

Under **Variables** you add environment variables that the project's file does not set, plain or secret. Buho writes them
to `.env` after the project's own. Names the file sets, `BUHO_*`, and names that change how a script itself runs (`PATH`,
`LD_*`) are refused. When a newer file asks for one of yours in a form, your value
becomes the answer; when it sets the value itself, the file wins and Buho says so. A compose file has to pass them
on with `env_file: .env`.

### Placeholders

`{{input.x}}`, `{{generated.x}}`, `{{url.x}}`, `{{server.ip}}` and `{{version.x}}`. They work in `env`, in an address's
`host` and in a form step's `copy` values. A `copy` value may not use a secret.

**Not in scripts.** Pasting a value into a script would let a quote character in a password run as a command. Scripts
read environment variables instead: `"$POSTGRES_PASSWORD"`.

### Steps

- **`form`**: help text, links, values to copy, and inputs. `apply` names the action that puts changed settings on the
  server. `redoWhen` marks the step "needs attention" when a value changes: a GitHub callback address after HTTPS is
  turned on, for example.
- **`run`**: `instructions` say what must be true at the end, not which commands to use. A project that already has a
  script lists it in `files` and names it in `script`; the agent starts from it.

A `run` step needs at least one check, done by Buho and not by the agent:

| Check | Passes when |
| --- | --- |
| `http` | the address's health path answers 200 |
| `dns` | the address's host points at the server |
| `port` | the port can be reached from this computer |
| `confirm` | you answer the question with yes |

### HTTPS

An address has a `secureStep`. Before that step Buho looks up the host and stops when it does not point at the server.
It then writes the `.env` as it will be with HTTPS: `{{url.web}}` becomes `https://<host>`, and entries with a `secure`
value use it. The step needs an `http` check of the address, which Buho does at the `https://` address.

When the script or a check fails, or the person stops it, Buho puts the previous `.env` back and runs the approved script
of the last run step before it again (the install), so the app stays reachable on its old address. That goes on when Buho
is closed meanwhile. So the install script must apply a changed `.env`, and the HTTPS script must undo its own changes
outside the app's folder, such as nginx. The step's `apply` action is not used yet.

HTTPS is on only once the checks passed. When the domain changes later, the step is open again and the app stays at its old
address until the step worked for the new one. With several addresses, all name the same `secureStep`.

## MCP

Address: `http://127.0.0.1:47323/mcp`, on this computer only. The token goes in the `Authorization` header and is kept
between restarts, so an agent stays connected; you can replace it in Buho. Requests with a browser `Origin`, or for another
`Host`, are refused. When the port is taken Buho says so and does not pick another.

It is separate from today's MCP server on port 47322, which controls the open page. Neither token works on the other.

| Tool | Input | Returns |
| --- | --- | --- |
| `list_apps` | | id, name, state |
| `get_app` | `app` | steps and actions with state, instructions, addresses, files, environment variable **names** marked set, missing or empty |
| `get_file` | `app`, `path` | the text of one of the app's files |
| `get_script` | `app`, `step` | the saved script and its version |
| `save_script` | `app`, `step`, `script`, `summary` | version. Hidden characters are refused; bash checks the syntax on the server before running any of it |
| `run_step` | `app`, `step` | `run`, state `waiting_for_approval` |
| `get_run` | `run`, `after` | state, exit code, new output with secrets hidden |
| `stop_run` | `run` | state |
| `check_step` | `app`, `step` | each check: passed, or what is wrong |

There is no tool to read a secret, approve a run, change an input, or open a shell. `run_step` returns at once, and the
agent follows with `get_run`, so an install may take as long as `timeoutMinutes` (default 30).

## Scripts

Saved in `<app data>/apps/<id>/scripts/<step>/<version>.sh` with who wrote it, when, and its summary. Old versions stay.

Each script runs as root in `/opt/buho/<id>/` with the app's variables, plus `BUHO_APP`, `BUHO_SERVER_IP`,
`BUHO_HOST_<ADDRESS>`, and `BUHO_OUTPUT` or `BUHO_INPUT` for a backup. Rules for the agent, also returned by `get_app`:

- `set -euo pipefail`, no questions, and safe to run twice, also after stopping half way;
- never print a variable or the `.env`, and never use `set -x`;
- touch only this app's folder, containers and volumes, and what the step names;
- never delete data in a step that is not marked `destructive`.

### Running

Buho uploads the files, the `.env` (mode `0600`) and the script, then starts it detached from the SSH connection with a
lock per app. A closed laptop or a restarted Buho does not stop it: Buho reads its log and result when it is back.
When you change a form after an install, Buho says that the server does not have it yet; running the install step again
sends it.

### Approval

| What | Approval |
| --- | --- |
| A new or changed script, or a changed app file | Shows the script, what changed, and which secrets it names. When it changes while you read, your click does not count |
| The same script again | None: you press the button yourself. When the agent asks, one click |
| `destructive` | Always, by typing the app's name, after a backup |

An approval belongs to one exact script. Any change needs a new one.

## Secrets

**Stored:** encrypted in `<app data>/apps/<id>/secrets`, with the key in the macOS Keychain or the Windows Credential
Manager. (Not each secret in the key store: Windows limits an entry to 2,560 bytes, and a large `.pem` is longer.)
DigitalOcean and SSH keys of new apps go there too.

**Hidden from output:** Buho replaces each secret's exact value, its base64 and URL forms, and each line of a multi-line
one, before the output is saved, shown or sent to the agent. A secret needs at least 8 characters: hiding a shorter one
would also hide ordinary words.

### What this does not protect

- **A script can send a secret away,** or print it in a form Buho does not recognise. Scripts run as root and use the
  secrets, so reading the script before approving is the real protection.
- **An agent with a terminal runs as you.** On macOS, another program asking for Buho's key brings up a system prompt.
  Windows gives it to any program of your account without asking. An SSH key imported from a folder is still there.
- **The app file is somebody else's text.** Its instructions could mislead the agent. The approval covers that too.
- **The server has the secrets** in `.env`, as today.

## Updating and undoing

`update` has `backupFirst` and `undo: "restore"`: Buho runs `backup`, then `update`, then the checks. When one fails, it
puts the previous version in `.env` and restores that backup. It asks before restoring, since that drops anything saved
after the backup. An action that `produces` a file can be downloaded, which replaces Fourss's hand-written backup.

Unattended updates, as ticket runner has, are not in the first version: they must run on the server while Buho is closed.

When a project changes its file, load the folder again under **Project file**. Buho lists what changed and keeps the
server, the generated passwords and every answer that still fits. Only changed steps are open again, answers to removed
questions are deleted, and every script needs a new approval.

## The skill

`skills/buho-app/` in this repo, installed in Claude Code or Cursor and run inside another project. It reads the compose
file, `.env.example`, Dockerfile and deploy notes, asks what it cannot find out, and writes `buho/buho.json`. It then
checks the file with the schema and the rules a schema cannot express: every placeholder exists, `after` names an earlier
step, every variable of the compose file is in `env`. It never asks for a secret's value.

## Order of work

1. App file: read, check, "Add app", the card, form steps, encrypted secrets.
2. Server step, taken from the ticket runner code and made general: any app id instead of `/opt/ticket-runner/`.
3. MCP server, scripts, approval, runs, checks. **Test: ticket runner from the sample, on a spare server.**
4. The HTTPS step (built). Actions: settings, backup, restore, update with undo.
5. The skill.

Later: private image registries, more server providers, several apps on one server, unattended updates.

## Decided

1. **Scripts in the project:** yes. "Export scripts" writes them into the project's `buho/` folder, so a teammate
   starts from ones that work. They still need approval on their computer.
2. **An agent starting an approved script again without a click:** not in the first version.
3. **Folder on the server:** `/opt/buho/<id>/` for new apps. Existing apps keep theirs.
