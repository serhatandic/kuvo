// Writes a Cursor conversation for the differential runner into FOLDER: `seed/` (an offline home
// with one Cursor session), `cursor.json` (the session and what the stand-in SDK plays) and
// `requests.json` (two turns with tools, the transcript after each, and background work).
//
//   node protocol/conformance/differential/cursor-conversation.mjs FOLDER [IDENTITY_HOME]
//   KUVO_CONFORMANCE_AREA=agents-cursor KUVO_DIFFERENTIAL_CURSOR=FOLDER/cursor.json \
//     KUVO_BOX_BIN_A=/path/to/extracted/released/bin/kuvo-link.js KUVO_BOX_BIN_B=box/target/debug/kuvo-box \
//     node protocol/conformance/differential FOLDER/seed FOLDER/requests.json
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";

const [folder, identity] = process.argv.slice(2);
assert.ok(folder, "Usage: node cursor-conversation.mjs FOLDER [IDENTITY_HOME]");
const seed = path.join(folder, "seed");
fs.mkdirSync(path.join(seed, "box"), { recursive: true, mode: 0o700 });
fs.writeFileSync(path.join(seed, "folder-version.json"), '{"version":23}\n');
fs.writeFileSync(path.join(seed, "box", "opencode.json"), "{}\n");
if (identity) fs.cpSync(path.join(identity, "run"), path.join(seed, "run"), { recursive: true });

const id = "ses_cursor_diff_001";
const route = `kuvo/agents/api/session/${id}`;
const headers = { "x-kuvo-from": "app" };
const script = {
  "go one": {
    steps: [
      { type: "thinking-delta", text: "Checking file." },
      { type: "tool-call-started", callId: "cur_1", toolCall: { type: "read", args: { path: "a.ts" } } },
      {
        type: "tool-call-completed",
        callId: "cur_1",
        toolCall: {
          type: "read",
          args: { path: "a.ts" },
          result: { status: "success", value: { content: "const a = 1" } },
        },
      },
      { type: "step-completed" },
      { type: "text-delta", text: "It sets a to 1." },
      {
        type: "turn-ended",
        usage: { inputTokens: 1200, outputTokens: 140, reasoningTokens: 20, cacheReadTokens: 8000, cacheWriteTokens: 0 },
      },
    ],
    result: { status: "finished" },
  },
  "and two": {
    steps: [
      { type: "text-delta", text: "Still 1." },
      {
        type: "turn-ended",
        usage: { inputTokens: 400, outputTokens: 50, reasoningTokens: 0, cacheReadTokens: 9000, cacheWriteTokens: 0 },
      },
    ],
    result: { status: "finished" },
  },
};
fs.writeFileSync(path.join(folder, "cursor.json"), JSON.stringify({ sessions: { [id]: {} }, script }, null, 1));
fs.writeFileSync(path.join(folder, "requests.json"), JSON.stringify([
  { method: "POST", path: `${route}/prompt`, body: { id: "msg_cursor_diff_001_a", text: "go one" }, headers },
  { method: "GET", path: `${route}/message?order=asc`, headers, idles: 1 },
  { method: "POST", path: `${route}/prompt`, body: { id: "msg_cursor_diff_001_b", text: "and two" }, headers },
  { method: "GET", path: `${route}/message?order=asc`, headers, idles: 2 },
  { method: "GET", path: "kuvo/work/background", headers },
  { method: "GET", path: `kuvo/work/background/${id}`, headers },
], null, 1));
