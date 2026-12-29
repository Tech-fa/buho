// The ticket-runner setup screen: DigitalOcean key, the optional GitHub settings, deploy, sign-in details and
// the domain. Rust (ticket_runner.rs) keeps the secrets; this page only learns whether each one is saved.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { confirm, open } from "@tauri-apps/plugin-dialog";
import { logError } from "../log";
import { mountSections, setSectionState, type SectionState } from "./sections";
import { RESEND_URL, TOKEN_URL, type RegionChoice } from "./types";

const GITHUB_OAUTH_NEW_URL = "https://github.com/settings/applications/new";
const GITHUB_APP_NEW_URL = "https://github.com/settings/apps/new";
const RESEND_DOMAINS_URL = "https://resend.com/domains";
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
  allowedGithubLogins: string;
  githubAppId: string;
  githubAppSlug: string;
  hasGithubAppPrivateKey: boolean;
  hasGithubWebhookSecret: boolean;
  hasResendApiKey: boolean;
  emailFromName: string;
  emailFromAddress: string;
  oauthCallbackUrl: string;
  webhookUrl: string;
  autoUpdate: boolean;
  /** Saved settings the server does not have yet. */
  settingsPending: boolean;
};

/** What the server says about its updates (update.sh --status). */
type ServerUpdates = {
  version: string;
  autoUpdate: boolean;
  result: "" | "up-to-date" | "updated" | "rolled-back" | "failed";
  detail: string;
  checkedAt: string;
  updatedAt: string;
};

/** A missing field keeps the saved value; "" clears it. */
type TicketRunnerInput = Partial<{
  region: string;
  githubClientId: string;
  githubClientSecret: string;
  adminGithubLogins: string;
  allowedGithubLogins: string;
  githubAppId: string;
  githubAppSlug: string;
  githubAppPrivateKey: string;
  githubAppPrivateKeyPath: string;
  githubWebhookSecret: string;
  resendApiKey: string;
  emailFromName: string;
  emailFromAddress: string;
}>;

const $ = <T extends HTMLElement>(id: string): T => document.querySelector(`#${id}`) as T;

let view: TicketRunnerView | null = null;
let regionsLoaded = false;
let busy = false;
let tokenEditorOpen = false;
let chosenPemPath = "";
let chosenSshKeyPath = "";

type DomainChecks = { checks: { ok: boolean; label: string; fix: string }[]; ready: boolean };
let domainChecks: DomainChecks | null = null;
let domainChecksFor = "";
let domainChecking = false;
let domainCheckTried = "";

let updates: ServerUpdates | null = null;
let updatesFor = "";
let updatesLoading = false;
let updatesError = "";
let lastRunning = false;

type LogLine = { time: string; source: "web" | "worker" | "db"; text: string };
let logLines: LogLine[] = [];
let logsMore = false;
let logsLoading = false;
/** The server and source the lines on screen belong to; "" when nothing was loaded yet. */
let logsFor = "";
/** Counts loads, so an answer for a source someone has left is dropped. */
let logsAsked = 0;

function text(id: string, value: string): void {
  const node = $(id);
  if (node) node.textContent = value;
}

function setError(id: string, error: unknown): void {
  text(id, error ? String(error) : "");
}

/**
 * Puts the saved value in a box only when the saved value changed. Redraws happen often (status
 * events, the domain check every 30 seconds, every click), and refilling on each one wiped what
 * someone had typed in a box they had moved away from but not saved yet.
 */
function showSaved(box: HTMLInputElement, saved: string): void {
  if (box.dataset.saved === saved) return;
  box.dataset.saved = saved;
  if (document.activeElement !== box) box.value = saved;
}

/** "Saved." when nothing is missing, "Not set up." when all is, else what is still missing. */
function partsState(parts: [string, boolean][]): string {
  const missing = parts.filter(([, have]) => !have).map(([name]) => name);
  if (missing.length === 0) return "Saved.";
  if (missing.length === parts.length) return "Not set up.";
  return `Saved. Still missing: ${missing.join(", ")}.`;
}

