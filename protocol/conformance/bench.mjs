// Process scenarios share the real binary adapter, an in-memory relay and an engine per computer.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { relayLeaseStandIn } from "./stand-ins/relay-lease-stand-in.mjs";
import { boxBinary, boxCommand, serviceSupport, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { agentsOn } from "./acp.mjs";
import { settingsEngine, startClaudeBridge, stopFixtureHolders } from "./claude.mjs";
import { standInEngine } from "./engine.mjs";

const botWords = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

/** Both computers need the bundled words to bring a bot's memory along. */
export function installBotWords(...boxes) {
  const words = fs.readFileSync(botWords);
  for (const box of boxes) write(path.join(box.home, "bin/bot-words.json"), words);
}

async function requireLocalCodes({ file, typescript }) {
  if (typescript) return;
  assert.notEqual(serviceSupport(file).codes, "public",
    "Use a debug build for KUVO_BOX_BIN and KUVO_LEAD_BIN. This program can only use the public setup code service.");
}

// Only debug builds also accept the direct test invitation.
// Check before the scenario starts any computer with a stand-in agent.
export async function previousDebugBox(file, variable = "KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN") {
  assert.ok(file, `Supply a debug build in ${variable}.`);
  const previous = boxBinary(file);
  assert.notEqual(previous.file, boxBinary().file, "The previous debug build must be different from the box under test.");
  assert.equal(serviceSupport(previous.file).codes, "debug",
    `Set ${variable} to a debug build of that release for this system.`);
  return previous;
}

// A compatibility boundary stays on its named release when the lead moves on.
// Inspect debug support only in selected tests, never during test discovery.
export function namedBeta(variable, { debug = false } = {}) {
  const file = process.env[variable];
  const skip = `Supply the named ${debug ? "debug build" : "release executable"} in ${variable}.`;
  try {
    if (!file || !fs.statSync(file).isFile()) return { skip };
    fs.accessSync(file, fs.constants.X_OK);
  } catch (error) {
    if (error.code === "ENOENT" || error.code === "EACCES") return { skip };
    throw error;
  }
  return { skip: false, load: () => debug ? previousDebugBox(file, variable) : boxBinary(file) };
}

/**
 * With `agents`, each computer's conversations run on the scripted Antigravity (`acp.mjs`): `computer.agents`
 * seeds and scripts them, and an older release's bridge runs beside its resident.
 * `lease`: how long the relay's lease of a main lasts (ms), a minute unless it's given.
 * `relay`: makes another relay than the stand-in, given a folder for it (`real-relay.mjs`).
 */
export async function bench(t, { handover = false, orderedMessages = false, presenceEvents = false, agents: withAgents = false, relay: ownRelay, lease } = {}) {
  const binary = boxBinary();
  const root = fs.realpathSync(scratch());
  const children = [];
  const engines = [];
  const homes = [];
  const runs = [];
  const leases = relayLeaseStandIn({ transferStartsNow: handover, lasts: lease });
  const relay = ownRelay ? await ownRelay(path.join(root, "relay")) : await localRelay({ request: leases.request, presenceEvents });
  t.after(async () => {
    for (const child of children.reverse()) await child.stop();
    for (const home of homes) await stopFixtureHolders(home);
    // What each computer said goes with its folder. A failure keeps it: in this file's own output.
    if (!t.passed) for (const { name, run } of runs) console.error(`--- ${name} (${t.name}) ---\n${run.log().slice(-60_000).trimEnd()}`);
    await Promise.all([relay.close(), ...engines.map(engine => engine.close())]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });
  return {
    relay, leases,
    async computer(name, implementation = binary, configure = () => ({}), { canonical = false, called = name } = {}) {
      const folder = path.join(root, name);
      // (A scenario's own fixtures go in its computer's folder: there before it's configured.)
      fs.mkdirSync(folder, { recursive: true });
      const configured = configure(folder);
      const env = { ...isolatedEnv(folder), KUVO_SANDBOX: "off", ...configured };
      const home = canonical ? path.join(env.HOME, ".kuvo-code") : path.join(folder, "box");
      const agents = withAgents ? agentsOn(home, env) : undefined;
      if (agents) {
        Object.assign(env, agents.env);
        // Keep a scenario's own CLI fixture (for example gh) alongside the scripted agent.
        if (configured.PATH) {
          const fixture = configured.PATH.split(path.delimiter)[0];
          if (fixture.startsWith(folder + path.sep)) env.PATH = fixture + path.delimiter + env.PATH;
        }
        homes.push(home);
      }
      const engine = await standInEngine(folder, env);
      engine.orderedMessages = orderedMessages;
      engines.push(engine);
      // This fixture seeds records in the current layout before either resident starts.
      privateHome(home);
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      write(path.join(home, "run", "engine.json"), JSON.stringify(engine.record));
      write(path.join(home, "run", "link.json"), JSON.stringify({ phones: [], name: called }));
      // (An older release's bridge keeps its agents across resident restarts, as it does at home.)
      let bridge;
      const keepBridge = async runWith => {
        if (!agents || !runWith.typescript || bridge) return;
        const settings = await settingsEngine(home);
        engines.push(settings);
        bridge = await startClaudeBridge(runWith, home, env, { engine: settings });
        children.unshift(bridge);
      };
      // A release brings its own words. Through beta 106 it picks a random color
      // from the file and can't read black or white. Only swap the stock fixture.
      const wordsFile = path.join(home, "bin", "bot-words.json");
      let earlierWords = false;
      const launchBox = (runWith, overrides) => {
        const earlier = runWith.file !== binary.file;
        if (earlier !== earlierWords && fs.existsSync(wordsFile)) {
          const current = fs.readFileSync(botWords);
          const kit = JSON.parse(current);
          kit.looks.colors = kit.looks.colors.filter(color => color !== "black" && color !== "white");
          const previous = Buffer.from(JSON.stringify(kit));
          if (fs.readFileSync(wordsFile).equals(earlier ? current : previous)) {
            write(wordsFile, earlier ? previous : current);
            earlierWords = earlier;
          }
        }
        // (The Rust box runs no engine: what a scenario gave the stand-in's catalog is OpenCode's
        // answers as the box keeps them from its last run, read without starting it.)
        if (!runWith.typescript && ((engine.providers.length && engine.models.length) || engine.integrations?.length)) {
          write(path.join(home, "run", "engine", "catalog.json"), JSON.stringify({ source: "engine", agent: 0, raw: {
            providers: engine.providers, models: engine.models, accounts: engine.integrations ?? [],
            ...(engine.defaultModel && !engine.defaultUnavailable ? { fallback: engine.defaultModel } : {}),
          } }));
        }
        const child = startBox({ binary: runWith, home, env: { ...env, ...overrides }, relay });
        children.push(child);
        runs.push({ name: `${name}, start ${runs.filter(each => each.name.startsWith(name + ",")).length + 1}`, run: child, runWith });
        return child;
      };
      const start = (runWith = implementation, overrides = {}, { bridge: withBridge = true } = {}) => {
        if (!agents || !runWith.typescript || !withBridge) return launchBox(runWith, overrides);
        // (A handle that waits for the bridge before the resident starts.)
        let child;
        const started = keepBridge(runWith).then(() => (child = launchBox(runWith, overrides)));
        return {
          ready: () => started.then(each => each.ready()),
          get child() { return child.child; },
          get exited() { return child.exited; },
          stop: () => started.then(each => each.stop()),
          log: () => child?.log() ?? "",
        };
      };
      const join = async (code, { afterStart, resident, joinWith = implementation } = {}) => {
        if (!joinWith.typescript && /^[a-z0-9]{4}-?[a-z0-9]{4}-?[a-z0-9]{4}$/i.test(code.trim())) {
          assert.ok(env.KUVO_TEST_SETUP_PORT, "A short code needs the local setup code service and approval.");
          assert.ok(afterStart || env.KUVO_TEST_INVITATIONS === "0",
            "Expected a whole invitation. A short code needs approval while the installer waits.");
          await requireLocalCodes(joinWith);
        }
        // The TS installer starts its old link if nothing is running. Own that
        // process explicitly, then stop it before starting the resident.
        let legacy;
        if (joinWith.typescript && !resident) {
          // A link waiting for its first pairing stays alive through enrollment.
          // The incoming setup replaces this pending token.
          const initialize = boxCommand(joinWith, home, env, relay, ["setup-local"]);
          children.push(initialize);
          assert.equal((await initialize.exited).code, 0, initialize.log());
          const link = path.join(home, "run", "link.json");
          write(link, JSON.stringify({ ...readJSON(link), pairing: { token: "fixture", expires: Date.now() + 120000 } }));
          legacy = boxCommand(joinWith, home, env, relay, ["run"]);
          children.push(legacy);
        }
        try {
          if (legacy) {
            const pid = path.join(home, "run", "link.pid");
            await until(() => fs.existsSync(pid) && Number(fs.readFileSync(pid, "utf8")) === legacy.child.pid,
              () => `Installer's link did not start\n${legacy.log()}`);
          }
          const args = joinWith.typescript ? ["join"] : ["install", "--join"];
          const child = boxCommand(joinWith, home, env, relay, args);
          children.push(child);
          child.child.stdin.end(code + "\n");
          await afterStart?.(child);
          return { ...await child.exited, log: child.log() };
        } finally {
          await legacy?.stop();
        }
      };
      const connect = record => async (method, route, body, headers, timeout) => {
        if (method === "POST" && route === "kuvo/computers/add/code") {
          const issuer = runs.findLast(({ run }) => run.child.pid === record.pid)?.runWith;
          if (issuer) await requireLocalCodes(issuer);
        }
        return request(record, method, route, body, headers, timeout);
      };
      const command = async (args, input) => {
        const child = boxCommand(implementation, home, env, relay, args, {}, "pipe");
        children.push(child);
        let text = "";
        child.child.stdout.setEncoding("utf8").on("data", chunk => { text += chunk; });
        child.child.stdin.end(input);
        return { ...await child.exited, text, log: child.log() };
      };
      return { home, env, engine, agents, start, join, connect, command };
    },
  };
}


// Seed the sign-ins in the store the box reads. Keep the stand-in engine's HTTP list as well
// (an older release reads that), including on a switch or sign-out.
// (`database`: the box's old private OpenCode store unless given, such as the computer's own.)
export function setEngineCredentials(box, credentials, database = path.join(box.home, "data", "opencode", "opencode.db")) {
  box.engine.credentials = credentials;
  fs.mkdirSync(path.dirname(database), { recursive: true });
  const db = new DatabaseSync(database);
  try {
    // A running resident may be reading the credential store during a sign-out.
    db.exec("PRAGMA busy_timeout=5000");
    db.exec("CREATE TABLE IF NOT EXISTS credential(id TEXT PRIMARY KEY, integration_id TEXT, value TEXT, active INTEGER, time_created INTEGER, time_updated INTEGER)");
    db.exec("BEGIN");
    try {
      db.exec("DELETE FROM credential");
      const add = db.prepare("INSERT INTO credential(id,integration_id,value,active,time_created,time_updated) VALUES(?,?,?,?,?,?)");
      const at = Date.now();
      for (const [i, sign] of credentials.entries())
        add.run("fixture-" + i, sign.integrationID, JSON.stringify(sign.value), Number(sign.active !== false), at, at);
      db.exec("COMMIT");
    } catch (error) {
      db.exec("ROLLBACK");
      throw error;
    }
  } finally {
    db.close();
  }
}
