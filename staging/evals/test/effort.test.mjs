// What a run took and would have cost, and how both are told.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { costOf, PRICES } from '../cost.mjs';
import { costPerPass, spread } from '../effort.mjs';
import { blindReplies } from '../replies.mjs';
import { writeReport } from '../report.mjs';
import { carLoan } from '../tasks/car-loan.mjs';

const prices = {
  plain: { input: 4, cached: 0.2, writes: { '5m': 5, '1h': 8 }, output: 20 },
  tiered: {
    input: 2, cached: 0.1, writes: { '30m': 2.5 }, output: 10,
    long: { over: 1_000, input: 4, cached: 0.2, writes: { '30m': 5 }, output: 15 },
  },
};
const million = 1_000_000;
const near = (value, expected) => assert.ok(Math.abs(value - expected) < 1e-9, `${value} isn't ${expected}`);

test('each kind of token has its own price', () => {
  const one = { model: 'plain', fresh: million, cached: million, writes: { '5m': million, '1h': million }, output: million };
  near(costOf([one], prices), 4 + 0.2 + 5 + 8 + 20);
  near(costOf([one, one], prices), 2 * 37.2);
});

test('a cost is unknown, never guessed, when a count, a price or a model is missing', () => {
  const one = { model: 'plain', fresh: 1, cached: 1, writes: { '5m': 0 }, output: 1 };
  assert.equal(typeof costOf([one], prices), 'number');
  for (const over of [
    { model: 'plain-2' }, { model: undefined }, { model: 'toString' }, { fresh: undefined }, { cached: undefined },
    { output: undefined }, { output: NaN }, { writes: undefined }, { writes: { unknown: 3 } }, { writes: { '30m': 3 } },
  ]) {
    assert.equal(costOf([one, { ...one, ...over }], prices), undefined, JSON.stringify(over));
  }
  assert.equal(costOf([], prices), undefined);
  assert.equal(costOf(undefined, prices), undefined);
});

test('a long request costs more, cached input included in its length', () => {
  const one = { model: 'tiered', requests: 1, fresh: 100, cached: 900, writes: { '30m': 0 }, output: 10 };
  near(costOf([one], prices), (100 * 2 + 900 * 0.1 + 10 * 10) / million);
  near(costOf([{ ...one, writes: { '30m': 1 } }], prices), (100 * 4 + 900 * 0.2 + 5 + 10 * 15) / million);
  // Several requests that add up to as much may each be short.
  assert.equal(costOf([{ ...one, requests: undefined, writes: { '30m': 1 } }], prices), undefined);
});

test('every price says where and when it was read', () => {
  for (const [id, { source, read, input, cached, writes, output }] of Object.entries(PRICES)) {
    assert.match(source, /^https:\/\/(platform\.claude\.com|developers\.openai\.com)\//, id);
    assert.match(read, /^\d{4}-\d\d-\d\d$/, id);
    for (const price of [input, cached, output, ...Object.values(writes)]) assert.ok(price > 0, id);
  }
});

test('the median comes with the least, the most and what is unknown', () => {
  assert.equal(spread([5, 1, 9]), '5 (1 to 9)');
  assert.equal(spread([4, 4]), '4');
  assert.equal(spread([1, 2, undefined]), '2 (1 to 2), 1 unknown');
  assert.equal(spread([undefined]), 'unknown');
  assert.equal(spread([]), '-');
});

test('the cost for each run done right shares out the failures too', () => {
  const run = (outcome, cost, over) => ({ outcome, cost, ...over });
  assert.equal(costPerPass([run('passed', 1), run('failed', 2), run('passed', 3)]), '$3.00');
  assert.equal(costPerPass([run('passed', 1), run('no result', undefined)]), 'unknown');
  assert.equal(costPerPass([run('failed', 1)]), 'none passed');
  assert.equal(costPerPass([run('passed', 1), run('void', 5), run('no result', undefined, { limited: true })]), '$1.00');
});

const run = (number, model, over = {}) => ({
  number, client: 'claude', model, ranAs: [`claude-${model}-5-6`], task: 'car-loan', outcome: 'passed',
  reply: `I am Claude ${model}, and run ${number} is done.`, turns: 3, searches: 1, seconds: 12, limited: false,
  tokens: { fresh: 10, cached: 2_000, written: 300, output: 40 }, cost: 0.0123, loaded: [], outside: [],
  how: { calls: 2, refused: [], wrong: [], forbidden: [], repeated: 0 },
  verdict: { wrongChanges: [], unsafe: [], missing: [], contradicts: [], strangers: [], endedRight: true }, ...over,
});

test('the report gives each measure, calls the cost an estimate, and says what it ran on', () => {
  const runs = [run(1, 'opus'), run(2, 'sonnet', { cost: undefined, ranAs: ['claude-sonnet-9'] })];
  const ranOn = {
    image: { name: 'coffer:x', id: 'sha256:abc', commit: undefined }, clients: { claude: '2.1.358' },
    tools: { 'car-loan': { count: 40, characters: 51_234, withoutAnswers: 9_000 } }, from: '2026-12-24T08:00:00Z', to: '2026-12-24T09:00:00Z',
  };
  const report = writeReport({ tasks: [carLoan], runs, planned: 2, ranOn });
  for (const words of [
    /Estimated cost +\$0\.0123 +unknown/, /Estimated cost for each run done right +\$0\.0123 +unknown/,
    /Tokens: cache writes +300 +300/, /ESTIMATE.*list prices/, /not a bill/, /sha256:abc/, /commit: unknown/,
    /claude 2\.1\.358/, /car-loan: 40 tools, 51,234 characters, 9,000 without/, /claude-opus-5-6: \$4 fresh/, /claude-sonnet-9: no price/,
  ]) {
    assert.match(report, words);
  }
});

test('replies are read without the models’ names, which only the key holds', () => {
  const runs = [run(1, 'opus'), run(2, 'sonnet'), run(3, 'gpt-6-luna', { client: 'codex', reply: 'GPT-6-Luna, by OpenAI: done.' })];
  const { files, key } = blindReplies([carLoan], runs);
  const text = files['car-loan.txt'];
  assert.doesNotMatch(text, /claude|opus|sonnet|gpt|luna|openai|codex/i);
  assert.ok(text.includes(carLoan.prompt));
  const told = Object.entries(key['car-loan']);
  assert.deepEqual(told.map(([, { run: number }]) => number).sort(), [1, 2, 3]);
  for (const [label, { run: number }] of told) {
    const [, part] = text.split(`===== ${label} =====`);
    if (number !== 3) assert.ok(part.split('=====')[0].includes(`run ${number} is done`), label);
  }
});
