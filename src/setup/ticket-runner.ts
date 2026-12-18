// The ticket-runner setup screen: DigitalOcean key, the optional GitHub settings, deploy, sign-in details and
// the domain. Rust (ticket_runner.rs) keeps the secrets; this page only learns whether each one is saved.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { confirm, open } from "@tauri-apps/plugin-dialog";
import { logError } from "../log";
import { TOKEN_URL, type RegionChoice } from "./types";

const GITHUB_OAUTH_NEW_URL = "https://github.com/settings/applications/new";
const GITHUB_APP_NEW_URL = "https://github.com/settings/apps/new";
const READY = "Ticket runner is ready.";

type TicketRunnerView = {
  host: "digitalocean" | "server";
  sshUser: string;
  hasSshKey: boolean;
  hasDigitalOceanToken: boolean;
  region: string;
  dropletId: number;
  publicIp: string;
  version: string;
  installed: boolean;
  adminUsername: string;
  adminPassword: string;
  status: string;
  running: boolean;
  appUrl: string;
  domain: string;
  appHost: string;
  httpsReady: boolean;
  githubClientId: string;
  hasGithubClientSecret: boolean;
  adminGithubLogins: string;
  githubAppId: string;
  githubAppSlug: string;
  hasGithubAppPrivateKey: boolean;
  hasGithubWebhookSecret: boolean;
  oauthCallbackUrl: string;
  webhookUrl: string;
};

/** A missing field keeps the saved value; "" clears it. */
type TicketRunnerInput = Partial<{
  region: string;
  githubClientId: string;
  githubClientSecret: string;
  adminGithubLogins: string;
  githubAppId: string;
  githubAppSlug: string;
  githubAppPrivateKey: string;
  githubAppPrivateKeyPath: string;
  githubWebhookSecret: string;
}>;

const $ = <T extends HTMLElement>(id: string): T => document.querySelector(`#${id}`) as T;

let view: TicketRunnerView | null = null;
let regionsLoaded = false;
let busy = false;
let tokenEditorOpen = false;
let chosenPemPath = "";
let chosenSshKeyPath = "";

function text(id: string, value: string): void {
  const node = $(id);
  if (node) node.textContent = value;
}

function setError(id: string, error: unknown): void {
  text(id, error ? String(error) : "");
}

function savedOrNot(saved: boolean, what: string): string {
  return saved ? `${what} saved.` : `No ${what.toLowerCase()} yet.`;
}

