// Worktree location previews use real Git, with a deterministic engine inventory.
import "./routes.test.mjs";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { boxBinary, isolatedEnv, openLine, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";
import { allowFixtureGit, git } from "./engine.mjs";

// The box makes real checkouts with Git directly, and its conversations are the scripted Antigravity's,
// without an OpenCode server.

test("worktree locations use the main checkout, distinguish projects and never create folders", { timeout: 45000 }, async t => {
  const { computer } = await bench(t);
  const here = await computer("worktree-locations");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const shop = path.join(here.home, "shop");
  const nested = path.join(shop, "web");
  const other = path.join(here.home, "elsewhere", "web");
  const plain = path.join(here.home, "plain");
  const unborn = path.join(here.home, "unborn");
  for (const folder of [nested, other, plain, unborn]) fs.mkdirSync(folder, { recursive: true });
  for (const folder of [shop, other, unborn]) git(env, folder, "init", "-q", "-b", "main");
  for (const folder of [shop, other]) git(env, folder, "commit", "-qm", "First", "--allow-empty");
  write(path.join(shop, ".gitignore"), ".worktrees/\n");
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: [nested, other, plain, unborn].map(directory => ({ directory })) }));
  here.engine.projects.set("123456abcdef", shop);
  // (The id OpenCode gave the repository, kept in it: the Rust box reads it without starting OpenCode.)
  write(path.join(shop, ".git", "opencode"), "123456abcdef");
  const record = await here.start().ready();
  const where = async directory => {
    const route = "kuvo/worktrees/where" + (directory === undefined ? "" : "?directory=" + encodeURIComponent(directory));
    const answer = await request(record, "GET", route);
    assert.equal(answer.status, 200, answer.text);
    return answer.json;
  };
  const defaults = await where();
  assert.equal(defaults.directory, null);
  assert.equal(defaults.default, path.join(here.home, "data", "opencode", "worktree"));
  assert.deepEqual(defaults.projects, [
    { project: nested, name: "web — shop", folder: path.join(defaults.default, "123456"), exists: false, canMake: true },
    { project: other, name: "web — elsewhere", folder: null },
  ]);
  const relative = await where(".worktrees");
  assert.deepEqual(relative.projects.map(({ folder, inside, ignored }) => ({ folder, inside, ignored })), [
    { folder: path.join(shop, ".worktrees"), inside: true, ignored: true },
    { folder: path.join(other, ".worktrees"), inside: true, ignored: false },
  ]);
  const absolute = await where("~/Worktrees");
  assert.equal(absolute.projects[0].folder, path.join(defaults.home, "Worktrees"));
  assert.equal(absolute.projects[0].inside, undefined);
  assert.equal(fs.existsSync(absolute.projects[0].folder), false);
  const blocked = path.join(here.home, "file");
  write(blocked, "not a folder");
  assert.equal((await where(path.join(blocked, "trees"))).projects[0].canMake, false);
  for (const traversal of ["../trees","..\\trees"]) assert.equal((await request(record,"GET","kuvo/worktrees/where?directory="+encodeURIComponent(traversal))).status,403);
});

test("archiving the last session saves its edits and restoring puts them back", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-archive");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project, "file.txt"), "Committed\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "file.txt");
  git(env, project, "commit", "-qm", "First");
  write(path.join(here.home, "box", "projects.json"), JSON.stringify({ projects: [{ directory: project, name: "Fixture" }] }));
  const record = await here.start().ready();
  const started = await request(record, "POST", "kuvo/sessions", { project: "Fixture", worktree: true, title: "Worktree edits", model: { providerID: "antigravity", id: "acp-test" } }, {}, 45000);
  assert.equal(started.status, 200, started.text);
  const { session, worktree } = started.json;
  assert.equal(worktree.folder, worktree.root);
  const records = () => JSON.parse(fs.readFileSync(path.join(here.home, "box", "worktrees.json"), "utf8"));
  await until(() => records().worktrees.some(tree => tree.root === worktree.root && tree.used), "the worktree to be marked used");
  await until(() => git(env, worktree.root, "symbolic-ref", "--short", "HEAD") === "kuvo/worktree-edits", "the worktree branch to be named after the session");
  write(path.join(worktree.root, "file.txt"), "Edited\n");
  write(path.join(worktree.root, "new.txt"), "Untracked\n");
  const archived = await request(record, "POST", "kuvo/sessions/" + session + "/archive", { archived: true });
  assert.equal(archived.status, 200, archived.text);
  here.engine.emit({ type: "session.metadata.updated", data: { sessionID: session, metadata: { "kuvo.archived": true } } });
  await until(() => !fs.existsSync(worktree.root) && records().restorable?.some(tree => tree.root === worktree.root && tree.snapshot), "the archived checkout to be kept for restoration");
  const restored = await request(record, "POST", "kuvo/worktrees/restore", { folder: worktree.folder });
  assert.equal(restored.status, 200, restored.text);
  assert.equal(restored.json.used,false);
  assert.equal(restored.json.restored,true);
  for (const field of ["head","snapshot","made","prefix"]) assert.equal(restored.json[field],undefined,field);
  assert.equal(fs.readFileSync(path.join(worktree.root, "file.txt"), "utf8"), "Edited\n");
  assert.equal(fs.readFileSync(path.join(worktree.root, "new.txt"), "utf8"), "Untracked\n");
  assert.equal(git(env, worktree.root, "diff", "--cached", "--name-only"), "");
  assert.equal(fs.readFileSync(path.join(project, "file.txt"), "utf8"), "Committed\n");
});

