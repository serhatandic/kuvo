// Cards through the resident's real limits route, with synthetic retained readings.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import path from 'node:path';
import { test } from 'node:test';
import { isolatedEnv, openLine, releasedStart, request, until, write } from './adapter.mjs';
import { bench } from './bench.mjs';
import { scriptedCodex, standInCodex } from './codex.mjs';

const route = 'kuvo/agents/api/kuvo/limits';
const minute = 60000;
function seed(home, personal, specs) {
  const accounts = {}, paces = {};
  const now = Math.floor(Date.now() / (5 * minute)) * 5 * minute;
  write(path.join(home, 'agents', 'accounts.json'), JSON.stringify([{formatVersion:1}, ...specs.slice(1).map(({id,label}) => ({kind:'codex',id,label}))]));
  for (const {id, maker = id, plan, email, age = 0, used = .6, noReset = false, mixed = false} of specs) {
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

// A file-watch notification can arrive after quota refresh has already selected the current
// account. A change to its display name is not a reason to stop that account's app-server.
test('usage cards: a sign-in notification does not stop the current Codex account', {timeout:30000}, async t => {
  const codex = await scriptedCodex({signedIn:false,released:true}); t.after(() => codex.close());
  const signIn = email => {
    const token = ['e30', Buffer.from(JSON.stringify({email,'https://api.openai.com/auth':{chatgpt_account_id:'fixture-same',chatgpt_user_id:'fixture-user'}})).toString('base64url'),'fixture'].join('.');
    write(path.join(codex.root,'.codex','auth.json'),JSON.stringify({tokens:{access_token:token,id_token:token,account_id:'fixture-same'}}));
  };
  signIn('before@example.test');
  write(path.join(codex.root,'codex-limits.json'),JSON.stringify({rateLimits:{primary:{usedPercent:60,windowDurationMins:300,resetsAt:Math.floor(Date.now()/1000)+7200}}}));
  const listener = await codex.start();
  const refresh = async () => {
    const response = await request(listener,'POST',route+'/refresh',{});
    assert.equal(response.status,200,response.text);
    const data = await until(async () => {
      const data = await read((method,route) => request(listener,method,route));
      return !data.refreshPending && data;
    },'The quota refresh did not settle');
    assert.equal(data.rows.find(r => r.agent === 'codex').rings.short.used,.6);
    return codex.heard().filter(line => line.message?.method === 'account/rateLimits/read').at(-1).pid;
  };
  const first = await refresh();
  const watch = Buffer.from(JSON.stringify({agents:'kuvo/agents/api/event'})).toString('base64url');
  const line = await openLine(listener,'?watch='+watch,'kuvo/line',{},15000);
  t.after(() => line.close());
  const frames = line.frames();
  const event = async wanted => {
    for (;;) {
      const {value,done} = await frames.next();
      assert.equal(done,false,'The agents feed ended before the sign-in notification');
      if (value?.t === 'agents' && wanted(value.d)) return;
    }
  };
  await event(d => d?.type === 'server.connected');
  signIn('after@example.test');
  await event(d => d?.type === 'kuvo.agent.account.changed' && d.data?.integrationID === 'codex-cli');
  assert.equal(await refresh(), first, 'A display-name change must not stop the current account server');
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
