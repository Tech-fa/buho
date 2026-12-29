// Turns a setup page (main.setup with section.panel children) into a sidebar of steps plus one
// section at a time. The page's own code keeps working as before: it hides a panel that does not
// apply (hidden) and says how far it is with data-state on the panel. Everything here follows those
// attributes, so the setup modules never call into this file after mounting.
//
// data-state: done | todo | optional | info (no mark). A panel showing an error turns "problem".
// data-locked="…": a hidden panel stays listed, greyed, with this text, instead of disappearing.
// data-stay: finishing this step does not move on, because there is more to do on it (a test email).
// data-nav-title="…": a shorter name for the sidebar than the panel's h2.

export type SectionState = "done" | "todo" | "optional" | "info";

type Step = {
  panel: HTMLElement;
  item: HTMLLIElement;
  button: HTMLButtonElement;
  mark: HTMLSpanElement;
  note: HTMLSpanElement;
  state: string;
};

const NOTES: Record<string, string> = {
  done: "Done",
  todo: "To do",
  optional: "Optional",
  problem: "Needs attention",
  info: "",
};

const MARKS: Record<string, string> = {
  done: "✓",
  todo: "",
  optional: "",
  problem: "!",
  info: "",
};

export function setSectionState(panel: HTMLElement | null, state: SectionState): void {
  if (panel && panel.dataset.state !== state) panel.dataset.state = state;
}

export function mountSections(view: HTMLElement): void {
  const main = view.querySelector<HTMLElement>("main.setup");
  if (!main || main.parentElement?.classList.contains("setup-scroll")) return;

  const layout = document.createElement("div");
  layout.className = "setup-layout";
  const nav = document.createElement("nav");
  nav.className = "setup-nav";
  nav.setAttribute("aria-label", "Setup steps");
  const heading = document.createElement("p");
  heading.className = "eyebrow";
  heading.textContent = "Steps";
  const list = document.createElement("ol");
  nav.append(heading, list);
  const scroll = document.createElement("div");
  scroll.className = "setup-scroll";
  main.replaceWith(layout);
  scroll.append(main);
  layout.append(nav, scroll);

  const steps: Step[] = [...main.querySelectorAll<HTMLElement>(":scope > section.panel")].map((panel, index) => {
    if (!panel.id) panel.id = `${view.id}-section-${index}`;
    const item = document.createElement("li");
    const button = document.createElement("button");
    button.type = "button";
    const mark = document.createElement("span");
    mark.className = "step-mark";
    mark.setAttribute("aria-hidden", "true");
    const words = document.createElement("span");
    words.className = "step-words";
    const title = document.createElement("span");
    title.className = "step-title";
    title.textContent = panel.dataset.navTitle ?? panel.querySelector("h2")?.textContent?.trim() ?? `Step ${index + 1}`;
    const note = document.createElement("span");
    note.className = "step-note";
    words.append(title, note);
    button.append(mark, words);
    item.append(button);
    list.append(item);
    const step: Step = { panel, item, button, mark, note, state: "" };
    button.addEventListener("click", () => {
      chosenByUser = true;
      select(step, true);
    });
    return step;
  });

  let selected: Step | null = null;
  let chosenByUser = false;

  const available = (step: Step) => !step.panel.hidden;
  const listed = (step: Step) => available(step) || step.panel.dataset.locked !== undefined;

  function stateOf(step: Step): string {
    const panel = step.panel;
    const banner = panel.querySelector<HTMLElement>(".error-banner:not([hidden])");
    const line = [...panel.querySelectorAll<HTMLElement>("p.error")].some(
      (p) => p.textContent?.trim() && !p.closest("[hidden]"),
    );
    if (banner || line) return "problem";
    return panel.dataset.state ?? "info";
  }

  function select(step: Step, scrollUp: boolean): void {
    selected = step;
    for (const other of steps) {
      other.panel.classList.toggle("section-off", other !== step);
      other.button.classList.toggle("current", other === step);
      if (other === step) other.button.setAttribute("aria-current", "step");
      else other.button.removeAttribute("aria-current");
    }
    if (scrollUp) scroll.scrollTop = 0;
  }

  /** The first listed step that still needs something; else the first one there is. */
  function firstOpen(from = 0): Step | undefined {
    const rest = steps.slice(from).filter(available);
    return rest.find((s) => s.state === "todo" || s.state === "problem") ?? rest.find((s) => s.state !== "done");
  }

  function refresh(): void {
    for (const step of steps) {
      const before = step.state;
      step.state = stateOf(step);
      const isListed = listed(step);
      const locked = isListed && !available(step);
      step.item.hidden = !isListed;
      step.button.disabled = locked;
      step.item.className = locked ? "locked" : step.state;
      step.mark.textContent = locked ? "" : (MARKS[step.state] ?? "");
      step.note.textContent = locked ? (step.panel.dataset.locked ?? "") : (NOTES[step.state] ?? "");
      // Finishing the step on screen moves on to the next one that still needs something.
      if (step === selected && before && before !== "done" && step.state === "done" && step.panel.dataset.stay === undefined) {
        const next = firstOpen(steps.indexOf(step) + 1);
        if (next) {
          select(next, true);
          continue;
        }
      }
    }
    if (!selected || !available(selected)) {
      const fallback = firstOpen() ?? steps.find(available);
      if (fallback) select(fallback, true);
    } else if (!chosenByUser && selected.state !== "todo" && selected.state !== "problem") {
      // Until someone picks a step, open on the first one that needs doing (not merely optional).
      const open = firstOpen();
      if (open && open !== selected && (open.state === "todo" || open.state === "problem")) select(open, true);
    }
  }

  let queued = false;
  const observer = new MutationObserver(() => {
    if (queued) return;
    queued = true;
    requestAnimationFrame(() => {
      queued = false;
      refresh();
    });
  });
  for (const step of steps) {
    observer.observe(step.panel, {
      attributes: true,
      attributeFilter: ["hidden", "data-state"],
      subtree: true,
      childList: true,
      characterData: true,
    });
  }
  refresh();
}
