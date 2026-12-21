// Running answers again in the real app with a stand-in agent: the list of what
// changed, Put Back, Done, Undo, Review, verified cells, and Adopt. Free.
// `cargo build -p recalc-desktop`, then `node rerun.mjs`.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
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
    console.log(`FAIL ${name}\n     ${String(e.stack ?? e).split("\n").slice(0, 30).join("\n     ")}`);
    const boxes = await app.page.evaluate(() => ["main", "#grid", "#inspector", "#inspector-title", "#inspector-body", "#inspector-body button", "#statusbar", ".sheet-tabs", "#side"].map((q) => { const e = document.querySelector(q); const r = e?.getBoundingClientRect(); return `${q}: ${r ? [r.x, r.y, r.width, r.height].map(Math.round).join(" ") + " overflow " + getComputedStyle(e).overflowY + " scroll " + e.scrollTop + "/" + e.scrollHeight : "none"}`; }).concat(`window ${innerWidth}x${innerHeight} font ${getComputedStyle(document.body).fontFamily}`)).catch((x) => [String(x)]);
    console.log("     boxes: " + boxes.join("\n     boxes: "));
  }
}

const dir = board();
mkdirSync(join(dir, ".recalc"), { recursive: true });
mkdirSync(join(dir, "ans"));
writeFileSync(join(dir, ".recalc/config.toml"), `[agents]
standin = "sleep 0.2; cat ans/$RECALC_AGENT"
shown = "printf %s {task} | grep -c Recorded; true"
count = "echo x >> n.txt; wc -l < n.txt"
slow = "sleep 1; echo same"
broken = "test -f fixed && echo same"
`);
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
const row = (n) => page.locator(`#tray .change-row[data-name='${n}']`);
const rows = () => page.locator("#tray .change-row").count();
const answers = async (list) => Promise.all(list.map(get));

await check("running current answers again compares them; what still holds is left alone", async () => {
  says("B2", "Either party may end it on 60 days' written notice.");
  says("B3", "Either party may end it on 30 days' written notice");
  says("B4", "It cannot be ended early.");
  await page.locator("#tab-decisions").click();
  await cell(page, "B2").click();
  await cell(page, "B4").click({ modifiers: ["Shift"] });
  await page.locator("#inspector-body button", { hasText: "Run again" }).click();
  await until(async () => /2 answers changed/.test((await page.textContent("#tray .rerun-title").catch(() => "")) ?? ""), { what: "the list" });
  await idle();
  await until(async () => (await page.textContent("#tray .rerun-rest")) === "1 the same", { what: "the rest" });
  assert.equal(await rows(), 2);
  assert.equal(await page.locator("#tray .change-question").allTextContents().then((t) => t.join()), "Notice period");
  assert.match(await row("B2").textContent(), /acme\.md.*30 days.*60 days/);
  assert.equal(await page.textContent("#needs-count"), "1", "a re-run counts once");
  assert.equal(await cell(page, "B2").locator(".change-dot").count(), 1);
  assert.equal(await cell(page, "B3").locator(".change-dot").count(), 0);
  const fresh = await page.locator("#tray .need-done").evaluateAll((els) => els.map((e) => e.dataset.name));
  assert.ok(!fresh.some((n) => n.startsWith("B")), `its answers aren't also listed as new: ${fresh}`);
  await cell(page, "B3").click();
  assert.match(await page.textContent("#inspector-body"), /same answer/);
  await row("B2").click();
  await until(async () => (await page.locator("#namebox").textContent()) === "B2", { what: "the row to select its cell" });
  assert.equal(await page.locator("#inspector-body del").allTextContents().then((t) => t.join("")), "30");
  assert.equal(await page.locator("#inspector-body ins").allTextContents().then((t) => t.join("")), "60");
  assert.ok(await row("B2").evaluate((e) => e.classList.contains("on")), "the list shows where you are");
  await app.shot("rerun-changes");
});

await check("Put Back keeps its line until Done, can be reversed, and Done accepts the rest in one undo", async () => {
  await row("B4").hover();
  await row("B4").locator("button", { hasText: "Put back" }).click();
  await until(async () => (await get("B4")).value.includes("30 days"), { what: "the old answer" });
  assert.equal(await rows(), 2, "the line stays");
  assert.match(await row("B4").textContent(), /Old answer put back/);
  assert.equal(await cell(page, "B4").locator(".change-dot").count(), 0);
  await row("B4").click();
  await app.shot("rerun-put-back");
  await page.locator("#inspector-body button", { hasText: "Use new" }).click();
  await until(async () => (await get("B4")).value.includes("cannot"), { what: "the new answer again" });
  await app.menu("cell.put_back");
  await until(async () => (await get("B4")).value.includes("30 days"), { what: "the old answer again" });
  await page.locator("#tray .rerun-head button", { hasText: "Done" }).click();
  await until(async () => (await answers(["B2", "B4"])).every((c) => !c.before), { what: "Done" });
  const [b2, b4] = await answers(["B2", "B4"]);
  assert.match(b2.value, /60 days/);
  assert.match(b4.value, /30 days/);
  assert.equal(await rows(), 0);
  await app.call("undo");
  await until(async () => (await rows()) === 2, { what: "the list to come back" });
  assert.equal((await get("B4")).before.restored, true);
  await page.locator("#tray .rerun-head button", { hasText: "Done" }).click();
  await until(async () => (await rows()) === 0, { what: "the list to clear" });
});

