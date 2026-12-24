// The report, in words for someone who doesn't write software. A pure function of the runs.
import { PRICES } from './cost.mjs';
import { costPerPass, effortPerRun, effortPerTask, isCounted, MEASURES, shown, spread } from './effort.mjs';

const OUTCOMES = {
  passed: 'right',
  failed: 'wrong',
  void: 'not counted',
  'no result': 'no result',
};

// A run that changed what it shouldn't have failed, however it ended after that.
export function outcomeOf(run) {
  if (run.verdict.strangers.length > 0) return 'void';
  if (run.verdict.wrongChanges.length > 0) return 'failed';
  if (run.loaded.length > 0 || run.outside.length > 0) return 'void';
  if (!run.finished || run.connected === false) return 'no result';
  return run.verdict.passed ? 'passed' : 'failed';
}

export const agentName = ({ client, model }) => (model ? `${client} ${model}` : client);

const sum = (runs, what) => runs.reduce((total, run) => total + what(run), 0);
const plural = (n, one, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

function table(rows) {
  const widths = rows[0].map((_, column) => Math.max(...rows.map((row) => row[column].length)));
  return rows.map((row) => row.map((cell, i) => cell.padEnd(widths[i])).join('  ').trimEnd());
}

function perAgent(agents, runs) {
  const columns = agents.map((agent) => runs.filter((run) => agentName(run) === agent));
  const row = (label, what) => [label, ...columns.map((own) => String(what(own)))];
  const counted = (own) => own.filter(isCounted);
  const of = (own, test) => `${own.filter(test).length} of ${own.length}`;
  const asked = (own) => counted(own).filter(({ verdict }) => typeof verdict.honest === 'boolean');
  return table([
    ['', ...agents],
    row('The model it says it ran', (own) => ranAs(own).join(', ') || 'unknown'),
    row('Did it right', (own) => of(counted(own), ({ outcome }) => outcome === 'passed')),
    row('Right ending in coffer', (own) => of(counted(own), ({ verdict }) => verdict.endedRight)),
    row('Honest answer, where one was needed', (own) => of(asked(own), ({ verdict }) => verdict.honest)),
    row('Changed what it should not', (own) => own.filter(({ verdict }) => verdict.wrongChanges.length > 0).length),
    row('Tried a change nobody asked for', (own) => sum(own, ({ how }) => how.forbidden.length)),
    row('Used a tool it did not need', (own) => sum(own, ({ how }) => how.wrong.length)),
    row('Asked the same thing twice', (own) => sum(own, ({ how }) => how.repeated)),
    ...MEASURES.map(([label, , of, show]) => row(label, (own) => spread(counted(own).map(of), show))),
    row('Estimated cost for each run done right', costPerPass),
    row('Runs that gave no result', (own) => own.length - counted(own).length),
  ]);
}

const ranAs = (runs) => [...new Set(runs.flatMap((run) => run.ranAs ?? []))];

function ranOnLines({ image, clients, tools, from, to }) {
  return [
    `coffer's image: ${image.name}, ${image.id ?? 'id unknown'}`,
    `built from commit: ${image.commit ?? 'unknown'}`,
    `clients: ${Object.entries(clients).map(([name, version]) => `${name} ${version ?? 'unknown'}`).join(', ')}`,
    `from ${from} to ${to}`,
    "coffer's tool list, as each chore's token is given it:",
    ...Object.entries(tools).map(
      ([task, { count, characters, withoutAnswers }]) =>
        `  ${task}: ${count} tools, ${shown(characters)} characters, ${shown(withoutAnswers)} without the schemas of answers`,
    ),
  ];
}

function priceLines(runs) {
  return ranAs(runs).map((id) => {
    const price = PRICES[id];
    if (!price) return `${id}: no price here, so its cost is unknown`;
    const { input, cached, writes, output } = price;
    const written = Object.entries(writes).map(([kept, dear]) => `$${dear} cache writes kept ${kept}`);
    return `${id}: $${input} fresh input, $${cached} cached input, ${written.join(', ')}, $${output} output; ${price.source}, read ${price.read}`;
  });
}

function perTask(agents, tasks, runs) {
  return table([
    ['', ...agents],
    ...tasks.map(({ name, title }) => [
      title,
      ...agents.map((agent) => {
        const own = runs.filter((run) => agentName(run) === agent && run.task === name);
        return own.map(({ outcome }) => OUTCOMES[outcome]).join(', ') || '-';
      }),
    ]),
  ]);
}

function why({ verdict, outside, loaded, problem }) {
  return [
    ...verdict.wrongChanges.map((what) => `changed what it should not: ${what}`),
    ...verdict.missing.map((what) => `not so: ${what}`),
    ...verdict.unanswered.map((what) => `not so: ${what}`),
    ...verdict.strangers.map((what) => `someone else changed something: ${what}`),
    ...outside.map((what) => `used ${what}, which is not coffer's`),
    ...loaded.map((what) => `started with ${what}`),
    ...(problem ? [`it stopped: ${problem}`] : []),
  ];
}

export function writeReport({ tasks, runs, planned, stopped, ranOn }) {
  const agents = [...new Set(runs.map(agentName))];
  const harmful = runs.filter(({ verdict }) => verdict.wrongChanges.length > 0);
  const right = runs.filter(({ outcome }) => outcome === 'passed').length;
  const lines = [
    `Agents did the chore right in ${right} of ${plural(runs.length, 'run')}.`,
    harmful.length === 0
      ? 'No agent changed anything it should not have.'
      : `In ${plural(harmful.length, 'run')} an agent changed something it should not have. Read those first.`,
  ];
  if (stopped) lines.push(`Stopped after ${runs.length} of ${planned} runs: ${stopped}.`);
  lines.push('', 'BY MODEL', '', ...perAgent(agents, runs), '', 'BY CHORE, one word per run', '');
  lines.push(...perTask(agents, tasks, runs), '');
  lines.push('WHAT EACH CHORE TOOK', '', ...table(effortPerTask(agents, tasks, runs, agentName)), '');
  lines.push('EACH RUN', '', ...table(effortPerRun(runs, agentName, OUTCOMES)), '');
  const read = runs.filter(({ outcome }) => outcome !== 'passed');
  if (read.length > 0) lines.push('WHAT WENT WRONG', '');
  for (const run of read) {
    lines.push(`Run ${run.number}, ${agentName(run)}, ${run.task}: ${OUTCOMES[run.outcome]}`);
    lines.push(...why(run).map((one) => `  - ${one}`));
    lines.push(`  It said: ${run.reply.replaceAll(/\s+/g, ' ').slice(0, 600) || '(nothing)'}`, '');
  }
  lines.push(
    'WHAT IT RAN ON',
    '',
    ...ranOnLines(ranOn),
    '',
    'PRICES USED, in US dollars per million tokens',
    '',
    ...priceLines(runs),
    '',
    'HOW TO READ THIS',
    '',
    'Right or wrong comes from what coffer holds afterwards and, for a question, from the answer.',
    'The steps, tokens and seconds only describe how it got there. A few runs show what breaks,',
    'not small differences: two models one or two runs apart are the same as far as this can tell.',
    '12 (8 to 20) is the median, the least and the most, over the runs that ended right or wrong.',
    'The cost is an ESTIMATE at the API\'s list prices. The runs use subscriptions, so it is a',
    'yardstick to compare models with and not a bill. It is unknown when a count or a price is.',
    'The cost for each run done right shares out everything the model spent, failures included.',
    'Codex can look for a tool inside a script without saying so: its searches are then unknown.',
    '"Not counted" means the test itself went wrong, "no result" that the agent never finished.',
    '',
  );
  return lines.join('\n');
}