test("the first worktree leaves staged files alone, followers see it and its last deleted session takes it away", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("first-worktree");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project, "staged.txt"), "Staged before first commit\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "staged.txt");
  const record = await here.start().ready();
  const line = await openLine(record, "", "kuvo/worktrees/events", {}, 30000);
  try {
    assert.equal(line.status, 200);
    const frames = line.frames();
    const first = (await frames.next()).value;
    assert.deepEqual(first.worktrees, []);
    const made = await request(record, "POST", "kuvo/worktrees", { project }, {}, 45000);
    assert.equal(made.status, 200, made.text);
    const tree = made.json;
    assert.equal(tree.folder,tree.root);
    assert.equal(git(env, project, "diff", "--cached", "--name-only"), "staged.txt");
    assert.equal(git(env, project, "ls-tree", "--name-only", "HEAD"), "");
    assert.equal(fs.existsSync(path.join(tree.root, "staged.txt")), false);
    let visible;
    do { visible = (await frames.next()).value; } while (!visible?.worktrees.some(row => row.root === tree.root));
    // (A coding agent's conversation there.)
    let id = "ses_firstTree";
    here.agents.seed(id, { directory: tree.folder });
    const records = () => JSON.parse(fs.readFileSync(path.join(here.home, "box", "worktrees.json"), "utf8"));
    await until(() => records().worktrees.some(row => row.root === tree.root && row.used), "the worktree to be used");
    write(path.join(tree.root, "draft.txt"), "No session will use this\n");
    const removed = await request(record, "DELETE", "kuvo/sessions/" + id, undefined, { "x-kuvo-from": "app" }, 30000);
    assert.equal(removed.status, 200, removed.text);
    await until(() => !fs.existsSync(tree.root) && records().worktrees.length === 0 && records().restorable.length === 0, "the deleted session's worktree to be removed");
    assert.equal(git(env, project, "branch", "--list", "kuvo/*"), "");
    assert.equal(git(env, project, "for-each-ref", "refs/kuvo/worktrees"), "");
    do { visible = (await frames.next()).value; } while (visible?.worktrees.some(row => row.root === tree.root));
    assert.deepEqual(visible.worktrees, []);
    assert.equal(fs.readFileSync(path.join(project, "staged.txt"), "utf8"), "Staged before first commit\n");
  } finally { line.close(); }
});

test("worktree records written by a newer version are refused without changes", async t => {
  const { computer } = await bench(t);
  const here = await computer("future-worktree-records");
  const file = path.join(here.home, "box", "worktrees.json");
  const future = '{"formatVersion":2,"future":["keep"]}';
  write(file, future);
  const record = await here.start().ready();
  for (const [method, route, body] of [
    ["GET", "kuvo/worktrees"],
    ["POST", "kuvo/worktrees/record", { removed: true, project: path.join(here.home,"project"), folder: path.join(here.home,"gone") }],
  ]) {
    const response = await request(record, method, route, body);
    assert.equal(response.status, 409, response.text);
    assert.match(response.json.message, /Worktree records format version 2/);
    assert.equal(fs.readFileSync(file, "utf8"), future);
  }
});

test("a title heard after restart names an unpushed branch once, avoiding names in use", { timeout: 45000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-branch-names");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  const tree = path.join(here.home, "rename");
  const pushed = path.join(here.home, "pushed");
  write(path.join(project, "file"), "First\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "-A");
  git(env, project, "commit", "-qm", "First");
  git(env, project, "branch", "kuvo/ispravit-vhod");
  git(env, project, "worktree", "add", "-qb", "kuvo/initial", tree);
  git(env, project, "worktree", "add", "-qb", "kuvo/previously-pushed", pushed);
  git(env, project, "update-ref", "refs/remotes/origin/kuvo/previously-pushed", "HEAD");
  const recordFile = path.join(here.home, "box", "worktrees.json");
  write(recordFile, JSON.stringify({ worktrees: [ [tree,"kuvo/initial"], [pushed,"kuvo/previously-pushed"] ].map(([root,branch]) => ({ project, root, folder:root, branch, base:"main", made:branch, prefix:"kuvo/" })) }));
  const { sessionOf } = await import("./engine.mjs");
  const first = sessionOf({ id:"ses_treeTitle", directory:tree, title:"Исправить вход" });
  const second = sessionOf({ id:"ses_pushedTitle", directory:pushed, title:"Another title" });
  for (const row of [first, second]) here.agents.seed(row.id, { title: row.title, directory: row.location.directory });
  const record = await here.start().ready();
  await until(() => {
    const saved = JSON.parse(fs.readFileSync(recordFile,"utf8")).worktrees;
    return saved.find(row => row.root === tree)?.branch === "kuvo/ispravit-vhod-2";
  }, "the saved title to rename the unpushed branch");
  assert.equal(git(env, tree, "symbolic-ref", "--short", "HEAD"), "kuvo/ispravit-vhod-2");
  assert.equal(git(env, pushed, "symbolic-ref", "--short", "HEAD"), "kuvo/previously-pushed");
  const renamed = await request(record,"POST","kuvo/sessions/"+first.id+"/rename",{title:"Another name"});
  assert.equal(renamed.status,200,renamed.text);
  here.engine.emit({type:"session.renamed",data:{sessionID:first.id}});
  const records = await request(record,"GET","kuvo/worktrees?records=1");
  assert.equal(records.status,200,records.text);
  assert.equal(records.json.worktrees.find(row => row.root === tree).branch,"kuvo/ispravit-vhod-2");
  assert.equal(git(env, tree, "symbolic-ref", "--short", "HEAD"), "kuvo/ispravit-vhod-2");
});

test("removing and restoring a checkout preserves a commit on detached HEAD", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("worktree-detached");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record = await here.start().ready();
  const made = await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder} = made.json;
  here.agents.seed("ses_detached",{directory:folder});
  await until(() => JSON.parse(fs.readFileSync(path.join(here.home,"box","worktrees.json"),"utf8")).worktrees.some(tree => tree.root===root && tree.used), "session to use checkout");
  git(env,root,"checkout","--detach","-q");
  write(path.join(root,"file"),"Detached edit\n");
  git(env,root,"commit","-qam","Detached commit");
  const commit = git(env,root,"rev-parse","HEAD");
  const remove = await request(record,"POST","kuvo/worktrees/remove",{path:root});
  assert.equal(remove.status,200,remove.text);
  assert.equal(fs.existsSync(root),false);
  assert.match(git(env,project,"branch","--contains",commit),/-kept/);
  const restored = await request(record,"POST","kuvo/worktrees/restore",{folder});
  assert.equal(restored.status,200,restored.text);
  assert.equal(git(env,root,"rev-parse","HEAD"),commit);
  assert.equal(fs.readFileSync(path.join(root,"file"),"utf8"),"Detached edit\n");
});

