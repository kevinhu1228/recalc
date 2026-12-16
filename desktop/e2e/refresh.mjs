// Refresh in the real app with a stand-in agent: the dialog, the list of what
// changed, Keep, Put Back, Undo, verified cells, and Adopt. Free.
// `cargo build -p recalc-desktop`, then `node refresh.mjs`.
import assert from "node:assert/strict";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { board, cell, open, until } from "./lib.mjs";

process.setMaxListeners(50);
let passed = 0;
let failed = 0;
async function check(name, f) {
  const started = Date.now();
  try {
    await f();
    passed++;
    console.log(`ok   ${name} (${((Date.now() - started) / 1000).toFixed(1)}s)`);
  } catch (e) {
    failed++;
    console.log(`FAIL ${name}\n     ${String(e.stack ?? e).split("\n").slice(0, 8).join("\n     ")}`);
  }
}

const dir = board();
mkdirSync(join(dir, ".recalc"), { recursive: true });
mkdirSync(join(dir, "ans"));
writeFileSync(join(dir, ".recalc/config.toml"), '[agents]\nstandin = "sleep 0.2; cat ans/$RECALC_AGENT"\n');
const says = (n, text) => writeFileSync(join(dir, "ans", n), text);
const docs = ["acme.md", "birch.md", "cedar.md"];
for (const d of docs) writeFileSync(join(dir, d), "Either party may end this on 30 days' notice. Late invoices carry 1% a month.\n");
const app = await open(dir);
const { page } = app;
if (await page.isVisible("#overlay")) await page.keyboard.press("Escape");
const set = (name, content) => app.call("set_cell", { name, content });
const get = async (n) => (await app.call("get_board")).cells.find((c) => c.name === n);
const idle = () => until(async () => (await app.call("get_board")).cells.every((c) => c.state !== "computing" && c.state !== "queued"), { what: "the runs to finish" });
await set("A1", "Document");
await set("B1", "Notice period");
await set("C1", "Late payment");
for (const [i, d] of docs.entries()) {
  const r = i + 2;
  await set(`A${r}`, d);
  says(`B${r}`, "Either party may end it on 30 days' written notice.");
  says(`C${r}`, "Late invoices carry 1% a month.");
  for (const c of "BC") await set(`${c}${r}`, `@standin('{${c}$1} {$A${r}}')`);
}
const names = ["B2", "C2", "B3", "C3", "B4", "C4"];
await app.call("run_selection", { names });
await idle();
await app.call("set_cite", { name: "B2", file: "acme.md", quote: "30 days' notice" }).catch(() => {});
const row = (n) => page.locator(`#tray .need-change[data-name='${n}']`);
const press = (n, label) => row(n).locator("button", { hasText: label }).click();

await check("the dialog lists the question columns, and unticking one leaves it alone", async () => {
  says("B2", "Either party may end it on 60 days' written notice.");
  says("B3", "**Either party may end it on 30 days' written notice**");
  says("B4", "It cannot be ended early.");
  says("C2", "must not run");
  await cell(page, "A1").click();
  await app.menu("cell.refresh");
  await page.waitForSelector("#overlay:not([hidden])");
  assert.deepEqual(await page.locator("#overlay .value-row .value-text").allTextContents(), ["Notice period", "Late payment"]);
  await page.locator("#overlay .value-row", { hasText: "Late payment" }).click();
  await app.shot("refresh-dialog");
  await page.locator("#overlay button", { hasText: "Refresh 3" }).click();
  await idle();
  assert.equal((await get("C2")).value, "Late invoices carry 1% a month.");
});

await check("one summary and a row for each change, old beside new; what only looks different isn't listed", async () => {
  await until(async () => /2 changed, 1 unchanged/.test(await page.textContent("#tray .refresh-summary")), { what: "the summary" });
  assert.equal(await page.locator("#tray .need-change").count(), 2);
  assert.equal(await row("B2").locator("del").allTextContents().then((t) => t.join("")), "30");
  assert.equal(await row("B2").locator("ins").allTextContents().then((t) => t.join("")), "60");
  assert.match(await row("B2").textContent(), /acme\.md · Notice period/);
  assert.match(await row("B4").textContent(), /Was.*30 days.*Now.*cannot be ended/s);
  assert.equal(await page.textContent("#needs-count"), "1", "a refresh counts once");
  const fresh = await page.locator("#tray .need-done").evaluateAll((els) => els.map((e) => e.dataset.name));
  assert.ok(!fresh.some((n) => n.startsWith("B")), `its answers aren't also listed as new: ${fresh}`);
  assert.equal(await cell(page, "B2").locator(".mark-glyph.changed").count(), 1);
  assert.equal(await cell(page, "B3").locator(".mark-glyph.changed").count(), 0);
  await cell(page, "B2").click();
  assert.match(await page.textContent("#inspector-body"), /A refresh changed this answer/);
  await app.shot("refresh-changes");
});

await check("Put Back returns the old answer, Keep settles the new one, and Undo reopens the review", async () => {
  await press("B4", "Put back");
  await until(async () => (await get("B4")).value.includes("30 days"), { what: "the old answer" });
  assert.equal((await get("B4")).before, undefined);
  await cell(page, "B2").click();
  await app.menu("cell.keep_change");
  await until(async () => !(await get("B2")).before, { what: "the change to settle" });
  assert.match((await get("B2")).value, /60 days/);
  await until(async () => (await page.locator("#tray .need-change").count()) === 0, { what: "the list to empty" });
  await app.call("undo");
  await until(async () => (await get("B2")).before, { what: "the review to return" });
  await app.call("undo");
  assert.match((await get("B4")).value, /cannot be ended/);
  await until(async () => (await page.locator("#tray .need-change").count()) === 2, { what: "both changes listed again" });
  await page.locator("#tray .refresh-head button", { hasText: "Keep all 2" }).click();
  await until(async () => !(await get("B2")).before && !(await get("B4")).before, { what: "Keep All" });
});

await check("a verified answer isn't replaced: the new one is suggested, and adopting it keeps the prompt", async () => {
  await app.call("set_mark", { names: ["C3"], kind: "verified" });
  says("C2", "Late invoices carry 1% a month.");
  says("C3", "Late invoices carry 2% a month.");
  await app.call("refresh_answers", { names: ["C2", "C3", "C4"] });
  await idle();
  let c = await get("C3");
  assert.match(c.value, /1%/);
  assert.equal(c.pending_suggestions.length, 1);
  await until(async () => /1 suggested for verified cells, 2 unchanged/.test((await page.textContent("#tray .refresh-summary").catch(() => "")) ?? ""), { what: "the summary" });
  await page.locator("#tray .need-suggest button", { hasText: "Adopt" }).click();
  await until(async () => (await get("C3")).value.includes("2%"), { what: "the adopted answer" });
  c = await get("C3");
  assert.equal(c.source, "@standin('{C$1} {$A3}')");
  assert.equal(c.mark.kind, "verified");
  await app.call("undo");
  c = await get("C3");
  assert.match(c.value, /1%/);
  assert.equal(c.pending_suggestions.length, 1);
});

await check("nothing went wrong in the window", async () => assert.deepEqual(app.errors, []));
await app.close();
console.log(`\n${passed} of ${passed + failed} passed`);
process.exit(failed ? 1 : 0);
