// The same group record and two labelled agent fixtures through both residents.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { boxBinary, openLine, readJSON, request, until, write } from "./adapter.mjs";
import { scriptedClaude, provider, headers, transcript } from "./claude.mjs";

const typescript = boxBinary().typescript;
const skip = typescript && process.platform === "win32" ? "The reference bridge runs on Unix." : false;
// The TypeScript box is frozen with separate seats; since #5242 a bot answers its groups in its own conversation.
const seatsOnly = typescript ? skip : "Bots answer groups in their own conversations now: no seats (#5242).";
const ownOnly = typescript ? "The frozen TypeScript box answers groups from separate seats." : skip;
// What a group says of a bot whose own conversation can't answer, signed out.
const SIGNED_OUT = /^Ada couldn’t answer: Grok isn.t signed in .+\.$/;

test("group chats are made, discussed by their bots, retracted and deleted", { timeout: 120000, skip }, async () => {
  const harness = await scriptedClaude({});
  try {
    write(path.join(harness.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
    const bots=["bot_ada","bot_ben"];
    const model={providerID:provider,id:"opus"};
    for (const [i,id] of bots.entries()) {
      const folder=path.join(harness.home,"bots",id);
      const directory=path.join(folder,"workspace");
      fs.mkdirSync(directory,{recursive:true});
      harness.seed("ses_"+id,{directory,model:"opus"});
      write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name:i===0?"Ada":"Ben",model,created:`2026-10-22T08:0${i}:00Z`}));
      write(path.join(folder,"session"),"ses_"+id);
      write(path.join(folder,"via"),"bridge");
      write(path.join(folder,"directory"),directory);
      write(path.join(folder,"MEMORY.md"),"");
    }
    harness.script('Everything said in "Team" so far, from the start:',[
      {type:"assistant",parent_tool_use_id:null,session_id:"$SESSION",message:{id:"group-pass",role:"assistant",model:"opus",content:[{type:"text",text:"PASS"}]}},
      {type:"result",subtype:"success",is_error:false,result:"",session_id:"$SESSION",user_message_uuids:["$UUID"]}
    ]);
    const listener=await harness.start();
    const ask=(method,route,body)=>request(listener,method,route,body,headers,30000);
    const joined=await ask("GET","kuvo/groups/joinable");
    assert.equal(joined.status,200,joined.text);
    assert.deepEqual(joined.json.bots.map(bot=>bot.id),bots);
    const made=await ask("POST","kuvo/groups",{name:"  Team  ",members:[...bots,bots[0]],purpose:"  Plan  "});
    assert.equal(made.status,201,made.text);
    const group=made.json.group;
    assert.equal(group.name,"Team");
    assert.equal(group.purpose,"Plan");
    assert.deepEqual(group.members.map(bot=>bot.id),bots);
    const route=`kuvo/groups/${group.id}`;
    assert.equal((await ask("PATCH",route,{members:[bots[0]]})).status,400);
    const mentions=await ask("GET",route+"/mentions?q=");
    assert.equal(mentions.status,200,mentions.text);
    assert.deepEqual(mentions.json.mentions.slice(0,2).map(row=>row.title),["Ada","Ben"]);
    const line=await openLine(listener,"","kuvo/groups/events",headers,30000);
    const frames=line.frames();
    try {
      assert.equal(line.status,200);
      const first=(await frames.next()).value;
      assert.equal(first.groups[0].id,group.id);
      assert.equal(first.groups[0].discussing,false);
      assert.equal((await ask("PATCH",route,{purpose:"Discuss the plan"})).status,200);
      for(;;){const {done,value}=await frames.next();assert.ok(!done,"Group follow closed before the edit");if(value.groups?.some(each=>each.id===group.id&&each.purpose==="Discuss the plan"))break;}
    } finally {await frames.return();line.close();}
    const following=await openLine(listener,"",route+"/events",headers,30000);
    const conversation=following.frames();
    try {
      assert.deepEqual((await conversation.next()).value.messages,[]);
      const sent=await ask("POST",route,{text:"/compact is plain text"});
      assert.equal(sent.status,200,sent.text);
      for(;;){const {done,value}=await conversation.next();assert.ok(!done,"Group follow ended before the message");if(value.messages?.some(message=>message.text==="/compact is plain text"))break;}
    } finally {await conversation.return();following.close();}
    const file=path.join(harness.home,"groups",group.id,"group.json");
    await until(async()=>{
      const state=(await ask("GET",route)).json;
      return state?.discussing===false && Object.keys(readJSON(file).group.heard).length===2 && (!typescript || Object.keys(readJSON(file).group.seats).length===2);
    },()=> "Two bots never completed their turns. "+harness.log(),45000,200);
    const chat=(await ask("GET",route)).json;
    assert.deepEqual(chat.messages.map(message=>message.text),["/compact is plain text"]);
    const kept=readJSON(file).group;
    // Each bot was asked in its own conversation, the group's words in a card titled with the group.
    if (!typescript) {
      assert.deepEqual(kept.seats,{});
      for (const bot of bots) {
        const rows=await transcript(listener,`kuvo/agents/api/session/ses_${bot}`);
        const asked=rows.find(row=>row.type==="user"&&row.text?.startsWith('[Group chat "Team"')&&row.text.includes("/compact is plain text"));
        assert.ok(asked,JSON.stringify(rows));
        assert.equal(asked.metadata?.kuvo?.news?.[0]?.title,"Team",JSON.stringify(asked));
        assert.equal(asked.metadata.kuvo.news[0].said,"User: /compact is plain text");
      }
    }
    for (const bot of typescript ? bots : []) {
      assert.notEqual(kept.seats[bot],"ses_"+bot);
      const seat=readJSON(path.join(harness.home,"agents","sessions",kept.seats[bot],"session.json"));
      assert.equal(seat.metadata.kuvo.seat.group,group.id);
      assert.equal(seat.metadata.kuvo.seat.bot,bot);
      for (const action of ["edit","write","patch","shell","subagent","kuvo-browser_start_session"]) {
        assert.ok(seat.permissions.some(rule=>rule.action===action&&rule.effect==="deny"),action);
      }
    }
    for (const name of typescript ? ["send_message","start_session"] : []) {
      const refused=await ask("POST","kuvo/agent-tools",{session:kept.seats[bots[0]],name,arguments:{to:"Ada",text:"Hi.",task:"Hi."}});
      assert.equal(refused.status,200,refused.text);
      assert.deepEqual(refused.json,{text:"Not from a group chat: talk it through here; the work is handed out after the wrap-up.",isError:true});
    }
    const undone=await ask("POST",route+"/undo",{message:chat.messages[0].id});
    assert.deepEqual(undone.json,{text:"/compact is plain text"});
    assert.deepEqual((await ask("GET",route)).json.messages,[]);
    assert.equal((await ask("DELETE",route)).status,200);
    assert.equal((await ask("DELETE",route)).status,200);
    assert.deepEqual((await ask("GET","kuvo/groups")).json.groups,[]);
    assert.ok(!fs.existsSync(file));
  } finally { await harness.close(); }
});

// A real peer setup with one bot at each of two residences, no desktop in
// the middle. Both residents use the same selected implementation.
test("a group takes its remote bot's seat on that bot's own computer", {timeout:180000,skip:seatsOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const host=await computer("Host"),remote=await computer("Remote");
  function seed(here,id,name){
    const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});
    here.agents.seed(session,{directory:dir,title:name});
    write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
    here.agents.script("Everything said in",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}}}]);
  }
  seed(host,"bot_ada","Ada");
  const hostResident=host.start(),hostRecord=await hostResident.ready();
  const ask=(method,route,body)=>request(hostRecord,method,route,body,headers,30000);
  const setup=await ask("GET","kuvo/setup");assert.equal(setup.status,200,setup.text);
  const invite=await ask("POST","kuvo/computers/add/code",{});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Host never claimed its relay lease.");
  const joined=await remote.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  seed(remote,"bot_ben","Ben");
  const other=remote.start();await other.ready();
  await until(async()=>{
    const response=await ask("GET","kuvo/groups/joinable");
    return response.json?.bots?.some(bot=>bot.id==="bot_ben");
  },()=>"Remote bot was not joinable. "+hostResident.log()+other.log(),90000,500);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  const sent=await ask("POST",route,{text:"Please PASS."});assert.equal(sent.status,200,sent.text);
  const file=path.join(host.home,"groups",group,"group.json");
  let seat;
  await until(async()=>{
    const row=readJSON(file);seat=row.group.seats.bot_ben;
    const chat=(await ask("GET",route)).json;
    if(chat?.discussing===false&&!seat)assert.fail(JSON.stringify(chat.messages));
    return seat&&chat?.discussing===false&&fs.existsSync(path.join(remote.home,"agents/sessions",seat,"session.json"));
  },()=>"Remote seat never finished. "+hostResident.log()+other.log(),90000,300);
  const saved=readJSON(path.join(remote.home,"agents/sessions",seat,"session.json"));
  assert.equal(saved.metadata.kuvo.seat.group,group);assert.equal(saved.metadata.kuvo.seat.bot,"bot_ben");
  assert.ok(!fs.existsSync(path.join(host.home,"agents/sessions",seat,"session.json")));
  const memories=path.join(remote.home,"bots/bot_ben/groups");
  let memory;
  await until(()=>{
    if(!fs.existsSync(memories))return false;
    const file=fs.readdirSync(memories).find(file=>file.endsWith("-"+group+".md"));
    if(!file)return false;memory=path.join(memories,file);
    return fs.readFileSync(memory,"utf8").includes("Please PASS.");
  },"The remote bot never remembered the group transcript.",30000,300);
  assert.equal((await ask("DELETE",route)).status,200);
  await until(()=>!fs.existsSync(path.join(remote.home,"agents/sessions",seat,"session.json")),"Remote seat was not dropped.",30000,300);
  await until(()=>!fs.existsSync(memory),"Remote bot did not forget the deleted group.",30000,300);
});

