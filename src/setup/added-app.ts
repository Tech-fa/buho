// The page of an app added from a project's buho folder. Everything on it comes from that file, which somebody
// else wrote: it is only ever put on the page as text.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { open } from "@tauri-apps/plugin-dialog";
import { addedAppId } from "../contracts/catalog";
import { setRoute, subscribe } from "../chrome/router";
import { logError } from "../log";
import { lineDiff } from "./line-diff";
import { mountSections, setSectionState, type SectionState } from "./sections";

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
  state: "open" | "waiting" | "done" | "redo";
  blocked: string;
  script: ScriptView | null;
  run: RunView | null;
  checks: string[];
  check_results: CheckResult[];
};

type CheckResult = { check: string; passed: boolean | null; detail: string };

type ScriptView = {
  version: number;
  hash: string;
  summary: string;
  text: string;
  approved: boolean;
  previous: string | null;
  secrets: string[];
};

type RunState =
  | "waiting_for_approval"
  | "running"
  | "checking"
  | "undoing"
  | "waiting_for_confirmation"
  | "succeeded"
  | "failed"
  | "stopped"
  | "declined";

type RunView = {
  id: string;
  version: number;
  state: RunState;
  message: string;
  checks: CheckResult[];
  stopping: boolean;
  log: string;
};

type Variable = { name: string; secret: boolean; value: string; replaced: boolean };

type Connection = { url: string; token: string; problem: string };

