// The shared route scenarios through a real resident's HTTP interface.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, localRelay, privateHome, readJSON, request, scratch, startBox, until, write } from "./adapter.mjs";
import { agentsOn } from "./acp.mjs";
import { stopFixtureHolders } from "./claude.mjs";
import { allowFixtureGit, standInEngine } from "./engine.mjs";
import { routeFixtures, seed } from "./fixtures.mjs";
import { filled, mismatch, offShape, pathIn, rustOnlyFeatures, unnamed } from "./match.mjs";
import { referenceGaps } from "./reference-gaps.mjs";

const vectors = new URL("../../box/test/fixtures/routes/", import.meta.url);
const area = process.env.KUVO_CONFORMANCE_AREA;
const macFiles = new Set(["artifacts.json", "bots.json", "features.json", "notices.json"]);
const files = [...fs.readdirSync(vectors).filter(name => name.endsWith(".json")), "features.json"].sort();
const binary = boxBinary();
const rustExceptions = readJSON(new URL("./rust-feature-exceptions.json", import.meta.url));
const isOurs = (only, kind) => only === undefined || only === kind;
// Scenarios that watch what the stand-in engine was sent: the Rust box has no engine, and each
// is proven on agent conversations where it says.
const onAgents = new Map([
  ["what can't answer now: an account's paid models and one model held, until its account changes or a session on it answers",
    "The stand-in's credential and turn events are its engine's: on a coding agent's conversations, holding an account back until it changes is work-held's."],
  ["a session's starter hears it failed, and an account whose paid models can't answer is held back",
    "The stand-in's quota failure is its engine's: on a coding agent's conversations, a lead hearing its session failed at its account, held back, is work-held's."],
  ["a message reaches its conversation",
    "COMPAT(0.7 raw prompt): the Rust box passes a released Mac's raw prompt to OpenCode's one server: agents-opencode's \"a released Mac's raw prompt keeps its inline attachments as files, and is sent once\"."],
  ["Stop on a session someone started ends what it left running",
    "The scripted Grok leaves nothing running: Stop ending what a session left running is agents-codex's (\"Stop on a session someone started ends its turn and what it left running\")."],
  ["a provider's models asked of again",
    "The Rust box asks OpenCode's own server, which this stand-in isn't: Refresh Models on it is agents-opencode-models'."],
]);

// An area of the Rust plan that spans more than one fixture.
const groups = new Map([["bots", ["bots.json", "wakes.json"]]]);
const selected = files.filter(file => !area || (groups.get(area) ?? [area + ".json"]).includes(file));
if (area && !selected.length) throw new Error(`Unknown route area: ${area}`);

test("routes", { concurrency: 3 }, async t => {
  const runs = [];
  for (const file of selected) {
    const source = file === "features.json" ? new URL("../vectors/routes/features.json", import.meta.url) : new URL(file, vectors);
    for (const scenario of readJSON(source).scenarios) {
      for (const kind of ["machine", ...(macFiles.has(file) ? ["mac"] : [])]) {
        const name = `${file.slice(0, -5)} [${kind}] ${scenario.name}`;
        const skip = !isOurs(scenario.only, kind) ? scenario.why
          : binary.typescript ? referenceGaps.get(name)
          : rustExceptions.scenarios[name] ?? onAgents.get(scenario.name);
        runs.push(t.test(name, { skip, timeout: 60000 }, t => run(t, scenario, kind, file === "features.json", file === "worktrees.json")));
      }
    }
  }
  await Promise.all(runs);
});