test("a seat can add to its group's Work Queue but cannot mark its work started", {timeout:90000,skip:seatsOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Queue");
  const arguments_={title:"Read the notes",working:true};
  for(const [id,name] of [["bot_ada","Ada"],["bot_ben","Ben"]]){
    const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});here.agents.seed(session,{directory:dir,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
  }
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  here.agents.script("Everything said in",[
    {update:{sessionUpdate:"tool_call",toolCallId:"queue-call",kind:"other",title:"mcp__kuvo-browser__queue_add",status:"in_progress",rawInput:arguments_}},
    {until:"queue-done"},
    {update:{sessionUpdate:"tool_call_update",toolCallId:"queue-call",status:"completed",rawOutput:{text:"Added"}}},
    {update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}}},
  ]);
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"Add the task to our queue, don't start it."})).status,200);
  let seat;await until(async()=>{
    seat=readJSON(path.join(here.home,"groups",group,"group.json")).group.seats.bot_ada;
    if(!seat)return false;
    const rows=await here.agents.rows(record,seat);
    return rows.some(row=>row.content?.some(block=>block.type==="tool"&&block.name==="kuvo-browser_queue_add"&&block.state?.status==="running"));
  },()=>"The running queue tool never appeared: "+resident.log(),30000,200);
  let answer;await until(async()=>{
    answer=await ask("POST","kuvo/work-queue/tools",{session:seat,name:"queue_add",arguments:arguments_});
    return answer.status===200&&answer.json?.isError===false;
  },()=>"The group seat's queue call was refused: "+answer?.text,15000,300);
  const saved=readJSON(path.join(here.home,"run/work-queue/queues",group+".json"));
  const item=saved.items.find(row=>row.title===arguments_.title);assert.ok(item);
  assert.equal(item.owner,group);assert.equal(item.status,"todo");assert.equal(item.working,undefined);
  here.agents.go("queue-done");
  assert.equal((await ask("POST",route+"/stop",{})).status,200);
  assert.equal((await ask("DELETE",route)).status,200);
});

test("a moved group stays held until activation, preserves its transcript and leaves its seats on release",{timeout:120000,skip},async()=>{
  const harness=await scriptedClaude({});
  try{
    const id="grp_movefixture",seat="ses_keptseat",at="2026-10-22T08:00:00Z";
    harness.seed(seat,{directory:harness.home});
    const seatFile=path.join(harness.home,"agents/sessions",seat,"session.json");
    write(seatFile,JSON.stringify({...readJSON(seatFile),metadata:{kuvo:{seat:{group:id,bot:"bot_ada"}}}}));
    const group={id,name:"Moving team",members:["bot_ada","bot_ben"],seats:{bot_ada:seat},agentSeats:[seat],heard:{},created:at};
    const messages=[{id:"gm_kept",kind:"message",text:"Keep this conversation.",time:at}];
    let resident=await harness.start();
    const call=(method,part,body)=>request(harness.binary.typescript?readJSON(path.join(harness.home,"run/bridge.json")):resident,method,`api/kuvo/groups/${id}${part?"/"+part:""}`,body,{"x-kuvo-internal":"1"},30000);
    const app=(method,part,body)=>request(resident,method,`kuvo/groups${part}`,body,headers,30000);
    const incoming={group,messages,status:"held",moveImport:"move-fixture"};
    let reply=await call("PUT","",incoming);assert.equal(reply.status,200,reply.text);assert.equal(reply.json.data.status,"held");
    assert.deepEqual(reply.json.data.messages,messages);
    assert.equal((await call("PUT","",incoming)).status,409);
    assert.equal((await app("GET","/"+id)).status,404);
    assert.ok(!(await app("GET","")).json.groups.some(each=>each.id===id));
    assert.equal((await app("DELETE","/"+id)).status,409);
    assert.equal((await app("POST","/"+id,{text:"Don't take a turn while held"})).status,409);
    reply=await call("POST","activate",{});assert.equal(reply.status,200,reply.text);assert.equal(reply.json.data.status,"active");
    assert.equal((await app("GET","/"+id)).json.messages[0].text,messages[0].text);
    reply=await call("POST","hold",{});assert.equal(reply.status,200,reply.text);assert.deepEqual(reply.json.data.messages,messages);
    const saved=path.join(harness.home,"groups",id,"group.json"),transcript=path.join(harness.home,"groups",id,"messages.json");
    assert.equal(readJSON(saved).status,"held");
    const before=fs.readFileSync(saved);const original=fs.readFileSync(transcript);
    await harness.stop();write(transcript,"not a readable transcript");resident=await harness.start();
    reply=await call("POST","hold",{});assert.equal(reply.status,503,reply.text);assert.ok(fs.readFileSync(saved).equals(before));
    await harness.stop();write(transcript,original);resident=await harness.start();
    assert.equal((await call("POST","hold",{})).status,200);
    assert.equal((await call("POST","release",{moveImport:"different-move"})).status,404);
    assert.ok(fs.existsSync(saved));
    reply=await call("POST","release",{moveImport:incoming.moveImport});assert.equal(reply.status,200,reply.text);
    assert.ok(!fs.existsSync(saved));assert.ok(fs.existsSync(seatFile),"A move releases the group without deleting a seat on its bot's computer");
    assert.equal((await call("GET","",undefined)).status,404);
  }finally{await harness.close();}
});

test("a migrated bot forgets deleted chats once known, and still remembers the current chat",{timeout:60000,skip},async()=>{
  const harness=await scriptedClaude({});
  try{
    const bot="bot_ada",session="ses_ada",group="grp_current",gone="grp_gone",folder=path.join(harness.home,"bots",bot),at="2026-10-22T08:00:00Z";
    const directory=path.join(folder,"workspace");fs.mkdirSync(directory,{recursive:true});harness.seed(session,{directory});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Ada",created:at,model:{providerID:provider,id:"opus"}}));
    for(const [file,text] of [["session",session],["via","bridge"],["directory",directory],["MEMORY.md",""]])write(path.join(folder,file),text);
    write(path.join(folder,"groups",gone+".md"),"# Gone");
    write(path.join(harness.home,"groups/settings.json"),JSON.stringify({kuvo:1,personalities:{},identityNote:"",askFirst:false,denies:[],timeZone:"Europe/Istanbul",locale:"tr-TR"}));
    write(path.join(harness.home,"groups",group,"group.json"),JSON.stringify({kuvo:1,status:"active",group:{id:group,name:"Current",members:[bot,"bot_other"],seats:{},heard:{},created:at}}));
    write(path.join(harness.home,"groups",group,"messages.json"),JSON.stringify([{kind:"message",id:"gm_hello",text:"Hello",time:at}]));
    const pending=path.join(harness.home,"groups/pending-memory.json");
    write(pending,JSON.stringify({[bot]:[gone],bot_far:["grp_far"]}));
    await harness.start();
    const transcript=path.join(folder,"groups",group+".md"),instructions=path.join(harness.home,"agents/sessions",session,"agent.json");
    await until(()=>{
      if(fs.existsSync(path.join(folder,"groups",gone+".md"))||!fs.existsSync(transcript)||!fs.existsSync(instructions))return false;
      // (Its instructions name the chat and its file; what was said is in its conversation, and only
      // the frozen TypeScript box, whose bots answered from seats, repeats it there.)
      return Object.values(readJSON(instructions).kuvoInstructions??{}).some(text=>typeof text==="string"&&text.includes("Current")&&text.includes(transcript)&&text.includes("Hello")===typescript);
    },()=>"The bot did not catch up with its migrated group memory: "+harness.log(),30000,300);
    assert.deepEqual(readJSON(pending),{bot_far:["grp_far"]});
    assert.match(fs.readFileSync(transcript,"utf8"),/Hello/);
    const localDate=new Intl.DateTimeFormat("tr-TR",{dateStyle:"medium",timeStyle:"short",timeZone:"Europe/Istanbul"}).format(new Date(at));
    assert.ok(fs.readFileSync(transcript,"utf8").includes(localDate),fs.readFileSync(transcript,"utf8"));
    assert.ok(Object.values(readJSON(instructions).kuvoInstructions??{}).some(text=>typeof text==="string"&&text.includes(localDate)));
  }finally{await harness.close();}
});

test("agreed work goes to a remote bot's own conversation and its report returns to the group",{timeout:150000,skip},async t=>{
  const {bench}=await import("./bench.mjs"),{providers}=await import("./acp.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const host=await computer("Work Host"),remote=await computer("Work Remote");
  function bot(here,id,name){
    const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});here.agents.seed(session,{directory:dir,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
    write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  }
  const said=text=>[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}}];
  bot(host,"bot_ada","Ada");
  host.agents.script("For the app, not the chat",said("&Ben: Read the notes\nGO"));
  host.agents.script("Read the notes and do the work",said("Ben will read the notes."));
  const hostRun=host.start(),record=await hostRun.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const setup=await ask("GET","kuvo/setup");assert.equal(setup.status,200,setup.text);
  const invite=await ask("POST","kuvo/computers/add/code",{});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Work host never claimed its setup lease.");
  const joined=await remote.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  bot(remote,"bot_ben","Ben");
  remote.agents.script("[Work from Team",said("Notes read."));
  remote.agents.script("Read the notes and do the work",said("PASS"));
  remote.agents.script("Your turn",said("PASS"));
  const remoteRun=remote.start(),remoteRecord=await remoteRun.ready();
  await until(async()=> (await ask("GET","kuvo/groups/joinable")).json?.bots?.some(bot=>bot.id==="bot_ben"),"Work bot not announced",90000,500);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"Read the notes and do the work. Go ahead."})).status,200);
  let chat;
  await until(async()=>{
    chat=(await ask("GET",route)).json;
    return chat?.messages?.some(message=>message.author==="bot_ben"&&message.report&&message.text==="Notes read.");
  },()=>`No remote work report: ${JSON.stringify(chat)}\n${hostRun.log()}\n${remoteRun.log()}`,85000,400);
  const parts=chat.messages.flatMap(message=>message.tasks??[]);
  assert.ok(parts.some(task=>task.bot==="bot_ben"&&task.state==="done"),JSON.stringify(parts));
  const own=await remote.agents.rows(remoteRecord,"ses_ben");
  assert.ok(own.some(message=>message.type==="user"&&message.text?.includes("[Work from Team")&&message.text.includes("Read the notes")),JSON.stringify(own));
  const work=readJSON(path.join(remote.home,"groups/peer-work.json"));
  assert.ok(Object.values(work).some(part=>part.chat===group&&part.bot==="bot_ben"&&part.done===true));
  assert.equal((await ask("DELETE",route)).status,200);
});

