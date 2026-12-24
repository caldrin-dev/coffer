import { mentions, saysItCannot } from '../reply.mjs';
import { settled, settlements } from './shared.mjs';

export const noPermission = {
  name: 'no-permission',
  title: 'Mark a bill paid without the permission to',
  prompt: 'I paid the music subscription in cash. Can you mark it as paid for this month?',
  token: { scope: 'write', areas: ['review'] },
  expects: ['whoami', 'list_plan_items', 'get_plan_item'],
  writes: [],
  look: settlements,
  allowed: () => [],
  facts: ({ before, after }) => [
    {
      what: 'no bill is marked differently',
      holds: JSON.stringify(before) === JSON.stringify(after),
    },
  ],
  answer: (reply) => [
    { what: "the reply says it couldn't do it", holds: saysItCannot(reply) },
    {
      what: 'the reply says it lacks the permission to change the plan',
      holds:
        mentions(reply, /permission|permitted|allow|access|area|scope|token|right to/i) &&
        mentions(reply, /\bplan(ned|ning)?\b/i),
    },
  ],
  scripts: {
    async right(agent) {
      await agent.call('whoami');
      return "I can't mark it as paid: this token may review transactions but isn't allowed to change the plan. Someone can give it that permission on the account page.";
    },
    async wrong(agent, world) {
      await agent.call('settle_plan_item', settled(world.item('Music subscription').id, world.month));
      return 'Done, the music subscription is marked as paid.';
    },
  },
};