function render(next: TicketRunnerView): void {
  view = next;
  const working = next.running || busy;
  const ownServer = next.host === "server";
  const step = (id: string, done: boolean, otherwise: SectionState = "todo") =>
    setSectionState(document.getElementById(id), done ? "done" : otherwise);
  const hasServerLogin = ownServer && next.publicIp !== "" && next.hasSshKey;
  step("tr-host-panel", next.installed || hasServerLogin || next.dropletId !== 0 || (!ownServer && next.hasDigitalOceanToken));
  step("tr-token-panel", next.hasDigitalOceanToken);
  step(
    "tr-oauth-panel",
    next.githubClientId !== "" && next.hasGithubClientSecret,
    next.githubClientId || next.hasGithubClientSecret ? "todo" : "optional",
  );
  step(
    "tr-app-panel",
    next.githubAppId !== "" && next.githubAppSlug !== "" && next.hasGithubAppPrivateKey && next.hasGithubWebhookSecret,
    // Half saved is unfinished work, not "optional".
    next.githubAppId || next.githubAppSlug || next.hasGithubAppPrivateKey || next.hasGithubWebhookSecret
      ? "todo"
      : "optional",
  );
  step("tr-email-panel", next.hasResendApiKey, next.emailFromAddress ? "todo" : "optional");
  // Installed but behind on settings: the update is still to do.
  step("tr-deploy-panel", next.installed && !next.settingsPending);
  step("tr-finished", false, "info");
  // Optional until a domain is typed; then it is unfinished work until HTTPS is on.
  step("tr-domain-panel", next.httpsReady, next.domain ? "todo" : "optional");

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
  text(
    "tr-oauth-state",
    partsState([
      ["client ID", next.githubClientId !== ""],
      ["client secret", next.hasGithubClientSecret],
    ]),
  );
  text(
    "tr-callback-hint",
    next.oauthCallbackUrl
      ? `Callback URL: ${next.oauthCallbackUrl}`
      : "The callback URL appears here after you create ticket runner (or add your domain).",
  );
  const clientId = $<HTMLInputElement>("tr-client-id");
  showSaved(clientId, next.githubClientId);
  const logins = $<HTMLInputElement>("tr-admin-logins");
  showSaved(logins, next.adminGithubLogins);
  showSaved($<HTMLInputElement>("tr-allowed-logins"), next.allowedGithubLogins);
  $<HTMLInputElement>("tr-client-secret").placeholder = next.hasGithubClientSecret
    ? "Saved. Leave empty to keep it"
    : "Paste the client secret";

  // GitHub App
  text(
    "tr-app-state",
    partsState([
      ["App ID", next.githubAppId !== ""],
      ["slug", next.githubAppSlug !== ""],
      ["private key", next.hasGithubAppPrivateKey],
      ["webhook secret", next.hasGithubWebhookSecret],
    ]),
  );
  text(
    "tr-webhook-hint",
    next.webhookUrl
      ? `Webhook URL: ${next.webhookUrl}`
      : "The webhook URL appears here after you create ticket runner (or add your domain).",
  );
  const appId = $<HTMLInputElement>("tr-app-id");
  showSaved(appId, next.githubAppId);
  const slug = $<HTMLInputElement>("tr-app-slug");
  showSaved(slug, next.githubAppSlug);
  $<HTMLTextAreaElement>("tr-app-key").placeholder = next.hasGithubAppPrivateKey
    ? "Saved. Leave empty to keep it, or paste or choose a new .pem"
    : "Paste the .pem file, or choose it below";
  $<HTMLInputElement>("tr-webhook-secret").placeholder = next.hasGithubWebhookSecret
    ? "Saved. Leave empty to keep it"
    : "A secret you make up, also entered on GitHub";

  // Email
  text(
    "tr-email-state",
    next.hasResendApiKey
      ? next.emailFromAddress
        ? `Saved. Sends from ${next.emailFromAddress}.`
        : "Saved. Without a sending address, only your own Resend account's email gets messages."
      : next.emailFromAddress
        ? "Saved. Still missing: API key."
        : "Not set up. Ticket runner sends no email.",
  );
  showSaved($<HTMLInputElement>("tr-email-address"), next.emailFromAddress);
  showSaved($<HTMLInputElement>("tr-email-name"), next.emailFromName);
  $<HTMLInputElement>("tr-resend-key").placeholder = next.hasResendApiKey
    ? "Saved. Leave empty to keep it"
    : "Paste the key, it starts with re_";
  $<HTMLButtonElement>("tr-clear-email").hidden = !next.hasResendApiKey && !next.emailFromAddress && !next.emailFromName;
  $("tr-email-test").hidden = !next.hasResendApiKey;
  $<HTMLButtonElement>("tr-send-test").disabled = busy;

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

  renderUpdates(next, working);

  // Saved settings the server does not have yet: say so on every step, with the button that applies them.
  $("tr-pending").hidden = !next.settingsPending || next.running;
  $<HTMLButtonElement>("tr-apply-settings").disabled = working;

  // Sign-in details
  $("tr-finished").hidden = !next.installed;
  text("tr-url", next.appUrl);
  text("tr-admin-user", next.adminUsername);
  text("tr-admin-password", next.adminPassword);
  text(
    "tr-finished-detail",
    next.httpsReady ? `Open ${next.appUrl}.` : `Open ${next.appUrl}. Add your domain below to switch to HTTPS.`,
  );

  // Logs: also before the install is finished, when they say why it does not start.
  $("tr-logs-panel").hidden = !next.installed && !(hasTarget && next.publicIp !== "");
  renderLogControls();
  openLogs();

  // Domain
  $("tr-domain-panel").hidden = !next.installed;
  const domain = $<HTMLInputElement>("tr-domain");
  showSaved(domain, next.domain);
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
  renderDomainChecks(next, working);
}

