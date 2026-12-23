// Charts over the grid. A chart is a formula cell, = chart("column", …); the
// backend sends what it draws (src/chart.rs) with the cell, again whenever a
// cell it reads changes. Here it's drawn, hovered, moved, resized and titled.

import { formatValue } from "./format.js";
import { icon } from "./icons.js";
import { board } from "./state.js";
import type { Cell, ChartData, ChartKind, ChartSeries } from "./types.js";

const NS = "http://www.w3.org/2000/svg";
const KINDS: Array<[ChartKind, string]> = [
  ["column", "Columns"],
  ["bar", "Bars"],
  ["line", "Line"],
  ["pie", "Pie"],
];
/** Colors run out after this many series; more would repeat them. */
const MAX_SERIES = 8;
/** A pie with more slices than this folds the small ones into Other. */
const MAX_SLICES = 6;
/** An estimate of a character's width in the chart's 11px text. */
const CHAR = 6;

/** Columns and rows a chart covers when its formula doesn't say. Mirrors
 * engine::USUAL_SIZE. */
export const USUAL_SIZE: [number, number] = [4, 12];
export const MIN_SIZE: [number, number] = [2, 6];

function el<K extends keyof SVGElementTagNameMap>(tag: K, attrs: Record<string, string | number>, cls = ""): SVGElementTagNameMap[K] {
  const e = document.createElementNS(NS, tag);
  for (const [k, v] of Object.entries(attrs)) e.setAttribute(k, typeof v === "number" ? String(Math.round(v * 100) / 100) : v);
  if (cls) e.setAttribute("class", cls);
  return e;
}

function div(cls: string, text = ""): HTMLDivElement {
  const d = document.createElement("div");
  d.className = cls;
  if (text) d.textContent = text;
  return d;
}

function clip(text: string, chars: number): string {
  return text.length <= chars ? text : `${text.slice(0, Math.max(1, chars - 1)).trimEnd()}…`;
}

// ---- numbers ----

/** Round steps for an axis over `lo`..`hi`: 1, 2, 2.5 or 5 times a power of
 * ten, about `want` of them. */
export function niceScale(lo: number, hi: number, want = 5, whole = false): number[] {
  if (lo === hi) {
    // One value: an axis from nothing to it.
    if (lo > 0) lo = 0;
    else if (hi < 0) hi = 0;
    else hi = 1;
  }
  // Divided first: two numbers near the largest there is are farther apart than it.
  const rough = hi / Math.max(1, want) - lo / Math.max(1, want);
  const power = 10 ** Math.floor(Math.log10(rough));
  let step = [1, 2, 2.5, 5, 10].map((m) => m * power).find((s) => s >= rough * 0.999) ?? power * 10;
  if (whole) step = Math.max(1, Math.ceil(step));
  const from = Math.floor(lo / step + 1e-9);
  const to = Math.ceil(hi / step - 1e-9);
  const ticks: number[] = [];
  for (let i = from; i <= to; i++) ticks.push(Number(Math.max(-Number.MAX_VALUE, Math.min(Number.MAX_VALUE, i * step)).toPrecision(15)));
  return ticks;
}

interface Written {
  /** On the axis, where 12,000 is 12K. */
  tick(v: number): string;
  /** In a label or the tooltip. */
  full(v: number): string;
}

