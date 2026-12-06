// Opt-in process scenario: real account, Boat stand-in, real signed relay, two real Rust residents,
// and a scripted coding agent. The stand-in represents provider stop/start by stopping and
// starting the resident. The debug guest's idle interval is shortened, not bypassed; its real
// route, terminal and turn activity still decides whether the broker can stop it.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { admin, boat, clock, creem, DAY, deliver, mail, minuteJob, pay, serviceBase, setCapacity, useService } from '../../account/test/http.ts';
import { boxBinary, boxCommand, isolatedEnv, privateHome, request, scratch, startBox, until, write } from '../../protocol/conformance/adapter.mjs';
import { agentsOn } from '../../protocol/conformance/acp.mjs';
import { stopFixtureHolders } from '../../protocol/conformance/claude.mjs';
import { standInEngine } from '../../protocol/conformance/engine.mjs';
import { SetupLeases } from '../src/leases.ts';
import { Custody, wakeClient } from '../src/custody.ts';
import { createRelay } from '../src/relay.ts';

useService({}, true, false); // The fixture's resident talks directly to the local HTTP listener.
test('a rented Rust computer drains only while idle, wakes for a view and accepts held sends after the sender leaves', {timeout:240000}, async t => {
  clock.at=Date.now();
  const binary=boxBinary(); assert.equal(binary.typescript,false);
  const root=fs.realpathSync(scratch());
  const relayRoot=path.join(root,'relay');
  const leases=new SetupLeases(relayRoot,()=>Date.now());
  const custody=new Custody(relayRoot,leases,()=>Date.now(),{},wakeClient(new URL(`${serviceBase()}/v1/rentals/wake-from-relay`),'test-wake-secret-0123456789abcdefgh'));
  const relayService=createRelay({leases,custody});
  await new Promise(resolve=>relayService.server.listen(0,'127.0.0.1',resolve));
  const relay={url:`ws://127.0.0.1:${relayService.server.address().port}`};
  const children=[], engines=[], homes=[];
  const cleanup=async()=>{
    for(const child of children.reverse()) await child.stop();
    for(const home of homes) await stopFixtureHolders(home);
    for(const engine of engines) await engine.close();
    await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  };
  async function computer(name,extra={}){
    const dir=path.join(root,name); fs.mkdirSync(dir,{recursive:true});
    const env={...isolatedEnv(dir),KUVO_SANDBOX:'off',...extra};
    const home=path.join(dir,'box'); privateHome(home); homes.push(home);
    const agents=agentsOn(home,env); Object.assign(env,agents.env);
    const engine=await standInEngine(dir,env); engines.push(engine);
    write(path.join(home,'folder-version.json'),'{"version":23}\n');
    write(path.join(home,'run','engine.json'),JSON.stringify(engine.record));
    write(path.join(home,'run','link.json'),JSON.stringify({phones:[],name}));
    const start=()=>{const child=startBox({binary,home,env,relay});children.push(child);return child;};
    return {home,env,agents,start};
  }
  try {
  await setCapacity(2);
  const main=await computer('Main',{KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1'});
  const mainBox=main.start(), mainRecord=await mainBox.ready();
  const ask=(method,route,body)=>request(mainRecord,method,route,body,{'x-kuvo-from':'app'});
  const setup=(await ask('GET','kuvo/setup')).json.setup;
  const email='rust-rental@example.com';
  const code=await ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
  const signed=await ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)});assert.equal(signed.status,200,signed.text);
  const hold=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});assert.equal(hold.status,201,hold.text);
  const subscription=await pay(hold.json.checkoutUrl);
  await until(async()=>{await minuteJob();return boat().machines.size===1;},'main bound paid rental to setup',30000,100);
  const machine=[...boat().machines.values()][0];
  const guest=await computer('Rental',{...machine.env,KUVO_RENTAL_BROKER:serviceBase(),KUVO_TEST_RENTAL_IDLE_MS:'10000'});
  const installer=boxCommand(binary,guest.home,guest.env,relay,['install','--rental-join']);children.push(installer);
  installer.child.stdin.end();
  const joined=await installer.exited; assert.equal(joined.code,0,installer.log());
  const session='ses_rented';guest.agents.seed(session,{directory:guest.home});
  let guestBox=guest.start();let guestRecord=await guestBox.ready();
  const guestAsk=(method,route,body)=>request(guestRecord,method,route,body,{'x-kuvo-from':'app'});
  const member=(await guestAsk('GET','kuvo/setup')).json;assert.equal(member.setup,setup);
  const key=member.you.key;
  const terminal=await guestAsk('POST','api/pty',{cwd:guest.home,command:'/bin/sh',args:['-c','sleep 60']});
  assert.equal(terminal.status,200,terminal.text);
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.sandbox?.state==='ready'), 'main confirmed rental membership',30000,100);
  await until(async()=> (await ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,'main learned guest session',30000,100);
  await new Promise(resolve=>setTimeout(resolve,12000));
  clock.at=Date.now();await minuteJob();assert.equal(machine.state,'ready','an open terminal prevents idle stop');
  assert.equal((await guestAsk('DELETE',`api/pty/${terminal.json.data.id}`)).status,204);
  await until(async()=>{clock.at=Date.now();await guestAsk('GET','kuvo/info');await minuteJob();return machine.state==='archived';},'real idle fence requested provider stop despite passive health reads',35000,500);
  assert.equal((await guestAsk('POST','api/pty',{})).status,503,'the fenced guest cannot start a terminal before its snapshot stop');
  // The stand-in changes provider state; stop the actual test process to model a cold resume.
  await guestBox.stop();await minuteJob();
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.reach==='away'),'guest away',30000,100);
  const view=await ask('GET',`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`);
  assert.equal(view.status,200,view.text);
  assert.equal(view.json.away?.wake,'starting',view.text);
  await until(async()=>{await minuteJob();return machine.state==='ready';},'an explicit view wakes the provider',30000,100);
  const first=await ask('POST',`kuvo/sessions/${session}/delivery?computer=${key}`,{id:'msg_rent1',text:'First held rental send',message:{}});
  assert.equal(first.status,202,first.text);
  // Current desktop uses the scoped submission route rather than the earlier delivery route.
  const second=await ask('POST',`kuvo/sessions/${session}/submit`,{id:'msg_rent2',submission:[setup,key,'msg_rent2'].join('.'),text:'Second held rental send',message:{}});
  assert.equal(second.status,202,second.text);
  const pending=()=>{const db=new DatabaseSync(path.join(relayRoot,'custody.sqlite'),{readOnly:true});try{return db.prepare('SELECT count(*) AS count FROM held WHERE payload IS NOT NULL').get().count;}finally{db.close();}};
  await until(()=>pending()===2,'both sends handed to relay custody',30000,100);
  await custody.wakePending();await minuteJob();assert.equal(machine.state,'ready');
  await mainBox.stop(); // no live sender or account owner while the guest accepts the sends
  guestBox=guest.start();guestRecord=await guestBox.ready();
  const heard=()=>guest.agents.prompts().filter(text=>text.includes('held rental send')).map(text=>text.match(/(First|Second) held rental send/)[0]);
  await until(()=>heard().length>=2,'both custody sends reached the real agent',30000,100);
  assert.deepEqual(heard(),['First held rental send','Second held rental send']);
  await until(()=>pending()===0,'owner released relay custody',30000,100);
  const resumed=await main.start().ready();
  for(const operation of [first.json.operation,second.json.operation]) {
    assert.ok(operation);
    await until(async()=> (await request(resumed,'GET',`kuvo/data/messages/${operation}`,undefined,{'x-kuvo-from':'app'})).json?.status==='committed', 'sender recovered the existing receipt',30000,100);
  }
  assert.deepEqual(heard(),['First held rental send','Second held rental send']);
  // Expiry fences new work on a still-alive fixture; provider stop preserves disk for export.
  await deliver(creem().setStatus(subscription,'canceled'));await minuteJob();
  await until(async()=> (await guestAsk('POST','api/pty',{})).status===402,'the guest refused work after entitlement ended',30000,200);
  assert.equal(machine.state,'archived');
  await guestBox.stop();
  const exportRoute=`kuvo/account/rentals/${machine.env.KUVO_RENTAL_ID}/export`;
  const exported=await request(resumed,'POST',exportRoute,{}, {'x-kuvo-from':'app'});
  assert.equal(exported.status,200,exported.text);
  assert.deepEqual(fs.readFileSync(path.join(exported.json.path,'generation-000000.tar.zst')),boat().exportBytes);
  boat().exportBadDigest=true;
  assert.equal((await request(resumed,'POST',exportRoute,{}, {'x-kuvo-from':'app'})).status,503);
  boat().exportBadDigest=false;boat().exportMissingBase=true;
  assert.equal((await request(resumed,'POST',exportRoute,{}, {'x-kuvo-from':'app'})).status,503);
  assert.equal(fs.readdirSync(path.join(main.home,'exports')).length,1,'only the verified export remains');
  clock.advance(14*DAY);await minuteJob();assert.equal(boat().machines.size,0);
  await until(async()=>!(await request(resumed,'GET','kuvo/setup',undefined,{'x-kuvo-from':'app'})).json?.computers?.some(row=>row.key===key),'main revoked the deleted rental membership',30000,100);
  } finally { await cleanup(); }
});

