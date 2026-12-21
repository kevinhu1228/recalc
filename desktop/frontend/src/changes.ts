// Answers that changed when run again: what changed, and the old one to put back.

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

/** A cell's sheet (null for the first) and place on it; null for a named cell. */
export function placeOf(name: string): { sheet: string | null; col: number; row: number } | null {
  const full = board.full(name);
  const bang = full.lastIndexOf("!");
  const co = a1Coord(full.slice(bang + 1));
  return co && { sheet: bang < 0 ? null : full.slice(0, bang), col: co[0], row: co[1] };
}

/** Answers that changed when run again and aren't settled: sheet by sheet, down
 * each column, then named cells. Includes ones put back (`before.restored`). */
export function changed(): Cell[] {
  const at = (c: Cell): [number, number, number] => {
    const p = placeOf(c.name);
    return p ? [p.sheet === null ? 0 : 1 + board.sheets.others.indexOf(p.sheet), p.col, p.row] : [Infinity, 0, 0];
  };
  return board
    .everywhere()
    .filter((c) => c.before && !c.refreshing)
    .map((c) => ({ c, k: at(c) }))
    .sort((x, y) => (x.k[0] === y.k[0] ? 0 : x.k[0] - y.k[0]) || x.k[1] - y.k[1] || x.k[2] - y.k[2] || x.c.name.localeCompare(y.c.name))
    .map((x) => x.c);
}

const flat = (s?: string) => (s ?? "").replace(/\s+/g, " ").trim().toLowerCase();

/** The change in a few words: what the answers share at each end is dropped,
 * so "It renews ... 30 days before" gives "30 days" and "90 days". */
export function gist(was: string, now: string): [string, string] {
  const a = was.trim().split(/\s+/);
  const b = now.trim().split(/\s+/);
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let end = 0;
  while (end < a.length - start && end < b.length - start && a[a.length - 1 - end] === b[b.length - 1 - end]) end++;
  // A lone number or word reads better with the one after it.
  const cut = (w: string[]) => {
    const stop = w.length - end;
    return w.slice(start, stop - start <= 2 && end > 0 ? stop + 1 : stop).join(" ").replace(/[\s.,;:'\u2019]+$/, "");
  };
  return [cut(a) || "(nothing)", cut(b) || "(nothing)"];
}

/** Whether a re-run is under way, and how many cells it has to go. */
export function running(): number {
  return Object.values(board.refresh?.cells ?? {}).filter((o) => o === "running").length;
}

/** "17 the same, 1 failed": the rest of the last re-run, without what `told` already says. */
export function others(told = ""): string {
  const n: Record<string, number> = {};
  for (const o of Object.values(board.refresh?.cells ?? {})) n[o] = (n[o] ?? 0) + 1;
  const bits: string[] = [];
  if (n.held) bits.push(`${n.held} suggested`);
  if (n.unchanged) bits.push(`${n.unchanged} the same`);
  if (n.failed) bits.push(`${n.failed} failed`);
  if (n.stopped) bits.push(`${n.stopped} stopped`);
  return bits.filter((b) => b !== told).join(", ");
}

/** The other answer beside this one, words that differ marked, and the passages
 * when they differ. */
export function renderChange(cell: Cell): HTMLElement {
  const box = document.createElement("div");
  box.className = "change";
  const other = cell.before!;
  if (other.restored) {
    box.appendChild(text(other.value));
    return box;
  }
  const pieces = wordDiff(other.value, cell.value);
  if (pieces) {
    const line = text("");
    for (const p of pieces) {
      const el = document.createElement(p.kind === "old" ? "del" : p.kind === "new" ? "ins" : "span");
      el.textContent = p.text;
      line.appendChild(el);
    }
    box.appendChild(line);
  } else {
    box.append(pair([["Was", text(other.value)], ["Now", text(cell.value)]]));
  }
  if (flat(other.cite?.quote) !== flat(cell.cite?.quote)) {
    box.append(pair([["Old passage", passage(other.cite)], ["New passage", passage(cell.cite)]]));
  }
  return box;
}

function text(s: string): HTMLElement {
  const t = document.createElement("div");
  t.className = "change-text";
  t.textContent = s;
  return t;
}

/** Two things side by side, or one above the other where it's narrow. */
function pair(items: Array<[string, HTMLElement]>): HTMLElement {
  const row = document.createElement("div");
  row.className = "change-pair";
  for (const [label, el] of items) {
    const side = document.createElement("div");
    const l = document.createElement("div");
    l.className = "change-label";
    l.textContent = label;
    side.append(l, el);
    row.appendChild(side);
  }
  return row;
}

function passage(c?: Cite | null): HTMLElement {
  const el = text(c ? `\u201c${c.quote.trim()}\u201d` : "None cited");
  el.classList.add("change-passage");
  if (c) el.title = c.where ? `${c.file}, ${c.where}` : c.file;
  return el;
}

/** Be done with these: each answer stands as it is now. */
/** The re-run (by start time) whose summary line was closed. */
export const summary = { closed: 0 };

/** Done: every answer stands as it is now. That's the end of the re-run's
 * list, and those answers have been looked at. */
export async function accept(cells: Cell[]) {
  const names = cells.map((c) => c.name);
  await api.settleChanges(names, true);
  board.markSeen(names);
  summary.closed = board.refresh?.at ?? 0;
}
/** Put the old answer back, or having done that, return to the new one. */
export const swap = (cells: Cell[]) => api.settleChanges(cells.map((c) => c.name), false);
