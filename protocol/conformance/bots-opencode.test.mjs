// Bots on one of OpenCode's models (PROTOCOL.md, `kuvo/bots`), on the pinned OpenCode with a
// labelled stand-in model: made from a template, waiting, their conversation marked as the bot's,
// and told who they are and where they run (on a Mac, and on a machine), on the OpenCode agent.
// These cases assert what the app reads and what the model hears.
import assert from "node:assert/strict";
import { createHmac } from "node:crypto";
import http from "node:http";
import fs from "node:fs";
import path from "node:path";
import { after, before, describe, test } from "node:test";
import { stopFixtureHolders } from "./claude.mjs";
import { boxBinary, isolatedEnv, localRelay, privateHome, request, scratch, startBox, until, write } from "./adapter.mjs";
import { installOpenCode, openCodeEnv, openCodeConfig, STAND_IN, standInModel, standInSettings } from "./opencode-model.mjs";

import { fixtureAgent, seedCatalog } from "./marketplace-fixture.mjs";
import { relayLeaseStandIn } from "./stand-ins/relay-lease-stand-in.mjs";

const pinned = process.env.KUVO_CONFORMANCE_OPENCODE;
const headers = { "x-kuvo-from": "app" };
const binary = boxBinary();
const skip = !pinned && "Set KUVO_CONFORMANCE_OPENCODE to the pinned OpenCode (used in place).";
const words = new URL("../../box/resources/shared/bot-words.json", import.meta.url);

