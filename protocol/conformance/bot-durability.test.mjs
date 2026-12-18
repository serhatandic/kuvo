// The resident's real bot records and agent conversation store across restart.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {test} from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import {bench} from "./bench.mjs";

const headers = {"x-kuvo-from":"app"};
const opts = {timeout:45000};
async function bot(t, name, fields={}) {
  const {computer}=await bench(t,{agents:true});
  const here=await computer(name), id="bot_durable", session="ses_botDurable";
  const folder=path.join(here.home,"bots",id);
  write(path.join(here.home,"bin","bot-words.json"),fs.readFileSync(new URL("../../box/resources/shared/bot-words.json",import.meta.url)));
  write(path.join(folder,"bot.json"),JSON.stringify({kuvo:1,id,name:"Scout",look:{color:"sky",shape:"gem",face:"wink"},job:"Old",...fields}));
  write(path.join(folder,"session"),session);
  write(path.join(folder,"directory"),path.join(folder,"workspace"));
  write(path.join(folder,"via"),"bridge");
  write(path.join(folder,"MEMORY.md"),"# Scout's memory\n");
  fs.mkdirSync(path.join(folder,"workspace"),{recursive:true});
  here.agents.seed(session,{title:"Scout",directory:path.join(folder,"workspace"),metadata:{kuvo:{bot:id}}});
  return {here,id,session,folder};
}

test("a committed bot job repairs its old job file and conversation instructions on restart",opts,async t=>{
  const {here,folder,session}=await bot(t,"committed-job",{job:"New job",offlineJob:{line:"New job",details:"New details"},jobPending:true});
  write(path.join(folder,"job.json"),JSON.stringify({line:"Old",details:"Old details"}));
  await here.start().ready();
  await until(()=>readJSON(path.join(folder,"job.json"))?.line==="New job","The old job projection was never reconciled.",20000);
  const agent = path.join(here.home,"agents/sessions",session,"agent.json");
  await until(()=>fs.existsSync(agent) && readJSON(agent)?.kuvoInstructions?.["kuvo.bot"]?.includes("New details"),"The conversation didn't receive the canonical job.",20000);
  assert.equal(readJSON(path.join(folder,"job.json")).details,"New details");
});

test("a durable bot deletion intent interrupted before retirement finishes on restart",opts,async t=>{
  const {here,id,session,folder}=await bot(t,"delete-intent");
  const intent=path.join(here.home,"run","bots-deleting",id+".json");
  write(intent,JSON.stringify({id,session,trash:"20261203-010000-123",retired:false,groups:true,conversation:true}));
  const record=await here.start().ready();
  await until(()=>!fs.existsSync(folder),"The interrupted deletion was forgotten.",20000);
  assert.ok(fs.existsSync(path.join(here.home,"trash","20261203-010000-123",id,"MEMORY.md")));
  await until(async()=>(await request(record,"GET",`kuvo/agents/api/session/${session}`,undefined,headers)).status===404,"Its conversation stayed.",20000);
});

test("an unreadable legacy job cannot be replaced by an edit to only its details",opts,async t=>{
  const {here,id,folder}=await bot(t,"unreadable-job");
  const file=path.join(folder,"job.json");
  write(file,"{not-json");
  const record=await here.start().ready();
  const edited=await request(record,"PATCH",`kuvo/bots/${id}`,{jobDetails:"New details"},headers);
  assert.equal(edited.status,503,edited.text);
  assert.equal(fs.readFileSync(file,"utf8"),"{not-json");
  assert.equal(readJSON(path.join(folder,"bot.json")).job,"Old");
});

test("a job edit commits both fields and held edit timestamps together",opts,async t=>{
  const {here,id,folder}=await bot(t,"job-commit");
  write(path.join(folder,"job.json"),JSON.stringify({line:"Old",details:"Old details"}));
  const record=await here.start().ready();
  const edited=await request(record,"PATCH",`kuvo/bots/${id}`,{jobLine:"New",jobDetails:"Complete"},headers);
  assert.equal(edited.status,200,edited.text);
  const saved=readJSON(path.join(folder,"bot.json"));
  assert.deepEqual(saved.offlineJob,{line:"New",details:"Complete"});
  assert.equal(saved.job,"New");
  assert.ok(saved.edited.jobLine>0 && saved.edited.jobDetails>0);
  assert.deepEqual(readJSON(path.join(folder,"edited.json")),saved.edited);
  assert.notEqual(saved.jobPending,true);
});

test("a deletion interrupted after moving the folder still removes the bot conversation",opts,async t=>{
  const {here,id,session,folder}=await bot(t,"delete-retired");
  const trash="20261203-010001-123";
  fs.mkdirSync(path.join(here.home,"trash",trash),{recursive:true});
  fs.renameSync(folder,path.join(here.home,"trash",trash,id));
  const intent=path.join(here.home,"run","bots-deleting",id+".json");
  write(intent,JSON.stringify({id,session,trash,retired:true,groups:true,conversation:true}));
  const record=await here.start().ready();
  await until(async()=>(await request(record,"GET",`kuvo/agents/api/session/${session}`,undefined,headers)).status===404,"Its conversation stayed.",20000);
  await until(()=>!fs.existsSync(intent),"The completed deletion was not retired.",20000);
});

