// The page of an app added from a project's buho folder. Everything on it comes from that file, which somebody
// else wrote: it is only ever put on the page as text.
import { invoke } from "@tauri-apps/api/core";
import { open } from "@tauri-apps/plugin-dialog";
import { addedAppId } from "../contracts/catalog";
import { setRoute, subscribe } from "../chrome/router";
import { logError } from "../log";
import { mountSections, setSectionState } from "./sections";

type InputType = "text" | "email" | "url" | "number" | "boolean" | "choice" | "domain" | "secret" | "secretFile";

type InputView = {
  name: string;
  label: string;
  type: InputType;
  help: string;
  placeholder: string;
  choices: string[];
  required: boolean;
  value: string;
  hasValue: boolean;
};

type StepView = {
  id: string;
  title: string;
  kind: "form" | "run";
  optional: boolean;
  after: string[];
  text: string;
  links: string[];
  copy: { label: string; value: string | null }[];
  inputs: InputView[];
  state: "open" | "waiting" | "done" | "redo" | "later";
};

type AppView = {
  id: string;
  name: string;
  summary: string;
  memoryMb: number;
  diskGb: number | null;
  ports: number[];
  server: ServerView | null;
  steps: StepView[];
};

type ServerView = {
  ip: string;
  port: number;
  user: string;
  fingerprint: string;
  system: string;
  processor: string;
  memory_mb: number;
  disk_gb: number;
  free_gb: number;
  problems: string[];
};

/** Follows a newer view of the same step, without losing the section that is open. */
type Painter = (step: StepView) => void;

const view = document.querySelector("#view-added-app") as HTMLElement;
let painters = new Map<string, Painter>();
let paintServer: (server: ServerView | null) => void = () => undefined;
let shown = "";