for (const [where, mac, told] of [
  ["a machine", false, "You have a web browser: one on this machine"],
  ["a Mac", true, "You run on this Mac."],
]) {
  describe(`Bots on OpenCode's models, on ${where}`, { skip }, () => {
    let root, home, model, relay, helper, box, listener, beforeBot;
    const script = [];

    before(async () => {
      root = fs.realpathSync(scratch());
      home = path.join(root, "box");
      privateHome(home);
      write(path.join(home, "folder-version.json"), '{"version":23}\n');
      installOpenCode(root, home, pinned);
      model = await standInModel(script);
      const settings = standInSettings(model.url);
      settings.provider[STAND_IN.providerID].models.other.variants = { low: {}, high: {} };
      write(openCodeConfig(root), JSON.stringify(settings));
      write(path.join(home, "box", "opencode.json"), "{}\n");
      write(path.join(home, "bin", "bot-words.json"), fs.readFileSync(words));
      seedCatalog(home);
      if (mac) write(path.join(home, "box", "kind"), "mac\n");
      const env = { ...openCodeEnv(root, isolatedEnv(root)), KUVO_SANDBOX: "off", OPENCODE_DISABLE_MODELS_FETCH: "1" };
      const leases = relayLeaseStandIn();
      relay = await localRelay({ request: leases.request });
      if (mac) {
        // A Mac's setup keys live in Kuvo Helper, not in its resident's folder.
        // Give this scratch Mac an identity from the helper boundary so Marketplace
        // can keep the catalog bot's shared skills, as on a real installed Mac.
        const password = "fixture-helper-password";
        const identity = Object.fromEntries(["key", "secret", "sign"].map((name, i) =>
          [name, Buffer.alloc(32, 94 + i).toString("base64url")]));
        helper = http.createServer(async (req, res) => {
          const chunks = [];
          for await (const chunk of req) chunks.push(chunk);
          const body = JSON.parse(Buffer.concat(chunks).toString() || "{}");
          const send = (status, value) => res.writeHead(status, { "content-type": "application/json", "x-kuvo-host-version": "1" }).end(JSON.stringify(value));
          if (req.url === "/hello") {
            const proof = createHmac("sha256", password).update(["kuvo-host-hello", body.nonce, req.headers.host].join("\0")).digest("hex");
            return send(200, { proof });
          }
          if (req.url === "/link/identity" && req.headers.authorization === `Bearer ${password}`) return send(200, identity);
          return send(404, {});
        });
        await new Promise(resolve => helper.listen(0, "127.0.0.1", resolve));
        write(path.join(home, "run", "host.json"), JSON.stringify({
          formatVersion: 1, password, url: `http://127.0.0.1:${helper.address().port}`,
        }));
        write(path.join(home, "run", "link.json"), JSON.stringify({ name: "Fixture Mac", phones: [] }));
      }
      box = startBox({ binary, home, env, relay, mac });
      listener = await box.ready();
      // The real picker lists OpenCode's provider models after a first turn on that
      // computer. Catalog bots validate the chosen model through the same picker as
      // Marketplace Add, so first establish its list with the stand-in model.
      const work = path.join(root, "work");
      fs.mkdirSync(work);
      const seed = await request(listener, "POST", "kuvo/sessions", { folder: work, model: STAND_IN }, headers, 30000);
      assert.equal(seed.status, 200, seed.text);
      const id = seed.json.info?.id ?? seed.json.session;
      script.push({ text: "Ready." });
      const sent = await request(listener, "POST", `kuvo/sessions/${id}/send`, { id: "msg_fillBotList", words: "Say ready.", delivery: "steer" }, headers, 30000);
      assert.equal(sent.status, 200, sent.text);
      await until(() => model.requests.some(asked => asked.tools?.length), "OpenCode's first turn never reached the model.", 60000);
      await until(async () => {
        const rows = await request(listener, "GET", `kuvo/agents/api/session/${id}/message?limit=50&order=asc`, undefined, headers, 30000);
        const offered = await request(listener, "GET", "kuvo/models/offered", undefined, headers, 30000);
        return rows.status === 200 && (rows.json.data ?? rows.json).some(row => row.type === "idle")
          && offered.json?.models?.some(each => each.providerID === STAND_IN.providerID && each.id === STAND_IN.id);
      }, "OpenCode never finished filling its model list.", 60000);
      beforeBot = model.requests.length;
    });

    after(async () => {
      await box?.stop();
      if (home) await stopFixtureHolders(home);
      if (helper) {
        helper.closeAllConnections();
        await new Promise(resolve => helper.close(resolve));
      }
      await relay?.close();
      await model?.close();
      if (root) fs.rmSync(root, { recursive: true, force: true, maxRetries: 5 });
    });

    const call = (method, route, body, timeout = 30000) => request(listener, method, route, body, headers, timeout);
    let bot;

    test("a bot made from a template on one of its models waits, with the template's job for the composer", { timeout: 90000 }, async () => {
      await until(async () => (await call("GET", "kuvo/marketplace")).json?.listState === "confirmed",
        "Marketplace never read its setup.", 30000);
      const made = await call("POST", "kuvo/bots", { name: fixtureAgent.title, template: fixtureAgent.id, model: STAND_IN });
      assert.equal(made.status, 201, made.text);
      bot = made.json.bot;
      assert.match(bot.id ?? "", /\S/);
      assert.match(bot.session ?? "", /^ses_/);
      assert.deepEqual([bot.name, bot.paused, bot.watching, bot.model], [fixtureAgent.title, true, 0, STAND_IN]);
      assert.equal(typeof bot.look, "object");
      assert.equal(typeof made.json.firstMessage, "string");
      const listed = await call("GET", "kuvo/bots");
      assert.equal(listed.status, 200, listed.text);
      assert.ok(listed.json.bots.some(each => each.id === bot.id && each.session === bot.session && each.name === fixtureAgent.title), listed.text);
      // It waits: nothing went to the model.
      assert.equal(model.requests.slice(beforeBot).filter(asked => asked.tools?.length).length, 0);
    });

    test(`a bot made is told who it is and that it runs on ${where}, and its conversation is marked as its`, { timeout: 120000 }, async () => {
      let found;
      // The conversation exists on disk before the resident's session projection catches up.
      await until(async () => {
        found = await call("GET", `kuvo/sessions/${bot.session}/location`);
        if ([404, 503].includes(found.status)) return false;
        assert.equal(found.status, 200, found.text);
        return true;
      }, () => `Its location never answered: ${found?.text}`, 30000, 200);
      const at = JSON.stringify(found.json).includes("agents") ? "kuvo/agents/" : "";
      // (The box makes it on the OpenCode agent.)
      assert.equal(at, "kuvo/agents/", found.text);
      const header = await call("GET", `${at}api/session/${bot.session}`);
      assert.equal(header.status, 200, header.text);
      assert.equal((header.json.data ?? header.json).metadata?.kuvo?.bot, bot.id);
      script.push({ text: `${fixtureAgent.title} here.` });
      const sent = await call("POST", `kuvo/sessions/${bot.session}/send`, { id: `msg_${Date.now().toString(36)}`, words: "Who are you?", delivery: "steer" });
      assert.equal(sent.status, 200, sent.text);
      const heard = await until(() => model.requests.slice(beforeBot).find(asked => asked.tools?.length), "The bot's turn never reached the model.", 90000, 250);
      // (Where in the request it's said is each one's own: the system prompt, or a reminder.)
      const system = JSON.stringify(heard.messages).replaceAll("\\u2019", "'").replaceAll("’", "'");
      assert.ok(system.includes(`You are ${fixtureAgent.title}, one of the user's bots in Kuvo`), system.slice(0, 1500));
      assert.ok(system.includes(told), `It wasn't told "${told}": ${system.slice(0, 1500)}`);
    });

    test("a bot is made, changed and proposed at one of its model's own efforts", { timeout: 90000 }, async () => {
      const other = variant => ({ providerID: STAND_IN.providerID, id: "other", variant });
      const made = await call("POST", "kuvo/bots", { name: "Mira", job: "Keep watch.", model: other("low"), request: "effort-made" });
      assert.equal(made.status, 201, made.text);
      assert.deepEqual(made.json.bot.model, other("low"));
      const changed = await call("PATCH", `kuvo/bots/${made.json.bot.id}`, { effort: "high" });
      assert.equal(changed.status, 200, changed.text);
      assert.deepEqual(changed.json.bot.model, other("high"));
      const refused = await call("PATCH", `kuvo/bots/${made.json.bot.id}`, { effort: "max" });
      assert.equal(refused.status, 400, refused.text);

      const session = made.json.bot.session;
      const proposed = await call("POST", "kuvo/agent-tools", { name: "bot_propose", session,
        arguments: { name: "Wren", job: "Write the notes.", model: `${STAND_IN.providerID}/other`, effort: "low" } });
      assert.equal(proposed.json?.isError, false, proposed.text);
      const card = (await call("GET", `kuvo/sessions/${session}/asks`)).json.asks.find(ask => ask.proposal);
      const answered = await call("POST", `kuvo/sessions/${session}/asks/${card.id}`, { answer: "once", version: card.proposal.version });
      assert.equal(answered.status, 200, answered.text);
      const wren = await until(async () => (await call("GET", "kuvo/bots")).json.bots.find(each => each.name === "Wren"), "Wren was never made.", 30000);
      assert.deepEqual(wren.model, other("low"));
    });
  });
}