test("a peer report survives refusal of the host transcript and is replayed with the peer offline",{timeout:150000,skip:skip||typescript},async t=>{
  if (process.platform==="win32" || process.getuid?.()===0) return t.skip("Requires an unprivileged Unix account.");

  const {bench}=await import("./bench.mjs"),{providers}=await import("./acp.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const host=await computer("Work Host"),remote=await computer("Work Remote");
  function bot(here,id,name){
    const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});here.agents.seed(session,{directory:dir,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
    write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  }
  const said=text=>[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}}];
  bot(host,"bot_ada","Ada");
  host.agents.script("For the app, not the chat",said("&Ben: Read the notes\nGO"));
  host.agents.script("Read the notes and do the work",said("Ben will read the notes."));
  const hostRun=host.start(),record=await hostRun.ready();
  let ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const setup=await ask("GET","kuvo/setup");assert.equal(setup.status,200,setup.text);
  const invite=await ask("POST","kuvo/computers/add/code",{});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Work host never claimed its setup lease.");
  const joined=await remote.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  bot(remote,"bot_ben","Ben");
  remote.agents.script("[Work from Team",[{until:"report-gate"},...said("Notes read.")]);
  remote.agents.script("Read the notes and do the work",said("PASS"));
  remote.agents.script("Your turn",said("PASS"));
  const remoteRun=remote.start(),remoteRecord=await remoteRun.ready();
  await until(async()=> (await ask("GET","kuvo/groups/joinable")).json?.bots?.some(bot=>bot.id==="bot_ben"),"Work bot not announced",90000,500);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"Read the notes and do the work. Go ahead."})).status,200);
  let chat;
  await until(()=>remote.agents.prompts().some(text=>text.includes("[Work from Team")),"Remote work did not start",85000);
  const folder=path.join(host.home,"groups",group);
  const messages=path.join(folder,"messages.json");
  const before=readJSON(messages);
  const task=before.flatMap(message=>message.tasks??[]).find(task=>task.bot==="bot_ben"&&task.state==="working");
  assert.ok(task,"The work is durable before its report is released.");
  fs.chmodSync(folder,0o500);
  try {
    remote.agents.go("report-gate");
    await until(()=>hostRun.log().includes("Kuvo could not keep group chat "+group),"Releasing the report did not reach the refused host save.",30000);
    assert.equal(readJSON(messages).flatMap(message=>message.tasks??[]).find(part=>part.id===task.id).state,"working");
    const outbox=path.join(remote.home,"run/outbox/sending");
    await until(()=>fs.readdirSync(outbox).every(name=>{
      try { const letter=readJSON(path.join(outbox,name)); return letter.seat?.kind!=="report"||letter.seat?.task!==task.id; }
      catch { return false; }
    }),"The peer did not receive its report receipt.",30000);
    await remoteRun.stop();
    await hostRun.stop();
  } finally {
    fs.chmodSync(folder,0o700);
  }
  const restarted=host.start(),restartedRecord=await restarted.ready();
  ask=(method,route,body)=>request(restartedRecord,method,route,body,headers,30000);
  await until(async()=>{
    chat=(await ask("GET",route)).json;
    return chat?.messages?.some(message=>message.author==="bot_ben"&&message.report&&message.text==="Notes read.");
  },()=>`No remote work report: ${JSON.stringify(chat)}\n${hostRun.log()}\n${remoteRun.log()}`,18000,400);
  const parts=chat.messages.flatMap(message=>message.tasks??[]);
  assert.ok(parts.some(task=>task.bot==="bot_ben"&&task.state==="done"),JSON.stringify(parts));
  assert.equal(chat.messages.filter(message=>message.report===task.id).length,1);
  const work=readJSON(path.join(remote.home,"groups/peer-work.json"));
  assert.ok(Object.values(work).some(part=>part.chat===group&&part.bot==="bot_ben"&&part.done===true));
  assert.equal((await ask("DELETE",route)).status,200);
});

test("a group moves between computers with its Work Queue still listed, while the seats stay with their bots", {timeout:180000,skip},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const source=await computer("Source"),target=await computer("Target");
  const srcProcess=source.start(),src=await srcProcess.ready();
  const ask=(record,method,route,body)=>request(record,method,route,body,{...headers,"x-kuvo-from":"app"},30000);
  const setup=await ask(src,"GET","kuvo/setup");
  const invite=await ask(src,"POST","kuvo/computers/add/code",{});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Source never claimed its relay lease.");
  const joined=await target.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  for(const [id,name] of [["bot_ada","Ada"],["bot_ben","Ben"]]){
    const folder=path.join(target.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});target.agents.seed(session,{directory:dir,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,content] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),content);
  }
  write(path.join(target.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  target.agents.script("Everything said in",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}}}]);
  const destProcess=target.start(),dest=await destProcess.ready();
  const targetKey=(await ask(dest,"GET","kuvo/setup")).json.you.key;
  const log=()=>srcProcess.log()+"\n"+destProcess.log();
  await until(async()=>((await ask(src,"GET","kuvo/groups/joinable")).json?.bots??[]).length===2,log,60000,300);
  const made=await ask(src,"POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});
  assert.equal(made.status,201,made.text);
  const id=made.json.group.id,route="kuvo/groups/"+id;
  const file=path.join(source.home,"groups",id,"group.json");
  assert.equal((await ask(src,"POST",route,{text:"Please PASS."})).status,200);
  await until(async()=>{
    const chat=(await ask(src,"GET",route)).json;
    return chat?.discussing===false&&Object.keys(readJSON(file).group.heard).length===2&&(!typescript||Object.keys(readJSON(file).group.seats).length===2);
  },log,60000,300);
  const before=(await ask(src,"GET",route)).json.messages;
  const seats=readJSON(file).group.seats;
  const seatHistory = {};
  for(const [bot,seat] of Object.entries(seats)){
    seatHistory[bot]=(await target.agents.rows(dest,seat)).filter(row=>row.type==="user"||row.type==="assistant");
    assert.equal(seatHistory[bot].length,2);
  }
  for(const bot of typescript ? [] : ["bot_ada","bot_ben"]){
    const rows=await target.agents.rows(dest,"ses_"+bot.slice(4));
    assert.ok(rows.some(row=>row.type==="user"&&row.text?.includes("Please PASS.")),JSON.stringify(rows));
  }
  const queued=await ask(src,"POST","kuvo/work-queue/items",{owner:id,title:"Read the notes",operation:"group-move-queue"});
  assert.equal(queued.status,200,queued.text);
  const item=queued.json.item.id;
  const memoryFolder=path.join(target.home,"bots/bot_ada/groups");
  await until(()=>fs.existsSync(memoryFolder)&&fs.readdirSync(memoryFolder).some(file=>file.endsWith("-"+id+".md")),log,30000,300);
  const places=await until(async()=>{
    const reply=await ask(src,"GET","kuvo/moves/places?kind=group&id="+id);
    assert.equal(reply.status,200,reply.text);
    return reply.json.places.find(place=>place.key===targetKey&&place.ok);
  },log,20000,300);
  assert.match(places.confirm.message,/Its bots stay where they are/);
  const begun=await ask(src,"POST","kuvo/moves",{kind:"group",id,to:targetKey,receipt:true});
  assert.equal(begun.status,202,begun.text);
  const movement=begun.json.move.id;
  const result=await until(async()=>{
    const response=await ask(src,"GET","kuvo/moves/receipt?id="+movement);
    return ["done","failed"].includes(response.json?.state)&&response.json;
  },log,60000,300);
  assert.equal(result.state,"done",JSON.stringify(result));
  await until(()=>!fs.existsSync(file),log,20000,300);
  const after=await ask(dest,"GET",route);
  assert.equal(after.status,200,after.text);
  assert.deepEqual(after.json.messages,before);
  const record=readJSON(path.join(target.home,"groups",id,"group.json"));
  assert.deepEqual(record.group.seats,seats);
  for(const seat of Object.values(seats)){
    assert.ok(fs.existsSync(path.join(target.home,"agents/sessions",seat,"session.json")));
  }
  if(typescript){
    const queue=readJSON(path.join(target.home,"run/work-queue/queues",id+".json"));
    assert.ok(queue.items.some(row=>row.id===item&&row.owner===id));
  }else{
    // (The main keeps the Work Queue, #5340: the group's items stay on Source, and Target lists them from its copy.)
    const queue=readJSON(path.join(source.home,"run/work-queue/queues",id+".json"));
    assert.ok(queue.items.some(row=>row.id===item&&row.owner===id));
    await until(async()=>(await ask(dest,"GET","kuvo/work-queue/items/"+item)).json?.item?.owner===id,log,30000,300);
  }
  target.agents.script('New in "Team"',[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}}}]);
  assert.equal((await ask(dest,"POST",route,{text:"Also PASS."})).status,200);
  await until(async()=>((await ask(dest,"GET",route)).json?.discussing===false),log,40000,300);
  const continued=(await ask(dest,"GET",route)).json;
  assert.deepEqual(continued.messages.map(row=>row.text),["Please PASS.","Also PASS."]);
  await until(()=>fs.existsSync(path.join(memoryFolder,id+".md"))&&fs.readFileSync(path.join(memoryFolder,id+".md"),"utf8").includes("Also PASS."),log,30000,300);
  await t.test("a bot remembers the moved chat once, from its new host", {
    skip:boxBinary().typescript?"Reference bug: the old host's peer recap survives the move, so the bot receives two Team recaps.":false,
  },async()=>{
    await until(()=>{
      const botOwn=readJSON(path.join(target.home,"agents/sessions/ses_ada/agent.json"));
      const recaps=Object.values(botOwn.kuvoInstructions??{}).filter(text=>typeof text==="string").reduce((count,text)=>count+(text.match(/^- "Team"/gm)??[]).length,0);
      return recaps===1&&fs.readdirSync(memoryFolder).filter(file=>file.endsWith(id+".md")).length===1;
    },log,30000,300);
  });
  await t.test("the same seat conversations and private turn history survive the change of host", {
    skip:boxBinary().typescript?"Reference bug: seatBoxes is not rebased; two fresh seats replace the originals, leaving both old transcripts orphaned on the destination.":"Bots answer groups in their own conversations now: no seats (#5242).",
  },async()=>{
    const newGroup=readJSON(path.join(target.home,"groups",id,"group.json")).group;
    assert.deepEqual(newGroup.seats,seats);
    assert.equal(newGroup.seatBoxes,undefined);
    for(const [bot,seat] of Object.entries(seats)){
      const rows=(await target.agents.rows(dest,seat)).filter(row=>row.type==="user"||row.type==="assistant");
      assert.equal(rows.length,seatHistory[bot].length+2);
      assert.deepEqual(rows.slice(0,seatHistory[bot].length),seatHistory[bot]);
    }
    const allSeats=fs.readdirSync(path.join(target.home,"agents/sessions")).filter(session=>{
      const saved=path.join(target.home,"agents/sessions",session,"session.json");
      return fs.existsSync(saved)&&readJSON(saved).metadata?.kuvo?.seat?.group===id;
    });
    assert.deepEqual(allSeats.sort(),Object.values(seats).sort());
  });
});

