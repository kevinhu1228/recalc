// Restart to Update, for real: builds this checkout as a 0.1.0 app and a
// signed 0.1.1 update, serves the update from here, has the 0.1.0 app install
// it, and checks the app comes back as 0.1.1 with its board. macOS (the .app)
// and Linux (the AppImage; needs a display, so `xvfb-run` on a server). Free,
// but two app builds (a few minutes). The update is signed with a key made for
// this run, and both builds trust that key only: the real update key isn't used.
// `node update-install.mjs`; TAURI_CLI names another way to run the Tauri CLI.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { chmodSync, cpSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync } from "node:fs";
import { createHash } from "node:crypto";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const tauri = join(here, "../src-tauri");
const linux = process.platform === "linux";
const bundles = join(here, "../../target/debug/bundle", linux ? "appimage" : "macos");
// The real path: the updater refuses to run from behind a symlink (/var → /private/var).
const scratch = realpathSync(mkdtempSync(join(tmpdir(), "recalc-update-")));
const [cli, ...cliArgs] = (process.env.TAURI_CLI ?? "cargo tauri").split(" ");
const tauriCli = (args, env = {}) =>
  execFileSync(cli, [...cliArgs, ...args], { cwd: tauri, env: { ...process.env, ...env }, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
// A key for this run. Both builds carry its public half in place of the real one.
tauriCli(["signer", "generate", "--ci", "-p", "", "-f", "-w", join(scratch, "test.key")]);
const key = readFileSync(join(scratch, "test.key"), "utf8");
const pubkey = readFileSync(join(scratch, "test.key.pub"), "utf8").trim();
const build = (config, env = {}) =>
  tauriCli(["build", "--debug", "--bundles", linux ? "appimage" : "app", "--config", JSON.stringify({ ...config, plugins: { updater: { pubkey } } })], env);
const plistVersion = (app) => execFileSync("/usr/libexec/PlistBuddy", ["-c", "Print :CFBundleShortVersionString", join(app, "Contents/Info.plist")], { encoding: "utf8" }).trim();
const sha = (file) => createHash("sha256").update(readFileSync(file)).digest("hex");
const built = (ext) => {
  const name = readdirSync(bundles).find((f) => f.endsWith(ext));
  assert.ok(name, `no ${ext} in ${bundles}`);
  return join(bundles, name);
};

console.log("building the 0.1.1 update…");
build({ version: "0.1.1", bundle: { createUpdaterArtifacts: true } }, { TAURI_SIGNING_PRIVATE_KEY: key, TAURI_SIGNING_PRIVATE_KEY_PASSWORD: "" });
// What the updater downloads: the .app in a tarball, or the AppImage itself.
const artifact = linux ? "recalc.AppImage" : "recalc.app.tar.gz";
const update = linux ? built("_0.1.1_amd64.AppImage") : join(bundles, artifact);
cpSync(update, join(scratch, artifact));
const signature = readFileSync(`${update}.sig`, "utf8");
const updateSha = sha(join(scratch, artifact));
console.log("building the 0.1.0 app…");
build({ version: "0.1.0" });
const installed = linux ? join(scratch, "Applications/recalc.AppImage") : join(scratch, "Applications/recalc.app");
if (linux) {
  cpSync(built("_0.1.0_amd64.AppImage"), installed);
  chmodSync(installed, 0o755);
  assert.notEqual(sha(installed), updateSha);
} else {
  cpSync(join(bundles, "recalc.app"), installed, { recursive: true });
  assert.equal(plistVersion(installed), "0.1.0");
}
/** Whether the copy on disk is the update now. */
const replaced = () => (linux ? sha(installed) === updateSha : plistVersion(installed) === "0.1.1");

const server = createServer((req, res) => {
  const port = server.address().port;
  if (req.url === "/latest.json") {
    const plat = { signature, url: `http://127.0.0.1:${port}/${artifact}` };
    res.end(JSON.stringify({ version: "0.1.1", notes: "The test update.", pub_date: new Date().toISOString(), platforms: { "darwin-aarch64": plat, "darwin-x86_64": plat, "linux-x86_64": plat } }));
  } else if (req.url === `/${artifact}`) {
    res.end(readFileSync(join(scratch, artifact)));
  } else {
    res.statusCode = 404;
    res.end();
  }
});
await new Promise((r) => server.listen(0, "127.0.0.1", r));

// lib.mjs reads RECALC_BIN when it loads: the installed 0.1.0 app.
process.env.RECALC_BIN = linux ? installed : join(installed, "Contents/MacOS/recalc");
const { board, open, until } = await import("./lib.mjs");
const dir = board();
const app = await open(dir, { env: { RECALC_UPDATE_URL: `http://127.0.0.1:${server.address().port}/latest.json`, RECALC_UPDATE_DELAY_MS: "3600000" } });
let ok = false;
try {
  await app.call("set_cell", { name: "A1", content: "kept across the update" });
  assert.equal((await app.call("update_status")).current, "0.1.0");
  const found = await app.call("check_update");
  assert.equal(found.version, "0.1.1");
  assert.equal(found.can_install, true);
  // Installs, then restarts: this call never answers.
  void app.call("install_update").catch(() => {});
  await until(replaced, { timeout: 60000, what: "the copy on disk replaced" });
  // The restarted app runs from the same place, with the same bridge port.
  await until(async () => {
    try {
      return (await app.call("update_status")).current === "0.1.1";
    } catch {
      return false;
    }
  }, { timeout: 30000, what: "the app back as 0.1.1" });
  const cells = (await app.call("get_board")).cells;
  assert.equal(cells.find((c) => c.name === "A1")?.value, "kept across the update");
  ok = true;
  console.log("ok   Restart to Update installed 0.1.1 over 0.1.0 and the app came back with its board");
} catch (e) {
  console.log(`FAIL ${e.stack ?? e}`);
  console.log(app.log().slice(-3000));
} finally {
  await app.close();
  // The restarted process isn't the one lib.mjs started.
  try {
    execFileSync("pkill", ["-f", linux ? scratch : join(installed, "Contents/MacOS/recalc")]);
  } catch {}
  server.close();
  if (!process.env.RECALC_E2E_KEEP) rmSync(scratch, { recursive: true, force: true });
}
process.exit(ok ? 0 : 1);