async function run(t, scenario, kind, features, worktrees) {
  const root = fs.realpathSync(scratch());
  const home = path.join(root, "box");
  const env = isolatedEnv(root);
  const mac = kind === "mac";
  const engine = await standInEngine(root, env);
  const relay = await localRelay();
  const children = [];
  let agents;
  t.after(async () => {
    for (const child of children.reverse()) await child.stop();
    // (What holds the scripted Grok for the box goes too; Windows lets a folder go a moment later.)
    if (agents) await stopFixtureHolders(home);
    await Promise.all([engine.close(), relay.close()]);
    fs.rmSync(root, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  });
  privateHome(home);
  seed(home, root, mac, engine.record);
  // The source scenarios started with a machine's folder before enrollment.
  // Reserve it from auto-setup except when a scenario brings peer records.
  if (!mac && !scenario.steps.some(step => step.given?.peers)) {
    write(path.join(root, ".kuvo-code-adding"), "");
  }
  // (The Rust box has no engine: its conversations are the scripted Grok's, its coding agent here.)
  agents = binary.typescript ? undefined : agentsOn(home, env);
  if (agents) {
    if (worktrees) allowFixtureGit(env, agents.env);
    Object.assign(env, agents.env);
  }
  let record;
  // The resident, started at the first step that needs it running.
  const live = async () => {
    if (!record) {
      const box = startBox({ binary, home, env: { ...env, KUVO_SANDBOX: "off" }, relay, mac });
      children.push(box);
      record = await box.ready();
    }
    return record;
  };
  live.running = () => Boolean(record);
  const { fixtures, vars } = routeFixtures({ binary, home, root, env, engine, children, agents, live, scenario });
  // The old runner injected this name. The resident announces the computer's actual hostname.
  vars.computer = os.hostname();
  for (const [index, step] of scenario.steps.entries()) {
    if (!isOurs(step.only, kind)) continue;
    const where = `step ${index + 1}${step.send ? ` (${step.send})` : ""}`;
    if (step.given) {
      for (const [key, value] of Object.entries(step.given)) {
        assert.ok(fixtures[key], `${where}: unknown fixture ${key}`);
        await fixtures[key](filled(value, vars), vars);
      }
    } else if (step.send) {
      await live();
      const [method, rawRoute] = step.send.split(" ");
      const route = filled(rawRoute, vars);
      // (`rust`: what the Rust box answers instead, where its run differs by design, as said.)
      const expectation = (!binary.typescript && step.expect.rust) || (step.expect[kind] ?? step.expect);
      const expect = filled(expectation, vars);
      if (features && !binary.typescript) {
        const { cut, pending, conditional } = rustExceptions;
        const omitted = new Set([...Object.keys(cut), ...Object.keys(pending), ...Object.entries(conditional)
          .filter(([, entry]) => entry.kinds.includes(kind)).map(([name]) => name)]);
        const reference = expect.json.features;
        const names = [...(Array.isArray(reference) ? reference : reference["<includes>"]), ...rustOnlyFeatures];
        // The Rust resident runs its browser on a Mac too; the reference's Mac app did that.
        if (mac) names.push("browser", "browser.view");
        expect.json.features = names.filter(name => !omitted.has(name)).sort();
      }
      // The fixture spells the subfolder with a slash; the worktree folder
      // is a native path assembled by the resident, not the supplied spelling.
      if (route === "kuvo/worktrees" && expectation.json?.worktrees?.[0]?.folder === "{{root}}/app") {
        expect.json.worktrees[0].folder = path.join(vars.root, "app");
      }
      if (expect.json?.name === "lab.invalid" && route === "kuvo/info") expect.json.name = vars.computer;
      for (const row of [...(Array.isArray(expect.json?.asks) ? expect.json.asks : []), ...(Array.isArray(expect.json?.bots) ? expect.json.bots : []), expect.json?.bot]) {
        if (row?.machine === "lab.invalid") row.machine = vars.computer;
      }
      // HTTP rejects a path separator inside one segment before dispatch.
      if (["kuvo/skills/..%2Fescape", "kuvo/skills/%E0%A4%A"].includes(route)) {
        assert.equal((await request(record, method, route, filled(step.body, vars))).status, 403, where);
        continue;
      }
      const ask = () => request(record, method, route, filled(step.body, vars), step.headers);
      let answer = await ask();
      // These reads show projections updated by the engine stream and filesystem watches.
      // Wait for the expected projection once it can answer, without replaying mutations.
      // (An agent's tool that only reads, too.)
      const projection = method === "GET" && ["kuvo/named", "kuvo/groups/joinable", "kuvo/worktrees", "kuvo/work/unanswering", "kuvo/work/background", "kuvo/notices"].includes(route.split("?")[0])
        || !binary.typescript && method === "GET" && route === "kuvo/setup/ready"
        || route === "kuvo/agent-tools" && ["list_sessions", "list_projects", "list_models", "list_agents", "read_conversation", "list_wake_ups"].includes(step.body?.name);
      if (projection && answer.status === expect.status && mismatch(expect.json, answer.json)) {
        await until(async () => {
          answer = await ask();
          return answer.status !== expect.status || mismatch(expect.json, answer.json) === null;
        }, () => `${where}: ${mismatch(expect.json, answer.json)}`, 25000, 100);
      }
      assert.equal(answer.status, expect.status, `${where}: ${answer.text.slice(0, 400)}`);
      let shapeProblem = offShape(method, route, answer);
      if (binary.typescript && shapeProblem?.includes("serverGeneration isn't a field") && route.split("?")[0] === "kuvo/info") {
        // TS reference green: the resident adds these fields to its in-process reply shape.
        const { serverGeneration, serverBuild, ...json } = answer.json;
        assert.match(serverGeneration, /^[0-9a-f-]{36}$/);
        assert.equal(typeof serverBuild, "string");
        shapeProblem = offShape(method, route, { ...answer, json });
      }
      if (!binary.typescript && method === "GET" && route === "kuvo/worktrees" && shapeProblem?.includes(".archived isn't a field")) {
        // Rust already includes the archived-session count for Remove Unused Worktrees.
        // Check that count, then hold the rest of the reply to the frozen reference shape.
        const worktrees = answer.json.worktrees.map(({ archived, ...row }) => {
          assert.ok(Number.isSafeInteger(archived) && archived >= 0 && archived <= row.sessions, where);
          return row;
        });
        shapeProblem = offShape(method, route, { ...answer, json: { ...answer.json, worktrees } });
      }
      assert.equal(shapeProblem, null, `${where}: ${answer.text.slice(0, 600)}`);
      if (expect.type) assert.ok(answer.type.startsWith(expect.type), `${where}: content-type ${answer.type}`);
      if (expect.text !== undefined) assert.equal(answer.text, expect.text, where);
      if (method.toUpperCase() === "HEAD") {
        // HTTP suppresses the body even when the in-process handler returned JSON.
        assert.equal(answer.text, "", where);
      } else if (expect.json !== undefined) {
        const why = mismatch(expect.json, answer.json) ?? (expect.whole ? unnamed(expect.json, answer.json) : null);
        assert.equal(why, null, `${where}: ${answer.text.slice(0, 600)}`);
      }
      for (const [name, dotted] of Object.entries(step.save ?? {})) {
        const value = pathIn(answer.json, dotted);
        assert.notEqual(value, undefined, `${where}: nothing at ${dotted} to save as ${name}`);
        vars[name] = value;
      }
    } else if (step.engineGot && !binary.typescript) {
      // (The Rust box has no engine: what it was to be sent is looked for where the conversation
      // keeps it, the coding agents' store.)
      // (`rust`: what the Rust box sends instead, where it differs by design, as said.)
      const wanted = filled(step.rust?.engineGot ?? step.engineGot, vars);
      // (Whether it was queued or steered isn't kept with the message: it differs only for a
      // conversation at work, which the scenario's lead isn't.)
      if (wanted.json) delete wanted.json.delivery;
      const [, id, action] = wanted.path.match(/^\/api\/session\/([^/]+)(?:\/(\w+))?$/) ?? [];
      const [, instructed, entry] = wanted.path.match(/^\/api\/experimental\/session\/([^/]+)\/instructions\/entries\/([^/]+)$/) ?? [];
      const folder = path.join(home, "agents", "sessions", id ?? instructed ?? "");
      // A turn stopped: its agent was told to cancel it.
      if (wanted.method === "POST" && action === "interrupt") {
        await until(() => agents.cancelled(id), `${where}: ${id}'s turn was never stopped.`, 30000, 100);
        continue;
      }
      let seen = [];
      const kept = async () => {
        if (wanted.method === "PATCH" && !action) return [readJSON(path.join(folder, "session.json"))];
        if (wanted.method === "POST" && action === "model") return [{ model: readJSON(path.join(folder, "session.json")).model }];
        // (Kuvo Code's instructions for it, kept with its agent's.)
        if (wanted.method === "PUT" && entry) {
          const agent = fs.existsSync(path.join(folder, "agent.json")) ? readJSON(path.join(folder, "agent.json")) : {};
          return [{ value: agent.kuvoInstructions?.[entry] }];
        }
        // (Its messages, as the box shows the conversation.)
        if (wanted.method === "POST" && action === "prompt") return (await agents.rows(record, id)).filter(row => row.type === "user");
        assert.fail(`${where}: the Rust box keeps no ${wanted.method} ${wanted.path}`);
      };
      const found = async () => (seen = await kept()).find(each => mismatch(wanted.json ?? {}, each, "kept") === null);
      await until(found, () => `${where}: ${wanted.method} ${wanted.path} isn't kept: ${JSON.stringify(seen).slice(-1500)}\n`
        + children.map(child => child.log?.() ?? "").join("\n").slice(-3000), 30000, 100);
    } else if (step.engineGot) {
      const wanted = filled(step.engineGot, vars);
      const last = () => engine.asked.findLast(each => each.method === wanted.method && each.path === wanted.path);
      // (What the box sends on its own, a moment later, is waited for.)
      await until(() => last() && mismatch(wanted.json ?? {}, last().json, "sent") === null, where, 30000, 100).catch(() => {});
      const got = last();
      assert.ok(got, `${where}: engine received no ${wanted.method} ${wanted.path}, only ${engine.asked.map(each => `${each.method} ${each.path}`).slice(-20).join(", ")}`);
      assert.equal(mismatch(wanted.json ?? {}, got.json, "sent"), null, where);
    } else {
      assert.fail(`${where}: expected given, send, or engineGot`);
    }
  }
}