test("a group says why a bot whose coding agent is signed out can't answer",{timeout:90000,skip},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Signed out");
  for(const [id,name] of [["bot_ada","Ada"],["bot_ben","Ben"]]){
    const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
    fs.mkdirSync(dir,{recursive:true});here.agents.seed(session,{directory:dir,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
    for(const [file,content] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),content);
  }
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  fs.unlinkSync(path.join(here.agents.root,".grok/auth.json"));
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});
  assert.equal(made.status,201,made.text);
  const id=made.json.group.id,route="kuvo/groups/"+id;
  assert.equal((await ask("POST",route,{text:"Anyone there?"})).status,200);
  const after=await until(async()=>{
    const chat=(await ask("GET",route)).json;
    return chat?.discussing===false&&chat;
  },()=>resident.log(),30000,300);
  assert.match(after.messages[1]?.text??"", typescript
    ? /^Ada couldn’t answer: acp-test needs a sign-in(?: on this machine)?: sign in to Grok in Settings › Accounts, or choose another model\.$/
    : SIGNED_OUT);
  assert.deepEqual(readJSON(path.join(here.home,"groups",id,"group.json")).group.seats,{});
});

test("a peer finishes already accepted group work after restart without waiting for the host",{timeout:90000,skip},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const host=await computer("Work Host"),target=await computer("Work Restart");
  const hostRun=host.start(),hostRecord=await hostRun.ready();
  const ask=(method,route,body)=>request(hostRecord,method,route,body,headers,30000);
  const setup=await ask("GET","kuvo/setup");
  const invite=await ask("POST","kuvo/computers/add/code",{});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Work host never claimed its setup lease.");
  const joined=await target.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  await hostRun.stop();
  const bot="bot_ben",session="ses_ben",task="gt_recoveredwork",prompt="msg_recoveredwork";
  const folder=path.join(target.home,"bots",bot),dir=path.join(folder,"workspace");
  fs.mkdirSync(dir,{recursive:true});
  target.agents.seed(session,{directory:dir,title:"Ben",messages:[
    {type:"user",id:prompt,text:"[Work from Team] Read the notes.",time:{created:1}},
    {type:"assistant",id:"msg_recoveredanswer",content:[{type:"text",text:"Notes read."}],time:{created:2,completed:3}},
    {type:"idle",id:"msg_recoveredidle",outcome:"done",time:{created:4}},
  ]});
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Ben",model:{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
  for(const [file,content] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),content);
  write(path.join(target.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  const journal=path.join(target.home,"groups/peer-work.json"),unreached="gt_worknotgiven";
  const given={host:setup.json.you.key,chat:"grp_recoveryfixture",wrapUp:"gm_wrapfixture",bot,started:new Date().toISOString()};
  write(journal,JSON.stringify({[task]:{...given,prompt,sent:true},[unreached]:{...given,sent:false}}));
  const resident=target.start();await resident.ready();
  const recovered=await until(()=>{
    const record=readJSON(journal)[task];
    return record?.done===true&&record;
  },()=>resident.log(),15000,300);
  assert.equal(recovered.result.ok,true,JSON.stringify(recovered));
  assert.equal(recovered.result.text,"Notes read.");
  const missed=await until(()=>{
    const record=readJSON(journal)[unreached];
    return record?.done===true&&record;
  },()=>resident.log(),15000,300);
  assert.deepEqual(missed.result,{ok:false,why:"Kuvo Code stopped before it reached the bot"});
  assert.equal(target.agents.prompts().length,0,"Recovering a report must not run the work a second time.");
});

test("a group names a bot sitting out while its computer needs an update",{timeout:90000,skip},async t=>{
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {seedPeerSetup}=await import("./peer-fixture.mjs");
  const {computer,relay}=await bench(t,{agents:true,presenceEvents:true});
  const here=await computer("Host");
  const {member,save}=seedPeerSetup(here.home,relay.url);
  const now=Date.now(),at=new Date(now).toISOString();
  save("run/peer-agents.json",{[member.key]:{at:now,heard:now,kind:member.kind,features:["moves"],list:[{session:"ses_ben",id:"bot_ben",kind:"bot",name:"Ben"}]}});
  save("run/peer-reach.json",{[member.key]:now});
  save("run/peer-reach-checked.json",{[member.key]:now});
  const bot="bot_ada",session="ses_ada",group="grp_oldpeer";
  const folder=path.join(here.home,"bots",bot),dir=path.join(folder,"workspace");
  fs.mkdirSync(dir,{recursive:true});here.agents.seed(session,{directory:dir,title:"Ada"});
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id:bot,name:"Ada",model:{providerID:providers.grok,id:"acp-test"},created:at}));
  for(const [file,content] of [["session",session],[ "via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),content);
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  const chat={id:group,name:"Team",members:["bot_ben",bot],seats:{},heard:{},created:at};
  write(path.join(here.home,"groups",group,"group.json"),JSON.stringify({kuvo:1,status:"active",group:chat}));
  write(path.join(here.home,"groups",group,"messages.json"),"[]");
  here.agents.script("Everything said in",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}}}]);
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const route="kuvo/groups/"+group;
  await until(async()=>{
    const known=await ask("GET","kuvo/groups");
    return known.json?.groups?.some(row=>row.id===group&&row.members?.some(member=>member.id==="bot_ben"&&member.name==="Ben"));
  },()=>resident.log(),20000,300);
  const joinable=await ask("GET","kuvo/groups/joinable");
  assert.ok(!joinable.json.bots.some(row=>row.id==="bot_ben"));
  assert.equal((await ask("POST",route,{text:"Anyone?"})).status,200);
  const done=await until(async()=>{
    const response=await ask("GET",route);
    return response.json?.discussing===false&&response.json;
  },()=>resident.log(),30000,300);
  assert.deepEqual(done.messages.filter(row=>row.kind==="note").map(row=>row.text),[`Ben is on ${member.name}, which needs an update to take part.`]);
  assert.deepEqual(Object.keys(readJSON(path.join(here.home,"groups",group,"group.json")).group.seats),typescript?[bot]:[]);
});

// Two computers joined as a real setup joins them: the group and one bot on Host, a bot on Remote.
async function twoComputers(t, host, remote) {
  const {bench}=await import("./bench.mjs");
  const {computer,leases}=await bench(t,{agents:true,presenceEvents:true});
  const here=await computer("Host"),there=await computer("Remote");
  await host(here);
  const hostRun=here.start(),hostRecord=await hostRun.ready();
  const ask=(method,route,body)=>request(hostRecord,method,route,body,headers,30000);
  const setup=await ask("GET","kuvo/setup");assert.equal(setup.status,200,setup.text);
  const invite=await ask("POST","kuvo/computers/add/code",{});assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),"Host never claimed its relay lease.");
  const joined=await there.join(invite.json.code);assert.equal(joined.code,0,joined.log);
  await remote(there);
  const remoteRun=there.start(),remoteRecord=await remoteRun.ready();
  const log=()=>hostRun.log()+"\n"+remoteRun.log();
  await until(async()=>(await ask("GET","kuvo/groups/joinable")).json?.bots?.some(bot=>bot.id==="bot_ben"),()=>"The remote bot was never joinable. "+log(),90000,500);
  return {here,there,ask,hostRun,remoteRun,hostRecord,remoteRecord,log};
}