function render(next: TicketRunnerView): void {
  view = next;
  const working = next.running || busy;
  const ownServer = next.host === "server";

  // Where it runs
  const hostLocked = working || next.dropletId !== 0 || (ownServer && next.publicIp !== "");
  for (const [id, chosen] of [
    ["tr-host-digitalocean", !ownServer],
    ["tr-host-server", ownServer],
  ] as const) {
    const button = $<HTMLButtonElement>(id);
    button.classList.toggle("primary", chosen);
    button.setAttribute("aria-checked", String(chosen));
    button.disabled = hostLocked && !chosen;
  }
  text(
    "tr-host-state",
    ownServer
      ? next.publicIp
        ? `Your computer at ${next.publicIp}, signed in as ${next.sshUser}.`
        : "Your own computer. Save its details below."
      : "A new computer on DigitalOcean, about $12 a month.",
  );
  $("tr-server-fields").hidden = !ownServer;
  const serverIp = $<HTMLInputElement>("tr-server-ip");
  if (document.activeElement !== serverIp && serverIp.value === "") serverIp.value = next.publicIp;
  const serverUser = $<HTMLInputElement>("tr-server-user");
  if (document.activeElement !== serverUser && serverUser.value === "" && next.publicIp) {
    serverUser.value = next.sshUser;
  }
  text(
    "tr-server-key-state",
    chosenSshKeyPath
      ? `Chosen: ${chosenSshKeyPath}. Save to use it.`
      : next.hasSshKey
        ? "Saved. Choose a file only to replace it."
        : "Choose the private key you use to sign in (it must not ask for a password).",
  );
  $<HTMLButtonElement>("tr-save-server").disabled = working || next.installed;
  $<HTMLButtonElement>("tr-server-key").disabled = working || next.installed;
  $("tr-token-panel").hidden = ownServer;

  // DigitalOcean key
  text("tr-token-state", next.hasDigitalOceanToken ? "Saved." : "Needed before you can create ticket runner.");
  $("tr-token-editor").hidden = next.hasDigitalOceanToken && !tokenEditorOpen;
  $<HTMLButtonElement>("tr-edit-token").hidden = !next.hasDigitalOceanToken || tokenEditorOpen;

  // GitHub sign-in
  const oauthReady = next.githubClientId !== "" && next.hasGithubClientSecret;
  text(
    "tr-oauth-state",
    oauthReady ? `Saved${next.adminGithubLogins ? ` · admins: ${next.adminGithubLogins}` : ""}.` : "Not set up.",
  );
  text(
    "tr-callback-hint",
    next.oauthCallbackUrl
      ? `Callback URL: ${next.oauthCallbackUrl}`
      : "The callback URL appears here after you create ticket runner (or add your domain).",
  );
  const clientId = $<HTMLInputElement>("tr-client-id");
  if (document.activeElement !== clientId) clientId.value = next.githubClientId;
  const logins = $<HTMLInputElement>("tr-admin-logins");
  if (document.activeElement !== logins) logins.value = next.adminGithubLogins;
  $<HTMLInputElement>("tr-client-secret").placeholder = next.hasGithubClientSecret
    ? "Saved. Leave empty to keep it"
    : "Paste the client secret";

  // GitHub App
  const appReady = next.githubAppId !== "" && next.hasGithubAppPrivateKey;
  text(
    "tr-app-state",
    appReady
      ? `Saved${next.hasGithubWebhookSecret ? "" : " · no webhook secret"}.`
      : savedOrNot(false, "GitHub App"),
  );
  text(
    "tr-webhook-hint",
    next.webhookUrl
      ? `Webhook URL: ${next.webhookUrl}`
      : "The webhook URL appears here after you create ticket runner (or add your domain).",
  );
  const appId = $<HTMLInputElement>("tr-app-id");
  if (document.activeElement !== appId) appId.value = next.githubAppId;
  const slug = $<HTMLInputElement>("tr-app-slug");
  if (document.activeElement !== slug) slug.value = next.githubAppSlug;
  $<HTMLTextAreaElement>("tr-app-key").placeholder = next.hasGithubAppPrivateKey
    ? "Saved. Leave empty to keep it, or paste or choose a new .pem"
    : "Paste the .pem file, or choose it below";
  $<HTMLInputElement>("tr-webhook-secret").placeholder = next.hasGithubWebhookSecret
    ? "Saved. Leave empty to keep it"
    : "A secret you make up, also entered on GitHub";

  // Server
  const hasTarget = ownServer ? next.publicIp !== "" && next.hasSshKey : next.dropletId !== 0;
  text(
    "tr-server-state",
    next.installed
      ? `Running on ${next.publicIp}${next.version ? ` · version ${next.version}` : ""}.`
      : hasTarget
        ? `Computer ${next.publicIp || "starting"}; not finished yet.`
        : ownServer
          ? "Save your computer above first."
          : "Not created yet.",
  );
  $("tr-place-fields").hidden = ownServer || next.dropletId !== 0;
  const deployButton = $<HTMLButtonElement>("tr-deploy");
  deployButton.textContent = next.installed
    ? "Update ticket runner"
    : ownServer
      ? "Install ticket runner"
      : next.dropletId
        ? "Update ticket runner"
        : "Create ticket runner";
  deployButton.disabled = working || (ownServer ? !hasTarget : !next.hasDigitalOceanToken);
  const deleteButton = $<HTMLButtonElement>("tr-delete");
  deleteButton.textContent = ownServer ? "Forget this computer" : "Remove this computer";
  deleteButton.hidden = !hasTarget;
  deleteButton.disabled = working;
  const failed = !next.running && next.status !== "" && next.status !== READY;
  text("tr-status", next.running ? next.status || "Working…" : failed ? "" : next.status);
  $("tr-error").hidden = !failed;
  text("tr-error-text", failed ? next.status : "");

  // Sign-in details
  $("tr-finished").hidden = !next.installed;
  text("tr-url", next.appUrl);
  text("tr-admin-user", next.adminUsername);
  text("tr-admin-password", next.adminPassword);
  text(
    "tr-finished-detail",
    next.httpsReady ? `Open ${next.appUrl}.` : `Open ${next.appUrl}. Add your domain below to switch to HTTPS.`,
  );

  // Domain
  $("tr-domain-panel").hidden = !next.installed;
  const domain = $<HTMLInputElement>("tr-domain");
  if (document.activeElement !== domain) domain.value = next.domain;
  $("tr-domain-instructions").hidden = next.domain === "";
  text("tr-dns-name", next.appHost ? next.appHost.slice(0, next.appHost.length - next.domain.length - 1) : "tickets");
  text("tr-dns-value", next.publicIp);
  text(
    "tr-https-state",
    next.httpsReady
      ? `HTTPS is on: https://${next.appHost}`
      : next.appHost
        ? `Add an A record for ${next.appHost} pointing at ${next.publicIp}.`
        : "",
  );
  $<HTMLButtonElement>("tr-enable-https").disabled = working;
}

