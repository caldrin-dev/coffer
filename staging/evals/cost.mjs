// What a run would have cost at the API's list prices (prices.json). It never changes whether
// the run passed, and it is unknown rather than guessed when a count or a price is missing.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';

export const PRICES = JSON.parse(readFileSync(join(import.meta.dirname, 'prices.json'), 'utf8')).models;

const sum = (values) => values.reduce((total, value) => total + value, 0);

// `usage` is a client adapter's: one entry a request, or one for several requests to a model.
export function costOf(usage, prices = PRICES) {
  if (!usage || usage.length === 0) return undefined;
  const costs = usage.map((one) => costOfOne(one, prices));
  return costs.includes(undefined) ? undefined : sum(costs);
}

function costOfOne({ model, requests, fresh, cached, writes, output }, prices) {
  if (!Object.hasOwn(prices, model ?? '')) return undefined;
  const written = Object.entries(writes ?? {}).filter(([, tokens]) => tokens !== 0);
  const counts = [fresh, cached, output, ...written.map(([, tokens]) => tokens)];
  if (!writes || !counts.every(Number.isFinite)) return undefined;

  let price = prices[model];
  if (price.long && fresh + cached + sum(written.map(([, tokens]) => tokens)) > price.long.over) {
    // The dearer price is for one long request. Several short ones may add up to as much.
    if (requests !== 1) return undefined;
    price = price.long;
  }
  if (!written.every(([lifetime]) => Object.hasOwn(price.writes, lifetime))) return undefined;
  return (
    (fresh * price.input +
      cached * price.cached +
      sum(written.map(([lifetime, tokens]) => tokens * price.writes[lifetime])) +
      output * price.output) /
    1_000_000
  );
}