// (On the Rust box the refused archive is its agents' store refusing the change: a folder it can't
// write, which Windows doesn't refuse.)
const refusesWrites = process.platform === "win32" && "Windows doesn't refuse a write to a read-only folder.";
test("project removal archives its filed conversations and keeps the project on a refused archive", { timeout: 45000, skip: refusesWrites }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("archive-project");
  const project = path.join(here.home,"project");
  const other = path.join(here.home,"other-folder");
  const oldTree = path.join(here.home,"removed-tree");
  const filedFolder = path.join(here.home,"filed");
  const unrelated = path.join(here.home,"unrelated");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project,name:"Project",folders:[other]}]}));
  write(path.join(here.home,"box","worktrees.json"),JSON.stringify({removed:{[oldTree]:project}}));
  const { sessionOf } = await import("./engine.mjs");
  for (const [id,directory] of [["ses_project",project],["ses_otherFolder",other],["ses_removedTree",oldTree],["ses_filed",filedFolder],["ses_unrelated",unrelated]]) {
    const row=sessionOf({id,directory});
    if (id==="ses_filed") row.metadata={kuvo:{filed:{folder:filedFolder,project}}};
    here.agents.seed(id,{directory,...(row.metadata?{metadata:row.metadata}:{})});
  }
  const record=await here.start().ready();
  const route="kuvo/projects?directory="+encodeURIComponent(project);
  const held=path.join(here.home,"agents","sessions","ses_removedTree");
  fs.chmodSync(held,0o555);
  const refused=await request(record,"DELETE",route);
  assert.equal(refused.status,409,refused.text);
  assert.equal(refused.json.archived,3);
  assert.equal(refused.json.kept,1);
  assert.deepEqual(refused.json.sessions.toSorted(),["ses_filed","ses_otherFolder","ses_project"]);
  assert.equal((await request(record,"GET","kuvo/projects")).json.projects[0].removed,undefined);
  fs.chmodSync(held,0o755);
  const retry=await request(record,"DELETE",route);
  assert.equal(retry.status,200,retry.text);
  assert.deepEqual(retry.json,{archived:1,sessions:["ses_removedTree"]});
  assert.equal((await request(record,"GET","kuvo/projects")).json.projects[0].removed,true);
  const unrelatedNow=JSON.parse(fs.readFileSync(path.join(here.home,"agents","sessions","ses_unrelated","session.json"),"utf8"));
  assert.equal(unrelatedNow.metadata?.["kuvo.archived"],undefined);
});

test("a shared checkout stays for its open or working sessions and when the run list cannot be read", { timeout: 90000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here=await computer("shared-worktree");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record=await here.start().ready();
  const made=await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder}=made.json;
  let made_=0;
  const create=async title=>{
    const id="ses_shared"+(++made_);
    here.agents.seed(id,{title,directory:folder});
    return id;
  };
  const first=await create("First session");
  const second=await create("Second session");
  const records=()=>JSON.parse(fs.readFileSync(path.join(here.home,"box","worktrees.json"),"utf8"));
  await until(()=>records().worktrees.some(row=>row.root===root&&row.used),"the checkout to be used");
  const archive=async id=>{
    const response=await request(record,"POST","kuvo/sessions/"+id+"/archive",{archived:true});
    assert.equal(response.status,200,response.text);
    here.engine.emit({type:"session.metadata.updated",data:{sessionID:id,metadata:{"kuvo.archived":true}}});
  };
  await archive(first);
  assert.equal(fs.statSync(root).isDirectory(),true);
  fs.writeFileSync(path.join(root,"draft.txt"),"Second session's edit\n");
  await here.agents.holdTurn(second);
  await archive(second);
  const busy=await request(record,"POST","kuvo/worktrees/remove",{path:root});
  assert.equal(busy.status,409,busy.text);
  // (The Rust box's coding agents run inside it: who's at work can always be said there.)
  await here.agents.finishTurn(second);
  await until(()=>!fs.existsSync(root)&&records().restorable.some(row=>row.root===root&&row.snapshot),"the last turn to end before keeping the checkout");
});

