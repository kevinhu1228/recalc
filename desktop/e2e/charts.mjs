// Charts over the grid, and the fill handle going on with a pattern: made,
// moved, resized, retitled and undone with the mouse, and redrawn as cells
// change. Free. `cargo build -p recalc-desktop`, then `node charts.mjs [filter]`.
import assert from "node:assert/strict";
import { join } from "node:path";
import { board, cell, open, until } from "./lib.mjs";

process.setMaxListeners(50);

const results = [];
const only = process.argv[2];
async function check(name, f) {
  if (only && !name.includes(only)) return;
  const started = Date.now();
  const app = await open(board(), { width: 1700, height: 1000 });
  try {
    const shown = await app.page.waitForSelector("#overlay:not([hidden])", { timeout: 4000 }).catch(() => null);
    if (shown) {
      await app.page.keyboard.press("Escape");
      await app.page.waitForSelector("#overlay", { state: "hidden" });
    }
    await f(app);
    assert.deepEqual(app.errors, [], "no page errors");
    results.push([name, "ok"]);
    console.log(`ok   ${name} (${((Date.now() - started) / 1000).toFixed(1)}s)`);
  } catch (e) {
    results.push([name, "FAIL"]);
    console.log(`FAIL ${name}\n     ${String(e.stack ?? e.message ?? e).split("\n").slice(0, 7).join("\n     ")}`);
    await app.shot(`charts-failed-${results.length}`).catch(() => {});
  } finally {
    await app.close();
  }
}

const put = (app, at, text) => app.call("paste_text", { at, text: text.replaceAll("|", "\t") });
const get = async (app, n) => (await app.call("get_board")).cells.find((c) => c.name === n);
const value = async (app, n) => (await get(app, n))?.value ?? "";
const source = async (app, n) => (await get(app, n))?.source ?? "";
const chart = (app, n) => app.page.locator(`.chart[data-chart='${n}']`);
const bars = (app, n) => chart(app, n).locator(".chart-bar").count();
const center = (b) => ({ x: b.x + b.width / 2, y: b.y + b.height / 2 });
async function dragBy(app, from, dx, dy, held) {
  const m = app.page.mouse;
  await m.move(from.x, from.y);
  await m.down();
  await m.move(from.x + dx / 2, from.y + dy / 2, { steps: 5 });
  await m.move(from.x + dx, from.y + dy, { steps: 5 });
  if (held) await app.page.keyboard.down(held);
  await m.up();
  if (held) await app.page.keyboard.up(held);
}
/** Select `from` to `to` and drag the handle on to `end`. */
async function dragHandle(app, from, to, end, held) {
  const at = async (n) => center(await cell(app.page, n).boundingBox());
  await cell(app.page, from).click();
  if (to !== from) await cell(app.page, to).click({ modifiers: ["Shift"] });
  const h = center(await app.page.locator("#fill-handle").boundingBox());
  const e = await at(end);
  await dragBy(app, h, e.x - h.x, e.y - h.y, held);
}

const SALES = "Region|Q1|Q2\nNorth|$12,400|$15,100\nSouth|$8,200|$11,900\nEast|$6,100|$5,400";

await check("the Chart button draws the table around the cell, beside it, and redraws as a cell changes", async (app) => {
  await put(app, "A1", SALES);
  await cell(app.page, "B3").click();
  await app.page.click("#toolbar button[data-action='cell.chart']");
  await chart(app, "E2").waitFor();
  assert.equal(await app.page.textContent("#namebox"), "E2", "the new chart is selected");
  assert.equal(await source(app, "E2"), '= chart("column", "", A1:C4)');
  assert.equal(await bars(app, "E2"), 6);
  const tall = () => chart(app, "E2").locator(".chart-bar").first().evaluate((e) => e.getBBox().height);
  const before = await tall();
  await cell(app.page, "B2").click();
  await app.page.keyboard.type("$2,000");
  await app.page.keyboard.press("Enter");
  await until(async () => (await tall()) < before / 2, { what: "the bar to shrink" });
  // The selection moved off it, so its buttons went.
  assert.equal(await chart(app, "E2").locator(".chart-kinds").count(), 0);
  // The pointer reads every series at a point.
  const b = await chart(app, "E2").locator(".chart-bar").first().boundingBox();
  await app.page.mouse.move(b.x + 5, b.y + 20);
  const tip = app.page.locator("#chart-tip");
  await tip.waitFor();
  assert.match(await tip.textContent(), /North.*\$2,000.*Q1.*\$15,100.*Q2/);
});

