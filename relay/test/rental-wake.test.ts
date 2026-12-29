// Real account, Creem/Boat stand-ins, real signed relay custody. The guest's heartbeat and the
// sender/receiver's identities are simulated; actual engine acceptance is a separate Rust path.
import assert from 'node:assert/strict';
import { createHmac, createPublicKey, diffieHellman, generateKeyPairSync, randomBytes, sign, type KeyObject } from 'node:crypto';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { it } from 'node:test';
import { boat, buy, call, clock, MINUTE, minuteJob, serviceBase, setCapacity, signIn, useService } from '../../account/test/http.ts';
import { Custody, wakeClient } from '../src/custody.ts';
import { SetupLeases } from '../src/leases.ts';
import { createRelay } from '../src/relay.ts';

useService({}, true);
it('a held encrypted send wakes the rental after its sender leaves, and the receiver releases custody', async t => {
  await setCapacity(2);
  const token = await signIn('renter@example.com');
  const { sandboxId } = await buy(token,'starter');
  const guest = generateKeyPairSync('x25519');
  const keyText = (key: KeyObject) => key.export({format:'der',type:'spki'}).subarray(-32).toString('base64url');
  const receiverKey = keyText(guest.publicKey);
  const senderKey = randomBytes(32).toString('base64url');
  const sender = generateKeyPairSync('ed25519'), receiver = generateKeyPairSync('ed25519');
  const setup = `set_${randomBytes(16).toString('base64url')}`;
  const path = `/v1/rentals/${sandboxId}`;
  await call('POST',`${path}/bind`,{token,body:{setupId:setup}});
  await minuteJob();
  const machine = [...boat().machines.values()][0];
  const claim = await call('POST',`${path}/claim`,{body:{claim:machine.env.KUVO_RENTAL_CLAIM,computerKey:receiverKey}});
  assert.equal(claim.status,200);
  await call('POST',`${path}/bind`,{token,body:{setupId:setup,computerKey:receiverKey,invitation:'opaque'}});
  assert.equal((await call('POST',`${path}/joined`,{token,body:{setupId:setup,computerKey:receiverKey}})).status,200);
  const broker = createPublicKey({key:Buffer.concat([Buffer.from('302a300506032b656e032100','hex'),Buffer.from(claim.json.brokerKey,'base64url')]),type:'spki',format:'der'});
  const secret = diffieHellman({privateKey:guest.privateKey,publicKey:broker}).toString('hex');
  let nonce=0;
  async function heartbeat(drained:boolean) {
    const at=clock.now(); nonce++;
    const proof=createHmac('sha256',secret).update(JSON.stringify(['rental-heartbeat-v1',sandboxId,nonce,at,0,null,drained,true,0])).digest('hex');
    assert.equal((await call('POST',`${path}/heartbeat`,{body:{nonce,at,revision:0,deadline:null,drained,joined:true,demandRevision:0,proof}})).status,200);
  }
  await heartbeat(false); clock.advance(15*MINUTE); await heartbeat(true); await minuteJob(); await minuteJob();
  assert.equal(machine.state,'archived');
  const folder=mkdtempSync(join(tmpdir(),'kuvo-rental-custody-'));
  const leases=new SetupLeases(folder,()=>clock.now());
  const custody=new Custody(folder,leases,()=>clock.now(),{},wakeClient(new URL(`${serviceBase()}/v1/rentals/wake-from-relay`),'test-wake-secret-0123456789abcdefgh'));
  const relay=createRelay({leases,custody});
  await new Promise<void>(resolve=>relay.server.listen(0,'127.0.0.1',resolve));
  t.after(async()=>{await relay.close();rmSync(folder,{recursive:true,force:true});});
  const base=`http://127.0.0.1:${(relay.server.address() as {port:number}).port}`;
  async function request(who:typeof sender, computer:string, httpPath:string, fields:object) {
    const data=Buffer.from(JSON.stringify({setup,computer,sign:keyText(who.publicKey),at:clock.now(),...fields}));
    const domain=httpPath==='/custody'?'kuvo-link custody v1\0':'kuvo-link setup lease v1\0';
    const response=await fetch(`${base}${httpPath}`,{method:'POST',body:JSON.stringify({data:data.toString('base64url'),signature:sign(null,Buffer.concat([Buffer.from(domain),data]),who.privateKey).toString('base64url')})});
    return {status:response.status,json:await response.json() as any};
  }
  assert.equal((await request(sender,senderKey,'/setup-lease',{action:'claim',term:0,bootstrap:true,high:0,roster:{[senderKey]:keyText(sender.publicKey),[receiverKey]:keyText(receiver.publicKey)}})).status,200);
  const log = t.mock.method(console, 'log', () => {});
  const heldAt = new Date(clock.now()).toISOString();
  const ciphertext = Buffer.concat([Buffer.from([5,0,0,0,0]),randomBytes(150)]).toString('base64url');
  assert.equal((await request(sender,senderKey,'/custody',{action:'hold',recipient:receiverKey,id:'operation_1',payload:ciphertext})).status,201);
  // Wait for the single broker call already in progress.
  await custody.wakePending(); await minuteJob();
  assert.equal(machine.state,'ready');
  const received=await request(receiver,receiverKey,'/custody',{action:'take'});
  assert.equal(received.status,200);
  assert.equal(received.json.messages.length,1);
  assert.equal(received.json.messages[0].payload,ciphertext);
  assert.equal((await request(receiver,receiverKey,'/custody',{action:'ack',sender:senderKey,id:'operation_1'})).status,200);
  assert.deepEqual((await request(receiver,receiverKey,'/custody',{action:'take'})).json.messages,[]);
  clock.advance(10_000);
  const now = new Date(clock.now()).toISOString();
  assert.equal((await request(sender,senderKey,'/custody',{action:'wake',recipient:receiverKey,held:true,kind:'private text'})).status,202);
  assert.deepEqual(log.mock.calls.map(call => call.arguments), [
    [`${heldAt} ${sandboxId} held message`],
    [`${now} ${sandboxId} plain wake`],
  ]);
});
