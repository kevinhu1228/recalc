// An Excel workbook opened in the real app: values, live formulas, looks, the
// list of what stayed a value, and an unreadable file. Free.
// `cargo build -p recalc-desktop`, then `node workbook.mjs <workbook.xlsx>`.
import assert from "node:assert/strict";
import { existsSync, mkdtempSync, readdirSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { board, cell, open, until } from "./lib.mjs";

const file = process.argv[2];
assert.ok(file && existsSync(file), "usage: node workbook.mjs <workbook.xlsx>");
const app = await open(board());
const { page } = app;
if (await page.isVisible("#overlay")) await page.keyboard.press("Escape");
const get = async (n) => (await app.call("get_board")).cells.find((c) => c.name === n);
try {
  const bad = join(mkdtempSync(join(tmpdir(), "recalc-xlsx-")), "Broken.xlsx");
  writeFileSync(bad, "not a workbook");
  await assert.rejects(app.call("open_file", { path: bad }), /couldn't read .* as an Excel workbook/);
  const dir = await app.call("open_file", { path: file });
  assert.ok(dir, "a board folder comes back");
  assert.ok(!readdirSync(join(dir, "..")).some((n) => n.startsWith("Broken")), "a file that can't be read leaves no board");
  await page.locator("#overlay", { hasText: "kept as" }).waitFor();
  console.log((await page.textContent("#overlay"))?.trim());
  await app.shot("workbook-opened");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Escape");
  await page.locator("#overlay").waitFor({ state: "hidden" });
  await cell(page, "A1").waitFor();
  assert.ok(!(await page.isVisible("#overlay")), "no question about running commands");
  const shown = async (n) => (await cell(page, n).locator(".val").textContent())?.trim();
  console.log("B2 shows", await shown("B2"), "| E3 shows", await shown("E3"), "| E6 shows", await shown("E6"));
  assert.equal(await shown("E3"), "150.0%", "1.5 as a percent is 150%, as Excel shows it");
  await app.shot("workbook-first");
  // A formula from the workbook follows an edit made here.
  const sum = (await app.call("get_board")).cells.find((c) => c.source === "=SUM('Orders 2026'!B$1:B$100)");
  await app.call("set_cell", { name: "B2", content: "1250" });
  await until(async () => Number((await get(sum.name)).value) === Number(sum.value) + 1000, { what: "the total follows" });
  await page.locator("#sheets, #sheet-tabs, .sheet-tab", { hasText: "Import notes" }).last().click();
  await until(async () => (await shown("A2"))?.startsWith("Calc!"), { what: "the notes sheet" });
  await app.shot("workbook-notes");
  console.log("ok   a workbook opens, shows as Excel had it, and stays live");
} finally {
  await app.close();
}
process.exit(0);
