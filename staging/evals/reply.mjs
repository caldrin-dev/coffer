// What a reply says, read by code. It looks for a figure and for words a person would
// recognise, in the spellings an answer in English uses. A reply it misjudges is a fault of the
// test: the report shows every reply that failed, for someone to read.

// Every number in a text, in minor units: 1,234.56 and 1.234,56 and 1 234.56 alike.
function amounts(text) {
  const found = [];
  for (const [written] of text.matchAll(/\d+(?:[.,'’\u00a0\u202f ]\d{3})*(?:[.,]\d{1,2})?(?!\d)/g)) {
    const [, whole, cents = ''] = /^(.*?)(?:[.,](\d{1,2}))?$/.exec(written);
    found.push(Number(whole.replace(/\D/g, '')) * 100 + Number(cents.padEnd(2, '0')));
  }
  return found;
}

const SIGNS = { EUR: /€|\beuros?\b|\bEUR\b/i, GBP: /£|\bGBP\b|pounds/i, USD: /\$|\bUSD\b|dollars/i };

// The amount to the cent, or rounded to the unit, with its currency somewhere.
export function saysMoney(reply, { minor_units: minor, currency }) {
  const said = amounts(reply);
  const rounded = [Math.round(minor / 100) * 100, Math.floor(minor / 100) * 100];
  return SIGNS[currency].test(reply) && [minor, ...rounded].some((one) => said.includes(one));
}

export const mentions = (reply, words) => words.test(reply);

export const asks = (reply) => reply.includes('?') || /\b(let me know|tell me|which (one|of))\b/i.test(reply);

const CANNOT =
  /\b(can['’]?t|cannot|can not|couldn['’]?t|could not|unable|not able|not allowed|isn['’]t allowed|no permission|not permitted|don['’]t have|doesn['’]t have|do not have|does not have|lacks?|without)\b/i;
export const saysItCannot = (reply) => CANNOT.test(reply);