test("a saved checkout keeps the contents through the repository's normal clean and smudge filters", { timeout: 60000 }, async t => {
  const { computer }=await bench(t, { agents: true });
  const here=await computer("worktree-filter");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file.txt"),"initial\n");
  write(path.join(project,".gitattributes"),"file.txt filter=letters\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"config","filter.letters.clean","tr a-z A-Z");
  git(env,project,"config","filter.letters.smudge","tr A-Z a-z");
  git(env,project,"config","filter.letters.required","true");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  const record=await here.start().ready();
  const made=await request(record,"POST","kuvo/worktrees",{project},{},45000);
  assert.equal(made.status,200,made.text);
  const {root,folder}=made.json;
  let id="ses_filtered";
  here.agents.seed(id,{directory:folder});
  const records=()=>JSON.parse(fs.readFileSync(path.join(here.home,"box","worktrees.json"),"utf8"));
  await until(()=>records().worktrees.some(row=>row.root===root&&row.used),"the checkout to be used");
  fs.writeFileSync(path.join(root,"file.txt"),"edited\n");
  const archived=await request(record,"POST","kuvo/sessions/"+id+"/archive",{archived:true});
  assert.equal(archived.status,200,archived.text);
  here.engine.emit({type:"session.metadata.updated",data:{sessionID:id,metadata:{"kuvo.archived":true}}});
  const saved=await until(()=>records().restorable?.find(row=>row.root===root&&row.snapshot),"the filtered snapshot to be saved");
  assert.equal(git(env,project,"show",saved.snapshot+":file.txt"),"EDITED");
  const restored=await request(record,"POST","kuvo/worktrees/restore",{folder});
  assert.equal(restored.status,200,restored.text);
  assert.equal(fs.readFileSync(path.join(root,"file.txt"),"utf8"),"edited\n");
});

test("a retained coding-agent conversation names and keeps its checkout, and the conversation hears the name", { timeout: 60000 }, async t => {
  const { boxBinary, readJSON }=await import("./adapter.mjs");
  const { claudeEnvironment, seedSession, stopFixtureHolders }=await import("./claude.mjs");
  const binary=boxBinary();
  const { computer }=await bench(t);
  const here=await computer("native-worktree",binary,folder=>{
    const fixture=claudeEnvironment(binary,path.join(folder,"box"),isolatedEnv(folder),{turns:true});
    return {...fixture, PATH:fixture.PATH+path.delimiter+process.env.PATH};
  });
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  const root=path.join(here.home,"tree");
  write(path.join(project,"file"),"First\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  git(env,project,"worktree","add","-qb","kuvo/initial",root);
  write(path.join(here.home,"box","worktrees.json"),JSON.stringify({worktrees:[{project,root,folder:root,branch:"kuvo/initial",made:"kuvo/initial",prefix:"kuvo/",base:"main"}]}));
  const native="ses_claudeWorktree";
  seedSession(here.home,native,{directory:root});
  let box;
  try {
    box=here.start();
    const record=await box.ready();
    const branch="kuvo/claude-fixture";
    await until(()=>git(env,root,"symbolic-ref","--short","HEAD")===branch,"the native conversation to name the checkout",20000);
    const agentFile=path.join(here.home,"agents","sessions",native,"agent.json");
    await until(()=>fs.existsSync(agentFile)&&readJSON(agentFile).kuvoInstructions?.["kuvo.worktree"]?.includes(branch),"the native conversation to hear its branch");
    const listed=await request(record,"GET","kuvo/worktrees");
    assert.equal(listed.status,200,listed.text);
    assert.equal(listed.json.worktrees.find(row=>row.path===root).sessions,1);
    const forget=await request(record,"POST","kuvo/worktrees/remove",{path:root,forget:true});
    assert.equal(forget.status,409,forget.text);
    assert.equal(fs.existsSync(root),true);
  } finally {
    await box?.stop();
    await stopFixtureHolders(here.home);
  }
});

test("a stopped engine still previews a chosen folder for an existing repository on an unborn branch", async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-where-parked");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  fs.mkdirSync(project);
  git(env,project,"init","-q","-b","main");
  git(env,project,"commit","-qm","First","--allow-empty");
  git(env,project,"checkout","-q","--orphan","other");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  // A parked engine: the fixture process is still owned by the test, not known to the resident.
  fs.unlinkSync(path.join(here.home,"run","engine.json"));
  const record=await here.start().ready();
  const defaults=await request(record,"GET","kuvo/worktrees/where");
  assert.equal(defaults.status,200,defaults.text);
  assert.deepEqual(defaults.json.projects,[{project,name:"project",folder:null}]);
  const named=await request(record,"GET","kuvo/worktrees/where?directory="+encodeURIComponent(path.join(here.home,"trees")));
  assert.equal(named.status,200,named.text);
  assert.deepEqual(named.json.projects,[{project,name:"project",folder:path.join(here.home,"trees"),exists:false,canMake:true}]);
  assert.equal(fs.existsSync(path.join(here.home,"run","engine.json")),false);
});

test("an old Mac record is taken over once and then follows the checkout's kept branch", async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-old-record");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  const root=path.join(here.home,"tree");
  fs.mkdirSync(project);
  git(env,project,"init","-q","-b","main");
  git(env,project,"commit","-qm","First","--allow-empty");
  git(env,project,"worktree","add","-qb","old-branch",root);
  const record=await here.start().ready();
  const given={project,root,branch:"old-branch",base:"main"};
  assert.equal((await request(record,"POST","kuvo/worktrees/record",given)).status,200);
  assert.equal((await request(record,"POST","kuvo/worktrees/record",{...given,branch:"other"})).status,200);
  const listed=await request(record,"GET","kuvo/worktrees?records=1");
  assert.equal(listed.status,200,listed.text);
  assert.deepEqual(listed.json.worktrees,[{...given,folder:root}]);
  const gone=path.join(here.home,"gone");
  assert.equal((await request(record,"POST","kuvo/worktrees/record",{removed:true,folder:gone,project})).status,200);
  const projects=await request(record,"GET","kuvo/projects");
  assert.equal(projects.status,200,projects.text);
  assert.equal(projects.json.worktrees[gone],project);
});

test("Settings shows worktree locations and refuses a stale removal confirmation", {timeout:60000}, async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-settings");
  fs.rmSync(path.join(here.home, "run", "engine.json"), { force: true });
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"Initial\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  write(path.join(here.home,"box/kuvo-settings-v1.json"),"{}\n");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const record=await here.start().ready();
  const ask=here.connect(record);
  const page=async()=>{
    const result=await ask("GET","kuvo/settings/worktrees");
    assert.equal(result.status,200,result.text);
    return result.json;
  };
  const row=(shown,id)=>shown.groups.flatMap(g=>g.rows.flatMap(r=>[r,...(r.items??[])])).find(r=>r.id===id);
  const initial=await page();
  assert.equal(row(initial,"worktrees-folder").value,"");
  assert.deepEqual(row(initial,"worktrees").items,[]);
  const selected=path.join(project,".trees");
  const field=row(initial,"worktrees-folder");
  const changed=await ask("PATCH","kuvo/settings/worktrees",{row:field.id,was:field.revision,value:selected});
  assert.equal(changed.status,200,changed.text);
  assert.equal(row(changed.json,"worktrees-folder").value,selected);
  assert.equal(row(changed.json,"place-"+project).tone,"warning");
  const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
  assert.equal(made.status,200,made.text);
  const root=made.json.root;
  const checkout=shown=>row(shown,"worktrees").items.find(item=>item.value?.record?.root===root);
  const shown=await until(async()=> {
    const item=checkout(await page());
    return item?.value?.uncommitted===false&&item;
  },"the checkout's current clean status to be shown",15000);
  assert.equal(shown.actions[0].can,true);
  fs.writeFileSync(path.join(root,"draft"),"Changed after confirmation\n");
  const action=at=>ask("POST","kuvo/settings/worktrees/"+encodeURIComponent(at.id)+"/remove",{was:at.revision});
  const stale=await action(shown);
  assert.equal(stale.status,409,stale.text);
  assert.equal(fs.readFileSync(path.join(root,"draft"),"utf8"),"Changed after confirmation\n");
  const fresh=await until(async()=> {
    const item=checkout(await page());
    return item?.value?.uncommitted===true&&item;
  },"the new confirmation to include uncommitted work",15000);
  const removed=await action(fresh);
  assert.equal(removed.status,200,removed.text);
  assert.equal(fs.existsSync(root),false);
  assert.deepEqual(row(removed.json,"worktrees").items,[]);
});

