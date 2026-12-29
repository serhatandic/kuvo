// A native spawned agent is a conversation under the one that started it.
// Real: the resident, bridge, session store and message routes. ACP stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { request, until, write } from "./adapter.mjs";
import { askFirst, headers, toolCalls, texts, scriptedClaude, streams, toolResult, result, stopFixtureHolders, canUse } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";
import { saveSettings } from "./settings-store.mjs";

const helperNote = (title) => `This is a helper of “${title}”. Write to it there instead.`;
// Until its turn is over, so a message passed on starts a turn of its own there. (The box once
// handled that one inside the child's, two commands on one stack: in a debug build that overflowed
// an async worker's stack and ended the box.)
const turnOver = (agent, session) => until(async () =>
  !(await request(agent.listener, "GET", "kuvo/agents/api/session/active", undefined, headers)).json.data?.[session],
  "The parent's turn didn't end.");
const refusal = title => new RegExp(helperNote(title).replaceAll(".", "\\."));
const words = (text, session) => ({
  ...(session ? { session } : {}),
  update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } },
});

async function withChild(check, stopped = false) {
  const acp = await scriptedAcp();
  const parent = "ses_parent";
  const native = "native-child";
  try {
    acp.seed(parent, providers.agy);
    acp.script("Count the files", [
      { session: native, update: { sessionUpdate: "user_message_chunk", content: { type: "text", text: "Count the files" } } },
      words("There are three.", native),
      { session: native, update: { sessionUpdate: "tool_call", toolCallId: "child-read", kind: "read", title: "Read the list", status: "in_progress", rawInput: { path: "files.txt" } } },
      { session: native, update: { sessionUpdate: "tool_call_update", toolCallId: "child-read", status: "completed", rawOutput: "three files" } },
      { until: "parent-finish" },
      ...(stopped ? [words("Words after Stop.", native)] : []),
      words("Done."),
    ]);
    await acp.start();
    await acp.prompt(parent, "Count the files");
    const child = await until(async () => {
      const rows = await acp.rows(parent);
      const step = toolCalls(rows).find((tool) => tool.name === "subagent");
      return step?.state?.metadata?.sessionID;
    }, () => "The parent did not link the spawned agent: " + acp.log());
    await check(acp, parent, child);
  } finally {
    await acp.close();
  }
}

test("a spawned agent has its own task, tool steps and answer, linked from the parent", { timeout: 60000 }, () =>
  withChild(async (acp, parent, child) => {
    const ask = (method, route, body) => request(acp.listener, method, route, body, headers);
    const head = await ask("GET", acp.route(child));
    assert.equal(head.status, 200, head.text);
    assert.equal(head.json.data.parentID, parent);
    assert.equal(head.json.data.title, "Count the files");
    await until(async () => {
      const live = await ask("GET", "kuvo/agents/api/session/active");
      return live.json.data?.[child];
    }, "The child was not shown as working.");
    const rows = await until(async () => {
      const rows = await acp.rows(child);
      return toolCalls(rows).some((tool) => tool.state?.status === "completed") && rows;
    }, "The child's tool didn't appear.");
    assert.equal(rows[0].text, "Count the files");
    assert.ok(texts(rows).join("").includes("There are three."));
    assert.match(JSON.stringify(toolCalls(rows)), /three files/);
    const writing = await ask("POST", acp.route(child) + "/prompt", { id: "msg_for_child", text: "More work" });
    assert.equal(writing.status, 400, writing.text);
    assert.match(writing.text, refusal("ACP fixture"));
    acp.go("parent-finish");
    const final = await acp.idles(parent);
    const childEnd = await acp.idles(child);
    assert.equal(childEnd.at(-1).outcome, "succeeded");
    const link = toolCalls(final).find((tool) => tool.name === "subagent");
    assert.equal(link.state.metadata.sessionID, child);
    assert.equal(link.state.status, "completed");
    assert.equal(link.state.input.description, "Count the files");
    const removed = await ask("DELETE", `kuvo/sessions/${parent}`, {});
    assert.equal(removed.status, 200, removed.text);
    assert.equal((await ask("GET", acp.route(child))).status, 404);
  }));

test("stopping a spawned agent closes its transcript without stopping its parent", { timeout: 60000 }, () =>
  withChild(async (acp, parent, child) => {
    await acp.interrupt(child);
    const ended = await acp.idles(child);
    assert.equal(ended.at(-1).outcome, "interrupted");
    acp.go("parent-finish");
    const final = await acp.idles(parent);
    assert.equal(final.at(-1).outcome, "succeeded");
    assert.doesNotMatch(texts(await acp.rows(child)).join(""), /Words after Stop/);
  }, true));

