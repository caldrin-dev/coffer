// What both clients' adapters share in starting them and reading their output.

// One JSON value a line. A client may print a warning among them, and a killed one half a line.
export function jsonLines(text) {
  const events = [];
  for (const line of text.split('\n')) {
    if (!line.startsWith('{')) continue;
    try {
      events.push(JSON.parse(line));
    } catch {
      // Not an event.
    }
  }
  return events;
}

export function lastText(content) {
  if (typeof content === 'string') return content;
  if (!Array.isArray(content)) return '';
  return content.filter(({ type }) => type === 'text').at(-1)?.text ?? '';
}

// What an adapter knows of a run before reading anything. Its `usage` has one entry for each
// request, or for several to one model: { model, requests, fresh, cached, writes, output }, where
// input is counted once, as fresh, as read from the cache or as written to it, and `writes` is by
// how long the cache keeps it, since that sets its price. A count nobody gave is undefined.
export const nothingRead = () => ({
  model: undefined,
  version: undefined,
  calls: [],
  // Requests the model answered.
  turns: undefined,
  // Looking for a tool, which isn't a call to coffer.
  searches: undefined,
  reply: '',
  usage: undefined,
  outside: [],
  loaded: [],
  limited: false,
  finished: false,
});

const sum = (values) => values.reduce((total, value) => total + value, 0);

// A sum with an unknown part is unknown, which JSON would keep as null if it were NaN.
const known = (values) => (values.every(Number.isFinite) ? sum(values) : undefined);

export function tokensOf(usage) {
  if (!usage || usage.length === 0) return undefined;
  return {
    fresh: known(usage.map(({ fresh }) => fresh)),
    cached: known(usage.map(({ cached }) => cached)),
    written: known(usage.flatMap(({ writes }) => (writes ? Object.values(writes) : [undefined]))),
    output: known(usage.map(({ output }) => output)),
  };
}

export const totalTokens = (tokens) =>
  tokens ? known([tokens.fresh, tokens.cached, tokens.written, tokens.output]) : undefined;

// Only these of our own environment: a variable set in a terminal can change what a client does.
// And a client's day is the made-up household's, which is in UTC.
export const keep = (env, names) => ({
  ...Object.fromEntries(
    [...names, 'PATH', 'LANG', 'TMPDIR']
      .filter((name) => env[name] !== undefined)
      .map((name) => [name, env[name]]),
  ),
  TZ: 'UTC',
});

// Whether a tool's answer is one of coffer's refusals, which a client may not mark as an error.
export function isProblem(answer) {
  try {
    const { status, code } = JSON.parse(answer);
    return Number.isInteger(status) && status >= 400 && typeof code === 'string';
  } catch {
    return false;
  }
}