await check("Review steps through the changes from the keyboard", async () => {
  says("B2", "Notice is 10 days.");
  says("B3", "Notice is 20 days.");
  await app.call("run_selection", { names: ["B2", "B3", "B4"], all: true });
  await idle();
  await until(async () => (await rows()) === 3, { what: "three changes" });
  await page.locator("#tray .rerun-head button", { hasText: "Review" }).click();
  const at = async (n) => until(async () => (await page.locator("#namebox").textContent()) === n, { what: `the review at ${n}` });
  await at("B2");
  assert.match(await page.textContent(".review-bar"), /Reviewing 1 of 3.*P put back/);
  await page.keyboard.press("j");
  await at("B3");
  await page.keyboard.press("p");
  await at("B4");
  assert.match((await get("B3")).value, /30 days/);
  await page.keyboard.press("j");
  await until(async () => /1 put back/.test(await page.textContent("#inspector-body")), { what: "the review to end" });
  await app.menu("cell.accept_changes");
  await until(async () => (await rows()) === 0, { what: "the list to clear" });
});

await check("a verified answer isn't replaced: the new one is suggested, and adopting it keeps the prompt", async () => {
  await app.call("set_mark", { names: ["C3"], kind: "verified" });
  says("C2", "Late invoices carry 1% a month.");
  says("C3", "Late invoices carry 2% a month.");
  await app.call("run_selection", { names: ["C2", "C3", "C4"], check: true });
  await idle();
  let c = await get("C3");
  assert.match(c.value, /1%/);
  assert.equal(c.pending_suggestions.length, 1);
  await until(async () => /1 suggested, 2 the same/.test((await page.textContent("#tray .rerun-rest").catch(() => "")) ?? ""), { what: "the summary" });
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

await check("Run Again in the menu re-runs current answers, and is off with nothing to re-run", async () => {
  await cell(page, "B4").click();
  const before = (await get("B4")).provenance.at;
  await app.menu("cell.run_again");
  await until(async () => (await get("B4")).provenance.at > before, { what: "the re-run" });
  await idle();
  await cell(page, "A2").click();
  await page.locator("#toolbar .split-caret").first().click();
  const item = page.locator("#ctx .item", { hasText: "Run Again" });
  assert.match((await item.getAttribute("class")) ?? "", /disabled/);
  await page.keyboard.press("Escape");
});

await check("a plain re-run leaves verified cells alone, and only a check shows the last answer", async () => {
  const out = await app.call("run_selection", { names: ["C3"], all: true });
  assert.deepEqual(out.ran, []);
  await set("G2", "@shown('anything')");
  await app.call("run_selection", { names: ["G2"] });
  await idle();
  assert.equal((await get("G2")).value, "0");
  await app.call("run_selection", { names: ["G2"], all: true });
  await idle();
  assert.equal((await get("G2")).value, "0", "Run is the prompt as written");
  await app.call("run_selection", { names: ["G2"], check: true });
  await idle();
  assert.equal((await get("G2")).value, "1", "a check adds the last answer");
  await app.menu("cell.accept_changes");
});

await check("Undo of a decision leaves a newer answer alone, and the steps under it still work", async () => {
  const again = async (text) => {
    says("B2", text);
    await app.call("run_selection", { names: ["B2"], all: true });
    await idle();
  };
  await set("H1", "mine");
  await again("First.");
  await app.call("settle_changes", { names: ["B2"], keep: false });
  await again("Second.");
  await assert.rejects(app.call("undo"), /changed since/);
  assert.equal((await get("B2")).value, "Second.");
  await app.call("undo");
  assert.equal((await get("H1"))?.value ?? "", "");
  await app.menu("cell.accept_changes");
});

await check("changes on other sheets are listed under their own sheet, and Next reaches every one", async () => {
  const there = ["B2", "Two!B2", "Three!B2"];
  for (const s of ["Two", "Three"]) {
    await app.call("sheet_edit", { action: "add", name: s });
    await set(`${s}!A2`, "Q1/Q2 plan");
    await set(`${s}!B1`, "Status");
    await set(`${s}!B2`, "@count('x')");
  }
  await app.call("run_selection", { names: there, all: true });
  await idle();
  says("B2", "Third.");
  await app.call("run_selection", { names: there, all: true });
  await idle();
  await until(async () => (await rows()) === 3, { what: "three changes" });
  assert.deepEqual(await page.locator("#tray .change-question").allTextContents(), ["Notice period", "Two: Status", "Three: Status"]);
  assert.match(await page.locator("#tray .change-row").nth(1).textContent(), /^Q1\/Q2 plan/);
  const sheet = () => page.locator("#sheet-tabs .active, .sheet-tab.active").first().textContent();
  const seen = [];
  for (let i = 0; i < 3; i++) {
    await app.menu("cell.next_change");
    seen.push((await sheet()).trim());
  }
  assert.deepEqual([...new Set(seen)].sort(), ["Sheet1", "Three", "Two"]);
  await page.locator("#tray .rerun-head button", { hasText: "Review" }).click();
  await page.keyboard.press("j");
  await page.keyboard.press("j");
  await page.keyboard.press("p");
  await until(async () => (await get("Three!B2")).before?.restored, { what: "the third sheet's answer to go back" });
  assert.equal((await get("Two!B2")).before.restored, undefined);
  await app.shot("rerun-sheets");
});

await check("a re-run finished while you're in another app sends one notification that says what happened", async () => {
  const sent = [];
  await page.route("**/invoke", (route) => {
    const { cmd, args } = JSON.parse(route.request().postData() ?? "{}");
    if (cmd === "notify") sent.push(`${args.title}: ${args.body}`);
    return route.continue();
  });
  const away = (yes) => page.evaluate((v) => { document.hasFocus = () => !v; }, yes);
  writeFileSync(join(dir, "fixed"), "");
  for (const n of ["J2", "J3", "J4"]) await set(n, "@slow('x')");
  await set("J5", "@broken('x')");
  const J = ["J2", "J3", "J4", "J5"];
  await app.call("run_selection", { names: J });
  await idle();
  await app.menu("cell.accept_changes");
  await page.waitForTimeout(10500); // past the gap between notifications
  sent.length = 0;
  const run = async (names, mid = async () => {}) => {
    sent.length = 0;
    await app.call("run_selection", { names, all: true });
    await mid();
    await idle();
    await page.waitForTimeout(10500);
    return [...sent];
  };
  const got = {};
  await away(false);
  got.focused = await run(J);
  await away(true);
  got.same = await run(J);
  got.stopped = await run(["J2", "J3"], async () => { await page.waitForTimeout(300); for (const n of ["J2", "J3"]) await app.call("stop", { name: n }).catch((e) => console.log(String(e))); });
  says("B2", "Fourth.");
  got.changed = await run(["B2", "J2"]);
  got.leftover = await run(["J2", "J3"]);
  await app.menu("cell.accept_changes");
  execFileSync("rm", [join(dir, "fixed")]);
  got.failed = await run(["J2", "J5"]);
  if (process.env.DEBUG) console.log(got);
  assert.deepEqual(got, {
    focused: [],
    same: ["No answers changed: 4 the same"],
    stopped: [],
    changed: ["1 answer changed: 1 the same"],
    leftover: ["No answers changed: 2 the same"],
    failed: ["1 run failed: 1 the same"],
  });
  await away(false);
  await page.unroute("**/invoke");
});

await check("an edit or a delete while a cell runs again doesn't leave it counted as running, and Done ends the list", async () => {
  await set("H2", "@slow('one')");
  await set("H3", "@slow('two')");
  says("H4", "first");
  await set("H4", "@standin('three')");
  await app.call("run_selection", { names: ["H2", "H3", "H4"] });
  await idle();
  says("H4", "second");
  await app.call("run_selection", { names: ["H2", "H3", "H4"], all: true });
  await until(async () => (await get("H2")).state === "computing", { what: "H2 to start" });
  await set("H2", "@slow('another question')");
  await app.call("delete_cells", { names: ["H3"] });
  await until(async () => (await get("H4")).before, { what: "H4's new answer" });
  const tally = (await app.call("get_board")).refresh.cells;
  assert.ok(!Object.values(tally).includes("running"), `nothing is still running: ${JSON.stringify(tally)}`);
  const head = page.locator("#tray .rerun-head");
  await until(async () => (await head.locator("button", { hasText: "Done" }).count()) === 1, { what: "Done to be offered" });
  await head.locator("button", { hasText: "Done" }).click();
  await until(async () => (await head.count()) === 0, { what: "the list to close, with no summary left to dismiss" });
  await app.call("delete_cells", { names: ["H2", "H4"] });
});

await check("nothing went wrong in the window", async () => assert.deepEqual(app.errors, []));
await app.close();
console.log(`\n${passed} of ${passed + failed} passed`);
process.exit(failed ? 1 : 0);
