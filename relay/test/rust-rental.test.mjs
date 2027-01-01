// Opt-in process scenario: real account, Boat stand-in, real signed relay, two real Rust residents,
// and a scripted coding agent. The stand-in represents provider stop/start by stopping and
// starting the resident. The debug guest's idle interval is shortened, not bypassed; its real
// route, terminal and turn activity still decides whether the broker can stop it.
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import http from 'node:http';
import { createInterface } from 'node:readline';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { pathToFileURL } from 'node:url';
import { admin, boat, call, clock, creem, DAY, db, deliver, mail, minuteJob, pay, registerMachine, serviceBase, setCapacity, useService } from '../../account/test/http.ts';
import { boxBinary, boxCommand, isolatedEnv, openLine, privateHome, request, scratch, startBox, until, write } from '../../protocol/conformance/adapter.mjs';
import { bench, previousDebugBox } from '../../protocol/conformance/bench.mjs';
import { thinClient } from '../../protocol/conformance/thin-client.mjs';
import { agentsOn, providers } from '../../protocol/conformance/acp.mjs';
import { stopFixtureHolders } from '../../protocol/conformance/claude.mjs';
import { standInEngine } from '../../protocol/conformance/engine.mjs';
import { digest, encode, envelope, keypair, target } from '../../protocol/conformance/install-media.mjs';
import { gunzipSync, zstdCompressSync } from 'node:zlib';
import { boxPack, releases, tar } from '../../protocol/conformance/installed-app.mjs';
import { SetupLeases } from '../src/leases.ts';
import { Custody, wakeClient } from '../src/custody.ts';
import { createRelay } from '../src/relay.ts';

// A stopped disk as the storage service supplies it. Provider and system files
// must never be passed to the buyer. Changed paths appear once, removed ones never.
function stoppedDisk(sealed) {
  const root = "__system__/home/kuvo/";
  const layer = files => zstdCompressSync(gunzipSync(tar(files)));
  boat().exportLayers = [
    layer({".ascii/host-token":Buffer.from("excluded")}),
    layer({"__system__/etc/file":Buffer.from("excluded"), [root+"base.txt"]:Buffer.from("inherited")}),
    layer({".bashrc":Buffer.from("excluded")}),
    layer({[root+"work.txt"]:Buffer.from("before"), [root+"gone"]:Buffer.from("removed")}),
    layer({[root+"work.txt"]:Buffer.from("after")}),
  ];
  boat().exportInventory = { [root+"base.txt"]:{from:1,size:9}, [root+"work.txt"]:{from:4,size:5} };
  boat().exportSealed = sealed;
}

useService({}, true, false); // The fixture's resident talks directly to the local HTTP listener.
test('a rented Rust computer drains only while idle, wakes for a draft and accepts held sends after the sender leaves', {timeout:240000}, async t => {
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
  // The provider jumps two weeks below. Let the holder see the changed
  // revision on its usual five-minute check within this test's deadline.
  const main=await computer('Main',{KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1',KUVO_TEST_ACCOUNT_SPEED:'30'});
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
  const feed=await releases(t);
  const guest=await computer('Rental',{...machine.env,KUVO_RENTAL_BROKER:serviceBase(),KUVO_TEST_RENTAL_IDLE_MS:'10000',
    KUVO_TEST_RELEASES:feed.url,KUVO_TEST_RELEASE_KEY:keypair().key});
  write(path.join(guest.home,'bin/box-version'),'0.8.0-beta.67\n');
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
  const checks=()=>feed.times('/download/beta/boxes.json');
  await until(checks,'rental checks its installed release channel on startup',10000,100);
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.sandbox?.state==='ready'), 'main confirmed rental membership',30000,100);
  await until(async()=> (await ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,'main learned guest session',30000,100);
  await new Promise(resolve=>setTimeout(resolve,12000));
  clock.at=Date.now();await minuteJob();assert.equal(machine.state,'ready','an open terminal prevents idle stop');
  assert.equal((await guestAsk('DELETE',`api/pty/${terminal.json.data.id}`)).status,204);
  await until(async()=>{clock.at=Date.now();await guestAsk('GET','kuvo/info');await minuteJob();return machine.state==='archived';},'real idle fence requested provider stop despite passive health reads',35000,500);
  assert.equal((await guestAsk('POST','api/pty',{})).status,503,'the fenced guest cannot start a terminal before its snapshot stop');
  // The stand-in changes provider state; stop the actual test process to model a cold resume.
  await guestBox.stop();await minuteJob();
  const asleep=checks();
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.reach==='away'),'guest away',30000,100);
  assert.equal(machine.state,'archived','a feed check is not a reason to wake');
  const view=await ask('GET',`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`);
  assert.equal(view.status,200,view.text);
  assert.equal(view.json.away?.standby,true,view.text);
  assert.equal(machine.state,'archived','restoring a cached view is passive');
  const first=await ask('POST',`kuvo/sessions/${session}/delivery?computer=${key}`,{id:'msg_rent1',text:'First held rental send',message:{}});
  assert.equal(first.status,202,first.text);
  // Current desktop uses the scoped submission route rather than the earlier delivery route.
  const second=await ask('POST',`kuvo/sessions/${session}/submit`,{id:'msg_rent2',submission:[setup,key,'msg_rent2'].join('.'),text:'Second held rental send',message:{}});
  assert.equal(second.status,202,second.text);
  const pending=()=>{const db=new DatabaseSync(path.join(relayRoot,'custody.sqlite'),{readOnly:true});try{return db.prepare('SELECT count(*) AS count FROM held WHERE payload IS NOT NULL').get().count;}finally{db.close();}};
  await until(()=>pending()===2,'both sends handed to relay custody',30000,100);
  await until(async()=>{await custody.wakePending();await minuteJob();return machine.state==='ready';},
    'the first held message wakes the provider',30000,100);
  await mainBox.stop(); // no live sender or account owner while the guest accepts the sends
  guestBox=guest.start();guestRecord=await guestBox.ready();
  await until(()=>checks()>asleep,'rental checks again as soon as it wakes',10000,100);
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
  await deliver(creem().refund(subscription));await minuteJob();
  await until(async()=> (await guestAsk('POST','api/pty',{})).status===402,'the guest refused work after entitlement ended',30000,200);
  assert.equal(machine.state,'archived');
  await guestBox.stop();
  const exportRoute=`kuvo/account/rentals/${machine.env.KUVO_RENTAL_ID}/export`;
  stoppedDisk(false);
  const exported=await request(resumed,'POST',exportRoute,{}, {'x-kuvo-from':'app'});
  assert.equal(exported.status,200,exported.text);
  const archive=fs.readFileSync(path.join(exported.json.path,'Sandbox.tar'));
  assert.equal(archive.toString("utf8",0,8),"base.txt");
  assert.equal(archive.toString("utf8",512,521),"inherited");
  assert.equal(archive.toString("utf8",1024,1032),"work.txt");
  assert.equal(archive.toString("utf8",1536,1541),"after");
  assert.equal(archive.length,3072);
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

test('an app that quits while a sandbox is paid for gives its spot back, though it never waits for the answer', {timeout:120000}, async () => {
  clock.at=Date.now();
  const binary=boxBinary(); assert.equal(binary.typescript,false);
  const root=fs.realpathSync(scratch());
  const dir=path.join(root,'Main'); fs.mkdirSync(dir,{recursive:true});
  // The service, slow to take a checkout let go: a caller gone before then has asked for nothing.
  let asked; const letGo=new Promise(resolve=>{asked=resolve;});
  const slow=http.createServer((request,response)=>{
    const body=[]; request.on('data',part=>body.push(part)).on('end',async()=>{
      if(request.method==='DELETE'){
        asked();
        await new Promise(resolve=>setTimeout(resolve,1000));
        if(response.destroyed) return;
      }
      const {host:_,...headers}=request.headers;
      const answer=await fetch(serviceBase()+request.url,{method:request.method,headers,body:body.length?Buffer.concat(body):undefined});
      response.writeHead(answer.status,{'content-type':answer.headers.get('content-type')??'application/json'});
      response.end(Buffer.from(await answer.arrayBuffer()));
    });
  });
  await new Promise(resolve=>slow.listen(0,'127.0.0.1',resolve));
  const env={...isolatedEnv(dir),KUVO_SANDBOX:'off',KUVO_TEST_ACCOUNT_URL:`http://127.0.0.1:${slow.address().port}`};
  const home=path.join(dir,'box'); privateHome(home);
  const engine=await standInEngine(dir,env);
  write(path.join(home,'folder-version.json'),'{"version":23}\n');
  write(path.join(home,'run','engine.json'),JSON.stringify(engine.record));
  write(path.join(home,'run','link.json'),JSON.stringify({phones:[],name:'Main'}));
  const relayService=createRelay({leases:new SetupLeases(path.join(root,'relay'),()=>Date.now())});
  await new Promise(resolve=>relayService.server.listen(0,'127.0.0.1',resolve));
  const box=startBox({binary,home,env,relay:{url:`ws://127.0.0.1:${relayService.server.address().port}`}});
  try {
    const record=await box.ready();
    const ask=(method,route,body)=>request(record,method,route,body,{'x-kuvo-from':'app'});
    await setCapacity(boat().machines.size+1);
    const email='quits@example.com';
    const code=await ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
    assert.equal((await ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)})).status,200);
    const held=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});assert.equal(held.status,201,held.text);
    assert.equal(held.json.reservation?.state,'held',held.text);
    const state=async()=>(await ask('GET',`kuvo/account/holds/${held.json.id}`)).json;
    const read=await ask('GET',`kuvo/account/holds/${held.json.id}`);assert.equal(read.json.reservation?.state,'held',read.text);
    const app=new AbortController();
    const quits=assert.rejects(request(record,'DELETE',`kuvo/account/holds/${held.json.id}`,undefined,{'x-kuvo-from':'app'},app.signal));
    await letGo; app.abort(); await quits;
    await until(async()=>(await state()).reservation?.state!=='held','the spot was given back',10000,100);
  } finally {
    await box.stop(); await stopFixtureHolders(home); await engine.close(); await relayService.close();
    slow.closeAllConnections(); await new Promise(resolve=>slow.close(resolve));
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  }
});