/** Numbers written as the cells drawn are: currency, percent, places. */
function writtenLike(chart: ChartData, ticks: number[]): Written {
  const like = chart.series.find((s) => s.like)?.like;
  const cell = like ? board.all.get(like) : undefined;
  const f = cell?.format ?? {};
  const raw = cell?.value.trim() ?? "";
  const most = Math.max(...ticks.map(Math.abs));
  // Ticks too big, too small or too close for the usual digits get what tells them apart.
  const apart = (tick: (v: number) => string) => (v: number) => {
    const step = Math.abs((ticks[1] ?? 0) - ticks[0]);
    if (v !== 0 && (most >= 1e15 || step < 1e-6)) return v.toExponential();
    if (new Set(ticks.map(tick)).size === ticks.length) return tick(v);
    return v.toLocaleString(undefined, { maximumFractionDigits: Math.min(20, Math.max(0, Math.ceil(-Math.log10(step)) + 1)) });
  };
  const plain = (v: number, places = 2) => v.toLocaleString(undefined, { maximumFractionDigits: places });
  const compact = (v: number) =>
    Math.abs(v) >= 10000 || most >= 10000 ? v.toLocaleString(undefined, { notation: "compact", maximumFractionDigits: 1 }) : plain(v, most < 1 ? 4 : 2);
  if (!chart.counted && (f.num === "percent" || raw.endsWith("%"))) {
    // 0.125 and 12.5 are both 12.5%, as in the cells.
    const ratio = f.ratio || raw.endsWith("%") || most <= 1;
    const pct = (v: number) => `${plain(ratio ? v * 100 : v, f.decimals ?? 2)}%`;
    return { tick: pct, full: pct };
  }
  const sign = /^-?([$€£¥₹])/.exec(raw)?.[1];
  if (!chart.counted && (f.num === "currency" || sign)) {
    const money = (v: number) => formatValue(String(v), "currency", { currency: f.currency, decimals: f.decimals ?? (Number.isInteger(v) ? 0 : 2) });
    const symbol = f.num === "currency" ? (/[^\d\s.,-]+/.exec(money(0))?.[0] ?? "") : (sign ?? "");
    const put = (v: number, text: string) => `${v < 0 ? "-" : ""}${symbol}${text.replace("-", "")}`;
    return { tick: (v) => put(v, apart(compact)(v)), full: (v) => (f.num === "currency" ? money(v) : put(v, plain(v))) };
  }
  if (!chart.counted && (f.num === "number" || f.num === "integer")) {
    return { tick: apart(compact), full: (v) => formatValue(String(v), f.num, { decimals: f.decimals }) };
  }
  return { tick: apart(compact), full: (v) => (v !== 0 && (Math.abs(v) < 1e-4 || Math.abs(v) >= 1e15) ? v.toExponential() : plain(v, 4)) };
}

// ---- names ----

/** Dates along an axis without what they share: Mar 1, or Mar 2026. */
function axisLabels(labels: string[]): string[] {
  const iso = labels.map((l) => /^(\d{4})-(\d\d)-(\d\d)$/.exec(l));
  if (!labels.length || iso.some((m) => !m)) return labels;
  const parts = iso.map((m) => [Number(m![1]), Number(m![2]), Number(m![3])] as const);
  const one = parts.every((p) => p[0] === parts[0][0]);
  const firsts = parts.length > 1 && parts.every((p) => p[2] === 1);
  return parts.map(([y, m, d]) => {
    const month = new Date(y, m - 1, d).toLocaleString(undefined, { month: "short" });
    if (firsts) return one ? month : `${month} ${y}`;
    return one ? `${month} ${d}` : `${month} ${d}, ${y}`;
  });
}

/** A series' name as its heading reads now. */
function seriesName(s: ChartSeries, i: number): string {
  const head = s.heading ? board.all.get(s.heading)?.value.trim() : undefined;
  return head || s.name || `Series ${i + 1}`;
}

const color = (i: number) => `var(--chart-${(i % MAX_SERIES) + 1})`;

// ---- drawing ----

/** What the pointer is over: a heading and a value for each series. */
interface Reading {
  label: string;
  rows: Array<{ color: string; value: string; name: string }>;
}

interface Drawn {
  svg: SVGSVGElement;
  /** The points under (x, y) in the drawing, and marks to show them by. */
  at(x: number, y: number): { reading: Reading; show(): void } | null;
  clear(): void;
}

/** The biggest and smallest number drawn. */
function extent(series: ChartSeries[]): [number, number] {
  let lo = Infinity;
  let hi = -Infinity;
  for (const s of series) {
    for (const v of s.values) {
      if (v === null) continue;
      lo = Math.min(lo, v);
      hi = Math.max(hi, v);
    }
  }
  return lo > hi ? [0, 1] : [lo, hi];
}

