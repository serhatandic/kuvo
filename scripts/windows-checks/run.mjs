import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const { kind, files: filters, pattern } = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const native = process.platform === "win32";
if (kind !== "conformance") throw new Error("Only native conformance checks are supported.");
{
  const repo = path.resolve("..");
  const runner = path.join(repo, "protocol", "conformance");
  const index = fs.readFileSync(path.join(runner, "index.js"), "utf8");
  const registered = new Map([...index.matchAll(/^\s*\["([a-z0-9-]+)", "\.\/([^"]+\.test\.mjs)"\],/gm)]
    .map(match => match.slice(1)));
  const files = new Map(registered);
  // Include cases not yet named in the directory's index; aliases run only once.
  const indexed = new Set(registered.values());
  for (const name of fs.readdirSync(runner).sort()) {
    if (name.endsWith(".test.mjs") && !indexed.has(name)) files.set(name.slice(0, -9), name);
  }
  const { scenarioParts } = await import(pathToFileURL(path.join(runner, "scenario-parts.mjs")).href);
  const selected = filters.length ? filters.flatMap(scenarioParts) : [...files.keys()];
  const areas = [];
  const seen = new Set();
  for (const area of selected) {
    if (!files.has(area)) throw new Error(`Unknown conformance area: ${area}`);
    const file = files.get(area);
    if (!seen.has(file)) { seen.add(file); areas.push(area); }
  }
  const binary = path.join(repo, ".windows-checks", native ? "kuvo-box.exe" : "kuvo-box");
  // Run the published engine with stand-in models, never with installed accounts.
  async function pinnedEngine() {
    // The historical conformance scenarios were recorded on 2.2.6. This is a test
    // input, not the version installed or required by a Rust release.
    const version = "2.2.6";
    const metadata = await fetch(`https://registry.npmjs.org/@opencode/cli-${native ? "windows" : "linux"}-x64/${version}`);
    if (!metadata.ok) throw new Error("OpenCode fixture metadata unavailable.");
    const {dist} = await metadata.json();
    const build = {url: dist.tarball, integrity: dist.integrity};
    const folder = fs.mkdtempSync(path.join(process.env.TEMP, "opencode-"));
    const archive = path.join(folder, "engine.tgz");
    const reply = await fetch(build.url);
    if (!reply.ok) throw new Error(`OpenCode download failed: ${reply.status}`);
    const bytes = Buffer.from(await reply.arrayBuffer());
    if (`sha512-${createHash("sha512").update(bytes).digest("base64")}` !== build.integrity) {
      throw new Error("Wrong OpenCode package integrity.");
    }
    fs.writeFileSync(archive, bytes);
    const entry = `package/bin/opencode${native ? ".exe" : ""}`;
    const unpacked = spawnSync("tar", ["-xzf", archive, "-C", folder, entry], { stdio: "inherit" });
    if (unpacked.status !== 0) throw new Error("OpenCode package could not be unpacked.");
    fs.unlinkSync(archive);
    return path.join(folder, entry);
  }
  let engine, preparationFailed = false;
  if (!native && areas.includes("browser") && !process.env.KUVO_CONFORMANCE_CHROME_BUILD) {
    const build = path.join(process.env.TEMP, "browser-runtime");
    const prepared = spawnSync("node", [path.join(repo, ".windows-checks", "prepare-browser.mjs"), build], {
      cwd: repo, stdio: "inherit", env: { ...process.env, KUVO_BOX_BIN: binary },
    });
    if (prepared.status === 0) process.env.KUVO_CONFORMANCE_CHROME_BUILD = build;
    else {
      console.error("The pinned browser could not be prepared.");
      preparationFailed = true;
    }
  }
  if (areas.some(area => area.startsWith("engine-") || area.startsWith("agents-opencode")
      || ["compat-shim", "worktree-live", "bots-opencode", "agents-idle", "first-run", "settings"].includes(area))) {
    try { engine = await pinnedEngine(); }
    catch (error) { console.error("OpenCode fixture:", error.message); preparationFailed = true; }
  }
  // The released machine homes the updates area's Linux installer cases start from, made from the
  // staged tags as the coverage map says.
  if (!native && areas.includes("updates-install") && !process.env.KUVO_CONFORMANCE_RELEASED_MACHINES) {
    const cache = fs.mkdtempSync(path.join(process.env.TEMP, "released-machines-"));
    const generator = pathToFileURL(path.join(runner, "compat", "generate.mjs")).href;
    const made = spawnSync("node", ["--input-type=module", "-e",
      `const { generateRelease } = await import(${JSON.stringify(generator)});
       for (const tag of ["v0.7.2", "v0.8.0-beta.1"]) await generateRelease(tag, ${JSON.stringify(cache)} + "/" + tag, { app: false });`],
    { cwd: repo, stdio: "inherit", env: { ...process.env, KUVO_CONFORMANCE_TAGGED_ROOT: path.join(repo, ".windows-checks", "tagged") } });
    if (made.status === 0) process.env.KUVO_CONFORMANCE_RELEASED_MACHINES = cache;
    else { console.error("Released machine fixtures could not be made."); preparationFailed = true; }
  }
  const keeper = path.join(repo, ".windows-checks", `kuvo-keeper${native ? ".exe" : ""}`);
  const tally = { pass: 0, fail: 0, skipped: 0 };
  const failed = [], skippedAreas = [];
  for (const area of areas) {
    console.log(`\n=== ${area} ===`);
    const child = spawn("node", ["--test", "--test-reporter=tap", ...(pattern ? [pattern] : []), path.join(runner, files.get(area))], {
      cwd: repo, stdio: ["ignore", "pipe", "pipe"],
      env: {
        ...process.env, KUVO_BOX_BIN: binary, KUVO_CONFORMANCE_AREA: area,
        KUVO_CONFORMANCE_APP_BIN: path.join(repo, ".windows-checks", `kuvo-app-stand-in${native ? ".exe" : ""}`),
        ...(fs.existsSync(keeper) ? { KUVO_CONFORMANCE_KEEPER_BIN: keeper } : {}),
        KUVO_CONFORMANCE_BUN: "bun", KUVO_CONFORMANCE_AGENT_FIXTURE: "1",
        ...(fs.existsSync(path.join(repo, ".windows-checks", "bridge", "boxes.json")) ? { KUVO_CONFORMANCE_BRIDGE: path.join(repo, ".windows-checks", "bridge") } : {}),
        KUVO_CONFORMANCE_TAGGED_ROOT: path.join(repo, ".windows-checks", "tagged"),
        ...(engine ? { KUVO_CONFORMANCE_OPENCODE: engine, KUVO_CONFORMANCE_ENGINE: engine } : {}),
        // (On WSL the lead on another computer is the box under test too.)
        ...(!native && !process.env.KUVO_LEAD_BIN ? { KUVO_LEAD_BIN: binary } : {}),
      },
    });
    const lines = createInterface({ input: child.stdout });
    let empty = false, skipped = false;
    lines.on("line", line => {
      console.log(line);
      const match = /^# (pass|fail|skipped) (\d+)$/.exec(line);
      if (match) tally[match[1]] += Number(match[2]);
      if (line === "# tests 0") empty = true;
      if (/# SKIP\b/.test(line)) skipped = true;
    });
    child.stderr.pipe(process.stderr, { end: false });
    child.on("error", error => console.error(error));
    const status = await new Promise(resolve => child.once("close", resolve));
    if (status !== 0) failed.push(area);
    else if (empty && skipped) skippedAreas.push(area);
  }
  console.log(`Conformance (${native ? "Windows" : "WSL"}): ${tally.pass} pass, ${tally.fail} fail, ${tally.skipped} skip; ${failed.length} failed areas of ${areas.length}`);
  for (const area of failed) console.log(`Failed area: ${area}`);
  for (const area of skippedAreas) console.log(`Entire area skipped: ${area}`);
  if (preparationFailed) console.log("One or more fixture preparations failed.");
  await new Promise(resolve => process.stdout.write("", resolve));
  process.exit(failed.length || preparationFailed ? 1 : 0);
}