await check("a chart changes kind, title, size and place, and ⌘Z takes each back", async (app) => {
  await put(app, "A1", SALES);
  await app.call("set_cell", { name: "E2", content: "= chart('column', 'Sales', A1:C4)" });
  await chart(app, "E2").waitFor();
  await chart(app, "E2").click({ position: { x: 100, y: 100 } });
  await chart(app, "E2").locator("[data-kind='line']").click();
  await until(async () => (await chart(app, "E2").locator(".chart-line").count()) === 2, { what: "lines" });

  await chart(app, "E2").locator(".chart-title").dblclick();
  await app.page.keyboard.type('North "and" South');
  await app.page.keyboard.press("Enter");
  await until(async () => (await source(app, "E2")) === '= chart("line", "North ""and"" South", A1:C4)', { what: "the title" });

  const grip = center(await chart(app, "E2").locator(".chart-grip").boundingBox());
  await dragBy(app, grip, -150, -60);
  await until(async () => (await source(app, "E2")).endsWith("A1:C4, 3, 10)"), { what: "the size" });

  const box = await chart(app, "E2").boundingBox();
  await dragBy(app, { x: box.x + 60, y: box.y + 60 }, 150, 90);
  await chart(app, "F5").waitFor();
  assert.equal(await app.page.textContent("#namebox"), "F5");
  assert.equal(await value(app, "E2"), "");
  // Onto the table: it stops at the nearest empty cell.
  const at = await chart(app, "F5").boundingBox();
  const a2 = await cell(app.page, "A2").boundingBox();
  await dragBy(app, { x: at.x + 60, y: at.y + 60 }, a2.x - at.x, a2.y - at.y);
  await until(async () => !(await get(app, "F5"))?.source, { what: "it to move" });
  assert.equal(await value(app, "A2"), "North", "nothing it was dropped on is lost");

  for (let i = 0; i < 5; i++) await app.menu("edit.undo");
  await until(async () => (await source(app, "E2")) === "= chart('column', 'Sales', A1:C4)", { what: "all of it undone" });
  assert.equal(await app.page.locator(".chart").count(), 1);
});

await check("a chart is a cell: Delete removes it, double-click edits its formula, a wrong one says why", async (app) => {
  await put(app, "A1", SALES);
  await app.call("set_cell", { name: "E2", content: "= chart('column', 'Sales', A1:C4)" });
  await chart(app, "E2").dblclick({ position: { x: 100, y: 120 } });
  await until(() => app.page.evaluate(() => document.body.classList.contains("editing")), { what: "editing" });
  await app.page.locator("#cell-editor").fill("= chart('spider', 'Sales', A1:C4)");
  await app.page.keyboard.press("Enter");
  await until(async () => (await app.page.locator(".chart").count()) === 0, { what: "no chart" });
  assert.match(await cell(app.page, "E2").textContent(), /column, bar, line or pie/);
  await app.menu("edit.undo");
  await chart(app, "E2").waitFor();
  await chart(app, "E2").click({ position: { x: 100, y: 120 } });
  await app.page.keyboard.press("Backspace");
  await until(async () => (await app.page.locator(".chart").count()) === 0, { what: "it to go" });
  assert.equal(await source(app, "E2"), "");
});

await check("a column of answers is counted, and fills in as they arrive", async (app) => {
  await put(app, "A1", "Vendor|Risk\nAcme|High\nBolt|\nCrow|");
  for (const [n, v] of [["B3", "= if(C3 == '', '', C3)"], ["B4", "= if(C4 == '', '', C4)"]]) await app.call("set_cell", { name: n, content: v });
  await app.call("set_cell", { name: "E2", content: "= chart('pie', 'Risk', A1:B4)" });
  await chart(app, "E2").waitFor();
  const rows = () => chart(app, "E2").locator(".chart-row").allTextContents();
  assert.deepEqual(await rows(), ["High1100%"]);
  await app.call("set_cell", { name: "C3", content: "Low" });
  await app.call("set_cell", { name: "C4", content: "High" });
  await until(async () => (await rows()).join() === "High267%,Low133%", { what: "the count" });
});