type AppView = {
  id: string;
  name: string;
  summary: string;
  memoryMb: number;
  diskGb: number | null;
  ports: number[];
  server: ServerView | null;
  settingsChanged: boolean;
  variables: Variable[];
  passwords: [string, string][];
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
let paintVariables: (variables: Variable[]) => void = () => undefined;
let paintNotes: (app: AppView) => void = () => undefined;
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
  paintVariables(app.variables);
  paintNotes(app);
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

function copyButton(label: string, text: () => string): HTMLButtonElement {
  const node = button(label, () => {
    void navigator.clipboard.writeText(text()).then(
      () => {
        node.textContent = "Copied";
        window.setTimeout(() => (node.textContent = label), 1500);
      },
      (error: unknown) => logError("copy", error),
    );
  });
  return node;
}

function checkList(results: CheckResult[]): HTMLElement[] {
  return results.map((result) => {
    const mark = result.passed === null ? "?" : result.passed ? "✓" : "✗";
    const line = el("li", `${mark} ${result.check}${result.detail ? `: ${result.detail}` : ""}`);
    if (result.passed === false) line.className = "check-failed";
    return line;
  });
}

function agentPanel(app: AppView): HTMLElement {
  const { section } = panel("Your agent");
  const problem = errorLine();
  const holder = el("div");
  const draw = (connection: Connection): void => {
    problem.textContent = connection.problem;
    const command =
      `claude mcp add --transport http buho ${connection.url} ` + `--header "Authorization: Bearer ${connection.token}"`;
    const config = JSON.stringify(
      { mcpServers: { buho: { url: connection.url, headers: { Authorization: `Bearer ${connection.token}` } } } },
      null,
      2,
    );
    let sure = false;
    const replace = button("Replace the token", () => {
      if (!sure) {
        sure = true;
        replace.textContent = "Yes, and connect my agents again";
        return;
      }
      void load("replace_agent_token");
    });
    const actions = el("div", "", "actions");
    actions.append(
      copyButton("Copy for Claude Code", () => command),
      copyButton("Copy for Cursor (mcp.json)", () => config),
      replace,
    );
    const ask = `Set up ${app.name} with Buho: read the app "${app.id}" with get_app, then do its run steps in order.`;
    holder.replaceChildren(
      el("p", "1. Connect your agent to Buho. Run the copied command in a terminal, or add the copied text to mcp.json."),
      actions,
      el("p", "The copied text has a token. Whoever has it can suggest scripts and read output, but cannot approve.", "hint"),
      el("p", "2. Tell your agent:"),
      el("p", ask, "callout app-instructions"),
      copyButton("Copy this message", () => ask),
      el("p", "3. Approve its scripts here. Nothing runs on your server before that.", "app-last"),
    );
  };
  async function load(command: string): Promise<void> {
    try {
      draw(await invoke<Connection>(command));
    } catch (error) {
      logError("agent connection", error);
      problem.textContent = String(error);
    }
  }
  section.append(
    el("p", "An AI agent writes the scripts for this app. It never gets your secrets or a connection to the server."),
    holder,
    problem,
  );
  setSectionState(section, "info");
  void load("agent_connection");
  return section;
}

function scriptText(script: ScriptView): HTMLElement {
  const box = el("pre", "", "app-output app-script");
  box.tabIndex = 0;
  if (script.previous === null) {
    box.textContent = script.text;
    return box;
  }
  for (const line of lineDiff(script.previous, script.text)) {
    const mark = line.kind === "added" ? "+ " : line.kind === "removed" ? "- " : "  ";
    box.append(el("span", `${mark}${line.text}\n`, `diff-${line.kind}`));
  }
  return box;
}

const RUN_TEXT: Record<RunState, string> = {
  waiting_for_approval: "Your agent asks to run this script. Read it first.",
  running: "Running on your server. You can close Buho; it goes on.",
  checking: "The script ended. Checking that it worked…",
  undoing: "HTTPS did not work. Putting the previous settings back…",
  waiting_for_confirmation: "It worked so far. Please answer the question below.",
  succeeded: "Done.",
  failed: "It did not work. Your agent can read the output and fix the script.",
  stopped: "Stopped.",
  declined: "You said no to this one.",
};

function runPanel(appId: string, step: StepView): HTMLElement {
  const { section, note } = panel(step.title);
  const problem = errorLine();
  const failed = errorLine();
  const holder = el("div");
  const status = el("p", "", "app-status");
  const results = el("ul", "", "app-checks");
  const output = el("pre", "", "app-output");
  output.tabIndex = 0;
  const script = el("div");
  const run = button("", () => void act("start_app_step", { step: step.id, hash: shownHash }), "primary");
  const decline = button("Say no", () => {
    if (reason.hidden) {
      reason.hidden = false;
      reason.focus();
      decline.textContent = "Send no";
    } else {
      void act("decline_app_step", { step: step.id, reason: reason.value });
    }
  });
  const reason = el("textarea");
  reason.placeholder = "What should your agent change? (optional)";
  reason.setAttribute("aria-label", "What should your agent change?");
  let runId = "";
  const stop = button("Stop", () => void act("stop_app_step", { run: runId }));
  const yes = button("Yes", () => void act("confirm_app_step", { step: step.id, yes: true }), "primary");
  const no = button("No", () => void act("confirm_app_step", { step: step.id, yes: false }));
  const buttons = [run, decline, stop, yes, no];
  const actions = el("div", "", "actions");
  actions.append(...buttons);

  /** The script on the page. A yes is for exactly this one. */
  let shownHash = "";
  let unread = false;
  let busy = false;
  const enable = (): void => {
    for (const item of buttons) item.disabled = busy;
    run.disabled = busy || unread;
  };

  async function act(command: string, extra: Record<string, unknown>): Promise<void> {
    // Busy from the click on: a finished step would make the page move on before Buho answers.
    const before = section.dataset.state as SectionState;
    setSectionState(section, "info");
    problem.textContent = "";
    busy = true;
    enable();
    try {
      const next = await invoke<AppView>(command, { id: appId, ...extra });
      if (shown === appId) paint(next);
    } catch (error) {
      logError(step.title, error);
      problem.textContent = String(error);
      setSectionState(section, before);
    } finally {
      busy = false;
      enable();
    }
  }

  const list = el("ul");
  list.append(...step.checks.map((check) => el("li", check)));
  const about = el("details");
  about.append(
    el("summary", "What the project asks for"),
    el("p", step.text, "app-instructions"),
    el("p", "Buho checks afterwards:"),
    list,
  );
  if (step.after.length) section.append(el("p", `Comes after: ${step.after.join(", ")}.`, "hint"));
  holder.append(status, failed, results, output, script, reason, problem, actions);
  section.append(about, holder);

  let runShown = "";
  let scriptDrawn = "";
  const follow: Painter = (next) => {
    const state = next.run?.state;
    const waiting = state === "waiting_for_approval";
    const active = state === "running" || state === "checking" || state === "undoing";
    runId = next.run?.id ?? "";
    note.textContent = next.state === "done" && (!state || state === "succeeded") ? "Done" : "";
    const about = state && next.run?.stopping && active && state !== "undoing" ? "Stopping…" : state ? RUN_TEXT[state] : "";
    const missing = next.script ? "" : "No script yet. Your agent writes it: see \"Your agent\".";
    status.textContent = next.blocked || about || missing || "Ready to run.";
    failed.textContent = state === "failed" ? (next.run?.message ?? "") : "";
    if (state !== "failed" && next.run?.message) status.textContent += ` ${next.run.message}`;
    results.replaceChildren(...checkList(next.run?.checks ?? []));
    const log = next.run?.log ?? "";
    if (output.textContent !== log) {
      const following = output.scrollTop + output.clientHeight >= output.scrollHeight - 20;
      output.textContent = log;
      if (following) output.scrollTop = output.scrollHeight;
    }
    output.hidden = !log;

    const drawn = `${next.script?.hash ?? ""} ${next.script?.approved ?? false}`;
    if (drawn !== scriptDrawn) {
      scriptDrawn = drawn;
      const before = shownHash;
      shownHash = next.script?.hash ?? "";
      script.replaceChildren();
      if (next.script) {
        const title = next.script.previous === null ? "Script" : "Script, with what changed since the one you approved";
        script.append(el("h3", `${title} (version ${next.script.version})`));
        // The agent's words, not Buho's.
        if (next.script.summary) script.append(el("p", `Your agent says: ${next.script.summary}`));
        const names = next.script.secrets.join(", ");
        script.append(el("p", names ? `It names these secrets: ${names}.` : "It names no secrets.", "hint"));
        script.append(scriptText(next.script));
      }
      if (before && shownHash && before !== shownHash) {
        // It changed under the pointer: leave time to see that before a click counts.
        unread = true;
        const changed = shownHash;
        problem.textContent = "The script just changed. Read it again.";
        window.setTimeout(() => {
          if (shownHash !== changed) return;
          unread = false;
          enable();
        }, 2000);
      }
    }
    run.hidden = !next.script || next.blocked !== "" || active || state === "waiting_for_confirmation";
    run.textContent = next.script?.approved ? (next.state === "done" ? "Run again" : "Run") : "Approve and run";
    decline.hidden = !waiting;
    if (!waiting || runShown !== runId) {
      reason.hidden = true;
      reason.value = "";
      decline.textContent = "Say no";
    }
    runShown = runId;
    stop.hidden = !active || state === "undoing" || next.run?.stopping === true;
    yes.hidden = no.hidden = state !== "waiting_for_confirmation";
    enable();
    // Running a finished step again is not finished until that run is: the page moves on from finished steps.
    const settled = !state || state === "succeeded";
    const needed = waiting || state === "waiting_for_confirmation" || (!next.optional && !next.blocked);
    if (next.state === "done" && settled) setSectionState(section, "done");
    else if (active) setSectionState(section, "info");
    else setSectionState(section, needed ? "todo" : next.optional ? "optional" : "info");
  };
  painters.set(step.id, follow);
  follow(step);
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

  const results = el("ul", "", "app-checks");
  const check = button("Check now", () => void change("check_app_step", {}));
  const yes = button("Yes, that is right", () => void change("confirm_app_step", { yes: true }));

  let painted = "";
  async function change(command: string, extra: Record<string, unknown>): Promise<void> {
    say("");
    save.disabled = clear.disabled = check.disabled = yes.disabled = true;
    if (command === "check_app_step") check.textContent = "Checking…";
    try {
      const next = await invoke<AppView>(command, { id: appId, step: step.id, ...extra });
      // Another app may have been opened meanwhile.
      // Show what was saved, also when it reads the same as before. A check saves nothing.
      if (command === "save_app_step" || command === "clear_app_step") painted = "";
      if (shown === appId) paint(next);
    } catch (error) {
      logError(step.title, error);
      say(String(error));
    } finally {
      save.disabled = clear.disabled = check.disabled = yes.disabled = false;
      check.textContent = "Check now";
    }
  }

  const clear = button("Clear this step", () => void change("clear_app_step", {}));
  const actions = el("div", "", "actions");
  actions.append(save, check, yes, clear);
  form.append(...fields.map((item) => item.node), redo, results, problem, actions);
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
    results.replaceChildren(...checkList(next.check_results));
    check.hidden = !next.checks.length || next.state === "open";
    yes.hidden = !next.check_results.some((result) => result.passed === null);
    const waits = next.copy.some((item) => item.value === null) ? "Saved. Connect a server to finish it." : "Saved, not checked yet.";
    note.textContent = next.state === "waiting" ? waits : "";
    setSectionState(
      section,
      next.state === "done" ? "done" : next.optional ? "optional" : "todo",
    );
  };
  painters.set(step.id, follow);
  follow(step);
  return section;
}