test('a granted computer is on sale to its owner through the box while sales are paused, and rents without checkout', {timeout:120000}, async () => {
  clock.at=Date.now();
  const binary=boxBinary(); assert.equal(binary.typescript,false);
  const root=fs.realpathSync(scratch());
  const dir=path.join(root,'Main'); fs.mkdirSync(dir,{recursive:true});
  const env={...isolatedEnv(dir),KUVO_SANDBOX:'off',KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1'};
  const home=path.join(dir,'box'); privateHome(home);
  const engine=await standInEngine(dir,env);
  write(path.join(home,'folder-version.json'),'{"version":23}\n');
  write(path.join(home,'run','engine.json'),JSON.stringify(engine.record));
  write(path.join(home,'run','link.json'),JSON.stringify({phones:[],name:'Main'}));
  const leases=new SetupLeases(path.join(root,'relay'),()=>Date.now());
  const relayService=createRelay({leases});
  await new Promise(resolve=>relayService.server.listen(0,'127.0.0.1',resolve));
  const box=startBox({binary,home,env,relay:{url:`ws://127.0.0.1:${relayService.server.address().port}`}});
  try {
    const record=await box.ready();
    const ask=(method,route,body)=>request(record,method,route,body,{'x-kuvo-from':'app'});
    await setCapacity(1);
    assert.equal((await admin('POST','/pauses',{reason:'not on sale yet'})).status,201);
    const email='grant-owner@example.com';
    const code=await ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
    assert.equal((await ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)})).status,200);
    assert.equal((await ask('GET','kuvo/account/availability')).json.sales,'paused');
    assert.equal((await admin('POST','/grants',{email,plan:'starter'})).status,201);
    // The box sends its session with availability, so the granted plan shows on sale.
    const shown=(await ask('GET','kuvo/account/availability')).json;
    assert.equal(shown.sales,'open',JSON.stringify(shown));
    assert.equal(shown.plans.find(p=>p.id==='starter').available,true);
    const checkouts=creem().calls.length;
    const held=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});
    assert.equal(held.status,201,held.text);
    assert.equal(held.json.state,'paid');
    assert.equal((await ask('GET',`kuvo/account/holds/${held.json.id}`)).json.state,'paid');
    assert.equal(creem().calls.length,checkouts,'no checkout');
    // The box bound it to its setup (its hold carried the setup), so the machine is made.
    await until(async()=>{await minuteJob();return boat().machines.size===1;},'granted rental made',30000,100);
  } finally {
    await box.stop(); await stopFixtureHolders(home); await engine.close(); await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  }
});

