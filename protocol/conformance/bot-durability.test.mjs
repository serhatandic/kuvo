// The resident's real bot records and agent conversation store across restart.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import {test} from "node:test";
import { readJSON, request, until, write } from "./adapter.mjs";
import {bench} from "./bench.mjs";
import {offShape} from "./match.mjs";
import { setWakes, wakesOf } from "./wakes.mjs";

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

test("a bot something else holds a moment as the computer starts is told what it is once it's free",opts,async t=>{
  const {here,id,session,folder}=await bot(t,"held-at-start",{offlineJob:{line:"Old",details:""}});
  // One told just before it: once that one is, the held bot's turn has come.
  const earlier={id:"bot_dearlier",session:"ses_botEarlier"},other=path.join(here.home,"bots",earlier.id);
  fs.cpSync(folder,other,{recursive:true});
  write(path.join(other,"bot.json"),JSON.stringify({...readJSON(path.join(folder,"bot.json")),id:earlier.id,name:"Early"}));
  write(path.join(other,"session"),earlier.session);
  write(path.join(other,"directory"),path.join(other,"workspace"));
  here.agents.seed(earlier.session,{title:"Early",directory:path.join(other,"workspace"),metadata:{kuvo:{bot:earlier.id}}});
  // Held as listing the bots holds one, while it keeps an older one's job.
  const lock=path.join(here.home,"run","bots-deleting",id+".lock");
  write(path.join(lock,`owner-${process.pid}-0123456789abcdef`),"");
  const told=session=>{
    const file=path.join(here.home,"agents/sessions",session,"agent.json");
    return fs.existsSync(file)?readJSON(file)?.kuvoInstructions?.["kuvo.bot"]:undefined;
  };
  await here.start().ready();
  await until(()=>told(earlier.session)?.includes("Early"),"The bot before it was never told.",20000);
  await new Promise(done=>setTimeout(done,300));
  assert.equal(told(session),undefined);
  fs.rmSync(lock,{recursive:true});
  await until(()=>told(session)?.includes("Scout"),"The bot that was held was never told what it is.",20000);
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
  // Its page says when, and nothing of who wrote it.
  const page=(await request(record,"GET",`kuvo/bots/${id}/page?memory=apart`,undefined,headers)).json;
  assert.deepEqual([page.jobChanged,page.role],[saved.edited.jobDetails,undefined]);
});

test("a job's save keeps what else changed in it meanwhile, and asks where the same lines did",opts,async t=>{
  const {here,id,folder}=await bot(t,"job-between");
  const base="Ship on Friday.\n\nAsk first.\n\nTell Sam.";
  write(path.join(folder,"job.json"),JSON.stringify({line:"Ships",details:base}));
  const record=await here.start().ready();
  const save=body=>request(record,"PATCH",`kuvo/bots/${id}`,body,headers), job=()=>readJSON(path.join(folder,"bot.json")).offlineJob;
  const list=async()=>(await request(record,"GET","kuvo/bots",undefined,headers)).json.bots.find(each=>each.id===id);
  // Changed elsewhere in it while it was open here: both are kept.
  const theirs="Ship on Friday.\n\nAsk first.\n\nTell Lena.";
  assert.equal((await save({jobDetails:theirs})).status,200);
  const both="Ship on Monday.\n\nAsk first.\n\nTell Lena.", mine={jobDetails:"Ship on Monday.\n\nAsk first.\n\nTell Sam.",jobBase:base};
  const kept=await save(mine);
  assert.deepEqual([kept.status,kept.json.bot?.jobDetails],[200,both],kept.text);
  assert.deepEqual(job(),{line:"Ships",details:both});
  // The same lines: nothing is saved, and the answer has both.
  const asked=await save({jobDetails:"Ship on Monday.\n\nAsk first.\n\nTell Kim.",jobBase:mine.jobDetails});
  assert.equal(asked.status,409,asked.text);
  assert.deepEqual([asked.json.text,asked.json.by],[both,undefined],asked.text);
  assert.ok(asked.json.theirs.includes("Tell Lena.") && asked.json.yours.includes("Tell Kim."),asked.text);
  assert.equal(offShape("PATCH",`kuvo/bots/${id}`,asked),null);
  assert.equal((await list()).jobDetails,both);
  // Over that one, once it's been seen. Written in the bot's own file since: asked again.
  write(path.join(folder,"job.json"),JSON.stringify({line:"Ships",details:"Rest."}));
  const over={jobDetails:"Tell Kim.",jobBase:both};
  assert.equal((await save(over)).status,409);
  assert.equal((await save({...over,jobBase:"Rest."})).status,200);
  // Sent again, its answer lost: it's there already.
  assert.equal((await save({...over,jobBase:"Rest."})).status,200);
  assert.equal(job().details,"Tell Kim.");
  assert.equal((await save({jobBase:"Rest."})).status,400);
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
  setWakes(here.home, control, { wakes: { "1700000000-Live2": "Due" }, watches: { Live1: { check: "echo 1" } } });
  await until(() => wakesOf(here.home, control).watches[0].reading.last, "No control reading", 20000);

  assert.equal(wake.status, 404);
  assert.equal(watch.status, 404);
  assert.deepEqual([wakesOf(here.home, session), wakesOf(here.home, id)].flatMap(({ wakes, watches }) => [...wakes, ...watches]), []);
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
  assert.equal(wakesOf(here.home,session).there,false);
  assert.deepEqual(wakesOf(here.home,session+"2").watches.map(watch=>watch.checks),["echo 1"]);
});