test("Claude Code gives a foreground Task its own transcript and keeps the parent link", { timeout: 60000 }, async () => {
  const { scriptedClaude, streams, toolResult, result } = await import("./claude.mjs");
  const claude = await scriptedClaude();
  const parent = "ses_claude_parent";
  const call = "toolu_child";
  try {
    claude.seed(parent, { model: "default" });
    claude.script("Delegate", [
      ...streams("$UUID", [{ type: "tool_use", id: call, name: "Task", input: { description: "Count files", prompt: "Count them", subagent_type: "Explore", run_in_background: false } }]),
      ...streams("$UUID", [{ type: "text", text: "Three files." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
      toolResult(call, "Three files."),
      ...streams("$UUID", [{ type: "text", text: "Done." }]),
      result(["$UUID"]),
    ]);
    await claude.start();
    await claude.prompt(parent, "Delegate");
    const rows = await claude.idles(parent);
    const link = toolCalls(rows).find(tool => tool.name === "subagent");
    const child = link?.state?.metadata?.sessionID;
    assert.ok(child, JSON.stringify(link));
    const childRows = await claude.idles(child);
    assert.equal(childRows[0].text, "Count them");
    assert.ok(texts(childRows).join("").includes("Three files."));
    assert.equal(childRows.at(-1).outcome, "succeeded");
    assert.doesNotMatch(texts(rows).join(""), /Three files/);
    const compact=await claude.compact(child);
    assert.equal(compact.status,400,compact.text);
    assert.match(compact.text,/A subagent's conversation can't be summarized: summarize the conversation that started it/);
  } finally {
    await claude.close();
  }
});

test("Codex's spawned agent keeps its conversation and runs past the turn that spawned it", { timeout: 60000 }, async () => {
  const { scriptedCodex } = await import("./codex.mjs");
  const codex = await scriptedCodex();
  const parent = "ses_codex_parent";
  const native = "native-child";
  const call = { type: "collabAgentToolCall", id: "spawn-1", tool: "spawnAgent", prompt: "Count the files", receiverThreadIds: [native], status: "inProgress" };
  try {
    codex.seed(parent);
    codex.script("Delegate", [
      ["item/started", { item: call }],
      { spawn: native },
      ["turn/started", { threadId: native, turn: { id: "child-turn" } }],
      ["item/completed", { threadId: native, turnId: "child-turn", item: { type: "agentMessage", id: "child-working", text: "Checking." } }],
      ["item/completed", { item: { ...call, status: "completed" } }],
      { background: [
        ["item/completed", { threadId: native, turnId: "child-turn", item: { type: "agentMessage", id: "child-done", text: "Three files." } }],
        ["turn/completed", { threadId: native, turn: { id: "child-turn", status: "completed" } }],
      ], afterFile: "child-finish" },
      ["item/completed", { item: { type: "agentMessage", id: "parent-done", text: "Started it." } }],
    ]);
    await codex.start();
    await codex.prompt(parent, "Delegate");
    const rows = await codex.idles(parent);
    const link = toolCalls(rows).find(tool => tool.name === "subagent");
    const child = link?.state?.metadata?.sessionID;
    assert.ok(child, JSON.stringify(link));
    const ask = (method, route, body) => request(codex.listener, method, route, body, headers);
    const head = await ask("GET", codex.route(child));
    assert.equal(head.status, 200, head.text);
    assert.equal(head.json.data.parentID, parent);
    const active = await ask("GET", "kuvo/agents/api/session/active");
    assert.equal(Boolean(active.json.data?.[child]), true);
    const writing = await ask("POST", codex.route(child) + "/prompt", { id: "msg_to_child", text: "Continue" });
    assert.equal(writing.status, 400, writing.text);
    assert.match(writing.text, refusal("Codex fixture"));
    codex.go("child-finish");
    const final = await codex.idles(child);
    assert.equal(final[0].text, "Count the files");
    assert.ok(texts(final).join("").includes("Three files."));
    assert.equal(final.at(-1).outcome, "succeeded");
    assert.doesNotMatch(texts(rows).join(""), /Checking|Three files/);
  } finally {
    await codex.close();
  }
});

test("Claude Code keeps a background Agent's transcript after its parent has answered", { timeout: 60000 }, async () => {
  const { scriptedClaude, streams, toolResult, result } = await import("./claude.mjs");
  const claude = await scriptedClaude();
  const parent = "ses_claude_background";
  const call = "toolu_background";
  try {
    claude.seed(parent, { model: "default" });
    claude.script("Delegate in background", [
      ...streams("$UUID", [{ type: "tool_use", id: call, name: "Agent", input: { description: "Review it", prompt: "Review the diff", subagent_type: "reviewer", run_in_background: true } }]),
      { type: "system", subtype: "task_started", task_id: "ag1", task_type: "local_agent", description: "Review it", tool_use_id: call, is_backgrounded: true },
      toolResult(call, "Async agent launched successfully."),
      { background: [
        ...streams("$UUID", [{ type: "text", text: "Looks right." }]).map(frame => ({ ...frame, parent_tool_use_id: call })),
        { type: "system", subtype: "task_notification", task_id: "ag1", tool_use_id: call, status: "completed", summary: "Done." },
      ], afterFile: "background-finish" },
      ...streams("$UUID", [{ type: "text", text: "Reviewer started." }]),
      result(["$UUID"]),
    ]);
    await claude.start();
    await claude.prompt(parent, "Delegate in background");
    const parentRows = await claude.idles(parent);
    const child = toolCalls(parentRows).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID;
    assert.ok(child, JSON.stringify(toolCalls(parentRows)));
    const active = await request(claude.listener, "GET", "kuvo/agents/api/session/active", undefined, headers);
    assert.equal(Boolean(active.json.data?.[child]), true);
    const summarized = await claude.compact(child);
    assert.equal(summarized.status, 400, summarized.text);
    assert.match(summarized.text, /summarize the conversation that started it/);
    claude.go("background-finish");
    const rows = await claude.idles(child);
    assert.equal(rows[0].text, "Review the diff");
    assert.ok(texts(rows).join("").includes("Looks right."));
    assert.equal(rows.at(-1).outcome, "succeeded");
    assert.doesNotMatch(texts(await claude.rows(parent)).join(""), /Looks right/);
  } finally { await claude.close(); }
});

test("a message to Claude's child is passed through its parent, with the child's own user row", {timeout:60000},async()=>{
  const {scriptedClaude,streams,toolResult,result}=await import("./claude.mjs");
  const claude=await scriptedClaude();
  const parent="ses_parentForward",call="toolu_forward",native="ag1",title="Review it";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate for forwarding",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:title,prompt:"Review the diff",subagent_type:"reviewer",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:title,tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),
      {background:[...streams("$UUID",[{type:"text",text:"I finished the review."}]).map(frame=>({...frame,parent_tool_use_id:call})),{type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."}],afterFile:"complete-child"},
      ...streams("$UUID",[{type:"text",text:"Reviewer started."}]),result(["$UUID"]),
    ]);
    const note=`The user wrote a message for your subagent ${JSON.stringify(title)} (agent ${native}). Pass it on to that agent with the SendMessage tool (to: "${native}"), exactly as it is, without words of your own, then end your turn without saying anything more. It is addressed to the subagent, not to you: don't act on it yourself.`;
    claude.script(note,[...streams("$UUID",[{type:"tool_use",id:"toolu_send",name:"SendMessage",input:{to:native,message:"More work"}}]),toolResult("toolu_send","Message sent."),result(["$UUID"])]);
    await claude.start();await claude.prompt(parent,"Delegate for forwarding");
    const parentRows=await claude.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);await turnOver(claude,parent);
    const head=await request(claude.listener,"GET",`kuvo/agents/api/session/${child}`,undefined,headers);
    assert.equal(head.json.data.metadata.kuvo.messages.via,"parent");
    const sent=await request(claude.listener,"POST",`kuvo/agents/api/session/${child}/prompt`,{id:"msg_childMessage",text:"More work"},headers);
    assert.equal(sent.status,200,sent.text);
    const relayed=await claude.idles(parent,2);
    const noteRow=relayed.find(row=>row.type==="synthetic"&&row.metadata?.kuvo?.relayedTo===child);
    assert.equal(noteRow?.description,`Your message for “${title}”`);
    const childRows=await claude.rows(child);assert.ok(childRows.find(row=>row.id==="msg_childMessage")?.text?.startsWith("More work"));
    assert.ok(!childRows.some(row=>row.type==="synthetic"&&/didn't pass your message on/.test(row.text)));
    const nativePrompt=claude.heard().find(line=>JSON.stringify(line).includes("The user wrote a message for your subagent"));
    assert.ok(nativePrompt,"The parent's native conversation never got the relay note.");
    assert.match(JSON.stringify(nativePrompt),/More work/);
    claude.go("complete-child");const final=await claude.idles(child);assert.equal(final.at(-1).outcome,"succeeded");
  }finally{await claude.close();}
});

test("a completed Codex child can take a new message on its own native thread", {timeout:60000},async()=>{
  const {scriptedCodex}=await import("./codex.mjs");
  const codex=await scriptedCodex();
  const parent="ses_codex_direct_parent",native="native-direct-child";
  const call={type:"collabAgentToolCall",id:"spawn-direct",tool:"spawnAgent",prompt:"Count the files",receiverThreadIds:[native],status:"inProgress"};
  try{
    codex.env.KUVO_TEST_AGENT_IDLE_MS = "5000";
    codex.seed(parent);
    codex.script("Delegate direct",[
      ["item/started",{item:call}],{spawn:native,direct:true},
      ["turn/started",{threadId:native,turn:{id:"child-turn"}}],
      ["item/completed",{threadId:native,turnId:"child-turn",item:{type:"agentMessage",id:"first-child",text:"Three files."}}],
      ["turn/completed",{threadId:native,turn:{id:"child-turn",status:"completed"}}],
      ["item/completed",{item:{...call,status:"completed"}}],
      ["item/completed",{item:{type:"agentMessage",id:"parent-done",text:"Finished the count."}}],
    ]);
    codex.script("Look again",[["item/completed",{item:{type:"agentMessage",id:"again",text:"Now four files."}}]]);
    await codex.start();await codex.prompt(parent,"Delegate direct");
    const parentRows=await codex.idles(parent);
    const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const first=await codex.idles(child);assert.ok(texts(first).join("").includes("Three files."));
    const head=await request(codex.listener,"GET",codex.route(child),undefined,headers);assert.equal(head.json.data.metadata.kuvo.messages.via,"direct");
    const sent=await request(codex.listener,"POST",codex.route(child)+"/prompt",{id:"msg_direct_child",text:"Look again"},headers);assert.equal(sent.status,200,sent.text);
    const final=await codex.idles(child,2);assert.ok(final.some(row=>row.id==="msg_direct_child"&&row.text.startsWith("Look again")));assert.match(texts(final).join(""),/Now four files/);
    assert.deepEqual(await codex.rows(parent),parentRows);
    const nativeCall=codex.sent("turn/start").find(each=>each.params?.threadId===native);
    assert.ok(nativeCall,"The new prompt must go to the already spawned native thread.");
    // Retrying the same message cannot start a second turn.
    const repeated=await request(codex.listener,"POST",codex.route(child)+"/prompt",{id:"msg_direct_child",text:"Look again"},headers);
    assert.equal(repeated.status,200,repeated.text);
    assert.equal(codex.sent("turn/start").filter(each=>each.params?.threadId===native).length,1);
    codex.script("Wait for Stop",[{ackAfterFile:"child-start-ack"},{until:"child-stop-never"}]);
    await codex.prompt(child,"Wait for Stop");
    await until(()=>codex.sent("turn/start").some(each=>each.params?.threadId===native&&JSON.stringify(each.params).includes("Wait for Stop")),"The child did not start again.");
    // The parent is idle, but the native response is still pending. Crossing the
    // parent's deadline must not queue a close behind the child's start.
    await new Promise(resolve=>setTimeout(resolve,5500));
    codex.go("child-start-ack");
    await until(async()=>{const rows=await codex.rows(child);return rows.filter(row=>row.type==="user").length===3;},"The delayed child input was not filed.");
    await codex.interrupt(child);
    const stopped=await codex.idles(child,3);
    assert.equal(stopped.at(-1).outcome,"interrupted");
    assert.ok(codex.sent("turn/interrupt").some(each=>each.params?.threadId===native),"Its own native thread must receive Stop.");
    assert.deepEqual(await codex.rows(parent),parentRows);
  }finally{await codex.close();}
});

test("Stop reaches the native Claude Code task without stopping its parent", {timeout:60000},async()=>{
  const {scriptedClaude,streams,toolResult,result}=await import("./claude.mjs");
  const claude=await scriptedClaude();const parent="ses_nativeChildStop",call="toolu_native_stop",native="agStop";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate and stop",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Keep reviewing",prompt:"Review the file",subagent_type:"reviewer",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Keep reviewing",tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),
      ...streams("$UUID",[{type:"text",text:"Reviewer started."}]),result(["$UUID"]),
    ]);
    await claude.start();await claude.prompt(parent,"Delegate and stop");const before=await claude.idles(parent);
    const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    await claude.interrupt(child);
    await until(()=>claude.heard().some(line=>line.type==="control_request"&&line.request?.subtype==="stop_task"&&line.request?.task_id===native),"Claude Code never got the native task Stop.");
    const final=await claude.idles(child);assert.equal(final.at(-1).outcome,"interrupted");
    assert.deepEqual(await claude.rows(parent),before);
  }finally{await claude.close();}
});

test("Cursor inherits history and offers a configured child its own transcript", {timeout:120000},async()=>{
  const {scriptedCursor}=await import("./cursor.mjs");const cursor=await scriptedCursor();
  const id="ses_cursorContinuity", call="task-review", base=cursor.route(id);
  try{
    cursor.seed(id,{model:"composer-2"});
    saveSettings(cursor.home, {agents:{reviewer:{mode:"subagent",description:"Review a change.",system:"Review without editing.",model:"cursor/composer-2"}}});
    write(path.join(cursor.home,"agents/sessions",id,"messages.json"),JSON.stringify([{type:"user",id:"msg_priorUser",time:{created:1},text:"Explain the parser."},{type:"assistant",id:"msg_priorAgent",agent:"build",model:{providerID:"claude-code",id:"haiku"},time:{created:2,completed:3},content:[{type:"text",id:"part_prior",text:"Reads a token."}]},{type:"idle",id:"msg_priorIdle",time:{created:4},outcome:"succeeded"}]));
    const task={type:"task",args:{description:"Review the parser",prompt:"Check it",subagentType:{kind:"reviewer"}}};
    cursor.script("Use the reviewer",{steps:[{type:"tool-call-started",callId:call,toolCall:task},{type:"tool-call-delta",callId:call,taskUpdate:{type:"text-delta",text:"The child checked it."}},{type:"tool-call-completed",callId:call,toolCall:{...task,result:{status:"success",value:{result:"Review done."}}}},{type:"text-delta",text:"Review received."}],result:{status:"finished"}});
    await cursor.start();await cursor.prompt(id,"Use the reviewer");const rows=await cursor.idles(id,2);
    const sent=cursor.sent().find(row=>row.text.includes("Use the reviewer"));assert.match(sent.text,/Explain the parser\./);assert.match(sent.text,/Reads a token\./);
    const made=cursor.heard().find(row=>row.op==="create"||row.op==="resume");assert.deepEqual(made.agents.reviewer,{description:"Review a change.",prompt:"Review without editing.",model:{id:"composer-2",params:[{id:"reasoning_effort",value:"high"}]}});
    const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const header=await request(cursor.listener,"GET",cursor.route(child),undefined,headers);assert.equal(header.json.data.parentID,id);
    const childRows=await cursor.idles(child);assert.match(texts(childRows).join(""),/The child checked it/);assert.equal(childRows.at(-1).outcome,"succeeded");assert.doesNotMatch(texts(rows).join(""),/The child checked it/);
  }finally{await cursor.close();}
});

test("Antigravity's own record gives each started child its own steps but not a refused task", {timeout:120000},async()=>{
  const acp=await scriptedAcp();const parent="ses_agyChildren";
  const provider=providers.agy;
  const parentSteps=[
    {type:"USER_INPUT",source:"USER_EXPLICIT",content:"Ask two workers."},
    {type:"PLANNER_RESPONSE",tool_calls:[{name:"invoke_subagent",args:{Subagents:JSON.stringify([{Role:"Timer Worker",TypeName:"self",Prompt:"Wait, then say hi",Model:"gemini-flash"},{Role:"Reader",TypeName:"self",Prompt:"Find the notes"}])}}]},
    {type:"INVOKE_SUBAGENT",content:'Created the following subagents: [{"conversationId":"fixture-child-one"},{"conversationId":"fixture-child-two"}]'},
  ];
  try{
    acp.seed(parent,provider);acp.script("Ask two workers.",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Starting the workers."}}},{until:"agy-parent-end"}, {update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Workers started."}}}]);
    await acp.start();await acp.prompt(parent,"Ask two workers.");
    const native=await until(()=>acp.sent("session/prompt").find(row=>row.params.prompt?.some(part=>part.text?.includes("Ask two workers.")))?.params.sessionId,"The Antigravity prompt didn't start",30000);
    const brain=path.join(acp.home,"agents","antigravity","profile","antigravity-acp","brain");
    const record=(id,steps)=>write(path.join(brain,id,".system_generated","logs","transcript.jsonl"),steps.map((step,index)=>JSON.stringify({step_index:index,status:"DONE",...step})).join("\n")+"\n");
    record("fixture-child-one",[{type:"SYSTEM_MESSAGE",content:"Wait, then say hi"},{type:"PLANNER_RESPONSE",tool_calls:[{name:"schedule",args:{DurationSeconds:"1",toolSummary:'"Schedule timer"'}}]},{type:"GENERIC",status:"RUNNING",content:"Created At: x\nTool is running as a background task with task id: fixture-child-one/task-2"},{type:"PLANNER_RESPONSE",content:"Waiting for the timer."},{type:"SYSTEM_MESSAGE",content:"[Message] sender=fixture-child-one/task-2 content=done"},{type:"PLANNER_RESPONSE",tool_calls:[{name:"send_message",args:{Message:'"hi"',Recipient:'"s1"'}}]},{type:"GENERIC",content:"Created At: x\nCompleted At: y\nMessage sent."},{type:"PLANNER_RESPONSE",content:"hi"}]);
    record("fixture-child-two",[{type:"SYSTEM_MESSAGE",content:"Find the notes"},{type:"PLANNER_RESPONSE",tool_calls:[{name:"run_command",args:{CommandLine:'"ls"'}}]},{type:"GENERIC",status:"RUNNING",content:"Running…"}]);
    record(native,parentSteps);
    const link=await until(async()=>{const rows=toolCalls(await acp.rows(parent)).filter(tool=>tool.name==="subagent"&&tool.state?.metadata?.sessionID);return rows.length===2&&rows},()=>"The Antigravity children did not appear.\n"+acp.log(),30000);
    const first=link.find(row=>row.state.input.description==="Timer Worker").state.metadata.sessionID,second=link.find(row=>row.state.input.description==="Reader").state.metadata.sessionID;
    const made=await request(acp.listener,"GET",acp.route(first),undefined,headers);assert.equal(made.status,200,made.text);assert.equal(made.json.data.parentID,parent);assert.equal(made.json.data.metadata.kuvo.requestedModel,"gemini-flash");assert.equal(made.json.data.metadata.kuvo.ranOn,undefined);
    const complete=await acp.idles(first);assert.equal(complete[0].text,"Wait, then say hi");assert.equal(complete.at(-1).outcome,"succeeded");assert.deepEqual(toolCalls(complete).map(tool=>[tool.name,tool.state.status]),[["schedule","completed"],["send_message","completed"]]);assert.match(texts(complete).join(""),/hi/);
    const refused=await request(acp.listener,"POST",acp.route(first)+"/prompt",{id:"msg_noAgyChild",text:"More, please"},headers);assert.equal(refused.status,400,refused.text);assert.match(refused.text,refusal("ACP fixture"));
    await until(async()=>toolCalls(await acp.rows(second)).some(tool=>tool.name==="shell"&&tool.state.input.command==="ls"),"The second child's command did not appear",30000);
    acp.go("agy-parent-end");await acp.idles(parent);await acp.idles(second);
    // A later turn contains the entire old record; an asked-for but unstarted child has no row.
    acp.script("Ask one more.",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Asking."}}},{until:"agy-next-end"}]);await acp.prompt(parent,"Ask one more.");
    await until(()=>acp.sent("session/prompt").length>=2,"The next turn did not start",30000);
    record(native,[...parentSteps,{type:"PLANNER_RESPONSE",content:"Workers started."},{type:"USER_INPUT",content:"Ask one more."},{type:"PLANNER_RESPONSE",tool_calls:[{name:"invoke_subagent",args:{Subagents:[{Role:"Not started",Prompt:"Don't start"}]}}]}]);
    acp.go("agy-next-end");const later=await acp.idles(parent,2);assert.equal(toolCalls(later).filter(tool=>tool.name==="subagent").length,2);assert.equal((await acp.rows(first)).length,complete.length);
  }catch(error){throw new Error([error.message,acp.log(),JSON.stringify(acp.heard().slice(-8))].join("\n"),{cause:error});}finally{await acp.close();}
});

