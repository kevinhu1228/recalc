// A board from somewhere else shows without running anything. This asks the
// person whether it may, showing what it would run.

import { boardName, closeOverlay, openOverlay } from "./chrome.js";
import { board } from "./state.js";
import { allowBoard } from "./tauri.js";

/** What the backend says when a held board is asked to run (`HELD`). */
export const isHeldError = (e: unknown) => /hasn't been allowed to run/.test(String(e));

const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

/** The boards asked about by opening them: once a window, not on every redraw. */
const asked = new Set<string>();

/** Ask on opening, once per board. */
export function askOnOpen() {
  if (!board.held || asked.has(board.dir)) return;
  asked.add(board.dir);
  void askToRun();
}

/** The status bar says commands are off for as long as they are; clicking it asks. */
export function initHeld() {
  const b = document.getElementById("status-held") as HTMLButtonElement;
  b.title = "Nothing runs on this board until you let it. Click to see what it would run";
  b.onclick = () => void askToRun();
  board.onChange(() => {
    b.hidden = !board.held;
  });
}

/** Ask whether the open board may run. True once it may. */
export function askToRun(): Promise<boolean> {
  const held = board.held;
  if (!held) return Promise.resolve(true);
  const dir = board.dir;
  asked.add(dir);
  return new Promise((resolve) => {
    const intro = document.createElement("div");
    intro.className = "welcome-intro";
    intro.textContent =
      "This board wasn't made on this computer, or it's been moved since. Its cells can run commands with your permissions, like any program you download, so nothing runs until you say so. You can look around first.";
    const list = document.createElement("div");
    list.className = "held-list";
    const line = (where: string, what: string) => {
      const row = document.createElement("div");
      const w = document.createElement("span");
      w.className = "where";
      w.textContent = where;
      const c = document.createElement("code");
      c.textContent = what;
      row.append(w, c);
      list.appendChild(row);
    };
    // Every one of them, scrolling: the one that matters may be the last.
    for (const c of held.commands) line(c.name, c.source);
    for (const p of held.programs) line("Settings", p);
    for (const c of held.actions) line(c.name, c.source);
    const says = [
      held.commands.length ? `${plural(held.commands.length, "command")} that can run on ${held.commands.length === 1 ? "its" : "their"} own` : "",
      held.actions.length ? `${plural(held.actions.length, "action")} that you'd run` : "",
      held.agents ? `${plural(held.agents, "agent cell")} that you'd run` : "",
      held.programs.length ? plural(held.programs.length, "setting that changes what runs", "settings that change what runs") : "",
    ].filter(Boolean);
    const sum = document.createElement("div");
    sum.className = "welcome-intro";
    sum.textContent = `It has ${says.length > 1 ? `${says.slice(0, -1).join(", ")} and ` : ""}${says[says.length - 1]}.`;
    const acts = document.createElement("div");
    acts.className = "acts modal-acts";
    const button = (label: string, cls: string) => {
      const b = document.createElement("button");
      b.className = cls;
      b.textContent = label;
      acts.appendChild(b);
      return b;
    };
    let done = false;
    const finish = (v: boolean) => {
      if (done) return;
      done = true;
      watch.disconnect();
      resolve(v);
    };
    const later = button("Just Look", "act primary");
    later.onclick = () => closeOverlay();
    button("Let It Run", "act").onclick = () => {
      // Another board opened behind the question: this answer isn't about it.
      if (board.dir !== dir) return closeOverlay();
      void allowBoard().then(
        () => {
          finish(true);
          closeOverlay();
        },
        (e) => (sum.textContent = String(e)),
      );
    };
    const watch = new MutationObserver(() => {
      if (document.getElementById("overlay")!.hidden || !acts.isConnected) finish(false);
    });
    watch.observe(document.getElementById("overlay")!, { attributes: true, childList: true });
    openOverlay(`Let \u201c${boardName()}\u201d run commands?`, intro, sum, ...(list.childElementCount ? [list] : []), acts);
    queueMicrotask(() => later.focus());
  });
}
