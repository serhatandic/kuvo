// An update on trial, with Kuvo ending at every single save of what waits: as a message is sent to
// a busy conversation or a stopped one, changed, taken back, and as its turn comes. Each time the
// version before takes over, goes on from there, and is updated again. Every message reaches its agent once, in
// its last words, and one that's taken back never does.
// All boxes are real, and are really ended. The agent is the scripted Antigravity (`acp.mjs`), which
// can't be asked whether it has a message.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, readJSON, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { settingsEngine, startClaudeBridge } from "./claude.mjs";

const desktop = { "x-kuvo-from": "app" };
const session = "ses_updateback";
const base = "kuvo/sessions/" + session;
const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN;
const skip = process.platform === "win32" || (!previous && "Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN to the released kuvo-box.");
const words = { msg_work: "Work on this first", msg_waits: "Waits behind it", msg_changed: "To be changed", msg_back: "To be taken back", msg_last: "Sent as the last one" };
const changed = "Said differently";

/** What a person does, in order. Each is asked again where Kuvo ended before it answered. */
const send = id => async box => {
  const sent = await box.ask("POST", "send", { id, words: words[id], delivery: "queue" });
  assert.equal(sent.status, 200, sent.text);
};
const post = route => async box => {
  const answer = await box.ask("POST", route, {});
  assert.equal(answer.status, 200, answer.text);
};
const goes = async box => box.goes();
const resume = post("queue/resume");
const waiting = [
  send("msg_waits"),
  send("msg_changed"),
  async box => {
    const opened = await box.ask("GET", "queue/msg_changed/edit");
    assert.equal(opened.status, 200, opened.text);
    if (opened.json.words === changed) return;
    const saved = await box.ask("POST", "queue/msg_changed/edit", { words: changed, revision: opened.json.revision });
    assert.equal(saved.status, 200, saved.text);
  },
  send("msg_back"),
  async box => {
    const removed = await box.ask("DELETE", "queue/msg_back?receipt=msg_ticket");
    assert.equal(removed.status, 200, removed.text);
  },
];
/** What waits after each of those. */
const waits = [["msg_waits"], ["msg_waits", "msg_changed"], ["msg_waits", "msg_changed"], ["msg_waits", "msg_changed", "msg_back"], ["msg_waits", "msg_changed"]];
const plans = {
  // In its agent's line.
  busy: { first: [send("msg_work"), box => box.works()], goes },
  // In the box's queue.
  stopped: { first: [post("stop")], goes: resume },
};

/** The whole of it, with Kuvo ending the `time`th time it gets to `step`. Whether it got there.
 * `stays`: it starts again and the update holds, in place of the version before taking over. */
