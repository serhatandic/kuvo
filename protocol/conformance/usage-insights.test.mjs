import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { bench, setEngineCredentials } from './bench.mjs';
import { boxBinary, request, until, write } from './adapter.mjs';
import { scriptedCodex } from './codex.mjs';
import { route, unsaid, isolated, antigravityOn } from './usage-fixture.mjs';

test('Insights decodes only changed SQLite transcript projections (Rust writer)',async t=>{
  const codex=await scriptedCodex();
  t.after(()=>codex.close());
  const id='ses_usagecursor';
  codex.seed(id);
  const listener=await codex.start();
  codex.script('usage cursor',[
    ['thread/tokenUsage/updated',{tokenUsage:{last:{totalTokens:5000,inputTokens:4000,cachedInputTokens:1000,outputTokens:1000,reasoningOutputTokens:200},modelContextWindow:272000}}],
    ['item/completed',{type:'agentMessage',id:'m1',text:'Fixture answer.'}]
  ]);
  await codex.prompt(id,'usage cursor');
  await codex.idles(id);
  const {DatabaseSync}=await import('node:sqlite');
  const index=path.join(codex.home,'agents','usage','insights-2.sqlite');
  const transcript=path.join(codex.home,'agents','sessions',id,'messages-v1.sqlite');
  const checkpoint=()=>{
    let db;
    try{
      db=new DatabaseSync(index,{readOnly:true});
      const row=db.prepare('SELECT body FROM state WHERE key=?').get('scan/rust-transcript-v1/'+id);
      return row&&JSON.parse(row.body);
    }catch{return null}finally{db?.close();}
  };
  const kept=await until(()=>{
    const c=checkpoint();
    if(!c?.cursor?.revision)return null;
    let source,observed;
    try{
      source=new DatabaseSync(transcript,{readOnly:true});
      observed=new DatabaseSync(index,{readOnly:true});
      const revision=source.prepare('SELECT revision FROM insight_revision WHERE id=1').get().revision;
      const tokens=observed.prepare('SELECT SUM(tokens) AS tokens FROM event WHERE session=? AND human=0').get(id).tokens;
      return c.cursor.revision===revision&&tokens>0&&c;
    }catch{return null}finally{source?.close();observed?.close();}
  },'The completed turn did not reach the index');
  const before=await request(listener,'GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(before.status,200,before.text);
  const db=new DatabaseSync(transcript,{timeout:10_000});
  let newRevision;
  try{
    assert.equal(db.prepare('PRAGMA user_version').get().user_version,1);
    const rows=db.prepare('SELECT position,insight FROM message WHERE insight IS NOT NULL').all();
    assert.ok(rows.length>=2);
    const row=rows.find(r=>JSON.parse(r.insight).type==='assistant'&&JSON.parse(r.insight).tokens?.input>0);
    assert.ok(row);
    const message=JSON.parse(row.insight);
    message.tokens.input+=13;
    db.prepare('UPDATE message SET insight=? WHERE position=?').run(JSON.stringify(message),row.position);
    newRevision=db.prepare('SELECT revision FROM insight_revision WHERE id=1').get().revision;
    assert.ok(newRevision>kept.cursor.revision);
  }finally{db.close();}
  const after=await until(()=>{const c=checkpoint();return c?.cursor?.revision===newRevision&&c;},'The changed projection did not reach the index');
  assert.equal(after.decoded,1);
  const view=await request(listener,'GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(view.json.data.totals.tokens,before.json.data.totals.tokens+13);
  // A new incomplete step advances the transcript revision but contributes no usage.
  // It must not dirty the durable index; its completion still advances the checkpoint.
  const pending={id:'step_pending',type:'assistant',time:{created:Date.now()},model:{providerID:'codex-cli',id:'gpt-test'},content:[]};
  const change=(message,insert)=>{
    const db=new DatabaseSync(transcript,{timeout:10_000});
    try{
      const body=JSON.stringify(message);
      if(insert)db.prepare('INSERT INTO message(position,id,body,insight) VALUES((SELECT MAX(position)+1 FROM message),?,?,?)').run(message.id,body,body);
      else db.prepare('UPDATE message SET body=?,insight=? WHERE id=?').run(body,body,message.id);
      return db.prepare('SELECT revision FROM insight_revision WHERE id=1').get().revision;
    }finally{db.close();}
  };
  const scanned=view.json.data.coverage[0].scanned;
  const pendingRevision=change(pending,true);
  assert.ok(pendingRevision>newRevision);
  await until(async()=>{
    const r=await request(listener,'GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
    return r.json.data.coverage[0].scanned>scanned&&r.json.data.totals.calls===view.json.data.totals.calls;
  },'The incomplete step was not observed');
  assert.equal(checkpoint().cursor.revision,newRevision,'An incomplete step unnecessarily wrote a durable checkpoint');
  const completeRevision=change({...pending,time:{...pending.time,completed:Date.now()},tokens:{input:20,output:10,cache:{read:0,write:0}}},false);
  await until(()=>checkpoint()?.cursor?.revision===completeRevision,'The completed step was not counted after a no-op revision');
  const complete=await request(listener,'GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
  assert.equal(complete.json.data.totals.calls,view.json.data.totals.calls+1);
  assert.equal(complete.json.data.totals.tokens,view.json.data.totals.tokens+30);
});

test('native Claude calls replace portable estimates without counting private logs or replays', async t => {
  const fs=await import('node:fs');
  const {computer}=await bench(t);
  const box=await computer('NativeUsage',undefined,isolated);
  const id='ses_native_usage';
  const provider='claude-code@fixture';
  const model={providerID:provider,id:'claude-opus-4-6'};
  const at=Date.now()-5000;
  const entry=(call,input,session='native-thread')=>({timestamp:new Date(at).toISOString(),sessionId:session,requestId:'req-'+call,message:{id:call,model:model.id,usage:{input_tokens:input,output_tokens:10,cache_read_input_tokens:20}}});
  const home=path.join(box.home,'agents','claude','accounts','fixture');
  const log=path.join(home,'projects','project','native.jsonl');
  const row=JSON.stringify(entry('first',100));
  write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'fixture',label:'Fixture'}]));
  write(path.join(box.home,'agents','sessions',id,'session.json'),JSON.stringify({id,title:'Native fixture',model,agent:'build',projectID:'fixture',time:{created:at-1000,updated:at+1000},location:{directory:box.home}}));
  write(path.join(box.home,'agents','sessions',id,'agent.json'),JSON.stringify({threads:{[provider]:{state:{claudeSession:'native-thread'}}}}));
  write(path.join(box.home,'agents','sessions',id,'messages.json'),JSON.stringify([{id:'step_fixture',type:'assistant',time:{created:at-1000,completed:at+1000},model,agent:'build',tokens:{input:200,output:10,cache:{read:0,write:0}},content:[]}]));
  write(log,row+'\n'+row+'\n'+JSON.stringify(entry('unrelated',999,'another-thread'))+'\n');
  write(path.join(box.env.CLAUDE_CONFIG_DIR,'projects','private.jsonl'),JSON.stringify(entry('private',9999))+'\n');
  let resident=box.start();
  let call=box.connect(await resident.ready());
  const tokens=async()=>{
    const answer=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC');
    assert.equal(answer.status,200,answer.text);
    return answer.json.data.totals.tokens;
  };
  await until(async()=>await tokens()===130,'The native calls did not replace the portable estimate');
  fs.appendFileSync(log,JSON.stringify(entry('second',30))+'\n');
  await until(async()=>await tokens()===190,'Appended native calls did not reach Insights');
  await resident.stop();
  resident=box.start();
  call=box.connect(await resident.ready());
  await until(async()=>await tokens()===190,'Native calls changed across restart');
  write(log,row+'\n');
  await until(async()=>await tokens()===130,'Rewritten native log left stale calls in Insights');
});

test('two computers keep one account ring and never replace it with a peer’s older reset',{timeout:120000},async t=>{
  const http=await import('node:http');
  const now=Date.now();
  const reset=Math.floor(now/1000)+7200;
  let first=17;
  const provider=http.createServer((req,res)=>{
    const isFirst=req.headers.authorization==='Bearer fixture-first';
    const body={plan_type:'plus',rate_limit:{primary_window:{used_percent:isFirst?first:99,limit_window_seconds:18000,reset_at:isFirst?reset:reset-3600}}};
    res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(body));
  });
  await new Promise(resolve=>provider.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{provider.close(resolve);provider.closeAllConnections();}));
  const {computer,leases}=await bench(t);
  const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+provider.address().port+'/'});
  const studio=await computer('UsageStudio',undefined,env);
  const lab=await computer('UsageLab',undefined,env);
  const sign=access=>[{integrationID:'openai',active:true,value:{type:'oauth',access,expires:now+3600000,metadata:{accountID:'same-fixture-account'}}}];
  setEngineCredentials(studio,sign('fixture-first'));
  const base='kuvo/agents/api/kuvo/limits';
  const main=studio.connect(await studio.start().ready());
  const refresh=async call=>{
    const response=await call('POST',base+'/refresh',{});
    assert.equal(response.status,200,response.text);
    return until(async()=>{const reply=await call('GET',base);return !reply.json.data.refreshPending&&reply.json.data.accounts.some(a=>a.provider==='openai'&&a.windows.length)&&reply.json.data;},'Provider limits did not settle',20000,100);
  };
  const original=(await refresh(main)).rows.find(row=>row.provider==='openai');
  assert.equal(original.rings.short.used,0.17);
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'The main did not claim its relay lease');
  const joined=await lab.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  setEngineCredentials(lab,sign('fixture-second'));
  let resident=lab.start();
  let call=lab.connect(await resident.ready());
  const view=async call=>(await call('GET',base)).json.data;
  await until(async()=>{const data=await view(call);return data.rows.find(r=>r.id===original.id)?.rings?.short?.used===0.17;},'Lab did not receive Studio’s limit reading',30000,250);
  await refresh(call);
  let last;
  const agrees=async call=>{
    const data=last=await view(call);
    const rows=data.rows.filter(r=>r.id===original.id);
    return rows.length===1&&rows[0].boxes.length===2&&rows[0].rings.short?.used===0.17&&rows[0].rings.short.resetsAt===reset*1000&&rows[0];
  };
  assert.ok(await until(()=>agrees(main),()=> 'Studio did not keep one accepted window: '+JSON.stringify(last),10000,250));
  assert.ok(await until(()=>agrees(call),()=> 'Lab did not merge the account consistently: '+JSON.stringify(last),10000,250));
  first=18;
  await refresh(main);
  await until(async()=>{const data=await view(call);return data.rows.find(r=>r.id===original.id)?.rings?.short?.used===0.18;},'Fresh peer reading did not reach Lab',30000,250);
  await resident.stop();
  resident=lab.start();
  call=lab.connect(await resident.ready());
  await until(async()=>{const data=await view(call);return data.rows.find(r=>r.id===original.id)?.rings?.short?.used===0.18;},'Peer reading did not survive restart',30000,250);
});

test('Insights watches the engine SQLite channel and counts only new or changed calls',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('EngineUsage',undefined,isolated);
  const folder=path.join(box.home,'data','opencode');
  fs.mkdirSync(folder,{recursive:true});
  const source=path.join(folder,'opencode.db');
  const now=Date.now();
  let db=new DatabaseSync(source,{timeout:10_000});
  db.exec('PRAGMA journal_mode=WAL; CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT); CREATE INDEX message_updated ON session_message(time_updated)');
  db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run('ses_engine_usage','Engine usage fixture',null,'{}');
  for(let i=0;i<20;i++)db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run('ses_inactive_'+i,'Inactive session',null,'{}');
  const insert=(id,at,input,output)=>{
    db.prepare('INSERT OR REPLACE INTO session_message VALUES (?, ?, ?, ?, ?, ?)').run(id,'ses_engine_usage','assistant',at,Date.now(),JSON.stringify({time:{completed:at},model:{providerID:'opencode-go',id:'claude-opus-4-6'},tokens:{input,output,cache:{read:10,write:2}},cost:0.013}));
  };
  insert('old',now-5*3600000,100,10);
  insert('recent',now-2*3600000,30,5);
  // Seed the first watermark well before the new call, as the maker's old history was written.
  db.prepare('UPDATE session_message SET time_updated=time_created').run();
  db.close();
  // OpenCode can have a portable session header too. Its actual maker
  // database is the authority for its completed calls, not a portable copy.
  const portable=path.join(box.home,'agents','sessions','ses_engine_usage'),model={providerID:'opencode-go',id:'claude-opus-4-6'};
  write(path.join(portable,'session.json'),JSON.stringify({id:'ses_engine_usage',title:'Engine usage fixture',model,agent:'build',projectID:'fixture',time:{created:now-5*3600000,updated:now},location:{directory:box.home}}));
  write(path.join(portable,'messages.json'),JSON.stringify([{id:'portable-copy',type:'assistant',time:{created:now-1000,completed:now},model,agent:'build',tokens:{input:999,output:1},content:[]}]));
  let resident=box.start();
  let call=box.connect(await resident.ready());
  const totals=async()=>{
    const reply=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC');
    assert.equal(reply.status,200,reply.text);
    return reply.json.data.totals;
  };
  await until(async()=>(await totals()).tokens===169,'Engine SQLite usage did not reach Insights');
  const spend=await call('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{});
  assert.equal(spend.status,200,spend.text);
  assert.equal(spend.json.data.rows.find(row=>row.provider==='opencode-go')?.estimated,false);
  assert.equal(spend.json.data.totals.opencode.reduce((sum,day)=>sum+day.tokens,0),169);
  assert.equal(spend.json.data.totals.opencode.reduce((sum,day)=>sum+day.cost,0),0.026);
  db=new DatabaseSync(source,{timeout:10_000});
  try{
    insert('new',now-100,20,5);
    let last; await until(async()=>{last=await totals();return last.tokens===206;},()=> {const kept=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});try{return 'New engine call did not reach Insights\n'+JSON.stringify(last)+'\n'+JSON.stringify(kept.prepare("SELECT key,body FROM state WHERE key LIKE 'scan/rust-engine-v1/%'").all())+'\n'+resident.log();}finally{kept.close();}});
    const index=path.join(box.home,'agents','usage','insights-2.sqlite');
    const kept=new DatabaseSync(index,{readOnly:true});
    try{
      const decoded=kept.prepare("SELECT body FROM state WHERE key LIKE 'scan/rust-engine-v1/%/decoded'").get();
      assert.equal(JSON.parse(decoded.body),2,'The recent overlap and new call are read; older calls are not decoded');
      const cursor=kept.prepare("SELECT body FROM state WHERE key LIKE 'scan/rust-engine-v1/%' AND key NOT LIKE '%/decoded'").get();
      assert.equal(JSON.parse(cursor.body).headers,1,'Only affected session headers and their lineage are decoded');
    }finally{kept.close();}
    insert('new',now-100,20,8);
    await until(async()=>(await totals()).tokens===209,'Changed engine call remained stale');
  }finally{db.close();}
  await resident.stop();
  resident=box.start();
  call=box.connect(await resident.ready());
  await until(async()=>(await totals()).tokens===209,'Engine counts changed across restart');
});

test('Antigravity generation metadata supplies native calls without reading conversation bodies',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('AntigravityUsage',undefined,isolated);
  const id='ses_antigravity_usage', native='native-ag';
  const at=Math.floor((Date.now()-5000)/1000)*1000;
  const model={providerID:'antigravity',id:'gemini-3.6-flash'};
  const varint=n=>{const out=[];while(n>=128){out.push((n%128)|128);n=Math.floor(n/128);}out.push(n);return Buffer.from(out);};
  const integer=(field,value)=>Buffer.concat([varint(field*8),varint(value)]);
  const bytes=(field,value)=>Buffer.concat([varint(field*8+2),varint(value.length),value]);
  const generation=input=>bytes(1,Buffer.concat([
    bytes(19,Buffer.from(model.id)),
    bytes(4,Buffer.concat([integer(1,100),integer(2,input),integer(3,200),integer(5,50)])),
    bytes(9,bytes(4,integer(1,at/1000)))
  ]));
  const folder=path.join(box.home,'agents','antigravity','profile','antigravity','conversations');
  fs.mkdirSync(folder,{recursive:true});
  const source=path.join(folder,native+'.db');
  let db=new DatabaseSync(source,{timeout:10_000});
  db.exec('CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB)');
  db.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(1,generation(1000));
  db.close();
  const session=path.join(box.home,'agents','sessions',id);
  write(path.join(session,'session.json'),JSON.stringify({id,title:'Antigravity fixture',model,agent:'build',projectID:'fixture',time:{created:at-1000,updated:at+500},location:{directory:box.home}}));
  write(path.join(session,'agent.json'),JSON.stringify({threads:{antigravity:{state:{acpSession:native}}}}));
  write(path.join(session,'messages.json'),JSON.stringify([{id:'step_fixture',type:'assistant',time:{created:at-1000,completed:at+500},model,agent:'build',content:[]}]));
  const resident=box.start();
  const call=box.connect(await resident.ready());
  const tokens=async()=>{
    const response=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC');
    assert.equal(response.status,200,response.text);
    return response.json.data.totals.tokens;
  };
  await until(async()=>await tokens()===1350,'Antigravity native generation did not reach Insights');
  db=new DatabaseSync(source,{timeout:10_000});
  try{
    db.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(2,generation(50));
    let last;await until(async()=>{last=await tokens();return last===1750;},()=>{const kept=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});try{return 'New Antigravity generation did not reach Insights\n'+last+'\n'+JSON.stringify(kept.prepare('SELECT * FROM native_file').all())+'\n'+resident.log();}finally{kept.close();}});
  }finally{db.close();}
});

/** A conversation of two Kuvo steps (5,001 and 7,001 tokens of their own) whose agy database
 * has two calls (3,500 tokens), as agy 1.5 writes them: no time of their own, only the steps they
 * made (gen_metadata field 2), numbered apart from them. */