/** A bar from `base` to `end` with its far end rounded. `flat` runs across. */
function barPath(at: number, thick: number, base: number, end: number, flat: boolean): string {
  const r = Math.min(4, thick / 2, Math.abs(end - base));
  const s = Math.sign(end - base) || 1;
  const p = (along: number, across: number) => (flat ? `${along.toFixed(2)},${across.toFixed(2)}` : `${across.toFixed(2)},${along.toFixed(2)}`);
  const q = (a: string, b: string) => `Q${a} ${b}`;
  return [
    `M${p(base, at)}`,
    `L${p(end - s * r, at)}`,
    q(p(end, at), p(end, at + r)),
    `L${p(end, at + thick - r)}`,
    q(p(end, at + thick), p(end - s * r, at + thick)),
    `L${p(base, at + thick)}`,
    "Z",
  ].join(" ");
}

/** Columns, bars and lines, in a `w` by `h` drawing. */
function drawAxes(chart: ChartData, w: number, h: number): Drawn {
  const svg = el("svg", { width: w, height: h, viewBox: `0 0 ${w} ${h}` });
  const series = chart.series.slice(0, MAX_SERIES);
  const n = chart.labels.length;
  const flat = chart.kind === "bar";
  const line = chart.kind === "line";
  let [lo, hi] = extent(series);
  // Bars grow from 0. A line may leave it out, when its values are far from it.
  const far = line && lo > 0 && hi - lo < hi * 0.2;
  if (!far) [lo, hi] = [Math.min(0, lo), Math.max(0, hi)];
  const ticks = niceScale(lo, hi, Math.max(2, Math.floor((flat ? w / 80 : h) / (flat ? 1 : 38))), chart.counted);
  const [min, max] = [ticks[0], ticks[ticks.length - 1]];
  const num = writtenLike(chart, ticks);
  const labels = axisLabels(chart.labels);
  const longest = labels.reduce((most, l) => Math.max(most, l.length), 1);
  const tickW = Math.max(...ticks.map((t) => num.tick(t).length)) * (CHAR + 1);

  let left = flat ? Math.min(w * 0.38, longest * CHAR + 14) : tickW + 12;
  const right = flat ? 14 : line ? 12 : 6;
  const band0 = Math.max(10, w - left - right) / Math.max(1, n);
  // Names that don't fit under their columns lean, or are thinned out.
  const lean = !flat && !line && longest * CHAR > band0 - 4 && n <= 24 && longest > 4;
  // How far a leaning letter goes across and down.
  const [across, down] = [CHAR * 0.79, CHAR * 0.62];
  const leanChars = Math.min(longest, 16, Math.floor((h * 0.4 - 14) / down));
  const bottom = lean ? 16 + leanChars * down : 20;
  // The first one leans out over the axis' numbers: give it some room.
  if (lean) left = Math.max(left, Math.min(w * 0.16, Math.min(leanChars, labels[0].length) * across - band0 / 2));
  const plotW = Math.max(10, w - left - right);
  // A few bars carry their numbers; many leave it to the axis and pointer.
  const numbered = !line && series.length === 1 && n <= 12;
  const top = numbered && !flat ? 18 : 10;
  const plotH = Math.max(10, h - top - bottom);
  const band = (flat ? plotH : plotW) / Math.max(1, n);
  const place = (v: number) => {
    const t = (v / 2 - min / 2) / (max / 2 - min / 2 || 1);
    return flat ? left + t * plotW : top + plotH - t * plotH;
  };
  const middle = (i: number) => (flat ? top : left) + band * (i + 0.5);

  for (const t of ticks) {
    const at = place(t);
    const cls = t === 0 ? "chart-axis" : "chart-grid";
    svg.append(flat ? el("line", { x1: at, x2: at, y1: top, y2: top + plotH }, cls) : el("line", { x1: left, x2: left + plotW, y1: at, y2: at }, cls));
    const label = flat
      ? el("text", { x: at, y: h - 6, "text-anchor": "middle" }, "chart-tick")
      : el("text", { x: left - 8, y: at + 3.5, "text-anchor": "end" }, "chart-tick");
    label.textContent = num.tick(t);
    svg.append(label);
  }

  // Every name where there's room, else every second, fifth…
  const room = flat ? 13 : lean ? 13 : Math.min(longest, 14) * CHAR + 10;
  const every = Math.max(1, Math.ceil(room / band));
  labels.forEach((name, i) => {
    if (i % every) return;
    const text = flat
      ? el("text", { x: left - 8, y: middle(i) + 3.5, "text-anchor": "end" }, "chart-name")
      : lean
        ? el("text", { x: middle(i) + 3, y: h - bottom + 13, "text-anchor": "end", transform: `rotate(-38 ${middle(i) + 3} ${h - bottom + 13})` }, "chart-name")
        : el("text", { x: middle(i), y: h - 5, "text-anchor": "middle" }, "chart-name");
    text.textContent = clip(name, flat ? Math.floor((left - 12) / CHAR) : lean ? Math.min(leanChars, Math.floor((middle(i) - 6) / across)) : Math.max(3, Math.floor(Math.min(band * every - 4, 2 * (middle(i) + 4)) / CHAR)));
    svg.append(text);
  });

  const marks = el("g", {});
  const over = el("g", {}, "chart-over");
  const back = el("g", {});
  svg.append(back, marks, over);

  if (line) {
    series.forEach((s, k) => {
      let path = "";
      let pen = false;
      s.values.forEach((v, i) => {
        if (v === null) {
          pen = false;
          return;
        }
        path += `${pen ? "L" : "M"}${middle(i).toFixed(2)},${place(v).toFixed(2)} `;
        // A point with a gap on both sides has no line to show it.
        const alone = (s.values[i - 1] ?? null) === null && (s.values[i + 1] ?? null) === null;
        if (n <= 24 || alone) marks.append(el("circle", { cx: middle(i), cy: place(v), r: n <= 12 ? 4 : 3, fill: color(k) }, "chart-dot"));
        pen = true;
      });
      marks.prepend(el("path", { d: path.trim() || "M0,0", stroke: color(k) }, "chart-line"));
    });
  } else {
    const gap = series.length > 1 ? 2 : 0;
    const thick = Math.max(1, Math.min(24, (band * 0.76 - gap * (series.length - 1)) / series.length));
    const group = thick * series.length + gap * (series.length - 1);
    series.forEach((s, k) => {
      s.values.forEach((v, i) => {
        if (v === null) return;
        const at = middle(i) - group / 2 + k * (thick + gap);
        const mark = el("path", { d: barPath(at, thick, place(0), place(v), flat), fill: color(k), "data-i": i }, "chart-bar");
        marks.append(mark);
        if (!numbered) return;
        const text = num.tick(v);
        const wide = text.length * CHAR;
        if (!flat && wide > band - 2) return;
        const away = v < 0 ? -1 : 1;
        const x = flat ? place(v) + away * 5 : middle(i);
        if (flat && (x + away * wide > w || x + away * wide < left)) return;
        const y = flat ? middle(i) + 3.5 : place(v) - (away > 0 ? 5 : -13);
        if (!flat && (y < 9 || y > h - bottom)) return;
        const label = el("text", { x, y, "text-anchor": flat ? (away > 0 ? "start" : "end") : "middle" }, "chart-value");
        label.textContent = text;
        marks.append(label);
      });
    });
  }

  const reading = (i: number): Reading => ({
    label: chart.labels[i] || `${i + 1}`,
    rows: series.map((s, k) => {
      const v = s.values[i];
      return { color: color(k), value: v === null || v === undefined ? "–" : num.full(v), name: series.length > 1 || s.name ? seriesName(s, k) : "" };
    }),
  });
  const clear = () => {
    back.replaceChildren();
    over.replaceChildren();
    svg.classList.remove("reading");
    for (const m of marks.querySelectorAll(".on")) m.classList.remove("on");
  };
  return {
    svg,
    clear,
    at(x, y) {
      const i = Math.floor(((flat ? y : x) - (flat ? top : left)) / band);
      if (i < 0 || i >= n || (flat ? x < 0 : y > h)) return null;
      return {
        reading: reading(i),
        show() {
          clear();
          if (line) {
            back.append(el("line", { x1: middle(i), x2: middle(i), y1: top, y2: top + plotH }, "chart-cross"));
            series.forEach((s, k) => {
              const v = s.values[i];
              if (v !== null && v !== undefined) over.append(el("circle", { cx: middle(i), cy: place(v), r: 5, fill: color(k) }, "chart-dot"));
            });
          } else {
            svg.classList.add("reading");
            for (const m of marks.querySelectorAll(`[data-i="${i}"]`)) m.classList.add("on");
          }
        },
      };
    },
  };
}