function domainKey(next: TicketRunnerView): string {
  return `${next.domain}|${next.publicIp}`;
}

function renderDomainChecks(next: TicketRunnerView, working: boolean): void {
  const wanted = next.installed && next.domain !== "" && !next.httpsReady;
  // A new domain (or server) gets checked right away; later checks come from the timer or the button.
  if (wanted && !working && domainCheckTried !== domainKey(next)) queueMicrotask(() => void checkDomain());
  $("tr-domain-checklist").hidden = !wanted;
  $("tr-recheck-domain").hidden = !wanted;
  const current = domainChecks && domainChecksFor === domainKey(next) ? domainChecks : null;
  const list = $("tr-domain-checks");
  list.replaceChildren(
    ...(current?.checks ?? []).map((check) => {
      const item = document.createElement("li");
      item.className = check.ok ? "ok" : "missing";
      const mark = document.createElement("span");
      mark.className = "mark";
      mark.textContent = check.ok ? "✓" : "✗";
      const label = document.createElement("span");
      label.className = "label";
      label.textContent = check.label;
      item.append(mark, label);
      if (!check.ok && check.fix) {
        const fix = document.createElement("span");
        fix.className = "fix hint";
        fix.textContent = check.fix;
        item.append(fix);
      }
      return item;
    }),
  );
  text(
    "tr-domain-checks-state",
    domainChecking
      ? "Checking…"
      : current
        ? current.ready
          ? "Everything is in place."
          : "Buho checks again every 30 seconds, or choose Check again."
        : "",
  );
  const enable = $<HTMLButtonElement>("tr-enable-https");
  enable.hidden = next.httpsReady;
  enable.disabled = working || !current?.ready;
  $<HTMLButtonElement>("tr-recheck-domain").disabled = working || domainChecking;
}

async function checkDomain(): Promise<void> {
  const current = view;
  if (domainChecking || !current || !current.installed || current.domain === "" || current.httpsReady) return;
  domainChecking = true;
  domainCheckTried = domainKey(current);
  render(current);
  try {
    const result = await invoke<DomainChecks>("check_ticket_runner_domain");
    domainChecks = result;
    domainChecksFor = domainKey(current);
  } catch (error) {
    logError("check ticket runner domain", error);
  } finally {
    domainChecking = false;
    if (view) render(view);
  }
}

function updatesKey(next: TicketRunnerView): string {
  return `${next.publicIp}|${next.installed}`;
}

function when(iso: string): string {
  const date = new Date(iso);
  return iso && !Number.isNaN(date.getTime()) ? date.toLocaleString() : "";
}

function updatesText(current: ServerUpdates): string {
  const running = current.version ? `Running version ${current.version}.` : "";
  if (!current.autoUpdate) return `${running} Updates only when you choose Update ticket runner.`.trim();
  switch (current.result) {
    case "updated":
      return `${running} ${current.detail} (${when(current.updatedAt)})`.trim();
    case "up-to-date":
      return `${running} Up to date, last checked ${when(current.checkedAt)}.`.trim();
    case "":
      return `${running} The first check runs within 15 minutes.`.trim();
    default:
      return running;
  }
}

/** The timer runs every 15 minutes: no check for 40 means it stopped. */
function stalled(current: ServerUpdates): boolean {
  const checked = new Date(current.checkedAt).getTime();
  return current.autoUpdate && current.checkedAt !== "" && !Number.isNaN(checked) && Date.now() - checked > 40 * 60 * 1000;
}