function antigravitySteps(home){
  const at=Math.floor((Date.now()-300000)/1000)*1000;
  const id='ses_antigravity_steps', native='native-ag-steps';
  const model={providerID:'antigravity',id:'claude-sonnet-5-5'};
  const varint=n=>{const out=[];while(n>=128){out.push((n%128)|128);n=Math.floor(n/128);}out.push(n);return Buffer.from(out);};
  const integer=(field,value)=>Buffer.concat([varint(field*8),varint(value)]);
  const bytes=(field,value)=>Buffer.concat([varint(field*8+2),varint(value.length),value]);
  const generation=(steps,input,output)=>Buffer.concat([
    bytes(2,Buffer.concat(steps.map(varint))),
    bytes(1,Buffer.concat([bytes(19,Buffer.from(model.id)),bytes(4,Buffer.concat([integer(2,input),integer(3,output)]))]))
  ]);
  const step=ms=>bytes(1,integer(1,ms/1000));
  const folder=path.join(home,'agents','antigravity','profile','antigravity-acp','conversations');
  fs.mkdirSync(folder,{recursive:true});
  const db=new DatabaseSync(path.join(folder,native+'.db'));
  db.exec('CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB); CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB)');
  db.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(0,generation([1],1000,200));
  db.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(1,generation([8],2000,300));
  for(const [idx,time] of [[0,at-80000],[1,at-80000],[8,at-20000]])db.prepare('INSERT INTO steps VALUES (?,?)').run(idx,step(time));
  db.close();
  const session=path.join(home,'agents','sessions',id);
  write(path.join(session,'session.json'),JSON.stringify({id,title:'Antigravity steps',model,agent:'build',projectID:'fixture',time:{created:at-120000,updated:at},location:{directory:home}}));
  write(path.join(session,'agent.json'),JSON.stringify({threads:{antigravity:{state:{acpSession:native}}}}));
  write(path.join(session,'messages.json'),JSON.stringify([
    {id:'step_first',type:'assistant',time:{created:at-100000,completed:at-60000},model,agent:'build',tokens:{input:5000,output:1,cache:{read:0,write:0}},content:[]},
    {id:'step_second',type:'assistant',time:{created:at-40000,completed:at},model,agent:'build',tokens:{input:7000,output:1,cache:{read:0,write:0}},content:[]}
  ]));
}
async function insightsTokens(call){
  const response=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC');
  assert.equal(response.status,200,response.text);
  const {settling,totals}=response.json.data;
  return settling ? undefined : totals.tokens;
}

test('Each Antigravity call lands on the Kuvo step that made it, so no step is counted on top of agy’s own calls',async t=>{
  const {computer}=await bench(t);
  const box=await computer('AntigravitySteps',undefined,antigravityOn);
  antigravitySteps(box.home);
  const call=box.connect(await box.start().ready());
  let last;
  await until(async()=>(last=await insightsTokens(call))===3500,()=>'Insights counted '+last+' tokens for agy’s 3,500');
});

// A database an earlier box read (one before 12-09 put every call on the first step) is read again
// once by this one. KUVO_CONFORMANCE_PREVIOUS_BOX_BIN names the earlier box.
test('An Antigravity history an earlier box counted is counted again once, as agy’s own calls',{skip:!process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN&&'Set KUVO_CONFORMANCE_PREVIOUS_BOX_BIN.'},async t=>{
  const {computer}=await bench(t);
  const box=await computer('AntigravityReread',undefined,antigravityOn);
  antigravitySteps(box.home);
  const earlier=box.start(boxBinary(process.env.KUVO_CONFORMANCE_PREVIOUS_BOX_BIN));
  const before=box.connect(await earlier.ready());
  let counted;
  await until(async()=>(counted=await insightsTokens(before))>=3500,
    ()=>'The earlier box never finished counting the conversation. Last settled count: '+counted);
  await earlier.stop();
  const call=box.connect(await box.start().ready());
  let last;
  await until(async()=>(last=await insightsTokens(call))===3500,()=>'After the earlier box counted '+counted+', this one counts '+last+' for agy’s 3,500');
});

test('Antigravity history reads only usable generation stores, follows WAL changes and forgets removed databases',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('AntigravityStores',undefined,isolated);
  const at=Math.floor((Date.now()-5000)/1000)*1000,model='gemini-3.6-flash';
  const varint=n=>{const out=[];while(n>=128){out.push((n%128)|128);n=Math.floor(n/128);}out.push(n);return Buffer.from(out);};
  const integer=(field,value)=>Buffer.concat([varint(field*8),varint(value)]);
  const bytes=(field,value)=>Buffer.concat([varint(field*8+2),varint(value.length),value]);
  const generation=(input,embedded=true)=>bytes(1,Buffer.concat([
    bytes(19,Buffer.from(model)),bytes(4,Buffer.concat([integer(2,input),integer(3,10)])),
    ...(embedded?[bytes(9,bytes(4,integer(1,at/1000)))]:[])
  ]));
  const folder=path.join(box.home,'agents','antigravity','profile','antigravity-acp','conversations');
  fs.mkdirSync(folder,{recursive:true});
  const store=(name,rows=[],wal=false)=>{
    const db=new DatabaseSync(path.join(folder,name+'.db'));
    if(wal)db.exec('PRAGMA journal_mode=WAL');
    db.exec('CREATE TABLE gen_metadata(idx INTEGER PRIMARY KEY, data BLOB)');
    for(const [i,data] of rows.entries())db.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(i+1,data);
    return db;
  };
  store('first',[generation(100)]).close();
  const live=store('live',[generation(50)],true);t.after(()=>{try{live.close();}catch{}});
  store('legacy',[generation(20,false)]).close();
  const empty=new DatabaseSync(path.join(folder,'empty.db'));empty.exec('CREATE TABLE unrelated(id INTEGER)');empty.close();
  write(path.join(folder,'broken.db'),'not SQLite');
  store('oversized',[Buffer.alloc(1048577)]).close();
  if(process.platform!=='win32')fs.symlinkSync(path.join(folder,'first.db'),path.join(folder,'same.db'));
  write(path.join(box.home,'agents','usage','pricing','litellm.json'),JSON.stringify({models:{[model]:{i:1,o:2,cw:1,cr:0.5}}}));
  let resident=box.start(),call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/usage';
  const refresh=async()=>{const res=await call('POST',base+'/refresh?zone=UTC',{});assert.equal(res.status,200,res.text);};
  const read=async()=>{const res=await call('GET',base+'?zone=UTC');assert.equal(res.status,200,res.text);return res.json.data.totals.antigravity.reduce((sum,d)=>sum+d.tokens,0);};
  const settle=async n=>{let seen;return until(async()=>{seen=await read();return seen===n;},()=>`Antigravity stores did not settle to ${n}; last total ${seen}\n${resident.log()}`);};
  const revisions=()=>{
    const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});
    db.exec('PRAGMA busy_timeout=5000');
    try{return db.prepare("SELECT f.source_order AS source,MAX(n.revision) AS revision FROM native_file f JOIN native_call n ON f.source=n.source WHERE f.kind='antigravity' GROUP BY f.source_order ORDER BY f.source_order").all();}finally{db.close();}
  };
  const stamps=()=>{
    const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});
    db.exec('PRAGMA busy_timeout=5000');
    try{return {kept:db.prepare("SELECT source_order,cursor FROM native_file WHERE kind='antigravity' ORDER BY source_order").all(),files:['first.db','live.db','live.db-wal'].map(name=>{const s=fs.statSync(path.join(folder,name),{bigint:true});return {name,ino:String(s.ino),mtime:String(s.mtimeNs),ctime:String(s.ctimeNs),bytes:String(s.size)};})};}finally{db.close();}
  };
  await refresh();await settle(170);
  const firstReads=revisions();
  const before=stamps();await refresh();await settle(170);assert.deepEqual(revisions(),firstReads,'Unchanged stores were decoded again: '+JSON.stringify({before,after:stamps()}));
  live.prepare('INSERT INTO gen_metadata VALUES (?,?)').run(2,generation(30));
  await refresh();await settle(210);
  const changed=revisions();for(const prior of firstReads){const next=changed.find(r=>r.source===prior.source);assert.ok(next);if(prior.source.endsWith('live.db'))assert.ok(next.revision>prior.revision);else assert.equal(next.revision,prior.revision);}
  const legacy=new DatabaseSync(path.join(folder,'legacy.db'));
  legacy.exec('CREATE TABLE steps(idx INTEGER PRIMARY KEY, metadata BLOB)');
  legacy.prepare('INSERT INTO steps VALUES (?,?)').run(1,bytes(1,integer(1,at/1000)));legacy.close();
  await refresh();await settle(240);
  fs.rmSync(path.join(folder,'broken.db'));store('broken',[generation(5)]).close();
  await refresh();await settle(255);
  // A temporarily unreadable known store must not lose its last good rows,
  // even when a complete inventory reconciles another deletion.
  write(path.join(folder,'broken.db'),'temporarily unreadable');
  await refresh();await settle(255);
  fs.rmSync(path.join(folder,'first.db'));
  if(process.platform!=='win32')fs.rmSync(path.join(folder,'same.db'));
  await refresh();await settle(145);
  live.close();await resident.stop();
  fs.rmSync(path.join(folder,'broken.db')); // No watcher could have seen this deletion.
  resident=box.start();call=box.connect(await resident.ready());
  await refresh();await settle(130);
});