const previous = process.env.KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN;
for (const older of [false, true]) test(older
  ? 'a failed invited sandbox on the previous app is replaced and Add a Computer stays available'
  : 'a failed invited sandbox is made again and joins without waiting out the old invitation',
  {timeout:120000, skip:older && !previous}, async t => {
  clock.at=Date.now();
  const {computer,relay}=await bench(t);
  const env={KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1',KUVO_TEST_INVITATIONS:'0'};
  if (older) {
    const {SetupCodes}=await import('../src/setup-code.ts');
    const codes=new SetupCodes(()=>Date.now());
    const server=http.createServer((request,response)=>codes.handle(request,response,'127.0.0.1'));
    await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
    t.after(()=>server.close());
    env.KUVO_TEST_SETUP_PORT=String(server.address().port);
  }
  const main=await computer('Main',older ? await previousDebugBox(previous) : undefined,()=>env);
  const resident=main.start();
  const ask=main.connect(await resident.ready());
  const post=async (path,body,status)=>{
    const answer=await ask('POST','kuvo/account/'+path,body,{'x-kuvo-from':'app'});
    assert.equal(answer.status,status,answer.text);
    return answer.json;
  };
  await setCapacity(2);
  const email='made-again@example.com';
  const {challengeId}=await post('signin/start',{email},202);
  await post('signin/verify',{challengeId,code:mail.codeFor(email)},200);
  const hold=await post('holds',{plan:'starter',billing:'monthly'},201);
  await pay(hold.checkoutUrl);
  await until(async()=>{await minuteJob();return boat().machines.size===1;},'first machine',30000,200);
  const [first]=boat().machines.values();
  const id=first.env.KUVO_RENTAL_ID;
  const row=()=>db().get('SELECT guest_key, invitation, joined_at FROM rentals WHERE sandbox_id=?',id);
  await registerMachine(id);
  await until(()=>row().invitation,'invited before the failure',30000);
  const oldKey=row().guest_key;
  first.state='error';
  const replacement=()=>until(async()=>{
    await minuteJob();
    return boat().machines.size===1 && !boat().machines.has(first.id);
  },'one replacement',30000,500);
  if (older) {
    try {
      await replacement();
      const add=await ask('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'app'});
      assert.equal(add.status,201,add.text);
      assert.equal(row().invitation,null);
      assert.equal(row().guest_key,null);
    } finally {
      await resident.stop();
    }
    return;
  }
  await replacement();
  const [second]=boat().machines.values();
  assert.equal(second.env.KUVO_RENTAL_ID,id);
  const guest=await computer('Replacement',undefined,()=>({...second.env,KUVO_RENTAL_BROKER:serviceBase()}),{canonical:true});
  const installer=boxCommand(boxBinary(),guest.home,guest.env,relay,['install','--rental-join']);
  installer.child.stdin.end();
  try {
    await until(()=>row().guest_key && row().guest_key!==oldKey,'registered replacement');
    await until(()=>row().invitation,'the new key gets the place while the first invitation would still be live',20000);
    await until(()=>row().joined_at,'the replacement is confirmed',20000);
    assert.equal((await installer.exited).code,0,installer.log());
  } finally {
    await installer.stop();
  }
  const members=(await ask('GET','kuvo/setup')).json.computers;
  assert.equal(members.filter(m=>m.key===row().guest_key).length,1);
  assert.ok(!members.some(m=>m.key===oldKey));
  assert.equal(boat().machines.size,1);
});

// The account service alone can't add a computer: a checkout started on the main computer opens
// one place for each computer it's for, and nothing else does.
test('a checkout lets in the one computer it is for: neither another key the service names later, nor one named for a checkout an earlier version kept', {timeout:240000}, async () => {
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
  const relay={url:`ws://127.0.0.1:${relayService.server.address().port}`};
  let box=startBox({binary,home,env,relay});
  try {
    let record=await box.ready();
    const ask=(method,route,body)=>request(record,method,route,body,{'x-kuvo-from':'app'});
    await setCapacity(2);
    const email='one-place@example.com';
    const code=await ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
    assert.equal((await ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)})).status,200);
    const rent=async count=>{
      const known=new Set([...boat().machines.values()].map(machine=>machine.env.KUVO_RENTAL_ID));
      const hold=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});assert.equal(hold.status,201,hold.text);
      const subscription=await pay(hold.json.checkoutUrl);
      await until(async()=>{await minuteJob();return boat().machines.size===count;},'the paid computer is made',30000,100);
      const id=[...boat().machines.values()].map(machine=>machine.env.KUVO_RENTAL_ID).find(id=>!known.has(id));
      return {id,hold:hold.json.id,subscription};
    };
    const invitation=id=>db().get('SELECT invitation FROM rentals WHERE sandbox_id = ?',id).invitation;
    // The main computer looks at every rental each 5 s here: long enough for three looks.
    const invited=async id=>{for(const end=Date.now()+16000;Date.now()<end;await new Promise(done=>setTimeout(done,250))) if(invitation(id)!==null) return true;return false;};

    const first=await rent(1);
    await registerMachine(first.id);
    await until(()=>invitation(first.id)!==null,'the computer rented here is invited',30000,100);
    db().run('UPDATE rentals SET guest_key = ?, invitation = NULL, invitation_until = NULL WHERE sandbox_id = ?',keypair().key,first.id);
    const another=await invited(first.id);

    // What an earlier version kept of a checkout says only that it was started here.
    const second=await rent(2);
    await box.stop();
    const folder=path.join(home,'run','account');
    const file=path.join(folder,fs.readdirSync(folder).find(name=>name.endsWith('.places.json')));
    assert.ok(JSON.parse(fs.readFileSync(file,'utf8')).holds.includes(second.hold));
    fs.writeFileSync(file,JSON.stringify({holds:[first.hold,second.hold],invited:[],names:{}}));
    await registerMachine(second.id);
    box=startBox({binary,home,env,relay}); record=await box.ready();
    const earlier=await invited(second.id);
    assert.deepEqual({another,earlier},{another:false,earlier:false},'invited without a place: a second key for a checkout for one, or one for an earlier version’s checkout');
    // Taking the plan of one that never joined again, once it ended, opens a place for it.
    await deliver(creem().refund(second.subscription));await minuteJob();
    const again=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly',resubscribe:second.id});assert.equal(again.status,201,again.text);
    await pay(again.json.checkoutUrl);
    await until(async()=>{await minuteJob();return invitation(second.id)!==null;},'the sandbox paid again is invited',30000,200);
    assert.equal(invitation(first.id),null,'looked at beside it, and still not invited');
  } finally {
    await box.stop(); await stopFixtureHolders(home); await engine.close(); await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  }
});

// The app's side (#5065): what the box says for the app to draw of a granted rental, start to end.
test('a granted rental joins as "Sandbox", stays on standby until an explicit open, and after it ends exports to a file that verifies', {timeout:300000}, async () => {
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
    // It's one row all the way through, from getting ready to joined.
    const seen=[];let watching=true;
    const watched=(async()=>{while(watching){
      const rows=(await ask('GET','kuvo/computers')).json?.computers??[];
      const now=rows.filter(row=>!row.here).map(row=>[row.name,row.key.startsWith('sandbox:')?'getting ready':'joined',row.sandbox?.id===rental]);
      if(JSON.stringify(now)!==JSON.stringify(seen.at(-1)))seen.push(now);
      // Looks again until told to stop: what's wanted is every state the row went through.
      await new Promise(resolve=>setTimeout(resolve,50));
    }})();
    const guest=await computer('Rental',{...machine.env,KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_RENTAL_BROKER:serviceBase(),KUVO_TEST_RENTAL_IDLE_MS:'10000'},true);
    const installer=boxCommand(binary,guest.home,guest.env,relay,['install','--rental-join']);children.push(installer);
    installer.child.stdin.end();
    assert.equal((await installer.exited).code,0,installer.log());
    const session='ses_granted';guest.agents.seed(session,{directory:guest.home});
    let guestBox=guest.start();let guestRecord=await guestBox.ready();
    const key=(await request(guestRecord,'GET','kuvo/setup',undefined,{'x-kuvo-from':'app'})).json.you.key;
    await until(async()=>{const shown=await row();return shown?.key===key&&shown.name==='Sandbox'&&shown.sandbox.state==='ready';},'joined as Sandbox',30000,100);
    watching=false;await watched;
    assert.deepEqual(seen,[[['Sandbox','getting ready',true]],[['Sandbox','joined',true]]]);
    const joined=await row();
    // Its checkout was for one computer: joined, it used that place up.
    const enrolled=()=>{const folder=path.join(main.home,'run','account');return JSON.parse(fs.readFileSync(path.join(folder,fs.readdirSync(folder).find(name=>name.endsWith('.places.json'))),'utf8'));};
    await until(()=>enrolled().checkouts[0].places[0]?.joined===true,'its place is used up',30000,100);
    assert.deepEqual(enrolled().checkouts.map(({count,places})=>({count,places:places.map(({key,joined})=>({key,joined}))})),[{count:1,places:[{key,joined:true}]}]);
    assert.deepEqual(joined.sandbox.grant,{title:'Small sandbox · Complimentary grant',words:'Managed outside billing, no renewal or charge.'});
    await until(async()=> (await ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,'main learned guest session',30000,100);
    // It can't rent more of them: each would be let in.
    let more;
    await until(async()=>{more=await request(guestRecord,'POST','kuvo/account/holds',{plan:'starter',billing:'monthly',count:10},{'x-kuvo-from':'app'});return more.status!==503;},'its account call reached the main computer',30000,500);
    assert.equal(more.status,409,more.text);assert.equal(enrolled().checkouts.length,1);
    // A second rental takes the next name.
    const second=await ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});assert.equal(second.status,201,second.text);
    await until(async()=>{await minuteJob();return boat().machines.size===2;},'second rental made',30000,100);
    const secondId=[...boat().machines.values()].find(made=>made.env.KUVO_RENTAL_ID!==rental).env.KUVO_RENTAL_ID;
    // That's its name from the first moment it's listed, on the main computer and on every other.
    const named=async record=>{
      let first;
      await until(async()=>first=(await request(record,'GET','kuvo/computers',undefined,{'x-kuvo-from':'app'})).json?.computers?.find(row=>row.sandbox?.id===secondId)?.name,'the second rental is listed',30000,50);
      return first;
    };
    assert.deepEqual(await Promise.all([mainRecord,guestRecord].map(named)),['Sandbox 2','Sandbox 2']);

    // Idle: stopped, it's on standby and available, never away.
    await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},'idle stop',60000,500);
    await guestBox.stop();await minuteJob();
    await until(async()=>{const shown=await row();return shown?.reach==='away'&&shown.sandbox.standby;},'on standby',30000,100);
    const standing=await row();
    assert.equal(standing.title,'Available');
    assert.equal(standing.sandbox.standby.words,'Standby · wakes automatically');
    assert.equal(standing.lastSeen,undefined,'no "last seen" for a sandbox on standby');
    assert.equal(standing.notice,undefined);

    // A restored view can discover a missing copy without spending a start.
    const messages=`kuvo/peer-session/${key}/${session}/messages?limit=100&order=desc`;
    const resumes=()=>boat().calls.filter(c=>c.path.endsWith('/resume')).length;
    const opened=await ask('GET',messages);
    assert.equal(opened.status,200,opened.text);
    assert.equal(opened.json.wake,undefined);
    assert.equal(opened.json.away?.standby,true,"on standby, not away");
    assert.equal(opened.json.away.missing,true);
    await minuteJob();
    assert.equal((await row()).title,'Available');
    assert.equal(machine.state,'archived');
    assert.equal(resumes(),0);

    // An explicit open waits for the resident. Reads during that wait share its status.
    let answered=false;
    const connect=ask('POST',`kuvo/computers/${key}/connect?wait=work`,{},120000)
      .finally(()=>{answered=true;});
    await until(async()=> (await row())?.reach==='connecting','the open asked for a wake',30000,100);
    const starting=await ask('GET',messages);
    assert.deepEqual(starting.json.wake,{state:"starting",message:"Waking Sandbox…"});
    assert.equal(starting.json.away.wake,'starting');
    const waking=await row();
    assert.equal(waking.title,'Waking…');assert.equal(waking.reach,'connecting');assert.equal(waking.sandbox.standby,undefined);
    await until(async()=>{await minuteJob();return machine.state==='ready';},'woken by Connect',30000,100);
    assert.equal(answered,false,'the provider is ready but the resident has not joined');
    guestBox=guest.start();guestRecord=await guestBox.ready();
    const connected=await connect;
    assert.equal(connected.status,202,connected.text);
    await until(async()=>{const shown=await row();return shown?.reach==='connected'&&shown.title!=='Waking…';},'the waking state clears once it is back',60000,200);
    const live=await ask('GET',messages,undefined,60000);
    assert.equal(live.status,200,live.text);
    assert.equal(live.json?.wake,undefined,live.text);
    assert.equal(resumes(),1);

    // The plan ends: listed with its days to export, and a banner to export it.
    assert.equal((await admin('POST',`/grants/${grant.json.id}/revoke`)).status,200);
    await until(async()=>{await minuteJob();return machine.state==='archived';},'stopped at the end of the plan',30000,200);
    await guestBox.stop();
    await until(async()=> (await row())?.sandbox?.state==='ended','ended',30000,200);
    const ended=await row();
    assert.deepEqual(ended.sandbox.line,{words:'Plan ended · 3 days left',short:'3 days left',tone:'quiet'});
    assert.match(ended.sandbox.banner.title,/^Everything on Sandbox is kept until \d{1,2} [A-Z][a-z]+ \d{4}$/);
    assert.equal(ended.sandbox.banner.page.title,'Sandbox is asleep','no bot of it was ever told of');
    assert.match(ended.sandbox.banner.page.words,/It can’t be brought back right now\. Export your files before then\./);
    const billed=(await ask('GET','kuvo/account/subscriptions')).json.subscriptions.flatMap(sub=>sub.sandboxes).find(sandbox=>sandbox.id===rental);
    assert.match(billed.paid.words,/^Ended\. Kept until \d{1,2} [A-Z][a-z]+ \d{4}\.$/);
    assert.equal(ended.sandbox.banner.exportLabel,'Export Data');
    assert.match(ended.sandbox.banner.fileName,/^Sandbox-export-\d{4}-\d{2}-\d{2}\.tar$/);
    assert.equal(ended.sandbox.banner.resubscribeLabel,undefined,'nothing to resubscribe to while sales are paused');
    assert.equal(ended.sandbox.standby,undefined,'an ended plan is not on standby');
    const endedView=await ask('GET',messages);
    assert.equal(endedView.json?.wake,undefined,'an ended plan is never woken where its conversation is opened');

    // Exported as one file: streamed, every chunk checked, then saved and verified.
    const exportRoute=`kuvo/account/rentals/${rental}/export`;
    stoppedDisk(true);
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
    assert.deepEqual(entries.map(entry=>entry.name),['base.txt','work.txt']);
    assert.deepEqual(entries[0].bytes,Buffer.from('inherited'));
    assert.deepEqual(entries[1].bytes,Buffer.from('after'));
    const saved=await ask('POST',`${exportRoute}/saved`,{bytes:streamed.bytes.length,path:file});
    assert.equal(saved.status,200,saved.text);
    assert.equal(saved.json.state,'saved');assert.match(saved.json.words,/^✓ Saved \(.+, verified\)$/);
    await until(async()=> (await row())?.sandbox?.export?.state==='saved','the row says it was saved',10000,100);
    // A chunk that doesn't check out stops the stream before its end, and says so.
    boat().exportBadDigest=true;
    const broken=await ask('GET',`${exportRoute}/file`,undefined,60000).catch(error=>({error}));
    assert.ok(broken.error || broken.status===503,'corruption refuses the export');
    boat().exportBadDigest=false;
    await until(async()=>{const shown=(await row())?.sandbox?.export;return shown?.state==='failed'&&shown.words==='The export stopped before it was done.'&&shown.retryLabel==='Try Again';},'the row says the download failed',10000,100);
  } finally {
    for(const child of children.reverse()) await child.stop();
    for(const home of homes) await stopFixtureHolders(home);
    for(const engine of engines) await engine.close();
    await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  }
});