function variablesPanel(app: AppView): HTMLElement {
  const { section } = panel("Variables");
  section.classList.add("app-variables");
  const problem = errorLine();
  const table = el("table", "", "dns");
  const name = el("input");
  const value = el("input");
  const secret = el("input");
  name.id = "added-variable-name";
  name.placeholder = "RESEND_API_KEY";
  value.id = "added-variable-value";
  secret.id = "added-variable-secret";
  secret.type = "checkbox";
  name.autocomplete = "off";
  value.autocomplete = "new-password";
  name.spellcheck = value.spellcheck = false;
  const nameLabel = el("label", "Name");
  nameLabel.htmlFor = name.id;
  const valueLabel = el("label", "Value");
  valueLabel.htmlFor = value.id;
  const secretLabel = el("label", "", "check");
  secretLabel.append(secret, "Secret: never shown again, and hidden in script output");
  const showType = () => (value.type = secret.checked ? "password" : "text");
  secret.addEventListener("change", showType);
  const reset = (): void => {
    name.value = value.value = value.placeholder = "";
    secret.checked = true;
    showType();
  };
  const save = el("button", "Save variable", "primary");
  save.type = "submit";

  async function change(command: string, extra: Record<string, unknown>): Promise<boolean> {
    problem.textContent = "";
    save.disabled = true;
    try {
      const next = await invoke<AppView>(command, { id: app.id, ...extra });
      if (shown === app.id) paint(next);
      return true;
    } catch (error) {
      logError("variables", error);
      problem.textContent = String(error);
      return false;
    } finally {
      save.disabled = false;
    }
  }

  const form = el("form");
  const actions = el("div", "", "actions");
  actions.append(save);
  form.append(nameLabel, name, valueLabel, value, secretLabel, problem, actions);
  form.addEventListener("submit", (event) => {
    event.preventDefault();
    const extra = { name: name.value, value: value.value, secret: secret.checked };
    void change("set_app_variable", extra).then((saved) => {
      if (saved) reset();
    });
  });

  paintVariables = (variables) => {
    table.hidden = !variables.length;
    table.replaceChildren();
    for (const item of variables) {
      const row = table.insertRow();
      const head = el("td", item.name);
      const shownValue = item.replaced ? "The project sets this now" : item.secret ? "Secret, saved" : item.value || "(empty)";
      const tools = el("div", "", "actions app-row-actions");
      if (!item.replaced) {
        const edit = button("Change", () => {
          name.value = item.name;
          secret.checked = item.secret;
          showType();
          value.value = item.value;
          value.placeholder = item.secret ? "Leave empty to keep it" : "";
          value.focus();
        });
        edit.setAttribute("aria-label", `Change ${item.name}`);
        tools.append(edit);
      }
      let sure = false;
      const remove = button("Remove", () => {
        if (sure) {
          void change("remove_app_variable", { name: item.name });
        } else {
          sure = true;
          remove.textContent = "Yes, remove";
          remove.setAttribute("aria-label", `Yes, remove ${item.name}`);
        }
      });
      remove.setAttribute("aria-label", `Remove ${item.name}`);
      tools.append(remove);
      row.append(head);
      row.insertCell().textContent = shownValue;
      row.insertCell().append(tools);
    }
  };
  reset();
  paintVariables(app.variables);
  section.append(
    el("p", "Extra environment variables for this app, besides those its project already sets."),
    el(
      "p",
      "They go into the app's .env the next time a script runs. The app sees them when its docker-compose.yml passes " +
        "the file on (env_file: .env).",
      "hint",
    ),
    table,
    form,
  );
  setSectionState(section, "info");
  return section;
}

