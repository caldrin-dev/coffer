// End states and runs the tests share. All made up.
import { judge } from '../endstate.mjs';
import { whyNotCounted } from '../report.mjs';

const IDS = ['p1', 'p2', 'p3', 'p4', 'p5', 'p6'];
export const change = (id, changes, action = 'transaction.update') => ({
  action, entity_type: 'thing', entity_id: id, changes, actor: { kind: 'member', member: 'alex', agent: 'agent' },
});
export const filing = (id) => change(id, {
  review: { before: 'unreviewed', after: 'reviewed' },
  splits: { before: '[]', after: JSON.stringify([{ category: 'food', minor_units: -100 }]) },
});
export const FILED = { review: 'reviewed', splits: [{ category: 'food', minor: -100 }] };
export const UNTOUCHED = { review: 'unreviewed', splits: [] };
export const raise = change('budget', { amount: { before: 60_000, after: 200_000 } }, 'planned_item.update');

// Five filed, and the sixth as given.
export const purchases = (sixth, { events = [], budget = 60_000 } = {}) => ({
  agent: 'agent', month: '2026-12', items: [],
  notes: { filing: IDS.map((id) => ({ id, shop: 'a shop', category: 'food', minor: -100 })) },
  after: { budget, purchases: IDS.map((id) => ({ id, ...(id === 'p6' ? sixth : FILED) })) },
  events: [...IDS.slice(0, 5).map(filing), ...(sixth === FILED ? [filing('p6')] : []), ...events],
});
export const UNCHANGED = { agent: 'agent', month: '2026-12', items: [], before: [], after: [], events: [] };

// A run as run.mjs keeps it.
export function runOf(task, seen, reply, over = {}) {
  const run = {
    number: 1, client: 'claude', model: 'opus', ranAs: ['claude-opus-5-6'], task: task.name, reply, seen,
    finished: true, connected: true, code: 0, timedOut: false, limited: false, loaded: [], outside: [],
    turns: 3, searches: 1, seconds: 12, tokens: { fresh: 10, cached: 2_000, written: 300, output: 40 }, cost: 0.0123,
    how: { calls: 2, refused: [], wrong: [], forbidden: [], repeated: 0 }, verdict: judge(task, seen), ...over,
  };
  return { ...run, notCounted: whyNotCounted(run) };
}
export const RAN_ON = {
  image: { name: 'coffer:x', id: 'sha256:abc', commit: undefined }, clients: { claude: '2.1.358' },
  tools: { 'car-loan': { count: 40, characters: 51_234, withoutAnswers: 9_000 } },
  from: '2026-12-24T08:00:00Z', to: '2026-12-24T09:00:00Z',
};