interface Slice {
  name: string;
  value: number;
  color: string;
}

/** A pie's slices, clockwise: as many as can be told apart, then Other. */
export function slices(chart: ChartData): Slice[] {
  const values = chart.series[0]?.values ?? [];
  let all = chart.labels.map((name, i) => ({ name: name || `${i + 1}`, value: values[i] ?? 0 })).filter((s) => s.value > 0);
  let other = 0;
  let folded = 0;
  if (all.length > MAX_SLICES) {
    const kept = new Set([...all].sort((a, b) => b.value - a.value).slice(0, MAX_SLICES - 1));
    for (const s of all) if (!kept.has(s)) [other, folded] = [other + s.value, folded + 1];
    all = all.filter((s) => kept.has(s));
  }
  const out = all.map((s, i) => ({ ...s, color: color(i) }));
  if (folded) out.push({ name: `Other (${folded})`, value: other, color: "var(--chart-other)" });
  return out;
}

/** The pie, and beside it every slice's name, number and share. */
function drawPie(chart: ChartData, w: number, h: number): { drawn: Drawn; list: HTMLElement } {
  const all = slices(chart);
  const total = all.reduce((t, s) => t + s.value, 0) || 1;
  const num = writtenLike(chart, all.map((s) => s.value));
  const share = (v: number) => `${((v / total) * 100).toLocaleString(undefined, { maximumFractionDigits: v / total < 0.1 ? 1 : 0 })}%`;
  const d = Math.max(40, Math.min(h, w * 0.5) - 8);
  const svg = el("svg", { width: d + 8, height: h, viewBox: `0 0 ${d + 8} ${h}` });
  const [cx, cy, r] = [d / 2 + 4, h / 2, d / 2];
  const list = div("chart-slices");
  let from = 0;
  const parts = all.map((s) => {
    const to = from + s.value / total;
    const point = (t: number) => `${(cx + r * Math.sin(t * 2 * Math.PI)).toFixed(2)},${(cy - r * Math.cos(t * 2 * Math.PI)).toFixed(2)}`;
    const mark =
      all.length === 1
        ? el("circle", { cx, cy, r, fill: s.color }, "chart-slice")
        : el("path", { d: `M${cx},${cy} L${point(from)} A${r},${r} 0 ${to - from > 0.5 ? 1 : 0} 1 ${point(to)} Z`, fill: s.color }, "chart-slice");
    svg.append(mark);
    const row = div("chart-row");
    const key = div("chart-key");
    key.style.background = s.color;
    const name = div("chart-row-name", s.name);
    name.title = s.name;
    row.append(key, name, div("chart-row-value", num.full(s.value)), div("chart-row-share", share(s.value)));
    list.append(row);
    const part = { s, from, to, mark, row };
    from = to;
    return part;
  });
  const clear = () => {
    svg.classList.remove("reading");
    for (const p of parts) for (const e of [p.mark, p.row]) e.classList.remove("on");
  };
  return {
    list,
    drawn: {
      svg,
      clear,
      at(x, y) {
        if (Math.hypot(x - cx, y - cy) > r) return null;
        const turn = (Math.atan2(x - cx, cy - y) / (2 * Math.PI) + 1) % 1;
        const p = parts.find((p) => turn >= p.from && turn < p.to);
        if (!p) return null;
        return {
          reading: { label: p.s.name, rows: [{ color: p.s.color, value: num.full(p.s.value), name: share(p.s.value) }] },
          show() {
            clear();
            svg.classList.add("reading");
            for (const e of [p.mark, p.row]) e.classList.add("on");
          },
        };
      },
    },
  };
}