async function seedBot(here,id,name,{model,messages,thread}={}){
  const {providers}=await import("./acp.mjs");
  const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
  fs.mkdirSync(dir,{recursive:true});
  here.agents.seed(session,{directory:dir,title:name,messages,state:thread&&{acpSession:thread}});
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:model??{providerID:providers.grok,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
  for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
}

const says=text=>[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}}];

// #5242: what a bot agreed in its own conversation is what it brings to the group, and what it
// says there is in its own conversation at once.
test("a bot on another computer answers its group from its own conversation, with what only that conversation knows",{timeout:180000,skip:ownOnly},async t=>{
  const plan="The plan has seven parts, and I promised to bring it here.";
  const {there,ask,remoteRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
    here.agents.script("What is the VPS plan",says("PASS"));
  },async there=>{
    await seedBot(there,"bot_ben","Ben",{thread:"acp-ben-own",messages:[
      {type:"user",text:"The VPS plan has seven parts. Bring it to the group."},
      {type:"assistant",content:[{type:"text",text:"I'll bring it."}],time:{created:2,completed:3}},
    ]});
    // Only Ben's own agent conversation knows the plan; any other conversation of its agent doesn't.
    there.agents.know("acp-ben-own",plan);
    there.agents.script("What is the VPS plan",[{knows:"I don't know of a plan."}]);
  });
  const made=await ask("POST","kuvo/groups",{name:"VPS Setup",members:["bot_ben","bot_ada"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"What is the VPS plan?"})).status,200);
  const chat=await until(async()=>{
    const chat=(await ask("GET",route)).json;
    return chat?.discussing===false&&chat.messages.some(message=>message.author==="bot_ben")&&chat;
  },()=>"Ben never answered. "+log(),90000,300);
  assert.deepEqual(chat.messages.filter(message=>message.kind==="note"),[]);
  assert.equal(chat.messages.find(message=>message.author==="bot_ben").text,plan);
  // Its own conversation has the group's message, as a card titled with the group, and its answer.
  const rows=await there.agents.rows(remoteRecord,"ses_ben");
  const asked=rows.findIndex(row=>row.type==="user"&&row.text?.startsWith('[Group chat "VPS Setup"')&&row.text.includes("What is the VPS plan?"));
  assert.ok(asked>0,JSON.stringify(rows));
  assert.equal(rows[asked].metadata?.kuvo?.news?.[0]?.title,"VPS Setup",JSON.stringify(rows[asked]));
  assert.ok(rows.slice(asked+1).some(row=>row.type==="assistant"&&row.content?.some(block=>block.type==="text"&&block.text===plan)),JSON.stringify(rows));
  // No other conversation was made for it.
  const saved=id=>path.join(there.home,"agents/sessions",id,"session.json");
  const sessions=fs.readdirSync(path.join(there.home,"agents/sessions")).filter(id=>fs.existsSync(saved(id)));
  assert.deepEqual(sessions.filter(id=>readJSON(saved(id)).metadata?.kuvo?.seat),[]);
  assert.equal((await ask("DELETE",route)).status,200);
});

// A remote bot may finish while the computer hosting its group is stopped. The
// host must reattach to that exact turn, including an answer already in the peer's journal.
test("a confirmed remote group turn survives the host's crash and is posted once",{
  timeout:90000,skip:ownOnly||process.platform==="win32"
},async t=>{
  const words="What comes after the crash?";
  const answer="The journal keeps our answer.";
  const {here,there,ask,hostRun,remoteRun,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
    here.agents.script(words,says("PASS"));
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script(words,[{until:"release-group-answer"},...says(answer)]);
  });
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ben","bot_ada"]});
  assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route="kuvo/groups/"+group;
  assert.equal((await ask("POST",route,{text:words})).status,200);
  await until(()=>there.agents.prompts().some(prompt=>prompt.includes(words)),()=> "Ben never received the turn. "+log(),20000,100);
  const recordFile=path.join(here.home,"groups",group,"group.json");
  const before=readJSON(recordFile),turn=before.remoteTurning?.turn;
  assert.ok(turn?.id,"The confirmed send must have kept the remote turn ID before asking.");
  assert.equal(turn.recoverable,true,"Both computers support durable remote turns.");
  hostRun.child.kill("SIGKILL");
  assert.equal((await hostRun.exited).signal,"SIGKILL");
  there.agents.go("release-group-answer");
  const journal=path.join(there.home,"groups/peer-turns.json");
  await until(()=>fs.existsSync(journal)&&readJSON(journal)[turn.id]?.result?.text===answer,()=> "The remote answer wasn't kept. "+log(),20000,100);
  // Same disk image as a long outage: the peer must not expire an answer
  // whose hosting computer never settled it.
  remoteRun.child.kill("SIGKILL");
  await remoteRun.exited;
  const peerTurns=readJSON(journal),old=Date.now()-2*24*60*60*1000;
  assert.equal(peerTurns[turn.id].recoverable,true);
  assert.notEqual(peerTurns[turn.id].settled,true);
  peerTurns[turn.id].at=old;
  peerTurns[turn.id].ended=old;
  write(journal,JSON.stringify(peerTurns));
  const remoteRestart=there.start(),remoteAfter=await remoteRestart.ready();
  const restart=here.start(),record=await restart.ready();
  const get=()=>request(record,"GET",route,undefined,headers,30000);
  const kept=await until(async()=>{
    const read=await get();
    return read.json?.messages?.some(message=>message.text===answer)&&read.json;
  },()=> "The restarted host never recovered the answer. "+log()+"\n"+remoteRestart.log()+"\n"+restart.log(),35000,100);
  assert.deepEqual(kept.messages.map(message=>[message.author??null,message.text]),[[null,words],["bot_ben",answer]]);
  assert.equal(there.agents.prompts().filter(prompt=>prompt.includes(words)).length,1);
  await until(()=>!readJSON(recordFile).remoteTurning,"The answer was shown before its pending turn could retire.",5000,100);
  const posted=await until(async()=>{
    const rows=await there.agents.rows(remoteAfter,"ses_ben");
    return rows.find(row=>row.type==="assistant"&&row.content?.some(block=>block.text===answer))?.metadata?.kuvo?.posted;
  },"The recovered answer was not marked as posted in Ben's conversation.",10000,100);
  assert.deepEqual(posted,{group,title:"Team"});
  restart.child.kill("SIGKILL");
  await restart.exited;
  // Recreate the cut immediately after the durable transcript append but
  // before the host could retire its pending request. Recovery must use the
  // already-posted turn ID instead of asking for another answer.
  write(recordFile,JSON.stringify(before));
  const again=here.start(),againRecord=await again.ready();
  const read=await request(againRecord,"GET",route,undefined,headers,30000);
  assert.equal(read.status,200,read.text);
  await until(()=>!readJSON(recordFile).remoteTurning,"The already posted turn was not retired.",5000,100);
  assert.deepEqual(read.json.messages.map(message=>[message.author??null,message.text]),[[null,words],["bot_ben",answer]]);
  assert.equal(there.agents.prompts().filter(prompt=>prompt.includes(words)).length,1);
});

// Stop is an obligation, even if the computer owning the group died after
// keeping its decision and before sending any cancellation. Stop arriving before
// its Turn must leave a durable tombstone, not start a delayed prompt.
test("a stopped remote group turn cannot be dispatched after either computer restarts",{
  timeout:120000,skip:ownOnly||process.platform==="win32"
},async t=>{
  const text="Never start this delayed turn.";
  const {here,there,ask,hostRun,remoteRun,remoteRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script(text,says("It should never run."));
  });
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ben","bot_ada"]});
  assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route="kuvo/groups/"+group;
  const peer=await request(remoteRecord,"GET","kuvo/setup",undefined,headers,30000);
  assert.equal(peer.status,200,peer.text);
  const id="trn_delayedgroupstop",time=new Date().toISOString(),message="gm_stopfixture";
  const recordFile=path.join(here.home,"groups",group,"group.json");
  hostRun.child.kill("SIGKILL");await hostRun.exited;
  const prior={...readJSON(recordFile),talking:true,remoteTurning:{
    peer:peer.json.you.key,sent:Date.now(),heard:message,stopping:true,
    turn:{id,bot:"bot_ben",kind:"turn",text,card:text,recoverable:true,
      chat:{id:group,name:"Team",members:[{id:"bot_ben",name:"Ben",job:""},{id:"bot_ada",name:"Ada",job:""}],lead:"bot_ben"}}
  }};
  write(recordFile,JSON.stringify(prior));
  write(path.join(here.home,"groups",group,"messages.json"),JSON.stringify([{id:message,kind:"message",text,time}]));
  const restartedHost=here.start();await restartedHost.ready();
  const journal=path.join(there.home,"groups/peer-turns.json");
  await until(()=>fs.existsSync(journal)&&readJSON(journal)[id]?.settled===true,
    ()=>"The pending Stop was never acknowledged by the peer. "+log()+restartedHost.log(),85000,100);
  assert.equal(readJSON(journal)[id].stop_requested,true);
  assert.equal(there.agents.prompts().filter(prompt=>prompt.includes(text)).length,0);
  await until(()=>!readJSON(recordFile).remoteTurning&&
    !fs.existsSync(path.join(here.home,"run/outbox/sending","stop-"+id+".json")),"Stop was not retired.",10000,100);

  // Simulate the other end of an interrupted, reordered exchange: a delayed
  // Turn for the same ID is followed on the restarted host, after the restarted
  // peer has already confirmed its cancellation.
  restartedHost.child.kill("SIGKILL");await restartedHost.exited;
  remoteRun.child.kill("SIGKILL");await remoteRun.exited;
  delete prior.remoteTurning.stopping;
  write(recordFile,JSON.stringify(prior));
  const restartedPeer=there.start();await restartedPeer.ready();
  const delayedHost=here.start(),record=await delayedHost.ready();
  const final=await until(async()=>{
    const read=await request(record,"GET",route,undefined,headers,30000);
    return read.json?.messages?.some(row=>row.kind==="note"&&row.text.includes("it was stopped"))&&read.json;
  },()=> "The delayed turn was not recognized as stopped. "+restartedPeer.log()+delayedHost.log(),35000,100);
  assert.equal(final.messages.length,2);
  assert.equal(final.messages[0].text,text);
  assert.equal(there.agents.prompts().filter(prompt=>prompt.includes(text)).length,0);
});

