// Opt-in process scenario: real account, Boat stand-in, real signed relay, two real Rust residents,
// and a scripted coding agent. The stand-in represents provider stop/start by stopping and
// starting the resident; the real guest deliberately never claims drain-ready until fencing lands.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { test } from 'node:test';
import { boat, clock, mail, minuteJob, pay, serviceBase, setCapacity, useService } from '../../account/test/http.ts';
import { boxBinary, boxCommand, isolatedEnv, privateHome, request, scratch, startBox, until, write } from '../../protocol/conformance/adapter.mjs';
import { agentsOn } from '../../protocol/conformance/acp.mjs';
import { stopFixtureHolders } from '../../protocol/conformance/claude.mjs';
import { standInEngine } from '../../protocol/conformance/engine.mjs';
import { SetupLeases } from '../src/leases.ts';
import { Custody, wakeClient } from '../src/custody.ts';
import { createRelay } from '../src/relay.ts';

useService({}, true, false); // The fixture's resident talks directly to the local HTTP listener.
test('a rented Rust computer enrolls through the encrypted invitation and accepts held sends after the sender leaves', {timeout:180000}, async t => {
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
  await pay(hold.json.checkoutUrl);
  await until(async()=>{await minuteJob();return boat().machines.size===1;},'main bound paid rental to setup',30000,100);
  const machine=[...boat().machines.values()][0];
  const guest=await computer('Rental',{...machine.env,KUVO_RENTAL_BROKER:serviceBase()});
  const installer=boxCommand(binary,guest.home,guest.env,relay,['install','--rental-join']);children.push(installer);
  installer.child.stdin.end();
  const joined=await installer.exited; assert.equal(joined.code,0,installer.log());
  const session='ses_rented';guest.agents.seed(session,{directory:guest.home});
  let guestBox=guest.start();let guestRecord=await guestBox.ready();
  const guestAsk=(method,route,body)=>request(guestRecord,method,route,body,{'x-kuvo-from':'app'});
  const member=(await guestAsk('GET','kuvo/setup')).json;assert.equal(member.setup,setup);
  const key=member.you.key;
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.sandbox?.state==='ready'), 'main confirmed rental membership',30000,100);
  await until(async()=> (await ask('GET',`kuvo/sessions/${session}/submissions?scope=1`)).json?.currentOwner===key,'main learned guest session',30000,100);
  // Simulate provider stop; the guest does not provide an unsafe drain-ready signal yet.
  await guestBox.stop();machine.state='archived';await minuteJob();
  await until(async()=> (await ask('GET','kuvo/computers')).json?.computers?.some(row=>row.key===key&&row.reach==='away'),'guest away',30000,100);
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
  } finally { await cleanup(); }
});
