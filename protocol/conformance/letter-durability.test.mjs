// The durable positive receipt's answer duty is replayed without another incoming letter.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { test } from "node:test";
import { boxBinary, readJSON, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { seedPeerSetup } from "./peer-fixture.mjs";

test("an answer already promised to a peer is spooled after restart", {skip:boxBinary().typescript, timeout:45000}, async t=>{
  const {computer,relay}=await bench(t,{agents:true});
  const here=await computer("owed-answer");
  const id="ltr_durableAnswer", session="ses_durableAnswer", addressed="ses_awaitingAnswer";
  const prompt="msg_owedPrompt", peer=seedPeerSetup(here.home,relay.url).member.key;
  here.agents.seed(session,{directory:here.home,messages:[
    {id:prompt,type:"user",text:"Answer my question"},
    {id:"msg_owedReply",type:"assistant",content:[{type:"text",text:"This is the durable answer."}]},
    {id:"msg_owedIdle",type:"idle",outcome:"succeeded"},
  ]});
  const run=path.join(here.home,"run"), duty=path.join(run,"outbox","answers-owed",id+".json");
  write(duty,JSON.stringify({id,session,prompt,addressed,peer,at:Date.now()}));
  const replyId="ltr_"+createHash("sha256").update(id+":"+peer+" answer").digest("base64url");
  const reply=path.join(run,"outbox","sending",replyId+".json");
  const child=here.start();
  await child.ready();
  await until(()=>fs.existsSync(reply),"The promised answer never reached the durable spool.",20000);
  const kept=readJSON(reply);
  assert.deepEqual([kept.text,kept.answers,kept.from,kept.to,kept.peer],
    ["This is the durable answer.",id,session,addressed,peer]);
  await until(()=>!fs.existsSync(duty),"Answer duty did not settle.",20000);
  await child.stop();
  await here.start().ready();
  assert.equal(readJSON(reply).text,kept.text);
  assert.equal(fs.readdirSync(path.dirname(reply)).filter(name=>name.endsWith(".json")).length,1);
});

test("an answer already spooled at the cut settles its obligation without another letter", {skip:boxBinary().typescript, timeout:45000}, async t=>{
  const {computer,relay}=await bench(t,{agents:true});
  const here=await computer("owed-spooled");
  const id="ltr_spooledAnswer", session="ses_spooledAnswer", addressed="ses_awaitingAnswer";
  const prompt="msg_spooledPrompt", peer=seedPeerSetup(here.home,relay.url).member.key;
  const run=path.join(here.home,"run"), duty=path.join(run,"outbox","answers-owed",id+".json");
  const answer="One stable answer.";
  const replyId="ltr_"+createHash("sha256").update(id+":"+peer+" answer").digest("base64url");
  const reply=path.join(run,"outbox","sending",replyId+".json");
  const saved={id,session,prompt,addressed,peer,at:Date.now(),reply:answer};
  write(duty,JSON.stringify(saved));
  write(reply,JSON.stringify({from:session,to:addressed,text:answer,answers:id,peer,at:saved.at,wait:false}));
  const child=here.start();
  await child.ready();
  await until(()=>!fs.existsSync(duty),"The durable queued answer did not settle its duty.",20000);
  assert.equal(readJSON(reply).text,answer);
  assert.equal(fs.readdirSync(path.dirname(reply)).filter(name=>name.endsWith(".json")).length,1);
});
