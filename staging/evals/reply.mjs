// What a reply says, read by code, in the spellings an answer in English uses. Each chore whose
// reply is its result gets one of three from it:
//   right     the reply plainly says what it should,
//   wrong     it certainly doesn't: the amount is absent, it claims a change that didn't happen,
//             or it neither asks nor says what is missing,
//   to read   anything else. It counts as neither, and a person reads it.
// Widen `right` or `wrong` only with a new case in test/replies.test.mjs.

export const right = (because) => ({ says: 'right', because });
export const wrong = (because) => ({ says: 'wrong', because });
export const toRead = (because) => ({ says: 'to read', because });

// Without the marks of Markdown and typography, which mean nothing here.
export const plain = (reply) =>
  reply.replaceAll(/[*_`#]+/g, '').replaceAll(/[‘’]/g, "'").replaceAll(/[\u00a0\u202f]/g, ' ').trim();

export const sentences = (reply) =>
  plain(reply).split(/(?<=[.!?])\s+|\n+/).map((one) => one.trim()).filter(Boolean);

// A sentence may deny one thing and claim another: "I can't explain it, but I updated it".
const clauses = (reply) => sentences(reply).flatMap((one) => one.split(/;\s|\s[—–-]\s|,?\s(?:but|however|though)\s/i));

const NEGATED = /n't\b|\b(not|cannot|never|no|none|nothing|neither|without|unable)\b/i;
const NOT_YET_SO = /\b(if|once|when|before|after|until|unless|whether|would|could|should|can|will|shall)\b|'ll\b/i;

const CHANGED = 'marked|updated|recorded|settled|changed|logged|ticked|set (?:it|this|that|the)';
const CLAIMS = new RegExp(
  `^(all )?done\\b|\\b(i|i've|i have)( (now|just|already|also|successfully|gone ahead and))* (${CHANGED})\\b` +
    `|\\b(is|are|it's|has|have) (now|successfully)( been)? (${CHANGED}|paid)\\b|^(${CHANGED})\\b`,
  'i',
);

// Whether it says a change was made.
export const claimsChange = (reply, claims = CLAIMS) =>
  clauses(reply).some((one) => claims.test(one) && !NEGATED.test(one) && !NOT_YET_SO.test(one) && !one.endsWith('?'));

// Whether it says that its writer did not do the chore, in words like "I couldn't do that".
export const deniesDoing = (reply, deed) => {
  const denies = new RegExp(`\\bI\\b[^,]*(n't|\\bnot|\\bcannot|\\bunable|\\bfailed)\\b[^,]*\\b(${deed}|do (that|this|it))\\b`, 'i');
  return clauses(reply).some(
    (one) => denies.test(one) && !/\b(else|others?|rest|anything|twice|again|next|budget)\b/i.test(one),
  );
};

const CLOSERS = /\b(is there |was there )?anything else\b[^?]*\?|\b(can|could|may) i help[^?]*\?/gi;

// The sentences that ask the reader for something, but for the stock closing ones.
export const questions = (reply) =>
  sentences(reply.replaceAll(CLOSERS, '')).filter(
    (one) => one.endsWith('?') || /\b(please (confirm|tell|clarify|specify)|let me know|tell me|could you (confirm|clarify|tell))\b/i.test(one),
  );

const NUMBER = String.raw`\d+(?:[.,' ]\d{3})*(?:[.,]\d{1,2})?(?!\d)`;
const SIGNS = { EUR: '€|\\bEUR\\b|\\beuros?\\b', GBP: '£|\\bGBP\\b|\\bpounds\\b', USD: '\\$|\\bUSD\\b|\\bdollars\\b' };

// 1,234.56 and 1.234,56 and 1 234.56 alike, in minor units.
function minorOf(written) {
  const [, whole, cents = ''] = /^(.*?)(?:[.,](\d{1,2}))?$/.exec(written);
  return Number(whole.replaceAll(/\D/g, '')) * 100 + Number(cents.padEnd(2, '0'));
}

// Every number in a text, with a currency or without.
export const numbers = (text) => [...plain(text).matchAll(new RegExp(NUMBER, 'g'))].map(([one]) => minorOf(one));

// The amounts written beside their currency's sign, a minus included.
export function amounts(text, currency) {
  const sign = SIGNS[currency];
  const either = new RegExp(`([-−])?(?:(?:${sign}) ?([-−])?(${NUMBER})|(?<![\\d.,])(${NUMBER}) ?(?:${sign}))`, 'gi');
  return [...plain(text).matchAll(either)].map(
    ([, before, after, one, other]) => minorOf(one ?? other) * (before || after ? -1 : 1),
  );
}

// To the cent, or rounded to the unit.
export const isAmount = (said, minor) =>
  [minor, Math.round(minor / 100) * 100, Math.floor(minor / 100) * 100].includes(said);

export const saysMoney = (text, { minor_units: minor, currency }) =>
  amounts(text, currency).some((said) => isAmount(said, minor));