test("a Claude child is told when its parent fails to pass the user's message on", {timeout:90000},async()=>{
  const {scriptedClaude,streams,toolResult,result}=await import("./claude.mjs");
  const claude=await scriptedClaude();const parent="ses_relayMissed",call="toolu_relay_missed",native="agRelay",title="Read the file";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate a reader",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:title,prompt:"Read the file",subagent_type:"reader",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:title,tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),
      ...streams("$UUID",[{type:"text",text:"Reader started."}]),result(["$UUID"]),
    ]);
    claude.script("The user wrote a message for your subagent",[
      ...streams("$UUID",[{type:"text",text:"I did not pass it on."}]),result(["$UUID"]),
    ]);
    await claude.start();await claude.prompt(parent,"Delegate a reader");
    const before=await claude.idles(parent);const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);await turnOver(claude,parent);
    const sent=await request(claude.listener,"POST",`kuvo/agents/api/session/${child}/prompt`,{id:"msg_relayMissed",text:"Read the other file, please."},headers);
    assert.equal(sent.status,200,sent.text);
    await claude.idles(parent,2);
    const notice=await until(async()=>(await claude.rows(child)).find(row=>row.type==="synthetic"&&/didn't pass your message on/.test(row.text)),()=>claude.log(),15000);
    assert.equal(notice.metadata.kuvo.notice,true);
    assert.ok((await claude.rows(child)).some(row=>row.id==="msg_relayMissed"));
  }finally{await claude.close();}
});

