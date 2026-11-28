// A message goes to its conversation once by its id, however often it's sent again: at once (its
// answer lost on the way), and after the box starts again. Through a real resident and the
// scripted Grok CLI.
import assert from "node:assert/strict";
import { test } from "node:test";
import { request } from "./adapter.mjs";
import { scriptedAcp, providers } from "./acp.mjs";

const headers = { "x-kuvo-from": "app" };
const session = "ses_sendonce";
const words = "only once, please";

test("a message sent again under its id reaches its conversation once, also after the box starts again", { timeout: 90000 }, async () => {
  const grok = await scriptedAcp({ names: ["grok"], agy: false });
  try {
    grok.seed(session, providers.grok, {});
    grok.script(words, [{ update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "Ready." } } }]);
    await grok.start();
    const send = () => request(grok.listener, "POST", `kuvo/sessions/${session}/send`, { id: "msg_sendonce1", words, delivery: "steer" }, headers, 45000);
    const first = await send();
    assert.equal(first.status, 200, first.text);
    const again = await send();
    assert.equal(again.status, 200, again.text);
    assert.deepEqual(again.json, first.json);
    await grok.idles(session);
    await grok.stop();
    await grok.start();
    const after = await send();
    assert.equal(after.status, 200, after.text);
    // Time for a repeat to start, were it sent.
    await new Promise(resolve => setTimeout(resolve, 1500));
    const prompts = grok.sent("session/prompt").filter(message => message.params.prompt.some(part => part.text?.includes(words)));
    assert.equal(prompts.length, 1, "the agent was asked once");
    const rows = await grok.rows(session);
    assert.equal(rows.filter(row => row.type === "user" && row.id === "msg_sendonce1").length, 1);
    assert.equal(rows.filter(row => row.type === "idle").length, 1);
  } catch (error) {
    throw new Error([error.message, grok.log()].join("\n"), { cause: error });
  } finally {
    await grok.close();
  }
});
