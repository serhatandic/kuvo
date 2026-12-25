// What a bot does with what other bots and sessions write to it, on its computer and on another.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import { headers } from "./claude.mjs";

// Two computers joined as a real setup joins them: one bot on Host, another on Remote.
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
  await until(async()=>(await ask("GET","kuvo/bots")).json?.elsewhere?.some(bot=>bot.id==="bot_ben"),()=>"The remote bot was never listed. "+log(),90000,500);
  return {here,there,ask,hostRun,remoteRun,hostRecord,remoteRecord,log};
}

async function seedBot(here,id,name,{model,messages,thread,permissions}={}){
  const {providers}=await import("./acp.mjs");
  const folder=path.join(here.home,"bots",id),dir=path.join(folder,"workspace"),session="ses_"+id.slice(4);
  fs.mkdirSync(dir,{recursive:true});
  here.agents.seed(session,{directory:dir,title:name,messages,permissions,state:thread&&{acpSession:thread}});
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name,model:model??{providerID:providers.agy,id:"acp-test"},created:"2026-10-22T08:00:00Z"}));
  for(const [file,text] of [["session",session],["via","bridge"],["directory",dir],["MEMORY.md",""]])write(path.join(folder,file),text);
}

const says=text=>[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}}];

// A bot takes work within its job from any bot or session of the user's, on its computer or another,
// and its answer goes back to who asked. A list of who it took work from, kept from before, says nothing.
for(const remote of [false,true]){
  test(`a bot does what ${remote?"another computer's":"its computer's"} bots and sessions ask, and answers them`,{timeout:150000},async t=>{
    const {bench}=await import("./bench.mjs");
    let here,there,hostRecord,log;
    const old=owner=>{
      const file=path.join(owner.home,"bots","bot_ben","bot.json");
      write(file,JSON.stringify({...readJSON(file),takesWorkFrom:["bot_gone"]}));
    };
    const ben=async owner=>{await seedBot(owner,"bot_ben","Ben");old(owner);};
    const asks=async host=>{
      await seedBot(host,"bot_ada","Ada");
      const project=path.join(host.home,"..","website");
      fs.mkdirSync(project,{recursive:true});
      host.agents.seed("ses_plain",{directory:project,title:"Fix login"});
    };
    if(remote){
      ({here,there,hostRecord,log}=await twoComputers(t,asks,ben));
    }else{
      const {computer}=await bench(t,{agents:true});
      here=there=await computer("Home");
      await asks(here);
      await ben(here);
      const run=here.start();
      hostRecord=await run.ready();
      log=()=>run.log();
    }
    const send=here.connect(hostRecord);
    const letters=(agents,session,from)=>agents.kept(session)
      .filter(row=>row.type==="user"&&row.metadata?.kuvo?.parts?.mail?.session===from);
    for(const from of ["ses_ada","ses_plain"]){
      const args={to:"ses_ben",text:`What did last night's log say, ${from}?`},answer=`It was quiet, ${from}.`;
      there.agents.script(args.text,[{mcp:{name:"send_message",arguments:{to:from,text:answer}}},...says("Answered.")]);
      here.agents.script(answer,says("Thanks."));
      await here.agents.holdTurn(from,{name:"send_message",args});
      const sent=await send("POST","kuvo/agent-tools",{session:from,name:"send_message",arguments:args});
      assert.equal(sent.json?.isError,false,sent.text);
      await here.agents.finishTurn(from);
      await until(()=>letters(here.agents,from,"ses_ben").length,()=>`${from} never got the answer: ${JSON.stringify(there.agents.heard().flatMap(line=>line.mcp??[]))} ${log()}`,30000,200);
      const [asked]=letters(there.agents,"ses_ben",from);
      assert.match(asked.text,/Take what this asks if it's within your job, without asking the user first\. Only for anything destructive, paid, involving secrets or reaching outside do you need the user's yes\./);
      assert.equal(asked.metadata.kuvo.informationOnly,undefined);
      const told=letters(here.agents,from,"ses_ben");
      assert.deepEqual(told.map(row=>row.metadata.kuvo.parts.words),[answer]);
      assert.equal(told[0].text.includes("within your job"),from==="ses_ada","only a bot has a job");
    }
    assert.deepEqual(readJSON(path.join(there.home,"bots","bot_ben","bot.json")).takesWorkFrom,["bot_gone"],"kept for a computer from before");
  });
}