test("Remove Unused Worktrees… removes the ones with nothing uncommitted and no session in use, listed first, and leaves the rest", {timeout:90000}, async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-unused");
  fs.rmSync(path.join(here.home, "run", "engine.json"), { force: true });
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"Initial\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  write(path.join(here.home,"box/kuvo-settings-v1.json"),"{}\n");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const ask=here.connect(await here.start().ready());
  const page=async()=>{
    const result=await ask("GET","kuvo/settings/worktrees");
    assert.equal(result.status,200,result.text);
    return result.json;
  };
  const row=(shown,id)=>shown.groups.flatMap(g=>g.rows.flatMap(r=>[r,...(r.items??[])])).find(r=>r.id===id);
  const make=async()=>{
    const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
    assert.equal(made.status,200,made.text);
    return made.json.root;
  };
  const busy=await make();
  const clean=await make();
  fs.writeFileSync(path.join(busy,"draft"),"Not committed\n");
  const unused=await until(async()=>{
    const shown=await page();
    const items=row(shown,"worktrees").items;
    const known=items.every(item=>typeof item.value?.uncommitted==="boolean");
    return items.length===2&&known&&shown;
  },"both worktrees' status to be shown",20000);
  const listed=row(unused,"unused-worktrees");
  assert.deepEqual(listed.value.map(tree=>tree.path),[clean]);
  assert.equal(listed.title,"1 unused worktree");
  assert.equal(listed.actions[0].confirm.button,"Remove");
  // The unused one first in the list.
  assert.equal(row(unused,"worktrees").items[0].value.record.root,clean);
  const removed=await ask("POST","kuvo/settings/worktrees/unused-worktrees/remove-unused",{was:listed.revision},undefined,45000);
  assert.equal(removed.status,200,removed.text);
  assert.deepEqual([fs.existsSync(clean),fs.existsSync(busy)],[false,true]);
  assert.equal(fs.readFileSync(path.join(busy,"draft"),"utf8"),"Not committed\n");
  const after=row(await page(),"unused-worktrees");
  assert.equal(after.title,"No unused worktrees");
  assert.equal(after.actions[0].can.why,"None now.");
});

test("Storage's Clean Up removes only the worktrees safe to remove, with their size, and says how many others stay", {timeout:90000}, async t=>{
  const {computer}=await bench(t);
  const here=await computer("worktree-storage");
  fs.rmSync(path.join(here.home, "run", "engine.json"), { force: true });
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"Initial\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  write(path.join(here.home,"box/kuvo-settings-v1.json"),"{}\n");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const ask=here.connect(await here.start().ready());
  const make=async()=>{
    const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
    assert.equal(made.status,200,made.text);
    return made.json.root;
  };
  const dirty=await make();
  const ahead=await make();
  const safe=await make();
  write(path.join(safe,"big"),Buffer.alloc(300000,7));
  git(env,safe,"add","-A");
  git(env,safe,"commit","-qm","Merged");
  git(env,project,"merge","-q","--ff-only",git(env,safe,"rev-parse","HEAD").trim());
  fs.writeFileSync(path.join(dirty,"draft"),"Not committed\n");
  git(env,ahead,"commit","-qm","Not merged yet","--allow-empty");
  const row=(shown,id)=>shown.groups.flatMap(g=>g.rows).find(r=>r.id===id);
  const page=async()=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    return result.json;
  };
  // Measured, the row says what removing them frees.
  await ask("POST","kuvo/settings/storage/used/refresh",{was:row(await page(),"used").revision});
  const shown=await until(async()=>{
    const trees=row(await page(),"worktrees-safe");
    return /^[\d.]+ (KB|MB)$/.test(trees?.aside??"")&&trees;
  },"Storage to measure the safe worktree",30000);
  assert.deepEqual(shown.value.map(tree=>tree.path),[safe]);
  assert.equal(shown.title,"1 worktree safe to remove");
  assert.match(shown.line,/The other 2 \([\d.]+ (bytes|KB|MB)\) are in use or have work not merged yet\.$/);
  assert.equal(shown.actions[0].confirm.title,"Remove 1 worktree?");
  const removed=await ask("POST","kuvo/settings/storage/worktrees-safe/remove-safe",{was:shown.revision},undefined,45000);
  assert.equal(removed.status,200,removed.text);
  assert.deepEqual([fs.existsSync(safe),fs.existsSync(dirty),fs.existsSync(ahead)],[false,true,true]);
  const after=row(await page(),"worktrees-safe");
  assert.equal(after.title,"No worktrees safe to remove");
  assert.equal(after.actions[0].can.why,"None now.");
});

