// Real HTTP relay, setup lease roster and persistent custody store. Synthetic signing keys and
// opaque payloads stand in for peer-encrypted frames; time is injected.
import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { test, type TestContext } from 'node:test';
import { SetupLeases } from '../src/leases.ts';
import { Custody, type CustodyLimits, type WakeRental } from '../src/custody.ts';
import { createRelay } from '../src/relay.ts';

const sealed = (size:number) => Buffer.concat([Buffer.from([5,0,0,0,0]), randomBytes(size-5)]);
const identity = () => {
  const keys = generateKeyPairSync('ed25519');
  return { computer: randomBytes(32).toString('base64url'), sign: keys.publicKey.export({type:'spki',format:'der'}).subarray(-32).toString('base64url'), privateKey: keys.privateKey };
};
async function fixture(t: TestContext, limits: CustodyLimits = {}, wake?: WakeRental) {
  const root = mkdtempSync(join(tmpdir(), 'kuvo-custody-'));
  const sender = identity(), receiver = identity(), stranger = identity();
  const setup = `set_${randomBytes(16).toString('base64url')}`;
  const roster = { [sender.computer]: sender.sign, [receiver.computer]: receiver.sign };
  let now = Date.now();
  let relay: ReturnType<typeof createRelay> | undefined;
  let base = '';
  let custody: Custody;
  async function start() {
    await relay?.close();
    const leases = new SetupLeases(root, () => now);
    custody = new Custody(root, leases, () => now, limits, wake);
    relay = createRelay({ leases, custody });
    await new Promise<void>(resolve => relay!.server.listen(0,'127.0.0.1',resolve));
    base = `http://127.0.0.1:${(relay.server.address() as {port:number}).port}`;
  }
  async function post(who: typeof sender, action: string, fields: object = {}, path = '/custody', plain = false) {
    const body = Buffer.from(JSON.stringify({action, setup, computer:who.computer, sign:who.sign, at:now, ...fields}));
    const domain = path === '/custody' ? 'kuvo-link custody v1\0' : 'kuvo-link setup lease v1\0';
    const signature = sign(null, Buffer.concat([Buffer.from(domain), body]), who.privateKey).toString('base64url');
    const sent = JSON.stringify(plain ? {json:body.toString(),signature} : {data:body.toString('base64url'),signature});
    const res = await fetch(base+path,{method:'POST',headers:{'content-type':'application/json'},body:sent});
    const data = await res.json() as Record<string, any>;
    return { status: res.status, ...data, bytes:Buffer.byteLength(sent) } as {status:number; messages:any[]; expires:number; bytes:number};
  }
  await start();
  assert.equal((await post(sender,'claim',{term:0,bootstrap:true,high:0,roster},'/setup-lease')).status,200);
  t.after(async()=>{await relay?.close();rmSync(root,{recursive:true,force:true});});
  const hold = (id:string,payload:Buffer,who=sender) => post(who,'hold',{id,recipient:receiver.computer,payload:payload.toString('base64url')});
  return {record:join(root,'setup-leases',setup+'.json'),sender,receiver,stranger,post,hold,start,wakePending:()=>custody.wakePending(),advance:(ms:number)=>{now+=ms;}};
}

