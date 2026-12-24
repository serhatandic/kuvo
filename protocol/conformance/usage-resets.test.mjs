// The limit resets an account has left, on two computers of one setup: right on both beside the
// right limits after one is used, in Kuvo or outside it, and never offered from an old count.
// The boxes, their relay and the agents' readers are real. The makers are stand-ins: one keeps the
// limits and the resets of an account as they are, for whoever asks. No real reset is ever used.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import http from 'node:http';
import path from 'node:path';
import { test } from 'node:test';
import { isolatedEnv, boxBinary, until, write } from './adapter.mjs';
import { bench, setEngineCredentials } from './bench.mjs';
import { claudeEnvironment } from './claude.mjs';

const base = 'kuvo/agents/api/kuvo/limits';
const isolated = folder => ({ CODEX_HOME: path.join(folder, 'codex'), CLAUDE_CONFIG_DIR: path.join(folder, 'claude'), KUVO_TEST_PRICE_FEEDS: 'off', KUVO_TEST_PATH_ONLY: '1' });

async function serve(t, answer) {
  const maker = http.createServer((req, res) => {
    let body = '';
    req.on('data', chunk => body += chunk);
    req.on('end', () => {
      const [status, value] = answer(new URL(req.url, 'http://127.0.0.1'), req, body && JSON.parse(body));
      res.writeHead(status, { 'Content-Type': 'application/json' });
      res.end(JSON.stringify(value));
    });
  });
  await new Promise(resolve => maker.listen(0, '127.0.0.1', resolve));
  t.after(() => new Promise(resolve => { maker.close(resolve); maker.closeAllConnections(); }));
  return `http://127.0.0.1:${maker.address().port}/`;
}

/** Adds `other` to `first`'s setup and starts it. */
async function join(first, call, other, leases) {
  const setup = await call('GET', 'kuvo/setup');
  const invite = await call('POST', 'kuvo/computers/add/code', {}, { 'x-kuvo-from': 'mac' });
  assert.equal(invite.status, 201, invite.text);
  await until(() => leases.leaseFor(setup.json.setup), `${first} has no relay lease`);
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code, 0, joined.log);
  return other.connect(await other.start().ready());
}

/** What one computer shows of the account: its week, the resets it counts, and whether one is offered. */
async function shows(call, id) {
  const row = (await call('GET', base)).json.data.rows.find(row => id ? row.id === id : row.extras?.some(e => e.kind === 'resets'));
  const resets = row?.extras?.find(e => e.kind === 'resets');
  return row && { id: row.id, used: row.windows[0]?.used, left: resets?.count, old: resets?.old === true, offered: !!row.card.resets, on: resets?.on?.name };
}
const settles = async (call, id, wanted, what) => {
  let last;
  await until(async () => {
    last = await shows(call, id);
    return last && Object.entries(wanted).every(([key, value]) => last[key] === value);
  }, () => `${what}: ${JSON.stringify(last)}`, 30000, 100);
  return last;
};
const press = async (call, body) => {
  const answer = await call('POST', base + '/refresh', body ?? {});
  assert.equal(answer.status, 200, answer.text);
};

/**
 * One Claude account signed in on both computers, of which only `Holder` can read its resets, as
 * a Linux computer beside a Mac (whose sign-in is in the Keychain).
 */
