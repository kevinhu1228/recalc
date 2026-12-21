// Undo in the window: an agent's answer comes back with its flag, from the
// keyboard, without running the agent again. Free (a scripted agent).
// `cargo build -p recalc-desktop`, then `node undo.mjs`.
import assert from "node:assert/strict";
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { board, open, until } from "./lib.mjs";

const dir = board();
mkdirSync(join(dir, ".recalc"), { recursive: true });
writeFileSync(join(dir, ".recalc/config.toml"), '[agents]\nmine = "echo x >> runs.txt; echo answer"\n');
const runs = () => (existsSync(join(dir, "runs.txt")) ? readFileSync(join(dir, "runs.txt"), "utf8").trim().split("\n").length : 0);
const app = await open(dir);
if (await app.page.isVisible("#overlay")) await app.page.keyboard.press("Escape");
const get = async (n) => (await app.call("get_board")).cells.find((c) => c.name === n);
await app.call("set_cell", { name: "A2", content: "lease.pdf" });
await app.call("set_cell", { name: "B2", content: "@mine('read {A2}')" });
await app.call("set_cell", { name: "C2", content: "= {B2} & '!'" });
await app.call("run_selection", { names: ["B2"] });
await until(async () => (await get("B2")).value === "answer", { what: "the answer" });
await app.call("set_mark", { names: ["B2"], kind: "flagged", note: "check the date" });
await until(async () => (await get("B2")).mark?.kind === "flagged", { what: "the flag" });

const back = async (how) => {
  await until(async () => {
    const [b, c] = [await get("B2"), await get("C2")];
    return b?.value === "answer" && b.state === "ok" && b.mark?.kind === "flagged" && c?.value === "answer!";
  }, { what: `the whole answer back after ${how}` });
  await until(async () => /answer/.test(await app.page.locator(".cell[data-name='B2']").textContent()), { what: "it in the grid" });
};
await app.page.locator(".cell[data-name='B2']").click();
await app.page.keyboard.press("Backspace");
await until(async () => !(await get("B2"))?.value, { what: "the delete" });
await app.menu("edit.undo");
await back("Delete");
await app.menu("edit.redo");
await until(async () => !(await get("B2")), { what: "redo to delete it again" });
await app.menu("edit.undo");
await back("redo and undo");
await app.page.locator(".cell[data-name='B2']").click();
await app.page.keyboard.type("oops");
await app.page.keyboard.press("Enter");
// Typing over an agent cell asks what was meant; Pin replaces it.
await until(async () => (await get("B2")).state === "awaiting", { what: "the question about typing over it" });
const pin = (await get("B2")).decision.options.findIndex((o) => o.value === "pin");
await app.call("resolve_decision", { name: "B2", index: pin });
await until(async () => (await get("B2")).value === "oops", { what: "the typed value" });
await app.menu("edit.undo");
await back("typing over it");
assert.equal(runs(), 1, "the agent ran once");
assert.deepEqual(app.errors, []);
await app.close();
console.log("ok   undo brings an agent's answer back with its flag\n\n1 of 1 passed");