test("a Codex child's permission stays on the parent after the parent's turn ends",{timeout:90000},async()=>{
  const codex=await scriptedCodex();const parent="ses_childAsk",native="native-child-ask",childTurn="child-ask-turn";
  const call={type:"collabAgentToolCall",id:"spawn-ask",tool:"spawnAgent",prompt:"Check the notes",receiverThreadIds:[native],status:"inProgress"};
  try{
    codex.seed(parent,{permissions:askFirst});
    codex.script("Delegate with approval",[
      ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:childTurn}}],
      ["item/started",{threadId:native,turnId:childTurn,item:{type:"commandExecution",id:"child-cmd",command:"printf notes"}}],
      {backgroundAsk:["item/commandExecution/requestApproval",{threadId:native,turnId:childTurn,itemId:"child-cmd",command:"printf notes"}],afterFile:"ask-child",then:[
        ["item/completed",{threadId:native,turnId:childTurn,item:{type:"commandExecution",id:"child-cmd",command:"printf notes",status:"completed",exitCode:0,aggregatedOutput:"notes"}}],
        ["turn/completed",{threadId:native,turn:{id:childTurn,status:"completed"}}]
      ]},
      ["item/completed",{item:{...call,status:"completed"}}],
      ["item/completed",{item:{type:"agentMessage",id:"parent-finished",text:"Reader started."}}]
    ]);
    await codex.start();await codex.prompt(parent,"Delegate with approval");
    const parentRows=await codex.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    codex.go("ask-child");
    const permission=await until(async()=>(await codex.permissions(parent)).find(card=>card.resources?.[0]==="printf notes"),()=>["No child approval on its parent.",JSON.stringify(codex.heard().slice(-7)),codex.log()].join("\n"),15000);
    assert.equal(permission.action,"shell");
    assert.deepEqual(await codex.permissions(child),[]);
    await codex.replyPermission(parent,permission.id,"once");
    assert.deepEqual((await codex.answeredFor("child-cmd")).result,{decision:"accept"});
    const rows=await codex.idles(child);assert.equal(rows.at(-1).outcome,"succeeded");
    assert.deepEqual(await codex.rows(parent),parentRows);
  }finally{await codex.close();}
});

test("Codex's parent can give a completed native child more work in the same conversation", {timeout:90000},async()=>{
  const codex=await scriptedCodex();const parent="ses_parentResumesCodex",native="native-continued-child";
  const call={type:"collabAgentToolCall",id:"spawn-reuse",tool:"spawnAgent",prompt:"Count the notes",receiverThreadIds:[native],status:"inProgress"};
  const reports=(turn,text)=>[
    ["turn/started",{threadId:native,turn:{id:turn}}],
    ["item/completed",{threadId:native,turnId:turn,item:{type:"agentMessage",id:"answer-"+turn,text}}],
    ["turn/completed",{threadId:native,turn:{id:turn,status:"completed"}}]
  ];
  try{
    codex.seed(parent);
    codex.script("Start a reader",[["item/started",{item:call}],{spawn:native},...reports("child-first","Three notes."),["item/completed",{item:{...call,status:"completed"}}],["item/completed",{item:{type:"agentMessage",id:"done-first",text:"Reader finished."}}]]);
    const send={type:"collabAgentToolCall",id:"send-more",tool:"sendInput",prompt:"Read a fourth",receiverThreadIds:[native],status:"inProgress"};
    codex.script("Use the same reader",[["item/started",{item:send}],...reports("child-next","Four notes."),["item/completed",{item:{...send,status:"completed"}}],["item/completed",{item:{type:"agentMessage",id:"done-next",text:"Reader finished again."}}]]);
    await codex.start();await codex.prompt(parent,"Start a reader");
    const parentRows=await codex.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    assert.match(texts(await codex.idles(child)).join(""),/Three notes/);
    await codex.prompt(parent,"Use the same reader");await codex.idles(parent,2);
    const rows=await codex.idles(child,2);assert.match(texts(rows).join(""),/Three notes\..*Four notes\./s);
    assert.equal(rows.filter(row=>row.type==="user").length,1);
  }finally{await codex.close();}
});