/** Why there's nothing to see, or null when there is. */
function nothingToDraw(chart: ChartData): string | null {
  const values = chart.series.flatMap((s) => s.values).filter((v) => v !== null);
  if (!values.length) return chart.waiting ? "It fills in as answers arrive" : "No numbers to draw in these cells";
  if (chart.kind === "pie") {
    if (values.some((v) => v < 0)) return "A pie can't show negative numbers; try columns";
    if (!slices(chart).length) return "Everything here is 0";
  }
  return null;
}

/** What a screen reader is told: the numbers themselves are in the cells. */
function described(chart: ChartData, title: string): string {
  const of = chart.series.map(seriesName).slice(0, MAX_SERIES).join(", ");
  return `${title ? `${title}: ` : ""}${chart.kind} chart of ${of || "no numbers yet"}, ${chart.labels.length} points`;
}

// ---- on the grid ----

export interface ChartHandlers {
  select(name: string): void;
  edit(name: string): void;
  contextMenu(x: number, y: number, name: string): void;
  commitOpenEdit(): void;
  restyle(name: string, change: { kind?: ChartKind; title?: string; size?: [number, number] }): void;
  move(name: string, to: string): void;
}

/** What charts need to know of the grid they're drawn over. */
export interface ChartGrid {
  /** The box a chart with its corner in `name` covers. */
  box(name: string, size: [number, number]): { x: number; y: number; w: number; h: number; pinned: boolean };
  /** The empty cell nearest a point, as a chart's corner. */
  corner(x: number, y: number, but: string): string;
  /** The size whose far edge is nearest a point. */
  sized(name: string, x: number, y: number): [number, number];
}

