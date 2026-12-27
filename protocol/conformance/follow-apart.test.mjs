// A conversation followed from another computer: every word of it comes, in order, and it's still
// followed after it was quiet for longer than a follow nobody keeps lasts, and with nothing followed
// nothing is said. KUVO_LEAD_BIN, where given, is an earlier release on either side.
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { createInterface } from "node:readline";
import { test } from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { boxBinary, openLine, until } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const earlier = process.env.KUVO_LEAD_BIN && boxBinary(process.env.KUVO_LEAD_BIN);
const app = { "x-kuvo-from": "app" };

async function followed(t, { studio: onStudio, lab: onLab } = {}) {
  const { computer, leases } = await bench(t, { agents: true });
  const studio = await computer("Studio", onStudio), lab = await computer("Lab", onLab);
  const said = [];
  const start = async (name, box) => {
    const run = box.start(undefined, { KUVO_TEST_RELAY_TRAFFIC: "1" });
    createInterface({ input: run.child.stderr }).on("line", line => { const kind = line.match(/^relay-frame (sessionFollows?) /)?.[1]; if (kind) said.push(`${name} ${kind}`); });
    const record = await run.ready();
    return { record, ask: box.connect(record), run };
  };
  const main = await start("Studio", studio);
  const setup = (await main.ask("GET", "kuvo/setup")).json;
  const code = await main.ask("POST", "kuvo/computers/add/code", {}, { "x-kuvo-from": "mac" });
  assert.equal(code.status, 201, code.text);
  await until(() => leases.leaseFor(setup.setup), "the main never claimed its lease");
  const joined = await lab.join(code.json.code);
  assert.equal(joined.code, 0, joined.log);
  lab.agents.seed("ses_far", { title: "Far", messages: [{ type: "user", text: "Hello" }, { type: "assistant", content: [{ type: "text", text: "Hi." }] }, { type: "idle", outcome: "succeeded" }] });
  const other = await start("Lab", lab);
  const key = (await other.ask("GET", "kuvo/setup")).json.you.key;
  await until(async () => (await main.ask("GET", `kuvo/peer-session/${key}/ses_far/location`, undefined, app)).json?.place === "agents", "Studio never heard of Lab's conversation", 30000);

  const topics = Object.fromEntries(["events", "asks/events", "queue/events"].map(what => [what, `kuvo/peer-session/${key}/ses_far/${what}`]));
  // An old reader never opts in. An old owner gets the new reader's
  // request and must still answer in full on the existing route.
  if (!onStudio) topics.events += "?changes=append";
  const line = await openLine(main.record, "?watch=" + Buffer.from(JSON.stringify(topics)).toString("base64url"), "kuvo/line", app, 200000);
  assert.equal(line.status, 200);
  const heard = [];
  let id;
  (async () => { try { for await (const event of line.frames()) if (event.hello) id = event.hello.line; else if (event.t === "events") heard.push(event); } catch { /* closed */ } })();
  await until(() => heard.some(event => JSON.stringify(event).includes("server.connected")), "the conversation was never followed", 20000);

  const says = async (id, words) => {
    const from = heard.length;
    const script = words.flatMap(text => [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } }, { wait: 40 }]);
    if (id === "second") script.push(
      { update: { sessionUpdate: "tool_call", toolCallId: "verify", kind: "execute", status: "in_progress", title: "Verify", rawInput: { command: "verify" } } },
      { update: { sessionUpdate: "tool_call_update", toolCallId: "verify", status: "completed", content: [{ type: "content", content: { type: "text", text: "Verified." } }] } },
    );
    lab.agents.script(id, script);
    const sent = await other.ask("POST", "kuvo/agents/api/session/ses_far/prompt", { id: `msg_${id}`, text: id }, app);
    assert.ok(sent.status < 300, sent.text);
    const text = () => heard.slice(from).map(event => event.d ?? event.data ?? {}).filter(event => event.type?.endsWith("text.delta")).map(event => event.data.delta).join("");
    await until(() => text() === words.join(""), () => `heard ${JSON.stringify(text())}\n${JSON.stringify(heard.slice(from, from + 3))}`, 20000);
    const data = type => heard.slice(from).map(event => event.d ?? event.data).find(event => event?.type === type)?.data;
    await until(() => data("session.text.ended"), "the answer never ended", 20000);
    const end = data("session.text.ended");
    if (onStudio || onLab) {
      assert.equal(end.text, words.join(""));
      assert.equal(end.textCheck, undefined);
    } else {
      assert.equal(end.text, undefined);
      assert.equal(typeof end.textCheck, "string");
    }
    if (id === "first") {
      await until(() => data("session.execution.succeeded"), "the turn never finished", 20000);
      const answer = words.join("");
      const hint = createHash("sha256").update(answer).digest().subarray(0, 8).toString("base64url");
      for (const box of [main, other]) {
        // An older client names no words. A newer client can also open a
        // released owner's page directly, without its local resident.
        const base = "kuvo/sessions/ses_far/open?limit=100&since=";
        const read = await box.ask("GET", base + (onStudio ? "" : "&heard=" + hint), undefined, app);
        assert.equal(read.status, 200, read.text);
        const compact = !onStudio && (box === main || !onLab);
        assert.equal(read.json.heard === true, compact);
        const has = text => read.json.data.some(row => row.content?.some(part => part.type === "text" && text(part.text)));
        if (compact) {
          assert.ok(has(text => text?.$heard === 0));
          assert.ok(!read.text.includes(answer));
        } else {
          assert.ok(has(text => text === answer));
        }
        const legacy = await box.ask("GET", base, undefined, app);
        assert.equal(legacy.json.heard, undefined);
        assert.ok(legacy.text.includes(answer));
        assert.equal(legacy.json.page, read.json.page);
      }
    }
    if (id === "second") {
      await until(() => data("session.tool.success"), "the tool never ended", 20000);
      const result = data("session.tool.success");
      if (onStudio || onLab) {
        assert.equal(result.tool, undefined);
        assert.equal(result.input.command, "verify");
        assert.equal(result.content[0].text, "Verified.");
      } else {
        assert.equal(result.tool.state.status, "completed");
        assert.equal(JSON.stringify(result).split("Verified.").length, 2);
      }
    }
  };
  await says("first", Array.from({ length: 60 }, (_, n) => `word ${n} `));
  const before = heard.length;
  await delay(80000);
  assert.ok(!heard.slice(before).some(event => event.end || event.gap || JSON.stringify(event).includes("server.connected")), `it was opened again: ${JSON.stringify(heard.slice(before))}`);
  const quiet = said.length;
  await says("second", ["still ", "followed"]);
  // (The conversation is left. A line that only dropped is waited for, and its follows with it.)
  const left = await main.ask("POST", "kuvo/line/watch", { line: id, watch: {} }, app);
  assert.ok(left.status < 300, left.text);
  await delay(3000);
  const closed = said.length;
  await delay(40000);
  assert.equal(said.length, closed, `nobody follows, and it goes on: ${said.slice(closed)}`);
  line.close();
  return { said, quiet };
}

test("a conversation followed from another computer loses no word and stays followed while it's quiet", { timeout: 240000 }, async t => {
  const { said, quiet } = await followed(t);
  // (About two seconds of words, then three follows kept for 80 seconds.)
  assert.ok(quiet < 60, `${quiet} messages: ${said.join(", ")}`);
});
for (const older of ["studio", "lab"]) {
  test(`a conversation is followed as before where ${older === "lab" ? "its computer" : "the one that follows"} is on an earlier release`,
    { timeout: 240000, skip: !earlier && "no earlier box (KUVO_LEAD_BIN)" }, t => followed(t, { [older]: earlier }));
}