export async function refreshTicketRunner(): Promise<void> {
  render(await invoke<TicketRunnerView>("ticket_runner_state"));
  if (!regionsLoaded && view?.host !== "server" && view?.hasDigitalOceanToken && view.dropletId === 0) {
    await loadRegions();
  }
}

async function loadRegions(): Promise<void> {
  try {
    const regions = await invoke<RegionChoice[]>("droplet_regions");
    const select = $<HTMLSelectElement>("tr-region");
    select.replaceChildren();
    for (const region of regions) {
      const option = document.createElement("option");
      option.value = region.slug;
      option.textContent = region.name;
      select.append(option);
    }
    if (view?.region && regions.some((region) => region.slug === view?.region)) {
      select.value = view.region;
    }
    regionsLoaded = true;
  } catch (error) {
    logError("ticket runner places", error);
  }
}

async function save(input: TicketRunnerInput, errorId: string): Promise<boolean> {
  setError(errorId, "");
  try {
    render(await invoke<TicketRunnerView>("save_ticket_runner", { input }));
    return true;
  } catch (error) {
    logError("save ticket runner", error);
    setError(errorId, error);
    return false;
  }
}

/** Runs one action at a time, so a double click cannot start two. */
async function guarded(action: () => Promise<void>): Promise<void> {
  if (busy) return;
  busy = true;
  if (view) render(view);
  try {
    await action();
  } finally {
    busy = false;
    if (view) render(view);
  }
}