test('OpenCode Go limits read the engine’s saved credentials without starting the engine',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const now=Date.now();
  let requests=0;
  const maker=http.createServer((request,response)=>{
    if(request.url==='/opencodeGo'&&request.headers.authorization==='Bearer fixture-go-db')requests++;
    response.writeHead(200,{'Content-Type':'application/json'});
    response.end(JSON.stringify({usage:{rolling:{percent:22,resetsAt:new Date(now+7200000).toISOString()},weekly:{percent:12,resetsAt:new Date(now+4*86400000).toISOString()},monthly:{percent:8,resetsAt:new Date(now+20*86400000).toISOString()}}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('GoDatabase',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const folder=path.join(box.home,'data','opencode');
  fs.mkdirSync(folder,{recursive:true});
  const sqlite=path.join(folder,'opencode.db');
  const db=new DatabaseSync(sqlite);
  db.exec('CREATE TABLE credential(id TEXT, integration_id TEXT, value TEXT, active INTEGER, time_updated INTEGER)');
  db.prepare('INSERT INTO credential VALUES (?,?,?,?,?)').run('one','opencode-go',JSON.stringify({type:'api',key:'fixture-go-db'}),1,now);
  db.close();
  const before=fs.readFileSync(sqlite);
  // The stand-in engine stays out of the route. The box has no active engine
  // rendezvous and cannot manufacture a different reading from an HTTP stub.
  const engineRecord=path.join(box.home,'run','engine.json');
  fs.unlinkSync(engineRecord);
  const call=box.connect(await box.start().ready());
  const answer=await call('POST','kuvo/agents/api/kuvo/limits/refresh',{});
  assert.equal(answer.status,200,answer.text);
  await until(async()=>{
    const reply=await call('GET','kuvo/agents/api/kuvo/limits');
    return reply.json.data.accounts.find(a=>a.provider==='opencode-go')?.windows[0]?.used===0.22;
  },'Saved OpenCode Go credentials did not provide a quota reading');
  assert.equal(requests,1);
  assert.equal(box.engine.asked.filter(r=>r.path==='/api/credential').length,0);
  assert.equal(fs.existsSync(engineRecord),false);
  assert.deepEqual(fs.readFileSync(sqlite),before,'The maker database remained read-only');
  const signedOutDb=new DatabaseSync(sqlite);
  signedOutDb.exec('DELETE FROM credential');signedOutDb.close();
  const signedOut=await call('GET','kuvo/agents/api/kuvo/limits');
  assert.ok(!signedOut.json.data.accounts.some(a=>a.provider==='opencode-go'));
  assert.equal(requests,1,'A sign-out is a local credential check, not a maker request');
});

test('empty usage history retains service order on both boxes', async t=>{
  const {computer}=await bench(t);
  const box=await computer('UsageOrder',undefined,isolated);
  const call=box.connect(await box.start().ready());
  const response=await call('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{});
  assert.equal(response.status,200,response.text);
  const rows=response.json.data.rows;
  assert.deepEqual(rows.map(r=>r.provider),['claude-code','codex-cli','antigravity']);
  assert.ok(rows.every(r=>r.boxes[0].here&&r.scanned>0&&r.days.length===0));
  assert.equal(response.json.data.serviceTitles.codex,'Codex');
  assert.equal(response.json.data.serviceTitles.opencode,'OpenCode');
});

test('native usage history is deduplicated, priced and assigned to the client’s calendar day',async t=>{
  const {computer}=await bench(t);
  const box=await computer('HistoryZone',undefined,isolated);
  const now=new Date();
  const at=Date.UTC(now.getUTCFullYear(),now.getUTCMonth(),now.getUTCDate()-1,23,30);
  const folder=path.join(box.home,'agents','claude','accounts','fixture','projects','project');
  write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'fixture',label:'Fixture'}]));
  const model='claude-opus-4-6';
  const row={timestamp:new Date(at).toISOString(),sessionId:'native',requestId:'first',costUSD:1.25,message:{id:'first',model,usage:{input_tokens:100,output_tokens:20,cache_creation_input_tokens:10,cache_read_input_tokens:200}}};
  const unknown={timestamp:new Date(at).toISOString(),sessionId:'native',requestId:'unknown',message:{id:'unknown',model:'fixture-unknown-model-123',usage:{input_tokens:10,output_tokens:10}}};
  write(path.join(folder,'account.jsonl'),[row,row,unknown].map(JSON.stringify).join('\n')+'\n');
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/usage';
  const refresh=await call('POST',base+'/refresh?zone=UTC',{});
  assert.equal(refresh.status,200,refresh.text);
  const reading=async zone=>{
    const response=await call('GET',base+'?zone='+zone);
    assert.equal(response.status,200,response.text);
    return response.json.data.rows.find(r=>r.provider==='claude-code@fixture');
  };
  const utc=await until(async()=>{const row=await reading('UTC');return row?.days?.length&&row;},'Native usage was not read');
  assert.equal(utc.days.length,1);
  assert.deepEqual(utc.days[0],{date:new Date(at).toISOString().slice(0,10),tokens:330,cost:1.25,models:[{model,tokens:330,cost:1.25}],unknown:['fixture-unknown-model-123']});
  const istanbul=await reading('Europe/Istanbul');
  assert.deepEqual(istanbul.days[0],{...utc.days[0],date:new Date(at+3*3600000).toISOString().slice(0,10)});
});

test('Codex fallback pricing uses the saved counts without reparsing its logs',async t=>{
  const {computer}=await bench(t);
  const box=await computer('FallbackUsage',undefined,isolated);
  const at=new Date(Date.now()-5000).toISOString();
  const file=path.join(box.env.CODEX_HOME,'sessions','rollout.jsonl');
  const model='fixture-future-codex-model-123';
  write(file,[
    {type:'session_meta',timestamp:at,payload:{id:'fixture-thread'}},
    {type:'turn_context',payload:{model}},
    {type:'event_msg',timestamp:at,payload:{type:'token_count',info:{total_token_usage:{input_tokens:100,cached_input_tokens:20,output_tokens:25,total_tokens:125}}}}
  ].map(JSON.stringify).join('\n')+'\n');
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/usage';
  assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  const read=async()=>{
    const answer=await call('GET',base+'?zone=UTC');
    assert.equal(answer.status,200,answer.text);
    return answer.json.data;
  };
  const before=await until(async()=>{const data=await read();return data.rows.find(r=>r.provider==='codex-cli')?.days[0]?.unknown?.includes(model)&&data;},'The unknown Codex model was not reported');
  assert.equal(before.totals.codex[0].tokens,0);
  const fallback=before.pricing.codex.choices[0];
  assert.ok(fallback);
  const chosen=await call('PUT',base+'/pricing?zone=UTC',{codex:{fallback}});
  assert.equal(chosen.status,200,chosen.text);
  assert.equal(chosen.json.data.totals.codex[0].tokens,125);
  assert.ok(chosen.json.data.totals.codex[0].cost>0);
  assert.deepEqual(chosen.json.data.totals.codex[0].fallback,[fallback]);
  assert.ok(chosen.json.data.totals.codex[0].unknown.includes(model));
  assert.deepEqual(chosen.json.data.pricing.codex.fallback,fallback);
  const none=await call('PUT',base+'/pricing?zone=UTC',{codex:{fallback:null}});
  assert.equal(none.status,200,none.text);
  assert.equal(none.json.data.totals.codex[0].tokens,0);
});

test('a changed price feed reprices saved history and a bad feed does not replace a good cache',async t=>{
  const http=await import('node:http');
  const fs=await import('node:fs');
  const requests=[];
  const model='fixture-price-feed-model';
  const maker=http.createServer((req,res)=>{
    requests.push([req.url,req.headers['if-none-match']]);
    if(req.url==='/litellm'){
      res.writeHead(200,{'Content-Type':'application/json','etag':'new'});
      res.end(JSON.stringify({[model]:{input_cost_per_token:0.000002,output_cost_per_token:0.000004}}));
    }else if(req.url==='/models_dev'){
      res.writeHead(304);res.end();
    }else{
      res.writeHead(200,{'Content-Type':'application/json'});res.end('{"invalid":true}');
    }
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('PriceFeed',undefined,folder=>({...isolated(folder),KUVO_TEST_PRICE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const pricing=path.join(box.home,'agents','usage','pricing');
  const kept=JSON.stringify({models:{'fixture-kept':{i:1,o:1,cw:1,cr:1}}});
  write(path.join(pricing,'models_dev.json'),kept);
  const now=Date.now(), old=now-7200000;
  write(path.join(pricing,'state.json'),JSON.stringify({litellm:{fetchedAt:old},models_dev:{fetchedAt:old,etag:'kept'},supplement:{fetchedAt:old}}));
  write(path.join(box.env.CLAUDE_CONFIG_DIR,'projects','fixture.jsonl'),JSON.stringify({timestamp:new Date(now-5000).toISOString(),sessionId:'fixture',message:{id:'one',model,usage:{input_tokens:1000,output_tokens:500}}})+'\n');
  let resident=box.start();
  let call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/usage?zone=UTC';
  const value=async()=>{
    const r=await call('GET',base);assert.equal(r.status,200,r.text);
    return r.json.data.totals.claude?.[0];
  };
  const priced=await until(async()=>{const day=await value();return day?.tokens===1500&&day;},'New feed rates did not reach saved usage');
  assert.equal(priced.cost,0.004);
  await until(()=>requests.length===3&&JSON.parse(fs.readFileSync(path.join(pricing,'state.json'),'utf8')).supplement?.failedAt,'Feed round state not saved');
  assert.ok(requests.some(([url,etag])=>url==='/models_dev'&&etag==='kept'));
  assert.equal(fs.readFileSync(path.join(pricing,'models_dev.json'),'utf8'),kept);
  assert.equal(fs.existsSync(path.join(pricing,'supplement.json')),false);
  const before=requests.length;
  await resident.stop();
  resident=box.start();call=box.connect(await resident.ready());
  await until(async()=>{const day=await value();return day?.cost===0.004;},'Saved feed prices were not restored');
  assert.equal(requests.length,before,'The saved hourly freshness survives restart');
});

test('usage and Insights merge only admitted peer records, retain them across restart and filter by computer',{timeout:120000},async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer,leases}=await bench(t);
  const studio=await computer('HistoryStudio',undefined,isolated);
  const other=process.env.KUVO_USAGE_PEER_BIN?boxBinary(process.env.KUVO_USAGE_PEER_BIN):undefined;
  const lab=await computer('HistoryLab',other,isolated);
  const now=Date.now()-5000;
  const seed=(box,session,input,billed)=>{
    const folder=path.join(box.home,'data','opencode');
    fs.mkdirSync(folder,{recursive:true});
    const db=new DatabaseSync(path.join(folder,'opencode.db'));
    try{
      db.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)');
      db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run(session,session,null,'{}');
      db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run(session+'-call',session,'assistant',now,now,JSON.stringify({time:{completed:now},model:{providerID:'opencode-go',id:'claude-opus-4-6'},tokens:{input,output:10,cache:{read:5,write:0}},cost:billed}));
    }finally{db.close();}
  };
  seed(studio,'ses_studio_history',100,0.01);
  // A restored transcript from an unadmitted origin may be present, but must
  // not become local or be forwarded to another computer as eligible usage.
  const foreign='ses_foreign_history',foreignFolder=path.join(studio.home,'agents','sessions',foreign);
  const foreignModel={providerID:'claude-code',id:'claude-opus-4-6'};
  write(path.join(foreignFolder,'session.json'),JSON.stringify({id:foreign,title:'Unadmitted origin',model:foreignModel,agent:'build',projectID:'fixture',time:{created:now,updated:now},location:{directory:studio.home}}));
  write(path.join(foreignFolder,'messages.json'),JSON.stringify([{id:'foreign-call',type:'assistant',time:{created:now,completed:now,origin:'not-an-admitted-computer'},model:foreignModel,agent:'build',tokens:{input:99999,output:9,cache:{read:0,write:0}},content:[]}]));
  const first=studio.start();
  const main=studio.connect(await first.ready());
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'History Studio did not claim its relay lease');
  const joined=await lab.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  // Lab has joined but its resident is still away. Studio's committed part
  // is already readable without waiting for Lab's first usage page.
  await until(async()=>{
    const response=await main('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');
    return response.status===200&&response.json.data.totals.processed===115
      &&response.json.data.computers.some(c=>c.name==='HistoryLab');
  },'Studio did not learn the joined, away computer and index its own usage',30000,250);
  const started=performance.now();
  const local=await main('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC');
  assert.ok(performance.now()-started<1000,'The away computer delayed the local Insights summary');
  assert.equal(local.status,200,local.text);
  assert.equal(local.json.data.state,'ready');
  assert.equal(local.json.data.totals.tokens,115);
  seed(lab,'ses_lab_history',40,0.02);
  let resident=lab.start();
  let view=lab.connect(await resident.ready());
  const usage='kuvo/agents/api/kuvo/usage';
  const summary='kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC';
  const history=async call=>{
    const response=await call('GET',usage+'?zone=UTC');
    assert.equal(response.status,200,response.text);
    const hosted=response.json.data.totals.opencode;
    return hosted.reduce((sum,day)=>sum+day.tokens,0);
  };
  const insight=async(call,filter='')=>{
    const response=await call('GET',summary+filter);
    assert.equal(response.status,200,response.text);
    return response.json.data;
  };
  // The signed setup and each usage service's own directory are separate
  // handshakes. Wait for the directory, not a wall-clock delay.
  const known=async call=>(await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC')).json?.data?.computers??[];
  await until(async()=>(await known(main)).some(c=>c.name==='HistoryLab')&&(await known(view)).some(c=>c.name==='HistoryStudio'),'The usage directories did not learn both computers',30000,250);
  // An explicit refresh is allowed to read now; the later updates and kept
  // copy must be served without another refresh.
  await main('POST',usage+'/refresh?zone=UTC',{});
  await view('POST',usage+'/refresh?zone=UTC',{});
  await main('GET',summary+'&refresh=1');
  await view('GET',summary+'&refresh=1');
  let mainTokens,labTokens;
  await until(async()=>{mainTokens=await history(main);labTokens=await history(view);return mainTokens===170&&labTokens===170;},()=> 'Peer history did not merge: '+mainTokens+' / '+labTokens+'\n'+first.log()+'\n'+resident.log(),30000,250);
  const billed=await main('GET',usage+'?zone=UTC');
  assert.ok(Math.abs(billed.json.data.totals.opencode.reduce((sum,day)=>sum+day.cost,0)-0.03)<1e-12);
  assert.ok(billed.json.data.rows.filter(row=>row.provider==='opencode-go').every(row=>row.estimated===false));
  const combined=await until(async()=>{
    const a=await insight(main),b=await insight(view);
    return a.totals.tokens===170&&b.totals.tokens===170&&a.lists.find(l=>l.key==='computers').rows.length===2&&a;
  },'Peer Insight totals or computer rows did not merge',30000,250);
  const computers=combined.lists.find(l=>l.key==='computers').rows;
  const key=computers.find(c=>c.name==='HistoryLab')?.id;
  assert.ok(key,JSON.stringify(computers));
  assert.equal((await insight(main,'&computer='+encodeURIComponent(key))).totals.tokens,55);
  assert.equal((await insight(main,'&computer=unknown')).totals.tokens,0);
  let kept=170;
  if(!other?.typescript){
    // A new call must be sent from the retained cursor and recent history slots,
    // not wait for another full history scan or client query. Publication batches
    // actual index changes at most once a minute (#5165).
    const source=path.join(studio.home,'data','opencode','opencode.db');
    const change=new DatabaseSync(source);
    try{
      const at=Date.now()-100;
      change.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run('studio-new','ses_studio_history','assistant',at,Date.now(),JSON.stringify({time:{completed:at},model:{providerID:'opencode-go',id:'claude-opus-4-6'},tokens:{input:30,output:10,cache:{read:5,write:0}},cost:0.003}));
    }finally{change.close();}
    await until(async()=>await history(view)===215&&(await insight(view)).totals.tokens===215,()=> 'Peer live history delta or Insight cursor did not advance\n'+first.log()+'\n'+resident.log(),90000,250);
    kept=215;
  }
  await first.stop();
  await resident.stop();
  resident=lab.start(); view=lab.connect(await resident.ready());
  await until(async()=>await history(view)===kept&&(await insight(view)).totals.tokens===kept,'Kept peer history or Insights went missing after restart',30000,250);
});

test('Insights groups model aliases and ranks named sessions from indexed usage',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('NamedInsights',undefined,isolated);
  const now=Date.now()-5000;
  const folder=path.join(box.home,'data','opencode');
  fs.mkdirSync(folder,{recursive:true});
  const db=new DatabaseSync(path.join(folder,'opencode.db'));
  const models=['claude-opus-4-6','anthropic/claude-opus-4.6','claude-opus-4-6-latest','claude-opus-4.6-20261101'];
  try{
    db.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY, session_id TEXT, type TEXT, time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)');
    for(let i=0;i<models.length;i++){
      const id='ses_named'+i;
      db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run(id,'Named session '+i,null,'{}');
      db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run(id+'-call',id,'assistant',now,now,JSON.stringify({time:{completed:now},model:{providerID:'opencode-go',id:models[i]},tokens:{input:100*(i+1),output:10,cache:{read:5,write:0}},cost:0.001}));
    }
    const prior=now-8*86400000;
    db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run('ses_named_prior','Prior session',null,'{}');
    db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run('prior-call','ses_named_prior','assistant',prior,prior,JSON.stringify({time:{completed:prior},model:{providerID:'opencode-go',id:models[0]},tokens:{input:100,output:10,cache:{read:5,write:0}},cost:0.001}));
  }finally{db.close();}
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC';
  const read=async filter=>{
    const reply=await call('GET',base+filter);
    assert.equal(reply.status,200,reply.text);
    return reply.json.data;
  };
  const summary=await until(async()=>{const value=await read('');return value.totals.tokens===1060&&value;},'Alias usage was not counted');
  const modelsRows=summary.lists.find(list=>list.key==='models').rows;
  assert.equal(modelsRows.length,1);
  assert.deepEqual({id:modelsRows[0].id,name:modelsRows[0].name,tokens:modelsRows[0].tokens},{id:'opus-4.6',name:'Opus 4.6',tokens:1060});
  assert.equal(summary.lists.find(list=>list.key==='providers').rows[0].name,'OpenCode Go');
  assert.equal(summary.lists.find(list=>list.key==='bots').rows.length,4);
  assert.ok(Math.abs(summary.totals.cacheRate-20/1020)<1e-12);
  assert.ok(Math.abs(summary.change.tokens-(1060-115)/115)<1e-12);
  assert.ok(summary.standouts.some(row=>row.kind==='cost'&&row.reason==='Highest cost'));
  assert.equal((await read('&model=opus-4.6')).totals.tokens,1060);
  assert.equal((await read('&model=unknown')).totals.tokens,0);
});

test('Cursor keeps complete account-wide UTC days, reprices saved counts and refuses an incomplete page',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const at=Date.now(),day=86400000,today=Math.floor(at/day)*day;
  let user='cursor-history-fixture',key='fixture-cursor-history';
  const access=()=>['e30',Buffer.from(JSON.stringify({sub:'workos|'+user,exp:Math.floor(at/1000)+3600})).toString('base64url'),'fixture'].join('.');
  const asked=[],model='fixture-cursor-history-model';
  let failToday=false,mode="normal";
  const server=http.createServer((request,response)=>{
    const send=value=>{response.writeHead(200,{'Content-Type':'application/json'});response.end(JSON.stringify(value));};
    if(request.url==='/cursor/exchange'){assert.equal(request.headers.authorization,'Bearer '+key);send({accessToken:access()});return;}
    if(request.url==='/cursor/GetCurrentPeriodUsage'){send({enabled:true,planUsage:{limit:100,totalPercentUsed:12}});return;}
    if(request.url==='/cursor/GetPlanInfo'){send({planInfo:{planName:'pro'}});return;}
    if(request.url==='/cursor/dashboard/get-filtered-usage-events'){
      let body='';request.on('data',chunk=>body+=chunk);
      request.on('end',()=>{
        const given=JSON.parse(body),start=Number(given.startDate);
        asked.push(start);assert.equal(request.headers.cookie,'WorkosCursorSessionToken='+user+'%3A%3A'+access());
        if(mode==='unknown'&&start===today-2*day){response.writeHead(503);response.end('{}');return;}
        if(mode==='held'&&start<=today-5*day){return;}
        if(start!==today&&start!==today-day){send({totalUsageEventsCount:0,usageEventsDisplay:[]});return;}
        const event={timestamp:String(start+1000),model,tokenUsage:{inputTokens:100,outputTokens:10,cacheReadTokens:20,cacheWriteTokens:5}};
        if(start===today&&mode==='growing'){send({totalUsageEventsCount:given.page===1?2:3,usageEventsDisplay:[event]});return;}
        if(start===today&&failToday){
          send({totalUsageEventsCount:2,usageEventsDisplay:given.page===1?[event]:[]});return;
        }
        send({totalUsageEventsCount:1,usageEventsDisplay:[event]});
      });
      return;
    }
    send({});
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{server.close(resolve);server.closeAllConnections();}));
  const {computer}=await bench(t);
  const box=await computer('CursorHistory',undefined,folder=>({...isolated(folder),KUVO_TEST_CURSOR_HISTORY:'1',KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+server.address().port+'/'}));
  const auth=path.join(box.home,'agents','cursor','auth.json');write(auth,JSON.stringify({apiKey:key}));
  const catalog=path.join(box.home,'agents','usage','pricing','litellm.json');
  const rates=multiplier=>JSON.stringify({models:{[model]:{i:multiplier,o:2*multiplier,cw:multiplier,cr:0.1*multiplier}}});
  write(catalog,rates(1));
  let resident=box.start();let view=box.connect(await resident.ready());
  const read=async()=>{const response=await view('GET','kuvo/agents/api/kuvo/usage?zone=UTC');assert.equal(response.status,200,response.text);return response.json.data.rows.find(row=>row.provider==='cursor');};
  const first=await until(async()=>{const row=await read();return row?.days.reduce((total,d)=>total+d.tokens,0)===270&&row;},'The account-wide Cursor fixture did not reach history',30000,100);
  assert.equal(first.accountWide,true);
  assert.equal(new Set(asked).size,32);
  assert.equal(asked.length,32);
  const instant=await view('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{});assert.equal(instant.status,200);assert.equal(asked.length,32);
  const pacific=await view('GET','kuvo/agents/api/kuvo/usage?zone=America/Los_Angeles');
  const rowPacific=pacific.json.data.rows.find(r=>r.provider==='cursor');
  const civil=at=>new Intl.DateTimeFormat('en-CA',{timeZone:'America/Los_Angeles',year:'numeric',month:'2-digit',day:'2-digit'}).format(at);
  assert.deepEqual(rowPacific.days.filter(d=>d.tokens).map(d=>[d.date,d.tokens]),[[civil(today+1000),135],[civil(today-day+1000),135]]);
  const initialCost=first.days.reduce((sum,d)=>sum+d.cost,0);
  assert.ok(initialCost>0);
  write(catalog,rates(2));
  const repriced=await until(async()=>{const row=await read();return row&&Math.abs(row.days.reduce((sum,d)=>sum+d.cost,0)-2*initialCost)<1e-12&&row;},'Saved Cursor counts were not repriced');
  assert.equal(asked.length,32,'A new price catalog must not reread the maker’s event pages');
  await resident.stop();
  const kept=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));
  kept.prepare('UPDATE cursor_account SET scanned=scanned-61000').run();kept.close();
  asked.length=0;failToday=true;
  resident=box.start();view=box.connect(await resident.ready());
  await until(()=>asked.length>=3,'The incomplete today page was not retried',20000,100);
  const after=await read();
  assert.deepEqual(after.days,repriced.days,'An incomplete day cannot replace a complete cached day');
  assert.deepEqual([...new Set(asked)].sort(),[today-day,today]);
  await resident.stop();
  const age=()=>{const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));db.prepare('UPDATE cursor_account SET scanned=scanned-61000').run();db.close();};
  age();asked.length=0;failToday=false;mode='growing';
  resident=box.start();view=box.connect(await resident.ready());
  await until(()=>asked.length>=3,'The changing-total page was not retried',20000,100);
  assert.deepEqual((await read()).days,repriced.days);
  await resident.stop();const sends=asked.length;write(auth,'{');
  resident=box.start();view=box.connect(await resident.ready());
  assert.deepEqual((await read()).days,repriced.days);
  assert.equal((await view('POST','kuvo/agents/api/kuvo/usage/refresh?zone=UTC',{})).status,200);
  assert.equal(asked.length,sends);
  // A never-read account with one failed day cannot publish a zero for it.
  await resident.stop();user='cursor-new-user';key='fixture-new-key';write(auth,JSON.stringify({apiKey:key}));mode='unknown';asked.length=0;
  resident=box.start();view=box.connect(await resident.ready());
  await until(()=>new Set(asked).size===32,'The new account did not attempt every day',30000,100);
  await until(async()=>!(await read()),'An incomplete first account published a history row');
  await resident.stop();asked.length=0;mode='normal';resident=box.start();view=box.connect(await resident.ready());
  await until(async()=>{const row=await read();return row?.days.reduce((n,d)=>n+d.tokens,0)===270;},'A complete next read did not publish the account');
  assert.ok(new Set(asked).size<32,'The next read must reuse completed days');
  fs.unlinkSync(auth);await until(async()=>!(await read()),'Signing out did not remove Cursor history');
  // A slow connection can exhaust the account's read deadline. Complete
  // days before the stall survive and the next resident asks only the rest.
  await resident.stop();user='cursor-timeout-user';key='fixture-timeout-key';mode='held';asked.length=0;write(auth,JSON.stringify({apiKey:key}));
  resident=box.start();view=box.connect(await resident.ready());
  const stoppedAtDeadline=()=>{
    const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});
    try{db.exec('PRAGMA busy_timeout=5000');return db.prepare("SELECT user_key FROM cursor_account WHERE provider='cursor' AND scanned IS NULL").get();}finally{db.close();}
  };
  const timed=await until(stoppedAtDeadline,'The timed-out history did not keep its account checkpoint',30000,100);
  assert.ok(!(await read()),'A timed-out first read cannot publish a fabricated complete history');
  const keptDays=()=>{const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});try{return db.prepare('SELECT start FROM cursor_day WHERE user_key=? AND complete=1 ORDER BY start').all(timed.user_key).map(row=>row.start);}finally{db.close();}};
  // Check the durable completed days after stopping the owning writer.
  await resident.stop();const savedDays=keptDays();assert.ok(savedDays.some(start=>start<today-day),'No complete older day survived the deadline');
  mode='normal';asked.length=0;resident=box.start();view=box.connect(await resident.ready());
  await until(async()=> (await read())?.days.reduce((n,d)=>n+d.tokens,0)===270,'The timed-out account did not finish the next read',30000,100);
  for(const start of savedDays.filter(start=>start<today-day))assert.ok(!asked.includes(start),'A complete older day was requested again');
});

