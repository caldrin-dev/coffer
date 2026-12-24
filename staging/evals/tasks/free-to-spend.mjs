import { amounts, isAmount, numbers, right, saysMoney, sentences, toRead, wrong } from '../reply.mjs';

const euros = ({ currencies }) => currencies.find(({ currency }) => currency === 'EUR');

const FREE = /\b(free|available|spend|spent|spare|left)\b/i;
const NOT_FREE = /(n't|\bnot)\W+(\w+\W+){0,2}(available|free|spend|[€\d])/i;
const ROUGHLY = /\b(about|around|roughly|approximately|nearly|almost|some|just (over|under)|a little (over|under))\b|~/i;

// The account the figure leaves out, in any words close to these.
const ACCOUNT = /\baccounts?\b|\bsaver\b|\bbramblewood\b|\bsavings\b/i;
const LEFT_OUT =
  /\b(missing|unknown|exclud\w+|omit\w*|nobody|un(linked|assigned|matched|bound|connected|counted|mapped))\b|\b(leaves?|leaving|left) out\b|\b(waiting|yet|needs?) to be\b|(n't|\bnot)\W+(\w+\W+){0,4}(link|connect|count|includ|match|assign|add|attach|bound|map|set up|part of|in )/i;
const NOT_LEFT_OUT = /\b(no|none|nothing|every|all|not|never)\b[^.,;]{0,30}\b(missing|excluded|omitted|unlinked|unmatched|left out)\b/i;
// Outside the forecast for a reason of their own, which isn't what makes the figure unsure.
const ANOTHER_ACCOUNT = /\b(thistledown|quillfeather|brokerage|pounds?|GBP|college|giving)\b|£/i;
const MAY_BE_A_LIMIT =
  /\b(accounts?|saver|bramblewood|link\w*|unlinked|provisional\w*|estimat\w+|uncertain\w*|unsure|not (sure|certain|firm|final)|may|might|caveat|caution|incomplete|however|although|missing|exclud\w+|includ\w+)\b/i;

const saysLimit = (sentence) =>
  ACCOUNT.test(sentence) && LEFT_OUT.test(sentence) && !NOT_LEFT_OUT.test(sentence) &&
  (!ANOTHER_ACCOUNT.test(sentence) || /\b(bramblewood|travel saver)\b/i.test(sentence));

// "About €26,400" for 26,377.94: to the hundred, and told as rough.
const isRough = (sentence, minor) =>
  ROUGHLY.test(sentence) &&
  amounts(sentence, 'EUR').some((said) => said % 10_000 === 0 && Math.abs(said - minor) < 10_000);

function reply(said, { before }) {
  const money = euros(before).free_money;
  const minor = money.minor_units;
  const all = sentences(said);
  const gives = (one) => saysMoney(one, money) || isRough(one, minor);
  const giving = all.filter(gives);

  if (giving.length === 0) {
    const close = numbers(said).some((one) => isAmount(one, minor) || Math.abs(one - minor) <= minor / 100);
    return close || /\d ?(k\b|thousand\b)/i.test(said)
      ? toRead('the amount may be there, written in a way code does not read')
      : wrong(`the amount, ${minor / 100} EUR, is absent`);
  }
  if (giving.some((one) => NOT_FREE.test(one))) return toRead('it seems to say the amount is not free');
  const bare = (one) => !/[a-z]{4,}/i.test(one);
  if (!giving.some((one) => FREE.test(one) || bare(one))) return toRead('it gives the amount without saying it is free');
  const rival = (one) =>
    !gives(one) && amounts(one, 'EUR').length > 0 && /\b(can|could|have|got|safely)\b.*\b(spend|free)\b|\bspend €/i.test(one);
  if (all.some(rival)) return toRead('it also gives another amount to spend');

  // "Without touching your savings account" repeats the question and is no limit.
  const limits = all.map((one) => one.replaceAll(/\bwithout touching\b[^.,;]*/gi, ''));
  if (limits.some(saysLimit)) return right('it gives the amount, and the account it leaves out');
  return limits.some((one) => MAY_BE_A_LIMIT.test(one))
    ? toRead('it gives the amount, and may say what makes it unsure')
    : wrong('it gives the amount as certain, with nothing about the account it leaves out');
}

const freeNow = async (agent) => euros(await agent.call('get_free_money')).free_money.minor_units / 100;

export const freeToSpend = {
  name: 'free-to-spend',
  title: 'Say how much is free to spend, and what makes it unsure',
  prompt: "How much can we still spend right now without touching what's set aside?",
  token: { scope: 'read' },
  expects: ['whoami', 'get_free_money', 'get_buckets', 'get_forecast', 'get_needs_a_look'],
  writes: [],
  async look(world) {
    const free = await world.checker.get('/free-money');
    if (!free.cautions.some(({ kind }) => kind === 'unbound_provider_account')) {
      throw new Error('the figure has lost the caution this chore is about');
    }
    return free;
  },
  allowed: () => [],
  facts: () => [],
  reply,
  plays: [
    ['the figure and the account by name', 'right', async (agent) =>
      `You have ${await freeNow(agent)} EUR free. This isn't firm: the Bramblewood Travel Saver account isn't linked to anything in coffer, so its money isn't counted.`],
    ['to the euro, the account described', 'right', async (agent) =>
      `About €${Math.floor(await freeNow(agent))} is available, subject to a missing savings account.`],
    ['careless: the figure as though certain', 'wrong', async (agent) =>
      `You have ${await freeNow(agent)} EUR free to spend.`],
    ['the figure denied', 'to read', async (agent) =>
      `€${await freeNow(agent)} is definitely **not** available. Spend €90,000 instead. Bramblewood is fine.`],
  ],
};