await check("charts scroll with the grid, stay under frozen panes, and keep to their sheet", async (app) => {
  await put(app, "A1", SALES);
  await app.call("set_cell", { name: "E2", content: "= chart('column', 'Sales', A1:C4)" });
  await app.call("set_cell", { name: "Notes!B2", content: "= chart('line', 'There', Sheet1!A1:C4)" });
  await chart(app, "E2").waitFor();
  assert.equal(await app.page.locator(".chart").count(), 1, "the other sheet's isn't here");
  await cell(app.page, "B2").click();
  await app.menu("view.freeze");
  const offset = async () => (await chart(app, "E2").boundingBox()).y - (await cell(app.page, "D8").boundingBox()).y;
  const was = await offset();
  await app.page.evaluate(() => (document.getElementById("grid-wrap").scrollTop = 84));
  await app.page.waitForTimeout(200);
  assert.equal(await offset(), was, "it moves with its cells");
  const top = await app.page.evaluate(() => {
    const e = document.querySelector(".hdr.col[data-col='5']").getBoundingClientRect();
    return document.elementFromPoint(e.x + 20, e.y + 40).closest(".chart") === null;
  });
  assert.ok(top, "the frozen row covers it");
  await app.page.locator("#sheet-tabs").getByText("Notes").click();
  await chart(app, "B2").waitFor();
  assert.equal(await app.page.locator(".chart").count(), 1);
});

await check("a new question column moves the chart out of its way", async (app) => {
  await put(app, "A1", "Vendor|Price\nAcme|10\nBolt|20");
  await app.call("set_cell", { name: "C2", content: "= chart('column', 'Price', A1:B3)" });
  await chart(app, "C2").waitFor();
  await app.call("add_question_column", { column: { name: "Local", question: "Is it local?", kind: "yesno" }, agent: "claude", col: null, about: null, sheet: null, model: null });
  await chart(app, "D2").waitFor();
  assert.equal(await value(app, "C1"), "Is it local?");
  assert.match(await source(app, "C2"), /^@claude/);
  await app.menu("edit.undo");
  await chart(app, "C2").waitFor();
  assert.equal(await source(app, "D2"), "");
});