// The app's side (#5065): what the box says for the app to draw of a granted rental, start to end.
test('a granted rental joins as "Sandbox", stands by as available, says it wakes where opened, and after it ends exports to a file that verifies', {timeout:300000}, async () => {
  clock.at=Date.now();
  const binary=boxBinary(); assert.equal(binary.typescript,false);
  const root=fs.realpathSync(scratch());
  const relayRoot=path.join(root,'relay');
  const leases=new SetupLeases(relayRoot,()=>Date.now());
  const custody=new Custody(relayRoot,leases,()=>Date.now(),{},wakeClient(new URL(`${serviceBase()}/v1/rentals/wake-from-relay`),'test-wake-secret-0123456789abcdefgh'));
  const relayService=createRelay({leases,custody});
  await new Promise(resolve=>relayService.server.listen(0,'127.0.0.1',resolve));
  const relay={url:`ws://127.0.0.1:${relayService.server.address().port}`};
  const children=[], engines=[], homes=[];
  async function computer(name,extra={},fresh=false){
    const dir=path.join(root,name); fs.mkdirSync(dir,{recursive:true});
    const env={...isolatedEnv(dir),KUVO_SANDBOX:'off',...extra};
    const home=path.join(dir,'box'); privateHome(home); homes.push(home);
    const agents=agentsOn(home,env); Object.assign(env,agents.env);
    const engine=await standInEngine(dir,env); engines.push(engine);
    write(path.join(home,'folder-version.json'),'{"version":23}\n');
    write(path.join(home,'run','engine.json'),JSON.stringify(engine.record));
    // A fresh rented computer has no name of its own yet: it joins as the one its main gives it.
    write(path.join(home,'run','link.json'),JSON.stringify(fresh?{phones:[]}:{phones:[],name}));
    const start=()=>{const child=startBox({binary,home,env,relay});children.push(child);return child;};
    return {home,env,agents,start};
  }
  try {
    await setCapacity(2);
    assert.equal((await admin('POST','/pauses',{reason:'not on sale yet'})).status,201);
    const main=await computer('Main',{KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1'});
    const mainRecord=await main.start().ready();
    const ask=(method,route,body,timeout)=>request(mainRecord,method,route,body,{'x-kuvo-from':'app'},timeout);
    const email='granted-sandbox@example.com';
    const code=await ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
    assert.equal((await ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)})).status,200);
    const grant=await admin('POST','/grants',{email,plan:'starter',count:2});assert.equal(grant.status,201,grant.text);
    const held=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});
    assert.equal(held.status,201,held.text);assert.equal(held.json.state,'paid');
    await until(async()=>{await minuteJob();return boat().machines.size===1;},'granted rental made',30000,100);
    const machine=[...boat().machines.values()][0];
    const rental=machine.env.KUVO_RENTAL_ID;
    const row=async()=> (await ask('GET','kuvo/computers')).json?.computers?.find(row=>row.sandbox?.id===rental);
    // Named by the main before it joins, and joining under that name, not boat's host name.
    await until(async()=> (await row())?.name==='Sandbox','the new rental is named Sandbox',30000,100);
    const guest=await computer('Rental',{...machine.env,KUVO_RENTAL_BROKER:serviceBase(),KUVO_TEST_RENTAL_IDLE_MS:'10000'},true);
    const installer=boxCommand(binary,guest.home,guest.env,relay,['install','--rental-join']);children.push(installer);
    installer.child.stdin.end();
    assert.equal((await installer.exited).code,0,installer.log());
    const session='ses_granted';guest.agents.seed(session,{directory:guest.home});
    let guestBox=guest.start();let guestRecord=await guestBox.ready();
    const key=(await request(guestRecord,'GET','kuvo/setup',undefined,{'x-kuvo-from':'app'})).json.you.key;
    await until(async()=>{const shown=await row();return shown?.key===key&&shown.name==='Sandbox'&&shown.sandbox.state==='ready';},'joined as Sandbox',30000,100);
    const joined=await row();
    assert.deepEqual(joined.sandbox.grant,{title:'Starter · Complimentary grant',words:'Managed outside billing, no renewal or charge.'});
    await until(async()=> (await ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,'main learned guest session',30000,100);
    // A second rental takes the next name.
    const second=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});assert.equal(second.status,201,second.text);
    await until(async()=>{await minuteJob();return boat().machines.size===2;},'second rental made',30000,100);
    const secondId=[...boat().machines.values()].find(made=>made.env.KUVO_RENTAL_ID!==rental).env.KUVO_RENTAL_ID;
    await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.find(row=>row.sandbox?.id===secondId)?.name==='Sandbox 2','the second rental is named Sandbox 2',30000,100);

    // Idle: stopped, it's on standby and available, never away.
    await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},'idle stop',60000,500);
    await guestBox.stop();await minuteJob();
    await until(async()=>{const shown=await row();return shown?.reach==='away'&&shown.sandbox.standby;},'on standby',30000,100);
    const standing=await row();
    assert.equal(standing.title,'Available');
    assert.equal(standing.sandbox.standby.words,'Standby · wakes automatically');
    assert.equal(standing.lastSeen,undefined,'no "last seen" for a sandbox on standby');
    assert.equal(standing.notice,undefined);

    // Opening its conversation wakes it: said there, and quietly on its row, until it's back.
    const opened=await ask('GET',`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`);
    assert.equal(opened.status,200,opened.text);
    assert.deepEqual(opened.json.wake,{state:"starting",message:"Waking Sandbox…"});
    assert.equal(opened.json.away?.standby,true,"on standby, not away");
    const waking=await row();
    assert.equal(waking.title,'Waking…');assert.equal(waking.reach,'connecting');assert.equal(waking.sandbox.standby,undefined);
    await until(async()=>{await minuteJob();return machine.state==='ready';},'woken by the view',30000,100);
    guestBox=guest.start();guestRecord=await guestBox.ready();
    await until(async()=>{const shown=await row();return shown?.reach==='connected'&&shown.title!=='Waking…';},'the waking state clears once it is back',60000,200);
    const live=await ask('GET',`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`,undefined,60000);
    assert.equal(live.status,200,live.text);
    assert.equal(live.json?.wake,undefined,live.text);

    // The plan ends: listed with its days to export, and a banner to export it.
    assert.equal((await admin('POST',`/grants/${grant.json.id}/revoke`)).status,200);
    await until(async()=>{await minuteJob();return machine.state==='archived';},'stopped at the end of the plan',30000,200);
    await guestBox.stop();
    await until(async()=> (await row())?.sandbox?.state==='ended','ended',30000,200);
    const ended=await row();
    assert.deepEqual(ended.sandbox.line,{words:'Ended · 14 days to export',short:'14 days to export',tone:'quiet'});
    assert.match(ended.sandbox.banner.title,/^Plan ended — Sandbox deletes on \d{1,2} [A-Z][a-z]+ \d{4} \(14 days left\)$/);
    assert.equal(ended.sandbox.banner.exportLabel,'Export Data');
    assert.match(ended.sandbox.banner.fileName,/^Sandbox-export-\d{4}-\d{2}-\d{2}\.tar$/);
    assert.equal(ended.sandbox.banner.resubscribeLabel,undefined,'nothing to resubscribe to while sales are paused');
    assert.equal(ended.sandbox.standby,undefined,'an ended plan is not on standby');
    const endedView=await ask('GET',`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`);
    assert.equal(endedView.json?.wake,undefined,'an ended plan is never woken where its conversation is opened');

    // Exported as one file: streamed, every chunk checked, then saved and verified.
    const exportRoute=`kuvo/account/rentals/${rental}/export`;
    const streamed=await ask('GET',`${exportRoute}/file`,undefined,60000);
    assert.equal(streamed.status,200,streamed.text);
    assert.equal(streamed.type,'application/x-tar');
    const file=path.join(root,'Sandbox-export.tar');fs.writeFileSync(file,streamed.bytes);
    const entries=[];
    for(let at=0;at+512<=streamed.bytes.length;){
      const head=streamed.bytes.subarray(at,at+512);if(head.every(byte=>byte===0))break;
      const name=head.subarray(0,100).toString().replace(/\0.*$/s,'');const size=parseInt(head.subarray(124,136).toString().replace(/\0.*$/s,'').trim(),8);
      entries.push({name,bytes:streamed.bytes.subarray(at+512,at+512+size)});at+=512+Math.ceil(size/512)*512;
    }
    assert.deepEqual(entries.map(entry=>entry.name),['README.txt','generation-000000.tar.zst']);
    assert.deepEqual(entries[1].bytes,boat().exportBytes);
    const saved=await ask('POST',`${exportRoute}/saved`,{bytes:streamed.bytes.length,path:file});
    assert.equal(saved.status,200,saved.text);
    assert.equal(saved.json.state,'saved');assert.match(saved.json.words,/^✓ Saved \(.+, verified\)$/);
    await until(async()=> (await row())?.sandbox?.export?.state==='saved','the row says it was saved',10000,100);
    // A chunk that doesn't check out stops the stream before its end, and says so.
    boat().exportBadDigest=true;
    const broken=await ask('GET',`${exportRoute}/file`,undefined,60000).catch(error=>({error}));
    assert.ok(broken.error||broken.bytes.length<streamed.bytes.length,'the stream stopped short');
    boat().exportBadDigest=false;
    await until(async()=>{const shown=(await row())?.sandbox?.export;return shown?.state==='failed'&&shown.words==='Download failed'&&shown.retryLabel==='Try Again';},'the row says the download failed',10000,100);
  } finally {
    for(const child of children.reverse()) await child.stop();
    for(const home of homes) await stopFixtureHolders(home);
    for(const engine of engines) await engine.close();
    await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  }
});