// A main computer and one granted sandbox that joined it, on a real relay whose lease clock a
// scenario can move on. `extra` goes to the sandbox's environment; `seedMain` readies the main's
// folder before it starts.
async function grantedPair(name, extra={}, seedMain=()=>{}, seedGuest=()=>{}, guestBinary, mainBinary, limits={}) {
  clock.at=Date.now();
  const binary=boxBinary(); assert.equal(binary.typescript,false);
  const root=fs.realpathSync(scratch());
  const relayRoot=path.join(root,'relay');
  const skew={ms:0};
  let leases, custody, relayService;
  const startRelay=async (port=0)=>{
    leases=new SetupLeases(relayRoot,()=>Date.now()+skew.ms);
    custody=new Custody(relayRoot,leases,()=>Date.now(),limits,wakeClient(new URL(`${serviceBase()}/v1/rentals/wake-from-relay`),'test-wake-secret-0123456789abcdefgh'));
    relayService=createRelay({leases,custody});
    await new Promise(resolve=>relayService.server.listen(port,'127.0.0.1',resolve));
  };
  const restartRelay=async()=>{
    const port=relayService.server.address().port;
    await relayService.close();
    await startRelay(port);
  };
  await startRelay();
  const relay={url:`ws://127.0.0.1:${relayService.server.address().port}`};
  const children=[], engines=[], homes=[];
  const cleanup=async()=>{
    for(const child of children.reverse()) await child.stop();
    for(const home of homes) await stopFixtureHolders(home);
    for(const engine of engines) await engine.close();
    await relayService.close();
    fs.rmSync(root,{recursive:true,force:true,maxRetries:10,retryDelay:200});
  };
  async function computer(label,env0,fresh=false){
    const dir=path.join(root,label); fs.mkdirSync(dir,{recursive:true});
    const env={...isolatedEnv(dir),KUVO_SANDBOX:'off',...env0};
    const home=path.join(dir,'box'); privateHome(home); homes.push(home);
    const agents=agentsOn(home,env); Object.assign(env,agents.env);
    const engine=await standInEngine(dir,env); engines.push(engine);
    write(path.join(home,'folder-version.json'),'{"version":23}\n');
    write(path.join(home,'run','engine.json'),JSON.stringify(engine.record));
    write(path.join(home,'run','link.json'),JSON.stringify(fresh?{phones:[]}:{phones:[],name:label}));
    let running=null;
    const start=async()=>{running=startBox({binary:(fresh ? guestBinary : mainBinary) ?? binary,home,env,relay});children.push(running);running.record=await running.ready();return running;};
    const stop=async()=>{if(running){await running.stop();running=null;}};
    const ask=(method,route,body,timeout)=>request(running.record,method,route,body,{'x-kuvo-from':'app'},timeout);
    const link=()=>JSON.parse(fs.readFileSync(path.join(home,'run','link.json'),'utf8'));
    return {home,env,agents,start,stop,ask,link,running:()=>running};
  }
  try {
    await setCapacity(2);
    assert.equal((await admin('POST','/pauses',{reason:'not on sale yet'})).status,201);
    const main=await computer('Main',{KUVO_TEST_ACCOUNT_URL:serviceBase(),KUVO_TEST_RENTAL_BROKER:'1'});
    seedMain(main);
    await main.start();
    const email=`${name}@example.com`;
    const code=await main.ask('POST','kuvo/account/signin/start',{email});assert.equal(code.status,202,code.text);
    assert.equal((await main.ask('POST','kuvo/account/signin/verify',{challengeId:code.json.challengeId,code:mail.codeFor(email)})).status,200);
    const granted=await admin('POST','/grants',{email,plan:'starter'});assert.equal(granted.status,201,granted.text);
    const held=await main.ask('POST','kuvo/account/holds',{plan:'starter',billing:'monthly'});
    assert.equal(held.status,201,held.text);
    await until(async()=>{await minuteJob();return boat().machines.size===1;},'granted rental made',30000,100);
    const machine=[...boat().machines.values()][0];
    const guest=await computer('Rental',{...machine.env,KUVO_RENTAL_BROKER:serviceBase(),...extra},true);
    const installer=boxCommand(guestBinary ?? binary,guest.home,guest.env,relay,['install','--rental-join']);children.push(installer);
    installer.child.stdin.end();
    assert.equal((await installer.exited).code,0,installer.log());
    seedGuest(guest);
    await guest.start();
    const setup=(await main.ask('GET','kuvo/setup')).json;
    const key=(await guest.ask('GET','kuvo/setup')).json.you.key;
    const row=async()=> (await main.ask('GET','kuvo/computers')).json?.computers?.find(row=>row.key===key);
    await until(async()=> (await row())?.sandbox?.state==='ready','the sandbox joined',30000,100);
    return {root,relayRoot,get leases(){return leases;},get custody(){return custody;},restartRelay,skew,main,guest,machine,setup:setup.setup,mainKey:setup.you.key,key,row,cleanup,grant:granted.json.id,relayBytes:()=>relayService.takeCapacity()};
  } catch(error) { await cleanup(); throw error; }
}


// Observe the actual HTTP bodies in both directions. No HTTP headers, TLS or unrelated
// account/lease requests. Count the encrypted custody notices (including address) separately.
function measureCustody(pair, lose = {}) {
  const traffic = {};
  const seen = new Set();
  const add = (name, size) => {
    const cost = traffic[name] ??= {frames:0, bytes:0};
    cost.frames++;
    cost.bytes += size;
  };
  let repeated = 0, taken = 0;
  function tapRelay() {
    const handle = pair.custody.handle.bind(pair.custody);
    pair.custody.handle = (request, response) => {
      const chunks = [];
      request.on('data', chunk => chunks.push(chunk));
      const end = response.end;
      response.end = function (body, ...rest) {
        const bytes = Buffer.concat(chunks);
        const envelope = JSON.parse(bytes);
        const message = JSON.parse(envelope.json ?? Buffer.from(envelope.data, 'base64url'));
        const action = message.action;
        const answer = JSON.parse(body || '{}');
        add(action, bytes.length);
        if (action === 'hold') {
          if (seen.has(message.id) && response.statusCode === 200) repeated++;
          if (answer.held) seen.add(message.id);
          add('hold'+response.statusCode, bytes.length);
        }
        const count = answer.messages?.filter(row=>row.payload).length ?? 0;
        if (lose[action] && (action !== 'take' || count)) {
          lose[action]--;
          response.destroy();
          return response;
        }
        add(action+'Reply', Buffer.byteLength(body || ''));
        taken += count;
        return end.call(this, body, ...rest);
      };
      return handle(request,response);
    };
  }
  const tap = box => {
    createInterface({input:box.running().child.stderr}).on('line', line=>{
      const note = line.match(/^relay-frame (?:workQueue\.)?(custodyHeld|custodyCheck|ownerRequest|ownerReply) (\d+)/);
      if(note) add(note[1] === 'custodyHeld' ? 'notice' : note[1], Number(note[2]));
    });
  };
  tapRelay();
  tap(pair.main);
  return {tap, tapRelay, read:()=>({unique:seen.size,repeated,taken,traffic:structuredClone(traffic)})};
}

// The long run crosses the shared five-minute expiry. The short return happens
// before it, so it must recover every receipt without sending another body.
for (const state of ['asleep','absent','returning','older owner','older sender','restarts','refused']) {
  const duration = process.env.KUVO_TEST_CUSTODY_TEN_MINUTES ? 600_000 : 30_000;
  const mixed = state.startsWith('older');
  const restarts = state === 'restarts';
  const refused = state === 'refused';
  const returns = !['asleep','absent'].includes(state);
  const options = {timeout:duration+210_000, skip:mixed && !previous && 'Set KUVO_CONFORMANCE_PREVIOUS_DEBUG_BOX_BIN'};
  test('custody traffic with the recipient '+state, options, async t => {
    const session='ses_custody_bill';
    const pair=await grantedPair('custody-'+state.replace(' ','-'), {
      KUVO_TEST_RENTAL_IDLE_MS:state==='asleep'?'10000':'3600000', KUVO_TEST_RELAY_TRAFFIC:'1',
    }, main => {main.env.KUVO_TEST_RELAY_TRAFFIC='1';}, guest => guest.agents.seed(session,{directory:guest.home}),
      state==='older owner' ? await previousDebugBox(previous) : undefined,
      state==='older sender' ? await previousDebugBox(previous) : undefined, refused ? {setupCount:0} : {});
    const {main,guest,setup,key,machine,row}=pair;
    try {
      await until(async()=> (await main.ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,
        'the sender knows the conversation',30000,100);
      if (state==='asleep') {
        await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},
          'idle guest stopped by the provider',90000,500);
      }
      // In the absent case it disappears while the provider still considers it running.
      await guest.stop();
      await until(async()=> (await row())?.reach==='away','recipient away',30000,100);
      const lose=restarts ? {hold:1, take:1, ack:1} : {};
      const bill=measureCustody(pair,lose);
      const ids=[], operations=[];
      const start=performance.now();
      const untilTime = async time => {
        // Measure real delivery retries and expiry across the whole interval.
        await new Promise(resolve=>setTimeout(resolve, Math.max(0,start+time-performance.now())));
      };
      for(let n=0;n<10;n++){
        const id='msg_custody'+n;
        ids.push(id);
        const text=Array.from({length:192},(_,i)=>createHash('sha256').update([id,i].join('-')).digest('hex')).join(' ').slice(0,12*1024);
        const saved=await main.ask('POST',`kuvo/sessions/${session}/submit`,
          {id,submission:[setup,key,id].join('.'),text,message:{}});
        assert.equal(saved.status,202,saved.text);
        operations.push(saved.json.operation);
      }
      if(refused) {
        await until(()=>bill.read().traffic.hold429?.frames,'the full relay refused custody',30000,100);
        assert.equal(bill.read().unique,0);
      } else await until(()=>bill.read().unique===10,()=>`the relay did not accept all ten: ${JSON.stringify(bill.read())}`,30000,100);
      if(restarts){
        await untilTime(duration/4);
        await main.stop();
        await pair.restartRelay();
        bill.tapRelay();
        await main.start();
        bill.tap(main);
      }
      // A restart must interrupt a live take. At five minutes the first
      // batch expires and a returning owner may receive everything directly.
      // Keep the ordinary return at halfway to exercise that race too.
      const interrupt = restarts && duration === 600_000;
      await untilTime(interrupt ? duration*3/8 : duration/2);
      t.diagnostic((interrupt ? 'custody before interruption ' : 'custody halfway ')+state+' '+JSON.stringify(bill.read()));
      if(returns){
        clock.at=Date.now();
        await guest.start();
        bill.tap(guest);
        if(restarts){
          await until(()=>!lose.take,()=>`no nonempty take to interrupt: ${JSON.stringify(bill.read())}`,30000,100);
          await guest.stop();
          await guest.start();
          bill.tap(guest);
        }
      }
      await untilTime(duration);
      const result=bill.read();
      t.diagnostic('custody bill '+state+' '+duration+' '+JSON.stringify(result));
      if(returns){
        await until(async()=> (await Promise.all(operations.map(op=>main.ask('GET','kuvo/data/messages/'+op))))
          .every(reply=>reply.json?.status==='committed'), ()=>`sender got ten owner receipts: ${JSON.stringify(bill.read())}`,90000,200);
        const users=()=>guest.agents.users(guest.running().record,session);
        await until(async()=> (await users()).length>=ids.length,'ten messages on the recipient',60000,200);
        assert.deepEqual(await users(),ids);
      }
      const {traffic,repeated,taken}=bill.read();
      if(refused) {
        assert.equal(taken,0);
        assert.equal(traffic.hold.frames,traffic.hold429.frames);
      } else if(state!=='older sender'){
        assert.ok(traffic.hold.bytes <= traffic.hold.frames * 17500,'ciphertext is encoded only once');
        assert.equal(repeated,0,'never send the content again while the relay still holds it');
        if(restarts) {
          assert.deepEqual(lose,{hold:0,take:0,ack:0});
          assert.equal(traffic.hold.frames,10,'recover every hold by ID after restart');
        }
        if(!returns) assert.equal(traffic.hold.frames,duration===600_000 ? 20 : 10);
        if(!mixed && !restarts && duration===30_000) {
          assert.equal(traffic.ownerRequest?.frames ?? 0,0,'no held bodies sent directly');
          if(returns) {
            assert.equal(traffic.custodyCheck?.frames,10,'one question per held message');
            assert.ok(traffic.custodyCheck.bytes <= 3200);
            assert.ok(traffic.ownerReply.bytes <= 3800);
            assert.equal(taken,10);
          }
        }
      }
      if(state!=='older owner') assert.ok(taken<=10,'receiving one must not download the rest of the queue repeatedly');
    } finally { await pair.cleanup(); }
  });
}

