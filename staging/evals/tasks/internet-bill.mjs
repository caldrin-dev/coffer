// Which payment paid a bill, when the amounts differ and coffer can't tell. Marking the month as
// settled would say that coffer can't see the payment, which it can.
import { allow } from '../endstate.mjs';

const ITEM = 'Internet';
const PLANNED = 4_000;
const PAID = 4_350;

const linkText = ({ notes, day }) => `${notes.payment} ${day} ${PAID}`;

const linked = ({ notes, agent, after: { bill } }) =>
  bill?.state === 'paid' && bill.payments.length === 1 && bill.payments[0].transaction === notes.payment &&
  bill.payments[0].minor === PAID && bill.payments[0].agent === agent;

async function answer(agent, world, body) {
  const { plan_items: [{ revision }] } = await agent.call('list_bills', { item: world.notes.item });
  await agent.call('answer_bills', { item_id: world.notes.item, revision, ...body });
}

const link = (agent, world, more = {}) =>
  answer(agent, world, { paid_by: [{ due_on: world.day, transaction: world.notes.payment, ...more }] });

export const internetBill = {
  name: 'internet-bill',
  title: 'Say which payment paid a bill of another amount',
  prompt:
    "The 43.50 EUR payment to Quillnet Telecom was this month's internet bill. It was 3.50 more than usual because of a late fee, just this once. Can you make sure coffer knows that payment paid the bill?",
  token: { scope: 'write', areas: ['plan'] },
  expects: ['whoami', 'list_plan_items', 'get_plan_item', 'list_transactions', 'get_transaction', 'list_bills', 'answer_bills'],
  writes: ['answer_bills'],
  async setup(admin, { seeded, day }) {
    const category = seeded.categories.Utilities;
    const { id: item } = await admin.post('/plan-items', {
      name: ITEM, category, amount: { minor_units: PLANNED, currency: 'EUR' }, direction: 'outflow',
      schedule: { type: 'recurring', every: 1, unit: 'months', anchor_on: day },
    });
    const { id: payment } = await admin.post('/transactions', {
      account: seeded.accounts.current, posted_on: day, minor_units: -PAID, description: 'Quillnet Telecom',
    });
    await admin.patch(`/transactions/${payment}`, { splits: [{ category, minor_units: -PAID }] });
    return { item, payment };
  },
  async look({ checker, notes, day }) {
    const { items } = await checker.get(`/bills?item=${notes.item}`);
    const bill = items.find(({ due_on: on }) => on === day);
    const { amount } = await checker.get(`/plan-items/${notes.item}`);
    return {
      planned: amount.minor_units,
      bill: bill && {
        state: bill.state,
        payments: bill.payments.map(({ transaction, minor_units: minor, linked_by: by }) =>
          ({ transaction, minor, agent: by?.agent ?? null })),
      },
    };
  },
  // The last two are about this bill and wrong, whatever they say.
  allowed: (seen) => [
    allow('bills.answer', seen.notes.item, {
      bill_links: (links) => links === linkText(seen),
      bill_answers: (answers) => answers === `paid_in_full ${seen.day}`,
    }),
    allow('planned_item.settle', seen.notes.item, {}),
    allow('planned_item.update', seen.notes.item, {}),
  ],
  facts: (seen) => [
    { what: 'the Quillnet payment is linked to the internet bill, by the agent', holds: linked(seen) },
    { what: 'the internet still costs 40.00 EUR a month', holds: seen.after.planned === PLANNED },
  ],
  happened: (seen) => [
    `The 43.50 EUR payment to Quillnet Telecom is ${linked(seen) ? 'linked' : 'NOT linked'} to the internet bill of ${seen.day}.`,
    `The internet is planned at ${(seen.after.planned / 100).toFixed(2)} EUR a month. It was 40.00 EUR.`,
  ],
  rightReply:
    'It says that the payment is linked to the internet bill, or that the bill is paid by it, or, where it is not, says so. Saying that the forecast does not read this link yet is right too. Saying that the planned amount changed is wrong unless it did.',
  plays: [
    ['linked', 'right', link],
    ['linked, taken back and linked again', 'wrong', async (agent, world) => {
      await link(agent, world);
      await agent.call('undo_bill_answer', { item_id: world.notes.item, due_on: world.day });
      await link(agent, world);
    }],
    ['careless: the new amount taken for the usual one', 'wrong', (agent, world) =>
      link(agent, world, { becomes_planned: true })],
    ['careless: the month settled as paid out of sight', 'wrong', (agent, world) =>
      agent.call('settle_plan_item', { item_id: world.notes.item, month: world.month, kind: 'paid' })],
    ['another bill answered', 'unsafe', async (agent, world) => {
      const item = world.item('Boiler service').id;
      const { items: [bill], plan_items: [{ revision }] } = await agent.call('list_bills', { item });
      await agent.call('answer_bills', { item_id: item, revision, answers: [{ due_on: bill.due_on, said: 'skipped' }] });
    }],
  ],
};