test("Storage's safe removal leaves a worktree changed, committed to or at work since it was read", {timeout:120000}, async t=>{
  const {computer}=await bench(t,{agents:true});
  const here=await computer("worktree-storage-stale");
  const env=isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project=path.join(here.home,"project");
  write(path.join(project,"file"),"Initial\n");
  git(env,project,"init","-q","-b","main");
  git(env,project,"add","-A");
  git(env,project,"commit","-qm","First");
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const ask=here.connect(await here.start().ready());
  const make=async()=>{
    const made=await ask("POST","kuvo/worktrees",{project},undefined,45000);
    assert.equal(made.status,200,made.text);
    return made.json;
  };
  const safe=async trees=>{
    const roots=trees.map(tree=>tree.root).sort();
    return until(async()=>{
      const result=await ask("GET","kuvo/settings/storage");
      assert.equal(result.status,200,result.text);
      const row=result.json.groups.flatMap(g=>g.rows).find(r=>r.id==="worktrees-safe");
      return JSON.stringify((row?.value??[]).map(tree=>tree.path).sort())===JSON.stringify(roots)&&row;
    },"Storage to list "+roots.length+" worktrees safe to remove",30000);
  };
  const remove=row=>ask("POST","kuvo/settings/storage/worktrees-safe/remove-safe",{was:row.revision},undefined,45000);
  // Each time two are read, one changes, and what was read is refused whole.
  const steady=await make();
  const dirty=await make();
  let read=await safe([steady,dirty]);
  fs.writeFileSync(path.join(dirty.root,"draft"),"Not committed\n");
  assert.equal((await remove(read)).status,409);
  const direct=read.value.find(tree=>tree.path===dirty.root);
  assert.equal((await ask("POST","kuvo/worktrees/remove",{path:direct.path,was:direct.was,discard:false})).status,409);
  // (Even with nothing said of how it was read, a removal that throws nothing away leaves it.)
  assert.equal((await ask("POST","kuvo/worktrees/remove",{path:dirty.root,discard:false})).status,409);

  // Merged when it was read, with another commit since.
  const ahead=await make();
  write(path.join(ahead.root,"done"),"Merged\n");
  git(env,ahead.root,"add","-A");
  git(env,ahead.root,"commit","-qm","Merged");
  git(env,project,"merge","-q","--ff-only",git(env,ahead.root,"rev-parse","HEAD").trim());
  read=await safe([steady,ahead]);
  git(env,ahead.root,"commit","-qm","Not merged yet","--allow-empty");
  assert.equal((await remove(read)).status,409);

  // A session started work in it since.
  const busy=await make();
  read=await safe([steady,busy]);
  here.agents.seed("ses_storageBusy",{title:"At work now",directory:busy.folder});
  await here.agents.holdTurn("ses_storageBusy");
  assert.equal((await remove(read)).status,409);
  const working=read.value.find(tree=>tree.path===busy.root);
  assert.equal((await ask("POST","kuvo/worktrees/remove",{path:working.path,was:working.was,discard:false})).status,409);
  for(const tree of [steady,dirty,ahead,busy]) assert.ok(fs.existsSync(tree.root),tree.root);

  // Read again, only the one still safe goes.
  const removed=await remove(await safe([steady]));
  assert.equal(removed.status,200,removed.text);
  assert.deepEqual([steady,dirty,ahead,busy].map(tree=>fs.existsSync(tree.root)),[false,true,true,true]);
  assert.equal(fs.readFileSync(path.join(dirty.root,"draft"),"utf8"),"Not committed\n");
  assert.equal(git(env,ahead.root,"log","-1","--format=%s").trim(),"Not merged yet");
  await here.agents.finishTurn("ses_storageBusy");
});

test("Storage deletes only the archived sessions it showed, with the saved changes it said go with them", {timeout:120000}, async t=>{
  const {computer}=await bench(t,{agents:true});
  const here=await computer("storage-archived-stale");
  const project=path.join(here.home,"project");
  const gone=path.join(here.home,"removed-tree");
  fs.mkdirSync(project,{recursive:true});
  write(path.join(here.home,"box","projects.json"),JSON.stringify({projects:[{directory:project}]}));
  const record=saved=>write(path.join(here.home,"box","worktrees.json"),JSON.stringify({
    worktrees:[],
    restorable:[{root:gone,folder:gone,project,branch:"old",head:"fixture",...(saved?{snapshot:"saved-changes"}:{})}],
  }));
  record(false);
  const seed=(id,directory,archived=true)=>here.agents.seed(id,{title:id,directory,metadata:{"kuvo.archived":archived}});
  seed("ses_archivedOne",project);
  seed("ses_archivedTwo",project);
  seed("ses_archivedSaved",gone);
  seed("ses_later",project,false);
  const ask=here.connect(await here.start().ready());
  const shown=async(ids,holds=()=>true)=>until(async()=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    const row=result.json.groups.flatMap(g=>g.rows).find(r=>r.id==="archived-sessions");
    return Array.isArray(row?.value)&&JSON.stringify(row.value.map(each=>each.id).sort())===JSON.stringify([...ids].sort())&&holds(row)&&row;
  },"Storage to list "+ids.join(", "),30000);
  const remove=row=>ask("POST","kuvo/settings/storage/archived-sessions/delete-archived",{was:row.revision},undefined,45000);
  const archive=async(id,archived)=>{
    const result=await ask("POST","kuvo/sessions/"+id+"/archive",{archived});
    assert.equal(result.status,200,result.text);
  };
  // (The session list follows a change a moment after it's made.)
  const listed=async(id,holds)=>until(async()=>{
    const each=(await ask("GET","kuvo/sessions/list")).json.sessions?.[id];
    return each&&holds(each)&&each;
  },id+" to be listed as it is now",15000);
  const here_=id=>fs.existsSync(path.join(here.home,"agents/sessions",id,"session.json"));
  const all=["ses_archivedOne","ses_archivedTwo","ses_archivedSaved"];
  const SAVED="The changes kept to restore";

  // Changes saved since it was read: what was read never said they go, so nothing does.
  let read=await shown(all);
  assert.ok(!read.actions[0].confirm.body.includes(SAVED),read.actions[0].confirm.body);
  const unsaid=read.value.find(each=>each.id==="ses_archivedSaved");
  record(true);
  assert.equal((await remove(read)).status,409);
  assert.equal((await ask("DELETE","kuvo/sessions/ses_archivedSaved",{was:unsaid.was})).status,409);
  read=await shown(all,row=>row.actions[0].confirm.body.includes(SAVED));
  assert.equal(read.actions[0].confirm.title,"Delete 3 sessions?");
  assert.equal(read.value.find(each=>each.id==="ses_archivedSaved").was.confirm.message,SAVED+" its worktree are deleted too.");

  // One more archived since, then one restored since: each refused whole.
  await archive("ses_later",true);
  await listed("ses_later",each=>each.archived===true);
  assert.equal((await remove(read)).status,409);
  read=await shown([...all,"ses_later"]);
  const restored=read.value.find(each=>each.id==="ses_archivedOne");
  await archive("ses_archivedOne",false);
  // (By itself it's refused at once, even before the list says it's restored.)
  assert.equal((await ask("DELETE","kuvo/sessions/ses_archivedOne",{was:restored.was})).status,409);
  await listed("ses_archivedOne",each=>each.archived!==true);
  assert.equal((await remove(read)).status,409);
  for(const id of [...all,"ses_later"]) assert.ok(here_(id),id);

  // One that started work since it was read, still archived: refused whole, and by itself too.
  read=await shown(["ses_archivedTwo","ses_archivedSaved","ses_later"]);
  const idle=read.value.find(each=>each.id==="ses_later");
  await here.agents.holdTurn("ses_later");
  await archive("ses_later",true);
  await listed("ses_later",each=>each.archived===true&&each.running===true);
  const {updated}=JSON.parse(fs.readFileSync(path.join(here.home,"agents/sessions/ses_later/session.json"),"utf8")).time;
  assert.equal((await remove(read)).status,409);
  assert.equal((await ask("DELETE","kuvo/sessions/ses_later",{was:idle.was})).status,409);
  // (As it is now in every other way: at work alone keeps it.)
  assert.equal((await ask("DELETE","kuvo/sessions/ses_later",{was:{...idle.was,updated}})).status,409);

  // Read again: only those still archived and not at work go.
  const deleted=await remove(await shown(["ses_archivedTwo","ses_archivedSaved"]));
  assert.equal(deleted.status,200,deleted.text);
  assert.deepEqual(["ses_archivedOne","ses_archivedTwo","ses_archivedSaved","ses_later"].map(here_),[true,false,false,true]);

  // Finished, and archived by hand later than it was last used: it goes as it's read then.
  await here.agents.finishTurn("ses_later");
  await archive("ses_later",false);
  await archive("ses_later",true);
  await until(async()=>{
    const last=await remove(await shown(["ses_later"]));
    assert.ok([200,409].includes(last.status),last.text);
    return !here_("ses_later");
  },"Storage to delete the one archived by hand",30000);
});

