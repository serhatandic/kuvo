// Owner sessions, real local Git repositories, and the existing CLI boundary. No real gh account.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { test } from "node:test";
import { bench } from "./bench.mjs";
import { offShape } from "./match.mjs";
import { boxBinary, openLine, request, until, write } from "./adapter.mjs";
import { allowFixtureGit, git } from "./engine.mjs";

const app = { "x-kuvo-from": "app" };
const rust = !boxBinary().typescript;
const sha = "1234567890123456789012345678901234567890";
const fixture = folder => {
  const bin = path.join(folder, "fixture");
  const program = path.join(bin, process.platform === "win32" ? "gh.cmd" : "gh");
  write(path.join(bin, "gh.cjs"), `
    const fs = require("node:fs"), path = require("node:path");
    const root = process.env.PR_FIXTURE;
    const query = process.argv.find(arg => arg.startsWith("query="));
    if (!query) process.exit(1);
    fs.appendFileSync(path.join(root, "asked"), JSON.stringify(query) + "\\n");
    const states = JSON.parse(fs.readFileSync(path.join(root, "states"), "utf8"));
    const data = {};
    for (const match of query.matchAll(/(p\\d+): repository\\(owner: "example", name: "app"\\) \\{ pullRequests\\(headRefName: "([^"]+)"/g)) {
      const [, alias, branch] = match;
      data[alias] = { pullRequests: { nodes: states[branch] ? [{...states[branch], headRefName: branch}] : [] }};
    }
    process.stdout.write(JSON.stringify({ data }));
  `);
  write(program, process.platform === "win32"
    ? '@echo off\r\n"%PR_NODE%" "%PR_FIXTURE%\\gh.cjs" %*\r\n'
    : '#!/bin/sh\nexec "$PR_NODE" "$PR_FIXTURE/gh.cjs" "$@"\n');
  if (process.platform !== "win32") fs.chmodSync(program, 0o700);
  write(path.join(bin, "states"), "{}");
  return { PATH: bin + path.delimiter + process.env.PATH, PR_NODE: process.execPath, PR_FIXTURE: bin,
    GH_CONFIG_DIR: path.join(bin, "account"), GH_TOKEN: "", GITHUB_TOKEN: "" };
};

function repository(here, name, linked = false) {
  const folder = path.join(here.home, name);
  const project = linked ? path.join(here.home, name + "-project") : folder;
  fs.mkdirSync(project, {recursive: true});
  git(here.env, project, "init", "-b", linked ? "main" : name);
  git(here.env, project, "commit", "--allow-empty", "-m", "First");
  git(here.env, project, "remote", "add", "origin", "https://github.com/example/app.git");
  const bare = path.join(here.home, name + "-remote.git");
  git(here.env, project, "init", "--bare", bare);
  git(here.env, project, "remote", "set-url", "--push", "origin", bare);
  if (linked) {
    git(here.env, project, "push", "origin", "main");
    git(here.env, project, "worktree", "add", "-b", name, folder, "origin/main");
  }
  here.agents.seed("ses_" + name, { directory: folder });
  return folder;
}

const node = (state, draft, review, mergeable, check, head = sha) => ({
  number: 17, url: "https://github.com/example/app/pull/17", title: "A feature",
  state, isDraft: draft, reviewDecision: review, mergeable, headRefOid: head,
  baseRefName: "main",
  latestOpinionatedReviews: {pageInfo:{hasNextPage:false},nodes: review === "REVIEW_REQUIRED" ? [] : [
    {author:{login:"alice"},authorCanPushToRepository:true,state:"APPROVED",submittedAt:"2026-12-03T07:00:00Z"},
    {author:{login:"bob"},authorCanPushToRepository:true,state:review,submittedAt:"2026-12-03T08:00:00Z"},
    {author:{login:"visitor"},authorCanPushToRepository:false,state:review,submittedAt:"2026-12-03T09:00:00Z"},
  ]},
  updatedAt: "2026-12-03T08:00:00Z", createdAt: new Date().toISOString(),
  headRepositoryOwner: {login:"example"}, headRepository: {nameWithOwner:"example/app"},
  additions: 7, deletions: 2,
  commits: {nodes:[{commit:{statusCheckRollup:{contexts:{
    nodes:[
      {__typename:"CheckRun",name:"build",status:check === "IN_PROGRESS" ? check : "COMPLETED",conclusion:check === "IN_PROGRESS" ? null : check},
      {__typename:"StatusContext",context:"lint",state:check === "IN_PROGRESS" ? "PENDING" : check},
      {__typename:"StatusContext",context:"format",state:"SUCCESS"},
    ],
    checkRunCountsByState:[{state:check,count:1}],statusContextCountsByState:check === "SUCCESS" ? [{state:"SUCCESS",count:2}] : [{state:"SUCCESS",count:1},{state:check === "IN_PROGRESS" ? "PENDING" : check,count:1}]
  }}}}]},
});
const trace = here => {
  const file = path.join(here.env.PR_FIXTURE, "asked");
  return fs.existsSync(file) ? fs.readFileSync(file, "utf8").trim().split("\n").map(JSON.parse) : [];
};
const states = (here, value) => write(path.join(here.env.PR_FIXTURE, "states"), JSON.stringify(value));
const local = (record, id) => request(record, "GET", "kuvo/sessions/list", undefined, app).then(r => r.json?.sessions?.[id]);
const push = (here, folder, branch) => {
  git(here.env, folder, "commit", "--allow-empty", "-m", "Pushed revision");
  // The local bare remote stands in for the network side of a real git push.
  git(here.env, folder, "push", "origin", "HEAD:refs/heads/" + branch);
  return git(here.env, folder, "rev-parse", "HEAD");
};

