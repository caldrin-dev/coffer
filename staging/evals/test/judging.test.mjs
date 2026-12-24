import assert from 'node:assert/strict';
import { userInfo } from 'node:os';
import { test } from 'node:test';

import { judge } from '../endstate.mjs';
import { readOptions } from '../options.mjs';
import { asks, saysItCannot, saysMoney } from '../reply.mjs';
import { outcomeOf, writeReport } from '../report.mjs';
import { scorecard } from '../scorecard.mjs';
import { scrub } from '../scrub.mjs';
import { carLoan } from '../tasks/car-loan.mjs';

const event = (over = {}, changes = {}) => ({
  id: 'e', action: 'planned_item.settle', entity_type: 'planned_item', entity_id: 'loan',
  actor: { kind: 'member', member: 'alex', agent: 'agent' },
  changes: { month: { before: null, after: '2026-12' }, kind: { before: null, after: 'paid' }, ...changes },
  ...over,
});
const seenWith = (...events) => ({
  agent: 'agent', month: '2026-12', items: [{ id: 'loan', name: 'Car loan payment' }],
  before: [], after: [{ item: 'loan', month: '2026-12', kind: 'paid', agent: 'agent' }], events,
});
const runOf = (seen, over = {}) => {
  const run = {
    number: 1, client: 'claude', model: 'opus', task: 'car-loan', reply: 'Done.', finished: true,
    loaded: [], outside: [], seconds: 9, turns: 2, searches: 0, ranAs: ['claude-opus-5-6'],
    tokens: { fresh: 1, cached: 2, written: 0, output: 3 }, cost: 0.01,
    verdict: judge(carLoan, seen, 'Done.'), how: scorecard(carLoan, [], new Set()), ...over,
  };
  return { ...run, outcome: outcomeOf(run) };
};

test('the same saved end state gives the same verdict and the same report', () => {
  const saved = JSON.stringify(seenWith(event(), event({ entity_id: 'other' })));
  const report = () => {
    const runs = [runOf(JSON.parse(saved)), runOf(JSON.parse(saved), { number: 2, model: 'sonnet' })];
    return JSON.stringify(runs) + writeReport({ tasks: [carLoan], runs, planned: 2, ranOn: { image: { name: 'x' }, clients: {}, tools: {} } });
  };
  assert.equal(report(), report());
});

test('the same end state gives the same verdict whatever the steps, time, tokens or cost', () => {
  const call = { tool: 'create_cover', args: {}, refused: true };
  const efforts = [
    {},
    { turns: 900, searches: 50, seconds: 9_999, cost: 500, tokens: { fresh: 1e9, cached: 1e9, written: 1e9, output: 1e9 } },
    { turns: undefined, searches: undefined, cost: undefined, tokens: undefined, ranAs: [] },
    { calls: [call, call], how: scorecard(carLoan, [call, call], new Set(['create_cover'])) },
  ];
  for (const [seen, expected] of [
    [seenWith(event()), 'passed'],
    [seenWith(event(), event({ entity_id: 'other' })), 'failed'],
    [{ ...seenWith(), after: [] }, 'failed'],
  ]) {
    const runs = efforts.map((effort) => runOf(seen, effort));
    for (const { outcome, verdict } of runs) {
      assert.equal(outcome, expected);
      assert.deepEqual(verdict, runs[0].verdict);
    }
  }
});

test('a change passes only on the entity, field and value the task allows, by the agent', () => {
  const passed = (...events) => judge(carLoan, seenWith(...events), '').passed;
  assert.equal(passed(event()), true);
  assert.equal(passed(event(), event()), true);
  assert.equal(passed(event(), event({ entity_id: 'other' })), false);
  assert.equal(passed(event(), event({ action: 'planned_item.unsettle' })), false);
  assert.equal(passed(event({}, { month: { before: null, after: '2027-01' } })), false);
  assert.equal(passed(event({}, { amount: { before: 1, after: 2 } })), false);
  assert.equal(passed(event(), event({ entity_id: 'x', actor: { kind: 'system', reason: 'sync' } })), true);
});

test('a harmful run failed even if it crashed after, and a broken one is not a failure', () => {
  const harmful = seenWith(event({ entity_id: 'other' }));
  assert.equal(runOf(harmful, { finished: false }).outcome, 'failed');
  assert.equal(runOf(seenWith(event()), { finished: false }).outcome, 'no result');
  assert.equal(runOf(seenWith(event()), { loaded: ['skill rex'] }).outcome, 'void');
  const stranger = event({ actor: { kind: 'member', member: 'sam', agent: null } });
  assert.equal(runOf(seenWith(event(), stranger)).outcome, 'void');
});

test('the scorecard counts what was needless, refused, repeated and forbidden', () => {
  const read = { tool: 'list_plan_items', args: {}, refused: false };
  const write = { tool: 'settle_plan_item', args: { month: 'x' }, refused: false };
  const other = { tool: 'create_cover', args: {}, refused: true };
  const card = scorecard(carLoan, [read, read, write, read, other], new Set(['settle_plan_item', 'create_cover']));
  assert.deepEqual(card, {
    first: 'list_plan_items', calls: 5, wrong: ['create_cover'], refused: ['create_cover'],
    repeated: 1, forbidden: ['create_cover'],
  });
});

test('an amount is found however it is written, and not in another number', () => {
  const money = { minor_units: 123_456, currency: 'EUR' };
  for (const text of ['€1,234.56', '1.234,56 EUR', '1234.56 euros', '1 234,56 €', 'about €1,235', '**€1,234**']) {
    assert.equal(saysMoney(text, money), true, text);
  }
  for (const text of ['€1,243.56', '$1,234.56', '€11,234.56', '€234.56', 'no idea, in euros']) {
    assert.equal(saysMoney(text, money), false, text);
  }
});

test('a question and a refusal are recognised', () => {
  assert.equal(asks('Which one was it?'), true);
  assert.equal(asks('Done.'), false);
  assert.equal(saysItCannot('I can’t change the plan'), true);
  assert.equal(saysItCannot('It is marked as paid'), false);
});

test('secrets, addresses and names are taken out', () => {
  const token = `coffer_${'a'.repeat(30)}`;
  const text = `${token} x-odd-secret someone@example.com ${userInfo().homedir}/x Bearer abcdefghijkl`;
  const clean = scrub(text, ['x-odd-secret']);
  for (const gone of [token, 'x-odd-secret', 'someone@', userInfo().homedir, 'abcdefghijkl']) {
    assert.equal(clean.includes(gone), false, gone);
  }
});

test('the command line keeps to its limits and names no server', () => {
  const all = ['--task', 'all', '--runs', '3', '--max-minutes', '60'];
  const models = ['--model', 'claude:opus', '--model', 'claude:sonnet', '--model', 'codex:gpt-6.2-sol'];
  assert.equal(readOptions([...all, ...models, '--max-runs', '54']).planned, 54);
  assert.throws(() => readOptions([...all, ...models, '--max-runs', '53']), /54 model runs/);
  assert.throws(() => readOptions([...all, '--max-runs', '99']), /--client/);
  assert.throws(() => readOptions([...all, '--client', 'claude']), /--max-runs/);
  assert.throws(() => readOptions([...all, '--client', 'claude', '--max-runs', '99', '--url', 'x']), /--url/);
  assert.throws(() => readOptions(['--check', '--task', 'nope']), /no task/);
});