test('a hold encodes ciphertext once and shares its limits, expiry and receipt with older senders', async t => {
  const f = await fixture(t);
  const hold = (id:string, bytes:Buffer) => f.post(f.sender, 'hold',
    {id, recipient:f.receiver.computer, payload:bytes.toString('base64url')}, '/custody', true);
  const payload = sealed(12 * 1024);
  const first = await hold('message_1', payload);
  assert.equal(first.status, 201);
  f.advance(1000);
  const old = await f.hold('message_1', sealed(payload.length));
  assert.equal(old.status, 200);
  assert.equal(old.expires, first.expires);
  t.diagnostic(`12 KiB ciphertext in a signed hold: ${old.bytes} bytes before, ${first.bytes} now`);
  assert.ok(first.bytes < 17 * 1024 && old.bytes - first.bytes > 5 * 1024);
  assert.equal((await hold('message_2', sealed(24 * 1024 + 1))).status, 413);
  assert.equal((await hold('message_2', sealed(24 * 1024))).status, 201);
  await f.start();
  const legacy = await f.post(f.receiver, 'take');
  assert.equal(legacy.messages.length, 2);
  assert.equal(legacy.messages[0].payload, payload.toString('base64url'));
  assert.equal(legacy.messages[1].expires, first.expires);
  await f.post(f.receiver, 'ack', {sender:f.sender.computer, id:'message_1'});
  assert.equal((await hold('message_1', payload)).status, 200);
  assert.equal((await f.post(f.receiver, 'take')).messages.length, 1);
});

test('a plain signed request obeys the envelope, setup and global byte limits', async t => {
  const f = await fixture(t,{setupBytes:160, totalBytes:200});
  const send = (id:string, size:number, fields:object = {}) => f.post(f.sender,'hold',
    {id, recipient:f.receiver.computer, payload:sealed(size).toString('base64url'), ...fields}, '/custody', true);
  assert.equal((await send('message_1',80,{padding:'x'.repeat(36*1024)})).status,413);
  assert.equal((await send('message_1',80,{padding:'x'.repeat(48*1024)})).status,413);
  assert.equal((await send('message_1',81)).status,201);
  assert.equal((await send('message_2',80)).status,429);
  assert.equal((await f.hold('message_2',sealed(79))).status,201);
  const setup = `set_${randomBytes(16).toString('base64url')}`;
  const roster = {[f.sender.computer]:f.sender.sign,[f.receiver.computer]:f.receiver.sign};
  assert.equal((await f.post(f.sender,'claim',{setup,term:0,bootstrap:true,high:0,roster},'/setup-lease')).status,200);
  assert.equal((await send('message_3',53,{setup})).status,429);
});

test('a signed take can name the head already in hand without advancing or acknowledging it', async t => {
  const f = await fixture(t);
  const rows = [];
  for (let i=0; i<10; i++) {
    const id = 'message_'+i, bytes = sealed(12 * 1024);
    const {status,expires} = await f.hold(id,bytes);
    assert.equal(status,201);
    rows.push({sender:f.sender.computer,id,expires,payload:bytes.toString('base64url')});
  }
  const take = async (head:object|null) => (await f.post(f.receiver,'take',{head})).messages;
  assert.equal((await take(null)).length, 1);
  const {sender,id,expires} = rows[0];
  const head = {sender,id,expires};
  assert.deepEqual(await take(head), [head], 'the first payload is still in hand');
  assert.equal((await f.post(f.receiver,'take',{head:{id}})).status,400);
  assert.equal((await f.post(f.stranger,'take',{head})).status, 403);
  assert.equal((await f.post(f.sender,'take',{head,computer:f.receiver.computer},'/custody',true)).status,403);
  assert.equal((await f.post(f.sender,'ack',{sender,id,computer:f.receiver.computer},'/custody',true)).status,403);
  assert.deepEqual((await f.post(f.sender,'take',{head,recipient:f.receiver.computer})).messages, []);
  await f.post(f.sender,'ack',{sender,id});
  assert.deepEqual((await f.post(f.receiver,'take')).messages, rows, 'old readers and other signers cannot move the head by reading');
  await f.start();
  assert.deepEqual(await take(null), [rows[0]], 'after a failed commit or restart the payload is available again');
  assert.deepEqual(await take({...head, expires:expires-1}), [rows[0]]);
  assert.deepEqual(await take({...head, sender:f.receiver.computer}), [rows[0]]);
  assert.deepEqual(await take({...head, id:rows[1].id}), [rows[0]]);
  let bytes = 0;
  for (const row of rows) {
    const next = await take(null);
    assert.deepEqual(next, [row]);
    bytes += next[0].payload.length;
    assert.equal((await f.post(f.receiver,'ack',{sender,id:row.id})).status, 200);
  }
  assert.equal(bytes, 10 * 16 * 1024);
  assert.deepEqual(await take(null), []);
  f.advance(300_000);
  assert.equal((await f.hold(id,sealed(80))).status,201);
  assert.ok((await take(head))[0].payload,'a new hold of the same operation gets its own payload');
});