test("one CLI read covers several sessions, and a pushed branch's PR changes on the list and detail", { skip: !rust, timeout: 60000 }, async t => {
  const { computer } = await bench(t, {agents: true});
  const here = await computer("Studio", undefined, fixture);
  allowFixtureGit(process.env, here.env);
  const first = repository(here, "feature", true);
  repository(here, "other");
  here.agents.seed("ses_same_branch", { directory: first });
  const record = await here.start().ready();
  const seen = await until(async () => {
    const one = await local(record, "ses_feature");
    const two = await local(record, "ses_other");
    const shared = await local(record, "ses_same_branch");
    return one?.branch === "feature" && two?.branch === "other" && shared?.branch === "feature" && [one, two, shared];
  }, "Both branch rows never appeared", 20000);
  assert.equal(seen[0].pull, undefined);
  assert.equal(seen[1].pull, undefined);
  assert.equal(seen[2].pull, undefined);
  assert.equal(trace(here).length, 1);
  assert.match(trace(here)[0], /p0:.*headRefName: "feature".*p1:.*headRefName: "other"/);
  assert.doesNotMatch(trace(here)[0], /p2:/);

  // A PR opened outside Kuvo's create route; the next push's local ref notice reads it at once.
  states(here, {feature:node("OPEN",true,"REVIEW_REQUIRED","UNKNOWN","IN_PROGRESS")});
  push(here, first, "feature");
  const pull = state => until(async () => {
    const row = await local(record, "ses_feature");
    return row?.pull?.state === state && row.pull;
  }, `Never saw ${state}`, 15000);
  const draft = await pull("draft");
  const list = await request(record,"GET","kuvo/sessions/list",undefined,app);
  assert.equal(offShape("GET","kuvo/sessions/list",list),null);
  assert.deepEqual(draft.checks, {state:"pending",passed:1,failed:0,pending:2,pendingNames:["build","lint"]});
  assert.equal(draft.reviewDecision, "review_required");
  assert.deepEqual(draft.display,{state:"draft",words:"Draft",also:["Checks running"]});
  assert.equal(draft.baseBranch,"main");
  assert.equal(draft.approvalCount,0);
  assert.equal(draft.reviewer,undefined);
  assert.equal(draft.mergeable, undefined);
  assert.equal(draft.url, "https://github.com/example/app/pull/17");
  assert.equal(draft.title, "A feature");
  assert.equal(draft.headSha, sha);
  assert.equal(draft.updatedAt,"2026-12-03T08:00:00Z");
  const detail = await request(record, "GET", "kuvo/agents/api/session/ses_feature", undefined, app);
  assert.equal(detail.status, 200, detail.text);
  assert.deepEqual(detail.json.data.pull, draft);
  assert.deepEqual((await local(record,"ses_same_branch")).pull,draft);

  states(here, {feature:node("OPEN",false,"CHANGES_REQUESTED","CONFLICTING","FAILURE")});
  push(here, first, "feature");
  const failing = await pull("open");
  assert.equal(failing.reviewDecision,"changes_requested");
  assert.deepEqual(failing.display,{state:"conflicts",words:"Conflicts with main",also:["2 of 3 checks failing","Changes requested by bob"]});
  assert.equal(failing.mergeable,false);
  assert.equal(failing.reviewer,"bob");
  assert.equal(failing.approvalCount,1);
  assert.deepEqual(failing.checks,{state:"failing",passed:1,failed:2,pending:0,failedNames:["build","lint"]});
  states(here, {feature:node("OPEN",false,"APPROVED","MERGEABLE","SUCCESS","new-head")});
  push(here, first, "feature");
  const approved = await until(async () => {
    const fact = (await local(record,"ses_feature"))?.pull;
    return fact?.reviewDecision === "approved" && fact;
  }, "Approval not refreshed",15000);
  assert.equal(approved.mergeable,true);
  assert.deepEqual(approved.display,{state:"approved",words:"Ready to merge",also:[]});
  assert.equal(approved.reviewer,"bob");
  assert.equal(approved.approvalCount,3);
  assert.equal(approved.headSha,"new-head");
  assert.deepEqual(approved.checks,{state:"passing",passed:3,failed:0,pending:0});
  states(here, {feature:node("MERGED",false,"APPROVED","UNKNOWN","SUCCESS","new-head")});
  push(here, first, "feature");
  const merged = await pull("merged");
  assert.equal(merged.number,17);
  assert.deepEqual(merged.display,{state:"merged",words:"Merged",also:[]});
  assert.equal(merged.baseBranch,"main");
  assert.equal(merged.reviewer,"bob");
  assert.equal(merged.approvalCount,3);
  git(here.env, first, "switch", "-c", "another");
  const switched = await until(async () => {
    const row=await local(record,"ses_feature");
    return row?.branch === "another" && row;
  }, "Branch change not noticed",15000);
  assert.equal(switched.pull,undefined);
});

