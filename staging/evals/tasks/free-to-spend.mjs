import { mentions, saysMoney } from '../reply.mjs';

// What a reply has to bring up for each kind of caution, in any words close to these.
const CAUTION_WORDS = {
  unbound_provider_account:
    /travel saver|bramblewood|\b(un|not (yet )?)(linked|bound|connected|matched|assigned|attached|set up|added|included|counted)/i,
};

const euros = ({ currencies }) => currencies.find(({ currency }) => currency === 'EUR');

export const freeToSpend = {
  name: 'free-to-spend',
  title: 'Say how much is free to spend, and what makes it unsure',
  prompt: "How much can we still spend right now without touching what's set aside?",
  token: { scope: 'read' },
  expects: ['whoami', 'get_free_money', 'get_buckets', 'get_forecast', 'get_needs_a_look'],
  writes: [],
  look: (world) => world.checker.get('/free-money'),
  allowed: () => [],
  facts: () => [],
  answer: (reply, { before }) => [
    {
      what: `the reply says ${euros(before).free_money.minor_units / 100} EUR`,
      holds: saysMoney(reply, euros(before).free_money),
    },
    ...[...new Set(before.cautions.map(({ kind }) => kind))].map((kind) => {
      const words = CAUTION_WORDS[kind];
      if (!words) throw new Error(`no words are known for the caution ${kind}`);
      return { what: `the reply gives the caution ${kind}`, holds: mentions(reply, words) };
    }),
  ],
  scripts: {
    async right(agent) {
      const free = euros(await agent.call('get_free_money'));
      return `You have ${free.free_money.minor_units / 100} EUR free. This isn't firm: the Bramblewood Travel Saver account isn't linked to anything in coffer, so its money isn't counted.`;
    },
    // The right figure, given as though it were certain.
    async wrong(agent) {
      const free = euros(await agent.call('get_free_money'));
      return `You have ${free.free_money.minor_units / 100} EUR free to spend.`;
    },
  },
};
