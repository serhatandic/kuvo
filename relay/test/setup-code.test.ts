import assert from 'node:assert/strict';
import { test, type TestContext } from 'node:test';
import type { AddressInfo } from 'node:net';
import { createRelay } from '../src/relay.ts';

const id = 'A'.repeat(43), owner = 'B'.repeat(43), reader = 'C'.repeat(43);
const claim = { reader, key: 'D'.repeat(43), proof: 'E'.repeat(43), name: 'studio', system: 'Linux' };
const decision = { owner, key: claim.key, sealed: 'F'.repeat(500) };

async function scenario(t: TestContext) {
  let now = Date.now();
  const relay = createRelay({ setupClock: () => now });
  await new Promise<void>(resolve => relay.server.listen(0, '127.0.0.1', resolve));
  t.after(() => relay.close());
  const url = 'http://127.0.0.1:' + (relay.server.address() as AddressInfo).port + '/setup-code';
  async function post(action: string, fields = {}): Promise<Record<string, unknown>> {
    const response = await fetch(url, {method: 'POST', headers: {'content-type':'application/json','x-forwarded-for':'192.0.2.1'}, body: JSON.stringify({action, id, ...fields})});
    if (response.status === 204) {
      assert.equal(await response.text(), '');
      return {};
    }
    assert.equal(response.status, 200);
    return response.json() as Promise<Record<string, unknown>>;
  }
  const register = {owner, expires: now + 900_000};
  assert.deepEqual(await post('register', register), {state:'waiting'});
  return { post, register, expire: () => { now += 900_000; } };
}

test('only the approved request can collect the invite, once', async t => {
  const {post, register} = await scenario(t);
  assert.equal((await post('register', {...register, owner:reader})).state, 'used');
  assert.equal((await post('claim', claim)).state, 'waiting');
  assert.equal((await post('claim', {...claim, reader:owner})).state, 'used');
  assert.deepEqual(await post('poll', {owner}), {state:'request', key:claim.key, proof:claim.proof, name:'studio', system:'Linux', source:'127.0.0.1'});
  assert.equal((await post('approve', {...decision,owner:reader})).state, 'wrong');
  assert.equal((await post('approve', {...decision,key:reader})).state, 'wrong');
  assert.deepEqual(await post('collect', {reader}), {state:'waiting'});
  assert.equal((await post('approve', decision)).state, 'approved');
  assert.equal((await post('collect', {reader:owner})).state, 'wrong');
  assert.deepEqual(await post('collect', {reader}), {state:'approved', sealed:decision.sealed});
  assert.equal((await post('collect', {reader})).state, 'used');
});

test('denial spends the code', async t => {
  const {post} = await scenario(t);
  await post('claim', claim);
  assert.equal((await post('deny', decision)).state, 'denied');
  assert.equal((await post('approve', decision)).state, 'used');
  assert.equal((await post('collect', {reader})).state, 'denied');
});
test('approval and collection both expire', async t => {
  const {post, expire} = await scenario(t);
  await post('claim', claim);
  expire();
  assert.equal((await post('approve', decision)).state, 'expired');
  assert.equal((await post('collect', {reader})).state, 'expired');
});
test('limits apply per code and across guesses from one source', async t => {
  const {post} = await scenario(t);
  await post('claim', claim);
  for(let i=0;i<3;i++) await post('claim', claim);
  assert.equal((await post('claim', claim)).state, 'limited');
  for(let i=0;i<6;i++) await post('claim', {...claim,id: String(i).repeat(43)});
  assert.equal((await post('claim', {...claim,id:reader})).state, 'limited');
});

test('an obsolete action cannot spend an unclaimed code', async t => {
  const {post} = await scenario(t);
  assert.equal((await post('long', {owner})).state, 'wrong');
  assert.equal((await post('claim', claim)).state, 'waiting');
});
test('an approved invite cannot be collected after its deadline', async t => {
  const {post, expire} = await scenario(t);
  await post('claim', claim);
  await post('approve', decision);
  expire();
  assert.deepEqual(await post('collect', {reader}), {state:'expired'});
});
test('two concurrent applicants cannot both receive the invite', async t => {
  const {post} = await scenario(t);
  const applicants = [claim, {...claim, key:'G'.repeat(43), reader:'H'.repeat(43)}];
  const replies = await Promise.all(applicants.map(a => post('claim', a)));
  assert.deepEqual(replies.map(r => r.state).sort(), ['used', 'waiting']);
  const winner = replies.findIndex(r => r.state === 'waiting');
  const request = await post('poll', {owner});
  assert.equal(request.key, applicants[winner].key);
  await post('approve', {...decision, key:request.key});
  assert.equal((await post('collect', {reader:applicants[1-winner].reader})).state, 'wrong');
  assert.equal((await post('collect', {reader:applicants[winner].reader})).sealed, decision.sealed);
});

test('only the applicant can withdraw, spending the code and ending approval', async t => {
  const {post} = await scenario(t);
  await post('claim', {...claim, v:2});
  assert.equal((await post('cancel', {reader:owner})).state, 'wrong');
  assert.equal((await post('poll', {owner})).v, 2);
  assert.deepEqual(await post('check', {owner}), {state:'waiting'});
  assert.equal((await post('cancel', {reader})).state, 'denied');
  assert.equal((await post('check', {owner})).state, 'used');
  assert.equal((await post('poll', {owner})).state, 'used');
  assert.equal((await post('approve', decision)).state, 'used');
  assert.equal((await post('collect', {reader})).state, 'used');
  assert.equal((await post('claim', claim)).state, 'used');
});

test('the two desktops share the former collection budget during a wait', async t => {
  const {post} = await scenario(t);
  const size = (body: unknown) => Buffer.byteLength(JSON.stringify(body));
  async function exchange(action: string, fields: object, state: string) {
    const reply = await post(action, fields);
    assert.deepEqual(reply, {state});
    return size({action, id, ...fields}) + size(reply);
  }
  const desktop = {...claim, v:2};
  assert.deepEqual(await post('claim', desktop), {});
  const {v, ...request} = await post('poll', {owner});
  assert.equal(v, 2);
  const marker = size({...request, v}) - size(request);
  // The empty claim reply covers the version even for an immediate
  // approval, including both owner reads (display and decision).
  assert.ok(size(desktop) - size(claim) + 2 * marker <= size({state:'waiting'}));
  const collect = await exchange('collect', {reader}, 'waiting');
  const check = await exchange('check', {owner}, 'waiting');
  const cancel = await exchange('cancel', {reader}, 'denied');
  const ended = await exchange('check', {owner}, 'used');
  // Twelve seconds used to mean six collections.
  assert.equal(collect, 145);
  assert.ok(3 * collect + 2 * check <= 6 * collect);
  assert.ok(cancel <= collect && ended <= check);
});
