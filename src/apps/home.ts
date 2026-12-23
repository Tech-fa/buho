import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { logError } from "../log";
import { openBrowser, openSetup } from "../chrome/shell";
import { getRoute, subscribe } from "../chrome/router";
import { addedInstanceId, type AddedApp, type AppInstance, type AppPreview, type CatalogView, type InstanceStatus } from "../contracts/catalog";
import "./home.css";

const root = document.querySelector("#view-home") as HTMLElement;

let catalog: CatalogView | null = null;
let added: AddedApp[] = [];
/** The folder that was chosen with "Add app" and waits for a yes. */
let review: { path: string; preview: AppPreview } | null = null;
let addProblem = "";
let adding = false;
/** Instance id -> whether its app answered the last health check. */
let health: Record<string, boolean> = {};

function shownStatus(instance: AppInstance): InstanceStatus {
  if (instance.status === "deploying") return "deploying";
  if (health[instance.id]) return "running";
  return instance.status;
}

function labelFor(status: InstanceStatus): string {
  if (status === "running") return "Running";
  if (status === "deploying") return "Setting up";
  if (status === "error") return "Needs attention";
  return "Set up";
}

function redraw(): void {
  if (catalog) render(catalog);
}

async function chooseApp(): Promise<void> {
  addProblem = "";
  review = null;
  try {
    const path = await open({ directory: true, multiple: false, title: "Choose the project's buho folder" });
    if (typeof path === "string") {
      review = { path, preview: await invoke<AppPreview>("preview_app", { path }) };
    }
  } catch (error) {
    logError("add app", error);
    addProblem = String(error);
  }
  redraw();
}

async function addReviewed(): Promise<void> {
  if (!review || adding) return;
  const { path, preview } = review;
  adding = true;
  redraw();
  try {
    await invoke("add_app", { path, digest: preview.digest });
    openSetup(addedInstanceId(preview.id));
  } catch (error) {
    logError("add app", error);
    addProblem = String(error);
  }
  adding = false;
  review = null;
  redraw();
}

function line(tag: "p" | "h2" | "li", text: string, className = ""): HTMLElement {
  const node = document.createElement(tag);
  node.textContent = text;
  node.className = className;
  return node;
}

function reviewPanel(): HTMLElement {
  const panel = document.createElement("section");
  panel.className = "panel home-review";
  if (!review) {
    const problem = line("p", addProblem, "error");
    problem.setAttribute("role", "alert");
    panel.append(line("h2", "This app cannot be added"), problem);
    return panel;
  }
  const { preview } = review;
  const steps = document.createElement("ul");
  steps.append(...preview.steps.map((step) => line("li", step)));
  const actions = document.createElement("div");
  actions.className = "actions";
  const add = document.createElement("button");
  add.type = "button";
  add.className = "primary";
  add.textContent = "Add this app";
  add.disabled = adding;
  add.addEventListener("click", () => void addReviewed());
  const cancel = document.createElement("button");
  cancel.type = "button";
  cancel.textContent = "Cancel";
  cancel.disabled = adding;
  cancel.addEventListener("click", () => {
    review = null;
    redraw();
  });
  actions.append(add, cancel);
  panel.append(
    line("h2", `Add ${preview.name}?`),
    line("p", preview.summary),
    line("p", "Steps:"),
    steps,
    line("p", `Needs a server with ${preview.memoryMb} MB of memory and ports ${preview.ports.join(", ")}.`),
    line("p", `Files for the server: ${preview.files.join(", ") || "none"}.`),
    line("p", `Secrets it asks for: ${preview.secrets.join(", ") || "none"}.`),
    line("p", "Only add apps from people you trust. Nothing runs until you approve it.", "hint"),
    actions,
  );
  return panel;
}

function addedCard(app: AddedApp): HTMLButtonElement {
  const status: InstanceStatus = app.problem || app.waiting ? "error" : app.running ? "deploying" : "not_installed";
  const instance = { id: addedInstanceId(app.id), productId: app.id, name: app.name, status };
  return card({ ...instance, appUrl: null, apiUrl: null, message: "" }, app.summary);
}

function card(instance: AppInstance, summary: string): HTMLButtonElement {
  const button = document.createElement("button");
  button.type = "button";
  button.className = "app-card";
  const copy = document.createElement("span");
  const title = document.createElement("h2");
  title.textContent = instance.name;
  const detail = document.createElement("p");
  detail.textContent = summary;
  copy.append(title, detail);
  const status = shownStatus(instance);
  const pill = document.createElement("span");
  pill.className = `status-pill ${status}`;
  pill.textContent = `${labelFor(status)} · Settings`;
  button.append(copy, pill);
  button.addEventListener("click", () => {
    openSetup(instance.id);
  });
  return button;
}

function render(view: CatalogView): void {
  if (!root) {
    return;
  }
  root.replaceChildren();
  const page = document.createElement("div");
  page.className = "home";
  const header = document.createElement("header");
  const eyebrow = document.createElement("p");
  eyebrow.className = "eyebrow";
  eyebrow.textContent = "Apps";
  const heading = document.createElement("h1");
  heading.textContent = "Your apps";
  const intro = document.createElement("p");
  intro.textContent = "Open the browser on its own, or open an app to set it up.";
  const browser = document.createElement("button");
  browser.type = "button";
  browser.className = "home-browser";
  browser.textContent = "Open browser";
  browser.addEventListener("click", () => openBrowser());
  const add = document.createElement("button");
  add.type = "button";
  add.className = "home-browser";
  add.textContent = "Add app";
  add.addEventListener("click", () => void chooseApp());
  const buttons = document.createElement("div");
  buttons.className = "home-actions";
  buttons.append(browser, add);
  header.append(eyebrow, heading, intro, buttons);
  if (review || addProblem) header.append(reviewPanel());
  const list = document.createElement("div");
  list.className = "home-list";
  for (const instance of view.instances) {
    const product = view.products.find((item) => item.id === instance.productId);
    list.append(card(instance, product?.summary ?? ""));
  }
  list.append(...added.map(addedCard));
  page.append(header, list);
  root.append(page);
}

export async function refreshCatalog(): Promise<void> {
  try {
    [catalog, added] = await Promise.all([
      invoke<CatalogView>("catalog_view"),
      invoke<AddedApp[]>("added_apps"),
    ]);
    render(catalog);
  } catch (error) {
    logError("apps", error);
  }
}

export async function refreshAppHealth(): Promise<void> {
  let next: Record<string, boolean> = {};
  try {
    next = await invoke<Record<string, boolean>>("app_health");
  } catch (error) {
    logError("app health", error);
  }
  if (JSON.stringify(next) === JSON.stringify(health)) {
    return;
  }
  health = next;
  if (catalog) {
    render(catalog);
  }
}

export function bootHome(): void {
  subscribe((route) => {
    if (route.name === "home") void refreshCatalog();
    else addProblem = "";
  });
  window.setInterval(() => {
    void refreshAppHealth();
  }, 8000);
  void listen("catalog-updated", () => {
    void refreshCatalog();
  }).catch((error: unknown) => {
    logError("apps", error);
  });
  void listen("app-changed", () => {
    // Its page follows it by itself; here only the cards matter.
    if (getRoute().name === "home") void refreshCatalog();
  }).catch((error: unknown) => {
    logError("apps", error);
  });
  void listen("deploy-status", () => {
    void refreshCatalog();
  }).catch((error: unknown) => {
    logError("apps", error);
  });
}
