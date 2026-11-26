// Side threads are stored on their own, and one-off answers do not write a parent message.
import assert from "node:assert/strict";
import { test } from "node:test";
import { boxBinary, openLine, request, until } from "./adapter.mjs";
import { headers } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";

const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;

test("a side question and its follow-up use the transcript and attachments, apart from the conversation", { skip, timeout: 120000 }, async () => {
  const codex = await scriptedCodex();
  const session = "ses_side_questions";
  const base = "kuvo/agents/api/kuvo/btw/" + session;
  const ask = (method, route, body) => request(codex.listener, method, base + route, body, headers, 45000);
  try {
    codex.seed(session);
    await codex.start();
    const info = await request(codex.listener, "GET", "kuvo/info", undefined, headers);
    assert.equal(info.status, 200, info.text);
    assert.ok(info.json.features.includes("btw.threads.events"), info.text);
    await codex.prompt(session, "Explain the parser");
    const before = await codex.idles(session);
    codex.script("What did you do?", [["item/completed", { item: { type: "agentMessage", id: "answer", text: "The parser." } }]]);
    const empty = await ask("POST", "", { question: " " });
    assert.equal(empty.status, 400, empty.text);
    const stream = await openLine(codex.listener, "", base + "/threads/events", headers, 45000);
    const frames = stream.frames();
    assert.equal(stream.status, 200);
    assert.deepEqual((await frames.next()).value, { threads: [] });
    const posted = await ask("POST", "", {
      question: "What did you do?",
      files: [{ name: "example.txt", uri: "data:text/plain,Example%20input" }],
    });
    assert.equal(posted.status, 200, posted.text);
    const id = posted.json.data.id;
    assert.equal(posted.json.data.state, "answering");
    const first = await until(async () => {
      const answer = await ask("GET", "/threads");
      const question = answer.json.threads?.[0]?.questions?.[0];
      return question && question.state !== "answering" && question;
    }, () => "It never answered: " + codex.log(), 30000);
    try {
      let next;
      do { next = await frames.next(); } while (!next.done && next.value.threads[0]?.questions[0]?.state !== "answered");
      assert.equal(next.value?.threads[0]?.questions[0]?.answer, "The parser.");
    } finally { stream.close(); }
    assert.equal(first.state, "answered", JSON.stringify(first));
    assert.equal(first.answer, "The parser.");
    assert.deepEqual(first.files, ["example.txt"]);
    assert.equal(first.attached, undefined);
    const oneoff = codex.sent("thread/start").find(line => line.params.ephemeral === true);
    assert.ok(oneoff, JSON.stringify(codex.sent("thread/start")));
    assert.equal(oneoff.params.approvalPolicy, "never");
    assert.equal(oneoff.params.sandbox, "read-only");
    const prompt = codex.sent("turn/start").at(-1).params.input[0].text;
    assert.match(prompt, /Person: Explain the parser/);
    assert.match(prompt, /Example input/);
    assert.match(prompt, /<question>\nWhat did you do\?/);
    assert.deepEqual(await codex.rows(session), before);
    const follow = await ask("POST", "", { question: "And why?", thread: id });
    assert.equal(follow.status, 200, follow.text);
    const thread = await until(async () => {
      const answer = await ask("GET", "/threads");
      const thread = answer.json.threads?.[0];
      return thread && thread.questions.length === 2 && !thread.answering && thread;
    }, "The follow-up did not answer.", 30000);
    assert.equal(thread.id, id);
    assert.equal(thread.questions[1].state, "answered", JSON.stringify(thread));
    const continued = codex.sent("turn/start").at(-1).params.input[0].text;
    assert.match(continued, /Q: What did you do\?\nA: The parser\./);
    assert.match(continued, /<question>\nAnd why\?/);
    assert.deepEqual(await codex.rows(session), before);
    await codex.stop();
    await codex.start();
    assert.equal((await ask("GET", "/threads")).json.threads[0].questions.length, 2);
    assert.equal((await ask("DELETE", "/threads/" + id)).status, 200);
    assert.deepEqual((await ask("GET", "/threads")).json.threads, []);
    const last = await ask("POST", "", { question: "One more" });
    assert.equal(last.status, 200, last.text);
    const deleted = await request(codex.listener, "DELETE", `kuvo/sessions/${session}`, {}, headers);
    assert.equal(deleted.status, 200, deleted.text);
    await until(async () => (await ask("GET", "/threads")).json.threads?.length === 0, "Side questions stayed after deleting their conversation.");
  } finally { await codex.close(); }
});
