// The repository is real, while the coding agent's replies are scripted. The
// test modifies files only in the fixture's own temporary project.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { DatabaseSync } from "node:sqlite";
import { test } from "node:test";
import { boxBinary, request, until } from "./adapter.mjs";
import { changesFiles, headers, result, scriptedClaude, steps, stopFixtureHolders, streams, texts } from "./claude.mjs";

function gitOnFixture(claude) {
  if (process.platform === "win32") {
    const executable = execFileSync("where.exe", ["git"], { encoding: "utf8" }).trim().split(/\r?\n/)[0];
    claude.env.PATH += path.delimiter + path.dirname(executable);
  }
}

import { scriptedAcp, providers } from "./acp.mjs";
import { saveLine } from "./line.mjs";
import { changeUndoNote, forgetUndoNotes, keepUndoNotesInAgent, undoNoted, undoNotes } from "./undo-store.mjs";

for (const side of ["before", "after"]) test(`Redo across a rollback ${side} the project move commits`, {
  timeout: 90000, skip: !process.env.KUVO_LEAD_BIN && "Supply a previous debug release as KUVO_LEAD_BIN",
}, async t => {
  const box = await scriptedClaude();
  t.after(() => box.close());
  gitOnFixture(box);
  const id = "ses_rollback";
  const source = path.join(box.home, "chats", id), destination = path.join(box.home, "other");
  const file = folder => path.join(folder, "a.txt");
  fs.mkdirSync(source, {recursive:true});
  const git = (...args) => execFileSync("git", ["-C", source, ...args], {env:box.env});
  git("init", "-q");
  fs.writeFileSync(file(source), "before\n");
  git("add", "a.txt");
  // Two checkouts share a snapshot store. Restoring into the wrong one
  // would actually change its matching file, even on the older reader.
  git("-c", "user.name=Fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "Start");
  git("worktree", "add", "-q", "--detach", destination);
  fs.writeFileSync(path.join(box.home, "box", "projects.json"),
    JSON.stringify({version:1, projects:[{directory:destination, name:"Destination"}]}));
  box.seed(id, {directory:source, model:"default"});
  box.script("Change files", changesFiles("Working.", "finish-files", streams("$UUID", [{type:"text", text:"Done."}])));
  await box.start();
  await box.prompt(id, "Change files");
  await until(async () => texts(await box.rows(id)).join("").includes("Working."), "The turn did not start.");
  fs.writeFileSync(file(source), "after\n");
  box.go("finish-files");
  const messageID = (await box.idles(id)).find(row => row.type === "user").id;
  const session = path.join(box.home, "agents", "sessions", id);
  await until(() => undoNoted(session, messageID), "The file snapshot did not finish.");
  const ask = (method, route, body) => request(box.listener, method, box.route(id) + route, body, headers, 45000);
  const stage = await ask("POST", "/revert/stage", {messageID});
  assert.equal(stage.status, 200, stage.text);
  assert.equal(fs.readFileSync(file(source), "utf8"), "before\n");
  await box.stop();
  // Only OpenCode conversations can change projects. The completed file
  // edit used the scripted worker, so this move requires no model or login.
  const header = path.join(session, "session.json");
  const saved = JSON.parse(fs.readFileSync(header));
  saved.model = {providerID:"opencode", id:"test"};
  delete saved.contextModel;
  fs.writeFileSync(header, JSON.stringify(saved));
  box.env.KUVO_TEST_SEND_STOP = `project-${side}-header`;
  await box.start();
  await request(box.listener, "POST", `kuvo/sessions/${id}/move`, {directory:destination}, headers, 45000)
    .then(reply => assert.fail(`Move returned ${reply.status} ${reply.text}`), () => {});
  await box.stop();
  delete box.env.KUVO_TEST_SEND_STOP;
  assert.equal(JSON.parse(fs.readFileSync(path.join(session, "agent.json"))).movingTo, destination);
  assert.equal(JSON.parse(fs.readFileSync(header)).location.directory, side === "before" ? source : destination);
  await box.start(boxBinary(process.env.KUVO_LEAD_BIN));
  if (side === "before") {
    const redo = await ask("DELETE", "/revert");
    assert.equal(redo.status, 200, redo.text);
    assert.equal(fs.readFileSync(file(source), "utf8"), "after\n");
  } else {
    assert.equal((await box.session(id)).revert ?? null, null);
    assert.equal(fs.readFileSync(file(source), "utf8"), "before\n");
  }
  assert.equal(fs.readFileSync(file(destination), "utf8"), "before\n");
});


test("Undo and Redo restore the turn's repository files without changing the Git index or unrelated edits", { timeout: 120000 }, async () => {
  const claude = await scriptedClaude();
  gitOnFixture(claude);
  const id = "ses_undo_repo";
  try {
    const folder = path.join(claude.home, "projects", id);
    fs.mkdirSync(folder, { recursive: true });
    const git = (...args) => execFileSync("git", ["-C", folder, ...args], { env: claude.env, encoding: "utf8" });
    const write = (name, text) => fs.writeFileSync(path.join(folder, name), text);
    const read = name => fs.readFileSync(path.join(folder, name), "utf8");
    git("init", "-q");
    write("a.txt", "before\n");
    write("other.txt", "unrelated\n");
    write(".gitignore", "ignored.txt\n");
    write("ignored.txt", "untouched\n");
    git("add", "a.txt", "other.txt", ".gitignore");
    const index = git("ls-files", "--stage");
    claude.seed(id, { directory: folder, model: "default" });
    claude.script("Change files", changesFiles("Working.", "finish-files", streams("$UUID", [{ type: "text", text: "Done." }])));
    await claude.start();
    await claude.prompt(id, "Change files");
    await until(async () => texts(await claude.rows(id)).join("").includes("Working."), "The turn did not start.");
    write("a.txt", "after\n");
    write("made.txt", "new\n");
    claude.go("finish-files");
    const rows = await claude.idles(id);
    const messageID = rows.find(row => row.type === "user").id;
    await until(() => {
      const file = path.join(claude.home, "agents", "sessions", id, "agent.json");
      try { return undoNoted(path.dirname(file), messageID); }
      catch { return false; }
    }, "The turn's file snapshot was not finalized.", 30000);
    write("other.txt", "edited independently\n");
    const ask = (method, route, body) => request(claude.listener, method, claude.route(id) + route, body, headers, 45000);
    const undo = await ask("POST", "/revert/stage", { messageID });
    assert.equal(undo.status, 200, undo.text);
    assert.equal(undo.json.data.messageID, messageID);
    const summarize = await claude.compact(id);
    assert.equal(summarize.status, 400, summarize.text);
    assert.match(summarize.text, /Redo what you undid or send a message first/);
    assert.equal(read("a.txt"), "before\n");
    assert.equal(fs.existsSync(path.join(folder, "made.txt")), false);
    assert.equal(read("other.txt"), "edited independently\n");
    assert.equal(read("ignored.txt"), "untouched\n");
    assert.equal(git("ls-files", "--stage"), index);
    const redo = await ask("DELETE", "/revert");
    assert.equal(redo.status, 200, redo.text);
    assert.equal(read("a.txt"), "after\n");
    assert.equal(read("made.txt"), "new\n");
    assert.equal(read("other.txt"), "edited independently\n");
    assert.equal(git("ls-files", "--stage"), index);

    // Redo leaves what you changed since the Undo, and says so.
    assert.equal((await ask("POST", "/revert/stage", { messageID })).status, 200);
    write("a.txt", "yours\n");
    const left = await ask("DELETE", "/revert");
    assert.equal(left.status, 200, left.text);
    assert.deepEqual(left.json.data.left, ["a.txt"]);
    assert.match(left.json.data.warning, /^a\.txt stays as it is now/);
    assert.equal(read("a.txt"), "yours\n");
    assert.equal(read("made.txt"), "new\n");
    write("a.txt", "after\n");

    // The next prompt makes the staged Undo permanent and starts a fresh native conversation.
    const again = await ask("POST", "/revert/stage", { messageID });
    assert.equal(again.status, 200, again.text);
    claude.script("Continue here", [
      ...streams("$UUID", [{ type: "text", text: "Started from here." }]),
      result(["$UUID"]),
    ]);
    await claude.prompt(id, "Continue here");
    const final = await until(async () => {
      const messages = await claude.rows(id);
      return messages.at(-1)?.type === "idle" && texts(messages).join("").includes("Started from here.") && messages;
    }, "The conversation did not continue after Undo.", 30000);
    assert.deepEqual(final.filter(row => row.type === "user").map(row => row.text.split("\n")[0]), ["Continue here"]);
    // (Claude Code itself still holds what was undone unless it starts over: a new one, not
    // resuming the old conversation, and the old one gone. #5237 asked whether it does.)
    const heard = claude.heard();
    const took = text => heard.find(line => line.type === "user" && JSON.stringify(line.message?.content ?? "").includes(text))?.pid;
    const [before, after] = [took("Change files"), took("Continue here")];
    assert.ok(before && after, JSON.stringify(heard.filter(line => line.type === "user")));
    assert.notEqual(after, before, "The Claude Code that held the undone turn took the next message.");
    const started = heard.find(line => line.pid === after && line.argv);
    assert.ok(started && !started.argv.includes("--resume"), JSON.stringify(started?.argv));
    const gone = pid => { try { process.kill(pid, 0); return false; } catch (error) { return error.code === "ESRCH"; } };
    await until(() => gone(before), "The Claude Code that held the undone turn still runs.");
    assert.equal(read("a.txt"), "before\n");
    assert.equal(fs.existsSync(path.join(folder, "made.txt")), false);
    assert.equal(read("other.txt"), "edited independently\n");
  } catch (error) {
    throw new Error([error.message, claude.log(), JSON.stringify(claude.heard().slice(-8))].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
});

test("Undo in a repository subfolder leaves ignored files, the rest of the repository and nested repositories alone", { timeout: 120000 }, async () => {
  const claude = await scriptedClaude();
  gitOnFixture(claude);
  const id = "ses_undo_subfolder";
  try {
    const root = path.join(claude.home, "projects", id);
    const folder = path.join(root, "sub");
    const nested = path.join(folder, "nested");
    fs.mkdirSync(nested, { recursive: true });
    const git = (directory, ...args) => execFileSync("git", ["-C", directory, ...args], { env: claude.env, encoding: "utf8" });
    const write = (where, text) => fs.writeFileSync(path.join(root, where), text);
    const read = where => fs.readFileSync(path.join(root, where), "utf8");
    git(root, "init", "-q");
    git(nested, "init", "-q");
    write("sub/nested/kept", "nested\n");
    git(nested, "add", "kept");
    git(nested, "-c", "user.name=Fixture", "-c", "user.email=fixture@localhost", "commit", "-qm", "Start");
    write("sub/.gitignore", "ignored.txt\n");
    write("sub/ignored.txt", "kept before\n");
    write("sub/change.txt", "old\n");
    write("outside.txt", "outside\n");
    claude.seed(id, { directory: folder, model: "default" });
    claude.script("Change locally", changesFiles("Working.", "subfolder-finish"));
    await claude.start();
    await claude.prompt(id, "Change locally");
    await until(async () => texts(await claude.rows(id)).join("").includes("Working."), "The turn did not start.");
    write("sub/change.txt", "new\n");
    write("sub/.gitignore", "");
    write("sub/ignored.txt", "kept after\n");
    write("sub/nested/kept", "nested after\n");
    write("outside.txt", "outside after\n");
    claude.go("subfolder-finish");
    const rows = await claude.idles(id);
    const messageID = rows.find(row => row.type === "user").id;
    await until(() => {
      try {
        return undoNoted(path.join(claude.home, "agents", "sessions", id), messageID);
      } catch { return false; }
    }, "The turn's file snapshot was not finalized.", 30000);
    const undo = await request(claude.listener, "POST", claude.route(id) + "/revert/stage", { messageID }, headers, 45000);
    assert.equal(undo.status, 200, undo.text);
    assert.equal(read("sub/change.txt"), "old\n");
    assert.equal(read("sub/.gitignore"), "ignored.txt\n");
    assert.equal(read("sub/ignored.txt"), "kept after\n");
    assert.equal(read("sub/nested/kept"), "nested after\n");
    assert.equal(read("outside.txt"), "outside after\n");
  } catch (error) {
    throw new Error([error.message, claude.log(), JSON.stringify(claude.heard().slice(-8))].join("\n"), { cause: error });
  } finally {
    await claude.close();
  }
});

test("Undo from a steered message restores the repository as it was before that message", {timeout:120000},async()=>{
  const {scriptedCodex}=await import("./codex.mjs");
  const codex=await scriptedCodex();gitOnFixture(codex);
  const id="ses_steeredUndo", first="msg_beforeSteer", steer="msg_steeredUndo";
  try{
    const folder=path.join(codex.home,"projects",id);fs.mkdirSync(folder,{recursive:true});
    const git=(...args)=>execFileSync("git",["-C",folder,...args],{env:codex.env,encoding:"utf8"});
    const write=(name,text)=>fs.writeFileSync(path.join(folder,name),text);
    const read=name=>fs.readFileSync(path.join(folder,name),"utf8");
    git("init","-q");write("a.txt","before\n");write("other.txt","unrelated\n");git("add","a.txt","other.txt");const index=git("ls-files","--stage");
    codex.seed(id,{directory:folder});
    const runs=(id,until)=>[["item/started",{item:{type:"commandExecution",id,command:id}}],{until},["item/completed",{item:{type:"commandExecution",id,command:id,status:"completed",exitCode:0,aggregatedOutput:""}}]];
    codex.script("First edits",[{names:true},["item/completed",{item:{type:"agentMessage",id:"first",text:"Working."}}],...runs("make","read-steer"),{reads:true},{until:"think"},...runs("again","finish-edits"),["item/completed",{item:{type:"agentMessage",id:"final",text:"Done."}}]]);
    await codex.start();
    const ask=(method,route,body)=>request(codex.listener,method,codex.route(id)+route,body,headers,45000);
    assert.equal((await ask("POST","/prompt",{id:first,text:"First edits"})).status,200);
    await until(async()=>texts(await codex.rows(id)).join("").includes("Working."),"The first turn didn't start.");
    const sent=await ask("POST","/prompt",{id:steer,text:"Second edits",delivery:"steer"});assert.equal(sent.status,200,sent.text);
    await until(()=>codex.sent("turn/steer").some(row=>JSON.stringify(row.params).includes("Second edits")),"Codex never received the steer.");
    // What the agent changes before it reads the message stays; what comes after goes.
    write("a.txt","middle\n");codex.go("read-steer");
    await until(async()=> (await codex.rows(id)).some(row=>row.id===steer),"The steered message wasn't recorded.");
    const file=path.join(codex.home,"agents/sessions",id,"agent.json");
    const note=()=>{try{return undoNotes(path.dirname(file))[steer]}catch{}};
    // (Its next tool comes a while after it read the message, as an agent's does: one that starts before
    // Git is done leaves the message unsure, and Undo leaves the files and says so.)
    await until(()=>note()?.before&&!note().unsure,()=>"The files weren't kept as the message was read: "+JSON.stringify(note()));
    codex.go("think");
    write("a.txt","after\n");write("made.txt","new\n");codex.go("finish-edits");await codex.idles(id);
    await until(()=>Array.isArray(note()?.files),"The steered snapshot wasn't finalized.",10000);
    write("other.txt","unrelated change\n");
    const undo=await ask("POST","/revert/stage",{messageID:steer});assert.equal(undo.status,200,undo.text);
    assert.equal(read("a.txt"),"middle\n",undo.text);assert.equal(fs.existsSync(path.join(folder,"made.txt")),false);assert.equal(read("other.txt"),"unrelated change\n");assert.equal(git("ls-files","--stage"),index);
    const redo=await ask("DELETE","/revert");assert.equal(redo.status,200,redo.text);assert.equal(read("a.txt"),"after\n");assert.equal(read("made.txt"),"new\n");
  }catch(error){throw new Error([error.message,codex.log(),JSON.stringify(codex.heard().slice(-8))].join("\n"),{cause:error});
  }finally{await codex.close();}
});

test("a recent interrupted snapshot can be undone, but an old one leaves later edits alone", {timeout:120000},async()=>{
  const claude=await scriptedClaude();gitOnFixture(claude);
  const cases=[{id:"ses_recentCut",message:"Recent cut",old:false},{id:"ses_oldCut",message:"Old cut",old:true}];
  try{
    for(const item of cases){
      item.folder=path.join(claude.home,"projects",item.id);fs.mkdirSync(item.folder,{recursive:true});
      execFileSync("git",["-C",item.folder,"init","-q"],{env:claude.env});
      fs.writeFileSync(path.join(item.folder,"a.txt"),"before\n");claude.seed(item.id,{directory:item.folder,model:"default"});
      claude.script("First "+item.message,changesFiles("First change.",item.id+"-first"));
      claude.script(item.message,changesFiles("Working.",item.id+"-finish"));
    }
    await claude.start();
    for(const item of cases){
      await claude.prompt(item.id,"First "+item.message);await until(async()=>texts(await claude.rows(item.id)).join("").includes("First change."),"The first turn didn't start.");
      fs.writeFileSync(path.join(item.folder,"a.txt"),"middle\n");
      if(process.platform!=="win32")fs.writeFileSync(path.join(item.folder,":(new)"),"literal git path\n");
      claude.go(item.id+"-first");const earlier=await claude.idles(item.id);item.first=earlier.find(row=>row.type==="user").id;
      await claude.prompt(item.id,item.message);await until(async()=>texts(await claude.rows(item.id)).join("").includes("Working."),"The turn didn't start.");
      fs.writeFileSync(path.join(item.folder,"a.txt"),"changed\n");claude.go(item.id+"-finish");
      const rows=await claude.idles(item.id,2);item.input=rows.findLast(row=>row.type==="user").id;
      assert.equal(rows.at(-1).type,"idle");item.rows=rows.slice(0,-1);
      item.record=path.join(claude.home,"agents/sessions",item.id);item.file=path.join(item.record,"agent.json");
      await until(()=>undoNoted(item.record,item.input),"The original snapshot didn't finish.");
    }
    await claude.stop();
    // A hard resident stop on Windows can leave the completed Claude turn's holder
    // available for replay. This case restores an interrupted portable transcript,
    // not a still-recoverable native turn. End the fixture holders before rewriting it.
    await stopFixtureHolders(claude.home);
    // The before-tree is real. Recreate only the durable state an unexpected stop can leave.
    for(const item of cases){
      keepUndoNotesInAgent(item.record);const agent=JSON.parse(fs.readFileSync(item.file,"utf8"));delete agent.snapshots[item.input].files;fs.writeFileSync(item.file,JSON.stringify(agent));
      const headerFile=path.join(item.record,"session.json"),head=JSON.parse(fs.readFileSync(headerFile,"utf8"));delete head.outcome;delete head.time.idle;fs.writeFileSync(headerFile,JSON.stringify(head));
      // A legacy portable array is a valid saved layout too. Avoid mixing two SQLite runtimes
      // in the fixture; the snapshot's real before tree and original message IDs stay intact.
      for(const file of ["messages-v1.sqlite","messages-v1.sqlite-wal","messages-v1.sqlite-shm"])fs.rmSync(path.join(item.record,file),{force:true});
      fs.writeFileSync(path.join(item.record,"messages.json"),JSON.stringify(item.rows));
      if(item.old){const past=new Date(Date.now()-5*60*1000);for(const name of ["messages-v1.sqlite","messages-v1.sqlite-wal","messages.json"]){const file=path.join(item.record,name);if(fs.existsSync(file))fs.utimesSync(file,past,past);}fs.writeFileSync(path.join(item.folder,"a.txt"),"my later edit\n");}
    }
    await claude.start();
    for(const item of cases){
      await claude.rows(item.id);
      await until(()=>{try{const note=undoNotes(item.record)[item.input];return item.old?note.failed===true:Array.isArray(note.files)}catch{return false}},()=>{let note,header;try{note=undoNotes(item.record)[item.input];header=JSON.parse(fs.readFileSync(path.join(item.record,"session.json"),"utf8"));}catch{}return ["The interrupted snapshot wasn't settled: "+item.id,JSON.stringify({old:item.old,input:item.input,note,time:header?.time,outcome:header?.outcome}),claude.log()].join("\n");},20000);
      const undo=await request(claude.listener,"POST",claude.route(item.id)+"/revert/stage",{messageID:item.first},headers,45000);
      assert.equal(undo.status,200,undo.text);
      if (item.old) {
        assert.equal(undo.json.data.canRestoreFiles, false);
        assert.equal(undo.json.data.canRestoreConversation, true);
        assert.match(undo.json.data.warning, /your files stay as they are now/);
      }
      assert.equal(fs.readFileSync(path.join(item.folder,"a.txt"),"utf8"),item.old?"my later edit\n":"before\n");
      if(process.platform!=="win32")assert.equal(fs.existsSync(path.join(item.folder,":(new)")),item.old);
    }
  }catch(error){throw new Error(error.message+"\n"+claude.log(),{cause:error});}finally{await claude.close();}
});

test("Undo shows the file's own lines, and literal Git pathspec-looking names are restored or removed", {timeout:120000},async()=>{
  const claude=await scriptedClaude();gitOnFixture(claude);
  const id="ses_undoGitLines",folder=path.join(claude.home,"project-lines"),settings=path.join(claude.home,"gitconfig");
  const literal=":(new)";
  try{
    fs.mkdirSync(folder,{recursive:true});
    fs.writeFileSync(settings,"[diff]\n\tsuppressBlankEmpty = true\n[diff \"shout\"]\n\ttextconv = tr a-z A-Z <\n");
    claude.env.GIT_CONFIG_GLOBAL=settings;
    execFileSync("git",["-C",folder,"init","-q"],{env:claude.env});
    fs.writeFileSync(path.join(folder,".gitattributes"),"*.txt diff=shout\n");
    fs.writeFileSync(path.join(folder,"a.txt"),"one\n\ntwo\n");
    claude.seed(id,{directory:folder,model:"opus"});
    claude.script("Change the file",changesFiles("Editing.","lines-changed"));
    await claude.start();await claude.prompt(id,"Change the file");
    await until(async()=>texts(await claude.rows(id)).includes("Editing."),()=>claude.log());
    fs.writeFileSync(path.join(folder,"a.txt"),"one\n\nthree\n");
    if(process.platform!=="win32")fs.writeFileSync(path.join(folder,literal),"made\n");
    claude.go("lines-changed");
    const rows=await claude.idles(id);const messageID=rows.find(row=>row.type==="user").id;
    const saved=path.join(claude.home,"agents/sessions",id,"agent.json");
    await until(()=>{return undoNoted(path.dirname(saved),messageID);},()=>claude.log(),30000);
    const undo=await request(claude.listener,"POST",claude.route(id)+"/revert/stage",{messageID},headers,45000);
    assert.equal(undo.status,200,undo.text);
    const patch=undo.json.data.files.find(diff=>path.basename(diff.file??diff.path??"")==="a.txt")?.patch;
    assert.ok(patch,undo.text);assert.ok(patch.includes("\n one\n \n-two\n+three"),patch);
    assert.equal(fs.readFileSync(path.join(folder,"a.txt"),"utf8"),"one\n\ntwo\n");
    if(process.platform!=="win32")assert.ok(!fs.existsSync(path.join(folder,literal)));
    const redo=await request(claude.listener,"DELETE",claude.route(id)+"/revert",undefined,headers,45000);
    assert.equal(redo.status,200,redo.text);
    assert.equal(fs.readFileSync(path.join(folder,"a.txt"),"utf8"),"one\n\nthree\n");
    if(process.platform!=="win32")assert.equal(fs.readFileSync(path.join(folder,literal),"utf8"),"made\n");
  }finally{await claude.close();}
});

test("Undo keeps a held queue stopped until Resume, so it is not made final immediately", {timeout:120000},async()=>{
  const claude=await scriptedClaude();gitOnFixture(claude);
  const id="ses_undoHeld",folder=path.join(claude.home,"held-project"),file=path.join(folder,"a.txt");
  const api=(method,suffix,body)=>request(claude.listener,method,"kuvo/sessions/"+id+suffix,body,headers,45000);
  try{
    fs.mkdirSync(folder,{recursive:true});execFileSync("git",["-C",folder,"init","-q"],{env:claude.env});
    fs.writeFileSync(file,"one\n");claude.seed(id,{directory:folder,model:"opus"});
    claude.script("Change it",changesFiles("Changing.","first-changed"));
    claude.script("Work again",[...streams("$UUID",[{type:"text",text:"Working."}]),{until:"never-finish"}]);
    claude.script("Waits here",[...streams("$UUID",[{type:"text",text:"Resumed."}]),result(["$UUID"])]);
    await claude.start();await claude.prompt(id,"Change it");
    await until(async()=>texts(await claude.rows(id)).includes("Changing."),()=>claude.log());
    fs.writeFileSync(file,"two\n");claude.go("first-changed");const first=await claude.idles(id);
    const earlier=first.find(row=>row.type==="user").id;
    await claude.prompt(id,"Work again");
    await until(async()=>texts(await claude.rows(id)).includes("Working."),()=>claude.log());
    const queued=await api("POST","/queue/add",{id:"msg_undoWaits",text:"Waits here",delivery:"queue"});
    assert.equal(queued.status,200,queued.text);
    const stopped=await api("POST","/stop");assert.equal(stopped.status,200,stopped.text);
    await claude.idles(id,2);
    const undo=await request(claude.listener,"POST",claude.route(id)+"/revert/stage",{messageID:earlier},headers,45000);
    assert.equal(undo.status,200,undo.text);
    assert.equal(fs.readFileSync(file,"utf8"),"one\n");
    const queue=await api("GET","/queue?items=1");
    assert.equal(queue.json.paused,true,queue.text);
    const inbox=await request(claude.listener,"GET",claude.route(id)+"/inbox",undefined,headers);assert.equal(inbox.status,200,inbox.text);
    assert.deepEqual(inbox.json.data.map(item=>item.id),["msg_undoWaits"]);
    const head=await request(claude.listener,"GET",claude.route(id),undefined,headers);
    assert.equal(head.json.data.revert.messageID,earlier);
    assert.ok(!(await claude.rows(id)).some(row=>row.id==="msg_undoWaits"));
    const resume=await api("POST","/queue/resume");assert.equal(resume.status,200,resume.text);
    const final=await until(async()=>{const rows=await claude.rows(id);return rows.at(-1)?.outcome==="succeeded"&&texts(rows).includes("Resumed.")&&rows;},()=>claude.log(),30000);
    assert.deepEqual(final.filter(row=>row.type==="user").map(row=>row.id),["msg_undoWaits"]);
    assert.equal(fs.readFileSync(file,"utf8"),"one\n");
  }finally{await claude.close();}
});

test("a message sent while a stopped turn's file snapshot is closing goes exactly once after it", {
  skip:process.platform==="win32"&&"The controlled Git shim is a Unix fixture.",timeout:120000,
},async()=>{
  const claude=await scriptedClaude();
  const id="ses_undoFinishSend",folder=path.join(claude.home,"finish-project"),gate=path.join(claude.home,"git-gate"),bin=path.join(claude.home,"git-bin");
  const real=execFileSync("which",["git"],{encoding:"utf8"}).trim();
  const marker=name=>path.join(gate,name);
  try{
    fs.mkdirSync(folder,{recursive:true});fs.mkdirSync(gate,{recursive:true});fs.mkdirSync(bin,{recursive:true});
    execFileSync(real,["-C",folder,"init","-q"],{env:claude.env});
    fs.writeFileSync(path.join(folder,"a.txt"),"before\n");
    fs.writeFileSync(path.join(bin,"git"),`#!/bin/sh
if [ -f "$KUVO_TEST_GIT_GATE/block" ]; then
  for arg in "$@"; do
    if [ "$arg" = write-tree ]; then
      : > "$KUVO_TEST_GIT_GATE/started"
      while [ ! -f "$KUVO_TEST_GIT_GATE/release" ]; do sleep 0.02; done
      break
    fi
  done
fi
exec "$KUVO_TEST_GIT_REAL" "$@"
`,{mode:0o700});
    claude.env.PATH=bin+path.delimiter+claude.env.PATH;
    claude.env.KUVO_TEST_GIT_GATE=gate;claude.env.KUVO_TEST_GIT_REAL=real;
    claude.seed(id,{directory:folder,model:"opus"});
    claude.script("Work",[...streams("$UUID",[{type:"text",text:"Working."}]),{until:"never-finish"}]);
    claude.script("Now this",[...streams("$UUID",[{type:"text",text:"Next is done."}]),result(["$UUID"])]);
    await claude.start();await claude.prompt(id,"Work");
    await until(async()=>texts(await claude.rows(id)).includes("Working."),()=>claude.log());
    fs.writeFileSync(path.join(folder,"a.txt"),"after\n");fs.writeFileSync(marker("block"),"");
    const stopped=claude.interrupt(id);
    await until(()=>fs.existsSync(marker("started")),()=>claude.log(),20000);
    await claude.prompt(id,"Now this");
    const heard=()=>claude.heard().filter(row=>row.type==="user"&&row.message?.content?.some(part=>part.type==="text"&&part.text.includes("Now this")));
    assert.equal(heard().length,0);
    fs.writeFileSync(marker("release"),"");
    await stopped;
    const resultRows=await claude.idles(id,2);
    assert.equal(resultRows.at(-1).outcome,"succeeded");
    assert.equal(resultRows.filter(row=>row.type==="user"&&row.text.startsWith("Now this")).length,1);
    assert.equal(heard().length,1);
    assert.equal(fs.readFileSync(path.join(folder,"a.txt"),"utf8"),"after\n");
  }finally{
    // Always let the fixture Git process leave, even on failed assertions.
    if(fs.existsSync(gate))fs.writeFileSync(marker("release"),"");
    await claude.close();
  }
});

test("Undo restores a replaced file and link without deleting through that link", {timeout:120000},async()=>{
  const claude=await scriptedClaude();gitOnFixture(claude);
  const id="ses_undoLink",folder=path.join(claude.home,"link-project"),outside=path.join(claude.home,"outside-fixture");
  const config=path.join(folder,"config"),lib=path.join(folder,"lib");
  try{
    fs.mkdirSync(folder,{recursive:true});fs.mkdirSync(outside,{recursive:true});
    execFileSync("git",["-C",folder,"init","-q"],{env:claude.env});
    fs.writeFileSync(config,"plain\n");fs.writeFileSync(path.join(outside,"lib.js"),"keep me\n");
    if(process.platform!=="win32")fs.symlinkSync(outside,lib);
    claude.seed(id,{directory:folder,model:"opus"});
    claude.script("Vendor the files",changesFiles("Working.","vendor-made"));
    await claude.start();await claude.prompt(id,"Vendor the files");
    await until(async()=>texts(await claude.rows(id)).includes("Working."),()=>claude.log());
    fs.unlinkSync(config);fs.mkdirSync(config);fs.writeFileSync(path.join(config,"main.json"),"{}\n");
    if(process.platform!=="win32"){
      fs.unlinkSync(lib);fs.mkdirSync(lib);fs.writeFileSync(path.join(lib,"lib.js"),"copy\n");
    }
    claude.go("vendor-made");const rows=await claude.idles(id);const messageID=rows.find(row=>row.type==="user").id;
    const saved=path.join(claude.home,"agents/sessions",id,"agent.json");
    await until(()=>{return undoNoted(path.dirname(saved),messageID);},()=>claude.log(),30000);
    const undo=await request(claude.listener,"POST",claude.route(id)+"/revert/stage",{messageID},headers,45000);
    assert.equal(undo.status,200,undo.text);assert.equal(fs.readFileSync(config,"utf8"),"plain\n");
    if(process.platform!=="win32"){assert.ok(fs.lstatSync(lib).isSymbolicLink());assert.equal(fs.readlinkSync(lib),outside);}
    assert.equal(fs.readFileSync(path.join(outside,"lib.js"),"utf8"),"keep me\n");
    const redo=await request(claude.listener,"DELETE",claude.route(id)+"/revert",undefined,headers,45000);
    assert.equal(redo.status,200,redo.text);assert.equal(fs.readFileSync(path.join(config,"main.json"),"utf8"),"{}\n");
    if(process.platform!=="win32"){assert.ok(fs.lstatSync(lib).isDirectory());assert.equal(fs.readFileSync(path.join(lib,"lib.js"),"utf8"),"copy\n");}
    assert.equal(fs.readFileSync(path.join(outside,"lib.js"),"utf8"),"keep me\n");
  }finally{await claude.close();}
});

for(const during of [true,false])test(during?"an agent's own turn during Undo is turned away without committing the Undo":"an agent's own turn after Undo is staged is turned away without committing it",{
  skip:process.platform==="win32"&&"The controlled Git shim is a Unix fixture.",timeout:120000
},async()=>{
  const acp=await scriptedAcp();
  const id="ses_undoOwn"+(during?"During":"After"),folder=path.join(acp.home,"own-project"),gate=path.join(acp.home,"git-gate"),bin=path.join(acp.home,"git-bin");
  const real=execFileSync("which",["git"],{encoding:"utf8"}).trim(),marker=name=>path.join(gate,name);
  try{
    fs.mkdirSync(folder,{recursive:true});fs.mkdirSync(gate,{recursive:true});fs.mkdirSync(bin,{recursive:true});
    execFileSync(real,["-C",folder,"init","-q"],{env:acp.env});fs.writeFileSync(path.join(folder,"a.txt"),"before\n");
    fs.writeFileSync(path.join(bin,"git"),`#!/bin/sh
if [ -f "$KUVO_TEST_GIT_GATE/block" ]; then
  for arg in "$@"; do
    if [ "$arg" = ls-tree ]; then
      : > "$KUVO_TEST_GIT_GATE/started"
      while [ ! -f "$KUVO_TEST_GIT_GATE/release" ]; do sleep 0.02; done
      break
    fi
  done
fi
exec "$KUVO_TEST_GIT_REAL" "$@"
`,{mode:0o700});
    acp.env.PATH=bin+path.delimiter+acp.env.PATH;acp.env.KUVO_TEST_GIT_GATE=gate;acp.env.KUVO_TEST_GIT_REAL=real;
    acp.seed(id,providers.agy,{directory:folder});
    const words=text=>({update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}});
    const runs=status=>({update:{sessionUpdate:status==="in_progress"?"tool_call":"tool_call_update",toolCallId:"make",kind:"execute",title:"Run make",status}});
    acp.script("Change my file",[words("Working."),runs("in_progress"),{until:"finish"},runs("completed"),words("Done."),{own:{until:"own-go",steps:[words("A background task carried on.")]}}]);
    await acp.start();await acp.prompt(id,"Change my file");
    await until(async()=>texts(await acp.rows(id)).join("").includes("Working."),()=>acp.log(),30000);
    fs.writeFileSync(path.join(folder,"a.txt"),"after\n");acp.go("finish");
    const rows=await acp.idles(id);const messageID=rows.find(row=>row.type==="user").id;
    await until(()=>{
      return undoNoted(path.join(acp.home,"agents/sessions",id),messageID);
    },()=>acp.log(),30000);
    if(during)fs.writeFileSync(marker("block"),"");
    const stage=request(acp.listener,"POST",acp.route(id)+"/revert/stage",{messageID},headers,45000);
    if(during){
      await until(()=>fs.existsSync(marker("started")),()=>acp.log(),20000);
      acp.go("own-go");
      await until(()=>acp.heard().some(row=>row.ownTurn), "The native own-turn frames did not reach the pipe.");
      fs.writeFileSync(marker("release"),"");
    }
    const staged=await stage;assert.equal(staged.status,200,staged.text);
    if(!during)acp.go("own-go");
    await until(()=>acp.sent("session/cancel").length>0,()=>["The agent was not turned away.",JSON.stringify(acp.heard().slice(-5)),acp.log()].join("\n"),15000);
    const head=await request(acp.listener,"GET",acp.route(id),undefined,headers);assert.equal(head.json.data.revert.messageID,messageID);
    assert.equal(fs.readFileSync(path.join(folder,"a.txt"),"utf8"),"before\n");
    assert.equal((await acp.rows(id)).filter(row=>row.type==="idle").length,1);
    assert.doesNotMatch(texts(await acp.rows(id)).join(""),/A background task carried on/);
  }finally{if(fs.existsSync(gate))fs.writeFileSync(marker("release"),"");await acp.close();}
});

test("Stop before a native own turn is taken interrupts it even during repository capture",{skip:process.platform==="win32"&&"The controlled Git shim is a Unix fixture.",timeout:90000},async()=>{
  const acp=await scriptedAcp();
  const id="ses_ownStopCapture",folder=path.join(acp.home,"own-project"),gate=path.join(acp.home,"git-gate"),bin=path.join(acp.home,"git-bin");
  const real=execFileSync("which",["git"],{encoding:"utf8"}).trim(),marker=name=>path.join(gate,name);
  try{
    fs.mkdirSync(folder,{recursive:true});fs.mkdirSync(gate,{recursive:true});fs.mkdirSync(bin,{recursive:true});
    execFileSync(real,["-C",folder,"init","-q"],{env:acp.env});fs.writeFileSync(path.join(folder,"a.txt"),"before\n");
    fs.writeFileSync(path.join(bin,"git"),`#!/bin/sh
if [ -f "$KUVO_TEST_GIT_GATE/block" ]; then
  for arg in "$@"; do
    # Every snapshot stages its files. An unchanged index can skip write-tree.
    if [ "$arg" = add ]; then
      : > "$KUVO_TEST_GIT_GATE/started"
      while [ ! -f "$KUVO_TEST_GIT_GATE/release" ]; do sleep 0.02; done
      break
    fi
  done
fi
exec "$KUVO_TEST_GIT_REAL" "$@"
`,{mode:0o700});
    acp.env.PATH=bin+path.delimiter+acp.env.PATH;acp.env.KUVO_TEST_GIT_GATE=gate;acp.env.KUVO_TEST_GIT_REAL=real;
    acp.seed(id,providers.agy,{directory:folder});
    const words=text=>({update:{sessionUpdate:"agent_message_chunk",content:{type:"text",text}}});
    const runs=status=>({update:{sessionUpdate:status==="in_progress"?"tool_call":"tool_call_update",toolCallId:"make",kind:"execute",title:"Run make",status}});
    acp.script("Change my file",[words("Working."),runs("in_progress"),{until:"finish"},runs("completed"),words("Done."),{own:{until:"own-go",steps:[words("A background task carried on.")]}}]);
    await acp.start();await acp.prompt(id,"Change my file");
    await until(async()=>texts(await acp.rows(id)).join("").includes("Working."),()=>acp.log(),30000);
    fs.writeFileSync(path.join(folder,"a.txt"),"after\n");acp.go("finish");
    const rows=await acp.idles(id);const messageID=rows.find(row=>row.type==="user").id;
    await until(()=>{
      return undoNoted(path.join(acp.home,"agents/sessions",id),messageID);
    },()=>acp.log(),30000);
    fs.writeFileSync(marker("block"),"");acp.go("own-go");
    await until(()=>fs.existsSync(marker("started")),()=>["Own-turn snapshot didn't start.",JSON.stringify(acp.heard().slice(-5)),acp.log()].join("\n"),15000);
    const stopped=await request(acp.listener,"POST",acp.route(id)+"/interrupt",{},headers,20000);assert.equal(stopped.status,200,stopped.text);
    fs.writeFileSync(marker("release"),"");
    await until(()=>acp.sent("session/cancel").length>0,()=>["The agent was not turned away.",JSON.stringify(acp.heard().slice(-5)),acp.log()].join("\n"),15000);
    const completed=await acp.idles(id,2);assert.equal(completed.at(-1).outcome,"interrupted");
    assert.doesNotMatch(texts(completed).join(""),/A background task carried on/);
    const synthetic=completed.filter(row=>row.type==="synthetic");assert.equal(synthetic.length,1);assert.equal(synthetic[0].metadata?.source,"agent");
  }finally{if(fs.existsSync(gate))fs.writeFileSync(marker("release"),"");await acp.close();}
});

for (const scenario of ["expired", "missing", "redo"]) {
  const missing = scenario !== "expired";
  test(scenario === "redo" ? "Redo refuses to claim files were restored when its store has gone" :
    `Undo warns before confirming when ${missing ? "the store is missing" : "the message is older than seven days"}`, {
    timeout: 120000,
  }, async () => {
    const claude = await scriptedClaude();
    gitOnFixture(claude);
    const id = "ses_expiredUndo", folder = path.join(claude.home, "project");
    const file = path.join(folder, "a.txt");
    const warning = "Files from before this message are no longer kept (Undo keeps 7 days). You can still take the conversation back to here; your files stay as they are now.";
    const ask = (method, route, body) => request(claude.listener, method, claude.route(id) + route, body, headers, 45000);
    try {
      fs.mkdirSync(folder, { recursive: true });
      execFileSync("git", ["-C", folder, "init", "-q"], { env: claude.env });
      fs.writeFileSync(file, "before\n");
      claude.seed(id, { directory: folder, model: "default" });
      claude.script("Change files", changesFiles("Working.", "changed"));
      await claude.start();
      await claude.prompt(id, "Change files");
      await until(async () => texts(await claude.rows(id)).includes("Working."), () => claude.log());
      fs.writeFileSync(file, "after\n");
      claude.go("changed");
      const rows = await claude.idles(id);
      const messageID = rows.find(row => row.type === "user").id;
      const saved = path.join(claude.home, "agents", "sessions", id, "agent.json");
      await until(() => undoNoted(path.dirname(saved), messageID), "Snapshot did not finish.");
      const available = await ask("GET", "/revert/status/" + messageID);
      assert.equal(available.status, 200, available.text);
      assert.deepEqual(available.json.data, { canRestoreFiles: true, canRestoreConversation: true, paths: ["a.txt"] });
      if (scenario === "redo") {
        const undone = await ask("POST", "/revert/stage", { messageID });
        assert.equal(undone.status, 200, undone.text);
        assert.equal(fs.readFileSync(file, "utf8"), "before\n");
        fs.rmSync(path.join(claude.home, "agents", "snapshots"), { recursive: true });
        const redo = await ask("DELETE", "/revert");
        assert.equal(redo.status, 400, redo.text);
        assert.match(redo.text, /Redo cannot put them back/);
        assert.equal((await claude.session(id)).revert.messageID, messageID);
        assert.equal(fs.readFileSync(file, "utf8"), "before\n");
        return;
      }
      if (missing) {
        fs.rmSync(path.join(claude.home, "agents", "snapshots"), { recursive: true });
      } else {
        changeUndoNote(path.dirname(saved), messageID, note => note.at = Date.now() - 8 * 86400000);
      }
      const status = await ask("GET", "/revert/status/" + messageID);
      assert.equal(status.status, 200, status.text);
      assert.deepEqual(status.json.data, { canRestoreFiles: false, canRestoreConversation: true, warning });
      const undo = await ask("POST", "/revert/stage", { messageID });
      assert.equal(undo.status, 200, undo.text);
      assert.deepEqual(undo.json.data, { messageID, files: [], canRestoreFiles: false, canRestoreConversation: true, warning });
      assert.equal((await claude.session(id)).revert.messageID, messageID);
      assert.equal(fs.readFileSync(file, "utf8"), "after\n");
      assert.equal((await ask("DELETE", "/revert")).status, 200);
      assert.equal(fs.readFileSync(file, "utf8"), "after\n");
      assert.equal((await ask("POST", "/revert/stage", { messageID })).status, 200);
      claude.script("Continue here", [...streams("$UUID", [{ type: "text", text: "Continued." }]), result(["$UUID"])]);
      await claude.prompt(id, "Continue here");
      const continued = await until(async () => {
        const rows = await claude.rows(id);
        return rows.at(-1)?.type === "idle" && texts(rows).includes("Continued.") && rows;
      }, "Conversation did not continue.");
      assert.deepEqual(continued.filter(row => row.type === "user").map(row => row.text), ["Continue here"]);
      assert.equal(fs.readFileSync(file, "utf8"), "after\n");
    } catch (error) {
      throw new Error([error.message, claude.log(), JSON.stringify(claude.heard().slice(-8))].join("\n"), { cause: error });
    } finally { await claude.close(); }
  });
}

for (const scenario of ["idle", "running", "expired", "running-expired", "missing", "failure", "tree"]) {
  test("Edit and resend: " + scenario, { timeout: 120000 }, async () => {
    const claude = await scriptedClaude();
    gitOnFixture(claude);
    const id = "ses_editResend", folder = path.join(claude.home, "project");
    const file = path.join(folder, "a.txt");
    const running = scenario === "running" || scenario === "running-expired";
    const failGate = path.join(claude.home, "fail-checkout");
    const useShim = scenario === "failure" && process.platform !== "win32";
    const ask = (method, route, body) => request(claude.listener, method, claude.route(id) + route, body, headers, 45000);
    try {
      fs.mkdirSync(folder, { recursive: true });
      execFileSync("git", ["-C", folder, "init", "-q"], { env: claude.env });
      fs.writeFileSync(file, "before\n");
      if (useShim) {
        const bin = path.join(claude.home, "git-bin");
        fs.mkdirSync(bin);
        const git = execFileSync("which", ["git"], { encoding: "utf8" }).trim();
        // Checkout actually changes the files, then reports a failure once.
        // Rollback gets the real Git, not a permanent failure of the disk.
        fs.writeFileSync(path.join(bin, "git"), `#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = checkout ] && [ -f "$EDIT_FAIL_GATE" ]; then
    rm "$EDIT_FAIL_GATE"
    "$EDIT_REAL_GIT" "$@" || exit $?
    exit 1
  fi
done
exec "$EDIT_REAL_GIT" "$@"
`, { mode: 0o700 });
        Object.assign(claude.env, { PATH: bin + path.delimiter + claude.env.PATH, EDIT_FAIL_GATE: failGate, EDIT_REAL_GIT: git });
      }
      claude.seed(id, { directory: folder, model: "default" });
      claude.script("Original", scenario === "running-expired"
        ? [...streams("$UUID", [{ type: "text", text: "Working." }]), { until: "finish-edit" }, result(["$UUID"])]
        : changesFiles("Working.", "finish-edit"));
      claude.script("Later", changesFiles("Later work.", "finish-later"));
      claude.script("Replacement", [...streams("$UUID", [{ type: "text", text: "Replaced." }]), result(["$UUID"])]);
      await claude.start();
      await claude.prompt(id, "Original");
      await until(async () => texts(await claude.rows(id)).includes("Working."), () => claude.log());
      fs.writeFileSync(file, "after\n");
      if (scenario === "failure") fs.writeFileSync(path.join(folder, "added.txt"), "added during turn");
      if (scenario === "tree") {
        fs.unlinkSync(file);
        fs.mkdirSync(file);
        fs.writeFileSync(path.join(file, "child"), "created by the turn");
      }
      if (!running) {
        claude.go("finish-edit");
        await claude.idles(id);
      }
      if (scenario === "idle") {
        await claude.prompt(id, "Later", { id: "msg_later" });
        await until(async () => texts(await claude.rows(id)).includes("Later work."), () => claude.log());
        fs.writeFileSync(path.join(folder, "later.txt"), "made later");
        claude.go("finish-later");
        await claude.idles(id, 2);
      }
      if (scenario === "running") {
        await claude.prompt(id, "Later", { id: "msg_queuedLater", delivery: "queue" });
      }
      const original = (await claude.rows(id)).find(row => row.type === "user");
      const saved = path.join(claude.home, "agents/sessions", id, "agent.json");
      if (!running) await until(() => undoNoted(path.dirname(saved), original.id), "Snapshot did not finish.");
      if (scenario === "idle") await until(() => undoNoted(path.dirname(saved), "msg_later"), "Later snapshot did not finish.");
      assert.equal((await claude.rows(id)).find(row => row.id === original.id).canEdit, true);
      if (scenario === "running-expired") {
        // Text can arrive before the step's usage and finish. The turn stays
        // at finish-edit while we expire its snapshot and compare the rows.
        await until(async () => steps(await claude.rows(id)).some(row => row.time?.completed && row.finish === "end_turn"),
          () => claude.log());
      }
      if (scenario === "expired" || scenario === "running-expired") {
        changeUndoNote(path.dirname(saved), original.id, note => note.at = Date.now() - 8 * 86400000);
        assert.equal((await claude.rows(id)).find(row => row.id === original.id).canEdit, false);
      }
      if (scenario === "missing") {
        fs.rmSync(path.join(claude.home, "agents", "snapshots"), { recursive: true });
        assert.equal((await claude.rows(id)).find(row => row.id === original.id).canEdit, false);
      }
      if (scenario === "failure" && useShim) fs.writeFileSync(failGate, "");
      else if (scenario === "failure") {
        // A conflicting directory prevents checking out one of the saved paths.
        fs.unlinkSync(file);
        fs.mkdirSync(file);
        fs.writeFileSync(path.join(file, "keep"), "independent");
      }
      const before = await claude.rows(id);
      const edited = await ask("POST", "/edit-resend", { messageID: original.id, id: "msg_replacement", text: "Replacement" });
      if (scenario === "expired" || scenario === "running-expired" || scenario === "missing" || scenario === "failure") {
        assert.notEqual(edited.status, 200, edited.text);
        assert.deepEqual(await claude.rows(id), before);
        assert.equal((await claude.session(id)).revert ?? null, null);
        if (scenario === "failure" && !useShim) assert.equal(fs.readFileSync(path.join(file, "keep"), "utf8"), "independent");
        else assert.equal(fs.readFileSync(file, "utf8"), "after\n");
        if (scenario === "failure") assert.equal(fs.readFileSync(path.join(folder, "added.txt"), "utf8"), "added during turn");
        if (scenario === "running-expired") {
          assert.equal(claude.heard().some(row => row.type === "control_request" && row.request?.subtype === "interrupt"), false);
          claude.go("finish-edit");
          await claude.idles(id);
        }
        assert.equal(fs.existsSync(path.join(path.dirname(saved), "edit-resend-v1.json")), false);
        if (useShim) assert.equal(fs.existsSync(failGate), false, "The checkout did not reach the fault.");
        return;
      }
      assert.equal(edited.status, 200, edited.text);
      const final = await until(async () => {
        const rows = await claude.rows(id);
        return rows.at(-1)?.type === "idle" && texts(rows).includes("Replaced.") && rows;
      }, () => claude.log(), 30000);
      assert.deepEqual(final.filter(row => row.type === "user").map(row => row.id), ["msg_replacement"]);
      assert.equal(fs.readFileSync(file, "utf8"), "before\n");
      assert.equal((await claude.session(id)).revert ?? null, null);
      const retry = await ask("POST", "/edit-resend", { messageID: original.id, id: "msg_replacement", text: "Replacement" });
      assert.equal(retry.status, 200, retry.text);
      const heard = claude.heard().filter(row => row.type === "user");
      assert.equal(heard.length, scenario === "idle" ? 3 : 2);
      if (scenario === "idle") assert.equal(fs.existsSync(path.join(folder, "later.txt")), false);
      if (scenario === "running") {
        assert.ok(claude.heard().some(row => row.type === "control_request" && row.request?.subtype === "interrupt"));
      }
      assert.notEqual(heard[0].pid, heard.at(-1).pid);
    } finally { await claude.close(); }
  });
}

test("Edit and resend: new words alone keep the message's files, pasted part and blocks", { timeout: 120000 }, async () => {
  const claude = await scriptedClaude();
  gitOnFixture(claude);
  const id = "ses_editKeeps", folder = path.join(claude.home, "project");
  const ask = (method, route, body) => request(claude.listener, method, claude.route(id) + route, body, headers, 45000);
  // A 1×1 PNG, the picture the message went with.
  const picture = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
  const pasted = "log: build failed at step 3";
  const review = "\n\n<review-comments>\nComments on lines of the current changes:\n\n[a.txt:1]\n> before\nKeep this line\n</review-comments>";
  try {
    fs.mkdirSync(folder, { recursive: true });
    execFileSync("git", ["-C", folder, "init", "-q"], { env: claude.env });
    fs.writeFileSync(path.join(folder, "a.txt"), "before\n");
    claude.seed(id, { directory: folder, model: "default" });
    claude.script("Original", changesFiles("Working.", "finish-edit"));
    claude.script("Replacement", [...streams("$UUID", [{ type: "text", text: "Replaced." }]), result(["$UUID"])]);
    await claude.start();
    const words = "Original\n" + pasted;
    await claude.prompt(id, words + review, {
      files: [{ uri: picture, name: "screen.png" }],
      metadata: { kuvo: { parts: { words, pasted: [{ start: 9, end: 9 + pasted.length }], comments: [{ file: "a.txt", line: 1, side: "new", snippet: "before", text: "Keep this line" }] } } },
    });
    await until(async () => texts(await claude.rows(id)).includes("Working."), () => claude.log());
    fs.writeFileSync(path.join(folder, "a.txt"), "after\n");
    claude.go("finish-edit");
    await claude.idles(id);
    const original = (await claude.rows(id)).find(row => row.type === "user");
    assert.equal(original.files.length, 1, JSON.stringify(original));
    const saved = path.join(claude.home, "agents/sessions", id, "agent.json");
    await until(() => {
      try { return undoNoted(path.dirname(saved), original.id); } catch { return false; }
    }, "Snapshot did not finish.");
    // Only the new words, as an app sends them; the pasted part is still in them.
    const edited = await ask("POST", "/edit-resend", { messageID: original.id, id: "msg_kept", text: "Replacement\n" + pasted });
    assert.equal(edited.status, 200, edited.text);
    const final = await until(async () => {
      const rows = await claude.rows(id);
      return rows.at(-1)?.type === "idle" && texts(rows).includes("Replaced.") && rows;
    }, () => claude.log(), 30000);
    const replaced = final.filter(row => row.type === "user");
    assert.deepEqual(replaced.map(row => row.id), ["msg_kept"]);
    const [row] = replaced;
    assert.deepEqual((row.files ?? []).map(file => [file.mime, file.name]), [["image/png", "screen.png"]], "its picture kept");
    assert.equal(row.text, "Replacement\n" + pasted + review, "its comments' block kept after the new words");
    const parts = row.metadata.kuvo.parts;
    assert.equal(parts.words, "Replacement\n" + pasted);
    assert.deepEqual(parts.pasted, [{ start: 12, end: 12 + pasted.length }], "the pasted part marked where it is now");
    assert.equal(parts.comments.length, 1);
    // The agent is handed the picture and the comments with the new words.
    const handed = JSON.stringify(claude.heard().filter(line => line.type === "user").at(-1));
    assert.match(handed, /Keep this line/);
    assert.match(handed, /"type":"image"/);
    // Asked again with the same words after the message is gone, it's the same edit.
    const retry = await ask("POST", "/edit-resend", { messageID: original.id, id: "msg_kept", text: "Replacement\n" + pasted });
    assert.equal(retry.status, 200, retry.text);
  } finally { await claude.close(); }
});

// The same durable input line serves all native adapters; Claude's stand-in
// makes the transcript and the file it receives observable without a sign-in.
for (const scenario of ["names", "named block in review", "widget closing tag in review", "pasted", "only a picture", "original file type"]) {
  test("Edit and resend: " + scenario, { timeout: 120000 }, async () => {
    const claude = await scriptedClaude();
    gitOnFixture(claude);
    const id = "ses_editParts", folder = path.join(claude.home, "project");
    const ask = body => request(claude.listener, "POST", claude.route(id) + "/edit-resend", body, headers, 45000);
    const picture = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    try {
      fs.mkdirSync(folder, { recursive: true });
      execFileSync("git", ["-C", folder, "init", "-q"], { env: claude.env });
      fs.writeFileSync(path.join(folder, "a.txt"), "before\n");
      claude.seed(id, { directory: folder, model: "default" });
      fs.mkdirSync(path.join(claude.home, "run"), { recursive: true });
      fs.writeFileSync(path.join(claude.home, "run/agents.json"), JSON.stringify({
        machine: "Here", agents: [{ session: "ses_mira", name: "Mira", kind: "bot", machine: "Here" }]
      }));
      claude.script("Original", changesFiles("Working.", "finish-edit"));
      await claude.start();
      const hasPicture = ["only a picture", "original file type"].includes(scenario);
      const isReview = scenario.endsWith("in review");
      const literal = scenario === "named block in review" ? "<named-agents> literal </named-agents>" : "</from-widget>";
      const review = isReview ? "\n\n<review-comments>\nComments on lines of the current changes:\n\n[a.txt:1]\n> before\nKeep " + literal + " as written\n</review-comments>" : "";
      await claude.prompt(id, "Original" + review, {
        files: hasPicture ? [{ uri: picture, name: "screen.png" }] : [],
        ...(isReview && { metadata: { kuvo: { parts: { words: "Original", comments: [{ file: "a.txt", line: 1, side: "new", snippet: "before", text: "Keep " + literal + " as written" }] } } } }),
      });
      await until(async () => texts(await claude.rows(id)).includes("Working."), () => claude.log());
      fs.writeFileSync(path.join(folder, "a.txt"), "after\n");
      claude.go("finish-edit");
      await claude.idles(id);
      const original = await until(async () => (await claude.rows(id)).find(row => row.type === "user" && row.canEdit), "Edit did not become available.");
      if (!hasPicture && !isReview) {
        const empty = await ask({ messageID: original.id, id: "msg_empty", text: "" });
        assert.equal(empty.status, 400, empty.text);
        assert.equal(empty.json.message, "Give the edited message.");
        assert.ok((await claude.rows(id)).some(row => row.id === original.id));
      }
      const replacement = { messageID: original.id, id: "msg_changed", text: "Replacement" };
      if (scenario === "names" || isReview) replacement.text = "Replacement @Mira";
      if (scenario === "pasted") {
        replacement.text = "Replacement\nnew log";
        replacement.pasted = [{start: 12, end: 19}];
      }
      if (scenario === "only a picture") replacement.text = "";
      if (scenario === "original file type") {
        // Reproduce a stored file with an address whose extension no longer
        // indicates its type (for example, a kept attachment renamed on disk).
        const file = path.join(claude.home, "renamed");
        fs.writeFileSync(file, Buffer.from(picture.split(",")[1], "base64"));
        const { pathToFileURL } = await import("node:url");
        // (The box may be writing there too.)
        const db = new DatabaseSync(path.join(claude.home, "agents/sessions", id, "messages-v1.sqlite"), { timeout: 10_000 });
        try {
          const row = JSON.parse(db.prepare("SELECT body FROM message WHERE id=?").get(original.id).body);
          row.files[0] = { mime: "image/png", name: "screen.png", source: { type: "uri", uri: pathToFileURL(file).href } };
          db.prepare("UPDATE message SET body=? WHERE id=?").run(JSON.stringify(row), original.id);
        } finally { db.close(); }
      }
      const response = await ask(replacement);
      assert.equal(response.status, 200, response.text);
      const row = await until(async () => (await claude.rows(id)).find(row => row.id === replacement.id), () => claude.log());
      if (scenario === "names" || isReview) {
        assert.deepEqual(row.metadata?.kuvo?.parts?.agents, [{name: "Mira", session: "ses_mira"}]);
        assert.match(row.text, /- @Mira \(ses_mira\): bot, here/);
      }
      if (isReview) {
        assert.ok(row.text.endsWith(review), "the literal tags in a review comment stay untouched: " + row.text);
        assert.ok(row.text.indexOf("- @Mira") < row.text.indexOf("<review-comments>"));
      }
      if (scenario === "pasted") assert.deepEqual(row.metadata?.kuvo?.parts?.pasted, replacement.pasted);
      if (scenario === "only a picture") {
        assert.equal(row.text, "");
        assert.deepEqual(row.files.map(file => file.mime), ["image/png"]);
      }
      if (scenario === "original file type") assert.deepEqual(row.files.map(file => file.mime), ["image/png"]);
      await claude.idles(id);
      if (hasPicture) {
        const handed = claude.heard().filter(line => line.type === "user").at(-1);
        assert.match(JSON.stringify(handed), /"media_type":"image\/png"/);
      }
      // A directory change between acceptance and a retry does not change its receipt.
      if (scenario === "names") fs.writeFileSync(path.join(claude.home, "run/agents.json"), JSON.stringify({agents: []}));
      const retry = await ask(replacement);
      assert.equal(retry.status, 200, retry.text);
      assert.deepEqual(retry.json.data, response.json.data);
      assert.deepEqual((await claude.rows(id)).filter(row => row.type === "user").map(row => row.id), [replacement.id]);
      if (scenario === "names") {
        // An old selected agent, now unavailable as well, must match the same
        // whole-name boundaries as a normal send (case insensitive).
        await until(async () => (await claude.rows(id)).some(row => row.id === replacement.id && row.canEdit), "Replacement wasn't editable.");
        const second = await ask({messageID: replacement.id, id: "msg_changedAgain", text: "Ask @mira and @Miram"});
        assert.equal(second.status, 200, second.text);
        const retained = await until(async () => (await claude.rows(id)).find(row => row.id === "msg_changedAgain"), () => claude.log());
        assert.deepEqual(retained.metadata?.kuvo?.parts?.agents, [{name: "Mira", session: "ses_mira"}]);
        assert.match(retained.text, /- @Mira \(ses_mira\): bot, here/);
        await claude.idles(id);
        await until(async () => (await claude.rows(id)).some(row => row.id === "msg_changedAgain" && row.canEdit), "Second replacement wasn't editable.");
        const third = await ask({messageID: "msg_changedAgain", id: "msg_withoutName", text: "Write x@Mira"});
        assert.equal(third.status, 200, third.text);
        const changed = await until(async () => (await claude.rows(id)).find(row => row.id === "msg_withoutName"), () => claude.log());
        assert.equal(changed.text, "Write x@Mira");
        assert.equal(changed.metadata?.kuvo?.parts?.agents, undefined);
      }
    } finally { await claude.close(); }
  });
}

for (const afterCut of [false, true]) test("Edit and resend: Codex recovers a crash " + (afterCut ? "after cutting the transcript" : "during restoration") + ", then starts a new native thread", {
  skip: process.platform === "win32", timeout: 120000,
}, async () => {
  const { scriptedCodex } = await import("./codex.mjs");
  const codex = await scriptedCodex();
  gitOnFixture(codex);
  const id = "ses_crashEdit", folder = path.join(codex.home, "project");
  const file = path.join(folder, "a.txt"), gate = path.join(codex.home, "checkout-gate");
  const marker = gate + "-entered", release = gate + "-release";
  const ask = (method, route, body) => request(codex.listener, method, codex.route(id) + route, body, headers, 45000);
  try {
    fs.mkdirSync(folder, { recursive: true });
    execFileSync("git", ["-C", folder, "init", "-q"], { env: codex.env });
    fs.writeFileSync(file, "before\n");
    const bin = path.join(codex.home, "git-bin");
    fs.mkdirSync(bin);
    const git = execFileSync("which", ["git"], { encoding: "utf8" }).trim();
    fs.writeFileSync(path.join(bin, "git"), `#!/bin/sh
for arg in "$@"; do
  if [ "$arg" = checkout ] && [ -f "$EDIT_GATE" ]; then
    rm "$EDIT_GATE"
    "$EDIT_REAL_GIT" "$@" || exit $?
    : > "$EDIT_GATE-entered"
    while [ ! -f "$EDIT_GATE-release" ]; do sleep 0.02; done
    exit 0
  fi
done
exec "$EDIT_REAL_GIT" "$@"
`, { mode: 0o700 });
    Object.assign(codex.env, { PATH: bin + path.delimiter + codex.env.PATH, EDIT_GATE: gate, EDIT_REAL_GIT: git });
    const reply = text => ["item/completed", { item: { type: "agentMessage", id: text, text } }];
    codex.seed(id, { directory: folder });
    const make = (event, more) => [event, { item: { type: "commandExecution", id: "make", command: "make", ...more } }];
    codex.script("Original", [reply("Working."), make("item/started"), { until: "finish-edit" }, make("item/completed", { status: "completed", exitCode: 0, aggregatedOutput: "" }), reply("Done.")]);
    codex.script("Replacement", [reply("Replaced.")]);
    await codex.start();
    await codex.prompt(id, "Original", { id: "msg_original" });
    await until(async () => texts(await codex.rows(id)).includes("Working."), () => codex.log());
    fs.writeFileSync(file, "after\n");
    codex.go("finish-edit");
    await codex.idles(id);
    const record = path.join(codex.home, "agents/sessions", id);
    const settled = () => {
      try { return undoNoted(record, "msg_original"); }
      catch { return false; }
    };
    await until(settled, "Snapshot did not finish.");
    const before = await codex.rows(id);
    const replacement = { messageID: "msg_original", id: "msg_replacement", text: "Replacement" };
    fs.writeFileSync(gate, "");
    const interrupted = ask("POST", "/edit-resend", replacement).catch(error => error);
    await until(() => fs.existsSync(marker), () => codex.log());
    assert.equal(fs.readFileSync(file, "utf8"), "before\n");
    await codex.crash();
    fs.writeFileSync(release, "");
    await interrupted;
    if (afterCut) {
      // The real rollback record and restored files are already durable. Recreate
      // the writes that can finish before the transaction's final acceptance.
      const db = new DatabaseSync(path.join(record, "messages-v1.sqlite"));
      try {
        db.prepare("DELETE FROM message WHERE position >= (SELECT position FROM message WHERE id=?)").run("msg_original");
      } finally { db.close(); }
      const agentFile = path.join(record, "agent.json");
      const agent = JSON.parse(fs.readFileSync(agentFile, "utf8"));
      agent.threads = {};
      fs.writeFileSync(agentFile, JSON.stringify(agent));
      forgetUndoNotes(record);
      saveLine(codex.home, id, [{ id: "msg_replacement", text: "Replacement", delivery: "steer", held: true }]);
    }
    await codex.start();
    await until(() => !fs.existsSync(path.join(record, "edit-resend-v1.json")), "Edit did not roll back on restart.");
    assert.deepEqual(await codex.rows(id), before);
    assert.equal(fs.readFileSync(file, "utf8"), "after\n");
    const response = await ask("POST", "/edit-resend", replacement);
    assert.equal(response.status, 200, response.text);
    const final = await until(async () => {
      const rows = await codex.rows(id);
      return rows.at(-1)?.type === "idle" && texts(rows).includes("Replaced.") && rows;
    }, () => codex.log());
    assert.deepEqual(final.filter(row => row.type === "user").map(row => row.id), ["msg_replacement"]);
    assert.equal(fs.readFileSync(file, "utf8"), "before\n");
    const turns = codex.sent("turn/start");
    assert.equal(turns.length, 2);
    assert.notEqual(turns[0].params.threadId, turns[1].params.threadId);
    assert.ok(!JSON.stringify(turns[1].params.input).includes("Original"));
    if (afterCut) {
      // Simulate a torn retirement after a confirmed edit: its durable
      // settlement marker reappears after a power cut, not the rollback.
      await codex.crash();
      const journal = path.join(record, "edit-resend-v1.json");
      fs.writeFileSync(journal, JSON.stringify({committed:true}));
      await codex.start();
      await until(() => !fs.existsSync(journal), "The settled edit must not roll back or block the conversation.", 12000);
      assert.deepEqual(await codex.rows(id), final);
      assert.equal(fs.readFileSync(file, "utf8"), "before\n");
      assert.equal((await ask("POST", "/edit-resend", replacement)).status, 200);
      assert.equal(codex.sent("turn/start").length, 2, "Retrying a confirmed edit must not send it twice.");
    }
  } finally {
    fs.writeFileSync(release, "");
    await codex.close();
  }
});

// ACP has no native rewind operation in this adapter. When editing the middle
// of a conversation it must start fresh, but only replay the retained history.
test("Edit and resend: a maker without rewind receives only retained history", {
  timeout: 90000,
}, async t => {
  const acp = await scriptedAcp();
  t.after(() => acp.close());
  gitOnFixture(acp);
  const id = "ses_editFallback", directory = path.join(acp.home, "fallback-project");
  fs.mkdirSync(directory, { recursive: true });
  execFileSync("git", ["-C", directory, "init", "-q"], { env: acp.env });
  fs.writeFileSync(path.join(directory, "notes.txt"), "before\n");
  acp.seed(id, providers.agy, { directory });
  const reply = text => [{update: {sessionUpdate: "agent_message_chunk", content: {type: "text", text}}}];
  for (const [prompt, answer] of [
    ["Replacement words", "Replacement reply"],
    ["Keep these words", "Keep this reply"], ["Discard these words", "Discard this reply"],
  ]) acp.script(prompt, reply(answer));
  await acp.start();
  const prompt = async (idOfMessage, text) => {
    const sent = await request(acp.listener, "POST", acp.route(id) + "/prompt", {id: idOfMessage, text}, headers);
    assert.equal(sent.status, 200, sent.text);
  };
  await prompt("msg_keep", "Keep these words");
  await acp.idles(id);
  await prompt("msg_discard", "Discard these words");
  await acp.idles(id, 2);
  const saved = path.join(acp.home, "agents/sessions", id, "agent.json");
  await until(() => {
    try { return undoNoted(path.dirname(saved), "msg_discard"); }
    catch { return false; }
  }, "Snapshot did not finish");
  const response = await request(acp.listener, "POST", acp.route(id) + "/edit-resend",
    {messageID: "msg_discard", id: "msg_replacement", text: "Replacement words"}, headers);
  assert.equal(response.status, 200, response.text);
  const rows = await acp.idles(id, 2);
  assert.deepEqual(rows.filter(row => row.type === "user").map(row => row.id), ["msg_keep", "msg_replacement"]);
  const prompts = acp.sent("session/prompt");
  assert.equal(prompts.length, 3);
  assert.notEqual(prompts[0].params.sessionId, prompts[2].params.sessionId);
  const replacement = JSON.stringify(prompts[2].params.prompt);
  assert.match(replacement, /Keep these words/);
  assert.match(replacement, /Keep this reply/);
  assert.match(replacement, /Replacement words/);
  assert.doesNotMatch(replacement, /Discard these words|Discard this reply/);
});