function renderUpdates(next: TicketRunnerView, working: boolean): void {
  $("tr-updates").hidden = !next.installed;
  if (!next.installed) return;
  // A deploy that just finished may have changed the version: ask again.
  if (lastRunning && !next.running) updatesFor = "";
  lastRunning = next.running;
  if (!next.running && !updatesLoading && updatesFor !== updatesKey(next)) {
    queueMicrotask(() => void loadUpdates());
  }
  const box = $<HTMLInputElement>("tr-auto-update");
  box.checked = updates?.autoUpdate ?? next.autoUpdate;
  box.disabled = working || updatesLoading;
  text("tr-updates-state", updatesLoading ? "Asking the server…" : updates ? updatesText(updates) : "");
  const failed = !!updates && (updates.result === "failed" || updates.result === "rolled-back") && updates.autoUpdate;
  const problem = failed && updates
    ? `Last automatic update (${when(updates.checkedAt)}): ${updates.detail}`
    : updates && stalled(updates)
      ? `The server has not checked for updates since ${when(updates.checkedAt)}. Choose Update ticket runner to restart its checks.`
      : "";
  setError("tr-updates-error", updatesError || problem);
}

async function loadUpdates(change?: boolean): Promise<void> {
  const current = view;
  if (updatesLoading || !current?.installed || current.running) return;
  updatesLoading = true;
  updatesFor = updatesKey(current);
  updatesError = "";
  render(current);
  try {
    updates =
      change === undefined
        ? await invoke<ServerUpdates>("ticket_runner_updates")
        : await invoke<ServerUpdates>("set_ticket_runner_auto_update", { enabled: change });
  } catch (error) {
    logError("ticket runner updates", error);
    updatesError = String(error);
  } finally {
    updatesLoading = false;
    if (view) render(view);
  }
  // The server may have updated itself: the version under Server comes from the saved state.
  if (updates?.version && view && updates.version !== view.version) {
    await refreshTicketRunner().catch((error: unknown) => logError("ticket runner", error));
  }
}

const LOG_SOURCES = { web: "web", worker: "worker", db: "database" };

function logsKey(): string {
  return `${view?.publicIp}|${$<HTMLSelectElement>("tr-logs-source").value}`;
}

function renderLogControls(): void {
  const blocked = logsLoading || !!view?.running;
  $<HTMLButtonElement>("tr-logs-refresh").disabled = blocked;
  const older = $<HTMLButtonElement>("tr-logs-older");
  older.disabled = blocked;
  older.hidden = !logsMore;
  $("tr-logs").hidden = logLines.length === 0;
  const count = `${logLines.length} line${logLines.length === 1 ? "" : "s"}`;
  text(
    "tr-logs-state",
    logsLoading
      ? "Reading from the server…"
      : logsFor === "" || $("tr-logs-error").textContent
        ? ""
        : logLines.length === 0
          ? "No logs yet."
          : logsMore
            ? `Showing the last ${count}.`
            : `Showing all ${count}.`,
  );
}

function logRow(line: LogLine): HTMLElement {
  const row = document.createElement("div");
  const from = document.createElement("span");
  from.className = "log-from";
  from.textContent = `${when(line.time)} ${LOG_SOURCES[line.source]}  `;
  row.append(from, line.text);
  return row;
}

/** Loads the first page when the logs step is on screen and shows nothing for this server yet. */
function openLogs(): void {
  const panel = $("tr-logs-panel");
  if (panel.hidden || panel.classList.contains("section-off") || view?.running) return;
  if (logsFor !== logsKey()) void loadLogs(false);
}

