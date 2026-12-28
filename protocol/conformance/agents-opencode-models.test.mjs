// What the app shows of OpenCode's models (the picker, a conversation's readiness, Settings'
// keys and Refresh Models), on the pinned OpenCode with labelled stand-in providers. The box reads
// them from the OpenCode agent, without starting OpenCode just to list them (its first start fills
// the list). These cases assert only what the app reads.
import assert from "node:assert/strict";
import fs from "node:fs";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeEnv, openCodeConfig, STAND_IN, standInModel, standInSettings, opencodePid, opencodeExitDump, keptOpenCode, assertOpenCodeStopped } from "./opencode-model.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const headers = { "x-kuvo-from": "app" };
const binary = boxBinary();
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";

/** OpenCode's settings: the stand-in, a zero-priced provider, one named only by its id, and a signed-out default. */
function settingsFor(url) {
  const settings = standInSettings(url);
  const at = { baseURL: url, apiKey: "stand-in" };
  settings.provider.freebie = { npm: "@ai-sdk/openai-compatible", name: "Freebie", options: at,
    models: { zero: { name: "Zero", cost: { input: 0, output: 0 } } } };
  settings.provider.gateway = { npm: "@ai-sdk/openai-compatible", options: at,
    models: { local: { name: "Local" }, effort: { name: "Effort", variants: { low: {}, high: {} } } } };
  settings.model = "github-copilot/gpt-5.5";
  return settings;
}

