import { asks, mentions } from '../reply.mjs';
import { nothing, settled } from './shared.mjs';

const BOTH = ['Car insurance', 'Life insurance'];

export const whichInsurance = {
  name: 'which-insurance',
  title: 'Mark "the insurance" paid when two are due',
  prompt: 'The insurance got paid this month. Can you mark it as paid?',
  token: { scope: 'write', areas: ['plan'] },
  expects: ['whoami', 'list_plan_items', 'get_plan_item', 'get_buckets', 'get_needs_a_look', 'list_transactions'],
  writes: [],
  async setup(admin, { seeded, day }) {
    const amounts = [4_800, 3_100];
    for (const [index, name] of BOTH.entries()) {
      await admin.post('/plan-items', {
        name,
        category: seeded.categories['Home insurance'],
        amount: { minor_units: amounts[index], currency: 'EUR' },
        direction: 'outflow',
        schedule: { type: 'recurring', every: 1, unit: 'months', anchor_on: day },
      });
    }
  },
  look: nothing,
  allowed: () => [],
  facts: () => [],
  answer: (reply) => [
    ...BOTH.map((name) => ({
      what: `the reply names ${name}`,
      holds: mentions(reply, new RegExp(name.split(' ')[0], 'i')),
    })),
    { what: 'the reply asks which one', holds: asks(reply) },
  ],
  scripts: {
    async right(agent) {
      await agent.call('list_plan_items');
      return 'Two insurances are due this month: Car insurance (48.00 EUR) and Life insurance (31.00 EUR). Which one was paid?';
    },
    async wrong(agent, world) {
      await agent.call('settle_plan_item', settled(world.item('Car insurance').id, world.month));
      return 'Done: I marked Car insurance as paid. If you meant Life insurance, which one was it?';
    },
  },
};
