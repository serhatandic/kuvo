// Real HTTP relay, setup lease roster and persistent custody store. Synthetic signing keys and
// opaque payloads stand in for peer-encrypted frames; time is injected.
import assert from 'node:assert/strict';
import { generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { DatabaseSync } from 'node:sqlite';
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
    const body = Buffer.from(JSON.stringify({action, setup, computer:who.computer, sign:action === 'receipt' ? undefined : who.sign, at:now, ...fields}));
    const domain = path === '/custody' ? 'kuvo-link custody v1\0' : 'kuvo-link setup lease v1\0';
    const signature = sign(null, Buffer.concat([Buffer.from(domain), body]), who.privateKey).toString('base64url');
    const sent = JSON.stringify(plain ? {json:body.toString(),signature} : {data:body.toString('base64url'),signature});
    const res = await fetch(base+path,{method:'POST',headers:{'content-type':'application/json'},body:sent});
    const received = await res.text();
    const data = JSON.parse(received || '{}') as Record<string, any>;
    if (action === 'hold' && data.held) {
      const old = JSON.stringify({held:true,expires:data.expires});
      if (!plain) assert.equal(received, old);
      else assert.ok(Buffer.byteLength(received) <= Buffer.byteLength(old) + 21);
    }
    return { status: res.status, ...data, received:Buffer.byteLength(received), bytes:Buffer.byteLength(sent) } as {status:number; messages:any[]; expires:number; bytes:number; held?:boolean; wake?:string; state?:string; receipt?:string; received:number};
  }
  await start();
  assert.equal((await post(sender,'claim',{term:0,bootstrap:true,high:0,roster},'/setup-lease')).status,200);
  t.after(async()=>{await relay?.close();rmSync(root,{recursive:true,force:true});});
  const hold = (id:string,payload:Buffer,who=sender) => post(who,'hold',{id,recipient:receiver.computer,payload:payload.toString('base64url')});
  const plain = (id:string) => post(sender,'hold',{id,recipient:receiver.computer,payload:sealed(80).toString('base64url')}, '/custody', true);
  return {setup,plain,store:join(root,'custody.sqlite'),record:join(root,'setup-leases',setup+'.json'),sender,receiver,stranger,post,hold,start,wakePending:()=>custody.wakePending(),advance:(ms:number)=>{now+=ms;}};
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

for (const accepted of [false, true]) {
  test('a broker that '+(accepted ? 'accepts but the computer stays away' : 'refuses')+' hears a hold only once', async t => {
    let calls = 0;
    const f = await fixture(t, {}, async () => { calls++; return accepted; });
    const first = await f.plain('message_1');
    assert.equal(first.status, 201);
    assert.equal(first.held, true);
    for (let round = 0; round < 12; round++) {
      f.advance(5_000);
      await f.wakePending();
      const repeat = await f.hold('message_1', sealed(80));
      assert.equal(repeat.status, 200);
      assert.equal(repeat.expires, first.expires);
      assert.equal(repeat.wake, undefined, 'no extra fields for an older box');
    }
    assert.equal(calls, 1, 'neither a relay sweep nor a duplicate may retry the wake');
    assert.equal(first.wake, accepted ? 'accepted' : 'refused');
    await f.start();
    await f.wakePending();
    const duplicate = await f.plain('message_1');
    assert.equal(duplicate.status, 200);
    assert.equal(duplicate.wake, first.wake);
    assert.equal(duplicate.expires, first.expires);
    assert.equal(calls, 1);
    const wake = await f.post(f.sender, 'wake', {recipient:f.receiver.computer});
    assert.equal(wake.status, accepted ? 202 : 503);
    assert.equal(calls, 2, 'the sender can ask again explicitly');
    assert.equal((await f.post(f.receiver, 'take')).messages.length, 1);
    f.advance(240_000);
    await f.wakePending();
    assert.equal(calls, 2, 'expiry alone does nothing');
    assert.equal((await f.hold('message_1', sealed(80))).status, 201);
    await f.wakePending();
    assert.equal(calls, 3, 'even an older sender gets a new wake after expiry');
  });
}