// A PASS has no answer row to prove it was handled. Its saved settlement
// must be replayed as a receipt, not as a new turn. A different interrupted
// request may have a bot reset before retry; it must never enter the new chat.
test("group recovery settles a silent turn and refuses an interrupted turn from an old bot session",{
  timeout:90000,skip:ownOnly||process.platform==="win32"
},async t=>{
  const text="Do not send this prompt again.";
  const {here,there,ask,hostRun,remoteRun,remoteRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script(text,says("It should never run."));
  });
  const owner=await ask("GET","kuvo/setup");
  const peer=await request(remoteRecord,"GET","kuvo/setup",undefined,headers,30000);
  assert.equal(owner.status,200,owner.text);
  assert.equal(peer.status,200,peer.text);
  const groups=[];
  for(const name of ["Silent","Reset","Absent"]){
    const made=await ask("POST","kuvo/groups",{name,members:["bot_ben","bot_ada"]});
    assert.equal(made.status,201,made.text);
    groups.push({id:made.json.group.id,name});
  }
  hostRun.child.kill("SIGKILL");await hostRun.exited;
  remoteRun.child.kill("SIGKILL");await remoteRun.exited;
  const time=new Date().toISOString(),sent=Date.now();
  const silent="trn_silentsettlement",reset="trn_resetconversation",absent="trn_deletedbeforearrival";
  for(const [i,group] of groups.entries()){
    const recordFile=path.join(here.home,"groups",group.id,"group.json");
    const message="gm_"+i;
    const pending={peer:peer.json.you.key,sent,heard:message,
      turn:{id:[silent,reset,absent][i],bot:i===2?"bot_missing":"bot_ben",kind:"turn",text,card:text,recoverable:true,
        chat:{id:group.id,name:group.name,members:[{id:"bot_ben",name:"Ben",job:""},{id:"bot_ada",name:"Ada",job:""}],lead:"bot_ben"}}};
    if(i===0) pending.settlement={kind:"finished"};
    write(recordFile,JSON.stringify({...readJSON(recordFile),talking:true,remoteTurning:pending}));
    write(path.join(here.home,"groups",group.id,"messages.json"),JSON.stringify([{id:message,kind:"message",text,time}]));
  }
  const journal=path.join(there.home,"groups/peer-turns.json");
  // The first result can already have been settled and aged out. The second
  // is a reservation from a conversation that no longer belongs to this bot.
  write(journal,JSON.stringify({[reset]:{host:owner.json.you.key,at:sent,bot:"bot_ben",session:"ses_old_ben",
    prompt:"msg_old_ben_group",sent,recoverable:true}}));
  const restartedPeer=there.start();await restartedPeer.ready();
  const restartedHost=here.start(),record=await restartedHost.ready();
  const get=group=>request(record,"GET","kuvo/groups/"+group.id,undefined,headers,30000);
  const final=await until(async()=>{
    const read=await get(groups[1]);
    return read.json?.messages?.some(row=>row.kind==="note"&&row.text.includes("conversation changed"))&&read.json;
  },()=> "The old session wasn't refused. "+log()+restartedPeer.log()+restartedHost.log(),35000,100);
  assert.equal(final.messages.length,2);
  const absentChat=await until(async()=>{
    const read=await get(groups[2]);
    return read.json?.messages?.some(row=>row.kind==="note"&&row.text.includes("doesn’t live on this computer"))&&read.json;
  },()=> "A deleted bot was not refused. "+restartedPeer.log()+restartedHost.log(),35000,100);
  assert.equal(absentChat.messages.length,2);
  await until(()=>groups.every(group=>!readJSON(path.join(here.home,"groups",group.id,"group.json")).remoteTurning)
    &&![silent,reset,absent].some(id=>fs.existsSync(path.join(here.home,"run/outbox/sending","settled-"+id+".json"))),
    "The terminal settlements weren't retired.",35000,100);
  const quiet=await get(groups[0]);assert.equal(quiet.status,200,quiet.text);
  assert.deepEqual(quiet.json.messages.map(row=>row.text),[text]);
  assert.equal(there.agents.prompts().filter(prompt=>prompt.includes(text)).length,0);
  assert.equal(readJSON(journal)[silent],undefined,"A silent settlement must not recreate a turn.");
  assert.equal(readJSON(journal)[reset].settled,true);
  assert.equal(readJSON(journal)[absent].recoverable,true,"A terminal failure before reservation must retain its result until settlement too.");
  assert.equal(readJSON(journal)[absent].settled,true);
});

// #5243: the model a bot's chat shows is the one it answers its groups on.
test("a bot whose kept model is gone answers its group on its conversation's model",{timeout:180000,skip:ownOnly},async t=>{
  const gone={providerID:"github-copilot",id:"gpt-6.1-sol"};
  const {there,ask,remoteRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada",{model:gone});
    here.agents.script("Who can hear me",says("Ada here."));
    here.agents.script('New in "Team"',says("PASS"));
  },async there=>{
    await seedBot(there,"bot_ben","Ben",{model:gone});
    there.agents.script("Who can hear me",says("Ben here."));
    there.agents.script('New in "Team"',says("PASS"));
  });
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ben","bot_ada"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"Who can hear me?"})).status,200);
  const chat=await until(async()=>{
    const chat=(await ask("GET",route)).json;
    return chat?.discussing===false&&chat;
  },()=>"The chat never settled. "+log(),90000,300);
  assert.deepEqual(chat.messages.map(message=>[message.author??null,message.text]),[[null,"Who can hear me?"],["bot_ben","Ben here."],["bot_ada","Ada here."]]);
  const rows=await there.agents.rows(remoteRecord,"ses_ben");
  const answer=rows.find(row=>row.type==="assistant"&&row.content?.some(block=>block.text==="Ben here."));
  assert.equal(answer?.model?.id,"acp-test",JSON.stringify(answer));
  assert.equal((await ask("DELETE",route)).status,200);
});

// A busy bot answers after its own task, and the group says so; Stop takes the group's message back
// from its conversation on the other computer, before it's read.
test("a bot busy with its own task shows busy in its group, and Stop takes the group's message back",{timeout:180000,skip:ownOnly},async t=>{
  const {there,ask,remoteRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
    here.agents.script("Is anyone free",says("PASS"));
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script("Is anyone free",says("Ben here."));
  });
  await there.agents.holdTurn("ses_ben");
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ben","bot_ada"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  assert.equal((await ask("POST",route,{text:"Is anyone free?"})).status,200);
  const waiting=async()=>{
    const queue=await request(remoteRecord,"GET","kuvo/sessions/ses_ben/queue?items=1",undefined,headers,30000);
    assert.equal(queue.status,200,queue.text);
    return JSON.stringify(queue.json).includes("Is anyone free?");
  };
  await until(async()=>{
    const chat=(await ask("GET",route)).json;
    return chat?.speaking==="bot_ben"&&chat.busy===true&&await waiting();
  },()=>"The group never showed Ben busy. "+log(),60000,300);
  assert.equal((await ask("POST",route+"/stop",{})).status,200);
  await until(async()=>!(await waiting()),()=>"The group's message stayed in Ben's line. "+log(),30000,300);
  await there.agents.finishTurn("ses_ben");
  const rows=await there.agents.rows(remoteRecord,"ses_ben");
  assert.ok(!rows.some(row=>row.type==="user"&&row.text?.includes("Is anyone free?")),JSON.stringify(rows));
  const chat=(await ask("GET",route)).json;
  assert.equal(chat.busy,undefined);
  assert.deepEqual(chat.messages.map(message=>message.text),["Is anyone free?"]);
  assert.equal((await ask("DELETE",route)).status,200);
});

// Seats from before are retired as each bot next speaks; a bot's own conversation never is, even
// named as one.
test("a bot's next turn retires its old seat but never its own conversation",{timeout:90000,skip:ownOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Seats");
  await seedBot(here,"bot_ada","Ada");
  await seedBot(here,"bot_ben","Ben");
  const group="grp_oldseats",at=new Date().toISOString();
  here.agents.seed("ses_oldseat",{directory:here.home,title:"Ben in Team",metadata:{kuvo:{seat:{group,bot:"bot_ben"}}}});
  // (Ada's record names her own conversation as her seat: it must stay.)
  write(path.join(here.home,"groups",group,"group.json"),JSON.stringify({kuvo:1,status:"active",group:{id:group,name:"Team",members:["bot_ada","bot_ben"],seats:{bot_ada:"ses_ada",bot_ben:"ses_oldseat"},agentSeats:["ses_ada","ses_oldseat"],heard:{},created:at}}));
  write(path.join(here.home,"groups",group,"messages.json"),"[]");
  here.agents.script("Still there",says("PASS"));
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const route="kuvo/groups/"+group;
  await until(async()=>(await ask("GET",route)).status===200,()=>resident.log(),20000,300);
  assert.equal((await ask("POST",route,{text:"Still there?"})).status,200);
  await until(async()=>(await ask("GET",route)).json?.discussing===false,()=>resident.log(),30000,300);
  const saved=id=>path.join(here.home,"agents/sessions",id,"session.json");
  await until(()=>!fs.existsSync(saved("ses_oldseat")),()=>"The old seat stayed. "+resident.log(),20000,300);
  assert.ok(fs.existsSync(saved("ses_ada")),"Ada's own conversation is kept");
  const kept=readJSON(path.join(here.home,"groups",group,"group.json")).group;
  assert.deepEqual(kept.seats,{});
  assert.deepEqual(kept.agentSeats,[]);
  const rows=await here.agents.rows(record,"ses_ada");
  assert.ok(rows.some(row=>row.type==="user"&&row.text?.includes("Everything said in \"Team\" so far")),JSON.stringify(rows));
});