async function run(t, plan, step, time, stays = false) {
  const { first, goes } = plans[plan], works = plan === "busy";
  const steps = [...first, ...waiting, goes, send("msg_last")];
  const { computer } = await bench(t, { agents: true });
  const here = await computer(`update-back-${plan}-${step}-${time}${stays ? "-stays" : ""}`);
  here.agents.seed(session, { directory: here.home });
  here.agents.script(words.msg_work, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Working." } } }, { until: "worked" }]);
  const mark = path.join(here.home, "run/test-storage-trial");
  const direct = text => here.agents.inputs().filter(prompt => prompt.includes(text)).length;
  let interrupted = [];
  // An unsent request can come with the next one, even if an empty assistant
  // step was saved before Stop. Count each such delivery. Older versions sent
  // the missed words as history, where later quotations aren't new requests.
  const heard = text => {
    let count = 0;
    for (const prompt of here.agents.prompts()) {
      const parts = prompt.split("\n\nUser message:\n");
      const input = parts.pop();
      const words = `[You]\n${text}`;
      for (const history of parts) {
        const carried = history.split("Earlier messages that didn't reach an agent, in order.")[1];
        if (carried?.includes(words)) count++;
        else if (!count && interrupted.includes(text) && history.includes(words)) count++;
      }
      if (input.includes(text)) count++;
    }
    return count;
  };
  const said = () => JSON.stringify(here.agents.prompts());
  let failed = [];

  const started = async (binary, env) => {
    const child = here.start(binary, env);
    const record = await child.ready();
    const box = {
      child, record,
      ask: (method, route, body) => request(record, method, `${base}/${route}`, body, desktop, 45000),
      async items() {
        const queue = await box.ask("GET", "queue?items=1");
        assert.equal(queue.status, 200, queue.text);
        return queue.json.items ?? [];
      },
      works: () => until(async () => { await box.looksAt(); return heard(words.msg_work) > 0; }, async () => `The first turn never began. ${said()} ${JSON.stringify(await box.items())} ${JSON.stringify(await here.agents.rows(record, session))} ${fs.readFileSync(path.join(here.home, "agents/sessions", session, "agent.json"), "utf8")}`, 20000),
      /** Nothing waits, and all that's in the conversation reached the agent. */
      rests: () => until(async () => {
        await box.looksAt();
        // (What an earlier one stopped with isn't always this one's to begin: a person lets it go on.)
        if ((await box.items()).length) return void await box.ask("POST", "queue/resume", {});
        const rows = await here.agents.rows(record, session);
        interrupted = rows.filter((row, at) => row.type === "user" && rows[at + 1]?.type === "idle" && rows[at + 1].outcome === "interrupted")
          .map(row => row.id === "msg_changed" ? changed : words[row.id]);
        // (Its agent's program can be gone as a turn begins on it: the turn then failed, and says so.)
        failed = rows.filter((row, at) => row.type === "user" && rows[at + 1]?.type === "idle" && rows[at + 1].outcome === "failed" && rows[at + 1].error?.message === "").map(row => row.id);
        return rows.every(row => row.type !== "user" || failed.includes(row.id) || heard(row.id === "msg_changed" ? changed : words[row.id])) && rows.at(-1)?.type === "idle";
      }, async () => `What waited never went. ${said()} ${JSON.stringify(await box.items())} ${JSON.stringify(await here.agents.rows(record, session))}`, 40000, 200),
      goes: () => here.agents.go("worked"),
      /** One nobody can say the agent has is said so, and is the person's to send again or not. */
      async looksAt() {
        for (const item of await box.items()) {
          if (!/not confirmed/.test(item.deliveryLine ?? "")) continue;
          const text = item.id === "msg_changed" ? changed : words[item.id];
          const answer = direct(text) ? await box.ask("DELETE", `queue/${item.id}?receipt=${item.id.replace("msg_", "msg_again")}`) : await box.ask("POST", `queue/${item.id}/now`, {});
          // (Or it said in between that it went.)
          assert.ok([200, 404].includes(answer.status), answer.text);
        }
      },
    };
    return box;
  };

  write(mark, "versions/0.8.0-beta.103-000000000000/bin\n");
  const tried = await started(undefined, { KUVO_TEST_SEND_STOP: `${step}#${time}` });
  let ended = false, at = 0;
  void tried.child.exited.then(() => { ended = true; });
  for (; at < steps.length; at++) {
    try { await steps[at](tried); }
    catch (error) {
      // (It says nothing any more a moment before it's seen to have ended.)
      await Promise.race([tried.child.exited, delay(3000)]);
      if (!ended) throw error;
      break;
    }
  }
  const reached = ended || await Promise.race([tried.child.exited.then(() => true), delay(at === steps.length ? 4000 : 0)]) === true;
  await tried.child.stop();

  if (!stays) fs.rmSync(mark);
  const before = await started(stays ? undefined : boxBinary(previous));
  if (at < steps.length) await steps[at++](before);
  // (What an older Kuvo loses where it ends as a turn starts was its own to mend.)
  if (at > 0 && works) await before.works();
  const waited = waits[at - first.length - 1];
  if (waited) await until(async () => JSON.stringify((await before.items()).map(item => item.id)) === JSON.stringify(waited),
    async () => `The version before hasn't got ${waited}: ${JSON.stringify(await before.items())}`, 15000);
  // (Its queue can read as empty for a moment after it starts, with a message about to begin there.)
  if (at > steps.findIndex(step => step === goes)) for (let rested = 0; rested < 6; rested++) {
    await before.rests();
    await delay(200);
    if ((await before.items()).length) rested = -1;
  }
  // (As its keeper has it make way for an update: its agent's turn goes on. Stopped for good, that ends
  // too, and what waits may begin before the next thing a person does.)
  fs.copyFileSync(path.join(here.home, "run/serve.json"), path.join(here.home, "run/next-resident.json"));
  await before.child.stop();

  // (Its next start is the next update's trial, or the first one after this one's.)
  if (stays) fs.rmSync(mark);
  else write(mark, "versions/0.8.0-beta.103-000000000000/bin\n");
  const again = await started();
  for (; at < steps.length; at++) await steps[at](again);
  await until(async () => { await again.rests(); return heard(words.msg_last) > 0 || failed.includes("msg_last"); }, "The last one never went.", 40000, 200);
  await delay(500);
  const told = `${plan}, ${step}#${time}${stays ? ", stays" : ""}: ${said()}`;
  const once = (id, text = words[id]) => heard(text) || Number(failed.includes(id));
  assert.deepEqual([once("msg_work"), once("msg_waits"), heard(words.msg_changed), once("msg_changed", changed), heard(words.msg_back), once("msg_last")], [Number(works), 1, 0, 1, 0, 1], told);
  const users = await here.agents.users(again.record, session);
  assert.deepEqual([...users].sort(), ["msg_changed", "msg_last", "msg_waits", ...works ? ["msg_work"] : []], told);
  await again.child.stop();
  return reached;
}

for (const [plan, steps] of Object.entries({
  busy: ["line-kept", "line-filed", "line-saved"],
  stopped: ["queue-kept", "queue-filed", "queue-saved", "queue-in-line", "line-kept", "line-filed"],
})) for (const step of steps) for (const stays of [false, true]) {
  test(`what waits in a ${plan} conversation outlasts an update that ${stays ? "is started again" : "goes back"}, wherever Kuvo ended ("${step}")`,
    { skip: stays ? process.platform === "win32" : skip, timeout: 1500000 }, async t => {
      for (let time = Number(process.env.FROM ?? 1), more = true; more; time++) {
        assert.ok(time < 60, "It never ends by itself.");
        await t.test(`the ${time}. time`, { timeout: 120000 }, async t => { more = await run(t, plan, step, time, stays); });
      }
    });
}

/** The agents' part of a released 0.7.2 (its `kuvo-agents.js`) on a computer. */
async function earlier(t, here) {
  const engine = await settingsEngine(here.home);
  t.after(() => engine.close());
  const bridge = await startClaudeBridge({ typescript: true }, here.home, { ...here.env, KUVO_ENGINE_PID: String(process.pid) }, { engine, bundle: released });
  t.after(() => bridge.stop());
  const { port } = readJSON(path.join(here.home, "run/bridge.json"));
  const ask = async (method, route, body) => {
    const answer = await fetch(`http://127.0.0.1:${port}/api/session/${session}/${route}`, {
      method, headers: { authorization: "Basic " + Buffer.from("opencode:fixture").toString("base64"), "content-type": "application/json" }, body: body && JSON.stringify(body),
    });
    const text = await answer.text();
    assert.ok(answer.ok, `${answer.status} ${text} ${bridge.log()}`);
    return text ? JSON.parse(text).data : undefined;
  };
  return { ask, stop: () => bridge.stop(), waits: async () => (await ask("GET", "inbox")).map(input => [input.id, input.payload.text]) };
}

const released = process.env.KUVO_CONFORMANCE_072;
for (const step of [undefined, "line-filed#1", "line-filed#2", "line-saved#1", "line-saved#2", "line-kept#1", "line-kept#2"]) {
  test(`what waits goes from 0.7.2 to an update, back and there again${step ? `, with Kuvo ended at "${step}"` : ""}`,
    { skip: process.platform === "win32" || (!released && "Set KUVO_CONFORMANCE_072 to the released 0.7.2's kuvo-agents.js."), timeout: 120000 }, async t => {
      const { computer } = await bench(t, { agents: true });
      const here = await computer("from-072");
      here.agents.seed(session, { directory: here.home });
      const waits = id => [id, "The words of " + id];
      // Its line after a turn that failed: what waits stays there until a person lets it go on.
      const file = path.join(here.home, "agents/sessions", session, "agent.json");
      const before = ["msg_a", "msg_b", "msg_c"].map(id => ({ id, text: waits(id)[1], files: [], delivery: "queue" }));
      write(file, JSON.stringify({ inbox: before, threads: { antigravity: { state: {} } } }));

      const old = await earlier(t, here);
      await old.ask("DELETE", "inbox/msg_a");
      await old.ask("POST", "prompt", { id: "msg_d", text: waits("msg_d")[1], delivery: "queue" });
      assert.deepEqual(await old.waits(), ["msg_b", "msg_c", "msg_d"].map(waits));
      await old.stop();

      const mark = path.join(here.home, "run/test-storage-trial");
      const started = async env => {
        const child = here.start(undefined, env);
        const record = await child.ready();
        const ask = (method, route, body) => request(record, method, `${base}/${route}`, body, desktop, 45000);
        const items = async () => {
          const queue = await ask("GET", "queue?items=1");
          assert.equal(queue.status, 200, queue.text);
          return (queue.json.items ?? []).map(item => item.id);
        };
        return { child, record, ask, items };
      };
      write(mark, "versions/0.7.2-000000000000/bin\n");
      let box = await started(step && { KUVO_TEST_SEND_STOP: step });
      const taken = async () => assert.equal((await box.ask("DELETE", "queue/msg_b?receipt=msg_ticket")).status, 200);
      const changed = async () => {
        const opened = await box.ask("GET", "queue/msg_c/edit");
        assert.equal(opened.status, 200, opened.text);
        const saved = await box.ask("POST", "queue/msg_c/edit", { words: waits("msg_new")[1], revision: opened.json.revision });
        assert.equal(saved.status, 200, saved.text);
      };
      try { await taken(); await changed(); }
      catch (error) {
        if (!step) throw error;
        await box.child.exited;
      }
      await box.child.stop();
      fs.rmSync(mark);

      const back = await earlier(t, here), still = await back.waits();
      // (A change Kuvo ended in may be there or not, but whole. What nobody touched is there.)
      const could = [["msg_b", "msg_c", "msg_d"].map(waits), ["msg_c", "msg_d"].map(waits), [["msg_c", waits("msg_new")[1]], waits("msg_d")]];
      assert.ok((step ? could : could.slice(-1)).some(line => JSON.stringify(line) === JSON.stringify(still)), JSON.stringify(still));
      await back.ask("DELETE", "inbox/msg_d");
      await back.ask("POST", "prompt", { id: "msg_e", text: waits("msg_e")[1], delivery: "queue" });
      // (Taken out just before Kuvo ended, which that version never heard of: it stays out.)
      const left = (await back.waits()).filter(([id]) => step !== "line-kept#1" || id !== "msg_b");
      await back.stop();

      write(mark, "versions/0.7.2-000000000000/bin\n");
      box = await started();
      await until(async () => JSON.stringify(await box.items()) === JSON.stringify(left.map(([id]) => id)),
        async () => JSON.stringify([await box.items(), left, readJSON(file), await here.agents.rows(box.record, session)]));
      fs.rmSync(mark);
      const heard = text => here.agents.inputs().filter(prompt => prompt.includes(text)).length;
      await until(async () => {
        if (!(await box.items()).length) return true;
        await box.ask("POST", "queue/resume", {});
      }, async () => "What waited never went. " + JSON.stringify(await box.items()), 40000, 300);
      await delay(500);
      assert.deepEqual(left.map(([, text]) => heard(text)), left.map(() => 1), JSON.stringify(here.agents.inputs()));
      assert.deepEqual((await here.agents.users(box.record, session)).sort(), left.map(([id]) => id).sort());
      // The update stayed: nothing in the file waits any more.
      await until(() => !("inbox" in readJSON(file)), () => JSON.stringify(readJSON(file)), 15000);
    });
}