export function mountTicketRunner(): void {
  $("tr-create-token").addEventListener("click", () => void invoke("open_external", { url: TOKEN_URL }));
  $("tr-create-oauth").addEventListener("click", () => void invoke("open_external", { url: GITHUB_OAUTH_NEW_URL }));
  $("tr-create-app").addEventListener("click", () => void invoke("open_external", { url: GITHUB_APP_NEW_URL }));

  for (const host of ["digitalocean", "server"] as const) {
    $(`tr-host-${host}`).addEventListener("click", () =>
      guarded(async () => {
        if (view?.host === host) return;
        setError("tr-host-error", "");
        try {
          render(await invoke<TicketRunnerView>("save_ticket_runner_host", { host }));
          chosenSshKeyPath = "";
          if (host === "digitalocean") regionsLoaded = false;
          await refreshTicketRunner();
        } catch (error) {
          logError("ticket runner host", error);
          setError("tr-host-error", error);
        }
      }),
    );
  }
  $("tr-server-key").addEventListener("click", () =>
    guarded(async () => {
      const picked = await open({ multiple: false, title: "Choose the private key you sign in with" });
      if (typeof picked === "string" && picked) chosenSshKeyPath = picked;
    }),
  );
  $("tr-save-server").addEventListener("click", () =>
    guarded(async () => {
      setError("tr-host-error", "");
      try {
        render(
          await invoke<TicketRunnerView>("save_ticket_runner_server", {
            ip: $<HTMLInputElement>("tr-server-ip").value,
            user: $<HTMLInputElement>("tr-server-user").value,
            keyPath: chosenSshKeyPath,
          }),
        );
        chosenSshKeyPath = "";
      } catch (error) {
        logError("ticket runner computer", error);
        setError("tr-host-error", error);
      }
    }),
  );

  $("tr-edit-token").addEventListener("click", () => {
    tokenEditorOpen = true;
    if (view) render(view);
  });
  $("tr-save-token").addEventListener("click", () =>
    guarded(async () => {
      const input = $<HTMLInputElement>("tr-do-token");
      const token = input.value.trim();
      setError("tr-token-error", "");
      if (!token) {
        setError("tr-token-error", "Paste the key first.");
        return;
      }
      try {
        await invoke("check_token", { token });
        // The same key the other apps use, saved in the shared deployment settings.
        await invoke("save_deployment", {
          input: { digitalOceanToken: token, resendApiKey: "", fromEmail: "", adminEmail: "", region: "", size: "" },
        });
        input.value = "";
        tokenEditorOpen = false;
        regionsLoaded = false;
        await refreshTicketRunner();
      } catch (error) {
        logError("DigitalOcean key", error);
        setError("tr-token-error", error);
      }
    }),
  );

  $("tr-save-oauth").addEventListener("click", () =>
    guarded(async () => {
      const secret = $<HTMLInputElement>("tr-client-secret");
      const input: TicketRunnerInput = {
        githubClientId: $<HTMLInputElement>("tr-client-id").value,
        adminGithubLogins: $<HTMLInputElement>("tr-admin-logins").value,
      };
      if (secret.value.trim()) input.githubClientSecret = secret.value;
      if (await save(input, "tr-oauth-error")) secret.value = "";
    }),
  );
  $("tr-clear-oauth").addEventListener("click", () =>
    guarded(async () => {
      if (!(await confirm("Remove the saved GitHub sign-in settings?", { title: "Ticket runner" }))) return;
      await save({ githubClientId: "", githubClientSecret: "", adminGithubLogins: "" }, "tr-oauth-error");
    }),
  );

  $("tr-import-app-key").addEventListener("click", () =>
    guarded(async () => {
      const picked = await open({ multiple: false, filters: [{ name: "Private key", extensions: ["pem"] }] });
      if (typeof picked === "string" && picked) {
        chosenPemPath = picked;
        $<HTMLTextAreaElement>("tr-app-key").value = "";
        $<HTMLTextAreaElement>("tr-app-key").placeholder = `Chosen: ${picked}. Save to use it.`;
      }
    }),
  );
  $("tr-save-app").addEventListener("click", () =>
    guarded(async () => {
      const key = $<HTMLTextAreaElement>("tr-app-key");
      const secret = $<HTMLInputElement>("tr-webhook-secret");
      const input: TicketRunnerInput = {
        githubAppId: $<HTMLInputElement>("tr-app-id").value,
        githubAppSlug: $<HTMLInputElement>("tr-app-slug").value,
      };
      if (chosenPemPath) input.githubAppPrivateKeyPath = chosenPemPath;
      else if (key.value.trim()) input.githubAppPrivateKey = key.value;
      if (secret.value.trim()) input.githubWebhookSecret = secret.value;
      if (await save(input, "tr-app-error")) {
        key.value = "";
        secret.value = "";
        chosenPemPath = "";
      }
    }),
  );
  $("tr-clear-app").addEventListener("click", () =>
    guarded(async () => {
      if (!(await confirm("Remove the saved GitHub App settings and private key?", { title: "Ticket runner" }))) return;
      await save(
        { githubAppId: "", githubAppSlug: "", githubAppPrivateKey: "", githubWebhookSecret: "" },
        "tr-app-error",
      );
    }),
  );

  $("tr-deploy").addEventListener("click", () =>
    guarded(async () => {
      try {
        const region = $<HTMLSelectElement>("tr-region").value;
        if (view && view.dropletId === 0 && region && region !== view.region) {
          await invoke("save_ticket_runner", { input: { region } });
        }
        render(await invoke<TicketRunnerView>("start_ticket_runner_deploy"));
      } catch (error) {
        logError("deploy ticket runner", error);
        $("tr-error").hidden = false;
        text("tr-error-text", String(error));
      }
    }),
  );
  $("tr-delete").addEventListener("click", () =>
    guarded(async () => {
      const ok = await confirm(
        view?.host === "server"
          ? "Forget this computer? Nothing on it is deleted: ticket runner keeps running there until you stop it. Your GitHub settings stay saved here."
          : "Delete the ticket runner computer on DigitalOcean? Its database and uploaded files are deleted with it. Your GitHub settings stay saved here.",
        { title: "Remove ticket runner", kind: "warning" },
      );
      if (!ok) return;
      try {
        render(await invoke<TicketRunnerView>("delete_ticket_runner_server"));
        regionsLoaded = false;
        $<HTMLInputElement>("tr-server-ip").value = "";
        $<HTMLInputElement>("tr-server-user").value = "";
        await refreshTicketRunner();
      } catch (error) {
        logError("remove ticket runner", error);
        $("tr-error").hidden = false;
        text("tr-error-text", String(error));
      }
    }),
  );
  $("tr-error-close").addEventListener("click", () => {
    $("tr-error").hidden = true;
  });

  $("tr-open").addEventListener("click", () => void invoke("open_ticket_runner").catch((e) => logError("open", e)));
  $("tr-copy-password").addEventListener("click", () => {
    if (view?.adminPassword) void navigator.clipboard.writeText(view.adminPassword);
  });

  $("tr-save-domain").addEventListener("click", () =>
    guarded(async () => {
      setError("tr-domain-error", "");
      try {
        render(
          await invoke<TicketRunnerView>("save_ticket_runner_domain", {
            domain: $<HTMLInputElement>("tr-domain").value,
          }),
        );
      } catch (error) {
        logError("ticket runner domain", error);
        setError("tr-domain-error", error);
      }
    }),
  );
  $("tr-enable-https").addEventListener("click", () =>
    guarded(async () => {
      setError("tr-domain-error", "");
      try {
        render(await invoke<TicketRunnerView>("start_ticket_runner_https"));
      } catch (error) {
        logError("secure ticket runner", error);
        setError("tr-domain-error", error);
      }
    }),
  );

  void listen("ticket-runner-status", () => {
    void refreshTicketRunner().catch((error: unknown) => logError("ticket runner", error));
  }).catch((error: unknown) => logError("ticket runner", error));

  // While a deploy runs, poll as well: the status event can arrive before the page listens.
  window.setInterval(() => {
    if (view?.running) {
      void refreshTicketRunner().catch((error: unknown) => logError("ticket runner", error));
    }
  }, 2000);
}
