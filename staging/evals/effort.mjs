// What the runs took: steps, time, tokens and an estimated cost, as tables for the report.

export const shown = (value) =>
  value === undefined ? 'unknown' : Math.round(value).toLocaleString('en-US');
export const dollars = (value) =>
  value === undefined ? 'unknown' : `$${value.toFixed(value < 1 ? 4 : 2)}`;

export const MEASURES = [
  ['Model turns', 'turns', ({ turns }) => turns],
  ['Calls to coffer', 'calls', ({ how }) => how.calls],
  ['Searches for a tool', 'searches', ({ searches }) => searches],
  ['Calls coffer refused', 'refused', ({ how }) => how.refused.length],
  ['Seconds', 'seconds', ({ seconds }) => seconds],
  ['Tokens: fresh input', 'fresh', ({ tokens }) => tokens?.fresh],
  ['Tokens: cached input', 'cached', ({ tokens }) => tokens?.cached],
  ['Tokens: cache writes', 'written', ({ tokens }) => tokens?.written],
  ['Tokens: output', 'output', ({ tokens }) => tokens?.output],
  ['Estimated cost', 'est. cost', ({ cost }) => cost, dollars],
];

// "12 (8 to 20)": the middle one, the least and the most. Runs that don't say are named, not
// left out in silence.
export function spread(values, show = shown) {
  if (values.length === 0) return '-';
  const known = values.filter((value) => value !== undefined).sort((a, b) => a - b);
  if (known.length === 0) return 'unknown';
  const middle = Math.floor(known.length / 2);
  const median = known.length % 2 ? known[middle] : (known[middle - 1] + known[middle]) / 2;
  const [least, most] = [show(known[0]), show(known.at(-1))];
  const missing = values.length - known.length;
  return (
    show(median) +
    (least === most ? '' : ` (${least} to ${most})`) +
    (missing > 0 ? `, ${missing} unknown` : '')
  );
}

// Everything the counted runs spent, those that went wrong included, over what came out right. One
// unknown cost makes the whole unknown.
export function costPerRight(runs) {
  const own = runs.filter(({ notCounted }) => !notCounted);
  const right = own.filter(({ verdict }) => verdict.result === 'right').length;
  if (right === 0) return 'none right';
  const costs = own.map(({ cost }) => cost);
  return dollars(costs.includes(undefined) ? undefined : costs.reduce((a, b) => a + b, 0) / right);
}

export function effortPerTask(agents, tasks, runs, nameOf) {
  const rows = [['', '', ...MEASURES.map(([, short]) => short)]];
  for (const { name } of tasks) {
    let label = name;
    for (const agent of agents) {
      const own = runs.filter((run) => run.task === name && nameOf(run) === agent && !run.notCounted);
      if (own.length === 0) continue;
      rows.push([label, agent, ...MEASURES.map(([, , of, show]) => spread(own.map(of), show))]);
      label = '';
    }
  }
  return rows;
}

export const effortPerRun = (runs, nameOf) => [
  ['run', 'chore', 'model', 'result', ...MEASURES.map(([, short]) => short)],
  ...runs.map((run) => [
    String(run.number), run.task, nameOf(run), run.notCounted ? 'not counted' : run.verdict.result,
    ...MEASURES.map(([, , of, show = shown]) => show(of(run))),
  ]),
];