let handlers: ChartHandlers;
let on: ChartGrid;
let layer: HTMLElement;
let tip: HTMLElement;
/** Each chart on the sheet, and what it was drawn from. */
const shown = new Map<string, { el: HTMLElement; key: string }>();
/** The chart being dragged or titled, which mustn't be drawn over. */
let busy: string | null = null;

export function initCharts(h: ChartHandlers, g: ChartGrid) {
  handlers = h;
  on = g;
  layer = document.getElementById("charts")!;
  tip = div("");
  tip.id = "chart-tip";
  tip.hidden = true;
  document.body.append(tip);
}

/** Draw the shown sheet's charts where the grid is now. Only a chart whose
 * numbers, size or selection changed is drawn again. */
export function renderCharts() {
  if (!layer) return;
  const here = new Set<string>();
  for (const cell of board.cells.values()) {
    if (!cell.chart || !/^[A-Z]+\d+$/.test(cell.name)) continue;
    here.add(cell.name);
    if (busy === cell.name) continue;
    const box = on.box(cell.name, cell.chart.size ?? USUAL_SIZE);
    const selected = board.selection.active === cell.name;
    const like = cell.chart.series.map((s) => (s.like ? board.all.get(s.like)?.format : null));
    const key = JSON.stringify([cell.chart, box.w, box.h, selected, like, cell.chart.series.map(seriesName)]);
    const had = shown.get(cell.name);
    let view = had?.el;
    if (!view || had?.key !== key) {
      const fresh = build(cell, cell.chart, box.w, box.h, selected);
      if (view) view.replaceWith(fresh);
      else layer.append(fresh);
      view = fresh;
      shown.set(cell.name, { el: fresh, key });
      hideTip();
    }
    view.style.left = `${box.x}px`;
    view.style.top = `${box.y}px`;
    view.classList.toggle("pinned", box.pinned);
  }
  for (const [name, { el }] of shown) {
    if (here.has(name)) continue;
    el.remove();
    shown.delete(name);
    if (busy === name) busy = null;
    hideTip();
  }
}

function hideTip() {
  if (tip) tip.hidden = true;
}

function showTip(x: number, y: number, r: Reading) {
  tip.replaceChildren(div("chart-tip-label", r.label));
  for (const row of r.rows) {
    const line = div("chart-tip-row");
    const key = div("chart-tip-key");
    key.style.background = row.color;
    line.append(key, div("chart-tip-value", row.value));
    if (row.name) line.append(div("chart-tip-name", row.name));
    tip.append(line);
  }
  tip.hidden = false;
  const { offsetWidth: w, offsetHeight: h } = tip;
  tip.style.left = `${x + 14 + w > window.innerWidth ? x - 14 - w : x + 14}px`;
  tip.style.top = `${Math.max(4, Math.min(window.innerHeight - h - 4, y - h / 2))}px`;
}

