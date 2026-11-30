// A bot's quiet marks (PROTOCOL.md, "What a bot is doing now", Seen): a bot whose turn ended is
// Done (a client's blue dot) until a client says it was seen; then it's Idle, as its box says it to
// every client, its own conversation read too, and it stays so after its computer restarts.
// Claude Code's stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { provider as claude, scriptedClaude } from "./claude.mjs";

const headers = { "x-kuvo-from": "app" };
const words = new URL("../../box/src/shared/bot-words.json", import.meta.url);
const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;

test("a bot seen is no longer new, its own conversation read, and stays so after its computer restarts", { timeout: 120000, skip }, async () => {
  const harness = await scriptedClaude({});
  try {
    write(path.join(harness.home, "bin", "bot-words.json"), fs.readFileSync(words));
    let listener = await harness.start();
    const ask = (method, route, body) => request(listener, method, route, body, headers, 45000);
    const model = { providerID: claude, id: "opus" };
    await until(async () => (await ask("GET", "kuvo/models/offered?refresh=1")).json?.models?.some(each => each.providerID === claude && each.id === "opus"),
      "Claude Code's model was never offered.", 45000, 250);
    const made = await ask("POST", "kuvo/bots", { name: "Scout", model, request: "bots-seen-request" });
    assert.equal(made.status, 201, made.text);
    const { bot } = made.json;
    const state = async () => (await ask("GET", "kuvo/bots")).json?.bots?.find(each => each.id === bot.id)?.now?.state;
    // (Its own conversation unread, as the list says it: `unread` while its turn isn't read.)
    const unread = async () => {
      const row = (await ask("GET", "kuvo/sessions/list")).json?.sessions?.[bot.session];
      assert.ok(row, `its conversation isn't listed: ${bot.session}`);
      return row.unread !== undefined;
    };
    // Its greeting ends its first turn (a bot's own, not news); then it answers you: new to you.
    let now;
    await until(async () => (await ask("GET", `kuvo/agents/api/session/${bot.session}/message`)).json?.data?.some(row => row.type === "idle"), "It never greeted you.", 45000, 250);
    const sent = await ask("POST", `kuvo/sessions/${bot.session}/send`, { id: "msg_botsSeen", words: "How is the build?", delivery: "steer" });
    assert.equal(sent.status, 200, sent.text);
    const said = async () => JSON.stringify({ bot: (await ask("GET", "kuvo/bots")).json?.bots?.find(each => each.id === bot.id)?.now, row: (await ask("GET", "kuvo/sessions/list")).json?.sessions?.[bot.session] });
    let last;
    await until(async () => { last = await said(); return (now = await state()) === "done"; }, () => `Its answer never came as new: ${now} ${last}`, 45000, 250);
    assert.equal(await unread(), true, "its answer is unread");

    // Seen: Idle, its conversation read, and nothing waits on you.
    const seen = await ask("POST", `kuvo/bots/${bot.id}/seen`, {});
    assert.equal(seen.status, 200, seen.text);
    await until(async () => (now = await state()) === "idle", () => `Seen, it stayed ${now}`, 15000, 100);
    assert.equal(await unread(), false, "its own conversation is read");
    assert.equal((await ask("GET", "kuvo/waiting")).json.bots, 0);

    // Its computer restarts: what was seen stays seen.
    await harness.stop();
    listener = await harness.start();
    await until(async () => (now = await state()) !== undefined, "It isn't listed after the restart.", 45000, 250);
    assert.equal(now, "idle", "seen before the restart, it's new again");
    assert.equal(await unread(), false, "its conversation is unread again after the restart");
  } catch (error) {
    throw new Error([error.message, harness.log()].join("\n"), { cause: error });
  } finally {
    await harness.close();
  }
});
