// A native spawned agent is a conversation under the one that started it.
// Real: the resident, bridge, session store and message routes. ACP stand-in.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, request, until, write } from "./adapter.mjs";
import { askFirst, headers, toolCalls, texts, scriptedClaude, streams, toolResult, result } from "./claude.mjs";
import { scriptedCodex } from "./codex.mjs";
import { providers, scriptedAcp } from "./acp.mjs";

const skip = boxBinary().typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;
const words = (text, session) => ({
  ...(session ? { session } : {}),
  update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } },
});

async function withChild(check, stopped = false) {
  const acp = await scriptedAcp({ names: ["grok"], agy: false });
  const parent = "ses_parent";
  const native = "native-child";
  try {
    acp.seed(parent, providers.grok);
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

test("a spawned agent has its own task, tool steps and answer, linked from the parent", { skip, timeout: 60000 }, () =>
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
    assert.match(writing.text, /can't take messages for its subagents/);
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

test("stopping a spawned agent closes its transcript without stopping its parent", { skip, timeout: 60000 }, () =>
  withChild(async (acp, parent, child) => {
    await acp.interrupt(child);
    const ended = await acp.idles(child);
    assert.equal(ended.at(-1).outcome, "interrupted");
    acp.go("parent-finish");
    const final = await acp.idles(parent);
    assert.equal(final.at(-1).outcome, "succeeded");
    assert.doesNotMatch(texts(await acp.rows(child)).join(""), /Words after Stop/);
  }, true));

test("Claude Code gives a foreground Task its own transcript and keeps the parent link", { skip, timeout: 60000 }, async () => {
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
  } finally {
    await claude.close();
  }
});

test("Codex's spawned agent keeps its conversation and runs past the turn that spawned it", { skip, timeout: 60000 }, async () => {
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
    assert.match(writing.text, /take messages only from the agent that started them/);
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

test("Claude Code keeps a background Agent's transcript after its parent has answered", { skip, timeout: 60000 }, async () => {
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

test("a message to Claude's child is passed through its parent, with the child's own user row", {skip,timeout:60000},async()=>{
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
    const parentRows=await claude.idles(parent);const child=toolCalls(parentRows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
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

test("a completed Codex child can take a new message on its own native thread", {skip,timeout:60000},async()=>{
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

test("Stop reaches the native Claude Code task without stopping its parent", {skip,timeout:60000},async()=>{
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

test("Cursor inherits history and offers a configured child its own transcript", {skip,timeout:120000},async()=>{
  const {scriptedCursor}=await import("./cursor.mjs");const cursor=await scriptedCursor();
  const id="ses_cursorContinuity", call="task-review", base=cursor.route(id);
  try{
    cursor.seed(id,{model:"composer-2"});
    write(path.join(cursor.home,"box/opencode.json"),JSON.stringify({agents:{reviewer:{mode:"subagent",description:"Review a change.",system:"Review without editing.",model:"cursor/composer-2"}}}));
    write(path.join(cursor.home,"agents/sessions",id,"messages.json"),JSON.stringify([{type:"user",id:"msg_priorUser",time:{created:1},text:"Explain the parser."},{type:"assistant",id:"msg_priorAgent",agent:"build",model:{providerID:"claude-code",id:"haiku"},time:{created:2,completed:3},content:[{type:"text",id:"part_prior",text:"Reads a token."}]},{type:"idle",id:"msg_priorIdle",time:{created:4},outcome:"succeeded"}]));
    const task={type:"task",args:{description:"Review the parser",prompt:"Check it",subagentType:{kind:"reviewer"}}};
    cursor.script("Use the reviewer",{steps:[{type:"tool-call-started",callId:call,toolCall:task},{type:"tool-call-delta",callId:call,taskUpdate:{type:"text-delta",text:"The child checked it."}},{type:"tool-call-completed",callId:call,toolCall:{...task,result:{status:"success",value:{result:"Review done."}}}},{type:"text-delta",text:"Review received."}],result:{status:"finished"}});
    await cursor.start();await cursor.prompt(id,"Use the reviewer");const rows=await cursor.idles(id,2);
    const sent=cursor.sent().find(row=>row.text.includes("Use the reviewer"));assert.match(sent.text,/Explain the parser\./);assert.match(sent.text,/Reads a token\./);
    const made=cursor.heard().find(row=>row.op==="create"||row.op==="resume");assert.deepEqual(made.agents.reviewer,{description:"Review a change.",prompt:"Review without editing.",model:{id:"composer-2"}});
    const child=toolCalls(rows).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const header=await request(cursor.listener,"GET",cursor.route(child),undefined,headers);assert.equal(header.json.data.parentID,id);
    const childRows=await cursor.idles(child);assert.match(texts(childRows).join(""),/The child checked it/);assert.equal(childRows.at(-1).outcome,"succeeded");assert.doesNotMatch(texts(rows).join(""),/The child checked it/);
  }finally{await cursor.close();}
});

test("Antigravity's own record gives each started child its own steps but not a refused task", {skip,timeout:120000},async()=>{
  const acp=await scriptedAcp({names:["agy"],grok:false});const parent="ses_agyChildren";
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
    const refused=await request(acp.listener,"POST",acp.route(first)+"/prompt",{id:"msg_noAgyChild",text:"More, please"},headers);assert.equal(refused.status,400,refused.text);assert.match(refused.text,/can't take messages for its subagents/);
    await until(async()=>toolCalls(await acp.rows(second)).some(tool=>tool.name==="shell"&&tool.state.input.command==="ls"),"The second child's command did not appear",30000);
    acp.go("agy-parent-end");await acp.idles(parent);await acp.idles(second);
    // A later turn contains the entire old record; an asked-for but unstarted child has no row.
    acp.script("Ask one more.",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"Asking."}}},{until:"agy-next-end"}]);await acp.prompt(parent,"Ask one more.");
    await until(()=>acp.sent("session/prompt").length>=2,"The next turn did not start",30000);
    record(native,[...parentSteps,{type:"PLANNER_RESPONSE",content:"Workers started."},{type:"USER_INPUT",content:"Ask one more."},{type:"PLANNER_RESPONSE",tool_calls:[{name:"invoke_subagent",args:{Subagents:[{Role:"Not started",Prompt:"Don't start"}]}}]}]);
    acp.go("agy-next-end");const later=await acp.idles(parent,2);assert.equal(toolCalls(later).filter(tool=>tool.name==="subagent").length,2);assert.equal((await acp.rows(first)).length,complete.length);
  }catch(error){throw new Error([error.message,acp.log(),JSON.stringify(acp.heard().slice(-8))].join("\n"),{cause:error});}finally{await acp.close();}
});

test("a Claude child is told when its parent fails to pass the user's message on", {skip,timeout:90000},async()=>{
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
    const before=await claude.idles(parent);const child=toolCalls(before).find(tool=>tool.name==="subagent")?.state?.metadata?.sessionID;assert.ok(child);
    const sent=await request(claude.listener,"POST",`kuvo/agents/api/session/${child}/prompt`,{id:"msg_relayMissed",text:"Read the other file, please."},headers);
    assert.equal(sent.status,200,sent.text);
    await claude.idles(parent,2);
    const notice=await until(async()=>(await claude.rows(child)).find(row=>row.type==="synthetic"&&/didn't pass your message on/.test(row.text)),()=>claude.log(),15000);
    assert.equal(notice.metadata.kuvo.notice,true);
    assert.ok((await claude.rows(child)).some(row=>row.id==="msg_relayMissed"));
  }finally{await claude.close();}
});

test("a Codex child's permission stays on the parent after the parent's turn ends",{skip,timeout:90000},async()=>{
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

test("Codex's parent can give a completed native child more work in the same conversation", {skip,timeout:90000},async()=>{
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

test("Claude's parent can resume a completed Agent with SendMessage in its original conversation", {skip,timeout:90000},async()=>{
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

test("a Claude Agent's own Agent has separate steps in its own conversation",{skip,timeout:90000},async()=>{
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
    const saved=JSON.parse(fs.readFileSync(path.join(claude.home,"agents/sessions",parent,"agent.json")));
    const nested=(saved.threads?.["claude-code"]?.state??saved).claudeSubagents?.[inner]?.sessionID;assert.ok(nested,JSON.stringify(childRows));
    const nestedRows=await claude.idles(nested);
    assert.match(texts(nestedRows).join(""),/Four notes/);
    assert.match(texts(childRows).join(""),/Reader checked them/);
    assert.doesNotMatch(texts(childRows).join(""),/Four notes/);
    assert.doesNotMatch(texts(parentRows).join(""),/Four notes|Reader checked/);
  }finally{await claude.close();}
});

test("Stop on an idle Claude parent reaches its still-running native child", {skip,timeout:90000},async()=>{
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
test("Stop on an idle Codex parent reaches its still-running native child", {skip,timeout:90000},async()=>{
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