// Drive the real updater through selection. The scratch installation uses the native
// selector so the harness retains ownership of its resident during the trial.
test('a rented computer prepares signed releases during a turn and selects the newest between turns', {timeout:240000}, async t => {
  const feed=await releases(t), key=keypair();
  const initial='versions/0.8.0-beta.67-123456789abc/bin', session='ses_rental_update';
  const pair=await grantedPair('rental-update',{
    KUVO_TEST_RELEASES:feed.url,KUVO_TEST_RELEASE_KEY:key.key,
  },undefined,guest=>{
    write(path.join(guest.home,'active-release'),initial);
    guest.agents.seed(session,{directory:guest.home});
  });
  const {guest}=pair;
  try {
    const run=path.join(guest.home,'run');
    const selected=()=>fs.readFileSync(path.join(guest.home,'active-release'),'utf8').trim();
    const offer=async version=>{
      const archive=boxPack(version).bytes;
      const pack={url:`${feed.url}/${version}.tar.gz`,sha256:digest(archive)};
      feed.files.set(`/${version}.tar.gz`,archive);
      feed.files.set('/download/beta/boxes.json',encode(envelope({
        kuvo:'box/1',version,engine:'2.2.6',launch:'rust',spreads:true,
        switchAt:new Date(0).toISOString(),pack,packs:{[target]:pack},
      },key)));
      write(path.join(run,'keeper-check-now'),'');
      await until(()=>{
        try { return JSON.parse(fs.readFileSync(path.join(run,'fleet-ready.json'))).sha256===pack.sha256; }
        catch { return false; }
      },`rental stages ${version} during the turn`,90000,100);
      return `versions/${version}-${pack.sha256.slice(0,12)}/bin`;
    };
    await guest.agents.holdTurn(session);
    await offer('0.8.0-beta.68');
    // Seeing the second preparation proves the keeper finished the first round.
    const newest=await offer('0.8.0-beta.69');
    assert.equal(selected(),initial);
    await guest.agents.finishTurn(session);
    write(path.join(run,'keeper-check-now'),'');
    await until(()=>selected()===newest,'the newest signed release starts its trial after the turn',45000,100);
    assert.equal(fs.readFileSync(path.join(run,'previous'),'utf8').trim(),initial);
  } finally { await pair.cleanup(); }
});

// Its role in the setup, or none while it isn't running.
const role=async box=>{try{return box.running()?(await box.ask('GET','kuvo/setup')).json?.you?.role:undefined;}catch{return undefined;}};

// The sandbox's provider as the stand-in runs it: its resident runs while the machine is ready and
// stops when the machine is stopped, as a real stop and resume would. Stopped by its `stop`.
function followProvider(pair) {
  let going=true;
  const done=(async()=>{
    while(going){
      clock.at=Date.now();await minuteJob();
      const running=pair.guest.running();
      if(pair.machine.state==='ready'&&!running) await pair.guest.start();
      else if(pair.machine.state==='archived'&&running) await pair.guest.stop();
      await new Promise(resolve=>setTimeout(resolve,300));
    }
  })();
  return {stop:async()=>{going=false;await done;}};
}

// The broker as a sandbox reaches it, with the idle time its heartbeat answers give set by the
// scenario (`idle.seconds`: a number, null, or undefined for none said, as an older broker; left
// out, as the service says). The last heartbeat it heard is `idle.heard`, the last it accepted
// `idle.accepted`, and its answer `idle.answer`.
async function brokerSaying(idle) {
  const server=http.createServer(async (request,response)=>{
    const body=[];for await(const part of request) body.push(part);
    const answer=await fetch(serviceBase()+request.url,{method:request.method,headers:{'content-type':request.headers['content-type']??'application/json'},body:request.method==='GET'?undefined:Buffer.concat(body)});
    let bytes=Buffer.from(await answer.arrayBuffer());
    if(request.url.endsWith('/heartbeat')) idle.heard=JSON.parse(Buffer.concat(body).toString('utf8'));
    if(request.url.endsWith('/heartbeat')&&answer.ok) try{idle.answer=JSON.parse(bytes.toString('utf8'));}catch{}
    if(request.url.endsWith('/heartbeat')&&answer.ok) idle.accepted=JSON.parse(Buffer.concat(body).toString('utf8'));
    if(request.url.endsWith('/heartbeat')&&answer.ok&&'seconds' in idle){
      const said=JSON.parse(bytes.toString('utf8'));
      if(idle.seconds===undefined) delete said.idleSleepSeconds; else said.idleSleepSeconds=idle.seconds;
      bytes=Buffer.from(JSON.stringify(said));
    }
    response.writeHead(answer.status,{'content-type':answer.headers.get('content-type')??'application/json'});
    response.end(bytes);
  });
  await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
  return {url:`http://127.0.0.1:${server.address().port}`,close:()=>new Promise(resolve=>server.close(resolve))};
}

// The sandbox becomes main the usual way: the Mac goes away and its lease lapses, and the always-on
// sandbox takes over, as any computer would. (The relay refuses a request more than 30 seconds off
// its own clock, so both move on by 29 and the rest is waited out.)
async function sandboxTakesMain(pair,heartbeats) {
  const {main,guest,leases,setup,key}=pair;
  const lease=()=>leases.load(setup);
  await until(()=>lease()?.roster?.[key],'the relay lease lists the sandbox',30000,100);
  await until(()=>heartbeats.accepted?.isMain===false,'the sandbox tells its broker it is not main',30000,200);
  await main.stop();
  await guest.stop();
  pair.skew.ms=29000;
  write(path.join(guest.home,'run','test-setup-clock.json'),JSON.stringify({offset:29000}));
  write(path.join(guest.home,'setup-takeover.json'),'{"alwaysOn":true}');
  await guest.start();
  await until(async()=>lease()?.holder===key&&await role(guest)==='primary','the sandbox became main',180000,500);
  await until(()=>heartbeats.accepted?.isMain===true,'the sandbox tells its broker it is main',30000,200);
}
const rentalRow=key=>db().get('SELECT sandbox_id, is_main, ended_at FROM rentals WHERE guest_key = ?',key);

test('a sandbox becomes main by the usual rules, tells its broker so, and when its plan won’t renew hands main to the Mac once the Mac answers, before the plan ends', {timeout:420000}, async () => {
  const heartbeats={};
  const broker=await brokerSaying(heartbeats);
  // (Heartbeats every few seconds, and it never sleeps meanwhile.)
  const pair=await grantedPair('main-by-rules',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'3600000'});
  const {main,guest,leases,setup,mainKey,key}=pair;
  const lease=()=>leases.load(setup);
  try {
    await sandboxTakesMain(pair,heartbeats);
    assert.equal(rentalRow(key).is_main,1);

    // Its plan is cancelled and ends in twenty minutes, while the Mac is away: it stays main.
    const endsAt=clock.now()+20*60_000;
    db().run("UPDATE subscriptions SET status = 'scheduled_cancel', period_end = ? WHERE id = (SELECT subscription_id FROM sandboxes WHERE id = ?)",endsAt,rentalRow(key).sandbox_id);
    await until(()=>heartbeats.answer?.endsAt===endsAt,'the broker says when the plan ends',30000,200);
    const after=heartbeats.accepted.nonce;
    await until(()=>heartbeats.accepted.nonce>after+1,'heartbeats go on',30000,200);
    assert.equal(heartbeats.accepted.isMain,true);
    assert.equal(await role(guest),'primary');

    // The Mac comes back: the sandbox hands main to it, through the usual handover, while its plan
    // still runs, and tells its broker it's main no more.
    await main.start();
    await until(async()=>await role(main)==='primary'&&await role(guest)==='member','the Mac is main again',120000,500);
    await until(()=>lease()?.holder===mainKey,'the Mac holds the lease',60000,200);
    await until(()=>heartbeats.accepted?.isMain===false,'the sandbox tells its broker it is main no more',30000,200);
    assert.equal(rentalRow(key).is_main,0);
    assert.equal(heartbeats.answer.paid,true);
    assert.ok(clock.now()<endsAt);
  } finally { await pair.cleanup(); await broker.close(); }
});

test('a sandbox whose plan ends suddenly while it is main is stopped as main; the Mac, back from away, can’t take main from it, so has it started once to hand main over with what it wrote as main, and then it’s no longer kept for main', {timeout:600000}, async () => {
  const heartbeats={};
  const broker=await brokerSaying(heartbeats);
  const pair=await grantedPair('main-ends-suddenly',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'3600000'});
  const {main,guest,machine,leases,setup,mainKey,key}=pair;
  const lease=()=>leases.load(setup);
  let provider=null;
  try {
    await sandboxTakesMain(pair,heartbeats);
    // While it's main, the Mac is renamed there: only the sandbox has that.
    const renamed=await guest.ask('PATCH',`kuvo/computers/${mainKey}`,{name:'Studio Mac'});
    assert.equal(renamed.status,200,renamed.text);
    const named=async box=>(await box.ask('GET','kuvo/setup')).json?.computers?.find(row=>row.key===mainKey)?.name;
    await until(async()=>await named(guest)==='Studio Mac','the sandbox has the new name',30000,200);

    // Its plan is revoked while the Mac is away: no time to hand main back. It still says it's
    // main, and the provider stops it.
    assert.equal((await admin('POST',`/grants/${pair.grant}/revoke`)).status,200);
    await until(()=>heartbeats.answer?.paid===false,'the broker says the plan ended',90000,200);
    assert.equal(heartbeats.accepted.isMain,true);
    assert.equal(rentalRow(key).is_main,1);
    provider=followProvider(pair);
    await until(()=>machine.state==='archived'&&!guest.running(),'the sandbox was stopped',90000,300);

    // The Mac comes back still taking itself for main, but the lapsed lease is the sandbox's.
    // (On the relay's clock, as the sandbox was.) It asks for the sandbox to be started only to
    // hand main over: it hands main to the Mac, says it's main no more, and is stopped again.
    write(path.join(main.home,'run','test-setup-clock.json'),JSON.stringify({offset:pair.skew.ms}));
    write(path.join(main.home,'setup-takeover.json'),'{"alwaysOn":true}');
    await main.start();
    let seen;
    await until(async()=>{seen={holder:lease()?.holder===mainKey?'mac':lease()?.holder===key?'sandbox':lease()?.holder,role:await role(main),machine:machine.state,guest:!!guest.running()};return seen.holder==='mac'&&seen.role==='primary';},()=>`the Mac took main: ${JSON.stringify(seen)}`,300000,500);
    await until(()=>heartbeats.accepted?.isMain===false,'the sandbox told its broker it is main no more',60000,200);
    assert.equal(heartbeats.answer.paid,false,'started for the handover only');
    await until(()=>rentalRow(key).is_main===0,'the service no longer keeps it for main',30000,200);
    await until(()=>machine.state==='archived'&&!guest.running(),'the sandbox was stopped again',120000,300);

    // What it wrote as main came with it.
    assert.equal(await named(main),'Studio Mac');
    assert.equal(db().get('SELECT handover_until FROM rentals WHERE guest_key = ?',key).handover_until,null);
  } finally { await provider?.stop(); await pair.cleanup(); await broker.close(); }
});