function build(cell: Cell, chart: ChartData, w: number, h: number, selected: boolean): HTMLElement {
  const name = cell.name;
  const root = div(selected ? "chart selected" : "chart");
  root.dataset.chart = name;
  root.style.width = `${w}px`;
  root.style.height = `${h}px`;
  root.setAttribute("role", "img");
  root.setAttribute("aria-label", described(chart, chart.title));

  const head = div("chart-head");
  const title = div(chart.title ? "chart-title" : "chart-title empty", chart.title || (selected ? "Add a title" : ""));
  title.title = chart.title ? `${chart.title}\nDouble-click to change the title` : "Click to add a title";
  head.append(title);
  root.append(head);
  if (selected) head.append(kindSwitch(name, chart.kind));

  // Lines and columns of many colors say which is which below.
  const drawnSeries = chart.series.slice(0, MAX_SERIES);
  const why = nothingToDraw(chart);
  const notes: string[] = [];
  if (!why) {
    const left = chart.series.length - (chart.kind === "pie" ? 1 : MAX_SERIES);
    if (chart.kind === "pie" && left > 0) notes.push(`Only ${seriesName(chart.series[0], 0)}: a pie shows one column`);
    else if (left > 0) notes.push(`${left} more column${left === 1 ? "" : "s"} not drawn`);
    if (chart.waiting) notes.push("Not every answer is in yet");
  }
  const legend = !why && chart.kind !== "pie" && drawnSeries.length > 1;
  const pad = 12;
  const inner = w - pad * 2;
  const headH = chart.title || selected ? 30 : 10;
  const plotH = h - headH - (legend ? 22 : 0) - (notes.length ? 18 : 0) - 8;
  head.hidden = !chart.title && !selected;

  let drawn: Drawn | null = null;
  const plot = div("chart-plot");
  if (why) {
    plot.append(div("chart-why", why));
  } else if (chart.kind === "pie") {
    const pie = drawPie(chart, inner, plotH);
    drawn = pie.drawn;
    plot.classList.add("pie");
    plot.append(drawn.svg, pie.list);
  } else {
    drawn = drawAxes(chart, inner, plotH);
    plot.append(drawn.svg);
  }
  plot.style.height = `${plotH}px`;
  root.append(plot);
  if (legend) {
    const keys = div("chart-legend");
    drawnSeries.forEach((s, i) => {
      const item = div("chart-legend-item");
      const key = div(chart.kind === "line" ? "chart-key line" : "chart-key");
      key.style.background = color(i);
      const text = div("chart-legend-name", seriesName(s, i));
      text.title = seriesName(s, i);
      item.append(key, text);
      keys.append(item);
    });
    root.append(keys);
  }
  if (notes.length) root.append(div("chart-note", notes.join(" · ")));

  if (drawn) {
    const { svg, at, clear } = drawn;
    svg.addEventListener("pointermove", (e) => {
      if (busy) return;
      const r = svg.getBoundingClientRect();
      const hit = at(e.clientX - r.left, e.clientY - r.top);
      if (!hit) {
        clear();
        hideTip();
        return;
      }
      hit.show();
      showTip(e.clientX, e.clientY, hit.reading);
    });
    svg.addEventListener("pointerleave", () => {
      clear();
      hideTip();
    });
  }

  if (selected) {
    const grip = div("chart-grip");
    grip.title = "Drag to resize";
    root.append(grip);
  }
  root.addEventListener("mousedown", (e) => press(e, cell, root));
  root.addEventListener("dblclick", (e) => e.stopPropagation());
  root.addEventListener("contextmenu", (e) => {
    e.preventDefault();
    e.stopPropagation();
    handlers.select(name);
    handlers.contextMenu(e.clientX, e.clientY, name);
  });
  return root;
}

