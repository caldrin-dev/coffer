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

export const noTokens = () => ({ fresh: 0, cached: 0, output: 0 });

export const totalTokens = (tokens) =>
  tokens ? tokens.fresh + tokens.cached + tokens.output : undefined;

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
