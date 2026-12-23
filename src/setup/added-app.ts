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
  steps: StepView[];
};

/** Follows a newer view of the same step, without losing the section that is open. */
type Painter = (step: StepView) => void;

const view = document.querySelector("#view-added-app") as HTMLElement;
let painters = new Map<string, Painter>();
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
  for (const step of app.steps) painters.get(step.id)?.(step);
}

function serverPanel(app: AppView): HTMLElement {
  const { section } = panel("Server");
  const disk = app.diskGb ? ` and ${app.diskGb} GB of disk` : "";
  section.append(
    el("p", `This app needs ${app.memoryMb} MB of memory${disk}, with ports ${app.ports.join(", ")} free.`),
    el("p", "This version of Buho cannot connect a server to an added app yet. You can fill in the forms now.", "callout"),
  );
  setSectionState(section, "info");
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
        value.textContent = item.value ?? "Shown once the app has a server";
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
    note.textContent = next.state === "waiting" ? "Saved. Buho finishes this once the app has a server." : "";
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
