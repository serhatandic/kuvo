// Cards through the resident's real limits route, with synthetic retained readings.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { test } from 'node:test';
import fs from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout as delay } from 'node:timers/promises';
import { realRelay } from './real-relay.mjs';
import { openLine, readJSON, relayAddress, isolatedEnv, releasedStart, request, until, write } from './adapter.mjs';
import { bench } from './bench.mjs';
import { scriptedCodex, standInCodex } from './codex.mjs';

const route = 'kuvo/agents/api/kuvo/limits';
const minute = 60000;
function seed(home, personal, specs) {
  const accounts = {}, paces = {};
  const now = Math.floor(Date.now() / (5 * minute)) * 5 * minute;
  write(path.join(home, 'agents', 'accounts.json'), JSON.stringify([{formatVersion:1}, ...specs.slice(1).map(({id,label}) => ({kind:'codex',id,label}))]));
  for (const {id, maker = id, plan, email, age = 0, used = .6, noReset = false, mixed = false, resets = false} of specs) {
    const provider = id === 'default' ? 'codex-cli' : `codex-cli@${id}`;
    const account = `fixture-${maker}`, user = 'fixture-user';
    const token = ['e30', Buffer.from(JSON.stringify({'https://api.openai.com/auth':{chatgpt_account_id:account,chatgpt_user_id:user},'https://api.openai.com/profile':{email}})).toString('base64url'), 'fixture'].join('.');
    const folder = id === 'default' ? path.join(personal,'.codex') : path.join(home,'agents','codex','accounts',id);
    write(path.join(folder,'auth.json'),JSON.stringify({tokens:{access_token:token,account_id:account}}));
    // A stale maker is unreachable: its last accepted reading remains visible.
    if (age) write(path.join(folder,'codex-limits-refused'),'');
    const identity = createHash('sha256').update(`kuvo-code plan limits account v1\nchatgpt:${account}/${user}`).digest('hex').slice(0,16);
    const read = now - age * minute, reset = now + 120 * minute;
    accounts[provider] = {identity,plan,checked:read,next:now+10*minute,windows:[{id:'primary',used,read,source:'usage',minutes:300,...(!noReset && {resetsAt:reset})},...(mixed ? [{id:'secondary',used:.4,read:now-40*minute,source:'usage',minutes:10080,resetsAt:reset}] : [])]};
    if (resets) accounts[provider].extras = [{kind:'resets',id:'resets',name:'Rate Limit Resets',count:1,usable:true,expiries:[reset],read:now-80*minute}];
    paces[`codex#${identity}|||300`] = {...(!noReset && {resetsAt:reset}),samples:[{at:read-30*minute,used:.3},{at:read-20*minute,used:.4},{at:read-10*minute,used:.5},{at:read,used}]};
  }
  const file = path.join(home,'agents','limits.json');
  write(file,JSON.stringify({accounts,paces,holds:{}}));
  return file;
}
async function read(call) {
  const result = await call('GET',route);
  assert.equal(result.status,200,result.text);
  return result.json.data;
}
// The box puts an agent's accounts on one ring from two.
for (const count of [1,2,3]) test(`usage cards: ${count} account${count === 1 ? '' : 's'}, one ring each or one shared`, async t => {
  const specs = [{id:'default',used:.6},{id:'a1',label:'Work',used:.8},{id:'a2',label:'Home',used:.3}].slice(0,count);
  const groupFrom = 2;
  let data;
  {
    const codex = await scriptedCodex({released:true}); t.after(() => codex.close());
    seed(codex.home,codex.root,specs);
    const listener = await codex.start();
    data = await read((method,route) => request(listener,method,route));
  }
  const rows = data.rows.filter(r => r.agent === 'codex');
  const rail = data.rail.filter(r => r.key === 'codex');
  assert.equal(rows.length,count);
  if (count < groupFrom) {
    assert.equal(rail.length,count);
    assert.deepEqual(rail.map(r => r.rows),rows.map(r => [r.id]));
    assert.ok(rail.every(r => r.strip === undefined && r.count === undefined));
  } else {
    assert.equal(rail.length,1);
    assert.equal(rail[0].count,count);
    assert.equal(rail[0].ring,rows.find(r => r.provider === 'codex-cli@a1').id);
    assert.equal(rail[0].strip.length,count);
  }
});