test("bot page memory lists files, opens one at a time and saves only that revision",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-page");
  const topic="memory/restore + backup.md";
  write(path.join(folder,"memory/work.md"),"Work");
  write(path.join(folder,topic),"First\n");
  write(path.join(folder,"memory/other.txt"),"ignore");
  write(path.join(folder,"memory/deep/other.md"),"ignore");
  const record=await here.start().ready(), route=`kuvo/bots/${id}`;
  const page=async file=>{
    const reply=await request(record,"GET",route+"/page"+(file?"?memoryFile="+encodeURIComponent(file):""),undefined,headers);
    assert.equal(reply.status,200,reply.text);
    return reply.json.sections.find(s=>s.id==="memory");
  };
  const save=(file,revision,text,extra={})=>request(record,"PATCH",route,{memory:{file,revision,text},...extra},headers);
  const {rows}=await page();
  assert.deepEqual(rows.map(r=>r.title),["MEMORY.md",topic,"memory/work.md"]);
  assert.equal(rows[0].detail,"# Scout's memory\n");
  assert.equal(rows[1].detail,"");
  const fallback=await page("memory/missing.md");
  assert.equal(fallback.note,undefined);
  assert.deepEqual(fallback.rows,rows);
  const selected=(await page(topic)).rows[1];
  assert.equal(selected.detail,"First\n");
  const text="Second\n";
  assert.equal((await request(record,"PATCH",route,{memory:{file:topic,revision:selected.meta,text}})).status,403);
  assert.equal((await save(topic,selected.meta,text,{jobDetails:"mixed"})).status,400);
  const saved=await save(topic,selected.meta,text);
  assert.equal(saved.status,200,saved.text);
  assert.equal(saved.json.memorySaved,topic);
  assert.equal((await page(topic)).rows[1].detail,text);
  assert.equal((await save(topic,selected.meta,"stale")).status,409);
  assert.equal(fs.readFileSync(path.join(folder,topic),"utf8"),text);
  assert.equal((await save("MEMORY.md",rows[0].meta,text)).status,200);
  assert.equal((await page()).rows[0].detail,text);
  assert.equal((await request(record,"PATCH",route,{jobDetails:text},headers)).status,200);
  for(const bad of ["bot.json","memory/../MEMORY.md","memory/other.txt","memory/deep/other.md","memory/..\\MEMORY.md","/MEMORY.md"]){
    assert.equal((await save(bad,rows[0].meta,"bad")).status,400,bad);
  }
  fs.renameSync(path.join(folder,"MEMORY.md"),path.join(folder,"old.md"));
  const topics=(await page("MEMORY.md")).rows;
  assert.deepEqual(topics.map(r=>r.title),[topic,"memory/work.md"]);
  assert.equal(topics[0].detail,text);
});