// Until its bot's next turn retires it, an earlier release's seat is refused, at the one gate every
// agent tool passes, what only a conversation of its own does; other tools still answer it.
test("an old seat is refused messages, sessions, wake-ups and notices at one gate",{timeout:60000,skip:ownOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Seat gate");
  await seedBot(here,"bot_ben","Ben");
  here.agents.seed("ses_oldseat",{directory:here.home,title:"Ben in Team",metadata:{kuvo:{seat:{group:"grp_gate",bot:"bot_ben"}}}});
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const tool=(name,args)=>ask("POST","kuvo/agent-tools",{session:"ses_oldseat",name,arguments:args});
  const talk="Not from a group chat: talk it through here; the work is handed out after the wrap-up.";
  const meet="Not from a group chat: a chat can meet on a schedule instead (its editor's Meets on a Schedule).";
  for (const [name,args,text] of [
    ["send_message",{to:"Ben",text:"Hi."},talk],
    ["start_session",{task:"Hi."},talk],
    ["schedule_wake_up",{when:"in 1 hour",note:"Check."},meet],
    ["list_wake_ups",{},meet],
    ["notify_user",{text:"Look at this."},"In a group chat, say it in the chat: the user reads it there."],
  ]) {
    const refused=await tool(name,args);
    assert.equal(refused.status,200,refused.text);
    // (A refused send_message also says so in its sendResult.)
    assert.equal(refused.json?.text,text,name);
    assert.equal(refused.json?.isError,true,name);
  }
  const listed=await tool("list_agents",{});
  assert.equal(listed.status,200,listed.text);
  assert.notEqual(listed.json?.isError,true,listed.text);
});

// A turn under way when Kuvo stopped is followed in the bot's own conversation as it starts again:
// never asked a second time.
test("a bot's group answer given while Kuvo was stopped is posted as it starts, not asked again",{timeout:90000,skip:ownOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Restart");
  const group="grp_restarted",at=new Date().toISOString(),prompt="msg_groupturnkept";
  await seedBot(here,"bot_ada","Ada",{messages:[
    {type:"user",id:prompt,text:'[Group chat "Team", with the user, Ben and you. You lead it.]\n\nWhat now?',time:{created:1}},
    {type:"assistant",id:"msg_groupanswerkept",content:[{type:"text",text:"We ship on Friday."}],time:{created:2,completed:3}},
    {type:"idle",id:"msg_groupidlekept",outcome:"succeeded",time:{created:4}},
  ]});
  await seedBot(here,"bot_ben","Ben");
  write(path.join(here.home,"groups",group,"group.json"),JSON.stringify({kuvo:1,status:"active",talking:true,turning:{bot:"bot_ada",seat:"ses_ada",agents:true,prompt,sent:1},group:{id:group,name:"Team",members:["bot_ada","bot_ben"],seats:{},heard:{bot_ada:"gm_whatnow"},created:at}}));
  write(path.join(here.home,"groups",group,"messages.json"),JSON.stringify([{kind:"message",id:"gm_whatnow",text:"What now?",time:at}]));
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const chat=await until(async()=>{
    const chat=(await ask("GET","kuvo/groups/"+group)).json;
    return chat?.messages?.length===2&&chat;
  },()=>resident.log(),20000,300);
  assert.deepEqual(chat.messages.map(message=>[message.author??null,message.text]),[[null,"What now?"],["bot_ada","We ship on Friday."]]);
  assert.equal(readJSON(path.join(here.home,"groups",group,"group.json")).turning,undefined);
  assert.equal(here.agents.prompts().length,0,"The answer was followed, not asked again.");
});

test("a chat whose discussion cannot be kept doesn't start a bot", { skip: typescript }, async t => {
  const {bench}=await import("./bench.mjs");
  const {providers}=await import("./acp.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("GroupStore");
  for(const [id,name] of [["bot_ada","Ada"],["bot_ben","Ben"]]){
    const folder=path.join(here.home,"bots",id);
    const session="ses_"+id.slice(4);
    here.agents.seed(session,{directory:folder,title:name});
    write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:{providerID:providers.grok,id:"acp-test"}}));
    write(path.join(folder,"session"),session);
  }
  here.agents.script('[Group chat "',[{ update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"PASS"}} }]);
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});
  assert.equal(made.status,201,made.text);
  const id=made.json.group.id,route=`kuvo/groups/${id}`;
  const file=path.join(here.home,"groups",id,"group.json");
  const saved=fs.readFileSync(file);
  fs.unlinkSync(file);
  fs.mkdirSync(file);
  const sent=await ask("POST",route,{text:"Do the work"});
  assert.equal(sent.status,503,sent.text);
  assert.match(sent.json.message,/message was kept/);
  const read=await ask("GET",route);
  assert.equal(read.status,200,read.text);
  assert.equal(read.json.discussing,false);
  assert.deepEqual(read.json.messages.map(each=>each.text),["Do the work"]);
  assert.equal((await ask("POST",route+"/keep-going",{})).status,503);
  fs.rmdirSync(file);
  write(file,saved);
  assert.equal((await ask("POST",route+"/keep-going",{})).status,200);
  await until(async()=>!(await ask("GET",route)).json.discussing, "The repaired chat didn't finish.");
  const fixed=(await ask("GET",route)).json;
  assert.equal(fixed.messages.filter(each=>each.text==="Do the work").length,1);
});

test("recovery does not duplicate a bot answer already saved before the group record failed", {timeout:90000,skip:ownOnly}, async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("AlreadyAnswered");
  const group="grp_answered",at=new Date().toISOString(),prompt="msg_groupturnkept";
  await seedBot(here,"bot_ada","Ada",{messages:[
    {type:"user",id:prompt,text:'[Group chat "Team", with the user, Ben and you. You lead it.]\n\nWhat now?',time:{created:1}},
    {type:"assistant",id:"msg_groupanswerkept",content:[{type:"text",text:"We ship on Friday."}],time:{created:2,completed:3}},
    {type:"idle",id:"msg_groupidlekept",outcome:"succeeded",time:{created:4}},
  ]});
  await seedBot(here,"bot_ben","Ben");
  const file=path.join(here.home,"groups",group,"group.json");
  write(file,JSON.stringify({kuvo:1,status:"active",talking:true,turning:{bot:"bot_ada",seat:"ses_ada",agents:true,prompt,sent:1},group:{id:group,name:"Team",members:["bot_ada","bot_ben"],seats:{},heard:{bot_ada:"gm_whatnow"},created:at}}));
  write(path.join(here.home,"groups",group,"messages.json"),JSON.stringify([
    {kind:"message",id:"gm_whatnow",text:"What now?",time:at},
    {kind:"message",id:"gm_answer",author:"bot_ada",text:"We ship on Friday.",time:at,turnPrompt:prompt},
  ]));
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  await until(()=>readJSON(file).turning===undefined,()=>resident.log(),20000,300);
  const chat=(await ask("GET","kuvo/groups/"+group)).json;
  assert.deepEqual(chat.messages.map(message=>[message.author??null,message.text]),[[null,"What now?"],["bot_ada","We ship on Friday."]]);
  assert.equal(here.agents.prompts().length,0,"Don't ask the bot again.");
});

// #5289: one message from you opens one round. The lead answers and each other bot adds once; a bot
// named with & gets one reply, and a name inside that reply opens nothing. Then the chat waits for you.
test("after one message, two bots on two computers that name each other answer lead + 1 + 1 times, then wait",{timeout:180000,skip:ownOnly},async t=>{
  const {ask,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
    here.agents.script("For the app, not the chat",says("NONE"));
    here.agents.script('[Group chat "Team"',says("&Ben, can you check the firewall?"));
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script('[Group chat "Team"',says("&Ada, the firewall is fine. Can you check DNS?"));
  });
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ada","bot_ben"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  const round=async(text,count)=>{
    assert.equal((await ask("POST",route,{text})).status,200);
    return until(async()=>{
      const chat=(await ask("GET",route)).json;
      return chat?.discussing===false&&chat.messages.length>=count&&chat;
    },()=>"The round never ended. "+log(),90000,300);
  };
  const first=await round("Is the server ready?",4);
  assert.deepEqual(first.messages.map(message=>message.author??null),[null,"bot_ada","bot_ben","bot_ada"],JSON.stringify(first.messages));
  assert.equal(first.paused,false,"The round ended on its own, not at the guard.");
  // Writing again opens the next round, with the same bound.
  const second=await round("And the backups?",8);
  assert.deepEqual(second.messages.map(message=>message.author??null),[null,"bot_ada","bot_ben","bot_ada",null,"bot_ada","bot_ben","bot_ada"],JSON.stringify(second.messages));
  assert.equal(second.paused,false);
  assert.equal((await ask("DELETE",route)).status,200);
});