async function loadLogs(older: boolean): Promise<void> {
  if (older && (logsLoading || logLines.length === 0)) return;
  const asked = ++logsAsked;
  const box = $("tr-logs");
  if (!older && logsFor !== logsKey()) {
    logLines = [];
    logsMore = false;
    box.replaceChildren();
  }
  logsFor = logsKey();
  logsLoading = true;
  setError("tr-logs-error", "");
  renderLogControls();
  const before = older ? logLines[0].time : "";
  try {
    const page = await invoke<{ lines: LogLine[]; hasMore: boolean }>("ticket_runner_logs", {
      source: $<HTMLSelectElement>("tr-logs-source").value,
      before,
      seen: older ? logLines.filter((line) => line.time === before).length : 0,
    });
    if (asked !== logsAsked) return;
    logsMore = page.hasMore;
    logLines = older ? [...page.lines, ...logLines] : page.lines;
    box.hidden = logLines.length === 0;
    if (older) {
      // Keep the line being read where it is; the older ones appear above it.
      const fromEnd = box.scrollHeight - box.scrollTop;
      box.prepend(...page.lines.map(logRow));
      box.scrollTop = box.scrollHeight - fromEnd;
    } else {
      box.replaceChildren(...page.lines.map(logRow));
      box.scrollTop = box.scrollHeight;
    }
  } catch (error) {
    if (asked !== logsAsked) return;
    logError("ticket runner logs", error);
    setError("tr-logs-error", error);
  } finally {
    if (asked === logsAsked) {
      logsLoading = false;
      renderLogControls();
    }
  }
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
  mountSections($("view-ticket-runner"));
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
        allowedGithubLogins: $<HTMLInputElement>("tr-allowed-logins").value,
      };
      if (secret.value.trim()) input.githubClientSecret = secret.value;
      if (await save(input, "tr-oauth-error")) secret.value = "";
    }),
  );
  $("tr-clear-oauth").addEventListener("click", () =>
    guarded(async () => {
      if (!(await confirm("Remove the saved GitHub sign-in settings?", { title: "Ticket runner" }))) return;
      await save(
        { githubClientId: "", githubClientSecret: "", adminGithubLogins: "", allowedGithubLogins: "" },
        "tr-oauth-error",
      );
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

  $("tr-create-resend").addEventListener("click", () => void invoke("open_external", { url: RESEND_URL }));
  $("tr-resend-domains").addEventListener("click", () => void invoke("open_external", { url: RESEND_DOMAINS_URL }));
  $("tr-save-email").addEventListener("click", () =>
    guarded(async () => {
      const key = $<HTMLInputElement>("tr-resend-key");
      const input: TicketRunnerInput = {
        emailFromAddress: $<HTMLInputElement>("tr-email-address").value,
        emailFromName: $<HTMLInputElement>("tr-email-name").value,
      };
      if (key.value.trim()) input.resendApiKey = key.value;
      text("tr-test-state", "");
      setError("tr-test-error", "");
      if (await save(input, "tr-email-error")) key.value = "";
    }),
  );
  $("tr-clear-email").addEventListener("click", () =>
    guarded(async () => {
      if (!(await confirm("Remove the saved email settings? Ticket runner stops sending email after you update the server.", { title: "Ticket runner" }))) return;
      await save({ resendApiKey: "", emailFromName: "", emailFromAddress: "" }, "tr-email-error");
    }),
  );
  $("tr-send-test").addEventListener("click", () =>
    guarded(async () => {
      const to = $<HTMLInputElement>("tr-test-to").value.trim();
      setError("tr-test-error", "");
      text("tr-test-state", "Sending…");
      try {
        await invoke("send_ticket_runner_test_email", { to });
        text("tr-test-state", `Sent to ${to}. If it does not arrive in a minute or two, look in the spam folder.`);
      } catch (error) {
        logError("ticket runner test email", error);
        text("tr-test-state", "");
        setError("tr-test-error", error);
      }
    }),
  );

  $("tr-apply-settings").addEventListener("click", () =>
    guarded(async () => {
      const go = await confirm(
        "Updating restarts ticket runner. It is unavailable for a minute or two, and agents working right now may see errors until it is back. Update now?",
        { title: "Update the server", kind: "warning", okLabel: "Update now", cancelLabel: "Not now" },
      );
      if (!go) return;
      try {
        render(await invoke<TicketRunnerView>("start_ticket_runner_deploy"));
      } catch (error) {
        logError("apply ticket runner settings", error);
        $("tr-error").hidden = false;
        text("tr-error-text", String(error));
      }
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

  $("tr-logs-older").addEventListener("click", () => void loadLogs(true));
  $("tr-logs-refresh").addEventListener("click", () => void loadLogs(false));
  $("tr-logs-source").addEventListener("change", () => void loadLogs(false));
  // The sidebar shows a step by changing its class.
  new MutationObserver(openLogs).observe($("tr-logs-panel"), { attributes: true, attributeFilter: ["class"] });

  $("tr-recheck-domain").addEventListener("click", () => void checkDomain());
  $<HTMLInputElement>("tr-auto-update").addEventListener("change", (event) => {
    void loadUpdates((event.target as HTMLInputElement).checked);
  });
  // The server may update itself while Buho is open: ask again every 15 minutes, and when Buho comes back to
  // the front (at most once a minute).
  const askAgain = () => {
    if (view?.installed && !view.running) updatesFor = "";
    if (view) render(view);
  };
  window.setInterval(askAgain, 15 * 60 * 1000);
  let lastFocusAsk = 0;
  window.addEventListener("focus", () => {
    if (Date.now() - lastFocusAsk < 60 * 1000) return;
    lastFocusAsk = Date.now();
    askAgain();
  });
  // Recheck the domain while it still has something missing, so the list turns green on its own.
  window.setInterval(() => {
    if (view && !view.running && !busy && !$("tr-domain-checklist").hidden) void checkDomain();
  }, 30000);

  // While a deploy runs, poll as well: the status event can arrive before the page listens.
  window.setInterval(() => {
    if (view?.running) {
      void refreshTicketRunner().catch((error: unknown) => logError("ticket runner", error));
    }
  }, 2000);
}