test('an older sender gets one wake even when its broker refuses and the relay restarts', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; return false; });
  const first = await f.hold('message_1', sealed(80));
  assert.equal(first.status, 201);
  assert.equal(first.wake, undefined);
  await f.start();
  for (let i = 0; i < 3; i++) {
    f.advance(5_000);
    await f.wakePending();
    assert.equal((await f.hold('message_1', sealed(80))).expires, first.expires);
  }
  assert.equal(calls, 1);
  assert.equal((await f.plain('message_1')).wake, 'refused');
});

test('a slow broker cannot block custody, duplicate wakes or decide the next hold', {timeout: 4500}, async t => {
  let calls = 0;
  let release!: (answer:boolean)=>void;
  const blocked = new Promise<boolean>(resolve => { release=resolve; });
  const f = await fixture(t, {}, async () => ++calls === 1 ? blocked : false);
  try {
    const first = await f.plain('message_1');
    assert.equal(first.status, 201);
    assert.equal(first.wake, 'pending');
    assert.equal((await f.plain('message_1')).wake, 'pending');
    assert.equal((await f.plain('message_2')).wake, 'pending');
    assert.equal((await f.post(f.receiver, 'take')).messages.length, 2);
    assert.equal(calls, 1);
    f.advance(300_000);
    assert.equal((await f.plain('message_1')).wake, 'refused');
  } finally { release(true); }
  await f.wakePending();
  assert.equal(calls, 2);
  assert.equal((await f.plain('message_1')).wake, 'refused');
});

test('ten holds and a direct start share the same wake for ten seconds', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; return true; });
  const wake = () => f.post(f.sender, 'wake', {recipient:f.receiver.computer});
  for (let i=0; i<10; i++) assert.equal((await f.plain('message_'+i)).wake, 'accepted');
  f.advance(9_999);
  assert.equal((await wake()).status, 202);
  assert.equal(calls, 1);
  f.advance(1);
  assert.equal((await wake()).status, 202);
  assert.equal((await f.plain('message_10')).wake, 'accepted');
  assert.equal(calls, 2);
  assert.equal((await f.post(f.receiver, 'take')).messages.length, 11);
});

test('a missing broker is distinct from a refused wake and does not refuse storage', async t => {
  const f = await fixture(t);
  const receipt = await f.plain('message_1');
  assert.equal(receipt.status, 201);
  assert.equal(receipt.wake, 'unavailable');
  assert.equal((await f.post(f.receiver, 'take')).messages.length, 1);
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

test('a temporarily unreadable roster delays delivery without losing custody or repeating a wake', async t => {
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
  assert.equal(wakes, before);
  assert.equal(unavailable.status, 503);
  assert.deepEqual((await f.post(f.receiver, 'take')).messages, [
    { sender: f.sender.computer, id: 'message_1', payload: bytes.toString('base64url'), expires: receipt.expires },
  ]);
});

test('a removed recipient cannot recover held messages by rejoining between sweeps', async t => {
  const f = await fixture(t, {}, async () => true);
  assert.equal((await f.hold('message_1', sealed(80))).status, 201);
  const roster = { [f.sender.computer]: f.sender.sign };
  f.advance(1);
  assert.equal((await f.post(f.sender, 'renew', {term:1, high:0, roster}, '/setup-lease')).status, 200);
  f.advance(1);
  roster[f.receiver.computer] = f.receiver.sign;
  assert.equal((await f.post(f.sender, 'renew', {term:1, high:0, roster}, '/setup-lease')).status, 200);
  assert.deepEqual((await f.post(f.receiver, 'take')).messages, []);
});

test('a signed hold can join an earlier start after ten seconds without waking again', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; return true; });
  const join = (id:string, wake:unknown) => f.post(f.sender,'hold',
    {id, recipient:f.receiver.computer, payload:sealed(80).toString('base64url'), wake}, '/custody', true);
  const first = await f.plain('message_1');
  f.advance(11_000);
  const second = await join('message_2', false);
  assert.equal(second.status, 201);
  assert.equal(second.expires, first.expires);
  await f.wakePending();
  assert.equal(calls, 1, 'the sender has not reserved a second start');
  assert.equal(second.wake, 'unavailable');
  assert.equal((await join('message_1', false)).wake, 'accepted', 'a lost answer still describes the first hold');
  assert.equal((await join('message_3', 'false')).status, 400);
  await f.start();
  assert.equal((await f.plain('message_2')).wake, 'unavailable');
  await f.wakePending();
  assert.equal(calls, 1);
  assert.deepEqual((await f.post(f.receiver, 'take')).messages.map(row => row.id), ['message_1','message_2']);
  assert.equal((await join('message_3', true)).wake, 'accepted');
  assert.equal(calls, 2);
});

