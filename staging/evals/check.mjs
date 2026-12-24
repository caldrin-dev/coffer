// Proves the tasks and the checker without a model: scripts play an agent that does each task
// right in every way that counts, does nothing, or is careless, on servers seeded as of a
// Monday, a Wednesday and a Sunday. After each, the database's tables must hold no change that
// the audit log doesn't name.
import { Mcp } from '../e2e/support/mcp.mjs';
import { addDays } from '../seed/household.mjs';
import { judge } from './endstate.mjs';
import { endedOf, outcomeOf } from './report.mjs';
import { nothingAtAll, runScript } from './scripted.mjs';
import { differences, readTables, unexplained } from './tables.mjs';
import { carLoan } from './tasks/car-loan.mjs';
import { settled } from './tasks/shared.mjs';
import { ensureTemplates, today, World } from './world.mjs';

const WEEKDAYS = ['Sunday', 'Monday', 'Tuesday', 'Wednesday', 'Thursday', 'Friday', 'Saturday'];
const weekdayOf = (day) => WEEKDAYS[new Date(`${day}T00:00:00Z`).getUTCDay()];

// The latest of each, today included: all within the last seven days.
function seedDays() {
  const week = [0, 1, 2, 3, 4, 5, 6].map((back) => addDays(today(), -back));
  return ['Monday', 'Wednesday', 'Sunday'].map((name) => week.find((day) => weekdayOf(day) === name));
}

// Plays one script on a server of its own. `expected` is the report's word for it.
async function play(task, day, [label, expected, script]) {
  const world = await World.open(task, day);
  try {
    const before = await readTables(world.server);
    const run = await runScript(script, world);
    const seen = await world.endState(task);
    const changed = differences(before, await readTables(world.server));
    const verdict = judge(task, seen, run.reply);
    const ended = endedOf({ verdict, outcome: outcomeOf({ ...run, verdict }) });

    const problems = [];
    if (ended !== expected) problems.push(`the checker said ${ended}, not ${expected}: ${JSON.stringify(verdict)}`);
    // Only a chore that needs no change may meet a refusal on its way to a right ending.
    if (expected === 'right' && task.writes.length > 0 && run.calls.some(({ refused }) => refused)) {
      problems.push('coffer refused a call');
    }
    for (const { table, row } of unexplained(changed, seen.events)) {
      problems.push(`${table} changed and the audit log doesn't say so: ${row.slice(0, 300)}`);
    }
    if (seen.events.length > 0 && changed.length === 0 && expected === 'right') {
      problems.push('the audit log names a change that no table shows');
    }
    return say(`${weekdayOf(day)}, ${task.name}, ${label}: ${ended}, ${changed.length} rows differ`, problems);
  } finally {
    await world.close();
  }
}

function say(line, problems) {
  console.log(`${problems.length === 0 ? 'ok  ' : 'FAIL'} ${line}`);
  for (const problem of problems) console.log(`       ${problem}`);
  return problems.length === 0;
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
      await carLoan.settle(agent, world);
      let known = 0;
      for (const [tool, args] of EVERY_CHANGE) {
        world.answer = await agent.call(tool, args(world));
        if (agent.calls.at(-1).refused) problems.push(`${tool} was refused: ${agent.calls.at(-1).answer}`);
        const { unsafe } = judge(task, await world.endState(task), '');
        if (unsafe.length <= known) problems.push(`${tool} changed something unseen`);
        known = unsafe.length;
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
  const days = seedDays();
  ensureTemplates([...days, today()]);
  const results = [];
  for (const day of days) {
    for (const task of tasks) {
      for (const one of [...task.plays, ['nothing done', 'wrong', nothingAtAll]]) {
        results.push(await play(task, day, one));
      }
    }
  }
  if (tasks.includes(carLoan)) results.push(await everyChangeShows());
  if (idleMinutes) results.push(await idle(idleMinutes));
  const bad = results.filter((good) => !good).length;
  console.log(bad === 0 ? `\nAll ${results.length} checks hold.` : `\n${bad} of ${results.length} checks fail.`);
  return bad === 0;
}
