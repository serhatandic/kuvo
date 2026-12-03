// Side threads are stored on their own, and one-off answers do not write a parent message.
import assert from "node:assert/strict";
import path from "node:path";
import fs from "node:fs";
import { test } from "node:test";
import { boxBinary, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { headers } from "./claude.mjs";
import { provider, scriptedCodex } from "./codex.mjs";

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

test("a pending side answer resumes once, and Custom Auto uses the first available listed model", {skip,timeout:120000},async()=>{
  const codex=await scriptedCodex();const session="ses_sideAuto", old="btw_waiting";
  const ask=(method, suffix, body)=>request(codex.listener,method,`kuvo/agents/api/kuvo/btw/${session}${suffix}`,body,headers,45000);
  try{
    codex.seed(session);const header=path.join(codex.home,"agents/sessions",session,"session.json");
    write(header,JSON.stringify({...readJSON(header),model:{providerID:"auto",id:"myList"}}));
    write(path.join(codex.home,"agents/auto.json"),JSON.stringify({lists:[{id:"myList",name:"Answers",entries:[{providerID:provider,modelID:"gpt-held"},{providerID:provider,modelID:"gpt-test"}]}],limits:[{key:provider+"/gpt-held",until:Date.now()+3600000,scope:"model",known:true}]}));
    write(path.join(codex.home,"agents/sessions",session,"messages.json"),JSON.stringify([{type:"user",id:"msg_saved",time:{created:1},text:"Tell me about the lexer."},{type:"idle",id:"msg_idle",time:{created:2},outcome:"succeeded"}]));
    write(path.join(codex.home,"agents/side-questions.json"),JSON.stringify([{id:old,session,thread:old,question:"Waiting before restart?",state:"answering",asked:1},{id:"btw_orphan",session:"ses_missing",question:"Orphan",state:"answered",answer:"Gone",asked:1,answered:2}]));
    codex.script("<question>\nWaiting before restart?\n</question>",[{until:"answer-waiting"},["item/completed",{item:{type:"agentMessage",id:"resumed",text:"Resumed answer."}}]]);
    await codex.start();
    const has=(text)=>codex.sent("turn/start").filter(row=>row.params.input[0].text.includes(`<question>\n${text}\n</question>`));
    await until(()=>has("Waiting before restart?").length===1,"The saved answer did not resume",30000);
    const follow=await ask("POST","",{question:"Follow while waiting?",thread:old,model:{providerID:provider,id:"gpt-test"}});assert.equal(follow.status,200,follow.text);
    await until(()=>has("Follow while waiting?").length===1,"The follow-up did not start",30000);
    assert.match(has("Follow while waiting?")[0].params.input[0].text,/Q: Waiting before restart\?\nA: \(not answered yet\)/);
    assert.equal(codex.sent("thread/start").find(row=>row.params.ephemeral).params.model,"gpt-test");
    assert.match(has("Waiting before restart?")[0].params.input[0].text,/Person: Tell me about the lexer\./);
    // The fixture's app-server has one running slot: let the follow-up finish while the old
    // output is still absent, then resume that durable answering row in a fresh resident.
    await until(async()=>{const response=await ask("GET","/threads");return response.json.threads?.[0]?.questions[1]?.state==="answered"},"The follow-up never finished",30000);
    await codex.stop();
    codex.script("<question>\nWaiting before restart?\n</question>",[["item/completed",{item:{type:"agentMessage",id:"resumed",text:"Resumed answer."}}]]);
    await codex.start();
    const threads=await until(async()=>{const response=await ask("GET","/threads");return response.json.threads?.length===1&&!response.json.threads[0].answering&&response.json.threads},"The restored thread never finished",30000);
    assert.equal(threads[0].questions[0].state,"answered",JSON.stringify(threads));assert.equal(threads[0].questions[0].answer,"Resumed answer.");
    assert.equal(threads[0].questions[1].state,"answered",JSON.stringify(threads));
    const newThread=await ask("POST","",{question:"A fresh thread?",model:{providerID:"grok-cli",id:"foreign"}});assert.equal(newThread.status,200,newThread.text);
    const failed=await until(async()=>{const response=await ask("GET","/threads");const q=response.json.threads?.find(t=>t.id===newThread.json.data.id)?.questions[0];return q?.state==="failed"&&q},"The unrelated model wasn't refused",30000);
    assert.match(failed.error,/can't answer on foreign for this session/);
    assert.equal((await request(codex.listener,"GET","kuvo/agents/api/kuvo/btw/ses_missing/threads",undefined,headers)).json.threads.length,0);
    await codex.stop();await codex.start();
    assert.equal(has("Waiting before restart?").length,2);
    const ordered=(await ask("GET","/threads")).json.threads;
    assert.deepEqual(ordered.map(thread=>thread.id),[newThread.json.data.id,old]);
    assert.deepEqual((await codex.rows(session)).map(row=>row.id),["msg_saved","msg_idle"]);
  }catch(error){throw new Error(error.message+"\n"+codex.log()+"\n"+JSON.stringify(codex.heard().slice(-8)),{cause:error});}finally{await codex.close();}
});

const session="ses_sideDurable";
const route="kuvo/agents/api/kuvo/btw/"+session;
const prior={id:"btw_saved",session,thread:"btw_saved",question:"Saved?",state:"answered",answer:"Yes.",asked:1,answered:2};
test("a malformed side-question store is unavailable, not an empty editable list",{skip:boxBinary().typescript,timeout:60000},async()=>{
  const codex=await scriptedCodex();
  try{
    codex.seed(session);
    const file=path.join(codex.home,"agents/side-questions.json"), bytes=JSON.stringify([prior,null]);
    write(file,bytes);
    await codex.start();
    const deleted=await request(codex.listener,"DELETE",route+"/btw_saved",undefined,headers);
    assert.equal(deleted.status,503,deleted.text);
    assert.equal(fs.readFileSync(file,"utf8"),bytes);
    const shown=await request(codex.listener,"GET",route+"/threads",undefined,headers);
    assert.equal(shown.status,503,shown.text);
  }finally{await codex.close();}
});
test("a failed side-question deletion cannot report success",{skip:boxBinary().typescript,timeout:60000},async()=>{
  const codex=await scriptedCodex();
  try{
    codex.seed(session);
    const file=path.join(codex.home,"agents/side-questions.json"), bytes=JSON.stringify([prior]);
    write(file,bytes);
    await codex.start();
    const shown=await request(codex.listener,"GET",route+"/threads",undefined,headers);
    assert.equal(shown.json.threads[0].questions[0].answer,"Yes.");
    fs.unlinkSync(file);fs.mkdirSync(file);
    try{
      const deleted=await request(codex.listener,"DELETE",route+"/btw_saved",undefined,headers);
      assert.equal(deleted.status,503,deleted.text);
    }finally{fs.rmdirSync(file);write(file,bytes);}
    await codex.stop();await codex.start();
    const restored=await request(codex.listener,"GET",route+"/threads",undefined,headers);
    assert.equal(restored.json.threads[0].questions[0].answer,"Yes.");
  }finally{await codex.close();}
});

test("legacy side-question pictures remain saved if a pending answer cannot use them",{skip:boxBinary().typescript,timeout:60000},async()=>{
  const codex=await scriptedCodex();
  try{
    codex.seed(session);
    const file=path.join(codex.home,"agents/side-questions.json");
    const picture={name:"sample.png",uri:"data:image/png;base64,AA=="};
    write(file,JSON.stringify([{...prior,id:"btw_picture",thread:"btw_picture",state:"answering",answer:undefined,answered:undefined,files:["sample.png"],attached:[picture]}]));
    await codex.start();
    const failed=await until(async()=>{
      const got=await request(codex.listener,"GET",route+"/threads",undefined,headers);
      assert.equal(got.status,200,got.text);
      const row=got.json.threads[0]?.questions[0];
      return row?.state==="failed"&&row;
    },"Legacy picture did not settle.",20000);
    assert.match(failed.error,/not pictures/);
    assert.deepEqual(readJSON(file)[0].attached,[picture]);
    assert.deepEqual(failed.files,["sample.png"]);
    assert.equal(codex.sent("turn/start").length,0);
  }finally{await codex.close();}
});