test("only one concurrent save of the same bot memory revision wins",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-concurrent");
  const file="MEMORY.md", record=await here.start().ready(), route=`kuvo/bots/${id}`;
  const page=await request(record,"GET",route+"/page",undefined,headers);
  const revision=page.json.sections.find(s=>s.id==="memory").rows[0].meta;
  const edits=["first","second"];
  const replies=await Promise.all(edits.map(text=>request(record,"PATCH",route,{memory:{file,revision,text}},headers)));
  assert.deepEqual(replies.map(r=>r.status).sort(),[200,409]);
  assert.equal(fs.readFileSync(path.join(folder,file),"utf8"),edits[replies.findIndex(r=>r.status===200)]);
});

test("bot page memory preserves permissions and line endings when saving",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-format");
  const file="MEMORY.md", target=path.join(folder,file);
  const record=await here.start().ready(), route=`kuvo/bots/${id}`;
  for(const [original,edited,expected] of [
    ["\uFEFFA\r\n","edited\n","\uFEFFedited\r\n"],
    ["\uFEFFA\n","\uFEFFedited\n","\uFEFFedited\n"],
    ["A\r\nB\nC\r\n","A\nedited\nC\n","A\r\nedited\nC\r\n"],
    ["A\r\nB\nC\r\n","A\nextra\nB\nC\n","A\r\nextra\nB\nC\r\n"],
    ["A\r\nB\nC\r\n","A\nC\n","A\r\nC\r\n"],
    ["A\r\nB\r\nC\r\n","A\nedited\nC\n","A\r\nedited\r\nC\r\n"],
    ["A\nB\nC\n","A\nedited\nC\n","A\nedited\nC\n"]
  ]){
    write(target,original);
    if(process.platform!=="win32") fs.chmodSync(target,0o640);
    const page=await request(record,"GET",route+"/page",undefined,headers);
    const row=page.json.sections.find(s=>s.id==="memory").rows[0];
    const saved=await request(record,"PATCH",route,{memory:{file,revision:row.meta,text:edited}},headers);
    assert.equal(saved.status,200,saved.text);
    assert.equal(fs.readFileSync(target,"utf8"),expected);
    if(process.platform!=="win32") assert.equal(fs.statSync(target).mode & 0o777,0o640);
  }
});

test("bot page memory leaves out a note's header and a save puts it back",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-header");
  const file="memory/releases.md", target=path.join(folder,file);
  const head="---\nname: releases\ndescription: \"When we ship\"\nmetadata:\n  type: project\n---\n\n";
  const record=await here.start().ready(), route=`kuvo/bots/${id}`;
  for(const [sent,expected] of [
    ["Ship on Monday.\n",head+"Ship on Monday.\n"],
    // An app that read the whole file before its computer was updated sends all of it.
    [head+"Ship on Tuesday.\n",head+"Ship on Tuesday.\n"],
    ["",head]
  ]) for(const ending of ["\n","\r\n"]) {
    const windows=text=>text.replaceAll("\n",ending);
    write(target,windows(head+"Ship on Friday.\n"));
    const page=await request(record,"GET",route+"/page?memoryFile="+encodeURIComponent(file),undefined,headers);
    const row=page.json.sections.find(s=>s.id==="memory").rows.find(r=>r.title===file);
    assert.equal(row.detail,windows("Ship on Friday.\n"));
    const saved=await request(record,"PATCH",route,{memory:{file,revision:row.meta,text:sent}},headers);
    assert.equal(saved.status,200,saved.text);
    assert.equal(fs.readFileSync(target,"utf8"),windows(expected));
  }
});