function el<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  text = "",
  className = "",
): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(text: string, onClick: () => void, className = ""): HTMLButtonElement {
  const node = el("button", text, className);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

function panel(title: string): { section: HTMLElement; note: HTMLElement } {
  const section = el("section", "", "panel resource");
  const head = el("div", "", "resource-head");
  const note = el("p", "", "hint");
  head.append(el("h2", title), note);
  section.append(head);
  return { section, note };
}

function errorLine(): HTMLElement {
  const line = el("p", "", "error");
  line.setAttribute("role", "alert");
  return line;
}

function paint(app: AppView): void {
  paintServer(app.server);
  for (const step of app.steps) painters.get(step.id)?.(step);
}

function serverPanel(app: AppView): HTMLElement {
  const { section, note } = panel("Server");
  const problem = errorLine();
  const say = (text: string) => (problem.textContent = text);
  const disk = app.diskGb ? ` and ${app.diskGb} GB of disk` : "";
  const facts = el("table", "", "dns");
  const missing = errorLine();
  missing.classList.add("app-instructions");

  const input = (name: string, label: string, type: InputType, placeholder: string, help = "") =>
    field(
      "server",
      { name, label, type, placeholder, help, choices: [], required: false, value: "", hasValue: false },
      say,
    );
  const ip = input("ip", "IP address", "text", "203.0.113.10");
  const user = input("user", "User name", "text", "root", "root, or a user that can use sudo without a password.");
  const port = input("port", "SSH port", "number", "22");
  const key = input("key", "Private key", "secretFile", "");
  const form = el("form");
  form.noValidate = true;
  const connect = el("button", "", "primary");
  connect.type = "submit";
  const check = button("Check again", () => void change(check, "Checking…", "check_app_server"));
  let sure = false;
  const disconnect = button("", () => {
    if (sure) {
      void change(disconnect, "Disconnecting…", "disconnect_app_server");
    } else {
      sure = true;
      disconnect.textContent = "Yes, forget this server and its key";
    }
  });
  const actions = el("div", "", "actions");
  actions.append(connect, check, disconnect);
  form.append(missing, ip.node, user.node, port.node, key.node, problem, actions);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    void change(connect, "Connecting…", "connect_app_server", {
      ip: ip.read() ?? "",
      user: user.read() ?? "",
      port: port.read() ?? "",
      keyPath: key.read() ?? "",
    });
  });

  async function change(
    pressed: HTMLButtonElement,
    busy: string,
    command: string,
    extra: Record<string, unknown> = {},
  ): Promise<void> {
    say("");
    const label = pressed.textContent;
    pressed.textContent = busy;
    connect.disabled = check.disabled = disconnect.disabled = true;
    try {
      const next = await invoke<AppView>(command, { id: app.id, ...extra });
      painted = ""; // the fields show what was saved
      if (shown === app.id) paint(next);
    } catch (error) {
      logError("server", error);
      pressed.textContent = label;
      say(String(error));
    } finally {
      connect.disabled = check.disabled = disconnect.disabled = false;
    }
  }

  let painted = "";
  paintServer = (server) => {
    connect.textContent = server ? "Save and check" : "Connect";
    check.textContent = "Check again";
    disconnect.textContent = "Disconnect";
    sure = false;
    check.hidden = disconnect.hidden = facts.hidden = !server;
    note.textContent = server && !server.problems.length ? "Connected" : "";
    missing.textContent = server?.problems.join("\n") ?? "";
    setSectionState(section, server ? "done" : "todo"); // a problem on the panel shows as "Needs attention"
    facts.replaceChildren();
    if (server) {
      const rows = [
        ["System", `${server.system}, ${server.processor}`],
        ["Memory", `${server.memory_mb} MB`],
        ["Disk", `${server.disk_gb} GB, ${server.free_gb} GB free`],
        ["Identity", server.fingerprint],
      ];
      for (const [name, value] of rows) {
        const row = facts.insertRow();
        const head = el("th", name);
        head.scope = "row";
        row.append(head);
        row.insertCell().textContent = value;
      }
    }
    // Saving a form elsewhere must not wipe what is being typed here.
    const address = JSON.stringify(server && [server.ip, server.port, server.user]);
    if (address === painted) return;
    painted = address;
    const show = (target: Field, value: string) =>
      target.paint({
        name: "", label: "", type: "text", help: "", placeholder: "", choices: [], required: false,
        value, hasValue: server !== null,
      });
    show(ip, server?.ip ?? "");
    show(user, server?.user ?? "");
    show(port, server ? String(server.port) : "");
    show(key, "");
  };
  section.append(
    el(
      "p",
      "Any Linux server you can sign in to with SSH, from any provider. " +
        `This app needs ${app.memoryMb} MB of memory${disk}, with ports ${app.ports.join(", ")} free.`,
    ),
    el("p", "Connecting only looks at the server. Nothing there is changed.", "hint"),
    facts,
    form,
  );
  paintServer(app.server);
  return section;
}

function runPanel(step: StepView): HTMLElement {
  const { section } = panel(step.title);
  if (step.after.length) section.append(el("p", `Comes after: ${step.after.join(", ")}.`, "hint"));
  section.append(
    el("p", "Your AI agent will do this step on the server. This version of Buho cannot run it yet.", "callout"),
    el("label", "What the project asks for"),
    el("p", step.text, "app-instructions"),
  );
  setSectionState(section, "info");
  return section;
}

type Field = { node: HTMLElement; read: () => string | null; paint: (input: InputView) => void };