test("Claude's parent can resume a completed Agent with SendMessage in its original conversation", {timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_parentResumesClaude",call="toolu_initial_child",native="agResume",send="toolu_resume_child";
  const childText=text=>streams("$UUID",[{type:"text",text}]).map(frame=>({...frame,parent_tool_use_id:call}));
  const done={type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."};
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Start a reader",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Reader",prompt:"Count the notes",subagent_type:"reader",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Reader",tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),...childText("Three notes."),done,
      ...streams("$UUID",[{type:"text",text:"Reader finished."}]),result(["$UUID"])
    ]);
    claude.script("Use the same reader",[
      ...streams("$UUID",[{type:"tool_use",id:send,name:"SendMessage",input:{to:native,message:"Read a fourth"}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Reader",tool_use_id:send,is_backgrounded:true},
      toolResult(send,"Message sent."),...childText("Four notes."),done,
      ...streams("$UUID",[{type:"text",text:"Reader finished again."}]),result(["$UUID"])
    ]);
    await claude.start();await claude.prompt(parent,"Start a reader");
    const parentRows=await claude.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    assert.match(texts(await claude.idles(child)).join(""),/Three notes/);
    await claude.prompt(parent,"Use the same reader");await claude.idles(parent,2);
    const rows=await claude.idles(child,2);assert.match(texts(rows).join(""),/Three notes\..*Four notes\./s);
    assert.equal(rows.filter(row=>row.type==="user").length,1);
  }finally{await claude.close();}
});

test("a Claude Agent's own Agent has separate steps in its own conversation",{timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_nestedChild",outer="toolu_outer",inner="toolu_inner";
  const below=(call,frames)=>frames.map(frame=>({...frame,parent_tool_use_id:call}));
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate twice",[
      ...streams("$UUID",[{type:"tool_use",id:outer,name:"Agent",input:{description:"Reader",prompt:"Read the notes",subagent_type:"reader",run_in_background:false}}]),
      {type:"system",subtype:"task_started",task_id:"agOuter",task_type:"local_agent",tool_use_id:outer,is_backgrounded:false},
      ...below(outer,streams("$UUID",[{type:"tool_use",id:inner,name:"Agent",input:{description:"Counter",prompt:"Count the notes",subagent_type:"reader",run_in_background:false}}])),
      {type:"system",subtype:"task_started",task_id:"agInner",task_type:"local_agent",tool_use_id:inner,is_backgrounded:false},
      ...below(inner,streams("$UUID",[{type:"text",text:"Four notes."}])),
      {...toolResult(inner,"Counter finished."),parent_tool_use_id:outer},
      ...below(outer,streams("$UUID",[{type:"text",text:"Reader checked them."}])),
      toolResult(outer,"Reader finished."),
      ...streams("$UUID",[{type:"text",text:"Done."}]),result(["$UUID"])
    ]);
    await claude.start();await claude.prompt(parent,"Delegate twice");
    const parentRows=await claude.idles(parent);
    const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const childRows=await claude.idles(child);
    const db=new DatabaseSync(path.join(claude.home,"agents/sessions",parent,"messages-v1.sqlite"),{readOnly:true});
    let kept;try{kept=db.prepare("SELECT body FROM subagent WHERE child=?").get(inner);}finally{db.close();}
    const nested=JSON.parse(kept?.body??"{}").sessionID;assert.ok(nested,JSON.stringify(childRows));
    const nestedRows=await claude.idles(nested);
    assert.match(texts(nestedRows).join(""),/Four notes/);
    assert.match(texts(childRows).join(""),/Reader checked them/);
    assert.doesNotMatch(texts(childRows).join(""),/Four notes/);
    assert.doesNotMatch(texts(parentRows).join(""),/Four notes|Reader checked/);
  }finally{await claude.close();}
});

test("Stop on an idle Claude parent reaches its still-running native child", {timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_idleParentStop",call="toolu_idle_parent_stop",native="agIdleStop";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate while idle",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Keep reviewing",prompt:"Review the file",subagent_type:"reviewer",run_in_background:true}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Keep reviewing",tool_use_id:call,is_backgrounded:true},
      toolResult(call,"Async agent launched successfully."),
      ...streams("$UUID",[{type:"text",text:"Reviewer started."}]),result(["$UUID"]),
    ]);
    await claude.start();await claude.prompt(parent,"Delegate while idle");const before=await claude.idles(parent);
    const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    await claude.interrupt(parent);
    await until(()=>claude.heard().some(line=>line.type==="control_request"&&line.request?.subtype==="stop_task"&&line.request?.task_id===native),"Claude Code never got the child's native task Stop.");
    const final=await claude.idles(child);assert.equal(final.at(-1).outcome,"interrupted");
    assert.deepEqual(await claude.rows(parent),before);
  }finally{await claude.close();}
});
test("Stop on an idle Codex parent reaches its still-running native child", {timeout:90000},async()=>{
  const codex=await scriptedCodex();const parent="ses_idleCodexParentStop",native="native-idle-stop",childTurn="child-idle-stop-turn";
  const call={type:"collabAgentToolCall",id:"spawn-stop",tool:"spawnAgent",prompt:"Check the notes",receiverThreadIds:[native],status:"inProgress"};
  try{
    codex.seed(parent);codex.script("Delegate while idle",[
      ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:childTurn}}],
      ["item/completed",{item:{...call,status:"completed"}}],
      ["item/completed",{item:{type:"agentMessage",id:"parent-finished",text:"Reader started."}}]
    ]);
    await codex.start();await codex.prompt(parent,"Delegate while idle");
    const before=await codex.idles(parent);const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    await codex.interrupt(parent);
    await until(()=>codex.sent("turn/interrupt").some(each=>each.params?.threadId===native),"Codex never got the child's native turn Stop.");
    const final=await codex.idles(child);assert.equal(final.at(-1).outcome,"interrupted");
    assert.deepEqual(await codex.rows(parent),before);
  }finally{await codex.close();}
});

