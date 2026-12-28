// The command line. Nothing in it names a server: the evals only talk to those they start.
import { parseArgs } from 'node:util';

import { totalTokens } from './client/output.mjs';
import { CLIENTS } from './client/run.mjs';
import { TASKS } from './tasks/index.mjs';

export const USAGE = `scripts/staging.sh eval --check [--weekday Monday|Wednesday|Sunday] [--task <name>] [--idle-minutes <n>]
    prove the tasks and the checker with scripts, without a model
scripts/staging.sh eval --canary [--client claude|codex]
    prove that a client loads none of its owner's settings, without a model
scripts/staging.sh eval --client claude|codex --task <name>|all --runs <n> --max-runs <n> --max-minutes <n>
    [--model <model>]... [--max-tokens <n>]
    run real agents. --model may be repeated, and <client>:<model> compares both clients' at once.
scripts/staging.sh eval --report <folder> [--readings <a.json> <b.json> [<third.json>]]
    write a folder's report again, with what two readers said of the replies, and a third

Tasks: ${TASKS.map(({ name }) => name).join(', ')}`;

export class UsageError extends Error {}

function count(values, name, { optional = false } = {}) {
  const text = values[name];
  if (text === undefined && optional) return undefined;
  if (!/^[1-9]\d{0,9}$/.test(text ?? '')) throw new UsageError(`--${name} needs a whole number above 0`);
  return Number(text);
}

function tasksOf(names) {
  if (names.length === 0 || names.includes('all')) return TASKS;
  return [...new Set(names)].map((name) => {
    const task = TASKS.find((one) => one.name === name);
    if (!task) throw new UsageError(`no task is named ${name}`);
    return task;
  });
}

function agentsOf(client, models) {
  const known = (name) => {
    if (!Object.hasOwn(CLIENTS, name ?? '')) throw new UsageError('--client is claude or codex');
    return name;
  };
  if (models.length === 0) return [{ client: known(client), model: undefined }];
  return models.map((text) => {
    const [, prefix, model] = /^(?:(claude|codex):)?([\w.[\]-]+)$/.exec(text) ?? [];
    if (!model || model.startsWith('-')) throw new UsageError(`${text} isn't a model's name`);
    return { client: known(prefix ?? client), model };
  });
}

export function readOptions(args) {
  const { onlyOptions, ...options } = parse(args);
  return onlyOptions ? { mode: 'nothing' } : options;
}

function parse(args) {
  let values;
  let positionals;
  try {
    ({ values, positionals } = parseArgs({
      args,
      allowPositionals: true,
      options: {
        check: { type: 'boolean' },
        weekday: { type: 'string' },
        canary: { type: 'boolean' },
        client: { type: 'string' },
        model: { type: 'string', multiple: true, default: [] },
        task: { type: 'string', multiple: true, default: [] },
        runs: { type: 'string' },
        'max-runs': { type: 'string' },
        'max-minutes': { type: 'string' },
        'max-tokens': { type: 'string' },
        'idle-minutes': { type: 'string' },
        report: { type: 'string' },
        readings: { type: 'string', multiple: true, default: [] },
        // staging.sh asks first whether the rest makes sense, before it builds an image.
        'only-options': { type: 'boolean' },
      },
    }));
  } catch (error) {
    throw new UsageError(error.message);
  }
  const onlyOptions = values['only-options'];
  const weekdays = ['Monday', 'Wednesday', 'Sunday'];
  if (values.weekday !== undefined && (!values.check || values.report !== undefined || !weekdays.includes(values.weekday))) {
    throw new UsageError('--weekday needs --check and Monday, Wednesday or Sunday');
  }
  if (values.report !== undefined) {
    // `--readings a.json b.json`: the shell's own way to name several files.
    const readings = values.readings.length > 0 ? [...values.readings, ...positionals] : [];
    if (![0, 2, 3].includes(readings.length) || new Set(readings).size < readings.length) {
      throw new UsageError('--readings needs the files of two readers, and may have a third');
    }
    return { onlyOptions, mode: 'report', folder: values.report, readings };
  }
  if (positionals.length > 0) throw new UsageError(`${positionals[0]} is no option`);
  if (values.check) {
    return {
      onlyOptions,
      mode: 'check',
      weekdays: values.weekday ? [values.weekday] : weekdays,
      tasks: tasksOf(values.task),
      idleMinutes: count(values, 'idle-minutes', { optional: true }),
    };
  }
  if (values.canary) {
    const clients = values.client ? [agentsOf(values.client, [])[0].client] : Object.keys(CLIENTS);
    return { onlyOptions, mode: 'canary', clients };
  }
  if (values.task.length === 0) throw new UsageError('--task needs a task, or all');
  const options = {
    onlyOptions,
    mode: 'agents',
    tasks: tasksOf(values.task),
    agents: agentsOf(values.client, values.model),
    runs: count(values, 'runs'),
    maxRuns: count(values, 'max-runs'),
    maxMinutes: count(values, 'max-minutes'),
    maxTokens: count(values, 'max-tokens', { optional: true }),
  };
  options.planned = options.tasks.length * options.agents.length * options.runs;
  if (options.planned > options.maxRuns) {
    throw new UsageError(`that is ${options.planned} model runs, more than --max-runs ${options.maxRuns}`);
  }
  return options;
}

// Every token the runs used, or undefined when one of them doesn't say.
export function usedTokens(runs) {
  const each = runs.map(({ tokens }) => totalTokens(tokens));
  return each.includes(undefined) ? undefined : each.reduce((total, one) => total + one, 0);
}

// Why no further run is made, if so. A limit nobody can check any more is one that is reached.
export function whyStop({ maxTokens, maxMinutes }, runs, { interrupted, timeUp }) {
  const last = runs.at(-1);
  if (interrupted) return 'it was interrupted';
  if (last?.limited) return `${last.client} reached a usage or rate limit`;
  if (timeUp) return `the ${maxMinutes} minutes are up`;
  if (!maxTokens) return undefined;
  const used = usedTokens(runs);
  if (used === undefined) return "a run didn't say how many tokens it used, so the token limit can't be kept";
  return used >= maxTokens ? 'the token limit is reached' : undefined;
}