/** `read` gives null when a saved secret should stay as it is. */
function field(stepId: string, first: InputView, problem: (text: string) => void): Field {
  const node = el("div", "", "field");
  const id = `added-${stepId}-${first.name}`;
  const label = el("label", first.required ? `${first.label} *` : first.label);
  label.htmlFor = id;
  const saved = el("p", "", "hint");
  let field: Field;
  if (first.type === "secretFile") {
    let path = "";
    const pick = button("Choose file", () => {
      void open({ multiple: false, directory: false, title: first.label })
        .then((chosen) => {
          if (typeof chosen !== "string") return;
          path = chosen;
          saved.textContent = `Chosen: ${chosen.split(/[\\/]/).pop() ?? chosen}. Save to use it.`;
        })
        .catch((error: unknown) => {
          logError("choose a file", error);
          problem(String(error));
        });
    });
    label.removeAttribute("for");
    pick.setAttribute("aria-label", `Choose file: ${first.label}`);
    node.append(label, saved, pick);
    field = {
      node,
      read: () => path || null,
      paint: (input) => {
        path = "";
        saved.textContent = input.hasValue ? "Saved. Choose another file to replace it." : "No file yet.";
      },
    };
  } else if (first.type === "boolean") {
    const input = el("input");
    input.type = "checkbox";
    input.id = id;
    label.className = "check";
    label.prepend(input);
    node.append(label);
    field = { node, read: () => String(input.checked), paint: (next) => (input.checked = next.value === "true") };
  } else if (first.type === "choice") {
    const input = el("select");
    input.id = id;
    input.append(new Option("Choose one", ""), ...first.choices.map((choice) => new Option(choice, choice)));
    node.append(label, input);
    field = { node, read: () => input.value, paint: (next) => (input.value = next.value) };
  } else {
    const input = el("input");
    const secret = first.type === "secret";
    input.id = id;
    input.type = secret ? "password" : first.type === "email" ? "email" : "text";
    input.inputMode = first.type === "number" ? "decimal" : "";
    input.autocomplete = secret ? "new-password" : "off";
    input.spellcheck = false;
    input.placeholder = first.placeholder;
    node.append(label, input);
    if (secret) node.append(saved);
    field = {
      node,
      read: () => (secret && !input.value ? null : input.value),
      paint: (next) => {
        input.value = next.value;
        saved.textContent = next.hasValue ? "Saved. Leave empty to keep it." : "";
      },
    };
  }
  if (first.help) node.append(el("p", first.help, "hint"));
  return field;
}

function copyTable(step: StepView): { node: HTMLElement; paint: Painter } {
  const table = el("table", "", "dns");
  const cells = step.copy.map((item) => {
    const row = table.insertRow();
    const head = el("th", item.label);
    head.scope = "row";
    row.append(head);
    const value = row.insertCell();
    const action = row.insertCell();
    return { value, action };
  });
  return {
    node: table,
    paint: (next) =>
      next.copy.forEach((item, index) => {
        const { value, action } = cells[index];
        value.textContent = item.value ?? "Shown once a server is connected";
        action.replaceChildren();
        if (item.value === null) return;
        const text = item.value;
        const copy = button("Copy", () => {
          void navigator.clipboard.writeText(text).then(
            () => (copy.textContent = "Copied"),
            (error: unknown) => logError("copy", error),
          );
        });
        action.append(copy);
      }),
  };
}