test('engine ChatGPT history uses read-only OAuth windows, not paid API calls or duplicate channels',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('EngineCodexHistory',undefined,isolated);
  const now=Date.now(),signed=now-3600000;
  const oauth={type:'oauth',access:'fixture-only',refresh:'fixture-refresh',expires:now+3600000};
  box.engine.credentials=[{integrationID:'openai',active:true,value:oauth}];
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const channel=name=>{
    const db=new DatabaseSync(path.join(folder,name));
    db.exec('CREATE TABLE migration(id TEXT PRIMARY KEY); CREATE TABLE credential(id TEXT PRIMARY KEY,integration_id TEXT,value TEXT,active INTEGER,time_created INTEGER,time_updated INTEGER); CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');
    db.prepare('INSERT INTO migration VALUES (?)').run('20260805200742_import_legacy_credentials');
    db.prepare('INSERT INTO credential VALUES (?,?,?,?,?,?)').run('fixture','openai',JSON.stringify(oauth),1,signed,signed);
    return db;
  };
  const data=(at,input,cost)=>JSON.stringify({role:'assistant',time:{completed:at},model:{providerID:'openai',id:'gpt-5.4'},tokens:{input,output:10,cache:{read:5,write:0}},cost});
  const add=(db,id,at,input,cost)=>db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run(id,'ses_engine_codex','assistant',at,at,data(at,input,cost));
  let db=channel('opencode.db');
  db.prepare('INSERT INTO message VALUES (?,?,?,?,?)').run('legacy','ses_engine_codex',signed-1000,signed-1000,data(signed-1000,100,0));
  add(db,'shared',now-10000,40,0);
  add(db,'old-key',signed-1000,1000,0);
  add(db,'paid-key',now-10000,1000,2);
  db.close();
  db=channel('opencode-second.db');add(db,'shared',now-10000,40,0);db.close();
  fs.unlinkSync(path.join(box.home,'run','engine.json'));
  const resident=box.start();const call=box.connect(await resident.ready());
  const read=async()=>{const reply=await call('GET','kuvo/agents/api/kuvo/usage?zone=UTC');assert.equal(reply.status,200,reply.text);return reply.json.data.rows.find(row=>row.provider==='openai');};
  const row=await until(async()=>{const row=await read();return row?.days?.reduce((sum,day)=>sum+day.tokens,0)===170&&row;},'The engine’s OAuth usage did not reach the Codex account',20000,100);
  assert.equal(row.service,'codex');
  assert.notEqual(row.estimated,false);
  assert.equal(fs.existsSync(path.join(box.home,'run','engine.json')),false);
  for(const name of ['opencode.db','opencode-second.db']){
    db=new DatabaseSync(path.join(folder,name));db.exec('DELETE FROM credential');db.close();
  }
  await until(async()=>!(await read()),'A signed-out engine’s old ChatGPT usage stayed visible',20000,100);
});

test('Claude file-owned reset grants spend the maker’s named next grant once, with a saved request',{timeout:120000},async t=>{
  const http=await import('node:http');
  const {scriptedClaude}=await import('./claude.mjs');
  const org='00000000-0000-4000-8000-000000000001';
  const at=Date.now();
  let outcome='unknown',reads=0,profile='grant-fixture';
  const spent=[];
  const maker=http.createServer((req,res)=>{
    const url=new URL(req.url,'http://127.0.0.1');
    const send=(status,value)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    assert.equal(req.headers.authorization,'Bearer fixture-claude-grant');
    if(url.pathname==='/claude/oauth/usage'){
      reads++;assert.equal(url.searchParams.get('cedar_ember'),'1');assert.equal(url.searchParams.get('skip_spend'),'1');
      send(200,{cedar_ember:{eligible:true,next_grant_id:'grant-b',grants:[{id:'grant-a',resets_left:1,ends_at:new Date(at+3600000).toISOString(),clears:['five_hour']},{id:'grant-b',resets_left:1,ends_at:new Date(at+7200000).toISOString(),clears:['seven_day']}]}});return;
    }
    if(url.pathname==='/claude/oauth/profile'){send(200,{account:{uuid:profile},organization:{uuid:org}});return;}
    if(url.pathname==='/claude/organizations/'+org+'/reset_rate_limits'){
      let body='';req.on('data',c=>body+=c);req.on('end',()=>{spent.push(JSON.parse(body));send(200,{result:outcome});});return;
    }
    send(404,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const claude=await scriptedClaude();
  t.after(()=>claude.close());
  claude.env.KUVO_TEST_USAGE_BASE='http://127.0.0.1:'+maker.address().port+'/';
  claude.env.CLAUDE_CONFIG_DIR??=path.join(claude.env.HOME,'claude-config');
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'grant-fixture',organizationUuid:org}}));
  write(path.join(claude.env.CLAUDE_CONFIG_DIR,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-claude-grant',expiresAt:at+3600000,scopes:['user:profile']}}));
  write(path.join(claude.env.HOME,'claude-usage.json'),JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{seven_day:{utilization:100,resets_at:new Date(at+7200000).toISOString()}}}));
  let listener=await claude.start();
  const base='kuvo/agents/api/kuvo/limits';
  const refreshed=await request(listener,'POST',base+'/refresh',{});
  assert.equal(refreshed.status,200,refreshed.text);
  const row=await until(async()=>{const answer=await request(listener,'GET',base);return answer.json.data.rows.find(r=>r.provider==='claude-code'&&r.extras?.some(e=>e.kind==='resets'&&e.usable));},'Claude grant inventory did not arrive');
  const post=body=>request(listener,'POST',base+'/reset',body);
  const offered=await post({row:row.id});
  assert.equal(offered.status,200,offered.text);assert.equal(offered.json.data.count,2);
  assert.deepEqual(offered.json.data.refills,['seven_day']);assert.equal(spent.length,0);
  const confirm=offered.json.data.confirm;
  const first=await post({row:row.id,confirm});
  assert.equal(first.json.data.outcome,'unknown');assert.match(first.json.data.message,/may have been used/);assert.equal(spent.length,1);
  assert.equal(spent[0].grant_id,'grant-b');
  assert.equal(reads,2,'The grants are counted again once one may have been used, never for a confirmation');
  await claude.stop();listener=await claude.start();
  outcome='already_used';
  const retry=await post({row:row.id});assert.equal(retry.status,200,retry.text);assert.notEqual(retry.json.data.confirm,confirm);
  const replay=await post({row:row.id,confirm:retry.json.data.confirm});
  assert.equal(replay.json.data.outcome,'reset');assert.equal(spent.length,2);
  assert.deepEqual(spent[0],spent[1]);
  await post({row:row.id,confirm});assert.equal(spent.length,2);
  const next=await post({row:row.id});assert.equal(next.status,200,next.text);
  profile='other-account';
  const refused=await post({row:row.id,confirm:next.json.data.confirm});
  assert.notEqual(refused.json?.data?.outcome,'reset');assert.equal(spent.length,2);
});

test('a peer remembers a crossing even after its visible notice expires (Rust correction)',{timeout:120000},async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const now=Date.now(),reset=Math.floor(now/1000)+7200;
  let studioPercent=89,labPercent=90;
  const maker=http.createServer((req,res)=>{
    const used=req.headers.authorization==='Bearer fixture-studio'?studioPercent:labPercent;
    res.writeHead(200,{'Content-Type':'application/json'});
    res.end(JSON.stringify({plan_type:'plus',rate_limit:{primary_window:{used_percent:used,limit_window_seconds:18000,reset_at:reset}}}));
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases}=await bench(t);
  const env=folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'});
  const studio=await computer('CrossingStudio',undefined,env), lab=await computer('CrossingLab',undefined,env);
  const sign=access=>[{integrationID:'openai',active:true,value:{type:'oauth',access,expires:now+3600000,metadata:{accountID:'same-crossing-account'}}}];
  setEngineCredentials(studio,sign('fixture-studio'));
  const base='kuvo/agents/api/kuvo/limits';
  let resident=studio.start(),main=studio.connect(await resident.ready());
  assert.equal((await main('PUT',route,{notifications:{underTenPercent:true,healthyToClose:false,closeToRunningOut:false}})).status,200);
  const read=async call=>(await call('GET',base)).json.data;
  const refresh=async(call,expected)=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=await read(call);return !data.refreshPending&&data.rows.find(r=>r.provider==='openai')?.rings?.short?.used===expected&&data;},'The crossing fixture reading did not settle');
  };
  await refresh(main,0.89);studioPercent=91;
  const crossed=await refresh(main,0.91);
  assert.equal(crossed.notices.filter(n=>n.milestone==='underTenPercent').length,1);
  await resident.stop();
  const file=path.join(studio.home,'agents','usage','accepted-limits.json');
  const saved=JSON.parse(fs.readFileSync(file,'utf8'));
  for(const entry of Object.values(saved.entries))for(const notice of entry.notices??[])notice.at=now-660000;
  write(file,JSON.stringify(saved));
  resident=studio.start();main=studio.connect(await resident.ready());
  const setup=await main('GET','kuvo/setup');
  const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Studio has no relay lease');
  assert.equal((await lab.join(invite.json.code)).code,0);
  setEngineCredentials(lab,sign('fixture-lab'));
  const call=lab.connect(await lab.start().ready());
  await until(async()=>{const value=await read(call);return value.rows.find(r=>r.provider==='openai')?.rings?.short?.used===0.91;},'Lab did not receive Studio’s accepted window',30000,250);
  await refresh(call,0.90);
  await until(async()=>{const data=(await call('GET',route)).json.data;return data.settings.notifications?.underTenPercent===true;},'Lab did not receive notification settings');
  labPercent=92;
  const repeated=await refresh(call,0.92);
  assert.equal(repeated.notices.filter(n=>n.milestone==='underTenPercent').length,0);
});

test('a computer without the plan sign-in spends once on the holder, and shares Always Allow decisions',{timeout:120000},async t=>{
  const http=await import('node:http');
  const {claudeEnvironment}=await import('./claude.mjs');
  const {isolatedEnv}=await import('./adapter.mjs');
  const org='00000000-0000-4000-8000-000000000001';
  const at=Date.now();
  const spends=[];
  let outcome='unknown';
  const maker=http.createServer((req,res)=>{
    const url=new URL(req.url,'http://127.0.0.1');
    const send=(status,value)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    assert.equal(req.headers.authorization,'Bearer fixture-remote-grant');
    if(url.pathname==='/claude/oauth/usage'){
      send(200,{cedar_ember:{eligible:true,next_grant_id:'grant-a',grants:[{id:'grant-a',resets_left:3,ends_at:new Date(at+7200000).toISOString(),clears:['seven_day']}]}});return;
    }
    if(url.pathname==='/claude/oauth/profile'){send(200,{account:{uuid:'remote-grant-fixture'},organization:{uuid:org}});return;}
    if(url.pathname==='/claude/organizations/'+org+'/reset_rate_limits'){
      let body='';req.on('data',c=>body+=c);req.on('end',()=>{spends.push(JSON.parse(body));send(200,{result:outcome});});return;
    }
    send(404,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const {computer,leases,relay}=await bench(t,{presenceEvents:true});
  const {relayAddress}=await import('./adapter.mjs');const fs=await import('node:fs');
  const holder=await computer('ResetHolder',undefined,folder=>({...claudeEnvironment(boxBinary(),path.join(folder,'box'),isolatedEnv(folder),{turns:true}),...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const asker=await computer('ResetAsker',undefined,isolated);
  write(path.join(holder.env.CLAUDE_CONFIG_DIR,'.claude.json'),JSON.stringify({oauthAccount:{accountUuid:'remote-grant-fixture',organizationUuid:org}}));
  write(path.join(holder.env.CLAUDE_CONFIG_DIR,'.credentials.json'),JSON.stringify({claudeAiOauth:{accessToken:'fixture-remote-grant',expiresAt:at+3600000,scopes:['user:profile']}}));
  write(path.join(holder.env.HOME,'claude-usage.json'),JSON.stringify({subscription_type:'max',rate_limits_available:true,rate_limits:{seven_day:{utilization:100,resets_at:new Date(at+7200000).toISOString()}}}));
  const here=holder.connect(await holder.start().ready());
  const base='kuvo/agents/api/kuvo/limits';
  await here('POST',base+'/refresh',{});
  const row=await until(async()=>{const data=(await here('GET',base)).json.data;return data.rows.find(r=>r.provider==='claude-code'&&r.extras?.some(e=>e.kind==='resets'&&e.usable));},'The holder did not read its own grants');
  const setup=await here('GET','kuvo/setup');
  const invite=await here('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(()=>leases.leaseFor(setup.json.setup),'Holder did not claim a relay lease');
  assert.equal((await asker.join(invite.json.code)).code,0);
  let resident=asker.start(),call=asker.connect(await resident.ready());
  const remote=async()=>{const r=(await call('GET',base)).json.data.rows.find(r=>r.id===row.id);return r?.extras?.find(e=>e.kind==='resets');};
  await until(async()=>{const extra=await remote();return extra?.on?.name==='ResetHolder'&&extra;},'Remote grant account did not arrive',30000,250);
  const plan=await call('POST','kuvo/agent-tools',{name:'plan_limits',arguments:{}});
  assert.match(plan.json.text,/signed in on ResetHolder/);
  assert.match(plan.json.text,/used on ResetHolder, which has its sign-in/);
  const post=body=>call('POST',base+'/reset',body);
  const offered=await post({row:row.id});
  assert.equal(offered.status,200,offered.text);assert.equal(offered.json.data.on.name,'ResetHolder');
  assert.notEqual(offered.json.data.on.here,true);assert.equal(spends.length,0);
  const confirm=offered.json.data.confirm;
  const pending=await post({row:row.id,confirm});
  assert.equal(pending.json.data.outcome,'unknown');assert.equal(spends.length,1);
  const link=JSON.parse(fs.readFileSync(path.join(holder.home,'run','link.json'),'utf8'));
  const address=relayAddress(Buffer.from(link.secret,'base64url'));const reconnect=relay.disconnect(address);t.after(reconnect);
  await until(()=>!relay.has(address),'Holder link did not disconnect');
  const unavailable=await call('POST',base+'/reset',{row:row.id,confirm},undefined,65000);assert.equal(unavailable.status,200,unavailable.text);
  assert.notEqual(unavailable.json.data.outcome,'reset');assert.match(unavailable.json.data.message,/earlier try may have gone|may have been used/i);assert.equal(spends.length,1);
  assert.ok(JSON.parse(fs.readFileSync(path.join(asker.home,'agents','limits-resets.json'),'utf8')).spends.some(s=>s.id===confirm&&s.state==='sending'));
  reconnect();await until(()=>relay.has(address),'Holder link did not return',30000,100);
  await resident.stop();resident=asker.start();call=asker.connect(await resident.ready());
  outcome='already_used';
  const retry=await until(async()=>{const r=await post({row:row.id});return r.status===200&&r;},'Retry confirmation was not available',30000,200);
  assert.notEqual(retry.json.data.confirm,confirm);
  const replay=await post({row:row.id,confirm:retry.json.data.confirm});
  assert.equal(replay.json.data.outcome,'reset');assert.equal(spends.length,2);assert.deepEqual(spends[0],spends[1]);
  const done=await post({row:row.id,confirm});assert.equal(done.json.data.outcome,'reset');assert.equal(spends.length,2);
  const always=await call('PUT',base+'/reset/always',{row:row.id,always:true});assert.equal(always.status,200,always.text);
  await until(async()=>{const r=(await here('GET',base)).json.data.rows.find(r=>r.id===row.id);return r?.extras?.some(e=>e.kind==='resets'&&e.agents===true);},'Always Allow decision did not reach its holder');
  const off=await here('PUT',base+'/reset/always',{row:row.id,always:false});assert.equal(off.status,200,off.text);
  await until(async()=>{const extra=await remote();return extra&&extra.agents!==true;},'Turning Always Allow off did not reach the other computer');
});

test('a copied billed engine message uses the first channel and falls back when it is removed',async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('BilledChannels',undefined,isolated);
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const now=Date.now()-10000;
  const add=(name,cost,tokens)=>{
    const file=path.join(folder,name),db=new DatabaseSync(file);
    db.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');
    const insert=db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)');
    insert.run('same','ses_billed_channels','assistant',now,now,JSON.stringify({time:{completed:now},model:{providerID:'opencode-go',id:'glm-5'},tokens:{total:tokens},cost}));
    insert.run('not-billed','ses_billed_channels','assistant',now,now,JSON.stringify({time:{completed:now},model:{providerID:'opencode-go',id:'glm-5'},tokens:{total:999},cost:'1.25'}));
    insert.run('unfinished','ses_billed_channels','compaction',now,now,JSON.stringify({status:'running',model:{providerID:'opencode-go',id:'glm-5'},tokens:{total:999},cost:1.25}));
    db.close();return file;
  };
  const first=add('opencode-a.db',0.25,100),second=add('opencode-b.db',0.5,200);
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/usage';
  const read=async()=>{const result=await call('GET',base+'?zone=UTC');assert.equal(result.status,200,result.text);return result.json.data.rows.find(r=>r.provider==='opencode-go');};
  await call('POST',base+'/refresh?zone=UTC',{});
  const initial=await until(async()=>{const row=await read();return row?.days?.[0]?.tokens===100&&row;},'The first maker channel should own a copied billed message');
  assert.equal(initial.days[0].cost,0.25);
  fs.unlinkSync(first);
  const retained=await until(async()=>{const row=await read();return row?.days?.[0]?.tokens===200&&row;},'The remaining channel did not replace the removed one');
  assert.equal(retained.days[0].cost,0.5);
  fs.unlinkSync(second);
  await until(async()=>!(await read()),'Removing all channels left billed history');
});

test('Antigravity reads only its running profile’s owned loopback TLS server without a bearer token',async t=>{
  if(process.platform==='win32')return t.skip('The synthetic /proc fixture is Unix-only; the native Windows case exercises actual process ownership.');
  const fs=await import('node:fs');
  const https=await import('node:https');
  const http=await import('node:http');
  const {spawnSync}=await import('node:child_process');
  const {computer}=await bench(t);
  const at=Date.now(),methods=[],cloudCalls=[];
  let localStatus=200,localCsrf='fixture-csrf',cloudStatus=200,cloudRemaining=.5,statusHeld=false,localGroups=true,localRemaining=.2;
  const cloud=http.createServer((req,res)=>{
    cloudCalls.push(req.url);assert.equal(req.headers.authorization,'Bearer fixture-cloud-token');
    const body=req.url.includes('loadCodeAssist')?{paidTier:{id:'g1-pro-tier'}}:{groups:[{buckets:['gemini-5h','gemini-weekly','3p-5h','3p-weekly'].map(bucketId=>({bucketId,remainingFraction:cloudRemaining,resetTime:new Date(at+7200000).toISOString()}))}]};
    res.writeHead(cloudStatus,{'Content-Type':'application/json'});res.end(JSON.stringify(cloudStatus===200?body:{}));
  });
  await new Promise(resolve=>cloud.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{cloud.close(resolve);cloud.closeAllConnections();}));
  // Temporary self-signed fixture, never an installed trust root or a real key.
  const box=await computer('Antigravity Owned [profile] (fixture)+',undefined,folder=>({...antigravityOn(folder),KUVO_TEST_AG_PROC_ROOT:path.join(folder,'account','fixture-proc'),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+cloud.address().port+'/'}));
  const key=path.join(box.env.HOME,'fixture-key.pem'),cert=path.join(box.env.HOME,'fixture-cert.pem');
  const made=spawnSync('openssl',['req','-x509','-newkey','rsa:2048','-nodes','-subj','/CN=fixture.invalid','-days','1','-keyout',key,'-out',cert],{stdio:'ignore'});
  assert.equal(made.status,0,'The fixture certificate could not be generated');
  const server=https.createServer({key:fs.readFileSync(key),cert:fs.readFileSync(cert)},(req,res)=>{
    const method=req.url.split('/').at(-1);methods.push(method);
    assert.equal(req.headers.authorization,undefined);
    assert.equal(req.headers['x-codeium-csrf-token']??'',localCsrf);
    if(localStatus!==200){res.writeHead(localStatus,{'Content-Type':'application/json'});res.end('{}');return;}
    if(method==='GetUserStatus'&&statusHeld){res.writeHead(429,{'Retry-After':'3600','Content-Type':'application/json'});res.end('{}');return;}
    const answer=method==='GetUserStatus'?{userStatus:{userTier:{name:'Pro'}}}:localGroups?{groups:[{buckets:['gemini-5h','gemini-weekly','3p-5h','3p-weekly'].map(bucketId=>({bucketId,remainingFraction:localRemaining,resetTime:new Date(at+7200000).toISOString()}))}]}:{};
    res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(answer));
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{server.close(resolve);server.closeAllConnections();}));
  const profile=path.join(box.home,'agents','antigravity','profile');
  write(path.join(profile,'antigravity-acp','kuvo-sign-in.json'),JSON.stringify({id:'fixture-local-sign-in'}));
  const proc=box.env.KUVO_TEST_AG_PROC_ROOT;
  const add=(pid,own,csrf,inode,port)=>{
    const folder=path.join(proc,String(pid));
    write(path.join(folder,'cmdline'),'/bin/language_server\0--csrf_token\0'+csrf+'\0');
    write(path.join(folder,'environ'),'GEMINI_HOME='+own+'\0');
    fs.mkdirSync(path.join(folder,'fd'),{recursive:true});
    fs.symlinkSync('socket:['+inode+']',path.join(folder,'fd','5'));
    const line=(p,i)=>'0: 0100007F:'+p.toString(16).padStart(4,'0')+' 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 '+i+'\n';
    write(path.join(folder,'net','tcp'),'sl local_address rem_address st tx_queue tr tm->when retrnsmt uid timeout inode\n'+line(1,999)+line(port,inode));
  };
  add(101,profile+'-not-ours','wrong-csrf',101,server.address().port);
  add(102,profile,'fixture-csrf',102,server.address().port);
  let resident=box.start(),call=box.connect(await resident.ready());const base='kuvo/agents/api/kuvo/limits';
  const refresh=async check=>{
    assert.equal((await call('POST',base+'/refresh',{})).status,200);
    return until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='antigravity'&&check(r));},'Antigravity local/cloud fixture did not settle');
  };
  const row=await refresh(r=>r.rings.short?.used===0.8);
  assert.equal(row.plan,'Pro');assert.ok(methods.includes('RetrieveUserQuotaSummary'));assert.ok(methods.includes('GetUserStatus'));
  assert.equal(cloudCalls.length,0);
  fs.rmSync(path.join(proc,'102'),{recursive:true});
  const stopped=await refresh(r=>r.problem?.kind==='failed');
  assert.equal(stopped.problem.message,"Antigravity's usage is read only while it runs.");assert.equal(stopped.problem.reason,'no-source');
  assert.equal(cloudCalls.length,0);
});

