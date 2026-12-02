// The CLI fixture echoes the user's words, not the instructions sent alongside them.
import "./test-safety.js";
import assert from "node:assert/strict";
import { test } from "node:test";
import { textOf } from "./claude-stand-in.js";

const reminder = "<system-reminder>\nKuvo Code changed your instructions since you were last told them.\n</system-reminder>";
const user = content => ({
  type: "user", uuid: "6f1c2a4e-8b3d-4c5a-9e7f-0a1b2c3d4e5f",
  message: { role: "user", content },
});
const text = text => ({ type: "text", text });

test("the resumed Claude prompt echoes the user's text after a reminder", () => {
  assert.equal(textOf(user([text(reminder + "\n\nhello again")])), "hello again");
  assert.equal(textOf(user([text(reminder), text("hello again")])), "hello again");
  assert.equal(textOf(user(reminder + "\n\nhello again")), "hello again");
  assert.equal(textOf(user([text(reminder)])), undefined);
  assert.equal(textOf(user([text(reminder + "\n\n  indented text")])), "  indented text");
  assert.equal(textOf(user([text(reminder + "\n" + reminder + "\n\nhello again")])), "hello again");
  assert.equal(textOf({ ...user([text("A compacted summary")]), isSynthetic: true }), undefined);
  assert.equal(textOf({ ...user([text("Some internal context")]), isMeta: true }), undefined);
  assert.equal(textOf(user([text("Explain " + reminder)])), "Explain " + reminder);
  assert.equal(textOf(user([text("<system-reminder> incomplete")])), "<system-reminder> incomplete");
});
