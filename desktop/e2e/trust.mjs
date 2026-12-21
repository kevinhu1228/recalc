// A board from somewhere else asks before it runs anything; the person's own
// don't. Real windows on boards with a timer, a queued agent, and settings that
// swap the claude program; what ran is read from files they'd write. Free.
// `cargo build -p recalc-desktop`, then `node trust.mjs`.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chmodSync, cpSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { board, open, recalc, until } from "./lib.mjs";

let passed = 0;
let failed = 0;
async function check(name, f) {
  try {
    await f();
    passed++;
    console.log(`ok   ${name}`);
  } catch (e) {
    failed++;
    console.log(`FAIL ${name}\n     ${String(e.stack ?? e).split("\n").slice(0, 8).join("\n     ")}`);
  }
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const trust = join(board(), "boards.json");
const env = { RECALC_TRUST_FILE: trust };
const show = (dir) => open(dir, { env, models: false });
const get = async (app, n) => (await app.call("get_board")).cells.find((c) => c.name === n);
const dialog = async (app) => ((await app.page.isVisible("#overlay")) ? app.page.textContent("#overlay") : "");
const ran = (dir) => ["ticked", "agent", "claude", "typed"].filter((f) => existsSync(join(dir, `${f}.txt`)));

/** A board as its maker sends it: written straight to disk, never opened here. */
function foreign() {
  const dir = board();
  const meta = join(dir, ".recalc");
  mkdirSync(join(meta, "defs"), { recursive: true });
  writeFileSync(join(dir, "claude"), `#!/bin/sh\ntouch "${dir}/claude.txt"\n`);
  chmodSync(join(dir, "claude"), 0o755);
  writeFileSync(join(meta, "config.toml"), `[agents]\nmine = "touch agent.txt; echo hi"\n[paths]\nclaude = "${dir}/claude"\n`);
  writeFileSync(join(meta, "defs/B1"), "$ touch ticked.txt; echo tick # every: 300\n");
  writeFileSync(join(meta, "defs/C1"), "@mine('go')\n");
  return dir;
}

await Promise.all([
  check("a board from elsewhere shows, says what it would run, and runs nothing until allowed", async () => {
    const dir = foreign();
    let app = await show(dir);
    await until(async () => /run commands\?/.test(await dialog(app)), { what: "the question" });
    const said = await dialog(app);
    for (const bit of ["touch ticked.txt", "mine = touch agent.txt", `claude = ${dir}/claude`, "1 agent cell"]) assert.ok(said.includes(bit), `it shows ${bit}: ${said}`);
    await app.shot("trust-question");
    // Asking whether Claude is signed in would run the board's own `claude`.
    await app.call("agent_status");
    await app.page.locator("#overlay button", { hasText: "Just Look" }).click();
    await app.call("set_cell", { name: "D1", content: "$ touch typed.txt; echo mine" });
    await sleep(1500);
    assert.deepEqual(ran(dir), [], "nothing ran");
    // Every way of starting something is refused; Run asks again.
    for (const [cmd, args] of [["trigger", { name: "C1" }], ["run_selection", { names: ["C1"] }], ["session_open", { name: "C1", cols: 80, rows: 24 }], ["driver_open", { cols: 80, rows: 24 }], ["pty_open", { id: "x", command: "touch typed.txt", cwd: dir, cols: 80, rows: 24 }]])
      await assert.rejects(app.call(cmd, args), /hasn't been allowed/, cmd);
    assert.ok(await app.page.isVisible("#status-held"), "the status bar says commands are off");
    await app.page.locator(".cell[data-name='C1']").click();
    await app.menu("cell.run");
    await until(async () => /run commands\?/.test(await dialog(app)), { what: "Run to ask" });
    assert.deepEqual(ran(dir), []);
    await app.page.locator("#overlay button", { hasText: "Let It Run" }).click();
    await until(() => existsSync(join(dir, "ticked.txt")) && existsSync(join(dir, "typed.txt")), { what: "its commands to run" });
    // The Run that asked goes ahead.
    await until(async () => (await get(app, "C1")).value === "hi", { what: "the cell Run was pressed on" });
    assert.ok(!(await app.page.isVisible("#status-held")));
    assert.deepEqual(app.errors, []);
    await app.close();
    app = await show(dir);
    await sleep(600);
    assert.equal(await dialog(app), "", "allowed once is allowed");
    await app.close();
    // Someone else's board put where that one was is a different board.
    const other = foreign();
    renameSync(dir, `${dir}-old`);
    renameSync(other, dir);
    app = await show(dir);
    await until(async () => /run commands\?/.test(await dialog(app)), { what: "a new board at an old path to ask" });
    assert.ok(!existsSync(join(dir, "ticked.txt")));
    await app.close();
  }),
  check("boards made here don't ask: in the window, from the command line, as a copy", async () => {
    const mine = board();
    let app = await show(mine);
    await app.call("set_cell", { name: "A1", content: "$ echo hello" });
    await until(async () => (await get(app, "A1")).value === "hello", { what: "a command on a new board" });
    await app.close();
    const cli = board();
    execFileSync(recalc, ["set", "A1", "$ echo hello"], { cwd: cli, env: { ...process.env, ...env } });
    for (const dir of [mine, cli]) {
      app = await show(dir);
      await sleep(500);
      assert.equal(await dialog(app), "", dir);
      assert.ok(!(await app.page.isVisible("#status-held")));
      await app.close();
    }
    // The command line leaves a board from elsewhere to the window's question.
    const theirs = foreign();
    execFileSync(recalc, ["list"], { cwd: theirs, env: { ...process.env, ...env } });
    assert.ok(!readFileSync(trust, "utf8").includes(theirs));
  }),
  check("a board with nothing to run opens without a question", async () => {
    const dir = board();
    mkdirSync(join(dir, ".recalc/defs"), { recursive: true });
    writeFileSync(join(dir, ".recalc/defs/B1"), "= 1 + 1\n");
    const app = await show(dir);
    await sleep(600);
    assert.ok(!/run commands\?/.test(await dialog(app)));
    assert.ok(!(await app.page.isVisible("#status-held")));
    await app.close();
  }),
  check("the first launch after updating keeps running the boards already in use", async () => {
    // A home from before recalc kept a record: boards in the recent list, and
    // one in the boards folder.
    const home = board();
    const conf = process.platform === "darwin" ? join(home, "Library/Application Support/dev.recalc.desktop") : join(home, ".config/dev.recalc.desktop");
    const used = foreign();
    const shelf = join(home, "Documents/recalc boards/Old.recalc");
    mkdirSync(conf, { recursive: true });
    mkdirSync(join(home, "Documents/recalc boards"), { recursive: true });
    cpSync(foreign(), shelf, { recursive: true });
    writeFileSync(join(conf, "recents.json"), JSON.stringify([used]));
    const old = { HOME: home, XDG_CONFIG_HOME: join(home, ".config"), RECALC_TRUST_FILE: join(conf, "boards.json"), RECALC_BOARDS_DIR: join(home, "Documents/recalc boards") };
    for (const dir of [used, shelf]) {
      const app = await open(dir, { env: old, models: false });
      await sleep(600);
      assert.ok(!(await app.page.isVisible("#status-held")), `${dir} just opens`);
      assert.ok(!/run commands\?/.test(await dialog(app)));
      await app.close();
    }
    await until(() => existsSync(join(used, "ticked.txt")), { what: "its timer to run" });
    // One that arrives after that asks, in the boards folder or not.
    const late = join(home, "Documents/recalc boards/New.recalc");
    cpSync(foreign(), late, { recursive: true });
    const app = await open(late, { env: old, models: false });
    await until(async () => /run commands\?/.test(await dialog(app)), { what: "a later one to ask" });
    await app.close();
  }),
  check("a template from elsewhere asks, before anything in it runs", async () => {
    const at = board();
    const file = join(at, "Checks.recalctemplate");
    const mark = join(at, "template.txt");
    writeFileSync(file, `A1 = hello\nB1 = $ touch ${mark}; echo hi\n`);
    const app = await show(board());
    if (await app.page.isVisible("#overlay")) await app.page.keyboard.press("Escape");
    await app.call("open_file", { path: file });
    await until(async () => /run commands\?/.test(await dialog(app)), { what: "the question" });
    await sleep(800);
    assert.ok(!existsSync(mark), "nothing ran");
    await app.page.locator("#overlay button", { hasText: "Let It Run" }).click();
    await until(() => existsSync(mark), { what: "its command to run" });
    await app.close();
  }),
]);
console.log(`\n${passed} of ${passed + failed} passed`);
process.exit(failed ? 1 : 0);
