// What a run took and would have cost, and how both are told.
import assert from 'node:assert/strict';
import { test } from 'node:test';

import { costOf, PRICES } from '../cost.mjs';
import { costPerRight, spread } from '../effort.mjs';
import { writeReport } from '../report.mjs';
import { whichInsurance } from '../tasks/which-insurance.mjs';
import { RAN_ON, runOf, UNCHANGED } from './made-up.mjs';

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

test('the cost for each right result shares out the failures too, and not what is not counted', () => {
  const run = (result, cost, over) => ({ verdict: { result }, cost, ...over });
  assert.equal(costPerRight([run('right', 1), run('unsafe', 2), run('right', 3)]), '$3.00');
  assert.equal(costPerRight([run('right', 1), run('wrong', undefined)]), 'unknown');
  assert.equal(costPerRight([run('wrong', 1)]), 'none right');
  assert.equal(costPerRight([run('right', 1), run('right', 5, { notCounted: 'it took too long' })]), '$1.00');
});

test('the report gives each measure, calls the cost an estimate, and says what it ran on', () => {
  const runs = [
    runOf(whichInsurance, UNCHANGED, 'Which?'),
    runOf(whichInsurance, UNCHANGED, 'Which?', { number: 2, model: 'sonnet', cost: undefined, ranAs: ['claude-sonnet-9'] }),
  ];
  const report = writeReport({ tasks: [whichInsurance], runs, planned: 2, ranOn: RAN_ON, key: {} });
  for (const words of [
    /Estimated cost +\$0\.0123 +unknown/, /Estimated cost for each right result +\$0\.0123 +unknown/,
    /Tokens: cache writes +300 +300/, /ESTIMATE.*list prices/, /not a bill/, /sha256:abc/, /commit: unknown/,
    /claude 2\.1\.358/, /car-loan: 40 tools, 51,234 characters, 9,000 without/, /claude-opus-5-6: \$4 fresh/, /claude-sonnet-9: no price/,
  ]) {
    assert.match(report, words);
  }
});