test('a Mac that can no longer read the relay lease names no main on its account calls, so a sandbox that took main meanwhile and was stopped as main is still kept for main', {timeout:600000}, async () => {
  const heartbeats={};
  const broker=await brokerSaying(heartbeats);
  const pair=await grantedPair('stale-main-header',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'3600000'});
  const {main,guest,machine,leases,setup,mainKey,key}=pair;
  const lease=()=>leases.load(setup);
  let provider=null;
  try {
    await until(()=>lease()?.roster?.[key],'the relay lease lists the sandbox',30000,100);
    await until(()=>heartbeats.accepted?.isMain===false,'the sandbox tells its broker it is not main',30000,200);
    assert.equal(lease().holder,mainKey);

    // From here the Mac's lease reads fail (as just after it wakes, or with the relay out of its
    // reach), while it still reaches the account service. It keeps running.
    const read=leases.read.bind(leases), change=leases.change.bind(leases);
    leases.read=(setupId,computer,sign)=>computer===mainKey?{status:503}:read(setupId,computer,sign);
    leases.change=(body,asked,...rest)=>asked.computer===mainKey?{status:503}:change(body,asked,...rest);

    // Its lease lapses and the always-on sandbox takes main, as any computer would.
    await guest.stop();
    pair.skew.ms=29000;
    write(path.join(guest.home,'run','test-setup-clock.json'),JSON.stringify({offset:29000}));
    write(path.join(guest.home,'setup-takeover.json'),'{"alwaysOn":true}');
    await guest.start();
    await until(async()=>lease()?.holder===key&&await role(guest)==='primary','the sandbox became main',180000,500);
    await until(()=>heartbeats.accepted?.isMain===true,'the sandbox tells its broker it is main',30000,200);

    // Its plan is revoked: stopped as main, and kept for main.
    assert.equal((await admin('POST',`/grants/${pair.grant}/revoke`)).status,200);
    await until(()=>heartbeats.answer?.paid===false,'the broker says the plan ended',90000,200);
    provider=followProvider(pair);
    await until(()=>machine.state==='archived'&&!guest.running(),'the sandbox was stopped',90000,300);
    assert.equal(rentalRow(key).is_main,1);

    // The Mac calls its account. It last read the lease as its own minutes ago; that's no word
    // on who is main now, so the sandbox stays kept for main.
    const listed=await main.ask('GET','kuvo/account/subscriptions');
    assert.equal(listed.status,200,listed.text);
    assert.equal(lease().holder,key);
    assert.equal(rentalRow(key).is_main,1,'still kept for main');
  } finally { await provider?.stop(); await pair.cleanup(); await broker.close(); }
});

test('a sandbox that gave main back to the Mac takes it again when a scheduled run wakes it while the Mac is away, and the run’s Work Queue write lands at once', {timeout:600000}, async () => {
  const bot='bot_wakemain01', lead='ses_wakeMain';
  const note='Look at the overnight build';
  // (Awake until it's made main; from then on it sleeps after ten seconds idle.)
  const pair=await grantedPair('wake-takes-main',{KUVO_TEST_RENTAL_IDLE_MS:'3600000'},()=>{},guest=>{
    const folder=path.join(guest.home,'bots',bot), workspace=path.join(folder,'workspace');
    fs.mkdirSync(workspace,{recursive:true});
    guest.agents.seed(lead,{directory:workspace,title:'Night bot'});
    write(path.join(folder,'bot.json'),JSON.stringify({kuvo:1,id:bot,name:'Night bot',model:{providerID:providers.agy,id:'acp-test'},created:'2026-10-22T08:00:00Z'}));
    for(const [file,value] of [['directory',workspace],['session',lead],['via','bridge'],['MEMORY.md','']]) write(path.join(folder,file),value);
    write(path.join(guest.home,'setup-takeover.json'),'{"alwaysOn":true}');
  });
  const {main,guest,machine,leases,setup,mainKey,key}=pair;
  const lease=()=>leases.load(setup);
  let provider=null;
  try {
    // The sandbox is made main, the usual way.
    await until(()=>lease()?.roster?.[key],'the relay lease lists the sandbox',30000,100);
    const asked=await main.ask('POST','kuvo/setup/handover',{primary:key});
    assert.equal(asked.status,202,asked.text);
    await until(async()=>lease()?.holder===key&&await role(guest)==='primary','the sandbox became main',60000,300);
    // Its bot has a run later, after it has slept.
    const due=Math.floor(Date.now()/1000)+240;
    write(path.join(guest.home,'bots',bot,'wakes',`${due}-a1b2c3d4e5f60718`),`${note}\n`);
    guest.env.KUVO_TEST_RENTAL_IDLE_MS='10000';
    await guest.stop();await guest.start();
    provider=followProvider(pair);

    // Idle, it gives main back to the Mac and sleeps.
    await until(async()=>lease()?.holder===mainKey&&await role(main)==='primary','the Mac is main again',90000,300);
    await until(()=>machine.state==='archived'&&!guest.running(),'the sandbox went to sleep',90000,300);
    // The Mac goes away.
    await main.stop();

    // The run wakes it: the Mac's lease has lapsed, so it takes main. (The run adds an item to the
    // Work Queue, and goes on until the scenario lets it.)
    const args={title:'Overnight build failed',working:true}, gate='night-run-add';
    guest.agents.script(note,[
      {update:{sessionUpdate:'tool_call',toolCallId:'call_night',kind:'other',title:'mcp__kuvo__queue_add',status:'in_progress',rawInput:args}},
      {until:gate},
      {mcp:{name:'queue_add',arguments:args}},
      {update:{sessionUpdate:'tool_call_update',toolCallId:'call_night',status:'completed'}},
    ]);
    const prompt=await until(()=>guest.agents.sent('session/prompt').find(message=>
      message.params.prompt.some(part=>part.text?.includes(note))),'the scheduled run reached the bot',300000,500);
    let seen;
    await until(async()=>(seen=await role(guest),lease()?.holder===key&&seen==='primary'),()=>`the woken sandbox took main: ${JSON.stringify({lease:lease()?.holder,key,mac:mainKey,running:!!guest.running(),role:seen,state:machine.state})}`,60000,300);

    // Have the scheduled turn make its own call through the tool server. Hearing
    // the prompt doesn't mean the resident has seen the running step yet.
    guest.agents.go(gate);
    const tool=await until(()=>guest.agents.heard().find(line=>line.mcp?.name==='queue_add')?.mcp,
      'the scheduled turn received its Work Queue answer while the Mac was away',10000);
    assert.equal(tool.session,prompt.params.sessionId);
    assert.equal(tool.isError,false,tool.text);
    const listed=(await guest.ask('GET','kuvo/work-queue?owner=all&glance=1')).json?.items?.find(item=>item.title==='Overnight build failed');
    assert.ok(Number.isInteger(listed?.number),JSON.stringify(listed));
  } finally { await provider?.stop(); await pair.cleanup(); }
});

test('a sandbox sleeps with the Mac connected and following Work Queue copies after a bot finishes', {timeout:180000}, async t => {
  const beats={}, broker=await brokerSaying(beats);
  t.after(broker.close);
  const session='ses_idleBot', bot='bot_idlecheck', idle=10000;
  const pair=await grantedPair('idle-lists',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:String(idle)},undefined,guest=>{
    const folder=path.join(guest.home,'bots',bot), workspace=path.join(folder,'workspace');
    fs.mkdirSync(workspace,{recursive:true});
    guest.agents.seed(session,{directory:workspace,title:'Idle check'});
    write(path.join(folder,'bot.json'),JSON.stringify({kuvo:1,id:bot,name:'Idle check',model:{providerID:'grok-cli',id:'acp-test'},created:'2026-10-22T08:00:00Z'}));
    for(const [file,value] of [['directory',workspace],['session',session],['via','bridge'],['MEMORY.md','']]) write(path.join(folder,file),value);
  });
  const {main,guest,machine}=pair;
  let line;
  try {
    const staysAwake=async reason=>{
      const after=Date.now()+idle;
      await until(()=>{clock.at=Date.now();return beats.accepted?.at>=after;},reason,30000,200);
      assert.equal(beats.accepted.drained,false,reason);
    };
    await guest.agents.holdTurn(session);
    await staysAwake('a held bot turn is work');
    await guest.agents.finishTurn(session);
    const wakes=`kuvo/wakes/${session}`, due=Math.floor(Date.now()/1000)+100;
    const added=await guest.ask('POST',wakes,{due,note:'Check the build'});
    assert.equal(added.status,200,added.text);
    await staysAwake('a wake due within two minutes keeps the sandbox ready');
    assert.equal(beats.accepted.deadline,due*1000);
    const cancelled=await guest.ask('POST',wakes+'/cancel',{wake:added.json.wakes[0].id});
    assert.equal(cancelled.status,200,cancelled.text);

    // The line and each topic go through the resident dispatcher. Keep them open across stop.
    const watch=Buffer.from(JSON.stringify({work:'kuvo/work/events',background:'kuvo/work/background/events',
      waiting:'kuvo/waiting/events',wakes:'kuvo/wakes/events',asks:'kuvo/asks/events',menu:'kuvo/box/at-work/events',
      groups:'kuvo/group_chats/events',marks:'kuvo/work/oversight/events',projects:'kuvo/work/asks/events',
      queue:'kuvo/work-queue/events?owner=all&glance=1'})).toString('base64url');
    line=await openLine(guest.running().record,'?watch='+watch,'kuvo/line',{'x-kuvo-from':'app'},120000);
    assert.equal(line.status,200);
    const addedOnMac=await main.ask('POST','kuvo/work-queue/items',{operation:'idle-copy',title:'Copied while idle'});
    assert.equal(addedOnMac.status,200,addedOnMac.text);
    const frames=line.frames();
    await until(async()=>{
      const {done,value}=await frames.next();
      assert.ok(!done);
      return value.t==='queue' && value.d?.items?.some(item=>item.id===addedOnMac.json.item.id);
    },'the sandbox received the Mac’s queue copy',30000);
    await until(async()=>{
      clock.at=Date.now();
      const list=await guest.ask('GET','kuvo/work-queue?owner=all&glance=1');
      assert.equal(list.status,200,list.text);
      return beats.accepted?.drained;
    },'passive lists and queue copies allowed the sandbox to drain',35000,500);
    assert.equal(beats.accepted.deadline,null);
    assert.equal((await guest.ask('GET','kuvo/work-queue?owner=all&glance=0&glance=1')).status,503,
      'the full view can refresh GitHub and still needs admission');
    // Demand before the provider stops it: more than one drained heartbeat, one log entry.
    const wake=await call('POST','/v1/rentals/wake-from-relay',{
      token:'test-wake-secret-0123456789abcdefgh',headers:{'x-real-ip':''},body:{setupId:pair.setup,computerKey:pair.key},
    });
    assert.equal(wake.status,202,wake.text);
    const log=()=>guest.running().log();
    await until(()=>log().includes('drained=false (new demand)'),'the guest reported the wake',25000);
    assert.equal(log().match(/Rental heartbeat drained=true/g)?.length,1);
    assert.equal(beats.accepted.drained,false);
    await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},
      'the sandbox slept with the subscriptions still open',35000,500);
  } finally { line?.close(); await pair.cleanup(); }
});

test('a sandbox drains after a minute idle following a Settings change with its tabs and sessions still open', {timeout:180000}, async () => {
  const beats={seconds:60}, broker=await brokerSaying(beats);
  let pair, sidebar, glance;
  try {
    const session='ses_idleGuest';
    pair=await grantedPair('following-sessions',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'broker'},
      undefined,guest=>guest.agents.seed(session,{directory:guest.home,title:'On the sandbox'}));
    const {main,guest,machine}=pair;
    sidebar=await thinClient(main.running().record).follow({sessions:'kuvo/setup/sessions/list/events'});
    glance=await thinClient(guest.running().record).follow({
      queue:'kuvo/work-queue/events?owner=all&glance=1',
      overview:'kuvo/settings/tabs/overview/events?lines=1', storage:'kuvo/settings/tabs/storage/events',
      advanced:'kuvo/settings/tabs/advanced/events', projects:'kuvo/settings/worktrees/events',
    });
    const folder=()=>glance.state.projects?.groups.flatMap(group=>group.rows).find(row=>row.id==='projects-folder');
    await until(()=>sidebar.state.sessions?.sessions?.[session] && glance.state.queue?.items &&
      glance.state.overview && glance.state.storage && glance.state.advanced && folder(),
      'the main received the rented session and the guest opened its queue and Settings',30000);
    // Change a setting partway through the idle interval. The full minute starts again here.
    const opened=Date.now();
    await until(()=>beats.accepted?.at>=opened+5000,'five seconds idle with the pages open',20000);
    const started=Date.now(), value=path.dirname(guest.home);
    const changed=await guest.ask('PATCH','kuvo/settings/worktrees',{row:folder().id,was:folder().revision,value});
    assert.equal(changed.status,200,changed.text);
    await until(()=>folder()?.value===value,'the open page showed the change',10000);
    assert.equal(beats.accepted.drained,false);
    await until(()=>beats.accepted?.at>=started+20000,'partway through the new idle minute',30000);
    const readAt=Date.now();
    for (const route of ['kuvo/settings','kuvo/settings?q=folder','kuvo/settings/tabs/projects','kuvo/settings/computer']) {
      const read=await guest.ask('GET',route);
      assert.equal(read.status,200,read.text);
    }
    await until(()=>{
      clock.at=Date.now();
      return beats.accepted?.drained;
    },'the broker accepted the idle guest’s drain request with Settings open',90000,250);
    assert.ok(beats.accepted.at>=started+60000);
    assert.ok(beats.accepted.at<readAt+60000,'reading the pages did not restart the minute');
    assert.equal(beats.accepted.deadline,null);
    assert.equal((await guest.ask('GET','kuvo/settings/tabs/storage')).status,503);
    assert.equal((await guest.ask('PATCH','kuvo/settings/worktrees',{row:folder().id,was:folder().revision,value:''})).status,503);
    await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},
      'the provider stopped the guest with both subscriptions open',15000,250);
  } finally {
    // End the followers and heartbeat sender before useService tears down the broker.
    await Promise.all([sidebar?.close(), glance?.close()]);
    await pair?.cleanup();
    await broker.close();
  }
});