test('custody survives sender departure and relay restart; only the intended member can take and acknowledge',async t=>{
  const f=await fixture(t);
  const ciphertext=sealed(100);
  assert.equal((await f.hold('message_1',ciphertext)).status,201);
  const repeat=await f.hold('message_1',ciphertext);assert.equal(repeat.status,200);
  assert.equal((await f.post(f.stranger,'take')).status,403);
  assert.deepEqual((await f.post(f.sender,'take')).messages,[]);
  await f.start(); // the original HTTP sender is gone and even the relay process/store is reopened
  const held=await f.post(f.receiver,'take');
  assert.equal(held.status,200);
  assert.deepEqual(held.messages,[{sender:f.sender.computer,id:'message_1',expires:repeat.expires,payload:ciphertext.toString('base64url')}]);
  await f.post(f.sender,'ack',{sender:f.sender.computer,id:'message_1'});
  assert.equal((await f.post(f.receiver,'take')).messages.length,1);
  await f.post(f.receiver,'ack',{sender:f.sender.computer,id:'message_1'});
  assert.deepEqual((await f.post(f.receiver,'take')).messages,[]);
  assert.equal((await f.hold('message_1',ciphertext)).status,200);
  assert.deepEqual((await f.post(f.receiver,'take')).messages,[]);
});

test('custody enforces per-message, per-setup byte/count and expiry limits',async t=>{
  const f=await fixture(t,{messageBytes:100,setupBytes:155,setupCount:2,totalBytes:1000,totalCount:20,ttlMs:1000});
  assert.equal((await f.hold('message_1',sealed(101))).status,413);
  assert.equal((await f.hold('message_1',sealed(100))).status,201);
  assert.equal((await f.hold('message_2',sealed(56))).status,429);
  assert.equal((await f.hold('message_2',sealed(55))).status,201);
  assert.equal((await f.hold('message_3',sealed(53))).status,429);
  assert.equal((await f.post(f.receiver,'take')).messages.length,2);
  await f.post(f.receiver,'ack',{sender:f.sender.computer,id:'message_1'});
  assert.equal((await f.hold('message_3',sealed(53))).status,429, 'receipt count is bounded even after ciphertext deletion');
  f.advance(1000);
  assert.deepEqual((await f.post(f.receiver,'take')).messages,[]);
  assert.equal((await f.hold('message_3',sealed(53))).status,201);
});

test('a batch expires at the first pending cutoff, and re-encryption cannot extend it', async t => {
  const f = await fixture(t);
  const first = await f.hold('message_1', sealed(80));
  f.advance(1000);
  const second = await f.hold('message_2', sealed(80));
  assert.equal(second.expires, first.expires);
  assert.equal((await f.hold('message_1',sealed(80))).expires,first.expires);
  f.advance(5*60_000-1000);
  assert.deepEqual((await f.post(f.receiver,'take')).messages,[]);
});

test('wake receipts cover only the rows in that attempt, and a lost wake retries after restart', async t => {
  let calls=0;
  let unblock!: (accepted: boolean)=>void;
  let entered!: ()=>void;
  const started = new Promise<void>(resolve=>{entered=resolve;});
  const release = new Promise<boolean>(resolve=>{unblock=resolve;});
  let available = false;
  const f = await fixture(t,{},async()=>{
    calls++;
    if(calls===1){entered();return release;}
    return available;
  });
  assert.equal((await f.hold('message_1',sealed(80))).status,201);
  await started;
  assert.equal((await f.hold('message_2',sealed(80))).status,201);
  unblock(true);
  await f.wakePending();
  await f.wakePending(); // second row was not covered by first response, this wake fails
  assert.equal(calls,2);
  await f.start();
  available=true;
  await f.wakePending();
  assert.equal(calls,3);
  await f.wakePending();
  assert.equal(calls,3,'successful wake confirmation is durable');
});