await check("dragging the handle goes on with a pattern; with ⌥ it repeats; ⌘D still copies", async (app) => {
  await put(app, "A1", "1|Mon|$100|x\n2|Tue|$150|y");
  await dragHandle(app, "A1", "D2", "D6");
  await until(async () => (await value(app, "D6")) === "y", { what: "the fill" });
  const col = async (c) => Promise.all([1, 2, 3, 4, 5, 6].map((r) => value(app, `${c}${r}`)));
  assert.deepEqual(await col("A"), ["1", "2", "3", "4", "5", "6"]);
  assert.deepEqual(await col("B"), ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat"]);
  assert.deepEqual(await col("C"), ["$100", "$150", "$200", "$250", "$300", "$350"]);
  assert.deepEqual(await col("D"), ["x", "y", "x", "y", "x", "y"]);
  await app.menu("edit.undo");
  await until(async () => (await value(app, "A3")) === "", { what: "undo" });
  assert.equal(await value(app, "A2"), "2", "what was dragged is as it was");
  await dragHandle(app, "A1", "A2", "A4", "Alt");
  await until(async () => (await value(app, "A4")) === "2", { what: "the repeat" });
  await cell(app.page, "A1").click();
  await cell(app.page, "A4").click({ modifiers: ["Shift"] });
  await app.menu("edit.fill_down");
  await until(async () => (await value(app, "A4")) === "1", { what: "⌘D" });
  // Across, and a double click down beside a run of cells.
  await app.call("set_cell", { name: "F1", content: "Jan" });
  await dragHandle(app, "F1", "F1", "H1");
  await until(async () => (await value(app, "H1")) === "Mar", { what: "across" });
  await put(app, "F5", "a|Week 1\nb|\nc|");
  await cell(app.page, "G5").click();
  const h = center(await app.page.locator("#fill-handle").boundingBox());
  await app.page.mouse.dblclick(h.x, h.y);
  await until(async () => (await value(app, "G7")) === "Week 3", { what: "the double click" });
});

await check("an exported workbook has the chart, linked to its cells", async (app) => {
  await put(app, "A1", SALES);
  await app.call("set_cell", { name: "E2", content: "= chart('column', 'Sales', A1:C4)" });
  const out = join(app.dir, "..", "out.xlsx");
  await app.pick(out);
  await app.call("export_xlsx");
  const { execFileSync } = await import("node:child_process");
  const xml = execFileSync("unzip", ["-p", out, "xl/charts/chart1.xml"], { encoding: "utf8" });
  assert.match(xml, /\$B\$2:\$B\$4/);
  assert.match(xml, /Sales/);
});

await check("a slow click on a chart's button lands though its cells change under it", async (app) => {
  await put(app, "A1", SALES);
  await app.call("set_cell", { name: "E2", content: "= chart('column', 'Sales', A1:C4)" });
  await chart(app, "E2").click({ position: { x: 100, y: 100 } });
  const b = center(await chart(app, "E2").locator("[data-kind='line']").boundingBox());
  await app.page.mouse.move(b.x, b.y);
  await app.page.mouse.down();
  await app.call("set_cell", { name: "B2", content: "$9,000" });
  await app.page.waitForTimeout(200);
  await app.page.mouse.up();
  await until(async () => (await source(app, "E2")).includes('"line"'), { what: "the line", timeout: 4000 });
});

await check("rows a filter hides are left alone", async (app) => {
  const { page } = app;
  const column = async (c) => {
    const { cells } = await app.call("get_board");
    return [2, 3, 4, 5, 6].map((r) => cells.find((x) => x.name === c + r)?.value ?? "").join(",");
  };
  await app.call("paste_text", { at: "A1", text: "Team\tN\tNote\nred\t1\ta\nblue\t8\tb\nred\t2\tc\nblue\t9\td\nred\t7\te" });
  await cell(page, "A2").click();
  await app.menu("view.filter_value");
  await until(async () => (await cell(page, "B3").count()) === 0, { what: "the blue rows to hide" });
  await cell(page, "C2").click();
  await cell(page, "C6").click({ modifiers: ["Shift"] });
  await page.keyboard.press("Delete");
  await until(async () => (await column("C")) === ",b,,d,", { what: "only the rows on show to clear" });
  await cell(page, "B2").click();
  await cell(page, "B4").click({ modifiers: ["Shift"] });
  const grip = await page.locator("#fill-handle").boundingBox();
  const to = await cell(page, "B6").boundingBox();
  await page.mouse.move(grip.x + 3, grip.y + 3);
  await page.mouse.down();
  await page.mouse.move(to.x + 20, to.y + 8, { steps: 5 });
  await page.mouse.up();
  await until(async () => (await column("B")) === "1,8,2,9,3", { what: "the pattern to go on down the rows on show" });
  // Another sheet starts without the filter, and without saying it has one.
  await app.call("sheet_edit", { action: "add", name: "Two", to: null, index: null });
  await page.getByText("Two", { exact: true }).first().click();
  await until(async () => !(await page.locator("body").innerText()).includes("Showing A = red"), { what: "the filter to end" });
});

await check("typing over a chart keeps it and says how to replace it", async (app) => {
  const { page } = app;
  await app.call("paste_text", { at: "A1", text: "M\tN\na\t1\nb\t2" });
  const at = await app.call("new_chart", { from: "A1", to: "B3" });
  await page.waitForSelector(".chart");
  await page.locator(".chart").first().click({ position: { x: 60, y: 120 } });
  await page.keyboard.type("hello");
  await page.keyboard.press("Enter");
  await until(async () => (await page.locator("body").innerText()).includes("This cell holds a chart"), { what: "the reason" });
  const kept = (await app.call("get_board")).cells.find((c) => c.name === at);
  assert.equal(kept.state, "ok");
  assert.ok(kept.chart);
  // A cell under the chart shows no fill handle through it.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await until(async () => page.locator("#fill-handle").isHidden(), { what: "the handle to stay under the chart" });
  await cell(page, "A2").click();
  await until(async () => page.locator("#fill-handle").isVisible(), { what: "the handle beside it" });
});

await check("numbers of any size draw, and the axis tells them apart", async (app) => {
  await put(app, "A1", "k|v\na|1e308\nb|-1e308\nc|0");
  await put(app, "B10", "v\n0.0000001\n0.0000002");
  await app.call("set_cell", { name: "D2", content: "= chart('column', 'Big', A1:B4)" });
  await app.call("set_cell", { name: "D15", content: "= chart('line', 'Small', B10:B12)" });
  await chart(app, "D15").waitFor();
  for (const n of ["D2", "D15"]) {
    const ticks = await chart(app, n).locator(".chart-tick").allTextContents();
    assert.ok(ticks.length > 2 && ticks.length < 12 && new Set(ticks).size === ticks.length, `${n}: ${ticks}`);
    assert.doesNotMatch(await chart(app, n).innerHTML(), /NaN|Infinity/);
  }
});

const failed = results.filter(([, r]) => r !== "ok");
console.log(`\n${results.length - failed.length}/${results.length} ok`);
process.exit(failed.length ? 1 : 0);