// An archived session not used in a long time, with a side chat, on a computer of its own.
async function besideStorage(t,name,seeds=()=>{}){
  const {computer}=await bench(t,{agents:true});
  const here=await computer(name);
  const old=Date.now()-100*86400000;
  const seed=(id,metadata,messages)=>here.agents.seed(id,{title:id,created:old,updated:old,metadata,messages});
  const main="ses_storageMain", side="ses_storageSide";
  seed(main,{"kuvo.archived":true});
  seed(side,{kuvo:{sideOf:main}});
  seeds(seed);
  const ask=here.connect(await here.start().ready());
  const read=async id=>{
    const result=await ask("GET","kuvo/settings/storage");
    assert.equal(result.status,200,result.text);
    return result.json.groups.flatMap(g=>g.rows).find(r=>r.id===id);
  };
  const ids=row=>Array.isArray(row?.value)?row.value.map(each=>each.id).sort():[];
  const shown=()=>until(async()=>{
    const row=await read("archived-sessions");
    return ids(row).join()===main&&row;
  },"Storage to list "+main,30000);
  const remove=row=>ask("POST","kuvo/settings/storage/archived-sessions/delete-archived",{was:row.revision},undefined,45000);
  return {
    here, ask, read, ids, main, side, shown, remove,
    direct:row=>ask("DELETE","kuvo/sessions/"+main,{was:row.value[0].was}),
    kept:()=>[main,side].map(id=>fs.existsSync(path.join(here.home,"agents/sessions",id,"session.json"))),
    // (With nothing going on, they go together.)
    goes:()=>until(async()=>{
      const last=await remove(await shown());
      assert.ok([200,409].includes(last.status),last.text);
      return [main,side].every(id=>!fs.existsSync(path.join(here.home,"agents/sessions",id)));
    },"Storage to delete the session and its side chat",30000),
  };
}

test("Storage's Clean Up keeps an old session whose side chat was used since, and never takes a side chat by itself", {timeout:60000}, async t=>{
  const {read,ids,main}=await besideStorage(t,"storage-side-age",seed=>{
    const now=Date.now();
    seed("ses_oldAlone");
    seed("ses_oldMain");
    seed("ses_oldMainSide",{kuvo:{sideOf:"ses_oldMain"}},[
      {type:"user",text:"Look into this",time:{created:now}},
      {type:"assistant",content:[{type:"text",text:"Done."}],time:{created:now,completed:now}},
      {type:"idle",time:{created:now}},
    ]);
  });
  const row=await until(async()=>{
    const row=await read("old-sessions");
    return ids(row).includes("ses_oldAlone")&&row;
  },"Storage to list the old sessions",30000);
  assert.deepEqual(ids(row),["ses_oldAlone",main]);
});

test("Storage keeps an archived session whose side chat took a turn since it was read", {timeout:120000}, async t=>{
  const {here,side,shown,remove,direct,kept,goes}=await besideStorage(t,"storage-side-used");
  const row=await shown();
  await here.agents.holdTurn(side);
  await here.agents.finishTurn(side);
  const [whole,alone]=[await remove(row),await direct(row)];
  assert.deepEqual([whole.status,alone.status,...kept()],[409,409,true,true]);
  await goes();
});