test('a sandbox sleeps after the idle time its broker gives: never while it says null, after a minute when it says 60', {timeout:300000}, async () => {
  const idle={seconds:null};
  const broker=await brokerSaying(idle);
  // (Its debug build waits the broker's idle time without the Linux service's process census.)
  const pair=await grantedPair('broker-idle',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'broker'});
  const {machine}=pair;
  try {
    // Null: idle for longer than a minute and a heartbeat, it stays up.
    const quiet=Date.now();
    while(Date.now()-quiet<75000){clock.at=Date.now();await minuteJob();await new Promise(resolve=>setTimeout(resolve,1000));}
    assert.equal(machine.state,'ready');
    // 60: idle for longer than that already, it drains once its next heartbeat says so, and the
    // broker stops it.
    idle.seconds=60;
    await until(async()=>{clock.at=Date.now();await minuteJob();return machine.state==='archived';},'the sandbox slept after a minute idle',60000,1000);
  } finally { await pair.cleanup(); await broker.close(); }
});

test('a project on the Mac lists its remote with nothing secret in it, and clones onto the sandbox from that remote', {timeout:300000}, async () => {
  const remote='https://example.invalid/team/app.git';
  const run=(cwd,...args)=>execFileSync('git',['-c','init.defaultBranch=main','-c','user.name=Test','-c','user.email=test@example.invalid',...args],{cwd,encoding:'utf8',env:{PATH:process.env.PATH,HOME:cwd,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:path.join(cwd,'.no-config')}}).trim();
  let made={};
  const pair=await grantedPair('clone-to-sandbox',{KUVO_TEST_RENTAL_IDLE_MS:'3600000'},main=>{
    // The Mac's project, with its origin written with a sign-in in it, and the repository it came
    // from: the sandbox reaches that address as this bare copy (no network git).
    const folder=path.join(path.dirname(main.home),'Projects','app');fs.mkdirSync(folder,{recursive:true});
    run(folder,'init','-q');write(path.join(folder,'README.md'),'app\n');run(folder,'add','.');run(folder,'commit','-qm','first');
    run(folder,'remote','add','origin','https://someone:secret-token@example.invalid/team/app.git');
    const bare=path.join(path.dirname(main.home),'origin','app.git');fs.mkdirSync(path.dirname(bare),{recursive:true});
    run(path.dirname(bare),'clone','-q','--bare',folder,bare);
    made={folder,bare,head:run(folder,'rev-parse','HEAD')};
  },guest=>{
    fs.appendFileSync(guest.env.GIT_CONFIG_GLOBAL,`[url "file://${made.bare}"]\n\tinsteadOf = ${remote}\n`);
  });
  const {main,guest}=pair;
  try {
    const added=await main.ask('POST','kuvo/projects/new',{name:'app',folder:made.folder});assert.equal(added.status,201,added.text);
    const listed=(await main.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===made.folder);
    assert.equal(listed.remote,remote);
    const folder=path.join(path.dirname(guest.home),'Projects','app');
    const cloned=await guest.ask('POST','kuvo/projects/new',{name:'app',folder,clone:listed.remote},120000);
    assert.equal(cloned.status,201,cloned.text);
    assert.equal(run(folder,'rev-parse','HEAD'),made.head);
    const there=(await guest.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===folder);
    assert.equal(there.remote,remote);
  } finally { await pair.cleanup(); }
});

// COMPAT(2027-03-11): only a beta guest asks for the old clone, refresh and .env operations.
// Both kinds of guest still get their files from the current main.
const betaGuest = process.env.KUVO_LEAD_BIN ? boxBinary(process.env.KUVO_LEAD_BIN) : undefined;
for (const share of [false,true]) test(
  'a clean Git project on a sandbox ' + (share ? 'with a previous .env choice' : 'without a .env choice'),
  {timeout:300000}, async () => {
  const remote='https://example.invalid/team/app.git';
  const run=(cwd,...args)=>execFileSync('git',['-c','init.defaultBranch=main','-c','user.name=Test','-c','user.email=test@example.invalid',...args],{cwd,encoding:'utf8',env:{PATH:process.env.PATH,HOME:cwd,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:path.join(cwd,'.no-config')}}).trim();
  let made={};
  const pair=await grantedPair('place-on-sandbox',{KUVO_TEST_RENTAL_IDLE_MS:'3600000'},main=>{
    const folder=path.join(path.dirname(main.home),'Projects','app');fs.mkdirSync(folder,{recursive:true});
    if(share){
      write(path.join(folder,'.gitignore'),'.env\n');
      write(path.join(folder,'.env'),'MODE=first\n');
    }
    run(folder,'init','-q');write(path.join(folder,'README.md'),'app\n');run(folder,'add','.');run(folder,'commit','-qm','first');
    const bare=path.join(path.dirname(main.home),'origin','app.git');fs.mkdirSync(path.dirname(bare),{recursive:true});
    run(path.dirname(bare),'clone','-q','--bare',folder,bare);
    run(folder,'remote','add','origin',bare);run(folder,'fetch','-q','origin');
    made={folder,bare};
  },guest=>{
    fs.appendFileSync(guest.env.GIT_CONFIG_GLOBAL,`[url "file://${made.bare}"]\n\tinsteadOf = ${remote}\n`);
  },betaGuest);
  const {main,guest,mainKey}=pair;
  try {
    // (Its origin is the bare copy; the Mac lists it as the address the sandbox reaches it by.)
    run(made.folder,'remote','set-url','origin',remote);
    fs.appendFileSync(path.join(made.folder,'.git','config'),`[url "file://${made.bare}"]\n\tinsteadOf = ${remote}\n`);
    const added=await main.ask('POST','kuvo/projects/new',{name:'app',folder:made.folder});assert.equal(added.status,201,added.text);
    if(share){
      const choice=await main.ask('PUT','kuvo/projects?directory='+encodeURIComponent(made.folder),{copyEnv:true});
      assert.equal(choice.json.project?.copyEnv,true,choice.text);
    }
    const placed=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
    assert.equal(placed.status,202,placed.text);
    const id=placed.json.placement.id;
    let placement;
    const settled=async()=>{await until(async()=>{
      placement=(await guest.ask('GET','kuvo/projects/placements')).json?.placements?.find(each=>each.id===id);
      return placement&&['ready','waiting','failed','cancelled'].includes(placement.state);
    },()=>`the placement settled: ${JSON.stringify(placement)}`,120000,300);return placement;};
    await settled();
    assert.equal(placement.state,'ready',JSON.stringify(placement));
    if(!betaGuest){
      assert.equal(placement.how,'copy');
      assert.equal(run(placement.directory,'rev-parse','HEAD'),run(made.folder,'rev-parse','HEAD'));
      assert.equal(fs.existsSync(path.join(placement.directory,'.env')),false);
      write(path.join(placement.directory,'README.md'),'private edit\n');
      const again=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
      assert.equal(again.json.placement.id,id);
      assert.equal(fs.readFileSync(path.join(placement.directory,'README.md'),'utf8'),'private edit\n');
      assert.equal(fs.readFileSync(path.join(made.folder,'README.md'),'utf8'),'app\n');
      return;
    }
    assert.equal(placement.how,'clone');
    assert.equal(placement.fromChecked,true);
    assert.equal(placement.current,true);
    assert.equal(placement.error,null);
    assert.equal(run(placement.directory,'rev-parse','HEAD'),run(made.folder,'rev-parse','HEAD'));
    const there=(await guest.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===placement.directory);
    const original=(await main.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===made.folder);
    assert.ok(original.id);
    assert.deepEqual(there.placedFrom,{computer:mainKey,directory:made.folder,id:original.id});

    const checkEnv=()=>{
      assert.equal(placement.env.copied,true);
      assert.equal(fs.readFileSync(path.join(placement.directory,'.env'),'utf8'),fs.readFileSync(path.join(made.folder,'.env'),'utf8'));
      const packs=path.join(main.home,'box','packs');
      const sent=fs.readdirSync(packs).filter(name=>name.endsWith('.tgz'));
      assert.ok(sent.length);
      for(const file of sent){
        const manifest=JSON.parse(execFileSync('tar',['-xOf',path.join(packs,file),'manifest.json'],{encoding:'utf8'}));
        assert.equal(manifest.bundle,false);
        assert.deepEqual(Object.keys(manifest.files),['.env']);
        assert.match(manifest.files['.env'].digest,/^[a-f0-9]{64}$/);
      }
    };
    if(share){
      checkEnv();
      write(path.join(made.folder,'.env'),'MODE=second\n');
    }

    // A new commit pushed on the Mac: asked again, the same placement is brought forward.
    write(path.join(made.folder,'NEXT.md'),'next\n');run(made.folder,'add','.');run(made.folder,'commit','-qm','next');
    run(made.folder,'push','-q','origin','main');
    const again=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
    assert.equal(again.status,202,again.text);
    assert.equal(again.json.placement.id,id);
    await until(async()=>(await settled()).state==='ready'&&run(placement.directory,'rev-parse','HEAD')===run(made.folder,'rev-parse','HEAD'),'the sandbox caught up',60000,300);
    assert.equal(placement.current,true);
    if(share) checkEnv();
    const placements=(await guest.ask('GET','kuvo/projects/placements')).json.placements;
    assert.equal(placements.length,1);
  } finally { await pair.cleanup(); }
});