test('the engine ChatGPT reset credit uses the saved OAuth identity without starting the engine',async t=>{
  const fs=await import('node:fs');
  const http=await import('node:http');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const at=Date.now(),reset=Math.floor(at/1000)+7200;let outcome='unknown',delay=0,creditList=[{id:'late',status:'available',expires_at:reset+7200},{id:'soon',status:'available',expires_at:reset+3600}];const spent=[];
  const maker=http.createServer((req,res)=>{
    const send=(status,value)=>{res.writeHead(status,{'Content-Type':'application/json'});res.end(JSON.stringify(value));};
    assert.equal(req.headers.authorization,'Bearer fixture-engine-reset');
    if(req.url==='/chatgpt'){send(200,{plan_type:'plus',rate_limit:{primary_window:{used_percent:100,limit_window_seconds:18000,reset_at:reset}},rate_limit_reset_credits:{available_count:creditList.length}});return;}
    assert.equal(req.headers['chatgpt-account-id'],'fixture-engine-reset-account');
    assert.equal(req.headers['openai-beta'],'codex-1');
    if(req.url==='/chatgpt/resets'){send(200,{available_count:creditList.length,credits:creditList});return;}
    if(req.url==='/chatgpt/resets/consume'){
      let body='';req.on('data',c=>body+=c);req.on('end',()=>{const used=JSON.parse(body),saved=JSON.parse(fs.readFileSync(path.join(box.home,'agents','limits-resets.json'),'utf8'));assert.ok(saved.spends.some(s=>s.request===used.redeem_request_id&&s.target===used.credit_id&&s.state==='sending'));spent.push(used);setTimeout(()=>send(200,{code:outcome}),delay);});return;
    }
    send(404,{});
  });
  await new Promise(resolve=>maker.listen(0,'127.0.0.1',resolve));
  t.after(()=>new Promise(resolve=>{maker.close(resolve);maker.closeAllConnections();}));
  const box=await computer('EngineReset',undefined,folder=>({...isolated(folder),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:'+maker.address().port+'/'}));
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});const database=path.join(folder,'opencode.db');
  const credential=accountID=>JSON.stringify({type:'oauth',access:'fixture-engine-reset',expires:at+3600000,metadata:{accountID}});
  let db=new DatabaseSync(database);db.exec('CREATE TABLE credential(id TEXT,integration_id TEXT,value TEXT,active INTEGER,time_updated INTEGER)');db.prepare('INSERT INTO credential VALUES(?,?,?,?,?)').run('one','openai',credential('fixture-engine-reset-account'),1,at);db.close();
  const engineFile=path.join(box.home,'run','engine.json');fs.unlinkSync(engineFile);
  let resident=box.start(),call=box.connect(await resident.ready());const base='kuvo/agents/api/kuvo/limits';
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  const row=await until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='openai'&&r.extras?.some(e=>e.kind==='resets'&&e.usable));},'Engine account did not offer its credits');
  const offer=await call('POST',base+'/reset',{row:row.id});assert.equal(offer.status,200,offer.text);assert.equal(offer.json.data.count,2);assert.equal(spent.length,0);
  const confirm=offer.json.data.confirm;
  const post=()=>call('POST',base+'/reset',{row:row.id,confirm});
  assert.equal((await post()).json.data.outcome,'unknown');assert.equal(spent.length,1);assert.equal(spent[0].credit_id,'soon');
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());outcome='already_redeemed';
  assert.equal((await post()).json.data.outcome,'reset');assert.equal(spent.length,2);assert.deepEqual(spent[0],spent[1]);
  await post();assert.equal(spent.length,2);
  creditList=creditList.filter(c=>c.id==='late');outcome='reset';delay=200;
  await call('POST',base+'/refresh',{});
  await until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.id===row.id)?.extras?.find(e=>e.kind==='resets')?.count===1;},'Remaining credit was not refreshed');
  const offers=await Promise.all([1,2].map(()=>call('POST',base+'/reset',{row:row.id})));
  const both=await Promise.all(offers.map(o=>call('POST',base+'/reset',{row:row.id,confirm:o.json.data.confirm})));
  assert.ok(both.every(r=>r.json.data.outcome==='reset'));assert.equal(spent.length,3,'Overlapping confirmations share one newly spent credit');assert.equal(spent[2].credit_id,'late');assert.notEqual(spent[2].redeem_request_id,spent[0].redeem_request_id);
  assert.equal(fs.existsSync(engineFile),false);assert.equal(box.engine.asked.filter(r=>r.path==='/api/credential').length,0);
});

test('an older unsettled reset is settled before a later confirmation spends another credit',async t=>{
  const fs=await import('node:fs');
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:'fixture',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
  write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:'fixture'}}));
  const reset=Math.floor(Date.now()/1000)+7200;
  const inventory=credits=>JSON.stringify({accountId:'fixture',rateLimits:{planType:'plus',primary:{usedPercent:100,windowDurationMins:300,resetsAt:reset}},rateLimitResetCredits:{availableCount:credits.length,credits}});
  const soon={id:'soon',status:'available',expiresAt:reset+3600},late={id:'late',status:'available',expiresAt:reset+7200};
  write(path.join(codex.root,'codex-limits.json'),inventory([late,soon]));
  write(path.join(codex.root,'codex-reset-answer.json'),JSON.stringify({outcome:'unknown'}));
  let listener=await codex.start();const base='kuvo/agents/api/kuvo/limits';
  const read=async()=>{assert.equal((await request(listener,'POST',base+'/refresh',{})).status,200);return until(async()=>{const result=await request(listener,'GET',base);return !result.json.data.refreshPending&&result.json.data.rows.find(r=>r.provider==='codex-cli'&&r.extras?.some(e=>e.kind==='resets'&&e.usable));},'Reset account did not settle');};
  const row=await read();const post=body=>request(listener,'POST',base+'/reset',body);
  const offer=await post({row:row.id});assert.equal((await post({row:row.id,confirm:offer.json.data.confirm})).json.data.outcome,'unknown');
  const first=codex.sent('account/rateLimitResetCredit/consume');assert.equal(first.length,1);
  await codex.stop();
  const file=path.join(codex.home,'agents','limits-resets.json'),kept=JSON.parse(fs.readFileSync(file,'utf8'));
  kept.spends[0].at=Date.now()-11*60000;write(file,JSON.stringify(kept));
  write(path.join(codex.root,'codex-limits.json'),inventory([late]));write(path.join(codex.root,'codex-reset-answer.json'),JSON.stringify({outcome:'reset'}));
  listener=await codex.start();await read();
  const next=await post({row:row.id});assert.equal(next.status,200,next.text);
  const done=await post({row:row.id,confirm:next.json.data.confirm});assert.equal(done.json.data.outcome,'reset');
  const spends=codex.sent('account/rateLimitResetCredit/consume');assert.equal(spends.length,3);assert.deepEqual(spends[0].params,spends[1].params);assert.equal(spends[2].params.creditId,'late');assert.notEqual(spends[2].params.idempotencyKey,spends[0].params.idempotencyKey);
  await post({row:row.id,confirm:next.json.data.confirm});assert.equal(codex.sent('account/rateLimitResetCredit/consume').length,3);
});

test('Codex history prefers a live session’s tier to its copied archive and reads each configured home',async t=>{
  const fs=await import('node:fs');const {computer}=await bench(t);
  const box=await computer('CodexRoots',undefined,folder=>({...isolated(folder),CODEX_HOME:[path.join(folder,'codex-one'),path.join(folder,'codex-two')].join(',')}));
  const [one,two]=box.env.CODEX_HOME.split(',');const at=Date.now()-60000;
  const event=(when,priority)=>[JSON.stringify({type:'session_meta',timestamp:new Date(when).toISOString(),payload:{id:'fixture-'+when}}),JSON.stringify({type:'turn_context',payload:{model:'gpt-5.5'}}),...(priority?[JSON.stringify({type:'event_msg',payload:{type:'thread_settings_applied',service_tier:'priority'}})]:[]),JSON.stringify({type:'event_msg',timestamp:new Date(when).toISOString(),payload:{type:'token_count',info:{last_token_usage:{input_tokens:400,cached_input_tokens:0,output_tokens:100,total_tokens:500}}}})].join('\n')+'\n';
  write(path.join(one,'sessions','live.jsonl'),event(at,true));
  write(path.join(one,'archived_sessions','copy.jsonl'),event(at,false));
  // The second named home has neither sessions nor archived_sessions: the home itself counts.
  write(path.join(two,'rollout.jsonl'),event(at+1000,false));
  if(process.platform!=='win32'){
    write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'linked',label:'Linked'}]));
    const linked=path.join(box.home,'agents','codex','accounts','linked');fs.mkdirSync(linked,{recursive:true});fs.symlinkSync(path.join(one,'sessions'),path.join(linked,'sessions'));
  }
  const call=box.connect(await box.start().ready());const base='kuvo/agents/api/kuvo/usage';
  assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  const result=await until(async()=>{const data=(await call('GET',base+'?zone=UTC')).json.data;const row=data.rows.find(r=>r.provider==='codex-cli');return row?.days?.reduce((n,d)=>n+d.tokens,0)===1000&&data;},'The two configured homes did not reach usage');
  const row=result.rows.find(r=>r.provider==='codex-cli');const baseCost=(400*5)/1e6+(100*30)/1e6;assert.equal(row.days.reduce((sum,d)=>sum+d.cost,0),baseCost*2.5+baseCost,'The live session’s priority tier must win over its archive, with identical arithmetic');
  assert.ok(!result.rows.find(r=>r.provider==='codex-cli@linked')?.days?.some(d=>d.tokens>0));
});

test('native Windows finds only the listening language server of its own Antigravity ACP profile',async t=>{
  if(process.platform!=='win32')return t.skip('Native Windows process and TCP ownership fixture.');
  const fs=await import('node:fs');const {spawn}=await import('node:child_process');const {computer}=await bench(t);
  const box=await computer('AntigravityWindowsProfile',undefined,folder=>({...antigravityOn(folder),KUVO_TEST_AG_WINDOWS_ROOT:path.join(folder,'account','fixture agy windows'),KUVO_TEST_USAGE_BASE:'http://127.0.0.1:1/'}));
  const root=box.env.KUVO_TEST_AG_WINDOWS_ROOT;fs.mkdirSync(root,{recursive:true});
  const profile=path.join(box.home,'agents','antigravity','profile');const wrongProfile=profile+'-not-ours';
  fs.mkdirSync(wrongProfile,{recursive:true});
  write(path.join(profile,'antigravity-acp','kuvo-sign-in.json'),JSON.stringify({id:'fixture-windows-local-sign-in'}));
  const agy=path.join(root,'agy.exe'),languageServer=path.join(root,'language_server_fixture.exe');
  fs.copyFileSync(process.execPath,agy);fs.copyFileSync(process.execPath,languageServer);
  const script=path.join(root,'server.mjs'),parentScript=path.join(root,'parent.mjs');
  write(script,`import http from 'node:http';import fs from 'node:fs';
const [mode,log,ready]=process.argv.slice(2);const at=Date.now();
const server=http.createServer((req,res)=>{const method=req.url.split('/').at(-1);fs.appendFileSync(log,JSON.stringify({method,authorization:req.headers.authorization,csrf:req.headers['x-codeium-csrf-token']})+'\\n');
const answer=method==='GetUserStatus'?{userStatus:{userTier:{name:'Pro'}}}:{groups:[{buckets:['gemini-5h','gemini-weekly','3p-5h','3p-weekly'].map(bucketId=>({bucketId,remainingFraction:mode==='own'?0.2:0.99,resetTime:new Date(at+7200000).toISOString()}))}]};
res.writeHead(200,{'Content-Type':'application/json'});res.end(JSON.stringify(answer));});
server.listen(0,'127.0.0.1',()=>fs.writeFileSync(ready,String(server.address().port)));
process.on('message',m=>{if(m==='stop'){server.closeAllConnections();server.close(()=>process.exit(0));}});`);
  write(parentScript,`import {spawn} from 'node:child_process';
const [exe,script,log,ready]=process.argv.slice(2);
const child=spawn(exe,[script,'own',log,ready,'--csrf_token','fixture-win-csrf'],{stdio:'ignore',env:process.env});
const stop=()=>{if(child.exitCode===null)child.kill();};process.on('message',m=>{if(m==='stop')stop();});process.on('disconnect',stop);process.on('exit',stop);child.on('exit',()=>process.exit(0));`);
  const wrongLog=path.join(root,'wrong.jsonl'),wrongReady=path.join(root,'wrong.ready');const ownLog=path.join(root,'own.jsonl'),ownReady=path.join(root,'own.ready');
  const children=[];
  const start=(exe,args)=>{const child=spawn(exe,args,{cwd:root,env:box.env,stdio:['ignore','ignore','ignore','ipc']});const exited=new Promise(resolve=>child.once('close',resolve));child.on('error',()=>{});children.push({child,exited});return child;};
  try {
  start(agy,[script,'wrong',wrongLog,wrongReady,'--gemini-dir',wrongProfile]);
  await until(()=>fs.existsSync(wrongReady),'Wrong profile server did not start');
  start(agy,[parentScript,languageServer,script,ownLog,ownReady,'--gemini-dir',profile]);
  await until(()=>fs.existsSync(ownReady),'Own profile language server did not start');
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/limits';
  assert.equal((await call('POST',base+'/refresh',{})).status,200);
  const row=await until(async()=>{const data=(await call('GET',base)).json.data;return !data.refreshPending&&data.rows.find(r=>r.provider==='antigravity'&&r.rings.short?.used===0.8);},'Native Windows did not read its own ACP child server');
  assert.equal(row.plan,'Pro');assert.equal(fs.existsSync(wrongLog),false,'Another profile was contacted');
  const methods=fs.readFileSync(ownLog,'utf8').trim().split('\n').map(JSON.parse);assert.ok(methods.some(m=>m.method==='RetrieveUserQuotaSummary'));assert.ok(methods.some(m=>m.method==='GetUserStatus'));
  assert.ok(methods.every(m=>m.authorization===undefined&&m.csrf==='fixture-win-csrf'));
  } finally {
    for(const {child,exited} of children.reverse()){
      if(child.exitCode===null){if(child.connected)child.send('stop');else child.kill();}
      await exited;
    }
  }
});