test("bot page memory refuses linked files and folders even after opening",opts,async t=>{
  const {here,id,folder}=await bot(t,"linked-memory");
  const other=path.join(here.home,"bots/bot_other");
  const file="memory/notes.md";
  for(const dir of [folder,other]) write(path.join(dir,file),"original");
  const record=await here.start().ready(), route=`kuvo/bots/${id}`;
  const page=async()=> (await request(record,"GET",route+"/page?memoryFile=memory%2Fnotes.md",undefined,headers)).json.sections.find(s=>s.id==="memory");
  const revision=(await page()).rows.find(r=>r.title===file).meta;
  const index=async()=> (await request(record,"GET",route+"/page",undefined,headers)).json.sections.find(s=>s.id==="memory");
  const first=(await index()).rows[0];
  const saveIndex=()=>request(record,"PATCH",route,{memory:{file:"MEMORY.md",revision:first.meta,text:"bad"}},headers);
  write(path.join(other,"MEMORY.md"),first.detail);
  fs.renameSync(path.join(folder,"MEMORY.md"),path.join(folder,"old.md"));
  fs.symlinkSync(path.join(other,"MEMORY.md"),path.join(folder,"MEMORY.md"),"file");
  assert.ok(!(await index()).rows.some(r=>r.title==="MEMORY.md"));
  assert.ok((await saveIndex()).status>=400);
  assert.equal(fs.readFileSync(path.join(other,"MEMORY.md"),"utf8"),first.detail);
  for(const [name,type] of [[file,"file"],["memory","dir"]]){
    fs.renameSync(path.join(folder,name),path.join(folder,name+".old"));
    fs.symlinkSync(path.join(other,name),path.join(folder,name),type);
    const section=await page();
    assert.ok(section.note);
    assert.ok(!section.rows.some(r=>r.detail==="original"));
    assert.ok((await request(record,"PATCH",route,{memory:{file,revision,text:"bad"}},headers)).status>=400);
    assert.equal(fs.readFileSync(path.join(other,file),"utf8"),"original");
  }
});

const NOTE_HEAD="---\nname: releases\ndescription: \"When we ship\"\nmetadata:\n  type: project\n---\n\n";

test("a bot's notes are read apart from its page: the list first, then only the texts asked for",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-apart");
  const at=(file,text,seconds)=>{ write(path.join(folder,file),text); fs.utimesSync(path.join(folder,file),seconds,seconds); };
  at("MEMORY.md","# Scout\n\nAsk before anything goes live.\n\n- [How we ship](memory/releases.md)\n",1000);
  at("memory/releases.md",NOTE_HEAD+"Ship on **Friday**.\n",2000);
  at("memory/restore-backup.md","Copy the folder back.\n",3000);
  at("memory/other.txt","ignore",4000);
  const record=await here.start().ready(), route=`kuvo/bots/${id}`;
  const read=async(query="")=>{
    const reply=await request(record,"GET",route+"/memory"+query,undefined,headers);
    assert.equal(reply.status,200,reply.text);
    return reply.json;
  };
  assert.equal((await request(record,"GET",route+"/memory")).status,403);
  assert.equal((await request(record,"GET","kuvo/bots/bot_gone/memory",undefined,headers)).status,404);
  const page=await request(record,"GET",route+"/page?memory=apart",undefined,headers);
  assert.ok(!page.json.sections.some(s=>s.id==="memory"));
  const list=await read();
  assert.deepEqual(list.notes.map(n=>[n.file,n.title,n.gist,n.summary,n.always,n.changed]),[
    ["MEMORY.md","Main notes","Ask before anything goes live.",undefined,true,1000000],
    ["memory/restore-backup.md","Restore backup","Copy the folder back.",undefined,undefined,3000000],
    ["memory/releases.md","How we ship",undefined,"When we ship",undefined,2000000]
  ]);
  assert.equal(list.texts,undefined);
  assert.equal(fs.realpathSync(list.folder),fs.realpathSync(folder));
  const known="known="+encodeURIComponent(list.revision);
  assert.deepEqual(await read("?"+known),{revision:list.revision},"an unchanged list isn't sent again");
  const all=await read(`?${known}&texts=all`);
  assert.equal(all.notes,undefined);
  assert.equal(all.texts.find(n=>n.file==="memory/releases.md").text,"Ship on **Friday**.\n");
  assert.deepEqual(all.texts.map(n=>n.revision),list.notes.map(n=>n.revision));
  at("memory/restore-backup.md","Ask first.\n",5000);
  const changed=await read(`?${known}&text=${encodeURIComponent("memory/restore-backup.md")}&text=memory%2Fgone.md`);
  assert.notEqual(changed.revision,list.revision);
  assert.equal(changed.notes[1].gist,"Ask first.");
  assert.deepEqual(changed.texts.map(n=>[n.file,n.text]),[["memory/restore-backup.md","Ask first.\n"]]);
  // More than one answer carries: the rest is there when it's asked for.
  const long="A line of a long note.\n".repeat(8000);
  at("memory/a.md",long,6000); at("memory/b.md",long,7000);
  const first=(await read("?texts=all")).texts.map(n=>n.file);
  assert.ok(first.includes("memory/b.md")&&!first.includes("memory/a.md"));
  assert.equal((await read("?text=memory%2Fa.md")).texts[0].text,long);
});

