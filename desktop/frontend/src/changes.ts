// Answers a refresh changed: the old one beside the new one, to keep or put back.

import * as api from "./tauri.js";
import { a1Coord } from "./a1.js";
import { board } from "./state.js";
import type { Cell, Cite } from "./types.js";

export interface Piece {
  text: string;
  kind: "same" | "old" | "new";
}

/** Past this many words a side, the two answers are shown whole, not compared. */
const MAX_WORDS = 600;

/** The two texts as one run of words, with what went and what came marked; null
 * when too little is shared for that to read well. */
export function wordDiff(was: string, now: string): Piece[] | null {
  const split = (s: string) => s.trim().match(/\s+|[^\s]+/g) ?? [];
  const a = split(was);
  const b = split(now);
  if (a.length > MAX_WORDS || b.length > MAX_WORDS) return null;
  // Longest common run of words, from the end.
  const lcs: number[][] = Array.from({ length: a.length + 1 }, () => new Array<number>(b.length + 1).fill(0));
  for (let i = a.length - 1; i >= 0; i--) {
    for (let j = b.length - 1; j >= 0; j--) lcs[i][j] = a[i] === b[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
  }
  const out: Piece[] = [];
  const add = (text: string, kind: Piece["kind"]) => {
    const last = out[out.length - 1];
    if (last?.kind === kind) last.text += text;
    else out.push({ text, kind });
  };
  let i = 0;
  let j = 0;
  let shared = 0;
  while (i < a.length || j < b.length) {
    if (i < a.length && j < b.length && a[i] === b[j]) {
      if (a[i].trim()) shared++;
      add(a[i], "same");
      i++;
      j++;
    } else if (j >= b.length || (i < a.length && lcs[i + 1][j] >= lcs[i][j + 1])) add(a[i++], "old");
    else add(b[j++], "new");
  }
  const words = (p: string[]) => p.filter((w) => w.trim()).length;
  return shared * 2 < Math.max(words(a), words(b)) ? null : out;
}

/** Cells holding a change nobody has decided on, in reading order. */
export function changed(): Cell[] {
  const at = (c: Cell) => {
    const co = a1Coord(c.name);
    return co ? co[1] * 100_000 + co[0] : -1;
  };
  return board
    .everywhere()
    .filter((c) => c.before && !c.refreshing)
    .sort((x, y) => at(x) - at(y));
}

export interface Counts {
  running: number;
  unchanged: number;
  changed: number;
  held: number;
  failed: number;
  stopped: number;
}

export function counts(): Counts | null {
  if (!board.refresh) return null;
  const c: Counts = { running: 0, unchanged: 0, changed: 0, held: 0, failed: 0, stopped: 0 };
  for (const o of Object.values(board.refresh.cells)) c[o]++;
  return c;
}

/** "3 changed, 47 unchanged, 1 failed". What's changed is counted on the board,
 * so it falls as changes are decided. */
export function summary(): string {
  const c = counts();
  const open = changed().length;
  const bits: string[] = [];
  if (open) bits.push(`${open} changed`);
  if (c?.held) bits.push(`${c.held} suggested for verified cells`);
  if (c?.unchanged) bits.push(`${c.unchanged} unchanged`);
  if (c?.failed) bits.push(`${c.failed} failed`);
  if (c?.stopped) bits.push(`${c.stopped} stopped`);
  if (c?.running) bits.push(`${c.running} to go`);
  return bits.join(", ");
}

/** Old and new, with the words that differ marked by strike and underline. */
export function renderChange(cell: Cell): HTMLElement {
  const box = document.createElement("div");
  box.className = "change";
  const was = cell.before!.value;
  const pieces = wordDiff(was, cell.value);
  if (pieces) {
    const line = document.createElement("div");
    line.className = "change-text";
    for (const p of pieces) {
      const el = document.createElement(p.kind === "old" ? "del" : p.kind === "new" ? "ins" : "span");
      el.textContent = p.text;
      line.appendChild(el);
    }
    box.appendChild(line);
  } else {
    box.append(side("Was", was), side("Now", cell.value));
  }
  const old = cell.before!.cite ?? null;
  if ((old?.quote.trim() ?? "") !== (cell.cite?.quote.trim() ?? "") || old?.file !== cell.cite?.file) {
    if (old) box.appendChild(passage("Old passage", old));
    box.appendChild(cell.cite ? passage("New passage", cell.cite) : note("The new answer cites no passage."));
  }
  return box;
}

function side(label: string, text: string): HTMLElement {
  const row = document.createElement("div");
  row.className = "change-side";
  const l = document.createElement("span");
  l.className = "change-label";
  l.textContent = label;
  const t = document.createElement("span");
  t.className = "change-text";
  t.textContent = text.trim() || "(empty)";
  row.append(l, t);
  return row;
}

function passage(label: string, c: Cite): HTMLElement {
  const row = side(label, `“${c.quote.trim()}”`);
  row.classList.add("change-passage");
  row.title = c.where ? `${c.file}, ${c.where}` : c.file;
  if (c.found === false) row.appendChild(note(`Not in ${c.file} now.`));
  return row;
}

function note(text: string): HTMLElement {
  const n = document.createElement("div");
  n.className = "change-note";
  n.textContent = text;
  return n;
}

export const keep = (cells: Cell[]) => api.settleChanges(cells.map((c) => c.name), true);
export const putBack = (cells: Cell[]) => api.settleChanges(cells.map((c) => c.name), false);
