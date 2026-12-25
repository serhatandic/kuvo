// A session's lead stops it, writes to it and resumes it at once. The stopped turn's end is acted on
// 1.5 s later, while the message's own turn is still being prepared (its folder's files are looked
// at, which takes a while in a big one): it holds nothing sent since. The message goes, and nobody
// holds the queue. The box is real; the agents' own programs are the stand-ins.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import path from "node:path";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { headers, result, scriptedClaude, transcript } from "./claude.mjs";
import { scriptedOpenCode } from "./opencode-model.mjs";

const lead = "ses_lead", task = "Work until stopped", words = "Go on with this";

const answer = text => ({ type: "assistant", parent_tool_use_id: null, session_id: "$SESSION",
  message: { id: `say_${text}`, role: "assistant", model: "opus", content: [{ type: "text", text }] } });

/** Once called, has the box take 4 s to look at a folder's files, as for a big one. */
function slowGit(fixture) {
  const bin = path.join(fixture.home, "..", "slow-git"), slow = path.join(bin, "slow");
  const git = execFileSync("sh", ["-c", "command -v git"], { encoding: "utf8" }).trim();
  write(path.join(bin, "git"), `#!/bin/sh\ncase "$*" in *" add -A "*) [ ! -e '${slow}' ] || sleep 4;; esac\nexec '${git}' "$@"\n`, { mode: 0o755 });
  fixture.env.PATH = bin + path.delimiter + fixture.env.PATH;
  return () => write(slow, "");
}

const agents = {
  "Claude Code": {
    async open() {
      const claude = await scriptedClaude();
      claude.seed(lead, { directory: path.join(claude.home, "..", "work") });
      claude.script(task, [answer("Working."), { until: "stopped" }, result(["$UUID"], "error_during_execution")]);
      claude.script(words, [answer("Going on."), result(["$UUID"])]);
      const slow = slowGit(claude);
      await claude.start();
      return { fixture: claude, lead, slow, ends: () => write(path.join(claude.env.HOME, "stopped"), "") };
    },
    heard: claude => claude.heard().filter(line => line.type === "user").map(line => [line.message.content].flat().map(part => part.text ?? "").join("\n")),
  },
  OpenCode: {
    async open() {
      const opencode = await scriptedOpenCode();
      const slow = slowGit(opencode);
      await opencode.start();
      opencode.hold(true);
      return { fixture: opencode, lead: opencode.id, slow: () => { opencode.hold(false); slow(); } };
    },
    heard: opencode => opencode.heard().filter(row => row.kind === "prompt").map(row => row.text),
  },
};

for (const [name, agent] of Object.entries(agents)) {
  test(`${name}: a message sent as its lead stops and resumes a session goes, and nothing holds the queue`, { skip: process.platform === "win32" && "Its slow git is a shell script.", timeout: 120000 }, async t => {
    const { fixture, lead, slow, ends } = await agent.open();
    t.after(() => fixture.close());
    const tool = async (name, args) => {
      const answer = await request(fixture.listener, "POST", "kuvo/agent-tools", { name, arguments: args, session: lead }, headers, 45000);
      assert.equal(answer.status, 200, answer.text);
      assert.equal(answer.json.isError, false, answer.text);
      return answer.json.text;
    };
    const heard = text => agent.heard(fixture).filter(prompt => prompt.includes(text)).length;
    const told = () => `${JSON.stringify(agent.heard(fixture))}\n${fixture.log().slice(-4000)}`;

    const folder = path.join(fixture.home, "..", "work");
    write(path.join(folder, "notes.md"), "Notes\n");
    execFileSync("git", ["init", "-q", folder]);
    const started = await tool("start_session", { task, folder, worktree: false, title: task, wake: "none", review: false });
    const session = /\(address (ses_\w+)\)/.exec(started)[1];
    const queue = async () => (await request(fixture.listener, "GET", `kuvo/sessions/${session}/queue?items=1`, undefined, headers, 45000)).json;
    await until(async () => (await transcript(fixture.listener, `kuvo/agents/api/session/${session}`)).some(row => row.type === "assistant"),
      () => "Its first turn never began.\n" + told(), 30000);

    await tool("stop_session", { session });
    ends?.();
    // (Not running any more: a message sent before would stop it again, and let the queue go.)
    await until(async () => !(await request(fixture.listener, "GET", "kuvo/agents/api/session/active", undefined, headers, 45000)).json.data[session],
      () => "Its first turn never ended.\n" + told(), 30000);
    slow();
    await tool("send_message", { to: session, text: words });
    await tool("resume_session", { session });

    let waits;
    await until(async () => { waits = await queue(); return heard(words); }, () => `It never went. Its queue: ${JSON.stringify(waits)}\n${told()}`, 15000);
    let left;
    await until(async () => { left = await queue(); return left.paused || left.items?.length === 0; }, () => `It's still in the queue. ${JSON.stringify(left)}\n${told()}`, 15000);
    assert.deepEqual([left.paused, left.items], [false, []], JSON.stringify(left));
    assert.equal(heard(words), 1, told());
  });
}