test("a note's save keeps what the bot wrote meanwhile, and asks where both changed the same lines",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-meanwhile");
  const file="memory/releases.md", target=path.join(folder,file), on=()=>fs.readFileSync(target,"utf8");
  const record=await here.start().ready(), route=`kuvo/bots/${id}/memory`;
  const save=body=>request(record,"PUT",route,{file,...body},headers);
  const now=async()=>{
    const {notes,texts}=(await request(record,"GET",route+"?texts=all",undefined,headers)).json;
    return {revision:notes.find(n=>n.file===file).revision,text:texts.find(n=>n.file===file).text};
  };
  const base="One.\n\nTwo.\n\nThree.\n";
  write(target,NOTE_HEAD+base);
  const {revision,text}=await now();
  assert.equal(text,base);
  assert.equal((await request(record,"PUT",route,{file,revision,text})).status,403);
  // Its summary is in its header, the rest of which it never shows and never loses.
  const said=await save({revision,text:base,summary:"Fridays, \"always\"",base:{text:base,summary:"When we ship"}});
  assert.equal(said.status,200,said.text);
  assert.equal(said.json.note.summary,"Fridays, \"always\"");
  assert.equal(on(),NOTE_HEAD.replace('"When we ship"','"Fridays, \\"always\\""')+base);
  // The bot changes another part of it: both stay.
  write(target,NOTE_HEAD+"One, the bot’s.\n\nTwo.\n\nThree.\n");
  const both=await save({revision,text:"One.\n\nTwo.\n\nThree, mine.\n",base:{text:base}});
  assert.equal(both.status,200,both.text);
  assert.equal(both.json.merged,true);
  assert.equal(both.json.text,"One, the bot’s.\n\nTwo.\n\nThree, mine.\n");
  assert.equal(on(),NOTE_HEAD+both.json.text);
  // The same line: nothing is written until someone picks.
  const clash=await save({revision,text:"One, mine.\n\nTwo.\n\nThree.\n",base:{text:base}});
  assert.equal(clash.status,409);
  assert.equal(clash.json.text,both.json.text);
  assert.ok(clash.json.theirs.includes("One, the bot’s")&&clash.json.yours.includes("One, mine"));
  assert.equal(on(),NOTE_HEAD+both.json.text);
  // Without what it was written from, any change meanwhile asks.
  assert.equal((await save({revision,text:"One.\n\nTwo.\n\nThree, mine.\n"})).status,409);
  const mine=await save({revision:clash.json.note.revision,text:"One, mine.\n",base:{text:clash.json.text}});
  assert.equal(mine.status,200,mine.text);
  assert.equal(on(),NOTE_HEAD+"One, mine.\n");
  // Removed by the bot meanwhile: said, and written again only when asked to.
  fs.rmSync(target);
  const gone=await save({revision:mine.json.note.revision,text:"Kept.\n",base:{text:"One, mine.\n"}});
  assert.deepEqual([gone.status,gone.json.gone,gone.json.note],[409,true,undefined]);
  assert.ok(!fs.existsSync(target));
  assert.equal((await save({revision:"",text:"Kept.\n"})).status,200);
  assert.equal(on(),"Kept.\n");
  assert.equal((await save({revision:"",text:"Again.\n"})).status,409,"it's there again by now");
  assert.equal(on(),"Kept.\n");
  // Two at once: one is saved, the other is asked about.
  const start=await now();
  const replies=await Promise.all(["first\n","second\n"].map(text=>save({revision:start.revision,text,base:{text:start.text}})));
  assert.deepEqual(replies.map(r=>r.status).sort(),[200,409]);
  assert.equal(on(),["first\n","second\n"][replies.findIndex(r=>r.status===200)]);
  for(const bad of ["bot.json","memory/../MEMORY.md","memory/other.txt","memory/deep/other.md","memory/..\\MEMORY.md","/MEMORY.md"]){
    assert.equal((await save({file:bad,revision:start.revision,text:"bad"})).status,400,bad);
  }
});