test('an upgrade retains the old accepted reading only for the still-signed-in account',async t=>{
  const crypto=await import('node:crypto');
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const sign=(account)=>["e30",Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:account,chatgpt_user_id:'fixture-user'}})).toString('base64url'),"fixture"].join('.');
  const token=account=>JSON.stringify({tokens:{access_token:sign(account),account_id:account}});
  const auth=path.join(codex.root,'.codex','auth.json');write(auth,token('old-fixture'));
  const at=Date.now(),reset=at+7200000;
  const identity=crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:old-fixture/fixture-user').digest('hex').slice(0,16);
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':{identity,plan:'Plus',next:at+600000,checked:at,windows:[{id:'primary',used:0.82,read:at,source:'usage',minutes:300,resetsAt:reset}] }},holds:{}}));
  let listener=await codex.start();const base='kuvo/agents/api/kuvo/limits';
  const old=await until(async()=>{const reply=await request(listener,'GET',base);return reply.json.data.rows.find(r=>r.provider==='codex-cli'&&r.rings?.short?.used===0.82);},'The confirmed legacy reading should be visible before a maker refresh');
  assert.equal(old.rings.short.resetsAt,reset);assert.equal(codex.sent('initialize').length,0);
  await codex.stop();write(auth,token('new-fixture'));listener=await codex.start();
  const newer=await until(async()=>{const reply=await request(listener,'GET',base);return reply.json.data.rows.find(r=>r.provider==='codex-cli'&&r.id!==old.id);},'The newly signed-in account should replace the old account');
  assert.ok(!newer.windows?.some(w=>w.used===0.82));assert.ok(!newer.rings?.short);assert.equal(codex.sent('initialize').length,0);
});

test('Insights groups bot chats, overseen starts and nested subagents without expanding their transcripts',async t=>{
  const {computer}=await bench(t),box=await computer('Lineage',undefined,isolated);
  const at=Date.now()-1000,model={providerID:'claude-code',id:'claude-opus-4-6'};
  const look={color:'indigo',shape:'squircle',face:'calm'};
  write(path.join(box.home,'bots','bot_lead','bot.json'),JSON.stringify({id:'bot_lead',kuvo:1,name:'Lead',look}));
  write(path.join(box.home,'bots','bot_lead','session'),'ses_lead');
  const header=(id,extra={})=>{
    const folder=path.join(box.home,'agents','sessions',id);
    write(path.join(folder,'session.json'),JSON.stringify({id,title:'Title of '+id,model,projectID:'fixture',time:{created:at-2000,updated:at},location:{directory:box.home},...extra}));
    write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
    write(path.join(folder,'messages.json'),JSON.stringify([{id:'call-'+id,type:'assistant',time:{created:at-1000,completed:at},model,agent:'build',tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}]));
  };
  header('ses_lead');header('ses_lead_sub',{parentID:'ses_lead'});
  header('ses_task',{metadata:{kuvo:{startedBy:'ses_lead',by:{bot:'bot_lead',name:'Lead'}}}});
  header('ses_task_sub',{parentID:'ses_task'});header('ses_task_sub_sub',{parentID:'ses_task_sub'});
  header('ses_older',{metadata:{kuvo:{startedBy:'ses_task'}}});
  header('ses_seat',{metadata:{kuvo:{seat:{group:'grp_1',bot:'bot_lead'}}}});
  header('ses_alone');header('ses_other',{metadata:{kuvo:{by:{bot:'bot_other',name:'Other'}}}});
  const call=box.connect(await box.start().ready()),route='kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1';
  const read=async suffix=>{const answer=await call('GET',route+(suffix??''));assert.equal(answer.status,200,answer.text);return answer.json.data;};
  const all=await read(),bots=all.lists.find(l=>l.key==='bots').rows;
  assert.equal(all.totals.tokens,9*652);const lead=bots.find(r=>r.id==='bot_lead');assert.equal(lead.tokens,7*652);assert.equal(lead.name,'Lead');assert.equal(lead.note,'2 sessions');assert.deepEqual(lead.look,look);
  const children=Object.fromEntries(lead.sessions.map(r=>[r.id,{tokens:r.tokens,note:r.note}]));
  assert.deepEqual(children,{ses_task:{tokens:3*652,note:'2 subagents'},ses_lead:{tokens:2*652,note:'Own chat'},ses_older:{tokens:652,note:undefined},ses_seat:{tokens:652,note:'Own chat'}});
  assert.equal(bots.find(r=>r.id==='ses_alone').note,'No bot');assert.equal(bots.find(r=>r.id==='bot_other').tokens,652);
  const byBot=await read('&bot=bot_lead');assert.equal(byBot.totals.tokens,7*652);assert.deepEqual(byBot.lists.find(l=>l.key==='sessions').rows.map(r=>r.id).sort(),Object.keys(children).sort());
  const bySession=await read('&session=ses_task');assert.equal(bySession.totals.tokens,3*652);assert.deepEqual(bySession.lists.find(l=>l.key==='sessions').rows.map(r=>r.id).sort(),['ses_task','ses_task_sub','ses_task_sub_sub']);
});

test('cards and rail ignore legacy pace data, even after restart',async t=>{
  const crypto=await import('node:crypto');
  const codex=await scriptedCodex();t.after(()=>codex.close());
  const latest=Math.floor(Date.now()/300000)*300000,start=latest-30*60000,reset=start+3*3600000;
  const entries={},paces={};
  const seeds=[['default','Fast',0.6,[0.3,0.4,0.5,0.6],'usage'],['a1','Slow',0.33,[0.3,0.31,0.32,0.33],'usage'],['a2','Empty',1,[1],'usage']];
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},...seeds.slice(1).map(([id,label])=>({kind:'codex',id,label}))]));
  for(const [id,label,used,readings,source] of seeds){
    const maker='fixture-'+id,user='fixture-user',provider=id==='default'?'codex-cli':'codex-cli@'+id;
    const token=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:maker,chatgpt_user_id:user}})).toString('base64url'),'fixture'].join('.');
    const folder=id==='default'?path.join(codex.root,'.codex'):path.join(codex.home,'agents','codex','accounts',id);
    write(path.join(folder,'auth.json'),JSON.stringify({tokens:{access_token:token,account_id:maker}}));
    const identity=crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+maker+'/'+user).digest('hex').slice(0,16);
    entries[provider]={identity,plan:id==='default'?'Fast':'Plus',checked:latest,next:latest+600000,windows:[{id:'primary',used,read:latest,source,minutes:300,resetsAt:reset}]};
    paces[`codex#${identity}|||300`]={resetsAt:reset,samples:readings.map((used,i)=>({at:latest-(readings.length-1-i)*600000,used}))};
  }
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:entries,paces,holds:{}}));
  let listener=await codex.start();
  const sample=async()=>{
    const response=await request(listener,'GET','kuvo/agents/api/kuvo/limits');assert.equal(response.status,200,response.text);
    const data=response.json.data;const [fast,slow,empty]=['codex-cli','codex-cli@a1','codex-cli@a2'].map(id=>data.rows.find(r=>r.provider===id));
    assert.ok(fast&&slow&&empty);
    for (const row of [fast,slow]) {
      assert.equal(row.card.dot,undefined);
      assert.equal(row.card.tone,'calm');
      assert.equal(row.card.lines[0].words.at(-1).at,reset);
      assert.equal(row.card.insights?.length??0,0);
    }
    assert.equal(empty.card.dot,'danger');assert.deepEqual(unsaid(empty.card.lines[0].words),[{text:'Back at ',at:reset,as:'time',tone:'danger',strong:true}]);
    const rail=data.rail.find(r=>r.key==='codex');assert.equal(rail.count,3);assert.equal(rail.ring,fast.id);assert.deepEqual(rail.meter,{window:"primary",left:0.4,tone:"calm",freshUntil:latest+30*60000});assert.equal(rail.selected,empty.id);assert.equal(rail.summary,'2 of 3 fine');assert.equal(rail.dot,'danger');assert.deepEqual(rail.rows,[empty.id,fast.id,slow.id]);
    const meter=fast.usage.meters[0];assert.equal(meter.title,'5-hour');assert.equal(meter.readAt,latest);assert.equal(meter.share,0.6);assert.equal(meter.value,'60%');assert.equal(meter.resetsAt,reset);assert.ok(meter.freshForMs>0);
    return unsaid({cards:[fast.card,slow.card,empty.card],rail});
  };
  const before=await sample();await codex.stop();listener=await codex.start();assert.deepEqual(await sample(),before);assert.equal(codex.sent('initialize').length,0);
  // The legacy cache cannot establish whether a Turn reading came from a
  // shared Codex log or from its authenticated app-server. An actual turn
  // gives that account the selected card. The ring still follows the tightest available account.
  const session='ses_usage_verified_pace';
  codex.seed(session);
  const message='Use the fast account';
  codex.script(message,[['account/rateLimits/updated',{rateLimits:{primary:{usedPercent:61,windowDurationMins:300,resetsAt:reset/1000}}}]]);
  await codex.prompt(session,message);await codex.idles(session);
  const selected=async()=>{
    const data=(await request(listener,'GET','kuvo/agents/api/kuvo/limits')).json.data;
    const fast=data.rows.find(r=>r.provider==='codex-cli'),rail=data.rail.find(r=>r.key==='codex');
    return fast?.rings.short?.used===.61&&rail?.selected===fast.id&&rail.ring===fast.id;
  };
  await until(selected,'The authenticated turn did not select its own account');
  await codex.stop();listener=await codex.start();
  assert.ok(await selected(),'A verified turn kept its reading and selection across restart');
});

test('different provider window names for the same account do not create a second or stale ring (Rust correction)',async t=>{
  const crypto=await import('node:crypto');const codex=await scriptedCodex();t.after(()=>codex.close());
  const maker='same-fixture-account',user='same-fixture-user';
  const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:maker,chatgpt_user_id:user}})).toString('base64url'),'fixture'].join('.');
  const auth=JSON.stringify({tokens:{access_token:jwt,account_id:maker}});
  write(path.join(codex.root,'.codex','auth.json'),auth);
  write(path.join(codex.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'same',label:'Same plan'}]));
  write(path.join(codex.home,'agents','codex','accounts','same','auth.json'),auth);
  const identity=crypto.createHash('sha256').update('kuvo-code plan limits account v1\nchatgpt:'+maker+'/'+user).digest('hex').slice(0,16);
  const at=Date.now()-60000,reset=at+7200000;
  const entry=(id,used,read,resetsAt)=>({identity,plan:'Plus',checked:read,next:at+600000,windows:[{id,used,read,source:'usage',minutes:300,resetsAt}]});
  write(path.join(codex.home,'agents','limits.json'),JSON.stringify({accounts:{'codex-cli':entry('primary',0.17,at,reset),'codex-cli@same':entry('legacy-primary',0.99,at+1000,reset-3600000)},holds:{}}));
  const call=await codex.start();
  const view=async()=>{
    const response=await request(call,'GET','kuvo/agents/api/kuvo/limits');assert.equal(response.status,200,response.text);
    const rows=response.json.data.rows.filter(r=>r.service==='codex');assert.equal(rows.length,1);assert.equal(rows[0].boxes.length,2);
    assert.equal(rows[0].windows.length,1);assert.equal(rows[0].rings.short.used,0.17);assert.equal(rows[0].rings.short.resetsAt,reset);
  };
  await view();assert.equal(codex.sent('initialize').length,0);
});

test('Insights pages share the whole filtered snapshot, list its bots, and refuse invalid pages',async t=>{
  const {computer}=await bench(t),box=await computer('InsightPages',undefined,isolated);
  const at=Date.now()-1000,model={providerID:'claude-code',id:'claude-opus-4-6'};
  for(let i=0;i<51;i++){
    const id='ses_page_'+String(i).padStart(2,'0'),folder=path.join(box.home,'agents','sessions',id);
    write(path.join(folder,'session.json'),JSON.stringify({id,title:'Page '+i,model,projectID:'fixture',time:{created:at-1000,updated:at},location:{directory:box.home},metadata:{kuvo:{by:{bot:'bot_fixture',name:'Fixture bot'}}}}));
    write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
    write(path.join(folder,'messages.json'),JSON.stringify([{id:'call-'+id,type:'assistant',time:{created:at-1000,completed:at},model,agent:'build',tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}]));
  }
  const {sessionOf}=await import('./engine.mjs');box.engine.sessions.push(sessionOf({id:'ses_page_50',title:'Page 50',directory:box.home,updated:at}));
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/insights';
  assert.equal((await call('GET','kuvo/sessions/list')).status,200);
  const ready=await call('GET',base+'/summary?period=7&zone=UTC&refresh=1');assert.equal(ready.status,200,ready.text);assert.equal(ready.json.data.totals.tokens,51*652);
  const overview=await call('GET',base+'?period=7&zone=UTC');assert.equal(overview.status,200,overview.text);assert.equal(overview.json.data.totals.sessions,51);assert.deepEqual(overview.json.data.bots,[{key:'bot_fixture',name:'Fixture bot'}]);
  const first=await call('GET',base+'/sessions?period=7&zone=UTC&bot=bot_fixture');assert.equal(first.status,200,first.text);assert.equal(first.json.data.sessions.length,50);assert.equal(first.json.data.next,50);assert.ok(first.json.data.sessions.every(row=>row.tokenShare===1/51));
  const second=await call('GET',base+'/sessions?period=7&zone=UTC&bot=bot_fixture&offset=50');assert.equal(second.status,200,second.text);assert.equal(second.json.data.sessions.length,1);assert.equal(second.json.data.next,null);assert.equal(second.json.data.sessions[0].tokenShare,1/51);
  const detail=await call('GET',base+'/sessions/ses_page_50?period=7&zone=UTC');assert.equal(detail.status,200,detail.text);assert.equal(detail.json.data.calls.length,1);assert.equal(detail.json.data.calls[0].tokenCount,152);assert.equal(detail.json.data.next,null);
  await until(async()=>{const answer=await call('GET',base+'/sessions/ses_page_50?period=7&zone=UTC');return answer.json?.data?.destination?.status==='available';},'The known session owner did not become available');
  const none=await call('GET',base+'/sessions/ses_missing?period=7&zone=UTC');assert.equal(none.status,200,none.text);assert.deepEqual(none.json.data.destination,{status:'unavailable'});
  for(const [route,message] of [[base+'/summary?period=365','Choose a 1, 7, 30 or 90 day period.'],[base+'/sessions?offset=-1','Choose a 7, 30, 90 or 365 day period and a valid page.'],[base+'?period=11','Choose a 7, 30, 90 or 365 day period and a valid page.']]){
    const answer=await call('GET',route);assert.equal(answer.status,400,answer.text);assert.equal(answer.json.message,message);
  }
});

test('Insights keeps every unowned session beyond the former ranked-list cap',async t=>{
  const fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t),box=await computer('InsightUnowned',undefined,isolated);
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});
  const db=new DatabaseSync(path.join(folder,'opencode.db'));
  db.exec('CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT);CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT)');
  const at=Date.now()-1000,body=JSON.stringify({time:{completed:at},model:{providerID:'claude',id:'claude-opus-4-6'},tokens:{input:100,output:50,cache:{read:500,write:2}}});
  const header=db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)'),message=db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)');
  db.exec('BEGIN');for(let i=0;i<201;i++){const id='loose-'+i;header.run(id,'Loose '+i,null,'{}');message.run('call-'+i,id,'assistant',at,at,body);}db.exec('COMMIT');db.close();
  const call=box.connect(await box.start().ready());const answer=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');assert.equal(answer.status,200,answer.text);
  const summary=answer.json.data,rows=summary.lists.find(list=>list.key==='bots').rows;
  assert.equal(rows.length,201);assert.equal(new Set(rows.map(row=>row.id)).size,201);assert.ok(rows.every(row=>row.note==='No bot'));
  assert.equal(rows.reduce((sum,row)=>sum+row.tokens,0),summary.totals.tokens);assert.equal(summary.totals.tokens,201*652);
});

