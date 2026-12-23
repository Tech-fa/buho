import { invoke } from "@tauri-apps/api/core";
import { FOURSS_INSTANCE_ID, TICKET_RUNNER_INSTANCE_ID, addedAppId, type InstanceId, type Route } from "../contracts/catalog";
import { getRoute, setRoute, subscribe } from "./router";
import "./chrome.css";

const home = document.querySelector("#view-home") as HTMLElement;
const setup = document.querySelector("#view-setup") as HTMLElement;
const ticketRunner = document.querySelector("#view-ticket-runner") as HTMLElement;
const addedApp = document.querySelector("#view-added-app") as HTMLElement;
const workspace = document.querySelector("#view-workspace") as HTMLElement;
const back = document.querySelector("#back-apps") as HTMLButtonElement;
const browser = document.querySelector("#open-browser") as HTMLButtonElement;

function paint(route: Route): void {
  if (!home || !setup || !ticketRunner || !addedApp || !workspace || !back || !browser) {
    return;
  }
  const ticketRunnerOpen = route.name === "setup" && route.instanceId === TICKET_RUNNER_INSTANCE_ID;
  const addedOpen = route.name === "setup" && addedAppId(route.instanceId) !== null;
  home.hidden = route.name !== "home";
  setup.hidden = route.name !== "setup" || ticketRunnerOpen || addedOpen;
  ticketRunner.hidden = !ticketRunnerOpen;
  addedApp.hidden = !addedOpen;
  workspace.hidden = route.name !== "workspace";
  back.hidden = route.name === "home";
  browser.hidden = route.name === "workspace";
  document.body.classList.toggle("workspace-open", route.name === "workspace");
  if (route.name !== "workspace") {
    void invoke("workspace_hide").catch(() => undefined);
  }
}

export function bootChrome(): void {
  back?.addEventListener("click", () => setRoute({ name: "home" }));
  browser?.addEventListener("click", () => openBrowser());
  subscribe(paint);
}

export function openBrowser(): void {
  setRoute({ name: "workspace" });
}

export function openFourssSetup(): void {
  openSetup(FOURSS_INSTANCE_ID);
}

export function openSetup(instanceId: InstanceId): void {
  setRoute({ name: "setup", instanceId });
}

export function openFourssWorkspace(): void {
  setRoute({ name: "workspace", instanceId: FOURSS_INSTANCE_ID });
}

export { getRoute, setRoute, subscribe };