test("a removed note waits in the trash, and restoring puts back its file and its line in the main notes",opts,async t=>{
  const {here,id,folder}=await bot(t,"memory-remove");
  const file="memory/releases.md", target=path.join(folder,file), main=path.join(folder,"MEMORY.md");
  const words=NOTE_HEAD+"Ship on **Friday**.\r\n  Never later.", index="# Scout\n\n- [How we ship](memory/releases.md): on which day\n  and by whom\n- [Other](memory/other.md)\n\nRead memory/releases.md first.";
  write(target,words); write(main,index); write(path.join(folder,"memory/other.md"),"Other");
  fs.chmodSync(target,0o640);
  const record=await here.start().ready(), route=`kuvo/bots/${id}/memory`;
  const on=f=>fs.existsSync(f)?fs.readFileSync(f,"utf8"):undefined;
  const revision=async f=>(await request(record,"GET",route,undefined,headers)).json.notes.find(n=>n.file===f)?.revision;
  const remove=(body,h=headers)=>request(record,"DELETE",route,body,h);
  const restore=(body,h=headers)=>request(record,"POST",route+"/restore",{id:body},h);
  const first={file,revision:await revision(file),id:"removal-0001"}, trash=path.join(here.home,"trash","notes");
  assert.equal((await remove(first,{})).status,403);
  assert.equal((await restore(first.id,{})).status,403);
  // What can't be removed, or isn't a note.
  assert.equal((await remove({...first,file:"MEMORY.md",revision:await revision("MEMORY.md")})).status,400);
  for(const bad of ["bot.json","memory/../MEMORY.md","memory/..\\MEMORY.md","/MEMORY.md","memory/deep/other.md"]) assert.equal((await remove({...first,file:bad})).status,400,bad);
  for(const bad of ["","short","../../../bots","removal/0001","a".repeat(65)]) assert.equal((await remove({...first,id:bad})).status,400,bad);
  // One the bot changed since it was read stays, and comes back as it is now.
  const changed=await remove({...first,revision:"older"});
  assert.equal(changed.status,409,changed.text);
  assert.ok(changed.json.message&&changed.json.note.revision===first.revision&&changed.json.text.startsWith("Ship on"));
  assert.deepEqual([on(target),on(main),fs.existsSync(path.join(trash,first.id))],[words,index,false]);

  for(let time=0;time<2;time++){
    // Asked again, its answer lost: once is enough.
    const gone=await remove(first);
    assert.deepEqual([gone.status,gone.json],[200,{}],gone.text);
    assert.equal(on(target),undefined);
    assert.equal(on(main),"# Scout\n\n- [Other](memory/other.md)\n\nRead memory/releases.md first.");
    assert.equal(on(path.join(trash,first.id,"releases.md")),words);
  }
  assert.deepEqual((await remove({...first,id:"removal-0002"})).json,{gone:true});
  assert.equal(await revision(file),undefined);
  // The main notes changed since: its line comes back into them as they are.
  write(main,on(main).replace("# Scout\n","# Scout\n\nNew.\n"));
  for(let time=0;time<2;time++){
    const back=await restore(first.id);
    assert.equal(back.status,200,back.text);
    assert.deepEqual([back.json.note.file,back.json.note.revision,back.json.text],[file,first.revision,"Ship on **Friday**.\n  Never later."]);
    assert.equal(on(target),words);
    assert.equal(on(main),index.replace("# Scout\n","# Scout\n\nNew.\n"));
  }
  assert.equal(fs.statSync(target).mode&0o777,0o640);
  assert.equal((await restore("removal-none")).status,404);

  // The bot wrote one by the same name since: neither is lost.
  assert.equal((await remove({...first,id:"removal-0003"})).status,200);
  write(target,"Written again.\n");
  assert.equal((await restore("removal-0003")).status,409);
  assert.deepEqual([on(target),on(path.join(trash,"removal-0003","releases.md"))],["Written again.\n",words]);
  // Its folder and main notes gone altogether: a removed note still comes back.
  fs.rmSync(path.join(folder,"memory"),{recursive:true}); fs.rmSync(main);
  assert.equal((await restore("removal-0003")).status,200);
  assert.equal(on(target),words);
  assert.equal(on(main),"- [How we ship](memory/releases.md): on which day\n  and by whom\n");
  // Two asking at once for the same one: one of them removes it, and it's there to put back.
  const both=await Promise.all(["removal-0004","removal-0005"].map(async each=>({each,reply:await remove({...first,id:each})})));
  assert.deepEqual(both.map(({reply})=>JSON.stringify(reply.json)).sort(),['{"gone":true}',"{}"]);
  assert.equal((await restore(both.find(({reply})=>!reply.json.gone).each)).status,200);
  assert.equal(on(target),words);
});