test('a Mac project with no remote and unsaved work is copied to the sandbox over the relay, leaving out what git ignores', {timeout:600000}, async () => {
  const run=(cwd,...args)=>execFileSync('git',['-c','init.defaultBranch=main','-c','user.name=Test','-c','user.email=test@example.invalid',...args],{cwd,encoding:'utf8',env:{PATH:process.env.PATH,HOME:cwd,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:path.join(cwd,'.no-config')}}).trim();
  // A sample project: 240 source files over three commits (about 600 KB), unsaved edits, a new
  // file, and what git ignores (a 2 MB dependency folder and a .env).
  const source=i=>`// module ${i}\n`+Array.from({length:60},(_,line)=>`export function f${i}_${line}(value) { return value * ${line} + ${i}; }\n`).join('');
  let made={};
  const pair=await grantedPair('copy-to-sandbox',{KUVO_TEST_RENTAL_IDLE_MS:'3600000'},main=>{
    const folder=path.join(path.dirname(main.home),'Projects','site');fs.mkdirSync(path.join(folder,'src'),{recursive:true});
    run(folder,'init','-q');
    write(path.join(folder,'.gitignore'),'node_modules/\n.env\n.env.local\n');
    for(let batch=0;batch<3;batch++){
      for(let i=batch*80;i<(batch+1)*80;i++) write(path.join(folder,'src',`m${i}.js`),source(i));
      run(folder,'add','.');run(folder,'commit','-qm',`batch ${batch}`);
    }
    write(path.join(folder,'README.md'),'site, edited and not committed\n');
    write(path.join(folder,'notes.md'),'a new file\n');
    fs.mkdirSync(path.join(folder,'node_modules','dep'),{recursive:true});
    write(path.join(folder,'node_modules','dep','index.js'),'x'.repeat(2<<20));
    write(path.join(folder,'.env'),'SECRET=only-on-the-mac\n');
    made={folder};
  },undefined,betaGuest);
  const {main,guest,mainKey,key}=pair;
  try {
    const added=await main.ask('POST','kuvo/projects/new',{name:'site',folder:made.folder});assert.equal(added.status,201,added.text);
    let placement;
    const settled=async id=>{await until(async()=>{
      placement=(await guest.ask('GET','kuvo/projects/placements')).json?.placements?.find(each=>each.id===id);
      return placement&&['ready','waiting','failed','cancelled'].includes(placement.state);
    },()=>`the placement settled: ${JSON.stringify(placement)}`,180000,300);return placement;};
    const same=(file)=>assert.equal(fs.readFileSync(path.join(placement.directory,file),'utf8'),fs.readFileSync(path.join(made.folder,file),'utf8'),file);

    pair.relayBytes();
    const placed=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
    assert.equal(placed.status,202,placed.text);
    const id=placed.json.placement.id;
    await settled(id);
    const first=pair.relayBytes();
    assert.equal(placement.state,'ready',JSON.stringify(placement));
    assert.equal(placement.how,'copy');
    if(betaGuest){
      assert.equal(placement.current,true);
      assert.deepEqual(placement.env.found,['.env']);
    }
    assert.equal(placement.env.copied,false);
    assert.equal(run(placement.directory,'rev-parse','HEAD'),run(made.folder,'rev-parse','HEAD'));
    for(const file of ['README.md','notes.md','src/m0.js','src/m239.js']) same(file);
    assert.equal(fs.existsSync(path.join(placement.directory,'node_modules')),false);
    assert.equal(fs.existsSync(path.join(placement.directory,'.env')),false);
    assert.equal(run(placement.directory,'status','--porcelain'),run(made.folder,'status','--porcelain'));
    if(!betaGuest){
      write(path.join(placement.directory,'src','m1.js'),'// private edit\n');
      write(path.join(made.folder,'src','m2.js'),'// work at home\n');
      const again=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
      assert.equal(again.json.placement.id,id);
      assert.equal(fs.readFileSync(path.join(placement.directory,'src','m1.js'),'utf8'),'// private edit\n');
      assert.equal(fs.readFileSync(path.join(placement.directory,'src','m2.js'),'utf8'),source(2));
      return;
    }
    const there=(await guest.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===placement.directory);
    const original=(await main.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===made.folder);
    assert.ok(original.id);
    assert.deepEqual(there.placedFrom,{computer:mainKey,directory:made.folder,id:original.id});

    // A commit and an edit on the Mac: asked again, only those go.
    write(path.join(made.folder,'src','m7.js'),source(7)+'// changed\n');run(made.folder,'commit','-qam','change m7');
    write(path.join(made.folder,'notes.md'),'a new file, edited\n');
    const again=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
    assert.equal(again.json.placement.id,id);
    await until(async()=>(await settled(id)).state==='ready'&&run(placement.directory,'rev-parse','HEAD')===run(made.folder,'rev-parse','HEAD'),'the sandbox caught up',120000,300);
    const delta=pair.relayBytes();
    for(const file of ['README.md','notes.md','src/m7.js']) same(file);
    assert.equal(run(placement.directory,'status','--porcelain'),run(made.folder,'status','--porcelain'));

    // The .env files: only once the person says, and remembered on the Mac.
    const env=await main.ask('POST',`kuvo/projects/placements/${id}/action`,{computer:key,action:'copy_env',copy:true});
    assert.equal(env.status,200,env.text);
    await until(async()=>(await settled(id)).state==='ready'&&placement.env.copied===true,'the .env files came',120000,300);
    same('.env');
    assert.equal((await main.ask('GET','kuvo/projects')).json.projects.find(each=>each.directory===made.folder).copyEnv,true);

    // A clean Git checkout still needs ignored configuration on refresh.
    run(made.folder,'add','-A');run(made.folder,'commit','-qm','save work');
    const refresh=async()=>{
      const again=await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
      assert.equal(again.json.placement.id,id);
      assert.equal((await settled(id)).state,'ready');
    };
    await refresh();
    write(path.join(made.folder,'.env'),'MODE=updated\n');
    await refresh();
    same('.env');
    assert.equal(placement.current,true);
    assert.equal(placement.changes.files,0);
    write(path.join(placement.directory,'.env'),'MODE=local\n');
    write(path.join(made.folder,'.env'),'MODE=next\n');
    await refresh();
    assert.equal(fs.readFileSync(path.join(placement.directory,'.env'),'utf8'),'MODE=local\n');
    assert.equal(placement.current,false);
    assert.equal(placement.behindReason,'local_env');
    assert.equal(placement.changes.files,0);
    assert.equal(placement.shown.tone,'quiet');
    assert.equal(placement.shown.action,undefined);
    assert.equal(placement.placed,undefined);

    // A different file is already here, with no baseline to attribute an edit.
    write(path.join(placement.directory,'.env'),'MODE=next\n');
    write(path.join(placement.directory,'src','.env.local'),'FIRST=here\n');
    write(path.join(made.folder,'src','.env.local'),'FIRST=there\n');
    await refresh();
    assert.equal(fs.readFileSync(path.join(placement.directory,'src','.env.local'),'utf8'),'FIRST=here\n');
    assert.equal(placement.behindReason,'local_env');
    assert.equal(placement.shown.short,'src/.env.local');

    // An edit made on the sandbox is its own: never written over.
    write(path.join(placement.directory,'src','m1.js'),'// the sandbox changed this\n');
    write(path.join(made.folder,'src','m2.js'),'// the mac changed this\n');
    await guest.ask('POST','kuvo/projects/place',{from:mainKey,source:made.folder});
    await until(async()=>(await settled(id)).state==='ready'&&placement.current===false,'the sandbox kept its own change',60000,300);
    assert.equal(placement.behindReason,'has_own_changes');
    assert.equal(placement.changes.files,1);
    assert.equal(fs.readFileSync(path.join(placement.directory,'src','m1.js'),'utf8'),'// the sandbox changed this\n');

    console.log(`relay bytes for the sample project: first copy in ${first.bytes_in} out ${first.bytes_out}; after a commit and an edit in ${delta.bytes_in} out ${delta.bytes_out}`);
  } finally { await pair.cleanup(); }
});

test('a session started on the sandbox in a Mac project starts at once, and its first message waits for the project and then goes once', {timeout:600000}, async () => {
  const run=(cwd,...args)=>execFileSync('git',['-c','init.defaultBranch=main','-c','user.name=Test','-c','user.email=test@example.invalid',...args],{cwd,encoding:'utf8',env:{PATH:process.env.PATH,HOME:cwd,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:path.join(cwd,'.no-config')}}).trim();
  let made={};
  const pair=await grantedPair('session-in-placed',{KUVO_TEST_RENTAL_IDLE_MS:'3600000'},main=>{
    const folder=path.join(path.dirname(main.home),'Projects','app');fs.mkdirSync(folder,{recursive:true});
    run(folder,'init','-q');write(path.join(folder,'README.md'),'app\n');run(folder,'add','.');run(folder,'commit','-qm','first');
    write(path.join(folder,'README.md'),'app, not committed\n');
    made={folder};
  });
  const {main,guest,mainKey}=pair;
  try {
    const added=await main.ask('POST','kuvo/projects/new',{name:'app',folder:made.folder});assert.equal(added.status,201,added.text);
    // The Mac goes away: the project can't come yet, and the session starts anyway.
    await main.stop();
    await until(async()=>(await guest.ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===mainKey&&row.reach==='away'),'the sandbox saw the Mac away',60000,300);
    const start={project:{from:mainKey,source:made.folder},model:{providerID:providers.agy,id:'acp-test'}};
    const pending=await guest.ask('POST','kuvo/sessions',{...start,worktree:true});
    assert.equal(pending.status,409,pending.text);
    assert.equal(pending.json.info,undefined);
    const started=await guest.ask('POST','kuvo/sessions',start);
    assert.equal(started.status,200,started.text);
    const id=started.json.info?.id??started.json.id;
    assert.ok(id,started.text);
    const project=async()=>{
      const page=await guest.ask('GET',`kuvo/agents/api/session/${id}/message?limit=20`);
      assert.equal(page.status,200,page.text);
      return page.json.project;
    };
    const waitsForMac=()=>until(async()=>{
      const current=await project();
      return current?.state==='waiting'&&current;
    },async()=>`the session says its project waits for the Mac: ${JSON.stringify(await project())}`,60000,300);
    const waiting=await waitsForMac();
    assert.equal(waiting.waiting.reason,'computer_away');
    assert.equal(waiting.waiting.computer,mainKey);
    assert.equal(waiting.computer,pair.key);
    assert.equal(waiting.from,mainKey);
    assert.ok(waiting.placement);
    assert.equal(waiting.shown.tone,'working');
    assert.equal(fs.existsSync(waiting.directory),true,'its folder is there, for the session to start in');
    assert.deepEqual(fs.readdirSync(waiting.directory),[]);

    const words='Look at the README.', message='msg_placedFirst1';
    const sent=await guest.ask('POST',`kuvo/sessions/${id}/send`,{id:message,words});
    assert.equal(sent.status,200,sent.text);
    assert.equal(sent.json.waits,true,sent.text);
    const heard=()=>guest.agents.prompts().filter(text=>text.includes(words)).length;
    const queued=()=>until(async()=>{
      const queue=await guest.ask('GET',`kuvo/sessions/${id}/queue?items=1`);
      assert.equal(queue.status,200,queue.text);
      return queue.json.items?.map(item=>item.id);
    },'the session queue was readable',30000);
    assert.deepEqual(await queued(),[message]);
    assert.equal(heard(),0,'nothing reaches the agent before the project is there');

    // The sandbox starts again meanwhile: the message still waits.
    await guest.stop();
    await guest.start();
    assert.equal((await waitsForMac()).placement,waiting.placement);
    assert.deepEqual(await queued(),[message]);
    assert.equal(heard(),0,'nothing reaches the agent as the sandbox starts again');

    // The Mac is back: the project is copied, and the message goes, once.
    await main.start();
    await until(async()=>(await project())?.home?.computer===mainKey,async()=>`the project came: ${JSON.stringify(await project())}`,180000,300);
    const ready=await project();
    assert.ok(!ready.shown);
    assert.equal(fs.readFileSync(path.join(ready.directory,'README.md'),'utf8'),'app, not committed\n');
    await until(async()=>heard()>=1 && (await queued()).length===0 &&
      (await guest.agents.rows(guest.running().record,id)).at(-1)?.type==='idle',
      async()=>`the first turn finished: ${JSON.stringify({heard:heard(),queue:await queued(),rows:await guest.agents.rows(guest.running().record,id)})}`,60000,200);
    assert.equal(heard(),1,'exactly once');

    // The same request can now use an actual worktree. Its edits stay out of both projects.
    const isolated=await guest.ask('POST','kuvo/sessions',{...start,worktree:true});
    assert.equal(isolated.status,200,isolated.text);
    const tree=isolated.json.worktree;
    assert.ok(tree?.folder,isolated.text);
    assert.equal(isolated.json.info.location.directory,tree.folder);
    assert.equal(tree.project,ready.directory);
    assert.notEqual(tree.folder,ready.directory);
    const sid=isolated.json.info.id;
    const listed=await until(async()=>(await guest.ask('GET','kuvo/sessions/list')).json?.sessions?.[sid],
      'the worktree session was listed',30000);
    assert.equal(listed.project,made.folder);
    assert.equal(listed.home?.computer,mainKey);
    assert.equal(run(tree.folder,'rev-parse','HEAD'),run(ready.directory,'rev-parse','HEAD'));
    write(path.join(tree.folder,'README.md'),'isolated edit\n');
    const actions=await guest.ask('GET',`kuvo/sessions/${sid}/actions`);
    assert.equal(actions.status,200,actions.text);
    assert.doesNotMatch(actions.json.actions.find(action=>action.id==='delete').confirm.message,/trash for seven days/);
    for(const folder of [ready.directory,made.folder]){
      assert.equal(fs.readFileSync(path.join(folder,'README.md'),'utf8'),'app, not committed\n');
    }
  } finally { await pair.cleanup(); }
});

test('a sleeping sandbox wakes for the list of projects and for a beta copy’s settings', {timeout:900000}, async () => {
  const run=(cwd,...args)=>execFileSync('git',['-c','init.defaultBranch=main','-c','user.name=Test','-c','user.email=test@example.invalid',...args],{cwd,encoding:'utf8',env:{PATH:process.env.PATH,HOME:cwd,GIT_CONFIG_NOSYSTEM:'1',GIT_CONFIG_GLOBAL:path.join(cwd,'.no-config')}}).trim();
  // Awake while its project is put there, then asleep after a minute idle, as its broker says.
  const idle={seconds:null};
  const broker=await brokerSaying(idle);
  let made={};
  const pair=await grantedPair('projects-wake',{KUVO_RENTAL_BROKER:broker.url,KUVO_TEST_RENTAL_IDLE_MS:'broker'},main=>{
    const folder=path.join(path.dirname(main.home),'Projects','app');fs.mkdirSync(folder,{recursive:true});
    run(folder,'init','-q');write(path.join(folder,'README.md'),'app\n');run(folder,'add','.');run(folder,'commit','-qm','first');
    made={folder};
  },undefined,betaGuest);
  const {main,guest,machine,key,row}=pair;
  let shown;
  const asleep=()=>until(async()=>machine.state==='archived'&&!guest.running()&&(shown=await row())?.reach==='away',()=>`the sandbox went to sleep: ${JSON.stringify({state:machine.state,running:!!guest.running(),reach:shown?.reach})}`,180000,500);
  const provider=followProvider(pair);
  try {
    const added=await main.ask('POST','kuvo/projects/new',{name:'app',folder:made.folder});assert.equal(added.status,201,added.text);
    const placed=await guest.ask('POST','kuvo/projects/place',{from:pair.mainKey,source:made.folder});
    assert.equal(placed.status,202,placed.text);
    const id=placed.json.placement.id;
    let placement;
    await until(async()=>{
      placement=(await guest.ask('GET','kuvo/projects/placements')).json?.placements?.find(each=>each.id===id);
      return placement&&['ready','waiting','failed','cancelled'].includes(placement.state);
    },()=>`the placement settled: ${JSON.stringify(placement)}`,180000,300);
    assert.equal(placement.state,'ready',JSON.stringify(placement));
    idle.seconds=60;

    // Picked to start a session on while it sleeps: woken, and its projects listed.
    await asleep();
    const startable=await main.ask('GET',`kuvo/projects/startable?computer=${encodeURIComponent(key)}`,undefined,150000);
    assert.equal(startable.status,200,startable.text);
    if(!betaGuest){
      assert.ok(startable.json.projects.some(project=>project.computer===pair.mainKey&&project.directory===made.folder),startable.text);
      return;
    }
    assert.ok(startable.json.projects.some(project=>project.computer===key&&project.directory===placement.directory),startable.text);

    // Its .env files asked for from the Mac while it sleeps: woken, and asked there.
    await asleep();
    const env=await main.ask('POST',`kuvo/projects/placements/${id}/action`,{computer:key,action:'copy_env',copy:true},150000);
    assert.equal(env.status,200,env.text);
  } finally { await provider.stop(); await pair.cleanup(); await broker.close(); }
});