function formPanel(appId: string, step: StepView): HTMLElement {
  const { section, note } = panel(step.title);
  const problem = errorLine();
  const redo = errorLine();
  const say = (text: string) => (problem.textContent = text);
  if (step.after.length) section.append(el("p", `Comes after: ${step.after.join(", ")}.`, "hint"));
  if (step.text) section.append(el("p", step.text));
  if (step.links.length) {
    const links = el("div", "", "actions");
    step.links.forEach((label, index) =>
      links.append(
        button(label, () => {
          void invoke("open_app_link", { id: appId, step: step.id, index }).catch((error: unknown) => say(String(error)));
        }),
      ),
    );
    section.append(links);
  }
  const copies = step.copy.length ? copyTable(step) : null;
  if (copies) section.append(copies.node);

  const form = el("form");
  const fields = step.inputs.map((input) => field(step.id, input, say));
  const save = el("button", step.inputs.length ? "Save" : "Mark as done", "primary");
  save.type = "submit";

  let painted = "";
  async function change(command: string, extra: Record<string, unknown>): Promise<void> {
    say("");
    save.disabled = clear.disabled = true;
    try {
      const next = await invoke<AppView>(command, { id: appId, step: step.id, ...extra });
      // Another app may have been opened meanwhile.
      painted = ""; // show what was saved, also when it reads the same as before
      if (shown === appId) paint(next);
    } catch (error) {
      logError(step.title, error);
      say(String(error));
    } finally {
      save.disabled = clear.disabled = false;
    }
  }

  const clear = button("Clear this step", () => void change("clear_app_step", {}));
  const actions = el("div", "", "actions");
  actions.append(save, clear);
  form.append(...fields.map((item) => item.node), redo, problem, actions);
  form.noValidate = true; // Buho checks the answers itself, with the project's rules.
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const answers: Record<string, string> = {};
    step.inputs.forEach((input, index) => {
      const value = fields[index].read();
      if (value !== null) answers[input.name] = value;
    });
    void change("save_app_step", { answers });
  });
  section.append(form);

  const follow: Painter = (next) => {
    copies?.paint(next);
    // Saving another step must not wipe what is being typed here.
    const answers = JSON.stringify([next.inputs, next.state === "open"]);
    if (answers !== painted) next.inputs.forEach((input, index) => fields[index].paint(input));
    painted = answers;
    clear.hidden = next.state === "open";
    redo.textContent = next.state === "redo" ? "A value this step depends on changed. Check it and save again." : "";
    note.textContent = next.state === "waiting" ? "Saved. This version of Buho cannot check it yet." : "";
    setSectionState(
      section,
      next.state === "done" ? "done" : next.state === "waiting" ? "info" : next.optional ? "optional" : "todo",
    );
  };
  painters.set(step.id, follow);
  follow(step);
  return section;
}

function removePanel(appId: string): HTMLElement {
  const { section } = panel("Remove");
  const problem = errorLine();
  let sure = false;
  const remove = button("Remove from Buho", () => {
    if (!sure) {
      sure = true;
      remove.textContent = "Yes, remove it and its saved answers";
      return;
    }
    remove.disabled = true;
    invoke("remove_app", { id: appId }).then(
      () => setRoute({ name: "home" }),
      (error: unknown) => {
        logError("remove app", error);
        problem.textContent = String(error);
        remove.disabled = false;
      },
    );
  });
  section.append(
    el("p", "Deletes this app's answers and secrets from this computer. The project's own files stay as they are."),
    problem,
    remove,
  );
  setSectionState(section, "info");
  return section;
}

function header(title: string, summary: string): HTMLElement {
  const node = el("header");
  node.append(el("p", "Setup", "eyebrow"), el("h1", title), el("p", summary));
  return node;
}

async function show(appId: string): Promise<void> {
  shown = appId;
  painters = new Map();
  paintServer = () => undefined;
  view.replaceChildren();
  const main = el("main", "", "setup");
  try {
    const app = await invoke<AppView>("added_app", { id: appId });
    if (shown !== appId) return;
    main.append(header(app.name, app.summary), serverPanel(app));
    for (const step of app.steps) main.append(step.kind === "form" ? formPanel(app.id, step) : runPanel(step));
  } catch (error) {
    if (shown !== appId) return;
    logError("open app", error);
    const { section } = panel("This app cannot be opened");
    section.append(el("p", String(error), "error app-instructions"));
    main.append(header(appId, ""), section);
  }
  main.append(removePanel(appId));
  view.replaceChildren(main);
  mountSections(view);
}

export function mountAddedApp(): void {
  subscribe((route) => {
    const id = route.name === "setup" ? addedAppId(route.instanceId) : null;
    if (id === null) {
      // Leaving drops anything typed and not saved, secrets included.
      shown = "";
      view.replaceChildren();
    } else {
      void show(id);
    }
  });
}