function projectPanel(appId: string): HTMLElement {
  const { section } = panel("Project file");
  const problem = errorLine();
  const holder = el("div");
  const choose = button("Choose the newer folder", () => {
    problem.textContent = "";
    holder.replaceChildren();
    void look().catch((error: unknown) => {
      logError("app update", error);
      problem.textContent = String(error);
    });
  });
  async function look(): Promise<void> {
    const path = await open({ directory: true, multiple: false, title: "Choose the project's buho folder" });
    if (typeof path !== "string") return;
    const update = await invoke<{ digest: string; changes: string[] }>("preview_app_update", { id: appId, path });
    if (!update.changes.length) {
      holder.replaceChildren(el("p", "Nothing changed: Buho already has this one.", "callout"));
      return;
    }
    const list = el("ul");
    list.append(...update.changes.map((change) => el("li", change)));
    const apply = button(
      "Use the newer files",
      () => {
        apply.disabled = true;
        invoke("update_app_files", { id: appId, path, digest: update.digest }).then(
          () => (shown === appId ? show(appId) : undefined),
          (error: unknown) => {
            logError("app update", error);
            problem.textContent = String(error);
            holder.replaceChildren();
          },
        );
      },
      "primary",
    );
    holder.replaceChildren(
      el("p", "What is different:"),
      list,
      el("p", "Answers to removed questions are deleted. Scripts need your approval again.", "hint"),
      apply,
    );
  }
  section.append(
    el("p", "When the project's buho.json or its files changed, load them here. Your answers, secrets and server stay."),
    choose,
    problem,
    holder,
  );
  setSectionState(section, "info");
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

/** What concerns the whole app: changed settings, and passwords Buho made. */
function notes(app: AppView): HTMLElement {
  const box = el("div");
  const changed = el(
    "p",
    "You changed settings after they were last sent to the server. Run the install step again to use them.",
    "callout warning",
  );
  const passwords = el("div");
  let painted = "";
  paintNotes = (next) => {
    changed.hidden = !next.settingsChanged;
    const names = JSON.stringify(next.passwords);
    if (names === painted) return;
    painted = names;
    passwords.replaceChildren(
      ...next.passwords.map(([name, purpose]) => {
        const line = el("div", "", "callout app-password");
        const value = el("code");
        const show = button("Show", () => {
          if (value.textContent) {
            value.textContent = "";
            show.textContent = "Show";
            return;
          }
          invoke<string>("app_password", { id: app.id, name }).then(
            (password) => {
              value.textContent = password;
              show.textContent = "Hide";
            },
            (error: unknown) => logError("show a password", error),
          );
        });
        line.append(el("span", `${purpose}: `), value, show);
        return line;
      }),
    );
  };
  box.append(changed, passwords);
  paintNotes(app);
  return box;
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
  paintVariables = () => undefined;
  paintNotes = () => undefined;
  view.replaceChildren();
  const main = el("main", "", "setup");
  try {
    const app = await invoke<AppView>("added_app", { id: appId });
    if (shown !== appId) return;
    main.append(header(app.name, app.summary), notes(app), serverPanel(app), agentPanel(app));
    for (const step of app.steps) main.append(step.kind === "form" ? formPanel(app.id, step) : runPanel(app.id, step));
    main.append(variablesPanel(app));
  } catch (error) {
    if (shown !== appId) return;
    logError("open app", error);
    const { section } = panel("This app cannot be opened");
    section.append(el("p", String(error), "error app-instructions"));
    main.append(header(appId, ""), section);
  }
  if (main.querySelector(".app-variables")) main.append(projectPanel(appId));
  main.append(removePanel(appId));
  view.replaceChildren(main);
  mountSections(view);
}

async function refresh(): Promise<void> {
  const id = shown;
  if (!id) return;
  try {
    const app = await invoke<AppView>("added_app", { id });
    if (shown === id) paint(app);
  } catch (error) {
    logError("read app", error);
  }
}

export function mountAddedApp(): void {
  // Output comes in many small pieces: one look for all of those in a moment.
  let timer = 0;
  void listen<string>("app-changed", (event) => {
    if (event.payload !== shown || timer) return;
    timer = window.setTimeout(() => {
      timer = 0;
      void refresh();
    }, 250);
  }).catch((error: unknown) => logError("app changes", error));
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