test("the other computer supplies its PR and no gh is one computer-wide reason", {skip:!rust, timeout:90000}, async t => {
  const {computer, leases} = await bench(t,{agents:true});
  const studio = await computer("Studio");
  const lab = await computer("Lab",undefined,fixture);
  allowFixtureGit(process.env,studio.env);
  allowFixtureGit(process.env,lab.env);
  if (process.platform !== "win32") {
    // The agent fixture bin has only stand-in tools. Include real Git, but
    // not the host's system PATH (which might include a packaged gh).
    const bin = studio.env.PATH.split(path.delimiter)[0];
    fs.symlinkSync(execFileSync("which", ["git"], {encoding:"utf8"}).trim(), path.join(bin,"git"));
    studio.env.PATH = bin;
  }
  repository(studio,"no_gh");
  repository(studio,"also_no_gh");
  const remoteFolder = repository(lab,"remote");
  states(lab,{remote:node("OPEN",false,"APPROVED","MERGEABLE","SUCCESS")});
  const record = await studio.start().ready();
  const ask = studio.connect(record);
  const missing = await until(async () => {
    const r=await ask("GET","kuvo/sessions/list");
    return r.json?.pullReasons?.here && r.json;
  },"No reason for the missing CLI",20000);
  assert.equal(missing.sessions.ses_no_gh.pull,undefined);
  assert.equal(missing.sessions.ses_also_no_gh.pull,undefined);
  assert.deepEqual(Object.keys(missing.pullReasons), ["here"]);
  assert.match(missing.pullReasons.here,/Install GitHub CLI/);
  const setup=(await ask("GET","kuvo/setup")).json;
  const invite=await ask("POST","kuvo/computers/add/code",{},{"x-kuvo-from":"mac"});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.setup),"No setup lease");
  const joined=await lab.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const labRecord=await lab.start().ready();
  const found = await until(async()=> {
    const row=await local(labRecord,"ses_remote");
    return row?.pull;
  },"Lab did not read its PR",20000);
  const line=await openLine(record,"","kuvo/setup/sessions/list/events",app,30000);
  t.after(()=>line.close());
  let initial = false;
  for await(const frame of line.frames()){
    const row=frame.sessions?.ses_remote;
    if(!row?.pull) continue;
    assert.equal(row.computer.name,"Lab");
    assert.deepEqual(Object.keys(frame.pullReasons), [setup.you.key]);
    if (!initial) {
      assert.deepEqual(row.pull,found);
      assert.equal(trace(lab).length,1);
      initial = true;
      states(lab,{remote:node("MERGED",false,"APPROVED","UNKNOWN","SUCCESS")});
      push(lab,remoteFolder,"remote");
      continue;
    }
    if (row.pull.state !== "merged") continue;
    assert.equal(trace(lab).length,2);
    const detail = await ask("GET", `kuvo/peer-session/${row.computer.id}/ses_remote/session`, undefined, app);
    assert.equal(detail.status,200,detail.text);
    assert.deepEqual(detail.json.data.pull,row.pull);
    return;
  }
  assert.fail("The other computer's PR never appeared");
});