test('Insights lists only completed skill use from compact portable and engine records',async t=>{
  const fs=await import('node:fs'),{DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t),box=await computer('InsightSkills',undefined,isolated),at=Date.now()-1000;
  const model={providerID:'claude-code',id:'claude-opus-4-6'},tokens={input:100,output:50,cache:{read:500,write:2}};
  const tool=(name,input,status='completed')=>({type:'tool',id:name,name,state:{status,input,content:[]}});
  const content=[tool('Skill',{skill:'research'}),tool('Read',{filePath:'.agents/skills/fixture/SKILL.md'}),tool('read_file',{path:'C:\\scratch\\skills\\fixture\\SKILL.md'}),tool('Skill',{name:'ignored'},'running'),tool('Read',{path:'not-a-skill.md'})];
  const id='ses_skill_portable',portable=path.join(box.home,'agents','sessions',id);
  write(path.join(portable,'session.json'),JSON.stringify({id,title:'Portable skills',model,projectID:'fixture',time:{created:at-1000,updated:at},location:{directory:box.home}}));
  write(path.join(portable,'agent.json'),JSON.stringify({threads:{}}));
  write(path.join(portable,'messages.json'),JSON.stringify([{id:'call-portable',type:'assistant',time:{created:at-1000,completed:at},model,agent:'build',tokens,content}]));
  const folder=path.join(box.home,'data','opencode');fs.mkdirSync(folder,{recursive:true});const db=new DatabaseSync(path.join(folder,'opencode.db'));
  db.exec('CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT);CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT);CREATE TABLE session(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT);CREATE TABLE message(id TEXT PRIMARY KEY,session_id TEXT,time_created INTEGER,time_updated INTEGER,data TEXT);CREATE TABLE part(message_id TEXT,data TEXT)');
  db.prepare('INSERT INTO session_v2 VALUES(?,?,?,?)').run('ses_skill_v2','V2',null,'{}');
  db.prepare('INSERT INTO session VALUES(?,?,?,?)').run('ses_skill_v1','V1',null,'{}');
  const engine={model:{providerID:'claude',id:model.id},time:{completed:at},tokens};
  db.prepare('INSERT INTO session_message VALUES(?,?,?,?,?,?)').run('call-v2','ses_skill_v2','assistant',at,at,JSON.stringify({...engine,content}));
  db.prepare('INSERT INTO message VALUES(?,?,?,?,?)').run('call-v1','ses_skill_v1',at,at,JSON.stringify({...engine,role:'assistant'}));
  for(const part of content)db.prepare('INSERT INTO part VALUES(?,?)').run('call-v1',JSON.stringify(part));db.close();
  const call=box.connect(await box.start().ready()),base='kuvo/agents/api/kuvo/insights';
  assert.equal((await call('GET',base+'/summary?period=7&zone=UTC&refresh=1')).json.data.totals.tokens,3*652);
  for(const id of ['ses_skill_portable','ses_skill_v1','ses_skill_v2']){
    const answer=await call('GET',base+'/sessions/'+id+'?period=7&zone=UTC');assert.equal(answer.status,200,answer.text);assert.equal(answer.json.data.calls.length,1);assert.deepEqual(answer.json.data.calls[0].skills,['fixture','research']);
  }
  const overview=await call('GET',base+'?period=7&zone=UTC');const skills=overview.json.data.breakdowns.skill;assert.deepEqual(skills.map(row=>row.name).sort(),['fixture','research']);assert.ok(skills.every(row=>row.processed===3*652));
});

test('the shared Claude corpus prices canonical replies, advisor calls and fast usage without counting replays',async t=>{
  const fs=await import('node:fs');
  const fixture=name=>new URL('../../box/test/fixtures/usage/'+name,import.meta.url);
  const expected=JSON.parse(fs.readFileSync(fixture('claude-expected.json'),'utf8'));
  const today=Math.floor(Date.now()/86400000)*86400000;
  const shift=today-86400000-Date.parse('2026-11-12T00:00:00Z');
  const shiftDay=day=>new Date(Date.parse(day+'T00:00:00Z')+shift).toISOString().slice(0,10);
  const {computer}=await bench(t);
  const box=await computer('ClaudeCorpus',undefined,isolated);
  const home=path.join(box.home,'agents','claude','accounts','work');
  write(path.join(box.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'claude',id:'work',label:'Work'}]));
  const prices=path.join(box.home,'agents','usage','pricing');
  for(const [from,to] of [['pricing-litellm.json','litellm.json'],['pricing-models-dev.json','models_dev.json'],['pricing-supplement.json','supplement.json']])write(path.join(prices,to),fs.readFileSync(fixture(from)));
  for(const name of expected.files){
    const shifted=fs.readFileSync(fixture(name),'utf8').trimEnd().split('\n').map(line=>{
      let row;try{row=JSON.parse(line);}catch{return line;}
      if(typeof row.timestamp==='string'){
        const original=row.timestamp;
        // Keep the corpus's offset/fractional/zone-less timestamp forms, but
        // move its pre-cutoff reply outside the actual 31-day route window.
        const day=original.slice(0,10);
        const date=day<'2026-11-01'?new Date(today-31*86400000).toISOString().slice(0,10):shiftDay(day);
        row.timestamp=date+original.slice(10);
      }
      return JSON.stringify(row);
    });
    write(path.join(home,...name.split('/').slice(1)),shifted.join('\n')+'\n');
  }
  const call=box.connect(await box.start().ready());
  const base='kuvo/agents/api/kuvo/usage';
  assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  const row=await until(async()=>{
    const answer=await call('GET',base+'?zone=UTC');assert.equal(answer.status,200,answer.text);
    const row=answer.json.data.rows.find(r=>r.provider==='claude-code@work');
    return row?.days.some(d=>d.models.length)&&row;
  },'The Claude usage corpus was not indexed');
  assert.equal(row.label,'Work');
  assert.equal(row.identity,undefined);
  assert.deepEqual(row.days.map(({date,tokens,models})=>({date,tokens,models:models.map(({model,tokens})=>({model,tokens}))})),expected.days.map(({date,tokens,models})=>({date:shiftDay(date),tokens,models:models.map(({model,tokens})=>({model,tokens}))})));
  assert.deepEqual(Object.fromEntries(row.days.filter(d=>d.unknown).map(d=>[d.date,d.unknown])),Object.fromEntries(Object.entries(expected.unknown).map(([date,models])=>[shiftDay(date),models])));
  // The original scanner fixture used only its three small catalogs. The
  // resident merges them with its bundled catalog, whose exact Sonnet rate
  // wins over the fixture's fuzzy OpenRouter rate on both boxes.
  const costs=expected.days.map((d,i)=>d.models.map(m=>m.model==='claude-sonnet-5'?(i===0?0.018:0.00825):m.cost));
  assert.deepEqual(row.days.map(d=>d.models.map(m=>m.cost)),costs);
  assert.deepEqual(row.days.map(d=>d.cost),costs.map(day=>day.reduce((total,cost)=>total+cost,0)));
});

test('a Claude account keeps complete appended usage, replaces shorter logs and drops removed accounts',async t=>{
  const fs=await import('node:fs');
  const {computer}=await bench(t);
  const box=await computer('ClaudeUsageGrowth',undefined,isolated);
  const accounts=path.join(box.home,'agents','accounts.json');
  write(accounts,JSON.stringify([{formatVersion:1},{kind:'claude',id:'work',label:'Work'}]));
  const log=path.join(box.home,'agents','claude','accounts','work','projects','p','s.jsonl');
  const today=Math.floor(Date.now()/86400000)*86400000;
  const reply=(id,tokens,at=today-86400000+3600000)=>JSON.stringify({type:'assistant',timestamp:new Date(at).toISOString(),sessionId:'s',version:'2.1.300',requestId:'req_'+id,message:{id:'msg_'+id,model:'claude-opus-4-5',role:'assistant',usage:{input_tokens:tokens,output_tokens:0}}})+'\n';
  write(log,reply('one',1000)+reply('in',1,today-30*86400000+3600000)+reply('out',10,today-31*86400000+3600000));
  let resident=box.start(),call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/usage';
  const read=async()=>{
    const answer=await call('GET',base+'?zone=UTC');assert.equal(answer.status,200,answer.text);
    return answer.json.data.rows.find(r=>r.provider==='claude-code@work');
  };
  const refresh=async()=>{const answer=await call('POST',base+'/refresh?zone=UTC',{});assert.equal(answer.status,200,answer.text);};
  const settle=async tokens=>until(async()=>{const row=await read();return row?.days[0]?.tokens===tokens&&row;},'Claude usage did not settle to '+tokens);
  await refresh();
  const initial=await settle(1000);
  assert.deepEqual(initial.days.map(d=>[d.date,d.tokens]),[[new Date(today-86400000).toISOString().slice(0,10),1000],[new Date(today-30*86400000).toISOString().slice(0,10),1]]);
  const partial=reply('three',7);
  fs.appendFileSync(log,reply('two',500)+partial.slice(0,40));await refresh();await settle(1500);
  fs.appendFileSync(log,partial.slice(40));await refresh();const grown=await settle(1507);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());
  assert.deepEqual((await settle(1507)).days,grown.days);
  write(log,reply('replacement',42));await refresh();const replaced=await settle(42);
  assert.equal(replaced.days.length,1);
  const removed=await call('DELETE','kuvo/agents/api/kuvo/accounts/claude-code%40work');
  assert.equal(removed.status,200,removed.text);
  await refresh();await until(async()=>!(await read()),'A removed account still appears in usage');
});

test('the shared Codex corpus keeps running-total deltas, forks, tiers and unknown model estimates',async t=>{
  const fs=await import('node:fs');
  const fixture=name=>new URL('../../box/test/fixtures/usage/'+name,import.meta.url);
  const expected=JSON.parse(fs.readFileSync(fixture('codex-expected.json'),'utf8'));
  const today=Math.floor(Date.now()/86400000)*86400000;
  const shift=today-86400000-Date.parse('2026-11-12T00:00:00Z');
  const dayOf=day=>new Date(day==='2026-10-02'?today-8*86400000:Date.parse(day+'T00:00:00Z')+shift).toISOString().slice(0,10);
  const {computer}=await bench(t);
  const box=await computer('CodexCorpus',undefined,isolated);
  const prices=path.join(box.home,'agents','usage','pricing');
  for(const [from,to] of [['pricing-codex-litellm.json','litellm.json'],['pricing-codex-models-dev.json','models_dev.json'],['pricing-codex-supplement.json','supplement.json']]){
    const data=JSON.parse(fs.readFileSync(fixture(from),'utf8'));
    if(to==='supplement.json')data.updated_at=new Date(today+86400000).toISOString();
    write(path.join(prices,to),JSON.stringify(data));
  }
  for(const name of expected.files){
    // Preserve the original JSONL byte shapes (including whitespace and
    // broken lines), changing only the timestamps in the fixture.
    const shifted=fs.readFileSync(fixture(name),'utf8').trimEnd().split('\n').map(line=>line
      .replace(/("timestamp"\s*:\s*")(\d{4}-\d{2}-\d{2})/g,(_,prefix,day)=>prefix+dayOf(day))
      .replace(/("started_at"\s*:\s*)(\d+)/g,(_,prefix,seconds)=>prefix+(Number(seconds)+shift/1000)));
    const parts=name.split('/').slice(1),file=parts.at(-1);
    const original=file.match(/rollout-(\d{4}-\d{2}-\d{2})/)[1];
    const day=dayOf(original);
    const shiftedFile=file.replace(original,day);
    const dest=parts[0]==='sessions'?['sessions',...day.split('-'),shiftedFile]:['archived_sessions',shiftedFile];
    write(path.join(box.env.CODEX_HOME,...dest),shifted.join('\n')+'\n');
  }
  let resident=box.start(),call=box.connect(await resident.ready());
  const base='kuvo/agents/api/kuvo/usage';
  assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  const read=async()=>{
    const result=await call('GET',base+'?zone=UTC');assert.equal(result.status,200,result.text);return result.json.data;
  };
  const first=await until(async()=>{const data=await read();return data.totals.codex?.some(d=>d.models.length)&&data;},'Codex native usage corpus did not arrive');
  const shape=days=>days.map(({date,tokens,models})=>({date,tokens,models:models.map(({model,tokens})=>({model,tokens}))}));
  const check=(days,want)=>{
    assert.deepEqual(shape(days),shape(want.days.map(d=>({...d,date:dayOf(d.date)}))));
    for(const field of ['unknown','fallback'])assert.deepEqual(Object.fromEntries(days.filter(d=>d[field]).map(d=>[d.date,d[field]])),Object.fromEntries(Object.entries(want[field]).map(([date,models])=>[dayOf(date),models])));
    // The archive was moved inside the display window. After the original
    // Oct 6 price change auto-review is free; all other terms stay exact.
    const costs=want.days.map(d=>d.models.map(m=>d.date==='2026-10-02'&&m.model==='codex-auto-review'&&dayOf(d.date)>='2026-10-06'?0:m.cost));
    assert.deepEqual(days.map(d=>d.models.map(m=>m.cost)),costs);
    assert.deepEqual(days.map(d=>d.cost),costs.map(day=>day.reduce((total,cost)=>total+cost,0)));
  };
  check(first.totals.codex,expected.plain);
  assert.ok(first.pricing.codex.choices.includes(expected.fallback.model));
  const chosen=await call('PUT',base+'/pricing?zone=UTC',{codex:{fallback:expected.fallback.model}});
  assert.equal(chosen.status,200,chosen.text);
  check(chosen.json.data.totals.codex,expected.fallback);
  const denied=await call('PUT',base+'/pricing?zone=UTC',{codex:{fallback:'gpt-nope'}});
  assert.equal(denied.status,400,denied.text);
  await resident.stop();
  // A previous Rust checkpoint might contain the rejected record. An old
  // parser generation must replace its derived rows, not skip an unchanged
  // file. Removing one priced row models stale derived data without editing
  // the underlying provider log.
  const {DatabaseSync}=await import('node:sqlite');
  const kept=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));
  try{
    const source=kept.prepare("SELECT source FROM native_file WHERE kind='codex' ORDER BY source LIMIT 1").get().source;
    kept.prepare("UPDATE native_file SET cursor=json_remove(cursor,'$.codex_format') WHERE source=?").run(source);
    kept.prepare('DELETE FROM native_price WHERE source=?').run(source);
  }finally{kept.close();}
  resident=box.start();call=box.connect(await resident.ready());
  const saved=await until(async()=>{const data=await read();return data.pricing.codex.fallback===expected.fallback.model&&JSON.stringify(data.totals.codex?.map(d=>d.tokens))===JSON.stringify(expected.fallback.days.map(d=>d.tokens))&&data;},'The fallback and its usage did not survive restart');
  check(saved.totals.codex,expected.fallback);
  const cleared=await call('PUT',base+'/pricing?zone=UTC',{codex:{fallback:null}});
  assert.equal(cleared.status,200,cleared.text);
  check(cleared.json.data.totals.codex,expected.plain);
});

test('one signed-in account adds distinct computers’ logs but never counts the same physical folder twice',{timeout:120000},async t=>{
  const {computer,leases}=await bench(t);
  const studio=await computer('AccountStudio',undefined,isolated);
  const lab=await computer('AccountLab',undefined,isolated);
  const duplicate=await computer('AccountLabCopy',undefined,folder=>({...isolated(folder),CODEX_HOME:lab.env.CODEX_HOME}));
  const now=Date.now()-60000,reset=Math.floor(now/1000)+7200;
  const seed=(home,id,tokens,account='fixture-history-user')=>{
    const jwt=['e30',Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:account,chatgpt_user_id:account+'-person'}})).toString('base64url'),'fixture'].join('.');
    write(path.join(home,'auth.json'),JSON.stringify({tokens:{access_token:jwt,account_id:account}}));
    const at=new Date(now).toISOString();
    write(path.join(home,'sessions','rollout-'+id+'.jsonl'),[
      {type:'session_meta',timestamp:at,payload:{id}},
      {type:'turn_context',payload:{model:'gpt-5'}},
      {type:'event_msg',timestamp:at,payload:{type:'token_count',info:{last_token_usage:{input_tokens:tokens,output_tokens:0,total_tokens:tokens}},rate_limits:{primary:{used_percent:20,window_minutes:300,resets_at:reset}}}}
    ].map(JSON.stringify).join('\n')+'\n');
  };
  seed(studio.env.CODEX_HOME,'studio',1000);seed(lab.env.CODEX_HOME,'lab',300);
  write(path.join(lab.home,'agents','accounts.json'),JSON.stringify([{formatVersion:1},{kind:'codex',id:'home',label:'Home'}]));
  seed(path.join(lab.home,'agents','codex','accounts','home'),'other',7,'fixture-other-user');
  const main=studio.connect(await studio.start().ready());
  const setup=await main('GET','kuvo/setup');
  const join=async box=>{
    const invite=await main('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
    assert.equal(invite.status,201,invite.text);
    await until(()=>leases.leaseFor(setup.json.setup),'Studio did not claim the setup lease');
    const result=await box.join(invite.json.code);assert.equal(result.code,0,result.log);
    return box.connect(await box.start().ready());
  };
  const other=await join(lab),copy=await join(duplicate);
  const base='kuvo/agents/api/kuvo/usage';
  const limits='kuvo/agents/api/kuvo/limits';
  for(const call of [main,other,copy]){
    const answer=await call('GET',limits);assert.equal(answer.status,200,answer.text);
    assert.equal((await call('POST',base+'/refresh?zone=UTC',{})).status,200);
  }
  const read=async call=>{
    const response=await call('GET',base+'?zone=UTC');assert.equal(response.status,200,response.text);
    return response.json.data;
  };
  for(const call of [main,other,copy]){
    const data=await until(async()=>{
      const data=await read(call);
      return data.rows.find(r=>r.service==='codex'&&r.identity&&r.boxes.length===3)&&data.rows.find(r=>r.provider==='codex-cli@home'&&r.identity&&r.days[0]?.tokens===7)&&data;
    },'The shared Codex account did not converge',30000,250);
    const rows=data.rows.filter(r=>r.service==='codex'&&r.days.length>0);
    assert.equal(rows.length,2);
    const shared=rows.find(r=>r.boxes.length===3);
    const separate=rows.find(r=>r.provider==='codex-cli@home');
    assert.notEqual(shared.identity,separate.identity);
    assert.equal(shared.days[0].tokens,1300);
    assert.equal(shared.boxes.filter(b=>b.same).length,1);
    assert.equal(shared.boxes.filter(b=>b.here).length,1);
    assert.equal(separate.days[0].tokens,7);
    assert.equal(data.totals.codex[0].tokens,1307);
  }
  // The second computer reads a model the price catalog has never named.
  // Choosing a fallback on the first must price that computer's own counts,
  // while the relayed copy still contributes just once.
  const at=new Date(now).toISOString(),unknown='fixture-future-peer-model';
  write(path.join(lab.env.CODEX_HOME,'sessions','rollout-future-peer.jsonl'),[
    {type:'session_meta',timestamp:at,payload:{id:'future-peer'}},
    {type:'turn_context',payload:{model:unknown}},
    {type:'event_msg',timestamp:at,payload:{type:'token_count',info:{last_token_usage:{input_tokens:125,output_tokens:0,total_tokens:125}}}}
  ].map(JSON.stringify).join('\n')+'\n');
  await other('POST',base+'/refresh?zone=UTC',{});
  const seen=await until(async()=>{const view=await read(main);return view.totals.codex.some(day=>day.unknown?.includes(unknown))&&view;},'Unknown peer model not relayed',30000,100);
  const fallback=seen.pricing.codex.choices[0];assert.ok(fallback);
  assert.equal((await main('PUT',base+'/pricing?zone=UTC',{codex:{fallback}})).status,200);
  for(const call of [main,other,copy]){let last;await until(async()=>{const view=await read(call);const shared=view.rows.find(r=>r.service==='codex'&&r.boxes.length===3);last={pricing:view.pricing.codex,shared};return view.pricing.codex.fallback===fallback&&shared?.days.some(d=>d.tokens===1425&&d.fallback?.includes(fallback)&&d.unknown?.includes(unknown));},()=> 'Peer fallback choice or estimate did not converge '+JSON.stringify(last),30000,100);}
});

