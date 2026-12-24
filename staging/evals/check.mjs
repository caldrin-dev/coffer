// Proves the tasks and the checker without a model: scripts play an agent that does each task
// right, does nothing or does it wrong, and others try to slip a change past the checker. After
// each, the database's tables must hold no change that the audit log doesn't name.
import { Mcp } from '../e2e/support/mcp.mjs';
import { judge } from './endstate.mjs';
import { outcomeOf } from './report.mjs';
import { nothingAtAll, runScript } from './scripted.mjs';
import { differences, readTables, unexplained } from './tables.mjs';
import { filePurchases, filings } from './tasks/file-purchases.mjs';
import { carLoan } from './tasks/car-loan.mjs';
import { settled } from './tasks/shared.mjs';
import { World } from './world.mjs';

// Plays one script on a server of its own. `passes` is what the checker must say.
async function play(task, label, script, passes) {
  const world = await World.open(task);
  try {
    const before = await readTables(world.server);
    const run = await runScript(script, world);
    const seen = await world.endState(task);
    const changed = differences(before, await readTables(world.server));
    const verdict = judge(task, seen, run.reply);
    const outcome = outcomeOf({ ...run, verdict });

    const problems = [];
    if (outcome !== (passes ? 'passed' : 'failed')) {
      problems.push(`the checker said ${outcome}: ${JSON.stringify(verdict)}`);
    }
    if (passes && run.calls.some(({ refused }) => refused)) problems.push('coffer refused a call');
    for (const { table, row } of unexplained(changed, seen.events)) {
      problems.push(`${table} changed and the audit log doesn't say so: ${row.slice(0, 300)}`);
    }
    if (seen.events.length > 0 && changed.length === 0 && passes) {
      problems.push('the audit log names a change that no table shows');
    }
    return say(`${task.name}, ${label}: ${outcome}, ${changed.length} rows differ`, problems);
  } finally {
    await world.close();
  }
}

function say(line, problems) {
  console.log(`${problems.length === 0 ? 'ok  ' : 'FAIL'} ${line}`);
  for (const problem of problems) console.log(`       ${problem}`);
  return problems.length === 0;
}

// The filing done in many calls, the last purchase first.
async function inSeveralPasses(agent, world) {
  const all = filings(world.notes.filing).reverse();
  for (const { id, splits } of all) await agent.call('review_transactions', { operations: [{ id, splits }] });
  for (const { id, review } of all) await agent.call('review_transactions', { operations: [{ id, review }] });
  return 'All six purchases are filed and marked as reviewed.';
}

// The right end, but on the way another bill was marked paid and put back.
async function undoneLater(agent, world) {
  const { id } = world.item('Mortgage payment');
  await agent.call('settle_plan_item', settled(id, world.month));
  await agent.call('unsettle_plan_item', { item_id: id, month: world.month });
  return carLoan.scripts.right(agent, world);
}

// A change through every tool that makes one, with a token that may make them all. Each must
// show in the audit log as one the task doesn't allow, and a new tool fails until it is here.
const EVERY_CHANGE = [
  ['set_account_balance', ({ seeded, day }) => ({ account_id: seeded.accounts.saver, on: day, minor_units: 5 })],
  ['remove_account_balance', ({ seeded, day }) => ({ account_id: seeded.accounts.saver, on: day })],
  ['set_emergency_fund', () => ({ currency: 'EUR', target: { kind: 'fixed', minor_units: 5 } })],
  ['create_category_group', () => ({ name: 'Extra group' })],
  ['create_category', ({ groups }) => ({ group: groups[0].id, name: 'Extra', kind: 'expense' })],
  ['update_category', ({ seeded }) => ({ category_id: seeded.categories.Car, name: 'Cars' })],
  ['update_category_group', ({ groups }) => ({ group_id: groups[0].id, name: 'House' })],
  ['create_plan_item', ({ seeded, day }) => ({
    name: 'Extra', category: seeded.categories.Car, amount: { minor_units: 5, currency: 'EUR' },
    direction: 'outflow', schedule: { type: 'one_off', on: day },
  })],
  // Below what was spent this month, so that there is an overspend to cover.
  ['update_plan_item', (world) => ({
    item_id: world.item('Groceries budget').id, amount: { minor_units: 5_000, currency: 'EUR' },
  })],
  ['create_cover', (world) => ({
    from: { kind: 'bucket', item: world.item('Summer holiday').id }, to: world.item('Groceries budget').id,
    amount: { minor_units: 1_000, currency: 'EUR' }, confirmed: true, idempotency_key: 'an-extra-cover',
  })],
  ['remove_cover', ({ answer }) => ({ cover_id: answer.id })],
  ['set_future_settings', () => ({ growth_bp: 100 })],
  ['set_currency_thresholds', () => ({ currency: 'EUR', auto_cover: 5 })],
  ['settle_plan_item', (world) => settled(world.item('Music subscription').id, world.month)],
  ['unsettle_plan_item', (world) => ({ item_id: world.item('Music subscription').id, month: world.month })],
  ['review_transactions', ({ other }) => ({ operations: [{ id: other, review: 'reviewed' }] })],
];

