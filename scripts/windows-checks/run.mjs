import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import { createHash } from "node:crypto";
import path from "node:path";
import { createInterface } from "node:readline";
import { pathToFileURL } from "node:url";

const { kind, files: filters, pattern } = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));
const native = process.platform === "win32";
if (kind === "conformance") {
  const repo = path.resolve("..");
  const runner = path.join(repo, "protocol", "conformance");
  const index = fs.readFileSync(path.join(runner, "index.js"), "utf8");
  const registered = new Map([...index.matchAll(/^\s*\["([a-z0-9-]+)", "\.\/([^"]+\.test\.mjs)"\],/gm)]
    .map(match => match.slice(1)));
  registered.set("engine-golden", "engine-golden.test.mjs");
  const files = new Map(registered);
  // Include cases not yet named in the directory's index; aliases run only once.
  const indexed = new Set(registered.values());
  for (const name of fs.readdirSync(runner).sort()) {
    if (name.endsWith(".test.mjs") && !indexed.has(name)) files.set(name.slice(0, -9), name);
  }
  const selected = filters.length ? filters : [...files.keys()];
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
  if (areas.some(area => area.startsWith("compat") || area === "stored-formats")) {
    const dependencies = spawnSync("bun", ["install", "--production", "--frozen-lockfile"], { stdio: "inherit" });
    if (dependencies.status !== 0) preparationFailed = true;
  }
  if (areas.some(area => area.startsWith("engine-") || area.startsWith("agents-opencode")
      || ["compat-shim", "worktree-live", "bots-opencode", "agents-idle", "first-run", "settings"].includes(area))) {
    try { engine = await pinnedEngine(); }
    catch (error) { console.error("OpenCode fixture:", error.message); preparationFailed = true; }
  }
  // The released machine homes the updates area's Linux installer cases start from, made from the
  // staged tags as the coverage map says.
  if (!native && areas.includes("updates") && !process.env.KUVO_CONFORMANCE_RELEASED_MACHINES) {
    const cache = fs.mkdtempSync(path.join(process.env.TEMP, "released-machines-"));
    const generator = pathToFileURL(path.join(runner, "compat", "generate.mjs")).href;
    const made = spawnSync("node", ["--input-type=module", "-e",
      `const { generateRelease } = await import(${JSON.stringify(generator)});
       for (const tag of ["v0.7.2", "v0.8.0-beta.1"]) await generateRelease(tag, ${JSON.stringify(cache)} + "/" + tag, { app: false });`],
    { cwd: repo, stdio: "inherit", env: { ...process.env, KUVO_CONFORMANCE_TAGGED_ROOT: path.join(repo, ".windows-checks", "tagged") } });
    if (made.status === 0) process.env.KUVO_CONFORMANCE_RELEASED_MACHINES = cache;
    else { console.error("Released machine fixtures could not be made."); preparationFailed = true; }
  }
  const tally = { pass: 0, fail: 0, skipped: 0 };
  const failed = [], skippedAreas = [];
  for (const area of areas) {
    console.log(`\n=== ${area} ===`);
    const child = spawn("node", ["--test", "--test-reporter=tap", ...(pattern ? [pattern] : []), path.join(runner, files.get(area))], {
      cwd: repo, stdio: ["ignore", "pipe", "pipe"],
      env: {
        ...process.env, KUVO_BOX_BIN: binary, KUVO_CONFORMANCE_AREA: area,
        KUVO_CONFORMANCE_BUN: "bun", KUVO_CONFORMANCE_AGENT_FIXTURE: "1",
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

const box = kind === "box";
const sandboxReason = "Auto sandbox: Coming soon on Windows.";
// These files exercise the installed fence or its live integration. Pure sandbox policy,
// simulated namespace checks, and Windows approval routes still run.
const sandboxFiles = new Set([
  ...[
    "reviewer-own-folders",
    "sandbox-agent-session-env", "sandbox-agents-sockets", "sandbox-before-it-runs",
    "sandbox-bot-memory", "sandbox-claude-renewal", "sandbox-engine-worktree",
    "sandbox-full-access", "sandbox-git-kept", "sandbox-kept", "sandbox-leaves-nothing",
    "sandbox-runs-later", "sandbox-seat", "sandbox-session-services", "sandbox-walls",
  ].map(name => `test/${name}.test.ts`),
  "bridge-tests/sandbox-asks.test.js", "bridge-tests/sandbox.test.js",
]);

const folder = box ? "test" : "bridge-tests";
const suffix = box ? ".test.ts" : ".test.js";
const files = filters.length ? filters : fs.readdirSync(folder, { recursive: box })
  .filter(name => name.endsWith(suffix) && !name.split(path.sep).includes("node_modules"))
  .map(name => `${folder}/${name.split(path.sep).join("/")}`).sort();
for (const file of files) {
  if (!fs.existsSync(file)) throw new Error(`Test missing from tracked snapshot: ${file}`);
}

const tally = { pass: 0, fail: 0, skip: 0 };
const fileFailure = [];
let skippedFiles = 0;
let blockedFiles = 0;
let status = 0;

function command(program, args, capture = true) {
  const result = spawnSync(program, args, {
    stdio: capture ? ["ignore", "pipe", "pipe"] : ["ignore", "inherit", "inherit"],
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  if (result.error) console.error(result.error);
  return { code: result.status ?? 1, output: (result.stdout ?? "") + (result.stderr ?? "") };
}

for (const runtime of ["bun", "node"]) {
  const { code, output } = command(runtime, ["--version"]);
  if (code) throw new Error(`Cannot start ${runtime}: ${output.trim()}`);
  console.log(`Runtime: ${runtime} ${output.trim()}`);
}

function runFile(file) {
  console.log(`\n=== ${file} ===`);
  const fenceSecrets = file === "test/sandbox-secrets.test.ts";
  const args = box
    ? ["test", "--timeout", "120000", ...(fenceSecrets ? ["-t", "^the coding agents' sign-ins and opencode's own are among your secrets$"] : []), `./${file}`]
    : ["--test", "--test-reporter=tap", ...(pattern ? [pattern] : []), file];
  const result = command(box ? "bun" : "node", args);
  process.stdout.write(result.output);
  if (result.code) {
    status ||= result.code;
    fileFailure.push(file);
  }
  const fileCounts = {};
  for (const line of result.output.split(/\r?\n/)) {
    const counts = box ? line.match(/^\s*(\d+) (pass|fail|skip)$/) : line.match(/^# (pass|fail|skipped) (\d+)$/);
    if (counts) {
      const [label, count] = box ? [counts[2], counts[1]] : [counts[1], counts[2]];
      fileCounts[label === "skipped" ? "skip" : label] = Number(count);
    }
    if (box && line.startsWith("(skip) ")) {
      console.log(`Skip in ${file}: ${line.slice(7)} — declared by test`);
    }
    if (!box) {
      const skipped = line.match(/^\s*ok \d+ - (.+?) # SKIP(?: (.*))?$/);
      if (skipped) {
        const [, name, declared] = skipped;
        console.log(`Skip in ${file}: ${name} — ${declared || "declared by test"}`);
      }
    }
  }
  for (const [label, count] of Object.entries(fileCounts)) tally[label] += count;
  if (fenceSecrets) {
    for (const name of [
      "a secret in a folder commands write can't be moved, copied or named again to be read",
      "an agent's sign-in is hidden from commands, but not from the agent run whole with it as its own",
    ]) console.log(`Skip in ${file}: ${name} — ${sandboxReason}`);
    tally.skip += 2;
  }
}

const candidates = files.filter(file => {
  if (!sandboxFiles.has(file)) return true;
  console.log(`Skip file ${file} — ${sandboxReason}`);
  skippedFiles++;
  return false;
});

let runnable = candidates;
if (native) {
  // Pass the real guard using the suite runtime before installing dependencies or loading tests.
  if (runnable.length) {
    const guard = pathToFileURL(path.resolve("bridge-tests/test-safety.js")).href;
    const gate = command(box ? "bun" : "node", ["--eval", `import(${JSON.stringify(guard)})`]);
    process.stdout.write(gate.output);
    if (gate.code) {
      status ||= gate.code;
      for (const file of runnable) {
        console.log(`Blocked ${file} — native test guard refused to start.`);
        blockedFiles++;
      }
      runnable = [];
    }
  }
}
if (runnable.length) {
  const install = command("bun", ["install", "--frozen-lockfile"], false);
  if (install.code) {
    status ||= install.code;
    blockedFiles = runnable.length;
  } else {
    for (const file of runnable) runFile(file);
  }
}

console.log(`\nTests: ${tally.pass} pass, ${tally.fail} fail, ${tally.skip} skip`);
console.log(`Files: ${fileFailure.length} failed, ${skippedFiles} skipped, ${blockedFiles} blocked`);
for (const file of fileFailure) console.log(`Failed file: ${file}`);
process.exitCode = status;