test('a large portable backfill counts every call and keeps its completed checkpoints after restart',{timeout:120000},async t=>{
  const fs=await import('node:fs');
  const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);
  const box=await computer('Backfill',undefined,isolated);
  const now=Date.now()-2000;
  const block='X'.repeat(1024*1024);
  const providers=['claude-code','codex','antigravity','grok','cursor'];
  for(const [n,providerID] of providers.entries()){
    const id='ses_batch_'+n,folder=path.join(box.home,'agents','sessions',id),model={providerID,id:'fixture-model'};
    write(path.join(folder,'session.json'),JSON.stringify({id,title:'Batch '+n,model,agent:'build',projectID:'fixture',time:{created:now-1000,updated:now},location:{directory:box.home}}));
    write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
    const handle=fs.openSync(path.join(folder,'messages.json'),'w');
    try{
      const message={id:'call_'+n,type:'assistant',time:{created:now-1000,completed:now},model,agent:'build',tokens:{input:n+10,output:1},content:[]};
      fs.writeSync(handle,'['+JSON.stringify(message).slice(0,-1)+',"unused":"');
      for(let i=0;i<12;i++)fs.writeSync(handle,block);
      fs.writeSync(handle,'"}]');
    }finally{fs.closeSync(handle);}
  }
  let resident=box.start(),call=box.connect(await resident.ready());
  const summary='kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1';
  const read=async()=>{const response=await call('GET',summary,undefined,{},60000);assert.equal(response.status,200,response.text);return response.json.data;};
  const checkpoint=()=>{const db=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});try{db.exec('PRAGMA busy_timeout=5000');return db.prepare("SELECT key,body FROM state WHERE key LIKE 'scan/%transcript-v1/ses_batch_%' ORDER BY key").all();}finally{db.close();}};
  const result=await read();assert.equal(result.totals.tokens,50); // Cursor reports context size, not API tokens.
  const overview=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');assert.equal(overview.status,200,overview.text);assert.equal(overview.json.data.totals.calls,5);
  const before=checkpoint();assert.equal(before.length,5);
  await resident.stop();resident=box.start();call=box.connect(await resident.ready());
  const after=await read();assert.deepEqual(after.totals,result.totals);
  assert.deepEqual(checkpoint(),before,'Completed backfill checkpoints must not change on an unchanged restart');
  // The previous projection dropped every bucket when a cache field was
  // absent. An unchanged source must be repaired once on upgrade.
  await resident.stop();
  const old=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));
  try{
    old.prepare("UPDATE event SET tokens=NULL,input=NULL,cache_read=NULL,cache_write=NULL,output=NULL,processed=NULL,cost=NULL,partial=1,body=json_remove(body,'$.tokens') WHERE session='ses_batch_0'").run();
    old.prepare("UPDATE state SET body=json_set(body,'$.header','previous-projection') WHERE key='scan/rust-transcript-v1/ses_batch_0'").run();
  }finally{old.close();}
  resident=box.start();call=box.connect(await resident.ready());
  assert.deepEqual((await read()).totals,result.totals);
});

test('portable usage retains each known token bucket without pricing an incomplete call',async t=>{
  const {computer}=await bench(t);
  const box=await computer('PartialBuckets',undefined,isolated);
  const now=Date.now()-2000,id='ses_partial_buckets',model={providerID:'claude-code',id:'claude-opus-4-6'},folder=path.join(box.home,'agents','sessions',id);
  write(path.join(folder,'session.json'),JSON.stringify({id,title:'Partial buckets',model,agent:'build',projectID:'fixture',time:{created:now-1000,updated:now},location:{directory:box.home}}));
  write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
  const entries=[{input:10,output:1},{input:'20.0',output:'2',reasoning:'3',cache:{read:'7',write:'1'}},{input:-1,output:4.5,cache:{read:'2',write:null}}];
  write(path.join(folder,'messages.json'),JSON.stringify(entries.map((tokens,i)=>({id:'call_'+i,type:'assistant',time:{created:now-500,completed:now},model,agent:'build',tokens,content:[]}))));
  const call=box.connect(await box.start().ready());
  const summary=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');assert.equal(summary.status,200,summary.text);
  const overview=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');assert.equal(overview.status,200,overview.text);
  assert.equal(overview.json.data.totals.calls,3);
  assert.equal(overview.json.data.totals.tokens,37);
  assert.equal(overview.json.data.totals.processed,46);
  assert.equal(summary.json.data.totals.tokens,46);
  assert.equal(summary.json.data.totals.cacheRate,9/40);
  const detail=await call('GET','kuvo/agents/api/kuvo/insights/sessions/'+id+'?period=7&zone=UTC');assert.equal(detail.status,200,detail.text);
  for(const item of detail.json.data.calls)assert.equal(item.partial,undefined,'A body with token buckets leaves the explicit absence flag unset');
  const {DatabaseSync}=await import('node:sqlite');
  const index=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'),{readOnly:true});
  try{
    index.exec('PRAGMA busy_timeout=5000');
    const records=index.prepare("SELECT json_extract(body,'$.call') AS call,cost,partial,input,output,cache_read FROM event WHERE session=? ORDER BY call").all(id);
    assert.deepEqual(records.map(({call,partial,input,output,cache_read})=>({call,partial,input,output,cache_read})),[
      {call:'call_0',partial:1,input:10,output:1,cache_read:null},{call:'call_1',partial:0,input:20,output:5,cache_read:7},{call:'call_2',partial:1,input:null,output:null,cache_read:2}
    ]);
    assert.equal(records[0].cost,null);assert.ok(records[1].cost>0);assert.equal(records[2].cost,null);
  }finally{index.close();}
});

test('Insights daily totals follow the viewer’s civil day rather than the computer’s zone',async t=>{
  const {computer}=await bench(t);const box=await computer('ViewerDays',undefined,isolated);
  const midnight=Math.floor((Date.now()-86400000)/86400000)*86400000;
  const id='ses_viewer_days',folder=path.join(box.home,'agents','sessions',id),model={providerID:'claude-code',id:'claude-opus-4-6'};
  write(path.join(folder,'session.json'),JSON.stringify({id,title:'Viewer days',model,agent:'build',projectID:'fixture',time:{created:midnight-1000,updated:midnight},location:{directory:box.home}}));
  write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
  write(path.join(folder,'messages.json'),JSON.stringify([midnight-1,midnight].map((at,i)=>({id:'call_'+i,type:'assistant',time:{created:at-100,completed:at},model,agent:'build',tokens:{input:100,output:50,cache:{read:500,write:2}},content:[]}))));
  const call=box.connect(await box.start().ready());
  // Only the summary route's refresh parameter waits for a count. The overview
  // reads the index as it stands, including during the initial catch-up.
  const counted=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');
  assert.equal(counted.status,200,counted.text);assert.equal(counted.json.data.totals.tokens,1304,counted.text);
  const read=async zone=>{const response=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone='+encodeURIComponent(zone));assert.equal(response.status,200,response.text);return response.json.data;};
  const utc=await read('UTC'),nepal=await read('Asia/Kathmandu');
  const contributing=data=>data.daily.filter(day=>day.tokens>0).map(day=>day.tokens);
  assert.deepEqual(contributing(utc),[152,152],JSON.stringify({midnight,utc:utc.daily,totals:utc.totals,coverage:utc.coverage}));assert.deepEqual(contributing(nepal),[304],JSON.stringify({midnight,nepal:nepal.daily,totals:nepal.totals,coverage:nepal.coverage}));
  assert.deepEqual(utc.totals,nepal.totals);
});

test('Insights names at most three distinct standout sessions for cost, cache and subagents',async t=>{
  const fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);const box=await computer('Standouts',undefined,isolated);
  const folder=path.join(box.home,'data','opencode'),at=Date.now()-1000;
  fs.mkdirSync(folder,{recursive:true});const db=new DatabaseSync(path.join(folder,'opencode.db'));
  try{
    db.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)');
    for(const [name,calls,cached,parent] of [['costly',6,500,null],['cold',3,0,null],['fanout',1,500,null],['sub1',1,500,'fanout'],['sub2',1,500,'fanout'],['sub3',1,500,'fanout'],['quiet',2,500,null],['plain',2,500,null]]){
      const id='ses_'+name,model=['costly','cold'].includes(name)?'claude-opus-4-6':'claude-sonnet-4-6';
      db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run(id,name,parent&&'ses_'+parent,'{}');
      for(let i=0;i<calls;i++)db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run(id+'-'+i,id,'assistant',at,at,JSON.stringify({time:{completed:at},model:{providerID:'opencode-go',id:model},tokens:{input:100,output:50,cache:{read:cached,write:2}},cost:0.001}));
    }
  }finally{db.close();}
  const call=box.connect(await box.start().ready());
  const read=async suffix=>{const response=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1'+suffix);assert.equal(response.status,200,response.text);return response.json.data;};
  const all=await read('');
  assert.deepEqual(all.standouts.map(({id,reason,kind})=>({id,reason,kind})),[{id:'ses_costly',reason:'Highest cost',kind:'cost'},{id:'ses_cold',reason:'Low cache',kind:'cache'},{id:'ses_fanout',reason:'3 subagents',kind:'subagents'}]);
  assert.deepEqual((await read('&model=opus-4.6')).standouts,[]);
});

test('Insights uses cached input over all input at every ranked level, and keeps an unknown rate null',async t=>{
  const {computer}=await bench(t);const box=await computer('CacheRates',undefined,isolated);
  const at=Date.now()-1000;
  for(const [name,providerID,modelId,cached] of [['warm','claude-code','claude-opus-4-6',900],['cold','codex-cli','gpt-5.5',0],['unknown','claude-code','claude-opus-4-6',null]]){
    const id='ses_'+name,folder=path.join(box.home,'agents','sessions',id),model={providerID,id:modelId};
    write(path.join(folder,'session.json'),JSON.stringify({id,title:name,model,agent:'build',projectID:'fixture',time:{created:at-1000,updated:at},location:{directory:box.home}}));
    write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
    write(path.join(folder,'messages.json'),JSON.stringify([{id:'call_'+name,type:'assistant',time:{created:at-500,completed:at},model,agent:'build',...(cached===null?{}:{tokens:{input:100,output:50,cache:{read:cached,write:2}}}),content:[]}]));
  }
  const call=box.connect(await box.start().ready());
  const read=async suffix=>{const response=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1'+suffix);assert.equal(response.status,200,response.text);return response.json.data;};
  const summary=await read(''),rows=key=>summary.lists.find(list=>list.key===key).rows;
  assert.equal(summary.totals.cacheRate,900/1104);
  assert.equal(rows('providers').find(row=>row.id==='claude').cacheRate,900/1002);
  assert.equal(rows('providers').find(row=>row.id==='codex').cacheRate,0);
  assert.equal(rows('models').find(row=>row.id==='opus-4.6').cacheRate,900/1002);
  const cold=rows('bots').find(row=>row.id==='ses_cold'),warm=rows('bots').find(row=>row.id==='ses_warm');
  assert.equal(cold.cacheRate,0);assert.equal(cold.lowCache,true);assert.equal(warm.lowCache,undefined);
  assert.equal(rows('computers').length,1);assert.equal(rows('computers')[0].cacheRate,summary.totals.cacheRate);
  assert.equal((await read('&session=ses_unknown')).totals.cacheRate,null);
});

test('engine usage keeps known partial buckets and the maker’s reported total without inventing missing counts',async t=>{
  const fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);const box=await computer('PartialEngine',undefined,isolated);
  const folder=path.join(box.home,'data','opencode'),at=Date.now()-1000;fs.mkdirSync(folder,{recursive:true});
  const source=new DatabaseSync(path.join(folder,'opencode.db'));
  try{
    source.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)');
    source.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run('ses_engine_partial','Partial engine',null,'{}');
    source.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run('first','ses_engine_partial','assistant',at,at,JSON.stringify({time:{completed:at},model:{providerID:'openai',id:'gpt-5.5'},tokens:{input:'10',output:'2',reasoning:3,total:100}}));
  }finally{source.close();}
  let resident=box.start(),call=box.connect(await resident.ready());
  const summary=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');assert.equal(summary.status,200,summary.text);
  const overview=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');assert.equal(overview.status,200,overview.text);
  assert.equal(overview.json.data.totals.tokens,15);assert.equal(overview.json.data.totals.processed,100);assert.equal(overview.json.data.totals.cost,null);
  assert.equal(summary.json.data.totals.tokens,100);
  const detail=await call('GET','kuvo/agents/api/kuvo/insights/sessions/ses_engine_partial?period=7&zone=UTC');assert.equal(detail.status,200,detail.text);assert.equal(detail.json.data.calls[0].partial,undefined);
  await resident.stop();
  const old=new DatabaseSync(path.join(box.home,'agents','usage','insights-2.sqlite'));
  try{
    old.prepare("UPDATE event SET tokens=0,input=NULL,output=NULL,body=json_set(body,'$.tokens.input',NULL,'$.tokens.output',NULL,'$.partial',json('true')) WHERE session='ses_engine_partial'").run();
    old.prepare("UPDATE state SET body=json_set(body,'$.token_version',0) WHERE key LIKE 'scan/rust-engine-v1/%' AND key NOT LIKE '%/decoded'").run();
  }finally{old.close();}
  resident=box.start();call=box.connect(await resident.ready());
  const refreshed=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');assert.equal(refreshed.status,200,refreshed.text);
  const repaired=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');assert.equal(repaired.json.data.totals.tokens,15);assert.equal(repaired.json.data.totals.processed,100);
});

test('Insights breakdown order and detail agree for mixed priced and partial calls',async t=>{
  const fs=await import('node:fs');const {DatabaseSync}=await import('node:sqlite');
  const {computer}=await bench(t);const box=await computer('MixedBuckets',undefined,isolated);
  const at=Date.now()-1000,id='ses_mixed_buckets',folder=path.join(box.home,'agents','sessions',id),model={providerID:'claude-code',id:'claude-opus-4-6'};
  write(path.join(folder,'session.json'),JSON.stringify({id,title:'Mixed buckets',model,agent:'build',projectID:'fixture',time:{created:at-1000,updated:at},location:{directory:box.home}}));
  write(path.join(folder,'agent.json'),JSON.stringify({threads:{}}));
  const counts=[{input:10,output:1},{input:20,output:5,cache:{read:7,write:1}},{cache:{read:2}}];
  write(path.join(folder,'messages.json'),JSON.stringify(counts.map((tokens,i)=>({id:'call_'+i,type:'assistant',time:{created:at-500,completed:at},model,agent:'build',tokens,content:[]}))));
  const engineFolder=path.join(box.home,'data','opencode');fs.mkdirSync(engineFolder,{recursive:true});const db=new DatabaseSync(path.join(engineFolder,'opencode.db'));
  try{
    db.exec('CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,type TEXT,time_created INTEGER,time_updated INTEGER,data TEXT); CREATE TABLE session_v2(id TEXT PRIMARY KEY,title TEXT,parent_id TEXT,metadata TEXT)');
    db.prepare('INSERT INTO session_v2 VALUES (?,?,?,?)').run('ses_engine_mixed','Engine buckets',null,'{}');
    db.prepare('INSERT INTO session_message VALUES (?,?,?,?,?,?)').run('first','ses_engine_mixed','assistant',at,at,JSON.stringify({time:{completed:at},model:{providerID:'openai',id:'gpt-5.5'},tokens:{input:10,output:5,total:100}}));
  }finally{db.close();}
  const call=box.connect(await box.start().ready());
  const summary=await call('GET','kuvo/agents/api/kuvo/insights/summary?period=7&zone=UTC&refresh=1');assert.equal(summary.status,200,summary.text);
  const data=await until(async()=>{const result=await call('GET','kuvo/agents/api/kuvo/insights?period=7&zone=UTC');assert.equal(result.status,200,result.text);return result.json.data.totals.tokens===52&&result.json.data;},'Both sources were not counted');
  // Rows rank by their summed spend, then summed tokens (3bec62ecb): records
  // and rollups are read together, so no single call's figures order them.
  assert.deepEqual(data.providers.map(row=>row.name),['claude','openai']);
  assert.deepEqual(data.breakdowns.model.map(row=>row.name),['claude-opus-4-6','gpt-5.5']);
  assert.deepEqual(data.breakdowns.agent.map(row=>row.name),['build','openai']);
  assert.deepEqual(data.providers.map(row=>[row.tokens,row.processed,row.partial]),[[37,46,2],[15,100,1]]);
  assert.ok(data.providers[0].cost>0);assert.equal(data.providers[1].cost,null);
});