test("a bot's page opens once it has replied, and with thousands of sessions",{timeout:120000},async t=>{
  const {here,id,session,folder}=await bot(t,"page-after-reply");
  for(let n=0;n<2500;n++) here.agents.seed("ses_done"+n,{directory:folder,title:"Done "+n,created:n+1,updated:n+1,
    metadata:{kuvo:{startedBy:session,by:{bot:id,name:"Scout"},line:[session],depth:1}}});
  here.agents.script("Say it",[{update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text:"The backup finished."}}}]);
  const record=await here.start().ready(), route=`kuvo/bots/${id}/page`;
  const ask=(method,path,body)=>request(record,method,path,body,headers,45000);
  const before=await ask("GET",route);
  assert.equal(before.status,200,before.text);
  const sent=await ask("POST",`kuvo/agents/api/session/${session}/prompt`,{id:"msg_say",text:"Say it"});
  assert.equal(sent.status,200,sent.text);
  await until(async()=>(await ask("GET","kuvo/bots")).json.bots.find(row=>row.id===id)?.lastReply==="The backup finished.","The bot's reply never reached its row.",30000);
  const from=Date.now(), page=await ask("GET",route);
  assert.equal(page.status,200,page.text);
  assert.equal(offShape("GET",route,page),null);
  assert.equal(page.json.bot.lastReply,"The backup finished.");
  assert.ok(page.json.sections.find(section=>section.id==="sessions").rows.length>0);
  assert.ok(page.text.length<200_000,`${page.text.length} bytes`);
  t.diagnostic(`${page.text.length} bytes in ${Date.now()-from} ms`);
  // A change still answers once it has replied.
  const changed=await ask("PATCH",`kuvo/bots/${id}`,{name:"Scout Two"});
  assert.equal(changed.status,200,changed.text);
});