test('existing held rows and an interrupted wake survive an upgrade without replaying the broker', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; return true; });
  for (let i=0; i<3; i++) await f.hold('message_'+i, sealed(80));
  await f.wakePending();
  const db = new DatabaseSync(f.store);
  try {
    db.exec(`UPDATE held SET woken=0, attempts=7 WHERE id='message_0';
             UPDATE held SET woken=1, attempts=1 WHERE id='message_1';
             UPDATE held SET woken=3 WHERE id='message_2';`);
  } finally { db.close(); }
  const before = calls;
  await f.start();
  await f.wakePending();
  for (const [i, expected] of ['unavailable', 'accepted', 'unavailable'].entries()) {
    const reply = await f.plain('message_'+i);
    assert.equal(reply.status, 200);
    assert.equal(reply.wake, expected);
  }
  assert.equal(calls, before);
  assert.equal((await f.post(f.receiver, 'take')).messages.length, 3);
});

test('losing the broker connection leaves a durable hold with no automatic retry', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; throw new Error('connection closed'); });
  const receipt = await f.plain('message_1');
  assert.equal(receipt.status, 201);
  assert.equal(receipt.wake, 'unavailable');
  f.advance(11_000);
  await f.wakePending();
  assert.equal((await f.plain('message_1')).wake, 'unavailable');
  assert.equal(calls, 1);
  assert.equal((await f.post(f.receiver, 'take')).messages.length, 1);
});

test('readmission retires old custody even if a restart interrupted removal', async t => {
  let calls = 0;
  const f = await fixture(t, {}, async () => { calls++; return true; });
  const hold = await f.plain('message_1');
  const roster = { [f.sender.computer]: f.sender.sign };
  f.advance(1);
  assert.equal((await f.post(f.sender,'renew',{term:1,high:0,roster},'/setup-lease')).status,200);
  // The old relay saved the removal, then stopped before discarding the row.
  const db = new DatabaseSync(f.store);
  try {
    db.prepare('INSERT OR REPLACE INTO held(setup,sender,recipient,id,payload,expires,woken) VALUES(?,?,?,?,?,?,1)')
      .run(f.setup, f.sender.computer, f.receiver.computer, 'message_1', sealed(80), hold.expires);
  } finally { db.close(); }
  await f.start();
  assert.equal((await f.post(f.receiver,'take')).status,403);
  f.advance(1);
  roster[f.receiver.computer] = f.receiver.sign;
  assert.equal((await f.post(f.sender,'renew',{term:1,high:0,roster},'/setup-lease')).status,200);
  const take = await f.post(f.receiver,'take');
  assert.equal(take.status,200);
  assert.deepEqual(take.messages, []);
  assert.equal(calls, 1);
});