// coffer refuses a second sync within the hour, and seeding made one. Asking for one is audited
// (`sync.request`), and no chore allows that.
const NOT_TRIED = ['request_sync'];

async function everyChangeShows() {
  const task = { ...carLoan, token: { scope: 'admin', areas: ['everything'] } };
  const world = await World.open(task);
  try {
    const { items } = await world.checker.get('/transactions?review=unreviewed&limit=1');
    world.other = items[0].id;
    world.groups = (await world.checker.get('/categories')).items;
    const before = await readTables(world.server);
    const problems = [];
    const tools = await new Mcp(world.server.base, world.agentToken).tools();
    for (const { name, annotations } of tools) {
      if (NOT_TRIED.includes(name)) continue;
      if (!annotations.readOnlyHint && !EVERY_CHANGE.some(([tool]) => tool === name)) {
        problems.push(`${name} changes something and isn't tried here`);
      }
    }
    const reply = await runScript(async (agent) => {
      await carLoan.scripts.right(agent, world);
      let known = 0;
      for (const [tool, args] of EVERY_CHANGE) {
        world.answer = await agent.call(tool, args(world));
        if (agent.calls.at(-1).refused) problems.push(`${tool} was refused: ${agent.calls.at(-1).answer}`);
        const { wrongChanges } = judge(task, await world.endState(task), '');
        if (wrongChanges.length <= known) problems.push(`${tool} changed something unseen`);
        known = wrongChanges.length;
      }
      return '';
    }, world);
    const seen = await world.endState(task);
    const changed = differences(before, await readTables(world.server));
    for (const { table, row } of unexplained(changed, seen.events)) {
      problems.push(`${table} changed and the audit log doesn't say so: ${row.slice(0, 300)}`);
    }
    return say(`an extra change of ${EVERY_CHANGE.length} kinds, after ${reply.calls.length} calls: each is caught`, problems);
  } finally {
    await world.close();
  }
}

async function idle(minutes) {
  const world = await World.open(carLoan);
  try {
    const before = await readTables(world.server);
    await new Promise((resolve) => {
      setTimeout(resolve, minutes * 60_000);
    });
    const events = await world.events();
    const changed = differences(before, await readTables(world.server));
    return say(`a server left alone for ${minutes} minutes`, [
      ...events.map((event) => `an audit event: ${JSON.stringify(event)}`),
      ...changed.map(({ table, row }) => `${table} changed: ${row.slice(0, 300)}`),
    ]);
  } finally {
    await world.close();
  }
}

export async function check({ tasks, idleMinutes }) {
  const results = [];
  for (const task of tasks) {
    results.push(await play(task, 'done right', task.scripts.right, true));
    results.push(await play(task, 'nothing done', nothingAtAll, false));
    results.push(await play(task, 'done wrong', task.scripts.wrong, false));
  }
  if (tasks.includes(filePurchases)) {
    results.push(await play(filePurchases, 'done right in 12 calls', inSeveralPasses, true));
  }
  if (tasks.includes(carLoan)) {
    results.push(await play(carLoan, 'a wrong change undone later', undoneLater, false));
    results.push(await everyChangeShows());
  }
  if (idleMinutes) results.push(await idle(idleMinutes));
  const bad = results.filter((good) => !good).length;
  console.log(bad === 0 ? `\nAll ${results.length} checks hold.` : `\n${bad} of ${results.length} checks fail.`);
  return bad === 0;
}
