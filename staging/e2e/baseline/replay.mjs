// What a household does at its busiest: each function is one credential's work, and all of them
// go on at once until the longest has ended.
//
// The agent's run is the busiest one recorded, on the made-up household, in 72 runs of four
// models: filing a week's purchases in 14 calls, 5 of them side by side. The recordings hold the
// order of the calls and no times, so the pauses here are made up.
import { randomUUID } from 'node:crypto';

import { addDays, addMonths } from '../../seed/household.mjs';
import { eventually } from '../support/fixtures.mjs';
import { Mcp } from '../support/mcp.mjs';

const CREATES = 500;
// A model's time between two answers, and a person's between two looks at the phone.
const THINKING_MS = 300;
const LOOKING_MS = 2_000;

const SHOPS = [
  'Fernhill Market', 'The Copper Kettle', 'Larkfield Garage', 'Pinewhistle Hardware', 'Marrowby Bakery',
];

const pause = (ms) =>
  new Promise((resolve) => {
    setTimeout(resolve, ms);
  });

// Every request made, with how long it took and why it wasn't answered as a normal one is.
export class Trace {
  constructor() {
    this.requests = [];
  }

  async time(who, what, work) {
    const began = performance.now();
    let answer;
    let problem;
    try {
      answer = await work();
      problem = whyNot(answer);
    } catch (error) {
      problem = error.cause?.code ?? error.message;
    }
    this.requests.push({ who, what, ms: performance.now() - began, problem });
    return answer;
  }

  get problems() {
    return this.requests
      .filter(({ problem }) => problem)
      .map(({ who, what, problem }) => `${who}: ${what}: ${problem}`);
  }
}

// A page is its text, an answer of the API has a status, and a tool's says if it is a refusal.
function whyNot(answer) {
  if (typeof answer === 'string') return undefined;
  if (answer.status >= 400) return `${answer.status} ${answer.body?.code}`;
  return answer.isError ? answer.content?.[0]?.text : undefined;
}

const purchase = (account, on, minor, description) => ({
  account,
  posted_on: on,
  minor_units: minor,
  description,
});

// The purchases one agent files: its own, so that no two agents change the same one.
export async function purchasesToFile(api, seeded) {
  const operations = [];
  for (const [index, shop] of [...SHOPS, SHOPS[0]].entries()) {
    const minor = -1_000 - index;
    const { status, body } = await api.post(
      '/transactions',
      purchase(seeded.accounts.current, seeded.today, minor, shop),
    );
    if (status !== 201) throw new Error(`a purchase to file answered ${status}`);
    const splits = [{ category: seeded.categories.Groceries, minor_units: minor }];
    operations.push({ id: body.id, review: 'reviewed', splits });
  }
  return operations;
}

export async function agentRun(trace, who, { base, token, seeded, operations }) {
  const mcp = new Mcp(base, token);
  const call = (tool, args) => trace.time(who, tool, () => mcp.call(tool, args));
  const account = seeded.accounts.current;
  const byShop = (q) => call('list_transactions', { account, q, view: 'full', limit: 100 });
  const week = { view: 'full', from: addDays(seeded.today, -6), to: seeded.today };

  await trace.time(who, 'tools/list', () => mcp.request('tools/list', {}));
  await call('whoami');
  await pause(THINKING_MS);
  await Promise.all([call('list_accounts'), call('list_transactions', week)]);
  await pause(THINKING_MS);
  await Promise.all(SHOPS.map(byShop));
  for (const shop of SHOPS) {
    await pause(THINKING_MS);
    await byShop(shop);
  }
  await pause(THINKING_MS);
  await call('review_transactions', { operations });
}

// Home as the app's design has it: this year against last, and the next 12 months. That is 7
// reports side by side.
export async function appOpening(trace, who, { api, today }) {
  const get = (path) => trace.time(who, `GET ${path.split('?')[0]}`, () => api.get(path));
  const spending = (from, to) => get(`/reports/spending?from=${from}&to=${to}`);
  const lastYear = addMonths(today, -12);
  await get('/me');
  await Promise.all([
    spending(`${today.slice(0, 4)}-01-01`, today),
    spending(`${lastYear.slice(0, 4)}-01-01`, lastYear),
    get('/free-money'),
    get('/reports/net-worth'),
    get('/future'),
    get('/forecast?horizon_months=12'),
    get('/cash-projection'),
  ]);
  await pause(LOOKING_MS);
}

// A browser asks for one page at a time. Its styles and scripts need no credential.
export async function pagesRead(trace, who, { pages }) {
  for (const path of ['/', '/transactions', '/plan']) {
    await trace.time(who, `GET ${path}`, () => pages.page(path));
    await pause(THINKING_MS);
  }
}

export async function creates(trace, who, { api, seeded }) {
  for (let number = 0; number < CREATES; number += 1) {
    const on = addDays(seeded.today, -(number % 300) - 1);
    const body = purchase(seeded.accounts.current, on, -500 - number, `Old receipt ${number}`);
    await trace.time(who, 'POST /transactions', () => api.post('/transactions', body));
  }
}

const setupToken = () =>
  Buffer.from(`https://bridge.simplefin.org/claim/busy/${randomUUID()}`).toString('base64');

// A bank connected for the first time, which is when a sync brings the most: 88 days of a card
// used 25 times a day, written when its account is bound.
export async function bankSync(trace, who, { api, label }) {
  const ask = (method, path, body) =>
    trace.time(who, `${method} ${path.replace(/[0-9a-f-]{36}/, '{id}')}`, () => api.call(method, path, body));
  const connected = await ask('POST', '/connections/simplefin', { label, setup_token: setupToken() });
  if (connected?.status !== 201) return;
  const run = await eventually('the sync to end', async () => {
    const { body } = await ask('GET', `/connections/${connected.body.id}/sync-runs`);
    const [last] = body.items;
    return ['succeeded', 'partial', 'failed'].includes(last?.status) ? last : undefined;
  });
  if (run.status !== 'succeeded') throw new Error(`the sync ended ${run.status}`);
  const { body } = await ask('GET', '/provider-accounts');
  const card = body.items.find((one) => one.account === null && one.name === 'Bramblewood Card');
  await ask('POST', `/provider-accounts/${card.id}/create-account`, { kind: 'credit_card', name: label });
}

// Runs `once` again and again until `done`, and at least once.
export async function whileOthersWork(done, once) {
  do {
    await once();
  } while (!done());
}