test('the relay-wide limit cannot be bypassed by opening another setup', async t => {
  const f=await fixture(t,{totalCount:1,totalBytes:1000,setupCount:32});
  assert.equal((await f.hold('message_1',sealed(80))).status,201);
  const setup2=`set_${randomBytes(16).toString('base64url')}`;
  const roster={[f.sender.computer]:f.sender.sign,[f.receiver.computer]:f.receiver.sign};
  assert.equal((await f.post(f.sender,'claim',{setup:setup2,term:0,bootstrap:true,high:0,roster},'/setup-lease')).status,200);
  assert.equal((await f.post(f.sender,'hold',{setup:setup2,id:'message_2',recipient:f.receiver.computer,payload:sealed(80).toString('base64url')})).status,429);
});

test('a member removed from the signing roster cannot recover ciphertext or wake a computer', async t => {
  const f=await fixture(t);
  assert.equal((await f.hold('message_1',sealed(80))).status,201);
  f.advance(1);
  const roster={[f.sender.computer]:f.sender.sign};
  assert.equal((await f.post(f.sender,'renew',{term:1,high:0,roster},'/setup-lease')).status,200);
  assert.equal((await f.post(f.receiver,'take')).status,403);
  assert.equal((await f.hold('message_2',sealed(80))).status,403);
});

test('explicit view wake is signed, coalesced and leaves no held message', async t => {
  let calls=0;
  const f=await fixture(t,{},async()=>{calls++;return true;});
  const wake=()=>f.post(f.sender,'wake',{recipient:f.receiver.computer});
  assert.equal((await f.post(f.stranger,'wake',{recipient:f.receiver.computer})).status,403);
  assert.equal((await f.post(f.sender,'wake',{recipient:f.stranger.computer})).status,403);
  assert.equal((await wake()).status,202);
  assert.equal((await wake()).status,202);
  assert.equal(calls,1);
  assert.deepEqual((await f.post(f.receiver,'take')).messages,[]);
  f.advance(10_000);assert.equal((await wake()).status,202);assert.equal(calls,2);
});

test('a temporarily unreadable roster delays wakes and delivery without losing custody', async t => {
  let wakes = 0;
  const f = await fixture(t, {}, async () => { wakes++; return false; });
  const bytes = sealed(80);
  const receipt = await f.hold('message_1', bytes);
  assert.equal(receipt.status, 201);
  const record = readFileSync(f.record);
  const before = wakes;
  writeFileSync(f.record, '{');
  await f.wakePending();
  assert.equal(wakes, before);
  const unavailable = await f.post(f.receiver, 'take');
  writeFileSync(f.record, record);
  await f.wakePending();
  assert.equal(wakes, before + 1);
  assert.equal(unavailable.status, 503);
  assert.deepEqual((await f.post(f.receiver, 'take')).messages, [
    { sender: f.sender.computer, id: 'message_1', payload: bytes.toString('base64url'), expires: receipt.expires },
  ]);
});

test('a wake round discards messages for a removed recipient even if it rejoins', async t => {
  const f = await fixture(t, {}, async () => false);
  assert.equal((await f.hold('message_1', sealed(80))).status, 201);
  const roster = { [f.sender.computer]: f.sender.sign };
  f.advance(1);
  assert.equal((await f.post(f.sender, 'renew', {term:1, high:0, roster}, '/setup-lease')).status, 200);
  await f.wakePending();
  f.advance(1);
  roster[f.receiver.computer] = f.receiver.sign;
  assert.equal((await f.post(f.sender, 'renew', {term:1, high:0, roster}, '/setup-lease')).status, 200);
  assert.deepEqual((await f.post(f.receiver, 'take')).messages, []);
});