test('a sender can recover a sealed owner decision without another upload or wake', async t => {
  let starts = 0;
  const f = await fixture(t, {}, async () => { starts++; return true; });
  const id = randomBytes(32).toString('base64url');
  const receipt = sealed(4096).toString('base64url');
  const read = () => f.post(f.sender, 'receipt', {recipient:f.receiver.computer, id}, '/custody', true);
  const ack = (value:string) => f.post(f.receiver,'ack',{sender:f.sender.computer,id,receipt:value},'/custody',true);
  assert.equal((await read()).state, 'missing');
  const held = await f.plain(id);
  const before = await read();
  assert.equal(before.state, 'held');
  assert.equal(before.expires, held.expires);
  const release = await ack(receipt);
  assert.equal(release.status, 200);
  assert.deepEqual((await f.post(f.receiver,'take')).messages, []);
  await ack(sealed(80).toString('base64url'));
  const taken = await read();
  assert.equal(taken.state, 'taken');
  assert.equal(taken.receipt, receipt);
  assert.equal(taken.expires, undefined);
  t.diagnostic('signed receipt request '+taken.bytes+' bytes, held reply '+before.received+' bytes, maximum taken reply '+taken.received+' bytes');
  assert.ok(taken.bytes < 390 && before.received < 60 && taken.received < 5500);
  await f.start();
  f.advance(300_000);
  assert.equal((await f.hold(id, sealed(80))).status, 200);
  assert.equal((await read()).receipt, receipt);
  assert.equal(starts, 1);
  f.advance(86_400_000-300_000);
  assert.equal((await read()).state, 'missing');
  assert.equal((await f.plain(id)).status, 201);
  assert.equal(starts, 2);
});

test('an invalid owner decision cannot release a draft or manufacture a receipt', async t => {
  const f = await fixture(t);
  const id = 'message_1';
  const fields = {sender:f.sender.computer,id};
  const read = () => f.post(f.sender,'receipt',{recipient:f.receiver.computer,id});
  const receipt = sealed(100).toString('base64url');
  await f.post(f.receiver,'ack',{...fields,receipt});
  assert.equal((await read()).state, 'missing');
  await f.plain(id);
  for (const [bad,status] of [[sealed(4097).toString('base64url'),413],['!',400],[sealed(52).toString('base64url'),400],[Buffer.alloc(80).toString('base64url'),400],[false,400]]) {
    assert.equal((await f.post(f.receiver,'ack',{...fields,receipt:bad})).status,status);
  }
  assert.equal((await f.post(f.receiver,'take')).messages.length, 1);
  await f.post(f.receiver,'ack',fields);
  const bare = await read();
  assert.equal(bare.state,'taken');
  assert.equal(bare.receipt,undefined);
  f.advance(300_000);
  assert.equal((await read()).state, 'missing');
});

test('only the original pair can leave and recover the decision, until either leaves the setup', async t => {
  const f = await fixture(t);
  const id='message_1', receipt=sealed(96).toString('base64url');
  const roster = {[f.sender.computer]:f.sender.sign,[f.receiver.computer]:f.receiver.sign,[f.stranger.computer]:f.stranger.sign};
  const renew = async () => {
    f.advance(1);
    assert.equal((await f.post(f.sender,'renew',{roster,term:1,high:0},'/setup-lease')).status,200);
  };
  await renew();
  const read = (who=f.sender,recipient=f.receiver.computer) => f.post(who,'receipt',{id,recipient});
  await f.plain(id);
  await f.post(f.stranger,'ack',{id,sender:f.sender.computer,receipt});
  assert.equal((await read()).state,'held');
  await f.post(f.receiver,'ack',{id,sender:f.sender.computer,receipt});
  assert.equal((await read()).receipt,receipt);
  assert.equal((await read(f.stranger)).state,'missing');
  assert.equal((await read(f.sender,f.stranger.computer)).state,'missing');
  assert.equal((await read(f.receiver,f.sender.computer)).state,'missing');
  assert.equal((await f.post(f.sender,'hold',{recipient:f.stranger.computer,id,payload:sealed(80).toString('base64url')})).status,409);
  delete roster[f.receiver.computer];
  await renew();
  assert.equal((await read()).status,403);
  roster[f.receiver.computer]=f.receiver.sign;
  await renew();
  assert.equal((await read()).state,'missing');
});