async function claudeAccount(t, left = 1) {
  const org = '00000000-0000-4000-8000-000000000001', at = Date.now();
  const state = { left, used: 0.88, counted: 0, spent: [] };
  const homes = [];
  // Claude Code reads the limits: its stand-in answers this file.
  const limits = used => {
    state.used = used;
    for (const home of homes) write(path.join(home, 'claude-usage.json'), JSON.stringify({ subscription_type: 'max', rate_limits_available: true,
      rate_limits: { seven_day: { utilization: used * 100, resets_at: new Date(at + 48 * 3600000).toISOString() } } }));
  };
  const use = () => { state.left -= 1; limits(0); };
  const url = await serve(t, (url, req, body) => {
    if (url.pathname === '/claude/oauth/profile') return [200, { account: { uuid: 'resets-fixture' }, organization: { uuid: org } }];
    if (req.headers.authorization !== 'Bearer fixture-holder') return [403, {}];
    if (url.pathname === '/claude/oauth/usage') {
      state.counted++;
      return [200, { cedar_ember: { eligible: true, ...state.left && { next_grant_id: 'grant' }, grants: [{ id: 'grant', resets_left: state.left, ends_at: new Date(at + 24 * 3600000).toISOString(), clears: ['seven_day'] }] } }];
    }
    if (url.pathname === `/claude/organizations/${org}/reset_rate_limits`) {
      state.spent.push(body);
      if (!state.left) return [200, { result: 'unavailable', reason: 'no_grant' }];
      use();
      return [200, { result: 'reset' }];
    }
    return [404, {}];
  });
  const { computer, leases } = await bench(t);
  const signedIn = async (name, token) => {
    const box = await computer(name, undefined, folder => ({ ...claudeEnvironment(boxBinary(), path.join(folder, 'box'), isolatedEnv(folder), { turns: true }), ...isolated(folder), KUVO_TEST_USAGE_BASE: url }));
    write(path.join(box.env.CLAUDE_CONFIG_DIR, '.claude.json'), JSON.stringify({ oauthAccount: { accountUuid: 'resets-fixture', organizationUuid: org } }));
    write(path.join(box.env.CLAUDE_CONFIG_DIR, '.credentials.json'), JSON.stringify({ claudeAiOauth: { accessToken: token, expiresAt: at + 3600000, scopes: ['user:profile'] } }));
    homes.push(box.env.HOME);
    return box;
  };
  const holder = await signedIn('Holder', 'fixture-holder'), reader = await signedIn('Reader', 'fixture-reader');
  limits(0.88);
  const there = holder.connect(await holder.start().ready());
  await press(there);
  const { id } = await settles(there, undefined, { used: 0.88, left, offered: true }, 'Holder read its account');
  const here = await join('Holder', there, reader, leases);
  await press(here);
  await settles(here, id, { used: 0.88, left, offered: true, on: 'Holder' }, 'Reader shows the resets Holder counts');
  // Reader’s press has Holder count again. (A box that doesn’t ask it goes on to fail below.)
  await until(() => state.counted === 2, 'Holder wasn’t asked').catch(() => {});
  return { state, use, here, there, id, limits };
}

test('a Claude reset used outside Kuvo is gone from both computers at the next reading', { timeout: 120000 }, async t => {
  const { state, use, here, there, id } = await claudeAccount(t);
  use();
  // Only Reader is asked, which can't count the resets itself.
  await press(here);
  await settles(here, id, { used: 0, left: 0, old: false, offered: false }, 'Reader shows the reset as used');
  await settles(there, id, { used: 0, left: 0, old: false, offered: false }, 'Holder shows the reset as used');
  assert.equal((await here('POST', base + '/reset', { row: id })).status, 409);
  assert.equal(state.spent.length, 0);
  assert.equal(state.counted, 3, 'the maker is asked once by each computer’s first press, and once more for this one');
});

test('a Claude reset used in Kuvo from the other computer leaves both right, and pressing it again uses nothing', { timeout: 120000 }, async t => {
  const { state, here, there, id } = await claudeAccount(t, 2);
  const counted = state.counted;
  const confirm = (await here('POST', base + '/reset', { row: id })).json.data.confirm;
  const done = await here('POST', base + '/reset', { row: id, confirm }, undefined, 65000);
  assert.equal(done.json.data.outcome, 'reset', done.text);
  const shown = done.json.data.row.extras.find(e => e.kind === 'resets');
  assert.ok(shown.old || shown.count === 1, 'the answer itself offers none from before: ' + JSON.stringify(shown));
  await settles(here, id, { used: 0, left: 1, old: false, offered: true }, 'Reader shows the one left');
  await settles(there, id, { used: 0, left: 1, old: false, offered: true }, 'Holder shows the one left');
  assert.equal(state.counted, counted + 1, 'the maker is asked for the count once');
  // The same press again, from either computer: one use reached the maker.
  assert.equal((await here('POST', base + '/reset', { row: id, confirm })).json.data.outcome, 'reset');
  await Promise.all([here('POST', base + '/reset', { row: id, confirm }), here('POST', base + '/reset', { row: id, confirm })]);
  assert.equal(state.spent.length, 1);
  assert.equal(state.left, 1);
});

