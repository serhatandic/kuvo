// The frozen TS scratch resident disables provider reads. Exercise its actual
// limits route with the supported account-source seam and the same saved windows.
import { Limits, limitsRoutes } from '../../box/src/usage/limits.ts';
import { readFileSync } from 'node:fs';
const [file, count] = process.argv.slice(2);
const saved = JSON.parse(readFileSync(file, 'utf8'));
const accounts = Object.keys(saved.accounts).slice(0, Number(count)).map(provider => ({
  provider, service: 'codex', agent: {kind: 'codex', account: provider.split('@')[1] ?? 'default'},
  limits: {every: 600000},
}));
const reply = await limitsRoutes(new Limits(() => accounts, file), 'GET', []);
if (reply.status !== 200) throw Error(await reply.text());
console.log(JSON.stringify((await reply.json()).data));