test("a damaged deletion record keeps a pending bot off the list and deletes nothing",opts,async t=>{
  const {here,id,session,folder}=await bot(t,"delete-damaged");
  const before=here.start();
  const record=await before.ready();
  // Interrupt cleanup after the deletion was committed, before moving anything.
  write(path.join(here.home,"bots","deleted.json"),"{");
  const deleted=await request(record,"DELETE",`kuvo/bots/${id}`,undefined,headers);
  assert.equal(deleted.status,503,deleted.text);
  const intent=path.join(here.home,"run","bots-deleting",id+".json");
  assert.equal(readJSON(intent).id,id);
  await before.stop();
  write(intent,"{");
  const back=await here.start().ready();
  const list=await request(back,"GET","kuvo/bots",undefined,headers);
  assert.equal(list.status,200,list.text);
  assert.ok(!list.json.bots.some(bot=>bot.id===id),JSON.stringify(list.json.bots));
  assert.ok(fs.existsSync(path.join(folder,"MEMORY.md")),"The damaged record deleted the bot folder");
  assert.equal(fs.existsSync(path.join(here.home,"trash")),false);
});

test("an unreadable personality library leaves a custom bot's instructions and description intact",opts,async t=>{
  const {here,id,session,folder}=await bot(t,"unreadable-personality",{personality:"custom.careful"});
  fs.mkdirSync(path.join(path.dirname(here.home),".kuvo-code-adding"));
  const library=path.join(here.home,"bots/personalities.json");
  write(library,JSON.stringify({kuvo:1,personalities:[{id:"custom.careful",name:"Careful",description:"Checks twice before acting.",updated:1}],removed:[]}));
  const first=here.start();await first.ready();
  const agent=path.join(here.home,"agents/sessions",session,"agent.json");
  const instructions=await until(()=>{
    const text=fs.existsSync(agent)?readJSON(agent)?.kuvoInstructions?.["kuvo.bot"]:undefined;
    return text?.includes("Checks twice before acting.")&&text;
  },"The custom personality was not told to the bot.",20000);
  await first.stop();
  const broken='{"personalities":[null]}';
  write(library,broken);
  const record=await here.start().ready();
  const ask=(method,route,body)=>request(record,method,route,body,headers);
  const settled=await ask("POST",`kuvo/bots/${id}/arrived`,{});
  assert.equal(settled.status,503,settled.text);
  const edited=await ask("PATCH",`kuvo/bots/${id}`,{name:"Changed"});
  assert.equal(edited.status,503,edited.text);
  assert.equal(readJSON(path.join(folder,"bot.json")).name,"Scout");
  assert.equal(readJSON(agent).kuvoInstructions["kuvo.bot"],instructions);
  assert.equal((await ask("GET","kuvo/bots/templates")).status,503);
  const added=await ask("POST","kuvo/bots",{request:"custom-personality",name:"New bot",personality:"custom.careful"});
  assert.equal(added.status,503,added.text);
  assert.equal(fs.readFileSync(library,"utf8"),broken);
});

test("a delayed schedule request cannot restart a bot awaiting trash", opts, async t => {
  const { here, id, session } = await bot(t, "delete-schedule");
  const control = "ses_zControl";
  here.agents.seed(control, { directory: here.home });
  const child = here.start();
  const record = await child.ready();
  // Interrupt cleanup after the deletion was committed, before moving the folder.
  write(path.join(here.home, "bots", "deleted.json"), "{");
  const deleted = await request(record, "DELETE", `kuvo/bots/${id}`, undefined, headers);
  assert.equal(deleted.status, 503);
  assert.equal(readJSON(path.join(here.home, "run", "bots-deleting", id + ".json")).id, id);
  await child.stop();

  const back = await here.start().ready();
  const route = `kuvo/wakes/${session}`;
  const wake = await request(back, "POST", route, { due: Math.floor(Date.now() / 1000) + 3600, note: "Check" }, headers);
  const watch = await request(back, "POST", route + "/watch", { every: "5m", check: "echo 1", note: "Check" }, headers);
  // A live conversation with a due wake drives a round. Its watch sorts after the deleted bot's.
  const live = path.join(here.home, "wakes", control);
  write(path.join(live, "session"), control);
  write(path.join(live, "watches/Live1/every"), "5m");
  write(path.join(live, "watches/Live1/check"), "echo 1");
  write(path.join(live, "wakes/1700000000-Live2"), "Due");
  await until(() => fs.existsSync(path.join(live, "watches/Live1/last")), "No control reading", 20000);

  assert.equal(wake.status, 404);
  assert.equal(watch.status, 404);
  const own = path.join(here.home, "wakes", session);
  const readings = (watch.json?.watches ?? []).filter(row => fs.existsSync(path.join(own, "watches", row.letters, "last")));
  assert.deepEqual({
    wakes: wake.json?.wakes?.map(row => row.id) ?? [],
    watches: watch.json?.watches?.map(row => row.letters) ?? [],
    ran: readings.map(row => row.letters),
    sessionSchedule: fs.existsSync(own),
  }, { wakes: [], watches: [], ran: [], sessionSchedule: false });
});

test("deleting a bot retires an existing session schedule with it", opts, async t => {
  const {here,id,session}=await bot(t,"delete-extra-schedule");
  const own = path.join(here.home,"wakes",session);
  const sibling = own + "2";
  for (const folder of [own,sibling]) {
    write(path.join(folder,"session"),path.basename(folder));
    write(path.join(folder,"watches/Check1/every"),"5m");
    write(path.join(folder,"watches/Check1/check"),"echo 1");
    write(path.join(folder,"watches/Check1/note"),"Check");
  }
  const record=await here.start().ready();
  write(path.join(here.home, "bots", "deleted.json"), "{");
  assert.equal((await request(record,"DELETE",`kuvo/bots/${id}`,undefined,headers)).status,503);
  assert.equal(fs.existsSync(own),false);
  assert.equal(fs.existsSync(path.join(sibling,"watches/Check1/check")),true);
});