test('a press on a count the maker no longer agrees with uses nothing and puts both computers right', { timeout: 120000 }, async t => {
  const { state, use, here, there, id } = await claudeAccount(t);
  const confirm = (await here('POST', base + '/reset', { row: id })).json.data.confirm;
  use();
  const refused = await here('POST', base + '/reset', { row: id, confirm }, undefined, 65000);
  assert.equal(refused.json.data.outcome, 'no-reset', refused.text);
  assert.match(refused.json.data.message, /Nothing was used/);
  await settles(here, id, { used: 0, left: 0, old: false, offered: false }, 'Reader shows the reset as used');
  await settles(there, id, { used: 0, left: 0, old: false, offered: false }, 'Holder shows the reset as used');
  assert.equal(state.left, 0);
  assert.equal((await here('POST', base + '/reset', { row: id })).status, 409);
  assert.equal((await there('POST', base + '/reset', { row: id })).status, 409);
  assert.equal(state.spent.length, 1);
});

test('a ChatGPT reset used outside Kuvo and one used in it are right on a computer without the sign-in', { timeout: 120000 }, async t => {
  const now = Date.now(), week = 7 * 86400;
  const state = { left: 2, used: 93, resets: Math.floor(now / 1000) + 3 * 86400, spent: 0 };
  // The week starts over with a later end, which one reading alone wouldn't be believed for.
  const use = () => { state.left--; state.used = 0; state.resets = Math.floor(Date.now() / 1000) + week; };
  const credits = () => Array.from({ length: state.left }, (_, n) => ({ id: 'credit-' + (state.left - n), status: 'available', expires_at: Math.floor(now / 1000) + 86400 * (n + 1) }));
  const url = await serve(t, url => {
    if (url.pathname === '/chatgpt') return [200, { plan_type: 'plus', rate_limit: { primary_window: { used_percent: state.used, limit_window_seconds: week, reset_at: state.resets } }, rate_limit_reset_credits: { available_count: state.left } }];
    if (url.pathname === '/chatgpt/resets') return [200, { available_count: state.left, credits: credits() }];
    if (url.pathname === '/chatgpt/resets/consume') {
      state.spent++;
      if (!state.left) return [200, { code: 'no_credit' }];
      use();
      return [200, { code: 'reset' }];
    }
    return [404, {}];
  });
  const { computer, leases } = await bench(t);
  const env = folder => ({ ...isolated(folder), KUVO_TEST_USAGE_BASE: url });
  const holder = await computer('Holder', undefined, env), reader = await computer('Reader', undefined, env);
  setEngineCredentials(holder, [{ integrationID: 'openai', active: true, value: { type: 'oauth', access: 'fixture-resets', expires: now + 3600000, metadata: { accountID: 'fixture-resets' } } }]);
  const there = holder.connect(await holder.start().ready());
  await press(there);
  const { id } = await settles(there, undefined, { used: 0.93, left: 2, offered: true }, 'Holder read its account');
  const here = await join('Holder', there, reader, leases);
  await settles(here, id, { used: 0.93, left: 2, offered: true, on: 'Holder' }, 'Reader shows Holder’s account');

  use();
  await press(here);
  await settles(here, id, { used: 0, left: 1, old: false, offered: true }, 'Reader shows the reset used outside Kuvo');
  await settles(there, id, { used: 0, left: 1, old: false, offered: true }, 'Holder shows the reset used outside Kuvo');

  state.used = 71;
  await press(here);
  await settles(here, id, { used: 0.71, left: 1 }, 'Reader shows the week used again');
  const confirm = (await here('POST', base + '/reset', { row: id })).json.data.confirm;
  const done = await here('POST', base + '/reset', { row: id, confirm }, undefined, 65000);
  assert.equal(done.json.data.outcome, 'reset', done.text);
  await settles(here, id, { used: 0, left: 0, old: false, offered: false }, 'Reader shows the reset used in Kuvo');
  await settles(there, id, { used: 0, left: 0, old: false, offered: false }, 'Holder shows the reset used in Kuvo');
  assert.equal((await here('POST', base + '/reset', { row: id, confirm })).json.data.outcome, 'reset');
  assert.equal((await here('POST', base + '/reset', { row: id })).status, 409);
  assert.equal(state.spent, 1);
  assert.ok(!fs.readFileSync(path.join(reader.home, 'agents', 'limits-resets.json'), 'utf8').includes('credit-'), 'the credit’s name stays with its holder');
});