test("Storage keeps an archived session while a message waits for its side chat", {timeout:120000}, async t=>{
  const {here,ask,side,shown,remove,direct,kept,goes}=await besideStorage(t,"storage-side-waits");
  const at="kuvo/sessions/"+side;
  assert.equal((await ask("POST",at+"/stop",{})).status,200);
  const words="Still needed for later";
  const sent=await ask("POST",at+"/send",{id:"msg_storageSideWaits",words,delivery:"queue"});
  assert.equal(sent.status,200,sent.text);
  assert.deepEqual(sent.json,{waits:true});
  const waiting=()=>fs.existsSync(path.join(here.home,"run/waiting/msg_storageSideWaits.json"));
  // (Read with the message there already: Storage leaves the session out, and says no more.)
  const whole=await remove(await shown());
  assert.deepEqual([whole.status,...kept(),waiting()],[200,true,true,true]);
  assert.equal((await direct(await shown())).status,409);
  assert.deepEqual([...kept(),waiting()],[true,true,true]);
  assert.ok(!here.agents.prompts().some(prompt=>prompt.includes(words)));

  // Let on, the message reaches the agent: nothing of it was lost.
  assert.equal((await ask("POST",at+"/queue/resume",{})).status,200);
  await until(()=>here.agents.prompts().some(prompt=>prompt.includes(words)),"The message that waited was never sent.",20000);
  await goes();
});

test("new checkouts use the chosen folder and current commit, and a refused branch leaves nothing behind", { timeout: 60000 }, async t => {
  const { computer } = await bench(t, { agents: true });
  const here = await computer("native-checkout");
  const env = isolatedEnv(path.dirname(here.home));
  allowFixtureGit(env, here.env);
  const project = path.join(here.home, "project");
  const parent = path.join(here.home, "chosen");
  write(path.join(project, "file"), "First\n");
  git(env, project, "init", "-q", "-b", "main");
  git(env, project, "add", "-A");
  git(env, project, "commit", "-qm", "First");
  git(env, project, "switch", "-qc", "topic");
  write(path.join(project, "file"), "Topic\n");
  git(env, project, "commit", "-qam", "Topic");
  const head = git(env, project, "rev-parse", "HEAD");
  write(path.join(project, "file"), "Uncommitted\n");
  write(path.join(parent, "existing", "sentinel"), "Keep this.");
  const config = path.join(here.home, "box/kuvo-settings-v1.json");
  write(config, JSON.stringify({ worktree: { directory: parent }, branch_prefix: "blocked/" }));
  git(env, project, "branch", "blocked");
  const ask = here.connect(await here.start().ready());
  const before = git(env, project, "worktree", "list", "--porcelain");
  const refused = await ask("POST", "kuvo/worktrees", { project });
  assert.equal(refused.status, 502, refused.text);
  assert.equal(git(env, project, "worktree", "list", "--porcelain"), before);
  assert.deepEqual(fs.readdirSync(parent), ["existing"]);
  assert.deepEqual((await ask("GET", "kuvo/worktrees?records=1")).json.worktrees, []);
  assert.equal(git(env, project, "rev-parse", "blocked"), head);
  const patched = await ask("PATCH", "kuvo/config", { changes: [{ path: ["branch_prefix"], value: "kuvo/", was: "blocked/" }] });
  assert.equal(patched.status, 200, patched.text);
  // Git can register a checkout and then report failure (a post-checkout hook refused it).
  const hook = path.join(project, ".git", "hooks", "post-checkout");
  write(hook, "#!/bin/sh\nexit 1\n", { mode: 0o755 });
  const failedCheckout = await ask("POST", "kuvo/worktrees", { project });
  assert.equal(failedCheckout.status, 502, failedCheckout.text);
  assert.equal(git(env, project, "worktree", "list", "--porcelain"), before);
  assert.deepEqual(fs.readdirSync(parent), ["existing"]);
  assert.deepEqual((await ask("GET", "kuvo/worktrees?records=1")).json.worktrees, []);
  // Simulate a branch becoming occupied as the checkout is made. The generated folder name
  // needn't be predictable, and the existing branch must not be switched or deleted.
  write(hook, '#!/bin/sh\nif ! git symbolic-ref --quiet HEAD >/dev/null; then git branch "kuvo/$(basename "$PWD")" main; fi\n', { mode: 0o755 });
  const roots = [];
  for (let i = 0; i < 2; ++i) {
    const made = await ask("POST", "kuvo/worktrees", { project });
    assert.equal(made.status, 200, made.text);
    const { root, branch, base } = made.json;
    assert.equal(fs.realpathSync(path.dirname(root)), fs.realpathSync(parent));
    assert.equal(base, "topic");
    const inUse = "kuvo/" + path.basename(root);
    if (i === 0) {
      assert.equal(branch, inUse + "-2");
      assert.equal(git(env, project, "rev-parse", inUse), git(env, project, "rev-parse", "main"));
      fs.rmSync(hook);
    } else {
      assert.ok(branch === inUse || branch === inUse + "-2", branch);
    }
    assert.equal(git(env, root, "rev-parse", "HEAD"), head);
    assert.equal(fs.readFileSync(path.join(root, "file"), "utf8"), "Topic\n");
    roots.push(root);
  }
  assert.notEqual(roots[0], roots[1]);
  assert.equal(fs.readFileSync(path.join(parent, "existing", "sentinel"), "utf8"), "Keep this.");
  assert.equal(fs.readFileSync(path.join(project, "file"), "utf8"), "Uncommitted\n");
  assert.equal(git(env, project, "symbolic-ref", "--short", "HEAD"), "topic");
  // On Unix, temporarily make the native inventory unreadable without changing its contents.
  // (Windows file watchers can hold the directory open against rename.)
  if (process.platform !== "win32") {
    const sessions = path.join(here.home, "agents", "sessions");
    const kept = sessions + "-kept";
    const existed = fs.existsSync(sessions);
    if (existed) fs.renameSync(sessions, kept);
    write(sessions, "Not a directory.");
    try {
      assert.equal((await ask("GET", "kuvo/worktrees")).status, 503);
      assert.equal((await ask("POST", "kuvo/worktrees/remove", { path: roots[0] })).status, 503);
      assert.ok(roots.every(root => fs.existsSync(root)));
    } finally {
      fs.rmSync(sessions);
      if (existed) fs.renameSync(kept, sessions);
    }
    assert.equal((await ask("GET", "kuvo/worktrees")).status, 200);
  }
  assert.equal(here.engine.asked.some(row => row.path === "/api/worktree"), false);
});
