// A seeded process-crash rehearsal, not a physical power-cut simulation: the
// kernel and filesystem caches remain alive. Only the resident we started is
// killed; its real agent holders and their deterministic model stand-ins survive.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { createHash } from "node:crypto";
import { setTimeout as delay } from "node:timers/promises";
import { test } from "node:test";
import { queueReady, request, until, write } from "./adapter.mjs";
import { bench } from "./bench.mjs";

const headers = { "x-kuvo-from": "app" };
const sha = bytes => createHash("sha256").update(bytes).digest("hex");
const seed = 0x83602d;
const rounds = 6;
function random(seed) {
  let state = seed;
  return n => {
    state = (Math.imul(state, 1664525) + 1013904223) >>> 0;
    return (state >>> 8) % n;
  };
}

test("seeded resident crashes preserve confirmed work, messages, wakes and outputs", {
  skip: process.platform === "win32",
  timeout: 180000,
}, async t => {
  const pick = random(seed);
  const { computer } = await bench(t, { agents: true });
  const here = await computer("crash-rehearsal");
  const busy = "ses_crashBusy", wakeSession = "ses_crashWake";
  here.agents.seed(busy, { directory: here.home });
  here.agents.seed(wakeSession, { directory: here.home });
  const queue = `kuvo/sessions/${busy}/queue`;
  const wakes = `kuvo/wakes/${wakeSession}`;
  const artifactRoot = path.join(here.home, "artifacts");
  const old = "Earlier output.\n", current = "New output to preserve.\n";
  write(path.join(artifactRoot, "key"), Buffer.alloc(32, 0x24));
  const entries = [];
  const fixtures = Array.from({length: rounds}, (_, i) => {
    const project = path.dirname(here.home), doc = path.join(project, `output-${i}.md`);
    const id = "art_" + sha(doc).slice(0, 24);
    write(doc, current);
    const a = { id, path: doc, name: path.basename(doc), kind: "document", type: "text/markdown",
      where: { bots: [], project, sessions: [busy], groups: [] },
      pinned: null, gone: null, updated: "2026-10-26T10:01:00.000Z" };
    for (const [n, bytes] of [[1, old], [2, current]]) {
      const digest = sha(bytes);
      write(path.join(artifactRoot, "copies", digest.slice(0, 2), digest), bytes);
      entries.push({ a, v: { n, at: `2026-10-26T10:0${n}:00.000Z`, by: {kind:"agent", session:busy, agent:"engine"},
        turn: {session:busy, message:`m${i}-${n}`}, via:["write"], status:n===1?"added":"modified", edits:1,
        lines:{added:1, removed:n-1}, size:Buffer.byteLength(bytes), hash:"sha256:"+digest, kept:true }, formatVersion:1 });
    }
    return { doc, id };
  });
  write(path.join(artifactRoot, "log", "2026-10.jsonl"), entries.map(e => JSON.stringify(e)).join("\n")+"\n");

  const confirmed = [];
  let child = here.start(), record = await child.ready();
  const ask = (method, route, body, extra={}) => request(record, method, route, body, {...headers,...extra});
  const ok = async (...args) => {
    const reply = await ask(...args);
    assert.equal(reply.status, 200, reply.text);
    return reply.json;
  };
  await queueReady(ask);
  // A later turn may carry an unread message in its history. Only new inputs count as sends.
  const said = here.agents.inputs;
  const heard = words => said().filter(text => text.includes(words)).length;
  const verify = async (released = false) => {
    const rows = (await ok("GET", "kuvo/work-queue?owner=all")).items;
    const scheduled = (await ok("GET", wakes)).wakes;

    for (const saved of confirmed) {
      assert.equal(rows.filter(row=>row.id===saved.item).length, 1, "confirmed Work Queue item");
      const actual = rows.find(row=>row.id===saved.item).title;
      if (saved.edited) assert.equal(actual,saved.editedTitle);
      else assert.ok([saved.title,saved.editedTitle].includes(actual),"torn Work Queue edit");
      assert.ok(!scheduled.some(w=>w.id===saved.cancel), "confirmed cancellation returned");
      assert.equal(heard(saved.cancelNote), 0);
      let snapshot, messages;
      await until(async () => {
        snapshot = await ok("GET", queue+"?items=1");
        messages = await here.agents.rows(record, busy);
        const sent = messages.filter(row=>row.type==="user" && row.id===saved.message);
        const queued = (snapshot.items ?? []).filter(row=>row.id===saved.message);
        assert.ok(sent.length <= 1 && queued.length <= 1, "duplicate message row " + saved.message);
        assert.ok(heard(saved.words) <= 1, "duplicate delivery " + saved.message);
        if (released && saved.steered) {
          return heard(saved.words)===1 || queued.some(row=>/not confirmed/i.test(row.deliveryLine ?? ""));
        }
        // (Shown in the conversation isn't enough: its agent heard it, or it still waits.)
        if (released) return heard(saved.words)===1 || queued.length===1;
        return sent.length===1 || queued.length===1;
      }, () => `confirmed message lost: ${saved.message}; queue=${JSON.stringify(snapshot)} messages=${JSON.stringify(messages)} heard=${JSON.stringify(said())}\n${child.log()}`,15000);
      if (saved.woken || saved.wakeRetried) {
        assert.ok(!scheduled.some(w=>w.id===saved.wake), "sent wake returned");
        let wakeQueue, wakeRows;
        await until(async()=>{
          wakeQueue = await ok("GET", `kuvo/sessions/${wakeSession}/queue?items=1`);
          wakeRows = await here.agents.rows(record,wakeSession);
          const queued = (wakeQueue.items ?? []).filter(row=>row.words?.includes(saved.wakeNote));
          const sent = wakeRows.filter(row=>row.type==="user" && row.text?.includes(saved.wakeNote));
          assert.ok(queued.length<=1 && sent.length<=1 && heard(saved.wakeNote)<=1, "duplicate wake");
          return heard(saved.wakeNote)===1 || queued.length===1;
        },()=>`confirmed wake lost: ${saved.wakeNote}; prompts=${JSON.stringify(said())} queue=${JSON.stringify(wakeQueue)} rows=${JSON.stringify(wakeRows)}\n${child.log()}`,15000);
      }
      assert.ok(heard(saved.wakeNote)<=1, "duplicate wake");
      const output = await ok("GET", `kuvo/artifacts/${saved.output.id}`);
      const restores = output.versions.filter(v=>v.restored===1);
      assert.ok(restores.length<=1, "duplicate restore");
      if (saved.restored) {
        assert.equal(restores.length,1,"confirmed output restore lost");
        assert.equal(fs.readFileSync(saved.output.doc,"utf8"),old);
        assert.equal((await ask("GET", `kuvo/artifacts/${saved.output.id}/versions/2`)).text,current);
      }
    }
  };

  for (let i=0;i<rounds;i++) {
    await here.agents.holdTurn(busy);
    const suffix = `crash-${i}-${seed}`;
    const item = await ok("POST", "kuvo/work-queue/items", {operation:suffix, title:suffix});
    const addWake = async note => (await ok("POST", wakes, {
      due:Math.floor(Date.now()/1000)+3600,note
    })).wakes.find(w=>w.note===note).id;
    const cancelNote = "Cancelled " + suffix;
    const cancel = await addWake(cancelNote);
    await ok("POST", wakes+"/cancel", {wake:cancel});
    const wakeNote = "Wake " + suffix;
    const wake = await addWake(wakeNote);
    const message = "msg_crash" + i + seed, words = "Send Now "+suffix;
    await ok("POST", queue+"/add", {id:message,words,delivery:"queue"});
    const saved = { item:item.item.id,title:suffix,cancelNote,cancel,wakeNote,wake,message,words,output:fixtures[i],editedTitle:"Edited "+suffix };
    confirmed.push(saved);

    // Shuffle the four operations. At least one response is received on each
    // round, then the remaining requests race the kill. The LCG also picks the
    // wait (including immediate kills), reproducible without exact OS timings.
    const actions = [
      () => ask("PATCH", `kuvo/work-queue/items/${saved.item}`, {title:saved.editedTitle}, {"x-kuvo-operation":suffix+"-edit"}).then(r=>{if(r.status===200)saved.edited=true;return r;}),
      () => ask("POST", queue+"/"+message+"/now").then(r=>{if(r.status===200)saved.steered=true;return r;}),
      () => ask("POST", wakes+"/now", {wake}, {"x-kuvo-operation":suffix}).then(r=>{if(r.status===200)saved.woken=true;return r;}),
      () => ask("POST", `kuvo/artifacts/${saved.output.id}/restore`, {version:1}).then(r=>{if(r.status===200)saved.restored=true;return r;}),
    ];
    for(let k=actions.length-1;k>0;k--){const j=pick(k+1);[actions[k],actions[j]]=[actions[j],actions[k]];}
    const before = 1+pick(actions.length-1), milliseconds = pick(30);
    for(const run of actions.slice(0,before)) {
      const response = await run();
      assert.equal(response.status,200,response.text);
    }
    const raced = actions.slice(before).map(run=>run().catch(()=>null));
    await delay(milliseconds);
    assert.ok(child.child.kill("SIGKILL"));
    assert.equal((await child.exited).signal,"SIGKILL");
    await Promise.all(raced);
    t.diagnostic(`seed=${seed} round=${i+1} confirmed-before-cut=${before} delay-ms=${milliseconds}`);
    child = here.start();
    record = await child.ready();
    await queueReady(ask);
    // Retry a lost Wake Now response under the very same occurrence ID.
    // It was confirmed scheduled before the cut, so it must be recoverable.
    if (!saved.woken) {
      await ok("POST", wakes+"/now", {wake}, {"x-kuvo-operation":suffix});
      saved.wakeRetried=true;
    }
    await verify();
    // Complete the held natural turn. A confirmed Send Now may be held as
    // unconfirmed, but must never be handed to the model a second time.
    await here.agents.finishTurn(busy);
    await verify(true);
  }
  assert.ok(confirmed.some(x=>x.edited),"no confirmed Work Queue edit exercised");
  assert.ok(confirmed.some(x=>x.steered),"no confirmed Send Now exercised");
  assert.ok(confirmed.some(x=>x.woken),"no confirmed Wake Now exercised");
  assert.ok(confirmed.some(x=>x.restored),"no confirmed output write exercised");
});