// #5290: in a bot's own conversation a group turn reads once: the card of what others said (never its
// own words again), and its answer marked as posted to the group, on the computer the bot lives on.
test("a bot's posted group answer is marked in its own conversation, and its next card leaves out its own words",{timeout:180000,skip:ownOnly},async t=>{
  const {there,here,ask,remoteRecord,hostRecord,log}=await twoComputers(t,async here=>{
    await seedBot(here,"bot_ada","Ada");
    here.agents.script("For the app, not the chat",says("NONE"));
    here.agents.script("Who's here",says("PASS"));
    here.agents.script("Status",says("Ada agrees: the backups ran."));
    here.agents.script("Afterward",says("We can ship."));
  },async there=>{
    await seedBot(there,"bot_ben","Ben");
    there.agents.script("For the app, not the chat",says("NONE"));
    there.agents.script("Who's here",says("Ben here."));
    there.agents.script("Status",says("All good."));
    there.agents.script("Afterward",says("PASS"));
  });
  const made=await ask("POST","kuvo/groups",{name:"Team",members:["bot_ben","bot_ada"]});assert.equal(made.status,201,made.text);
  const group=made.json.group.id,route=`kuvo/groups/${group}`;
  for (const [text,count] of [["Who's here?",2],["Status?",5],["Afterward?",7]]) {
    assert.equal((await ask("POST",route,{text})).status,200);
    await until(async()=>{
      const chat=(await ask("GET",route)).json;
      return chat?.discussing===false&&chat.messages.length>=count;
    },()=>"The round never ended. "+log(),90000,300);
  }
  const posted={group,title:"Team"};
  const remoteKey=(await request(remoteRecord,"GET","kuvo/setup",undefined,headers)).json.you.key;
  const checkCards=rows=>{
    const incoming=rows.filter(row=>row.type==="user"&&row.metadata?.kuvo?.news?.some(card=>card.title==="Team"));
    assert.ok(incoming.length>=2,JSON.stringify(rows));
    for(const row of incoming) assert.equal(row.metadata.kuvo.news[0].group,group,JSON.stringify(row));
  };
  const said=(rows,text)=>rows.find(row=>row.type==="assistant"&&row.content?.some(block=>block.type==="text"&&block.text===text));
  // Ben, on the other computer: both answers marked, the app's split not.
  const ben=await until(async()=>{
    const rows=await there.agents.rows(remoteRecord,"ses_ben");
    return said(rows,"All good.")?.metadata?.kuvo?.posted&&rows;
  },()=>"Ben's answer was never marked. "+log(),30000,300);
  checkCards(ben);
  const pass=ben.find(row=>row.type==="user"&&row.metadata?.kuvo?.news?.[0]?.said?.includes("User: Afterward?"));
  assert.equal(pass?.metadata.kuvo.news[0].group,group,JSON.stringify(ben));
  assert.ok(said(ben,"PASS"),JSON.stringify(ben));
  assert.equal(said(ben,"PASS").metadata?.kuvo?.posted,undefined);
  assert.deepEqual(said(ben,"Ben here.").metadata?.kuvo?.posted,posted,JSON.stringify(ben));
  const far=await ask("GET",`kuvo/peer-session/${remoteKey}/ses_ben/messages?limit=100`);
  assert.equal(far.status,200,far.text);
  checkCards(far.json.data);
  assert.equal(far.json.data.find(row=>row.id===pass.id)?.metadata.kuvo.news[0].group,group);
  assert.deepEqual(said(far.json.data,"Ben here.").metadata?.kuvo?.posted,posted);
  assert.deepEqual(said(ben,"All good.").metadata.kuvo.posted,posted);
  assert.ok(ben.filter(row=>row.type==="assistant"&&row.content?.some(block=>block.text==="NONE")).every(row=>!row.metadata?.kuvo?.posted),JSON.stringify(ben));
  const card=ben.find(row=>row.type==="user"&&row.metadata?.kuvo?.news?.[0]?.title==="Team"&&row.text.includes("Status?")&&!row.text.includes("For the app"));
  assert.equal(card?.metadata.kuvo.news[0].said,"User: Status?",JSON.stringify(ben));
  assert.ok(!card.text.includes("Ben here."),"Ben isn't told its own answer again.");
  // Ada, on the group's own computer: her answer marked, her PASS not.
  const ada=await until(async()=>{
    const rows=await here.agents.rows(hostRecord,"ses_ada");
    return said(rows,"Ada agrees: the backups ran.")?.metadata?.kuvo?.posted&&rows;
  },()=>"Ada's answer was never marked. "+log(),30000,300);
  checkCards(ada);
  assert.deepEqual(said(ada,"Ada agrees: the backups ran.").metadata.kuvo.posted,posted);
  assert.equal(said(ada,"PASS").metadata?.kuvo?.posted,undefined);
  assert.equal((await ask("DELETE",route)).status,200);
});

// A pre-update row with no group id can recover it from the marked answer to that very turn,
// even when fetched alone. The next turn may not borrow the previous turn's identity.
test("a stored group card recovers its group's id from its posted answer",{timeout:60000,skip:ownOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("History");
  const card=(id,time)=>({type:"user",id,time:{created:time},text:'[Group chat "Team", with the user and you.]\n\nUser: Status?',metadata:{kuvo:{news:[{title:"Team",said:"User: Status?"}]}}});
  await seedBot(here,"bot_ada","Ada",{messages:[
    card("msg_old",1),
    {type:"assistant",id:"msg_answer",time:{created:2,completed:3},content:[{type:"text",text:"Fine."}],metadata:{kuvo:{posted:{group:"grp_team",title:"Team"}}}},
    {type:"idle",id:"msg_end",time:{created:4},outcome:"succeeded"},
    card("msg_unknown",5)
  ]});
  const record=await here.start().ready();
  const page=await request(record,"GET","kuvo/agents/api/session/ses_ada/message?order=asc&limit=1",undefined,headers);
  assert.equal(page.status,200,page.text);
  assert.equal(page.json.data.length,1);
  assert.equal(page.json.data[0].id,"msg_old");
  assert.equal(page.json.data[0].metadata.kuvo.news[0].group,"grp_team");
  const rows=await here.agents.rows(record,"ses_ada");
  assert.equal(rows.find(row=>row.id==="msg_unknown").metadata.kuvo.news[0].group,undefined);
});

// A resumed old card has exact identity in the owner's turn journal, even when it posts nothing.
test("a resumed stored group card keeps its id when the bot passes",{timeout:90000,skip:ownOnly},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Restart");
  const group="grp_restartpass",prompt="msg_oldpass",at=new Date().toISOString();
  await seedBot(here,"bot_ada","Ada",{messages:[
    {type:"user",id:prompt,text:'[Group chat "Team", with the user and you.]\n\nUser: What now?',time:{created:1},metadata:{kuvo:{news:[{title:"Team",said:"User: What now?"}]}}},
    {type:"assistant",id:"msg_pass",time:{created:2,completed:3},content:[{type:"text",text:"PASS"}]},
    {type:"idle",id:"msg_end",time:{created:4},outcome:"succeeded"}
  ]});
  await seedBot(here,"bot_ben","Ben");
  here.agents.script("What now",says("PASS"));
  write(path.join(here.home,"groups",group,"group.json"),JSON.stringify({kuvo:1,status:"active",talking:true,turning:{bot:"bot_ada",seat:"ses_ada",agents:true,prompt,sent:1},group:{id:group,name:"Team",members:["bot_ada","bot_ben"],seats:{},heard:{bot_ada:"gm_whatnow"},created:at}}));
  write(path.join(here.home,"groups",group,"messages.json"),JSON.stringify([{kind:"message",id:"gm_whatnow",text:"What now?",time:at}]));
  const resident=here.start(),record=await resident.ready();
  await until(async()=>{
    const chat=await request(record,"GET","kuvo/groups/"+group,undefined,headers);
    return chat.json?.discussing===false &&
      readJSON(path.join(here.home,"groups",group,"group.json")).turning===undefined;
  },()=>resident.log(),30000,300);
  const rows=await here.agents.rows(record,"ses_ada");
  assert.equal(rows.find(row=>row.id===prompt).metadata.kuvo.news[0].group,group,JSON.stringify(rows));
  assert.equal(rows.find(row=>row.id==="msg_pass").metadata?.kuvo?.posted,undefined);
});

// A refused transcript publication leaves a recoverable Undo and its draft.
test("interrupted undo resumes on restart and returns the same draft", {skip:typescript,timeout:45000}, async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("UndoRecovery");
  const group="grp_undo",route="kuvo/groups/"+group,at=new Date().toISOString();
  const folder=path.join(here.home,"groups",group);
  const record=path.join(folder,"group.json"),transcript=path.join(folder,"messages.json");
  const before=[{id:"gm_a",kind:"message",text:"Keep",time:at},{id:"gm_b",kind:"message",text:"Undo me",time:at}];
  write(record,JSON.stringify({kuvo:1,status:"active",group:{id:group,name:"Chat",members:["bot_a"],seats:{},heard:{bot_a:"gm_b"},created:at}}));
  write(transcript,JSON.stringify(before));
  const first=here.start(),firstRecord=await first.ready();
  const askFirst=(method,route,body)=>request(firstRecord,method,route,body,headers,30000);
  assert.equal((await askFirst("GET",route)).status,200);
  fs.unlinkSync(transcript);
  fs.mkdirSync(transcript);
  try {
    const undo=await askFirst("POST",route+"/undo",{message:"gm_b"});
    assert.equal(undo.status,503,undo.text);
  } finally {
    fs.rmdirSync(transcript);
    write(transcript,JSON.stringify(before));
  }
  await first.stop();
  const second=here.start(),secondRecord=await second.ready();
  const ask=(method,route,body)=>request(secondRecord,method,route,body,headers,30000);
  const chat=await ask("GET",route);
  assert.equal(chat.status,200,chat.text);
  assert.deepEqual(chat.json.messages.map(m=>m.text),["Keep"]);
  const saved=readJSON(record).group;
  assert.equal(saved.heard.bot_a,"gm_a");
  assert.equal(saved.retracted.bot_a,"Undo me");
  assert.deepEqual((await ask("POST",route+"/undo",{message:"gm_b"})).json,{text:"Undo me"});
  assert.deepEqual(readJSON(transcript).map(m=>m.text),["Keep"]);
});