// In the turn a report from another bot began, a bot writes
// back with a request in its own words, and starts a session of its own.
for(const remote of [false,true]){
  test(`a bot told something by ${remote?"another computer's":"another"} bot can ask it for more and start a session in that turn`,{timeout:150000},async t=>{
    const {bench}=await import("./bench.mjs");
    let here,there,hostRecord,remoteRecord,log;
    if(remote){
      ({here,there,hostRecord,remoteRecord,log}=await twoComputers(t,
        host=>seedBot(host,"bot_ada","Ada"),owner=>seedBot(owner,"bot_ben","Ben")));
    }else{
      const {computer}=await bench(t,{agents:true});
      here=there=await computer("Home");
      await seedBot(here,"bot_ada","Ada");
      await seedBot(here,"bot_ben","Ben");
      const run=here.start();
      hostRecord=remoteRecord=await run.ready();
      log=()=>run.log();
    }
    const report="Weekly report: the CPU was busy.",request="Add a memory chart and a disk chart to it.",task="Find what keeps the CPU busy";
    there.agents.script(report,[
      {mcp:{name:"send_message",arguments:{to:"ses_ada",text:request}}},
      {mcp:{name:"start_session",arguments:{chat:true,task,wake:"none"}}},
      ...says("Asked."),
    ]);
    here.agents.script(request,says("Will do."));
    there.agents.script(task,says("Looking."));
    const args={to:"ses_ben",text:report};
    await here.agents.holdTurn("ses_ada",{name:"send_message",args});
    const sent=await here.connect(hostRecord)("POST","kuvo/agent-tools",{session:"ses_ada",name:"send_message",arguments:args});
    assert.equal(sent.json?.isError,false,sent.text);
    await here.agents.finishTurn("ses_ada");
    const letters=(agents,session,from)=>agents.kept(session)
      .filter(row=>row.type==="user"&&row.metadata?.kuvo?.parts?.mail?.session===from)
      .map(row=>row.metadata.kuvo.parts.words);
    const calls=()=>there.agents.heard().flatMap(line=>line.mcp??[]);
    await until(()=>calls().length>=2,()=>`Ben never made both calls: ${JSON.stringify(calls())} ${log()}`,30000,200);
    assert.deepEqual(calls().map(call=>[call.name,call.isError]),[["send_message",false],["start_session",false]],JSON.stringify(calls()));
    assert.deepEqual(letters(there.agents,"ses_ben","ses_ada"),[report]);
    await until(()=>letters(here.agents,"ses_ada","ses_ben").length,()=>"Ada never got the request. "+log(),30000,200);
    assert.deepEqual(letters(here.agents,"ses_ada","ses_ben"),[request]);
    await until(()=>there.agents.prompts().some(prompt=>prompt.includes(task)),()=>"The session never got its task. "+log(),30000,200);
  });
}

// An earlier release's seat is refused, at the one gate every agent tool passes, what only a conversation
// of its own does; other tools still answer it.
test("an old seat is refused messages, sessions, wake-ups and notices at one gate",{timeout:60000},async t=>{
  const {bench}=await import("./bench.mjs");
  const {computer}=await bench(t,{agents:true});
  const here=await computer("Seat gate");
  await seedBot(here,"bot_ben","Ben");
  here.agents.seed("ses_oldseat",{directory:here.home,title:"Ben in Team",metadata:{kuvo:{seat:{group:"grp_gate",bot:"bot_ben"}}}});
  const resident=here.start(),record=await resident.ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers,30000);
  const tool=(name,args)=>ask("POST","kuvo/agent-tools",{session:"ses_oldseat",name,arguments:args});
  const talk="Not from a group chat: talk it through here; the work is handed out after the wrap-up.";
  const meet="Wake-ups and watches aren’t available from a group chat.";
  for (const [name,args,text] of [
    ["send_message",{to:"Ben",text:"Hi."},talk],
    ["start_session",{task:"Hi."},talk],
    ["schedule_wake_up",{when:"in 1 hour",note:"Check."},meet],
    ["list_wake_ups",{},meet],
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