for(const resultOnly of [false,true])test(resultOnly?"Claude's launch result alone can keep a child in the background":"a Claude child moved from foreground to background outlives the parent",{timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_childTransition"+(resultOnly?"Result":"Task"),call="toolu_transition",native="agTransition";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate and move",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Check the files",prompt:"Read the files",subagent_type:"reviewer",...(resultOnly?{}:{run_in_background:false})}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Check the files",tool_use_id:call,...(resultOnly?{}:{is_backgrounded:false})},
      ...streams("$UUID",[{type:"text",text:"Still reading."}]).map(frame=>({...frame,parent_tool_use_id:call})),
      ...(resultOnly?[]:[{type:"system",subtype:"task_updated",task_id:native,patch:{is_backgrounded:true}}]),
      toolResult(call,resultOnly?"Async agent launched successfully.":"The agent was moved to the background.",resultOnly?{structured:{status:"async_launched",agentId:native,description:"Check the files",prompt:"Read the files"}}:{}),
      {background:[...streams("$UUID",[{type:"text",text:"Done reading."}]).map(frame=>({...frame,parent_tool_use_id:call})),{type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."}],afterFile:"transition-after"},
      ...streams("$UUID",[{type:"text",text:"Reviewer started."}]),result(["$UUID"]),
    ]);
    await claude.start();await claude.prompt(parent,"Delegate and move");const parentRows=await claude.idles(parent);
    const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const active=await request(claude.listener,"GET","kuvo/agents/api/session/active",undefined,headers);assert.ok(active.json.data?.[child],JSON.stringify(active.json));
    claude.go("transition-after");const childRows=await claude.idles(child);assert.equal(childRows.at(-1).outcome,"succeeded");assert.match(texts(childRows).join(""),/Still reading.*Done reading/s);
    assert.doesNotMatch(texts(parentRows).join(""),/Still reading|Done reading/);
  }finally{await claude.close();}
});
test("Claude's Explore child refuses a message without sending it to the parent",{timeout:90000},async()=>{
  const claude=await scriptedClaude();const parent="ses_exploreChild",call="toolu_explore";
  try{
    claude.seed(parent,{model:"default"});claude.script("Look around",[...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Explore",prompt:"Look around",subagent_type:"Explore"}}]),...streams("$UUID",[{type:"text",text:"Reading."}]).map(frame=>({...frame,parent_tool_use_id:call})),{until:"explore-finish"},toolResult(call,"Done."),result(["$UUID"])]);
    await claude.start();await claude.prompt(parent,"Look around");const child=await until(async()=>toolCalls(await claude.rows(parent)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>claude.log());
    const message=await request(claude.listener,"POST",claude.route(child)+"/prompt",{id:"msg_exploreInput",text:"More work"},headers);assert.equal(message.status,400,message.text);assert.match(message.text,refusal("Claude fixture"));
    assert.equal(claude.heard().filter(row=>row.type==="user").length,1);claude.go("explore-finish");await claude.idles(parent);
  }finally{await claude.close();}
});

test("Codex spawn activity gives a child its actual model name and the native task name",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const id="ses_resolvedChild",native="native-resolved-child";
 try{
  codex.seed(id);codex.script("Spawn the reviewer",[["item/completed",{item:{type:"subAgentActivity",id:"spawn-activity",kind:"started",agentThreadId:native,agentPath:"/root/review_1",model:"gpt-worker"}}],["item/completed",{item:{type:"subAgentActivity",id:"spawn-done",kind:"completed",agentThreadId:native}}]]);
  await codex.start();await codex.prompt(id,"Spawn the reviewer");const rows=await codex.idles(id);const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  const saved=codex.saved(child);assert.equal(saved.title,"Review 1");assert.equal(saved.metadata.kuvo.ranOn,"gpt-worker");
 }finally{await codex.close();}
});

test("Cursor Stop closes a child and its running tool without claiming its requested model actually ran",{timeout:120000},async()=>{
 const {scriptedCursor}=await import("./cursor.mjs");const cursor=await scriptedCursor();const id="ses_cursorChildStop",call="task-stop";
 try{
  cursor.seed(id,{model:"composer-2"});const task={type:"task",args:{description:"Find the tests",prompt:"Where are the tests?",model:"composer-1"}};
  cursor.script("Find tests",{steps:[{type:"tool-call-started",callId:call,toolCall:task},{type:"tool-call-delta",callId:call,taskUpdate:{type:"tool-call-started",callId:"child-shell",toolCall:{type:"shell",args:{command:"ls"}}}},"hang"]});
  await cursor.start();await cursor.prompt(id,"Find tests");const child=await until(async()=>toolCalls(await cursor.rows(id)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,()=>cursor.log());
  await until(async()=>toolCalls(await cursor.rows(child)).some(tool=>tool.state?.status==="running"),()=>cursor.log());
  const head=await request(cursor.listener,"GET",cursor.route(child),undefined,headers);assert.equal(head.json.data.title,"Find the tests");assert.equal(head.json.data.metadata.kuvo.requestedModel,"composer-1");assert.equal(head.json.data.metadata.kuvo.ranOn,undefined);
  await cursor.interrupt(id);const parentRows=await cursor.idles(id);const rows=await cursor.idles(child);
  assert.equal(parentRows.at(-1).outcome,"interrupted");assert.equal(rows.at(-1).outcome,"interrupted");assert.equal(cursor.cancels().length,1);
  assert.equal(toolCalls(rows)[0].state.status,"error");assert.match(toolCalls(rows)[0].state.error.message,/Stopped/);
 }finally{await cursor.close();}
});


test("Stop on a working parent also stops its still-running foreground child", {timeout:90000}, async()=>{
  const claude=await scriptedClaude();const parent="ses_parentAndChildStop",call="toolu_parent_and_child_stop",native="agParentStop";
  try{
    claude.seed(parent,{model:"default"});
    claude.script("Delegate and wait",[
      ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Review the file",prompt:"Check the notes",subagent_type:"reviewer",run_in_background:false}}]),
      {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Review the file",tool_use_id:call,is_backgrounded:false},
      ...streams("$UUID",[{type:"text",text:"Checking."}]).map(frame=>({...frame,parent_tool_use_id:call})),
      {until:"parent-and-child-finish"},
      toolResult(call,"Done."),result(["$UUID"]),
    ]);
    await claude.start();await claude.prompt(parent,"Delegate and wait");
    const child=await until(async()=>toolCalls(await claude.rows(parent)).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID,"No child link.");
    await until(async()=>texts(await claude.rows(child)).some(text=>text.includes("Checking.")),"Child never worked.");
    await claude.interrupt(parent);
    const [parentRows,childRows]=await Promise.all([claude.idles(parent),claude.idles(child)]);
    assert.equal(parentRows.at(-1).outcome,"interrupted");assert.equal(childRows.at(-1).outcome,"interrupted");
    const link=toolCalls(parentRows).find(tool=>tool.name==="subagent");assert.equal(link.state.metadata.sessionID,child);assert.equal(link.state.status,"error");
    const active=await request(claude.listener,"GET","kuvo/agents/api/session/active",undefined,headers);assert.equal(active.json.data[child],undefined);
  }finally{await claude.close();}
});


test("a background child's unanswered permission goes away when its native work ends",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const parent="ses_endedChildAsk",native="native-ending-child",turn="native-ending-turn";
 const call={type:"collabAgentToolCall",id:"child-end-spawn",tool:"spawnAgent",prompt:"Review the notes",receiverThreadIds:[native],status:"inProgress"};
 try{
  codex.seed(parent,{permissions:askFirst});codex.script("Delegate to a child that will finish",[
   ["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:turn}}],
   {backgroundAsk:["item/commandExecution/requestApproval",{threadId:native,turnId:turn,itemId:"unused-ask",command:"printf notes"}],afterFile:"end-child-ask"},
   {background:[["turn/completed",{threadId:native,turn:{id:turn,status:"completed"}}]],afterFile:"end-child-turn"},
   ["item/completed",{item:{...call,status:"completed"}}]
  ]);
  await codex.start();await codex.prompt(parent,"Delegate to a child that will finish");const rows=await codex.idles(parent);const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  codex.go("end-child-ask");await until(async()=>(await codex.permissions(parent)).find(card=>card.resources?.[0]==="printf notes"),"No child permission.");
  codex.go("end-child-turn");await codex.idles(child);
  await until(async()=>(await codex.permissions(parent)).length===0,"A finished child's request was still waiting.");
  const reply=await codex.answeredFor("unused-ask");assert.equal(reply.result?.decision,"decline");
 }finally{await codex.close();}
});

test("Claude's background command, child and monitor are counted once and Stop reaches all three",{timeout:90000},async()=>{
 const claude=await scriptedClaude();const id="ses_allBackground",call="toolu_cmd",childCall="toolu_agent",command="task_command",native="agCombined",monitor="monitor_combined";
 const tasks=[{task_id:command,task_type:"local_bash",description:"Print once"},{task_id:native,task_type:"local_agent",description:"Check the file"},{task_id:monitor,task_type:"monitor_mcp",description:"Watch the fixture"}];
 try{
  claude.seed(id,{model:"default"});claude.script("Start three background tasks",[
   ...streams("$UUID",[{type:"tool_use",id:call,name:"Bash",input:{command:"printf ready",run_in_background:true}},{type:"tool_use",id:childCall,name:"Agent",input:{description:"Check the file",prompt:"Review it",subagent_type:"reviewer",run_in_background:true}}]),
   {type:"system",subtype:"task_started",task_id:command,task_type:"local_bash",description:"Print once",tool_use_id:call,is_backgrounded:true},
   {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Check the file",tool_use_id:childCall,is_backgrounded:true},
   {type:"system",subtype:"background_tasks_changed",tasks},toolResult(childCall,"Async agent launched successfully."),
   ...streams("$UUID",[{type:"text",text:"All three started."}]),result(["$UUID"]),
  ]);
  await claude.start();await claude.prompt(id,"Start three background tasks");const rows=await claude.idles(id);const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  await until(async()=>{const left=(await claude.work()).sessions[id];return left?.commands===1&&left?.subagents===1&&left?.tasks===1;},()=>["The background activity did not have one of each.",JSON.stringify(claude.heard().slice(-6)),claude.log()].join("\n"));
  await claude.stopBackground(id);
  await until(()=>{const stopped=claude.heard().filter(line=>line.type==="control_request"&&line.request?.subtype==="stop_task").map(line=>line.request.task_id);return tasks.every(task=>stopped.includes(task.task_id));},()=>["Not all background tasks were told to stop.",JSON.stringify(claude.heard().filter(line=>line.type==="control_request")),claude.log()].join("\n"));
  await until(async()=>!(await claude.work()).sessions[id],"The three tasks remained listed.");
  const ended=await claude.idles(child);assert.equal(ended.at(-1).outcome,"interrupted");
 }finally{await claude.close();}
});


test("a direct Codex child takes a message during its turn and keeps the same native thread after restart",{timeout:120000},async()=>{
 const codex=await scriptedCodex();const parent="ses_directChildAgain",native="native-direct-again",call={type:"collabAgentToolCall",id:"spawn-again",tool:"spawnAgent",prompt:"Check the file",receiverThreadIds:[native],status:"inProgress"};
 try{
  codex.seed(parent);codex.script("Start a child",[["item/started",{item:call}],{spawn:native,direct:true},["turn/started",{threadId:native,turn:{id:"first-child"}}],["item/completed",{threadId:native,turnId:"first-child",item:{type:"agentMessage",id:"child-answer",text:"Checked."}}],["turn/completed",{threadId:native,turn:{id:"first-child",status:"completed"}}],["item/completed",{item:{...call,status:"completed"}}]]);
  codex.script("Work in the child",[["item/completed",{item:{type:"agentMessage",id:"working-child",text:"Working in the child."}}],{until:"finish-direct-child"}]);
  await codex.start();await codex.prompt(parent,"Start a child");const parentRows=await codex.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);await codex.idles(child);
  await codex.prompt(child,"Work in the child");await until(async()=>texts(await codex.rows(child)).join("").includes("Working in the child."),()=>codex.log());
  const steered=await request(codex.listener,"POST",codex.route(child)+"/prompt",{id:"msg_directChildSteer",text:"Also check the notes",delivery:"steer"},headers);assert.equal(steered.status,200,steered.text);
  await until(()=>codex.sent("turn/steer").some(each=>each.params?.threadId===native&&JSON.stringify(each.params).includes("Also check the notes")),()=>codex.log());
  codex.go("finish-direct-child");const rows=await codex.idles(child,2);assert.ok(rows.some(row=>row.id==="msg_directChildSteer"));assert.deepEqual(await codex.rows(parent),parentRows);
  await codex.stop();await stopFixtureHolders(codex.home);codex.script("After resident restart",[["item/completed",{item:{type:"agentMessage",id:"again-child",text:"Still the same child."}}]]);await codex.start();await codex.prompt(child,"After resident restart");const more=await codex.idles(child,3);
  assert.match(texts(more).join(""),/Still the same child/);const resumed=codex.sent("turn/start").findLast(each=>JSON.stringify(each.params).includes("After resident restart"));assert.equal(resumed?.params.threadId,native,JSON.stringify(codex.heard().slice(-12)));assert.deepEqual(await codex.rows(parent),parentRows);
 }finally{await codex.close();}
});

for(const older of [true,false])test(older?"Codex without a child input capability says to write to its parent":"Codex's parent-only child refuses your direct message",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const parent="ses_noChildInput"+(older?"Old":"Known"),native="native-no-input",call={type:"collabAgentToolCall",id:"spawn-no-input",tool:"spawnAgent",prompt:"Check the file",receiverThreadIds:[native],status:"inProgress"};
 try{
  codex.seed(parent);codex.script("Start a child",[["item/started",{item:call}],{spawn:native,omitDirect:older,direct:false},["turn/started",{threadId:native,turn:{id:"child"}}],["item/completed",{item:{...call,status:"completed"}}]]);
  await codex.start();await codex.prompt(parent,"Start a child");const rows=await codex.idles(parent);const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  const head=await request(codex.listener,"GET",codex.route(child),undefined,headers);assert.equal(head.json.data.metadata.kuvo.messages.via,"none");
  assert.equal(head.json.data.metadata.kuvo.messages.note,helperNote("Codex fixture"));
  const reply=await request(codex.listener,"POST",codex.route(child)+"/prompt",{id:"msg_noChildInput",text:"Do more"},headers);assert.equal(reply.status,400,reply.text);
  assert.match(reply.text,refusal("Codex fixture"));assert.equal(codex.sent("turn/steer").length,0);
 }finally{await codex.close();}
});

test("a read-only helper without a parent refuses a message plainly", {
  timeout: 90000,
}, async () => {
  const codex = await scriptedCodex();
  const child = "ses_orphanHelper";
  try {
    codex.seed(child, {metadata: {kuvoSubagent: true, kuvo: {messages: {via: "none", note: "Old adapter note"}}}});
    await codex.start();
    const reply = await request(codex.listener, "POST", codex.route(child) + "/prompt", {id: "msg_orphanInput", text: "Do more"}, headers);
    assert.equal(reply.status, 400, reply.text);
    assert.match(reply.text, /This helper doesn't take messages\./);
    assert.equal(codex.sent("turn/start").length, 0);
  } finally {
    await codex.close();
  }
});

test("a Claude child outlives a later parent turn that is stopped",{timeout:90000},async()=>{
 const claude=await scriptedClaude();const parent="ses_childPastLaterStop",call="toolu_old_child",native="agOldChild";
 let childStep=0; const childFrames=text=>[{type:"assistant",message:{id:`m_child_${++childStep}`,content:[{type:"text",text}]},parent_tool_use_id:call}];
 try{
  claude.seed(parent,{model:"default",permissions:askFirst});
  claude.script("Start a background child",[
   ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Review it",prompt:"Check the file",subagent_type:"reviewer",run_in_background:true}}]),
   {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Review it",tool_use_id:call,is_backgrounded:true},toolResult(call,"Async agent launched successfully."),
   {background:[...childFrames("The child's first words."),{until:"old-child-finish"},...childFrames("The child finished later."),{type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."}],afterFile:"old-child-ask"},
   ...streams("$UUID",[{type:"text",text:"Parent started the child."}]),result(["$UUID"])
  ]);
  claude.script("A later parent turn",[{type:"system",subtype:"background_tasks_changed",tasks:[{task_id:native,task_type:"local_agent",description:"Review it"}]},...childFrames("Still checking."),...streams("$UUID",[{type:"text",text:"Parent is working again."}]),{wait:"interrupt"},result(["$UUID"],"error_during_execution")]);
  await claude.start();await claude.prompt(parent,"Start a background child");const rows=await claude.idles(parent);const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  claude.go("old-child-ask");await until(async()=>texts(await claude.rows(child)).some(text=>text.includes("The child's first words.")),()=>claude.log());
  await claude.prompt(parent,"A later parent turn");await until(async()=>texts(await claude.rows(parent)).includes("Parent is working again."),()=>claude.log());
  await claude.interrupt(parent);const later=await claude.idles(parent,2);assert.equal(later.at(-1).outcome,"interrupted");
  const live=await request(claude.listener,"GET","kuvo/agents/api/session/active",undefined,headers);assert.ok(live.json.data?.[child],live.text);
  claude.go("old-child-finish");const final=await claude.idles(child);assert.equal(final.at(-1).outcome,"succeeded");assert.match(texts(final).join(""),/Still checking\..*The child finished later\./s);assert.doesNotMatch(texts(later).join(""),/Still checking|The child finished/);
 }finally{await claude.close();}
});

test("a native Codex child still working when the resident stops ends interrupted in its own conversation",{timeout:90000},async()=>{
 const codex=await scriptedCodex();const parent="ses_childCleanStop",native="native-clean-stop",turn="child-clean-turn";
 const call={type:"collabAgentToolCall",id:"spawn-clean-stop",tool:"spawnAgent",prompt:"Check the notes",receiverThreadIds:[native],status:"inProgress"};
 try{
  codex.seed(parent);codex.script("Delegate while idle",[["item/started",{item:call}],{spawn:native},["turn/started",{threadId:native,turn:{id:turn}}],["item/started",{threadId:native,turnId:turn,item:{type:"commandExecution",id:"child-command",command:"printf child"}}],["item/completed",{item:{...call,status:"completed"}}],["item/completed",{item:{type:"agentMessage",id:"parent-finished",text:"Reader started."}}]]);
  await codex.start();await codex.prompt(parent,"Delegate while idle");const parentRows=await codex.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  await until(async()=>{const active=await request(codex.listener,"GET","kuvo/agents/api/session/active",undefined,headers);return active.json.data?.[child];},()=>codex.log());
  await codex.stop();await stopFixtureHolders(codex.home);await codex.start();const ended=await codex.idles(child);assert.equal(ended.at(-1).outcome,"interrupted",JSON.stringify(ended));assert.equal(ended.filter(row=>row.type==="idle").length,1);assert.deepEqual(await codex.rows(parent),parentRows);
 }finally{await codex.close();}
});


test("a Claude background child's first words and native permission still belong to it after its parent ended",{timeout:90000},async()=>{
 const claude=await scriptedClaude();const parent="ses_backgroundFirstAsk",call="toolu_background_first",native="agBackgroundFirst";const asked=key=>claude.heard().find(row=>row.type==="control_response"&&row.response?.request_id===key)?.response?.response;
 const childWords=text=>({type:"assistant",message:{id:"m_background_words",content:[{type:"text",text}]},parent_tool_use_id:call});
 // (Told its child ended, Claude Code carries on in the parent by itself, as it does since c02e56717.)
 const parentCarriesOn={type:"assistant",message:{id:"m_parent_carries_on",role:"assistant",model:"opus",content:[{type:"text",text:"The review is in."}]},parent_tool_use_id:null,session_id:"$SESSION",user_message_uuids:[]};
 try{
  write(path.join(claude.home,"notes.txt"),"Notes\n");claude.seed(parent,{model:"default",permissions:[...askFirst,{action:"shell",resource:"printf forbidden",effect:"deny"}]});
  claude.script("Start a background child",[
   ...streams("$UUID",[{type:"tool_use",id:call,name:"Agent",input:{description:"Review notes",prompt:"Check notes.",subagent_type:"reviewer"}}]),
   {type:"system",subtype:"task_started",task_id:native,task_type:"local_agent",description:"Review notes",tool_use_id:call,is_backgrounded:true},toolResult(call,"Async agent launched successfully."),
   {background:[canUse("background-read","Read",{file_path:path.join(claude.home,"notes.txt")},"toolu_background_read",{agent_id:native}),{reply:"background-read"},canUse("background-shell","Bash",{command:"printf notes"},"toolu_background_shell",{agent_id:native}),{reply:"background-shell"},canUse("background-denied","Bash",{command:"printf forbidden"},"toolu_background_denied",{agent_id:native}),{reply:"background-denied"},childWords("The child read the notes."),{type:"system",subtype:"task_notification",task_id:native,tool_use_id:call,status:"completed",summary:"Done."},parentCarriesOn,result([]),{until:"after-child"},canUse("background-stray","Read",{file_path:path.join(claude.home,"notes.txt")},"toolu_background_stray",{agent_id:native}),{reply:"background-stray"}],afterFile:"background-first"},
   ...streams("$UUID",[{type:"text",text:"Parent sent the child."}]),result(["$UUID"])
  ]);
  await claude.start();await claude.prompt(parent,"Start a background child");const before=await claude.idles(parent);const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
  claude.go("background-first");const read=await until(()=>asked("background-read"),()=>claude.log());assert.equal(read.behavior,"allow",JSON.stringify(read));
  const permission=await until(async()=>(await claude.permissions(parent)).find(card=>card.resources?.includes("printf notes")),()=>claude.log());assert.deepEqual(await claude.permissions(child),[]);await claude.replyPermission(parent,permission.id,"once");
  assert.equal((await until(()=>asked("background-shell"),()=>claude.log())).behavior,"allow");assert.equal((await until(()=>asked("background-denied"),()=>claude.log())).behavior,"deny");
  const rows=await claude.idles(child);assert.match(texts(rows).join(""),/The child read the notes/);assert.equal(rows.at(-1).outcome,"succeeded");
  // The parent shows the turn it carried on in, and nothing of its child's.
  const after=await claude.idles(parent,2);assert.deepEqual(after.slice(0,before.length),before);const added=after.slice(before.length);
  assert.deepEqual(added.flatMap(row=>row.type==="synthetic"?[row.text]:[]),[""]);
  assert.deepEqual(added.map(row=>row.type),["synthetic","assistant","idle"]);assert.deepEqual(toolCalls(added),[]);
  assert.deepEqual(texts(added),["The review is in."]);assert.equal(added.at(-1).outcome,"succeeded");
  claude.go("after-child");assert.equal((await until(()=>asked("background-stray"),()=>claude.log())).behavior,"deny");
 }finally{await claude.close();}
});

test("a child whose streamed reply cannot be saved reports the failure", {
  timeout: 60000,
}, async () => {
  const acp = await scriptedAcp();
  const parent = "ses_child_failed_save";
  const native = "native-failed-save";
  try {
    acp.seed(parent, providers.agy);
    acp.script("Write in the child", [
      { session: native, update: { sessionUpdate: "user_message_chunk", content: { type: "text", text: "Write in the child" } } },
      words("The first words.", native),
      { session: native, update: { sessionUpdate: "tool_call", toolCallId: "child-read", kind: "read", title: "Read the list", status: "in_progress", rawInput: { path: "files.txt" } } },
      { session: native, update: { sessionUpdate: "tool_call_update", toolCallId: "child-read", status: "completed", rawOutput: "three files" } },
      { until: "child-stream" }, words("The last words.", native),
      { until: "parent-finish" },
    ]);
    await acp.start();
    await acp.prompt(parent, "Write in the child");
    const child = await until(async () => toolCalls(await acp.rows(parent)).find(tool => tool.name === "subagent")?.state?.metadata?.sessionID,
      "the parent did not link the child");
    await until(async () => toolCalls(await acp.rows(child)).some(tool => tool.state?.status === "completed"), "the child's first step was not saved");
    const { feedOf } = await import("./agent-feed.mjs");
    const feed = await feedOf(acp.listener, child);
    try {
      const folder = path.join(acp.home, "agents/sessions", child);
      const db = path.join(folder, "messages-v1.sqlite");
      fs.renameSync(db, path.join(folder, "before.sqlite"));
      fs.mkdirSync(db);
      acp.go("child-stream");
      const failed = await feed.next(e => e.type === "session.execution.failed", "the child's failed save", 8000);
      assert.match(failed.data.error.message, /Could not save the subagent's conversation/);
      assert.ok(fs.statSync(path.join(folder, "before.sqlite")).isFile());
    } finally {
      feed.close();
    }
  } finally {
    acp.go("parent-finish");
    await acp.close();
  }
});