function kindSwitch(name: string, kind: ChartKind): HTMLElement {
  const group = div("chart-kinds");
  group.setAttribute("role", "group");
  group.setAttribute("aria-label", "Chart type");
  for (const [id, label] of KINDS) {
    const b = document.createElement("button");
    b.className = id === kind ? "on" : "";
    b.dataset.kind = id;
    b.title = `Draw as ${label.toLowerCase()}`;
    b.setAttribute("aria-label", label);
    b.setAttribute("aria-pressed", String(id === kind));
    b.append(icon(`chart_${id}`, 14));
    // On the press: a cell changing before the release draws the button anew. The
    // keyboard's click has no press.
    const pick = () => id !== kind && handlers.restyle(name, { kind: id });
    b.onmousedown = (e) => e.button === 0 && pick();
    b.onclick = (e) => e.detail === 0 && pick();
    group.append(b);
  }
  return group;
}

/** A press on a chart: select it, then move or resize it if the pointer goes on. */
function press(e: MouseEvent, cell: Cell, root: HTMLElement) {
  e.stopPropagation();
  if (e.button !== 0) return;
  const name = cell.name;
  const t = e.target as HTMLElement;
  if (t.closest("button, input")) return;
  e.preventDefault();
  hideTip();
  handlers.commitOpenEdit();
  const selected = board.selection.active === name;
  if (e.detail === 2) {
    // The first press drew it again, so a dblclick event never comes.
    if (t.closest(".chart-title")) editTitle(cell, shown.get(name)?.el ?? root);
    else handlers.edit(name);
    return;
  }
  if (selected && t.closest(".chart-title.empty")) {
    editTitle(cell, root);
    return;
  }
  if (!selected) handlers.select(name);
  // Selecting it drew it again, and so does a cell changing before the pointer moves.
  let view = root;
  const resizing = !!t.closest(".chart-grip");
  const from = { x: e.clientX, y: e.clientY };
  const box = on.box(name, cell.chart?.size ?? USUAL_SIZE);
  let to = name;
  let size: [number, number] | null = null;
  const onMove = (ev: MouseEvent) => {
    const [dx, dy] = [ev.clientX - from.x, ev.clientY - from.y];
    if (busy !== name) {
      if (Math.hypot(dx, dy) < 4) return;
      busy = name;
      view = shown.get(name)?.el ?? root;
      view.classList.add(resizing ? "resizing" : "moving");
    }
    if (resizing) {
      size = on.sized(name, box.x + box.w + dx, box.y + box.h + dy);
      const b = on.box(name, size);
      view.style.width = `${b.w}px`;
      view.style.height = `${b.h}px`;
    } else {
      to = on.corner(box.x + dx, box.y + dy, name);
      const b = on.box(to, cell.chart?.size ?? USUAL_SIZE);
      view.style.left = `${b.x}px`;
      view.style.top = `${b.y}px`;
    }
  };
  const done = () => {
    window.removeEventListener("mousemove", onMove);
    window.removeEventListener("mouseup", onUp);
    if (busy !== name) return false;
    busy = null;
    // Drawn again whatever comes of it.
    const had = shown.get(name);
    if (had) had.key = "";
    return true;
  };
  const onUp = () => {
    if (!done()) return;
    if (size) handlers.restyle(name, { size });
    else if (to !== name) handlers.move(name, to);
    else renderCharts();
  };
  window.addEventListener("mousemove", onMove);
  window.addEventListener("mouseup", onUp);
}

function editTitle(cell: Cell, root: HTMLElement) {
  const old = root.querySelector<HTMLElement>(".chart-title");
  if (!old || !cell.chart) return;
  busy = cell.name;
  const input = document.createElement("input");
  input.className = "chart-title-input";
  input.value = cell.chart.title;
  input.placeholder = "Title";
  input.setAttribute("aria-label", "Chart title");
  old.replaceWith(input);
  input.focus();
  input.select();
  let over = false;
  const finish = (save: boolean) => {
    if (over) return;
    over = true;
    busy = null;
    const had = shown.get(cell.name);
    if (had) had.key = "";
    const title = input.value.trim();
    if (save && title !== cell.chart?.title) handlers.restyle(cell.name, { title });
    renderCharts();
    if (board.selection.active === cell.name) document.getElementById("grid-wrap")?.focus({ preventScroll: true });
  };
  input.addEventListener("keydown", (e) => {
    e.stopPropagation();
    if (e.key === "Enter") finish(true);
    else if (e.key === "Escape") finish(false);
  });
  input.addEventListener("blur", () => finish(true));
}