test("what a bot is made of is kept beside its look, through edits by an app that doesn't know it",opts,async t=>{
  const {here,id,folder}=await bot(t,"material"), file=path.join(folder,"bot.json");
  let running=here.start(), ask=here.connect(await running.ready());
  const patch=async look=>{ const said=await ask("PATCH",`kuvo/bots/${id}`,{look},headers); assert.equal(said.status,200,said.text); return said.json.bot.look; };
  const listed=async()=>(await ask("GET","kuvo/bots")).json.bots.find(each=>each.id===id).look;
  const plain={color:"sky",shape:"gem",face:"wink"};
  // One from before materials: said as it was, and only looking at it gives it none.
  assert.deepEqual(await listed(),plain);
  assert.equal((await ask("GET",`kuvo/bots/${id}/page`,undefined,headers)).status,200);
  assert.deepEqual([readJSON(file).look,"material" in readJSON(file)],[plain,false]);
  assert.deepEqual((await ask("GET","kuvo/bots/templates")).json.looks.materials,["flat","plush","sticker","matrix","yarn"]);
  // `look` itself keeps the three parts a version before materials reads and writes.
  assert.deepEqual(await patch({...plain,material:"plush"}),{...plain,material:"plush"});
  assert.deepEqual([readJSON(file).look,readJSON(file).material],[plain,"plush"]);
  assert.deepEqual(await patch({...plain,color:"coral"}),{...plain,color:"coral",material:"plush"},"an older app changes only the colour");
  // One only a newer version knows is kept as it is.
  assert.deepEqual(await patch({...plain,material:"glass"}),{...plain,material:"glass"});
  for (const material of ["", "Not A Word", 7, "x".repeat(25)]) assert.equal((await ask("PATCH",`kuvo/bots/${id}`,{look:{...plain,material}},headers)).status,400);
  await running.stop();
  running=here.start(); ask=here.connect(await running.ready());
  assert.deepEqual(await listed(),{...plain,material:"glass"});
  assert.deepEqual(await patch({...plain,material:"flat"}),plain);
  assert.equal("material" in readJSON(file),false);
});

test("a black or white bot keeps its color beside its look, through edits by an app that doesn't know it",opts,async t=>{
  const {here,id,folder}=await bot(t,"white"), file=path.join(folder,"bot.json");
  let running=here.start(), ask=here.connect(await running.ready());
  const patch=async look=>{ const said=await ask("PATCH",`kuvo/bots/${id}`,{look},headers); assert.equal(said.status,200,said.text); return said.json.bot.look; };
  const listed=async()=>(await ask("GET","kuvo/bots")).json.bots.find(each=>each.id===id).look;
  const plain={color:"graphite",shape:"gem",face:"wink"}, white={...plain,paint:"white"};
  assert.deepEqual((await ask("GET","kuvo/bots/templates")).json.looks.colors.slice(-3),["graphite","black","white"]);
  // Picked by its name, or as the app says it. `look` itself keeps a color every version knows.
  assert.deepEqual(await patch({...plain,color:"black"}),{...plain,paint:"black"});
  assert.deepEqual([readJSON(file).look,readJSON(file).paint],[plain,"black"]);
  assert.deepEqual(await patch({...plain,color:"white"}),white);
  assert.deepEqual(await patch(white),white);
  assert.deepEqual([readJSON(file).look,readJSON(file).paint],[plain,"white"]);
  assert.deepEqual(await patch({...plain,shape:"dome"}),{...white,shape:"dome"},"an app that sees graphite changes only the shape");
  for (const paint of ["", "Not A Word", 7]) assert.equal((await ask("PATCH",`kuvo/bots/${id}`,{look:{...plain,paint}},headers)).status,400);
  await running.stop();
  running=here.start(); ask=here.connect(await running.ready());
  assert.deepEqual(await listed(),{...white,shape:"dome"});
  // Another color takes its place, whoever picks it, and so does graphite where white is known.
  assert.deepEqual(await patch({...plain,color:"coral"}),{...plain,color:"coral"});
  assert.equal("paint" in readJSON(file),false);
  assert.deepEqual(await patch(white),white);
  assert.deepEqual(await patch({...plain,paint:"graphite"}),plain);
  assert.equal("paint" in readJSON(file),false);
  // Black and white are only ever picked: none of the bots made without a look has them.
  // (A few at a time: a busy computer takes longer than a request waits to make them all at once.)
  const made=[];
  for (let first=0; first<24; first+=6) made.push(...await Promise.all(Array.from({length:6},(_,n)=>ask("POST","kuvo/bots",{request:`request-white-${first+n}`,name:`Made ${first+n}`},headers))));
  for (const each of made.filter(each=>each.status===201)) assert.equal(each.json.bot.look.paint,undefined);
});