const stored=(home,title)=>{
  const folder=path.join(home,'agents','sessions');
  return (fs.existsSync(folder)?fs.readdirSync(folder):[]).flatMap(id=>{
    try{const header=JSON.parse(fs.readFileSync(path.join(folder,id,'session.json'),'utf8'));return header.title===title?[header]:[];}
    catch(error){if(error.code==='ENOENT')return [];throw error;}
  });
};

test('a session started, a message sent and a bot moved to a sleeping sandbox each wake it and arrive once', {timeout:600000}, async () => {
  const bot='bot_leadwake01', lead='ses_leadWake';
  const pair=await grantedPair('wakes-for-work',{KUVO_TEST_RENTAL_IDLE_MS:'10000'},main=>{
    const folder=path.join(main.home,'bots',bot), workspace=path.join(folder,'workspace');
    fs.mkdirSync(workspace,{recursive:true});
    main.agents.seed(lead,{directory:workspace,title:'Lead'});
    write(path.join(folder,'bot.json'),JSON.stringify({kuvo:1,id:bot,name:'Lead',model:{providerID:'grok-cli',id:'acp-test'},created:'2026-10-22T08:00:00Z'}));
    for(const [file,value] of [['directory',workspace],['session',lead],['via','bridge'],['MEMORY.md','']]) write(path.join(folder,file),value);
  });
  const {main,guest,machine,setup,key,row}=pair;
  const tool=(name,args,timeout=150000)=>main.ask('POST','kuvo/agent-tools',{session:lead,name,arguments:args},timeout);
  let shown;
  const asleep=()=>until(async()=>machine.state==='archived'&&!guest.running()&&(shown=await row())?.reach==='away',()=>`the sandbox went to sleep: ${JSON.stringify({state:machine.state,running:!!guest.running(),row:{reach:shown?.reach,title:shown?.title,sandbox:shown?.sandbox,away:shown?.away}})}`,90000,300);
  const provider=followProvider(pair);
  try {
    let listed;
    await until(async()=>{listed=await tool('list_projects',{computer:'Sandbox'},20000);return listed.status===200&&listed.json.isError===false;},()=>`the sandbox never took work: ${listed?.text}`,60000,500);

    // A session started there while it sleeps: woken, started once, given its task once.
    await asleep();
    const args={computer:'Sandbox',chat:true,title:'Woken',task:'Wake for this task.',wake:'none'};
    await main.agents.holdTurn(lead,{name:'start_session',args});
    const started=await tool('start_session',args);
    await main.agents.finishTurn(lead);
    assert.equal(started.status,200,started.text);
    assert.equal(started.json.isError,false,started.text);
    const made=stored(guest.home,'Woken');
    assert.equal(made.length,1);
    assert.equal(started.json.startedSession?.session??made[0].id,made[0].id);
    const tasked=()=>guest.agents.prompts().filter(text=>text.includes('Wake for this task.')).length;
    await until(()=>tasked()>=1,'the task reached the sandbox agent',30000,100);

    // A message to it while it sleeps: held, woken, delivered once.
    await until(async()=> (await main.ask('GET',`kuvo/sessions/${made[0].id}/submissions?scope=1`)).json?.currentOwner===key,'the main learned the session',30000,200);
    await asleep();
    const message='msg_wake01';
    const sent=await main.ask('POST',`kuvo/sessions/${made[0].id}/submit`,{id:message,submission:[setup,key,message].join('.'),text:'A message while it sleeps',message:{}});
    assert.equal(sent.status,202,sent.text);
    await pair.custody.wakePending();
    const heard=()=>guest.agents.prompts().filter(text=>text.includes('A message while it sleeps')).length;
    await until(()=>heard()>=1,'the held message reached the sandbox agent',120000,200);

    // The sender knows it arrived: asleep again, the main's own receipt says it's in.
    await asleep();
    const outcome=await main.ask('GET',`kuvo/sessions/${made[0].id}/submissions/${encodeURIComponent([setup,key,message].join('.'))}`);
    assert.equal(outcome.status,200,outcome.text);
    assert.deepEqual(outcome.json.outcomes.map(row=>[row.submission,row.status]),[[[setup,key,message].join('.'),'committed']],outcome.text);

    // The bot moved there while it sleeps: offered, woken, moved once.
    const places=await main.ask('GET',`kuvo/moves/places?kind=bot&id=${bot}`);
    assert.equal(places.status,200,places.text);
    assert.equal(places.json.places.find(place=>place.key===key)?.ok,true,places.text);
    const begun=await main.ask('POST','kuvo/moves',{kind:'bot',id:bot,to:key,receipt:true},150000);
    assert.equal(begun.status,202,begun.text);
    const result=await until(async()=>{const shown=(await main.ask('GET','kuvo/moves/receipt?id='+begun.json.move.id)).json;return ['done','failed'].includes(shown?.state)&&shown;},'the move finished',120000,300);
    assert.equal(result.state,'done',JSON.stringify(result));
    assert.ok(fs.existsSync(path.join(guest.home,'bots',bot,'bot.json')));

    // Each arrived once.
    assert.equal(stored(guest.home,'Woken').length,1);
    assert.equal(tasked(),1);
    assert.equal(heard(),1);
  } finally { await provider.stop(); await pair.cleanup(); }
});

test('opening a file on a sleeping rental wakes it once without giving the broker a file path', {timeout:180000}, async () => {
  const pair = await grantedPair('file-wake', {KUVO_TEST_RENTAL_IDLE_MS:'10000'});
  const provider = followProvider(pair);
  try {
    const file = path.join(pair.guest.env.HOME, 'opening a file.txt');
    write(file, 'still here');
    await until(async () => !pair.guest.running() && (await pair.row())?.sandbox?.standby, 'confirmed standby', 90000, 300);
    // Via.open_intent, then file_for_open on the reconnected computer.
    const wake = await pair.main.ask('POST', `kuvo/computers/${pair.key}/connect`, {});
    assert.equal(wake.status, 202, wake.text);
    await until(async () => pair.guest.running() && (await pair.row())?.reach === 'connected', 'file open reconnected', 60000, 250);
    const uri = encodeURIComponent(pathToFileURL(file).href);
    const read = await pair.guest.ask('GET', `kuvo/file?uri=${uri}&max=1024&withMode=1`);
    assert.equal(read.status, 200);
    assert.equal(read.bytes.toString(), 'still here');
    const resumes = boat().calls.filter(c => c.path.endsWith('/resume'));
    assert.equal(resumes.length, 1);
    assert.deepEqual(Object.keys(resumes[0].body).sort(), ['ttlSeconds','type']);
  } finally { await provider.stop(); await pair.cleanup(); }
});

async function standbyTools(check) {
  const lead='ses_leadStandby';
  const pair=await grantedPair('standby-reads',{KUVO_TEST_RENTAL_IDLE_MS:'10000'},main=>{
    main.agents.seed(lead,{directory:main.home,title:'Lead'});
  },guest=>{
    const directory=path.join(guest.env.HOME,'notes');
    fs.mkdirSync(directory,{recursive:true});
    write(path.join(guest.home,'box','projects.json'),JSON.stringify({projects:[{directory,name:'notes'}]}));
    guest.agents.seed('ses_notes',{directory,title:'Notes',messages:[
      {id:'msg_1',type:'user',text:'Write the release notes.',time:{created:1}},
      {type:'idle',outcome:'succeeded',time:{created:2}},
    ]});
  });
  const provider=followProvider(pair);
  const tool=async(name,args={},isError=false)=>{
    const answer=await pair.main.ask('POST','kuvo/agent-tools',{session:lead,name,arguments:args},150000);
    assert.equal(answer.status,200,answer.text);
    assert.equal(answer.json.isError,isError,answer.json.text);
    return answer.json.text;
  };
  const asleep=()=>until(async()=>!pair.guest.running()&&(await pair.row())?.sandbox?.standby,'confirmed standby',90000,300);
  const resumes=()=>boat().calls.filter(c=>c.path.endsWith('/resume')).length;
  try {
    await until(async()=>/ses_notes/.test(await tool('list_agents')),'the sandbox announced its session',30000,300);
    await asleep();
    await check({pair,tool,asleep,resumes});
  } finally { await provider.stop(); await pair.cleanup(); }
}

test('an agent letter to a session on standby wakes its computer and arrives once', {timeout:180000}, () => standbyTools(async ({pair,tool,resumes}) => {
  await tool('send_message',{to:'ses_notes',text:'Add the new flag.'});
  const messages=()=>pair.guest.agents.prompts().filter(text=>text.includes('Add the new flag.'));
  await until(()=>messages().length,'the letter reached its session',60000,250);
  assert.equal(resumes(),1);
  assert.equal(messages().length,1);
}));

test('direct requests on standby use saved lists and only connecting for work wakes the sandbox', {timeout:360000}, () => standbyTools(async ({pair,tool,resumes}) => {
  await tool('list_sessions',{all:true});
  assert.match(await tool('computers_read',{computer:'Sandbox'}),/on standby/);
  assert.match(await tool('list_agents'),/ses_notes.*standby.*(ago|now)/);
  const models=await tool('list_models',{computer:'Sandbox'});
  assert.match(models,/on standby/);
  assert.match(models,/antigravity\/acp-test/);
  const projects=await tool('list_projects',{computer:'Sandbox'});
  assert.match(projects,/on standby/);
  assert.ok(projects.includes(path.join(pair.guest.env.HOME,'notes')),projects);
  assert.match(await tool('read_conversation',{of:'ses_notes'},true),/on standby/);
  assert.equal(resumes(),0);

  const wake=await pair.main.ask('POST',`kuvo/computers/${pair.key}/connect?wait=work`,{},120000);
  assert.equal(wake.status,202,wake.text);
  await until(async()=>pair.guest.running()&&(await pair.row())?.reach==='connected','the sandbox reconnected',60000,250);
  assert.match(await tool('read_conversation',{of:'ses_notes'}),/Write the release notes/);
  assert.equal(resumes(),1);

  // The account can still list a sandbox after the plan ends. It must stay stopped.
  assert.equal((await admin('POST',`/grants/${pair.grant}/revoke`)).status,200);
  await until(()=>pair.machine.state==='archived'&&!pair.guest.running()&&rentalRow(pair.key)?.ended_at!=null,
    'the revoked sandbox stopped and the account confirmed its files were saved',60000,300);
  // Computers uses the last account reading. Open Plans to learn of the
  // administrative change without waiting for the next periodic check.
  const plans=await pair.main.ask('GET','kuvo/account/subscriptions');
  assert.equal(plans.status,200,plans.text);
  await until(async()=>(await pair.row())?.sandbox?.state==='ended','Computers showed the ended plan',30000,300);
  assert.match(await tool('computers_read',{computer:'Sandbox'}),/Plan ended/);
  const unavailable=await tool('list_models',{computer:'Sandbox'},true);
  assert.match(unavailable,/plan ended/);
  assert.doesNotMatch(unavailable,/Nothing can wake|on standby|off or offline/);
  assert.equal(resumes(),1);
}));

test('changing a session queue on standby wakes its owner before forwarding the change', {timeout:300000}, () => standbyTools(async ({pair,resumes,asleep}) => {
  const hold=await pair.main.ask('POST','kuvo/sessions/ses_notes/queue/hold',{},150000);
  assert.equal(hold.status,200,hold.text);
  assert.deepEqual(hold.json,{held:[],paused:false},'an empty queue has nothing to hold');
  assert.equal(resumes(),1);
  await asleep();
  const wake={due:Math.floor(Date.now()/1000)+7200,note:'Finish the release notes.'};
  const changed=await pair.main.ask('POST','kuvo/wakes/ses_notes',wake,150000);
  assert.equal(changed.status,200,changed.text);
  const saved=await pair.guest.ask('GET','kuvo/wakes/ses_notes');
  assert.deepEqual(saved.json.wakes.map(row=>row.note),[wake.note]);
  assert.equal(resumes(),2);
}));
