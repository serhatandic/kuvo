import path from 'node:path';

export const route = 'kuvo/agents/api/kuvo/usage/settings';
/** Cards without what goes by the clock (a piece's finished `words`, `wordsChangeAt`): each piece as an older client reads it. */
export const unsaid = value => Array.isArray(value) ? value.map(unsaid) : value && typeof value === 'object'
  ? Object.fromEntries(Object.entries(value).filter(([key, each]) => key !== 'wordsChangeAt' && !(key === 'words' && typeof each === 'string')).map(([key, each]) => [key, unsaid(each)])) : value;
export const isolated = folder => ({ CODEX_HOME: path.join(folder, 'codex'), CLAUDE_CONFIG_DIR: path.join(folder, 'claude'), KUVO_TEST_PRICE_FEEDS: 'off', KUVO_TEST_PATH_ONLY: '1' });
// Antigravity's plan limits are off in Kuvo (Google's terms); these cases turn the switch on to keep its reader proven.
export const antigravityOn = folder => ({ ...isolated(folder), KUVO_TEST_ANTIGRAVITY_LIMITS: '1' });