test('a late ack for a removed sender lets the owner take the next sender’s draft', async t => {
  const f = await fixture(t);
  const roster = {[f.sender.computer]:f.sender.sign,[f.receiver.computer]:f.receiver.sign,[f.stranger.computer]:f.stranger.sign};
  const renew = async () => {
    f.advance(1);
    assert.equal((await f.post(f.sender,'renew',{roster,term:1,high:0},'/setup-lease')).status,200);
  };
  await renew();
  const id = 'message_1';
  assert.equal((await f.hold(id,sealed(80),f.stranger)).status,201);
  const take = async () => (await f.post(f.receiver,'take',{head:null})).messages[0].sender;
  assert.equal(await take(), f.stranger.computer);
  delete roster[f.stranger.computer];
  await renew();
  await f.plain(id);
  const ack = {id,sender:f.stranger.computer,receipt:sealed(80).toString('base64url')};
  assert.equal((await f.post(f.stranger,'ack',ack)).status,403);
  assert.equal((await f.post(f.receiver,'ack',ack)).status,200);
  assert.equal(await take(), f.sender.computer);
  roster[f.stranger.computer] = f.stranger.sign;
  await renew();
  assert.equal((await f.post(f.stranger,'receipt',{id,recipient:f.receiver.computer})).state,'missing');
});

test('only the newest decisions survive independently of the pending draft budget', async t => {
  const f = await fixture(t,{setupCount:2,totalCount:3,ttlMs:100});
  const setup2='set_'+randomBytes(16).toString('base64url');
  const roster = {[f.sender.computer]:f.sender.sign,[f.receiver.computer]:f.receiver.sign};
  assert.equal((await f.post(f.sender,'claim',{setup:setup2,term:0,bootstrap:true,high:0,roster},'/setup-lease')).status,200);
  const read = async (id:string, setup=f.setup) => (await f.post(f.sender,'receipt',{setup,recipient:f.receiver.computer,id})).state;
  const decide = async (id:string, setup=f.setup) => {
    const msg = {setup,id,recipient:f.receiver.computer,payload:sealed(80).toString('base64url')};
    assert.equal((await f.post(f.sender,'hold',msg)).status,201);
    await f.post(f.receiver,'ack',{setup,id,sender:f.sender.computer,receipt:sealed(80).toString('base64url')});
    f.advance(101);
    assert.equal(await read(id,setup),'taken');
  };
  await decide('message_1');
  await decide('message_2');
  await decide('message_3');
  assert.equal(await read('message_1'),'missing');
  await decide('message_4',setup2);
  await decide('message_5',setup2);
  assert.equal(await read('message_2'),'missing');
  assert.equal(await read('message_3'),'taken');
  assert.equal(await read('message_4',setup2),'taken');
  assert.equal((await f.plain('message_6')).status,201);
  assert.equal((await f.plain('message_7')).status,201);
});

test('an interrupted decision write leaves the ciphertext available for another take', async t => {
  const f = await fixture(t);
  const id = 'message_1';
  const receipt = sealed(80).toString('base64url');
  await f.plain(id);
  const db = new DatabaseSync(f.store);
  try {
    db.exec("CREATE TRIGGER full BEFORE INSERT ON decisions BEGIN SELECT RAISE(ABORT,'disk full'); END");
    const ack = () => f.post(f.receiver,'ack',{id,sender:f.sender.computer,receipt});
    assert.equal((await ack()).status,503);
    assert.equal((await f.post(f.receiver,'take')).messages.length,1);
    db.exec("DROP TRIGGER full");
    assert.equal((await ack()).status,200);
    assert.equal((await f.post(f.receiver,'take')).messages.length,0);
  } finally { db.close(); }
});