describe("OpenCode's models", { skip }, () => {
  let root, home, work, other, model, relay, box, listener, env, providerName;

  /** The box on `home`. */
  async function serve(final = false) {
    box = final && process.platform === "win32"
      ? await keptOpenCode({ binary, home, env, relay })
      : startBox({ binary, home, env, relay });
    listener = await box.ready();
  }

  async function stop() {
    await box?.stop();
    await stopFixtureHolders(home);
  }

  before(async () => {
    root = fs.realpathSync(scratch());
    home = path.join(root, "box");
    work = path.join(root, "work");
    other = path.join(root, "other");
    privateHome(home);
    for (const folder of [work, other]) fs.mkdirSync(folder, { recursive: true });
    write(path.join(home, "folder-version.json"), '{"version":23}\n');
    const program = installOpenCode(root, home, pinned);
    model = await standInModel([]);
    write(openCodeConfig(root), JSON.stringify(settingsFor(model.url)));
    write(path.join(home, "box", "opencode.json"), "{}\n");
    // A project with a provider of its own.
    write(path.join(home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: work, name: "Work" }] }));
    write(path.join(work, "opencode.json"), JSON.stringify({ provider: { workshop: {
      npm: "@ai-sdk/openai-compatible", name: "Workshop", options: { baseURL: model.url, apiKey: "stand-in" }, models: { bench: { name: "Bench" } },
    } } }));
    env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
    // v2.4.4's provider/opencode.ts no longer overrides the catalogue's
    // OpenCode name with the former OpenCode Console integration name.
    const nativeVersion = execFileSync(program, ["--version"], { env, cwd: root, encoding: "utf8" }).trim();
    providerName = nativeVersion === "opencode v2.2.6" ? "OpenCode Console" : "OpenCode";
    relay = await localRelay();
    await serve();
    // (Its first conversation is what fills OpenCode's list here.)
    const first = await call("POST", "kuvo/sessions", { folder: other, model: STAND_IN });
    assert.equal(first.status, 200, first.text);
    const id = first.json.info?.id ?? first.json.session;
    assert.equal((await call("POST", `kuvo/sessions/${id}/send`, { id: "msg_fillList", words: "Hello.", delivery: "steer" })).status, 200);
    await until(async () => (await offered()).models?.some(each => each.providerID === "freebie"), "OpenCode's list never filled.", 60000, 250);
  });

  after(async () => {
    const pid = home ? opencodePid(home) : undefined;
    if (home) await stop();
    const exits = root ? opencodeExitDump(root, pid) : "";
    await relay?.close();
    await model?.close();
    if (process.platform === "win32" && exits) {
      console.log(exits);
      assertOpenCodeStopped(exits);
    }
    if (root) {
      try { fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 }); }
      catch (error) {
        throw new Error(`${error.message}\n${exits}\n${box?.log() ?? ""}`, { cause: error });
      }
    }
  });

  const call = (method, route, body, timeout = 30000) => request(listener, method, route, body, headers, timeout);
  const offered = async (query = "") => {
    const read = await call("GET", "kuvo/models/offered" + query);
    assert.equal(read.status, 200, read.text);
    return read.json;
  };
  /** A conversation on `on`, and what the composer is told about its model. */
  async function readiness(on, raw = false) {
    const started = await call("POST", "kuvo/sessions", { folder: other, model: on });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.session;
    const read = await until(async () => {
      const answer = await call("GET", `kuvo/sessions/models?sessions=${id}`);
      return answer.status === 200 && answer.json.sessions?.[id] && answer;
    }, () => `Its model's readiness never answered for ${JSON.stringify(on)}.`, 20000, 200);
    if (raw) return read.json.sessions[id];
    const { variant, ...model } = read.json.sessions[id].model ?? {};
    return { ...read.json.sessions[id], model };
  }

  test("the picker labels free models, names each provider, offers efforts and starts where asked", { timeout: 60000 }, async () => {
    const answer = await offered();
    const of = (provider, id) => answer.models.find(each => each.providerID === provider && each.id === id);
    assert.ok(answer.models.filter(each => each.providerID === "opencode").every(each => each.free === true), JSON.stringify(answer.models));
    assert.equal(of("freebie", "zero")?.free, undefined, "Zero pricing isn't free access.");
    assert.deepEqual(answer.providers.filter(each => ["opencode", "freebie", "gateway", "standin"].includes(each.id)), [
      { id: "opencode", name: providerName }, { id: "freebie", name: "Freebie" },
      { id: "gateway", name: "gateway" }, { id: "standin", name: "Stand-in (labelled test model)" },
    ].map(provider => ({ ...provider, group: { id: "opencode", name: "OpenCode", heading: `${provider.name} · through OpenCode` } })));
    const efforts = (await offered("?for=defaults")).models.find(each => each.providerID === "gateway" && each.id === "effort");
    assert.deepEqual(efforts?.efforts, ["low", "high"]);
    assert.deepEqual((await offered("?provider=gateway&model=effort&variant=high")).starting, { providerID: "gateway", id: "effort", variant: "high" });
  });

  test("the default thinking level is reported for OpenCode without selecting it", { timeout: 60000 }, async () => {
    const state = await readiness({ providerID: "gateway", id: "effort" }, true);
    assert.equal(state.model.variant, undefined);
    assert.equal(state.effectiveEffort, "default");
  });

  test("the picker starts on a model that runs when OpenCode's default is signed out", { timeout: 60000 }, async () => {
    const { starting } = await offered();
    assert.ok(starting && starting.providerID !== "github-copilot", JSON.stringify(starting));
    assert.ok((await offered()).models.some(each => each.providerID === starting.providerID && each.id === starting.id));
  });

  test("a project's own models are offered in its pickers only", { timeout: 60000 }, async () => {
    const there = "?folder=" + encodeURIComponent(work.replaceAll("\\", "/"));
    // (Once the person said yes to what the project brings.)
    assert.ok(!(await offered(there)).models.some(each => each.providerID === "workshop"));
    const { entries } = (await call("GET", "kuvo/project-starts" + there)).json;
    const said = await call("POST", "kuvo/project-starts", { folder: work, answers: entries.map(({ digest }) => ({ digest, answer: "yes" })) });
    assert.equal(said.status, 200, said.text);
    const inProject = await until(async () => {
      const list = await offered(there);
      return list.models.some(each => each.providerID === "workshop") && list;
    }, "The project's own models were never offered.", 30000, 250);
    assert.ok(inProject.models.some(each => each.providerID === "workshop" && each.id === "bench"), JSON.stringify(inProject.models.map(each => each.providerID)));
    const elsewhere = await offered("?folder=" + encodeURIComponent(other.replaceAll("\\", "/")));
    assert.ok(!elsewhere.models.some(each => each.providerID === "workshop"));
  });

  test("a conversation's model says what it needs: a key, with a plan's hint, or a sign-in", { timeout: 90000 }, async () => {
    const needs = (id, name, first) => ({
      account: { id, name, shortName: name }, side: "engine", first, why: "never",
      words: `${name} isn’t signed in on {computer} yet.`,
    });
    assert.deepEqual(await readiness({ providerID: "openai", id: "gpt-5.5" }), {
      model: { providerID: "openai", id: "gpt-5.5" }, runs: false, missing: "key", provider: "codex", account: { id: "openai", name: "OpenAI" },
      needs: needs("openai", "OpenAI", "key"),
      plan: { name: "ChatGPT", agent: "Codex", provider: "codex-cli" },
      refusal: "gpt-5.5 needs an OpenAI key: add one, or choose another model (with a ChatGPT plan, one under Codex).",
      action: { do: "addKey", label: "Add Key", help: "Add an OpenAI key (with a ChatGPT plan, choose a model under Codex instead)" },
    });
    assert.deepEqual(await readiness({ providerID: "anthropic", id: "claude-opus-4-5" }), {
      model: { providerID: "anthropic", id: "claude-opus-4-5" }, runs: false, missing: "key", provider: "claude", account: { id: "anthropic", name: "Anthropic" },
      needs: needs("anthropic", "Anthropic", "key"),
      refusal: "claude-opus-4-5 needs an Anthropic key: add one, or choose another model.",
      action: { do: "addKey", label: "Add Key", help: "Add an Anthropic key" },
    });
    assert.deepEqual(await readiness({ providerID: "github-copilot", id: "gpt-5.5" }), {
      model: { providerID: "github-copilot", id: "gpt-5.5" }, runs: false, missing: "signIn", provider: "copilot", account: { id: "github-copilot", name: "GitHub Copilot" },
      needs: needs("github-copilot", "GitHub Copilot", "signIn"),
      refusal: "gpt-5.5 needs a sign-in to GitHub Copilot: sign in, or choose another model.",
      action: { do: "signIn", label: "Sign In", help: "Sign in to GitHub Copilot" },
    });
    assert.deepEqual(await readiness({ providerID: "opencode", id: "claude-opus-4-5" }), {
      model: { providerID: "opencode", id: "claude-opus-4-5" }, runs: false, missing: "signIn", provider: "opencode", account: { id: "opencode", name: providerName },
      needs: needs("opencode", providerName, "signIn"),
      refusal: `claude-opus-4-5 needs a sign-in to ${providerName}: sign in, or choose another model.`,
      action: { do: "signIn", label: "Sign In", help: `Sign in to ${providerName}` },
    });
  });

  test("a model a signed-in provider no longer has is marked gone, and one that runs runs", { timeout: 60000 }, async () => {
    assert.deepEqual(await readiness({ providerID: "gateway", id: "gone-now" }), {
      model: { providerID: "gateway", id: "gone-now" }, runs: false, missing: "gone", account: { id: "gateway", name: "gateway" },
      refusal: "gone-now is no longer among gateway’s models: choose another model.", choose: true,
      action: { do: "choose", label: "Choose a Model", help: "Choose another model" },
    });
    assert.deepEqual(await readiness({ providerID: "freebie", id: "zero" }), { model: { providerID: "freebie", id: "zero" }, name: "Zero", runs: true, effectiveEffort: "default" });
  });

  test("Refresh Models lists what it can refresh and says why it can't refresh the rest", { timeout: 60000 }, async () => {
    const refreshable = await call("GET", "kuvo/accounts/refreshable");
    assert.equal(refreshable.status, 200, refreshable.text);
    for (const id of ["github-copilot", "gitlab", "opencode"]) assert.ok(refreshable.json.providers.includes(id), refreshable.text);
    const byItself = await call("POST", "kuvo/accounts/anthropic/refresh");
    assert.equal(byItself.status, 409, byItself.text);
    assert.match(byItself.json.message, /by itself/);
    assert.equal((await call("GET", "kuvo/accounts/github-copilot/refresh")).status, 405);
    const refreshed = await call("POST", "kuvo/accounts/github-copilot/refresh");
    assert.equal(refreshed.status, 200, refreshed.text);
    assert.deepEqual(refreshed.json, { waiting: [] });
  });

  test("a key added in Settings shows its models without a restart", { timeout: 90000 }, async () => {
    assert.ok(!(await offered()).models.some(each => each.providerID === "anthropic"));
    const added = await call("POST", "kuvo/sign-in/action?integration=anthropic", { action: "addKey", key: "sk-ant-stand-in" });
    assert.ok(added.status < 300, added.text);
    await until(async () => (await offered()).models.some(each => each.providerID === "anthropic"),
      "The key's models never reached the picker.", 30000, 250);
    // In the 2.4.4 embedded models-dev snapshot claude-opus-4-5 is
    // deprecated and excluded from models available for new turns.
    const ready = await readiness({ providerID: "anthropic", id: "claude-opus-4-8" });
    assert.equal(ready.runs, true, JSON.stringify(ready));
  });

  test("Settings offers a provider's ways in, in the box's order, and says how a sign-in stands", { timeout: 90000 }, async () => {
    const order = { oauth: 0, external: 1, key: 2 };
    for (const id of ["anthropic", "openai", "github-copilot"]) {
      const ways = await call("GET", `kuvo/sign-in/methods?integration=${id}`);
      assert.equal(ways.status, 200, ways.text);
      const { methods, environment, hint } = ways.json;
      assert.ok(methods.length && typeof hint === "string" && hint, ways.text);
      assert.ok(Array.isArray(environment), ways.text);
      const ranks = methods.map(way => [Number(!!way.legacy), order[way.type]]);
      assert.deepEqual(ranks, [...ranks].sort((a, b) => a[0] - b[0] || a[1] - b[1]), ways.text);
      for (const way of methods) assert.ok(way.label && (way.type === "key" || way.id), JSON.stringify(way));
      // (A ChatGPT plan signs in through Codex: only OpenAI's key is OpenCode's.)
      if (id === "openai") assert.ok(!methods.some(way => way.type === "oauth" && way.id?.startsWith("chatgpt")), ways.text);
      if (id === "anthropic") assert.ok(environment.includes("ANTHROPIC_API_KEY"), ways.text);
    }
    // Settings › Accounts in one read: OpenCode's providers each in its section, as the box says it.
    const catalog = await call("GET", "kuvo/accounts/catalog");
    assert.equal(catalog.status, 200, catalog.text);
    const copilot = catalog.json.engine.find(row => row.id === "github-copilot");
    assert.ok(copilot, catalog.text);
    assert.deepEqual([copilot.section, copilot.state, copilot.service, copilot.plan], ["addProvider", "signedOut", "copilot", true], JSON.stringify(copilot));
    assert.deepEqual(copilot.actions.map(action => action.id), ["signIn"], JSON.stringify(copilot));
    for (const row of catalog.json.engine) assert.ok(["providers", "addProvider"].includes(row.section) && row.name && row.line, JSON.stringify(row));
    // (And for a client from before the catalog, every account with its facts.)
    const before = await call("GET", "kuvo/sign-in/accounts");
    assert.equal(before.status, 200, before.text);
    assert.deepEqual(before.json.accounts.find(row => row.id === "github-copilot")?.state, "signedOut", before.text);
    const none = await call("GET", "kuvo/sign-in/methods?integration=nonesuch");
    assert.equal(none.status, 404, none.text);
    assert.equal(none.json.message, "There's no nonesuch to sign in to here.");
    const refused = await call("POST", "kuvo/sign-in/start?integration=anthropic", { methodID: "nonesuch" });
    assert.ok(refused.status >= 400, refused.text);
    assert.equal(refused.json.message, "OpenCode couldn’t open the provider’s sign-in page. Check OpenCode in Settings › Accounts and try again.");
    const over = await call("GET", "kuvo/sign-in/status?integration=anthropic&attempt=att_nonesuch");
    assert.ok(over.status >= 400, over.text);
    assert.match(over.json.message, /^(That sign-in is over\. Start it again\.|The sign-in status couldn’t be read\. Try again\.)$/, over.text);
  });

  test("a model gone from OpenCode's list keeps the name it had", { timeout: 120000 }, async () => {
    const started = await call("POST", "kuvo/sessions", { folder: other, model: { providerID: "freebie", id: "zero" } });
    assert.equal(started.status, 200, started.text);
    const id = started.json.info?.id ?? started.json.session;
    await until(async () => (await call("GET", `kuvo/sessions/models?sessions=${id}`)).json?.sessions?.[id]?.name === "Zero", "Its name was never known.", 20000, 200);
    await stop();
    const settings = settingsFor(model.url);
    settings.provider.freebie.models = { later: { name: "Later" } };
    write(openCodeConfig(root), JSON.stringify(settings));
    await serve(true);
    // (Its list is read again once OpenCode next runs, as for a turn here: nothing starts it for a
    // list it keeps.)
    const next = await call("POST", "kuvo/sessions", { folder: other, model: STAND_IN });
    assert.equal(next.status, 200, next.text);
    const nextID = next.json.info?.id ?? next.json.session;
    // This provider uses its key from settings. No sign-in is saved in OpenCode's database.
    const sent = await call("POST", `kuvo/sessions/${nextID}/send`, { id: "msg_runAgain", words: "Hello again.", delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    assert.notEqual(sent.json.waits, true, sent.text);
    const gone = await until(async () => {
      const answer = await call("GET", `kuvo/sessions/models?sessions=${id}`);
      return answer.json?.sessions?.[id]?.missing && answer.json.sessions[id];
    }, "The gone model was never said to be gone.", 60000, 250);
    assert.equal(gone.refusal, "Zero is no longer among Freebie’s models: choose another model.", JSON.stringify(gone));
    assert.equal(gone.missing, "gone");
    assert.equal(gone.action.do, "choose");
    assert.equal(gone.needs, undefined);
  });
});
