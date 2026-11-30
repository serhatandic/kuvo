// A coding agent's conversation as the app follows it on its feed, on the line: what the
// streaming cases (agents-streaming, agents-opencode) read.
import assert from "node:assert/strict";
import { openLine } from "./adapter.mjs";

export const [first, rest] = ["Hello ", "from the agent, still writing."];
export const whole = first + rest;

/** The agents' feed on the line, as the app follows it: `next` waits for an event of `id`'s. */
export async function feedOf(listener, id, route = "kuvo/agents/api/event", { connected = true } = {}) {
  const watch = Buffer.from(JSON.stringify({ agents: route })).toString("base64url");
  const line = await openLine(listener, "?watch=" + watch, "kuvo/line", { "x-kuvo-from": "app" }, 90000);
  const frames = line.frames();
  const seen = [];
  const next = async (wanted, what, within = 20000) => {
    const deadline = Date.now() + within;
    for (;;) {
      let timer;
      const late = new Promise((_, reject) => { timer = setTimeout(() => reject(new Error("20 s went by")), Math.max(0, deadline - Date.now())); });
      const { value: frame, done } = await Promise.race([frames.next(), late]).catch((error) => {
        throw new Error(`Waiting for ${what}: ${JSON.stringify(seen)}`, { cause: error });
      }).finally(() => clearTimeout(timer));
      assert.equal(done, false, `The line ended waiting for ${what}: ${JSON.stringify(seen)}`);
      const event = frame?.t === "agents" ? frame.d : undefined;
      if (!event?.type) {
        if (frame?.t !== "agents") continue;
        seen.push(["(frame)", JSON.stringify(frame).slice(0, 200)]);
        continue;
      }
      if (event.type === "server.connected" && wanted(event)) return event;
      if (event.data?.sessionID !== id) continue;
      seen.push([event.type, event.data.ordinal ?? event.data.id ?? ""]);
      if (wanted(event)) return event;
    }
  };
  // (Another computer's conversation is followed with only its own events: no word it's connected.)
  if (connected) await next((event) => event.type === "server.connected", "the feed");
  return { next, seen, close: () => line.close() };
}

/**
 * The words grow on the feed as the agent writes them: its first piece comes while the agent is
 * held (`release` lets it go on), each next one where it goes (`at`), and the block's end has them
 * whole; its step starts before them and ends after. `exact`: each piece says where it goes.
 */
export async function wordsGrow(feed, release, { exact = true } = {}) {
  const is = (...types) => (event) => types.includes(event.type);
  const block = await feed.next(is("session.text.started"), "its words starting");
  const step = block.data.assistantMessageID;
  assert.match(step ?? "", /\S/, "Its words name no step.");
  assert.ok(feed.seen.some(([type]) => type === "session.step.started"), `No step started before its words: ${JSON.stringify(feed.seen)}`);
  if (exact) assert.equal(typeof block.data.ordinal, "number");
  const piece = await feed.next(is("session.text.delta"), "its first words, while it's still writing");
  assert.equal(piece.data.assistantMessageID, step);
  if (exact) assert.deepEqual([piece.data.at, piece.data.ordinal], [0, block.data.ordinal]);
  let shown = piece.data.delta;
  assert.ok(shown.length > 0 && whole.startsWith(shown) && shown.length < whole.length, `First words: ${JSON.stringify(shown)}`);
  release();
  for (;;) {
    const event = await feed.next(is("session.text.delta", "session.text.ended"), "the rest of its words");
    assert.equal(event.data.assistantMessageID, step);
    if (event.type === "session.text.ended") {
      assert.equal(event.data.text, whole);
      break;
    }
    if (exact) assert.equal(event.data.at, shown.length);
    shown += event.data.delta;
  }
  assert.equal(shown, whole);
  await feed.next((event) => event.type === "session.step.ended" && event.data.assistantMessageID === step, "its step ending");
  await feed.next(is("session.execution.succeeded"), "its turn ending");
}