test('usage cards: names and staleness follow accounts across two computers, not computer titles', {timeout:120000}, async t => {
  const {computer,leases} = await bench(t);
  const configure = folder => {
    const env = isolatedEnv(folder), bin = standInCodex(env.HOME,{signedIn:false});
    return {...env, KUVO_CODEX_ROOT:env.HOME, PATH:[bin,process.platform === 'win32' ? path.join(env.SystemRoot,'System32') : '/usr/bin:/bin'].join(path.delimiter)};
  };
  const main = await computer('CardStudio',undefined,configure), other = await computer('CardMini',undefined,configure);
  seed(main.home,main.env.HOME,[{id:'default',maker:'studio',plan:'Plus',mixed:true},{id:'a1',label:'Work',age:40},{id:'a2',email:'fixture@example.test',noReset:true}]);
  const local = main.connect(await main.start(undefined,releasedStart(main.home,main.env)).ready());
  const setup = await local('GET','kuvo/setup');
  const invite = await local('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(() => leases.leaseFor(setup.json.setup),'CardStudio lease missing');
  const joined = await other.join(invite.json.code); assert.equal(joined.code,0,joined.log);
  seed(other.home,other.env.HOME,[{id:'default',maker:'mini',age:40}]);
  const remote = other.connect(await other.start(undefined,releasedStart(other.home,other.env)).ready());
  let miniName;
  for (const call of [local,remote]) {
    let last;
    const data = await until(async () => {
      last = await read(call);
      return last.rows.filter(r => r.agent === 'codex' && r.card.lines.length).length === 4 && last;
    },() => 'The four distinct accounts did not reach both computers: '+JSON.stringify(last?.rows),30000,100);
    const rows = data.rows.filter(r => r.agent === 'codex');
    const plus = rows.find(r => r.plan === 'Plus'), work = rows.find(r => r.label === 'Work');
    const mini = rows.find(r => r.boxes.some(b => b.name === 'CardMini'));
    await t.test(`account names from ${call === local ? 'the holder' : 'the peer'}`, () => {
      // Names include a currently checked plan (or explicit unknown) and sign-in (116d670d3a).
      assert.equal(plus.card.name,plus.plan);
      assert.equal(work.card.name,'Plan not checked · Work');
      assert.equal(mini.card.name,mini.shortName);
      if (miniName) assert.equal(mini.card.name,miniName);
      miniName = mini.card.name;
      const emailAccount = rows.find(r => r.provider === 'codex-cli@a2');
      if (call === local) assert.equal(emailAccount.card.name,'Plan not checked · fixture@example.test');
      else assert.equal(emailAccount.card.name,'Plan not checked · Account a2');
      assert.ok(!rows.some(r => /CardStudio|CardMini/.test(r.card.name)));
      assert.ok(!rows.some(r => /CardStudio|CardMini/.test(r.card.title)));
      const rail = data.rail.filter(item => item.key === 'codex');
      assert.equal(rail.length,1);
      assert.equal(rail[0].count,4);
      for (const mark of rail[0].strip) assert.equal(mark.name,rows.find(r => r.id === mark.row).card.name);
      assert.deepEqual(emailAccount.card.lines[0].words,[{text:'40% left',tone:'muted'}]);
    });
    await t.test(`reading staleness from ${call === local ? 'the holder' : 'the peer'}`, () => {
      assert.equal(plus.card.stale,undefined);
      assert.equal(plus.card.lines.find(l => l.window === 'primary').stale,undefined);
      assert.equal(plus.card.lines.find(l => l.window === 'secondary').stale,true);
      for (const row of [mini,work]) {
        assert.ok(row.card.asOf);
        assert.equal(row.card.stale,true);
        assert.equal(row.card.lines[0].stale,true);
      }
    });
  }
});

test('usage cards: a fast reading without a reset time never invents one', async t => {
  const specs = [{id:'default',noReset:true}];
  let data;
  const codex = await scriptedCodex({released:true}); t.after(() => codex.close());
  seed(codex.home,codex.root,specs);
  const listener = await codex.start();
  data = await read((method,route) => request(listener,method,route));
  const line = data.rows.find(r => r.agent === 'codex').card.lines[0];
  assert.deepEqual(line.words,[{text:'40% left',tone:'muted'}]);
});

test('usage cards: a saved pin keeps a used-up account on the ring until cleared or removed', async t => {
  const codex = await scriptedCodex({released:true});
  t.after(() => codex.close());
  seed(codex.home,codex.root,[{id:'default',used:.6},{id:'a1',label:'Work',used:1}]);
  let listener = await codex.start();
  const call = (method,path,body) => request(listener,method,path,body);
  const limits = await read(call);
  const available = limits.rows.find(row => row.provider === 'codex-cli').id;
  const blocked = limits.rows.find(row => row.provider === 'codex-cli@a1').id;
  const ring = data => data.rail.find(item => item.key === 'codex');
  const pin = (row,based) => call('PUT',route+'/ring-pin',{agent:'codex',row,based});
  assert.equal(ring(limits).ring,available);
  assert.equal(ring(limits).pinned,null);
  assert.deepEqual(limits.rows.find(row => row.id === blocked).card.ringPin,{allowed:true,label:'Show on ring'});

  const pinned = await pin(blocked,limits.ringPinsVersion);
  assert.equal(pinned.status,200,pinned.text);
  assert.equal(ring(pinned.json.data).ring,blocked);
  assert.equal(ring(pinned.json.data).pinned,blocked);
  assert.equal(ring(pinned.json.data).meter.tone,'danger');
  assert.equal(ring(pinned.json.data).meter.left,0);
  const bypass = await call('PUT','kuvo/agents/api/kuvo/usage/settings',{
    ringPins:{}, based:{ringPins:pinned.json.data.ringPinsVersion},
  });
  assert.equal(bypass.status,400,bypass.text);
  assert.deepEqual(pinned.json.data.rows.find(row => row.id === blocked).card.ringPin,
    {allowed:true,label:'Choose automatically',status:'Shown on ring'});

  await codex.stop();
  listener = await codex.start();
  const saved = await read(call);
  assert.equal(ring(saved).pinned,blocked);
  const stale = await pin(null,limits.ringPinsVersion);
  assert.equal(stale.status,409,stale.text);
  assert.equal(ring(await read(call)).pinned,blocked);

  const cleared = await pin(null,saved.ringPinsVersion);
  assert.equal(cleared.status,200,cleared.text);
  assert.equal(ring(cleared.json.data).pinned,null);
  assert.equal(ring(cleared.json.data).ring,available);
  const pinnedAgain = await pin(blocked,cleared.json.data.ringPinsVersion);
  assert.equal(pinnedAgain.status,200,pinnedAgain.text);

  const removed = await call('DELETE','kuvo/agents/api/kuvo/accounts/codex-cli%40a1');
  assert.equal(removed.status,200,removed.text);
  const after = await read(call);
  assert.ok(!after.rows.some(row => row.id === blocked));
  assert.equal(ring(after).pinned,null);
  assert.equal(ring(after).ring,available);
  assert.deepEqual(ring(after).pinOptions,[],'One account left has no account to pick');
});

test('usage cards: a pin changed on another computer follows the account on both', {timeout:120000}, async t => {
  const {computer,leases} = await bench(t);
  const configure = folder => {
    const env = isolatedEnv(folder), bin = standInCodex(env.HOME,{signedIn:false});
    return {...env, KUVO_CODEX_ROOT:env.HOME, PATH:[bin,process.platform === 'win32' ? path.join(env.SystemRoot,'System32') : '/usr/bin:/bin'].join(path.delimiter)};
  };
  const main = await computer('PinStudio',undefined,configure), other = await computer('PinMini',undefined,configure);
  seed(main.home,main.env.HOME,[{id:'default',used:.6},{id:'a1',label:'Work',used:.2}]);
  const notifications = {underTenPercent:true,healthyToClose:false,closeToRunningOut:false};
  write(path.join(main.home,'agents','usage','settings.json'),JSON.stringify({
    kuvo:1, imported:true, units:{notifications:{value:notifications,stamp:{v:1000,by:'fixture'}}},
  }));
  const local = main.connect(await main.start(undefined,releasedStart(main.home,main.env)).ready());
  const setup = await local('GET','kuvo/setup');
  const invite = await local('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
  assert.equal(invite.status,201,invite.text);
  await until(() => leases.leaseFor(setup.json.setup),'PinStudio lease missing');
  const joined = await other.join(invite.json.code);
  assert.equal(joined.code,0,joined.log);
  const remote = other.connect(await other.start(undefined,releasedStart(other.home,other.env)).ready());
  const before = await read(local);
  const personal = before.rows.find(row => row.provider === 'codex-cli').id;
  const first = await local('PUT',route+'/ring-pin',{agent:'codex',row:personal,based:before.ringPinsVersion});
  assert.equal(first.status,200,first.text);
  assert.equal(first.json.data.rail.find(item => item.key === 'codex').pinned,personal);
  const initial = await until(async () => {
    const data = await read(remote);
    return data.rows.some(row => row.provider === 'codex-cli@a1')
      && data.rail.find(item => item.key === 'codex')?.pinned === personal && data;
  },'The accounts and first pin did not reach the other computer');
  const settingsRoute = 'kuvo/agents/api/kuvo/usage/settings';
  for (const call of [local,remote]) {
    const settings = await call('GET',settingsRoute);
    assert.equal(settings.status,200,settings.text);
    assert.deepEqual(settings.json.data.settings.notifications,notifications);
    assert.equal(settings.json.data.imported,true);
  }
  // The member edits both windows in succession using the main computer's accepted versions.
  const capsRoute = settingsRoute+'?conversation=bot_mira&session=ses_mira';
  const caps = (await remote('GET',capsRoute)).json.data.conversationCaps;
  assert.equal(caps.can,true);
  const weekly = await remote('PUT',capsRoute,{based:caps.based,window:'weekly',value:'65'});
  assert.equal(weekly.status,200,weekly.text);
  const session = await remote('PUT',capsRoute,{based:weekly.json.data.conversationCaps.based,window:'session',value:'80'});
  assert.equal(session.status,200,session.text);
  for (const call of [local,remote]) {
    const settings = (await call('GET',settingsRoute)).json.data.settings;
    assert.deepEqual(settings.pauseCaps.conversations.bot_mira,{session:80,weekly:65});
    assert.deepEqual(settings.notifications,notifications);
  }
  const conflict = await remote('PUT',capsRoute,{based:caps.based,follow:true});
  assert.equal(conflict.status,409);
  const work = initial.rows.find(row => row.provider === 'codex-cli@a1').id;
  const reply = await remote('PUT',route+'/ring-pin',{agent:'codex',row:work,based:initial.ringPinsVersion});
  assert.ok([200,202].includes(reply.status),reply.text);
  for (const call of [local,remote]) await until(async () => {
    const item = (await read(call)).rail.find(item => item.key === 'codex');
    return item?.pinned === work && item.ring === work;
  },'The saved ring pin did not reach both computers');
  const stale = await remote('PUT',route+'/ring-pin',{agent:'codex',row:null,based:initial.ringPinsVersion});
  assert.equal(stale.status,409,stale.text);
});

// One app on a member, four account holders that left, and the main still connected.
// The ages of the readings and the relay's observation of presence are independent.
const quiet = process.env.KUVO_TEST_QUIET_HOUR ? 60 * minute : minute + 5000;
test('an open limits reader sends nothing to four away computers and shares the change on return', {
  timeout: quiet + 240000, skip: !fs.existsSync(new URL('../../relay/node_modules', import.meta.url)) && 'npm ci in relay/ first',
}, async t => {
  const {computer, relay} = await bench(t, {relay: data => realRelay({data})});
  const boxes = [], sent = [];
  const start = async one => {
    const {box} = one;
    one.run = box.start(undefined, {...releasedStart(box.home,box.env), KUVO_TEST_RELAY_TRAFFIC:'1'});
    createInterface({input:one.run.child.stderr}).on('line', line => {
      const frame = line.match(/^relay-frame (\S+) (\d+)/);
      if (frame) sent.push({one, at:Date.now(), kind:frame[1], size:Number(frame[2])});
    });
    one.record = await one.run.ready();
    one.ask = box.connect(one.record);
    const setup = (await one.ask('GET','kuvo/setup')).json;
    one.setup = setup.setup;
    one.key = setup.you.key;
    const link = readJSON(path.join(box.home,'run','link.json'));
    one.address = relayAddress(Buffer.from(link.secret,'base64url')).toString('base64url');
  };
  for (const name of ['Studio','Reader','Lab','Bay','Cove','Cabin']) {
    const box = await computer(name, undefined, folder => {
      const env = isolatedEnv(folder), bin = standInCodex(env.HOME,{signedIn:false});
      return {...env, KUVO_CODEX_ROOT:env.HOME, PATH:[bin,process.platform === 'win32' ? path.join(env.SystemRoot,'System32') : '/usr/bin:/bin'].join(path.delimiter)};
    });
    const main = boxes[0];
    if (main) {
      const invite = await main.ask('POST','kuvo/computers/add/code',{}, {'x-kuvo-from':'mac'});
      assert.equal(invite.status,201,invite.text);
      await until(() => relay.lease(main.setup), 'Studio lease missing',30000);
      const joined = await box.join(invite.json.code);
      assert.equal(joined.code,0,joined.log);
    }
    const seeded = seed(box.home,box.env.HOME,Array.from({length:name === 'Reader' ? 8 : 1}, (_, n) => ({
      id:n ? 'a'+n : 'default', maker:name.toLowerCase()+n, label:'Work '+n, plan:'Plus',
      mixed:n !== 7, age:40, resets:boxes.length >= 2,
    })));
    const one = {name,box, reset:readJSON(seeded).accounts['codex-cli'].windows[0].resetsAt};
    await start(one);
    boxes.push(one);
  }
  const [main,member,...away] = boxes;
  const sees = async (one, state) => {
    const {computers} = (await one.ask('GET','kuvo/computers')).json;
    return away.every(peer => computers.some(c => c.key === peer.key && c.reach === state));
  };
  const together = state => Promise.all([main,member].map(one =>
    until(() => sees(one,state),one.name+' did not see all four '+state,60000,300)));
  await together('connected');
  await until(async () => (await read(member.ask)).rows.filter(r => r.extras?.some(e => e.kind === 'resets')).length === 4,
    'the member has all four old counts',60000,300);
  await Promise.all(away.map(one => one.run.stop()));
  await together('away');
  const line = await openLine(member.record,'',route+'/events',{},quiet+120000);
  assert.equal(line.status,200);
  try {
    const changes = line.frames();
    await changes.next();
    // Exclude the first 15-second heartbeat and initial maker reads.
    await delay(15000);
    const from = Date.now();
    // Count whole WebSocket frames over a full minute tick or a quiet hour.
    await delay(quiet);
    const end = from + quiet;
    const absent = new Set(away.map(one => one.address));
    const frames = (one, since, until) => relay.heard.filter(r => r.at >= since && r.at < until && r.up
      && r.what === 'mail' && r.who === one.address && absent.has(r.to));
    const kind = (one, row) => sent.find(s => s.one === one && s.size === row.bytes - (row.bytes <= 131 ? 6 : 8)
      && Math.abs(s.at - row.at) < 2000)?.kind ?? 'other';
    const bill = (one, rows) => {
      const by = {};
      for (const row of rows) {
        const entry = by[kind(one,row)] ??= {frames:0,bytes:0,first:[]};
        entry.frames++;
        entry.bytes += row.bytes;
        if (entry.first.length < 8) entry.first.push([row.at-from,row.bytes]);
      }
      t.diagnostic(one.name+' away traffic '+JSON.stringify({quiet,by}));
      return rows.length;
    };
    const idle = [main,member].map(one => bill(one,frames(one,from,end)));
    // Separate the quiet reader from one explicit refresh. A second round can
    // ask the returning holder for its own stale count, a different request.
    line.close();
    // Raise usage in the same window. Moving its reset an hour later would
    // correctly cause the reading to be rejected as an unconfirmed refill.
    const root = path.join(member.box.env.HOME,'.codex');
    write(path.join(root,'codex-limits.json'),JSON.stringify({accountId:'fixture-reader0',rateLimits:{
      planType:'plus',primary:{usedPercent:77,windowDurationMins:300,resetsAt:member.reset / 1000}}}));
    fs.unlinkSync(path.join(root,'codex-limits-refused'));
    const refreshed = await member.ask('POST',route+'/refresh',{});
    assert.equal(refreshed.status,200,refreshed.text);
    const updated = async one => (await read(one.ask)).rows.some(r =>
      r.boxes.some(b => b.key === member.key) && r.rings?.short?.used === .77);
    // The first account can reach Studio before the other seven finish.
    await until(async () => !(await read(member.ask)).refreshPending,
      'the refresh finished on the member',45000,300);
    await until(() => updated(main),'the main received the new reading',45000,300);
    const back = Date.now();
    const waiting = frames(member,end,back);
    await start(away[0]);
    await until(() => updated(away[0]),'the returning holder received the new reading',45000,300);
    const after = frames(member,back,Date.now()+1);
    const limits = after.filter(row => kind(member,row) === 'limits');
    t.diagnostic('limits on return '+JSON.stringify(limits.map(row=>[row.at-back,row.bytes])));
    assert.deepEqual(idle,[0,0]);
    assert.equal(waiting.length,0,'no refresh or reading to an absent holder');
    assert.equal(limits.length,1,'the change goes once');
    assert.ok(after.every(row => row.to === away[0].address),'only the returning computer');
  } finally {
    line.close();
  }
});
