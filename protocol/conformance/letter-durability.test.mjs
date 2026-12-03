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

test("a received answer is published once after a cut before retiring the waiting letter", {skip:boxBinary().typescript, timeout:45000}, async t=>{
  const {computer,relay}=await bench(t,{agents:true});
  const here=await computer("received-answer");
  const peer=seedPeerSetup(here.home,relay.url).member.key;
  const id="ltr_waitingAnswer", incoming="ltr_receivedAnswer", at=Date.now();
  const run=path.join(here.home,"run"), replies=path.join(run,"replies");
  const waiting=path.join(replies,id+".wait"), stage=path.join(replies,id+".answer-stage");
  const receipt=path.join(replies,id+".answered"), reply=path.join(replies,id+".json");
  const done=path.join(run,"outbox/sending",id+".done");
  const received={incoming,peer,at};
  write(waiting,JSON.stringify({to:"ses_peer",from:"ses_waiter",sentTo:peer,text:"What happened?",wait:true,at}));
  write(stage,JSON.stringify({answerReceipt:received,text:"The answer is ready.",to:"ses_waiter",from:"ses_peer",name:"Peer"}));
  write(path.join(replies,id+".alive"),"");
  const child=here.start();
  await child.ready();
  await until(()=>{
    fs.utimesSync(path.join(replies,id+".alive"),new Date(),new Date());
    return fs.existsSync(reply) && !fs.existsSync(stage);
  },"The staged answer did not survive restart.",20000);
  assert.deepEqual(readJSON(reply),{text:"The answer is ready.",to:"ses_waiter",from:"ses_peer",name:"Peer"});
  assert.deepEqual(readJSON(receipt),received);
  assert.equal(readJSON(done),at);
  assert.equal(fs.existsSync(waiting),false);
  assert.equal(fs.existsSync(stage),false);
  // The waiting tool took its answer. A restart must not publish it again.
  await child.stop();
  fs.unlinkSync(reply);
  // Journal retirement was interrupted after the tool took the published file.
  write(stage,JSON.stringify({answerReceipt:received,text:"The answer is ready.",to:"ses_waiter",from:"ses_peer",name:"Peer"}));
  const restarted=here.start();
  await restarted.ready();
  await until(()=>!fs.existsSync(stage),"The settled journal was not retired.",20000);
  assert.equal(fs.existsSync(reply),false);
  assert.deepEqual(readJSON(receipt),received);
});

test("a late answer claimed for its conversation survives a restart even if the tool is alive again", {skip:boxBinary().typescript, timeout:45000}, async t=>{
  const {computer,relay}=await bench(t,{agents:true});
  const here=await computer("claimed-answer");
  seedPeerSetup(here.home,relay.url);
  const id="ltr_claimedAnswer", session="ses_claimedAnswer";
  here.agents.seed(session,{directory:here.home,title:"Waiting conversation"});
  const replies=path.join(here.home,"run/replies"), claimed=path.join(replies,id+".forwarding");
  const answer={text:"Late answer once.",to:session,from:"ses_peer",name:"Peer"};
  write(claimed,JSON.stringify(answer));
  write(path.join(replies,id+".alive"),"");
  const child=here.start();
  await child.ready();
  const heard=()=>here.agents.prompts().filter(prompt=>prompt.includes(answer.text)).length;
  await until(()=>heard()===1 && !fs.existsSync(claimed),"The claimed answer never reached the conversation.",20000);
  await child.stop();
  // The old claimed file survived an interrupted retirement; the stable letter ID is settled.
  write(claimed,JSON.stringify(answer));
  await here.start().ready();
  await until(()=>!fs.existsSync(claimed),"The claimed answer was not retired again.",20000);
  assert.equal(heard(),1);
});