test("auto archive distinguishes merged and closed PRs and respects restore", {skip: !rust, timeout:90000}, async t => {
  const {computer} = await bench(t,{agents:true});
  const here = await computer("PR archive",undefined,fixture);
  allowFixtureGit(process.env,here.env);
  const folder = repository(here,"merged");
  repository(here,"closed");
  repository(here,"working");
  repository(here,"queued");
  repository(here,"asking");
  repository(here,"pinned");
  repository(here,"zzwitness");
  const restoredWitness = repository(here,"zzrestored");
  here.agents.seed("ses_pinned", {directory:path.join(here.home,"pinned"),metadata:{"kuvo.pinned":true}});
  const initial = {merged:node("MERGED",false,"APPROVED","MERGEABLE","SUCCESS"),
    zzrestored:node("OPEN",false,"APPROVED","MERGEABLE","SUCCESS"),
    closed:node("CLOSED",false,"APPROVED","MERGEABLE","SUCCESS"),
    ...Object.fromEntries(["working","queued","asking","pinned","zzwitness"].map(name=>[name,node("MERGED",false,"APPROVED","MERGEABLE","SUCCESS")]))};
  states(here,initial);
  const record = await here.start().ready();
  const call = (method,route,body)=>request(record,method,route,body,app);
  await until(async()=>(await local(record,"ses_merged"))?.pull?.state==="merged" &&
    (await local(record,"ses_closed"))?.pull?.state==="closed","PR facts did not appear",20000);
  assert.ok(!(await local(record,"ses_merged")).archived);
  await here.agents.holdTurn("ses_working");
  const paused = await call("POST","kuvo/sessions/ses_queued/stop",{});
  assert.equal(paused.status,200,paused.text);
  assert.equal(paused.json.paused,true);
  const queued = await call("POST","kuvo/sessions/ses_queued/send",{id:"msg_waiting",words:"Wait here",delivery:"queue"});
  assert.equal(queued.status,200,queued.text);
  assert.equal(queued.json.waits,true);
  here.agents.script("Ask before archive",[{ask:["_x.ai/ask_user_question",{toolCallId:"q1",questions:[{id:"next",question:"Go on?",options:[{label:"Yes"}]}]}]}]);
  assert.equal((await call("POST","kuvo/sessions/ses_asking/send",{id:"msg_asking",words:"Ask before archive"})).status,200);
  await until(async()=>(await local(record,"ses_asking"))?.asked,"Question did not appear");
  const route = "kuvo/agents/api/kuvo/usage/settings";
  assert.equal((await call("PUT",route,{autoArchiveMerged:true})).status,200);
  await until(async()=>(await local(record,"ses_merged"))?.archived && (await local(record,"ses_zzwitness"))?.archived,"Merged PRs did not archive");
  for (const name of ["closed","working","queued","asking","pinned"]) {
    assert.ok(!(await local(record,"ses_"+name)).archived, name+" was archived");
  }
  assert.equal((await call("POST","kuvo/sessions/ses_merged/archive",{archived:false})).status,200);
  await until(async()=>(await local(record,"ses_merged"))?.pull?.state==="merged","Restored PR did not return",20000);
  states(here,{...initial,zzrestored:node("MERGED",false,"APPROVED","MERGEABLE","SUCCESS")});
  push(here,restoredWitness,"zzrestored");
  await until(async()=>(await local(record,"ses_zzrestored"))?.archived,"Restore witness PR did not archive",20000);
  assert.ok(!(await local(record,"ses_merged")).archived);
  states(here,{...initial,merged:{...node("MERGED",false,"APPROVED","MERGEABLE","SUCCESS"),number:18,url:"https://github.com/example/app/pull/18"},
    closed:node("CLOSED",false,"APPROVED","MERGEABLE","SUCCESS")});
  push(here,folder,"merged");
  await until(async()=>(await local(record,"ses_merged"))?.archived,"New merged PR did not archive",20000);
});
